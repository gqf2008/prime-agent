//! MCP connection verification against the connection's endpoint: a modern-first
//! `server/discover` plus a stateless `tools/list` (protocol 2026-07-28), falling
//! back to the classic initialize handshake when the server shows no modern
//! evidence. Health check only — the Python generic runtime performs all real
//! execution; error reporting uses fixed, safe categories.

use std::time::Duration;

/// Fixed failure categories; safe to persist and show.
pub const PROBE_ERROR_TIMEOUT: &str = "verification-timeout";
pub const PROBE_ERROR_UNAUTHORIZED: &str = "http-unauthorized";
pub const PROBE_ERROR_NETWORK: &str = "network-unreachable";
pub const PROBE_ERROR_SERVER_REJECTED: &str = "server-rejected-handshake";
pub const PROBE_ERROR_HTTP: &str = "http-error";
pub const PROBE_ERROR_INVALID_RESPONSE: &str = "invalid-response";

/// One probe outcome: `Ok(tool_count)` on a completed handshake, or a fixed
/// failure category.
pub type ProbeOutcome = Result<usize, &'static str>;

/// The per-request timeout (TS default).
const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// The modern-era wire constants (protocol 2026-07-28) the probe speaks.
const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";
/// The handshake-era version the legacy fallback offers.
const LEGACY_PROTOCOL_VERSION: &str = "2025-06-18";
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";

/// The verification probe seam: hosts inject a fake in tests; the product path uses
/// [`ReqwestMcpProbe`]..
pub trait McpEndpointProbeImpl: Send + Sync {
    fn probe_dyn(
        &self,
        url: &str,
        token: &str,
    ) -> futures::future::BoxFuture<'static, ProbeOutcome>;
}

/// The dyn-compatible object form the manager holds.
#[derive(Clone)]
pub struct McpEndpointProbe(std::sync::Arc<dyn McpEndpointProbeImpl>);

impl std::fmt::Debug for McpEndpointProbe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("McpEndpointProbe").finish()
    }
}

impl McpEndpointProbe {
    pub fn new(probe: std::sync::Arc<dyn McpEndpointProbeImpl>) -> Self {
        Self(probe)
    }

    /// Verify one endpoint with the bearer `token` (empty = no Authorization header).
    /// A completed initialize + tools/list returns the first page's tool count.
    pub async fn probe(&self, url: &str, token: &str) -> ProbeOutcome {
        self.0.probe_dyn(url, token).await
    }
}

/// The real handshake probe.
pub struct ReqwestMcpProbe {
    client: reqwest::Client,
    timeout: Duration,
}

impl Default for ReqwestMcpProbe {
    fn default() -> Self {
        Self {
            client: pa_ai::utils::tls::http_client_builder()
                // No redirects: a redirecting endpoint must not receive the token.
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

impl McpEndpointProbeImpl for ReqwestMcpProbe {
    fn probe_dyn(
        &self,
        url: &str,
        token: &str,
    ) -> futures::future::BoxFuture<'static, ProbeOutcome> {
        let client = self.client.clone();
        let timeout = self.timeout;
        let url = url.to_string();
        let token = token.to_string();
        Box::pin(async move { probe_endpoint(&client, &url, &token, timeout).await })
    }
}

/// One JSON-RPC request body for the handshake.
fn rpc(method: &str, id: i64, params: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params.clone() })
}

/// A bearer that is not a valid header value fails the probe instead of
/// silently running it anonymously.
fn auth_headers(token: &str) -> Result<reqwest::header::HeaderMap, &'static str> {
    let mut headers = reqwest::header::HeaderMap::new();
    if !token.is_empty() {
        // The bearer is a literal value from the credential store.
        let value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| PROBE_ERROR_UNAUTHORIZED)?;
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    Ok(headers)
}

async fn post_json_rpc(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    session_id: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: serde_json::Value,
    timeout: Duration,
) -> Result<(u16, Option<String>, Option<serde_json::Value>), &'static str> {
    let mut request = client
        .post(url)
        .timeout(timeout)
        .headers(auth_headers(token)?)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&body);
    for (name, value) in extra_headers {
        request = request.header(*name, *value);
    }
    if let Some(session) = session_id {
        match reqwest::header::HeaderValue::from_str(session) {
            Ok(value) => {
                request = request.header("mcp-session-id", value);
            }
            Err(_) => return Err(PROBE_ERROR_INVALID_RESPONSE),
        }
    }
    let response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            PROBE_ERROR_TIMEOUT
        } else {
            PROBE_ERROR_NETWORK
        }
    })?;
    let status = response.status().as_u16();
    let session_id = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| PROBE_ERROR_INVALID_RESPONSE)?;
    let payload = parse_rpc_response(status, &content_type, &bytes)?;
    Ok((status, session_id, payload))
}

/// Accept both single-JSON and SSE-framed streamable responses; only the
/// JSON payload of `data:` lines is considered.
fn parse_rpc_response(
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<Option<serde_json::Value>, &'static str> {
    let is_sse = content_type.contains("text/event-stream");
    let value = if is_sse {
        let text = std::str::from_utf8(body).map_err(|_| PROBE_ERROR_INVALID_RESPONSE)?;
        let mut parsed = None;
        for line in text.lines() {
            if let Some(data) = line.strip_prefix("data:") {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data.trim()) {
                    parsed = Some(value);
                }
            }
        }
        parsed
    } else {
        serde_json::from_slice::<serde_json::Value>(body).ok()
    };
    let _ = status;
    Ok(value)
}

/// The probe: a modern `server/discover` first, then the classic handshake.
///
/// The era is fixed by the first request on a connection, so the discover
/// attempt comes first; any answer that is not positive modern evidence
/// (JSON-RPC error, non-2xx, unsupported version set) falls back to the
/// handshake. Unauthorized and transport failures are terminal either way.
async fn probe_endpoint(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    timeout: Duration,
) -> ProbeOutcome {
    if let Some(tool_count) = probe_modern(client, url, token, timeout).await? {
        return Ok(tool_count);
    }
    legacy_handshake(client, url, token, timeout).await
}

/// The modern-era metadata envelope every 2026-07-28 request carries.
fn modern_meta() -> serde_json::Value {
    serde_json::json!({
        META_PROTOCOL_VERSION: MODERN_PROTOCOL_VERSION,
        META_CLIENT_INFO: { "name": "prime-agent", "version": "mcp-verify" },
        META_CLIENT_CAPABILITIES: {}
    })
}

/// Modern evidence: a completed `server/discover` + stateless `tools/list`.
/// `Ok(None)` means no positive modern evidence — the caller speaks the handshake.
async fn probe_modern(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    timeout: Duration,
) -> Result<Option<usize>, &'static str> {
    let discover = rpc(
        "server/discover",
        1,
        &serde_json::json!({ "_meta": modern_meta() }),
    );
    let headers = [
        ("mcp-protocol-version", MODERN_PROTOCOL_VERSION),
        ("mcp-method", "server/discover"),
    ];
    let (status, _, value) =
        post_json_rpc(client, url, token, None, &headers, discover, timeout).await?;
    if status == 401 || status == 403 {
        return Err(PROBE_ERROR_UNAUTHORIZED);
    }
    if !(200..300).contains(&status) {
        return Ok(None);
    }
    let Some(response) = value else {
        return Ok(None);
    };
    if response.get("error").is_some() {
        return Ok(None);
    }
    let supported = response
        .pointer("/result/supportedVersions")
        .or_else(|| response.pointer("/result/supported_versions"))
        .and_then(|versions| versions.as_array());
    let speaks_modern = supported.is_some_and(|versions| {
        versions
            .iter()
            .any(|version| version.as_str() == Some(MODERN_PROTOCOL_VERSION))
    });
    if !speaks_modern {
        return Ok(None);
    }
    let list = rpc(
        "tools/list",
        2,
        &serde_json::json!({ "_meta": modern_meta() }),
    );
    let headers = [
        ("mcp-protocol-version", MODERN_PROTOCOL_VERSION),
        ("mcp-method", "tools/list"),
    ];
    let (status, _, value) =
        post_json_rpc(client, url, token, None, &headers, list, timeout).await?;
    if status == 401 || status == 403 {
        return Err(PROBE_ERROR_UNAUTHORIZED);
    }
    if !(200..300).contains(&status) {
        return Err(PROBE_ERROR_HTTP);
    }
    let Some(response) = value else {
        return Err(PROBE_ERROR_INVALID_RESPONSE);
    };
    if response.get("error").is_some() {
        return Err(PROBE_ERROR_SERVER_REJECTED);
    }
    Ok(Some(tool_count(&response)))
}

/// The first page's tool count from one `tools/list` result.
fn tool_count(response: &serde_json::Value) -> usize {
    response
        .pointer("/result/tools")
        .and_then(|tools| tools.as_array())
        .map_or(0, std::vec::Vec::len)
}

/// The classic handshake: initialize, the initialized notification, tools/list.
/// Each step's session id feeds the next request; a rejected initialize maps to
/// the fixed categories.
async fn legacy_handshake(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    timeout: Duration,
) -> ProbeOutcome {
    let initialize = rpc(
        "initialize",
        1,
        &serde_json::json!({
            "protocolVersion": LEGACY_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "prime-agent", "version": "mcp-verify" }
        }),
    );
    let headers = [("mcp-protocol-version", LEGACY_PROTOCOL_VERSION)];
    let (status, session_id, value) =
        post_json_rpc(client, url, token, None, &headers, initialize, timeout).await?;
    if status == 401 || status == 403 {
        return Err(PROBE_ERROR_UNAUTHORIZED);
    }
    if status >= 500 {
        return Err(PROBE_ERROR_HTTP);
    }
    if !(200..300).contains(&status) {
        return Err(PROBE_ERROR_HTTP);
    }
    let Some(response) = value else {
        return Err(PROBE_ERROR_INVALID_RESPONSE);
    };
    if response.get("error").is_some() {
        return Err(PROBE_ERROR_SERVER_REJECTED);
    }
    let initialized = serde_json::json!({
        "jsonrpc": "2.0", "method": "notifications/initialized", "params": {}
    });
    let (status, _, _) = post_json_rpc(
        client,
        url,
        token,
        session_id.as_deref(),
        &headers,
        initialized,
        timeout,
    )
    .await?;
    if status == 401 || status == 403 {
        return Err(PROBE_ERROR_UNAUTHORIZED);
    }
    let list = rpc("tools/list", 2, &serde_json::json!({ "cursor": null }));
    let (status, _, value) = post_json_rpc(
        client,
        url,
        token,
        session_id.as_deref(),
        &headers,
        list,
        timeout,
    )
    .await?;
    if status == 401 || status == 403 {
        return Err(PROBE_ERROR_UNAUTHORIZED);
    }
    if !(200..300).contains(&status) {
        return Err(PROBE_ERROR_HTTP);
    }
    let Some(response) = value else {
        return Err(PROBE_ERROR_INVALID_RESPONSE);
    };
    if response.get("error").is_some() {
        return Err(PROBE_ERROR_SERVER_REJECTED);
    }
    Ok(tool_count(&response))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// One scripted HTTP reply.
    struct Reply {
        status: &'static str,
        content_type: &'static str,
        body: String,
    }

    fn json_reply(body: &str) -> Reply {
        Reply {
            status: "200 OK",
            content_type: "application/json",
            body: body.to_string(),
        }
    }

    /// Serve one reply per connection (Connection: close), recording every raw
    /// request the probe sends.
    async fn serve(
        script: Vec<Reply>,
    ) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            for reply in script {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let end = loop {
                    let mut buffer = [0; 4096];
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0, "client closed before the request body");
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]).to_string();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= end + 4 + length {
                            break end + 4 + length;
                        }
                    }
                };
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&bytes[..end]).to_string());
                let head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(reply.body.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{address}/mcp"), requests, server)
    }

    fn initialize_result() -> Reply {
        json_reply(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"fixture","version":"1"}}}"#,
        )
    }

    fn initialized_ack() -> Reply {
        Reply {
            status: "202 Accepted",
            content_type: "application/json",
            body: String::new(),
        }
    }

    fn tools_result(count: usize) -> Reply {
        let tools = vec!["{}"; count].join(",");
        json_reply(&format!(
            r#"{{"jsonrpc":"2.0","id":2,"result":{{"tools":[{tools}]}}}}"#
        ))
    }

    #[tokio::test]
    async fn modern_servers_are_probed_through_discover_and_a_stateless_tools_list() {
        let (url, requests, server) = serve(vec![
            json_reply(
                r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28"],"capabilities":{}}}"#,
            ),
            tools_result(2),
        ])
        .await;

        let outcome = McpEndpointProbe::new(std::sync::Arc::new(ReqwestMcpProbe::default()))
            .probe(&url, "")
            .await;
        assert_eq!(outcome, Ok(2));
        server.await.unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].contains("\"method\":\"server/discover\""),
            "{requests:?}"
        );
        assert!(
            requests[0].contains("mcp-protocol-version: 2026-07-28"),
            "{requests:?}"
        );
        assert!(
            requests[0].contains("mcp-method: server/discover"),
            "{requests:?}"
        );
        assert!(
            requests[1].contains("\"method\":\"tools/list\""),
            "{requests:?}"
        );
        assert!(
            requests[1].contains("mcp-method: tools/list"),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|request| request.contains("\"initialize\"")),
            "a modern server never sees the handshake: {requests:?}"
        );
    }

    #[tokio::test]
    async fn a_handshake_server_falls_back_after_the_discover_rejection() {
        let (url, requests, server) = serve(vec![
            json_reply(
                r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}"#,
            ),
            initialize_result(),
            initialized_ack(),
            tools_result(3),
        ])
        .await;

        let outcome = McpEndpointProbe::new(std::sync::Arc::new(ReqwestMcpProbe::default()))
            .probe(&url, "")
            .await;
        assert_eq!(outcome, Ok(3));
        server.await.unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].contains("\"method\":\"server/discover\""));
        assert!(requests[1].contains("\"method\":\"initialize\""));
        assert!(requests[1].contains("2025-06-18"));
    }

    #[tokio::test]
    async fn a_discover_404_falls_back_to_the_handshake() {
        let (url, requests, server) = serve(vec![
            Reply {
                status: "404 Not Found",
                content_type: "application/json",
                body: String::new(),
            },
            initialize_result(),
            initialized_ack(),
            tools_result(1),
        ])
        .await;

        let outcome = McpEndpointProbe::new(std::sync::Arc::new(ReqwestMcpProbe::default()))
            .probe(&url, "")
            .await;
        assert_eq!(outcome, Ok(1));
        server.await.unwrap();
        let requests = requests.lock().unwrap();
        assert!(requests[1].contains("\"method\":\"initialize\""));
    }

    #[tokio::test]
    async fn unauthorized_is_terminal_and_never_falls_back() {
        let (url, requests, server) = serve(vec![Reply {
            status: "401 Unauthorized",
            content_type: "application/json",
            body: "{}".to_string(),
        }])
        .await;

        let outcome = McpEndpointProbe::new(std::sync::Arc::new(ReqwestMcpProbe::default()))
            .probe(&url, "")
            .await;
        assert_eq!(outcome, Err(PROBE_ERROR_UNAUTHORIZED));
        server.await.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_sse_framed_discover_counts_as_modern() {
        let (url, _, server) = serve(vec![
            Reply {
                status: "200 OK",
                content_type: "text/event-stream",
                body: "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"supportedVersions\":[\"2026-07-28\"],\"capabilities\":{}}}\n\n"
                    .to_string(),
            },
            tools_result(1),
        ])
        .await;

        let outcome = McpEndpointProbe::new(std::sync::Arc::new(ReqwestMcpProbe::default()))
            .probe(&url, "")
            .await;
        assert_eq!(outcome, Ok(1));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn invalid_bearer_header_value_is_unauthorized_not_anonymous() {
        let probe = ReqwestMcpProbe::default();
        let outcome = probe
            .probe_dyn("https://127.0.0.1:9/mcp", "tok\u{1}en")
            .await;
        assert_eq!(outcome, Err(PROBE_ERROR_UNAUTHORIZED));
    }
}

# Known failures on Windows (outside CI)

The two suites below run green on the Linux CI gates but have long-standing red tests on
Windows, for platform reasons unrelated to any one change. This file records what fails,
why, and how to tell a real regression from the known noise — so "the suite is red on my
box" has an answer that does not depend on asking whoever ran it last.

## The kernel-side runtime suite (`prime-agent-runtime/test`)

The suite is a **Linux CI gate** (`.github/workflows/ci.yml`, job `runtime`:
`cd prime-agent-runtime && uv run --python 3.11 python -m unittest discover -s test`).

Run one module at a time to isolate (a hang in one module otherwise hides the rest):

```powershell
cd prime-agent-runtime
$env:PYTHONPATH = "src"
# or: uv run --python 3.11 python -m unittest test.<module>
python -m unittest test.test_mcp -v
```

| Module | Symptom on Windows | Cause | Reproducible |
| --- | --- | --- | --- |
| `test_repl` | **hangs** in `FinishRequestTest::test_owner_wait_polls_when_exit_registration_fails` (killed by a 90 s timeout); `FinishRequestTest::test_untargeted_interrupt_in_done_task_handoff_is_not_parked` and `OwnerExitWaitTest::test_owner_exit_wakes_the_wait_without_polling` fail first | POSIX process-exit/signal semantics; the Windows arms of these paths are not exercised on CI | yes (every run, observed 2026-11-16) |
| `test_bash` | module fails to import: `ModuleNotFoundError: No module named 'resource'` | `resource` is a Unix-only stdlib module | yes |
| `test_harness` | `HarnessStateTest::test_dead_lock_is_reclaimed_without_old_owner_cleanup` errors; `test_save_preserves_restrictive_file_mode` and `test_save_temp_file_is_never_looser_than_the_destination` fail | POSIX file modes (0700/0600) and lock-file semantics; Windows has neither | yes |
| `test_mcp` | `test_real_stdio_startup_diagnostic_is_safe_bounded_and_reaped` and `test_reload_reaps_real_acp_stdio_process` error with `OSError: [WinError 87]` / `SystemError: kill returned a result with an exception set` | the tests call `os.kill(pid, 0)`, which Windows does not support | yes |

## Rust workspace failures that are not on this machine's baseline

One upstream test is platform-sensitive in a way the `pa-daemon` baseline does
not cover: `crates/pa-core/src/session_engine/inbox.rs`'s
`the_withdrawal_journals_before_the_store_remove` reads its own file with
`include_str!` and splits a function body on `"
    }
"`. A CRLF checkout
(this machine's default) cannot match that pattern, so the test panics with
"the withdrawal closes its section" on Windows while passing on the LF CI
checkout. It is upstream's test, unmodified here.

## The Rust workspace: `cargo test -p pa-daemon --lib`

On this machine that command ends with **42 failed / N passed** (1066 passed at `main`
`ad1613303`; 1080 passed on `wip/block-images-strip` with the MCP phases, which add 14
passing tests). The 42 failures are the same tests on both, in the same order after
sorting — they are the environment's baseline, not any branch's work.

They cluster in four areas (the individual root causes were not diagnosed; only the
main-vs-branch equality was established):

- **Windowed session-store / compaction readback** — `session_store::*` (window, page
  walk, child usage, info), `session_stats::compaction_boundary_serves_the_windowed_reader`,
  `worker::tests::windowed_attach_tests`, `worker::worker_resume_settings_tests`,
  `worker::tests::summary_tests`, `rlm_children::usage_emit_tests`.
- **Compaction / goal / autonomous engine behaviour** —
  `agent_engine::tests::compaction::*`, `agent_engine::tests::goal::*`,
  `agent_engine::tests::autonomous::*`, `compact_autorefine::*`,
  `worker::tests::goal_tests::goal_turn_end_loop_runs_to_completion`.
- **Model catalog and resolution** — `agent_engine::tests::model_resolution::*`,
  `state_getters::state_getters_tests::model_catalog_and_available_models_match_the_ts_shapes`.
- **Lease / ledger file semantics, and one platform arm** — `lease::tests::*`,
  `registration::tests::*`, `rlm_ledger::tests::*`,
  `scheduled_jobs::tests::rlm_heartbeat_mutation_hook_fires_into_the_session_queue`
  (the `lease::process_start_id_reflects_the_platform_ladder` failure is a platform
  difference by construction).

The exact 42 test names observed on 2026-11-16, identical on `main` `ad1613303` and on
`wip/block-images-strip` `06151b152`:

```
agent_engine::tests::autonomous::autonomous_gate_pass_and_failure_drive_the_loop
agent_engine::tests::compaction::failed_mid_run_compaction_resumes_without_retrying_each_tool_round
agent_engine::tests::compaction::low_custom_percentage_compacts_real_history_once_and_then_makes_progress
agent_engine::tests::compaction::threshold_compaction_aborted_mid_run_records_the_cancelled_outcome
agent_engine::tests::compaction::threshold_compaction_counts_into_the_run_telemetry
agent_engine::tests::compaction::threshold_compaction_stays_on_the_session_provider_after_a_resolution_drift
agent_engine::tests::compaction::threshold_crossing_auto_compacts_with_the_event_pair
agent_engine::tests::compaction::threshold_crossing_inside_one_run_compacts_before_the_next_model_turn
agent_engine::tests::goal::shared_window_goal_seed_matches_persisted_goal_state
agent_engine::tests::model_resolution::an_explicit_scope_with_no_matches_does_not_warn_about_an_excluded_default
agent_engine::tests::model_resolution::switch_model_never_poisons_the_selection_with_a_refused_candidate
agent_engine::tests::model_resolution::the_startup_chain_refuses_models_outside_the_allowlist
compact_autorefine::tests::sessions_without_the_refine_surface_never_run_a_review
compact_autorefine::tests::threshold_compaction_arms_the_review_off_the_turn_path
lease::tests::process_start_id_reflects_the_platform_ladder
registration::tests::a_definitive_rejection_retires_and_a_transient_one_retries
rlm_children::usage_emit_tests::reseed_lists_live_ledger_children_settled_and_bills_only_after_a_delivery
rlm_ledger::tests::legacy_registry_probe_reads_the_header_line_bounded
rlm_ledger::tests::legacy_registry_probe_resolves_a_readable_header_over_a_corrupt_tail
rlm_ledger::tests::moved_edge_paths_resolve_through_the_session_id
rlm_ledger::tests::seeds_from_legacy_registries_once_and_atomically
rlm_ledger::tests::unknown_op_records_are_skipped_forward_compatible
scheduled_jobs::tests::rlm_heartbeat_mutation_hook_fires_into_the_session_queue
session_stats::tests::compaction_boundary_serves_the_windowed_reader
session_store::child_usage_tests::hydration_after_an_uncertain_append_does_not_lose_child_usage
session_store::child_usage_tests::hydration_before_confirmation_retains_pending_and_created_receipts
session_store::child_usage_tests::nonzero_cost_hydration_confirms_the_complete_wire_decoded_owned_row
session_store::info_tests::zero_usage_states_are_capped_by_count_not_only_the_usage_budget
session_store::view::page_walk_tests::a_windowed_store_counts_its_prefix_and_reads_its_window
session_store::view::page_walk_tests::pages_match_the_full_branch_reference
session_store::window_tests::full_history_hydration_keeps_the_billed_row_sink
session_store::window_tests::non_message_compaction_boundary_retains_the_persisted_timeline
session_store::window_tests::window_preserves_transcript_metadata_and_append_then_hydrate
session_store::window_tests::windowed_open_folds_attributions_on_both_sides_of_the_boundary
session_store::window_tests::windowed_restored_settings_match_the_full_open
session_store::window_tests::windowed_tool_call_count_matches_the_full_open_across_the_cut
state_getters::state_getters_tests::model_catalog_and_available_models_match_the_ts_shapes
worker::tests::goal_tests::goal_turn_end_loop_runs_to_completion
worker::tests::summary_tests::live_summary_usage_is_the_catalog_fold
worker::tests::windowed_attach_tests::session_messages_hydrate_only_for_the_unloaded_prefix
worker::worker_resume_settings_tests::resume_settings_tests::compacted_create_restores_settings_and_honors_explicit_overrides
worker::worker_resume_settings_tests::resume_settings_tests::create_backfills_the_default_tier_when_the_resumed_file_has_none
```

### How to re-run the baseline comparison

A passing count says nothing on its own; the *names* are the evidence. Compare against a
clean checkout of the base branch in a scratch worktree, run the same command, and diff
the sorted failure lists:

```powershell
$worktree = Join-Path $env:TEMP 'pa-baseline-main'
$scratch = Join-Path $env:TEMP 'pa-baseline-lists'
New-Item -ItemType Directory -Force $scratch | Out-Null
git worktree add $worktree main
$env:CARGO_TARGET_DIR = (Resolve-Path .).Path + "/target"   # reuse the dependency builds
cargo test -p pa-daemon --lib 2>&1 | Select-String '^    \w.*::' | % { $_.Line.Trim() } | Sort-Object > "$scratch/branch.txt"
Push-Location $worktree
cargo test -p pa-daemon --lib 2>&1 | Select-String '^    \w.*::' | % { $_.Line.Trim() } | Sort-Object > "$scratch/main.txt"
Pop-Location
diff (Get-Content "$scratch/main.txt") (Get-Content "$scratch/branch.txt")
```

An empty diff means the branch added no failures; every line in the diff is a failure the
branch introduced and must be fixed or explained.

## Establishing "this failure is not from my change"

Two checks are enough for the runtime suite:

1. `git diff --name-only main..HEAD -- prime-agent-runtime/` lists the files the change
   touched. A failure in a module that is not in that list is not the change's (as of
   2026-11-16 that diff was `src/rlm/mcp.py`, `src/rlm/mcp_notify.py`,
   `test/test_mcp.py` — `test_repl.py` was untouched, while its failures reproduced).
2. `git show main:prime-agent-runtime/test/test_mcp.py | grep -n "os.kill"` shows the
   calls predate the change when a test uses a Unix-only API.

For the Rust suite, the sorted-diff comparison above is the equivalent check. The Linux CI
jobs are the authority: if a test in the lists here passes there and fails here, the
difference is the platform, not the code.

## Re-baseline 2026-12-04: the merged tree against `origin/main`

The 42-name list above predates two upstream merges. Re-measured on
`wip/block-images-strip` (`e803ef3e5`, upstream `32f83edb1` merged) against a scratch
worktree of `origin/main` `3b8f40e6c`, sorted failure names diffed per crate:

| Crate | Branch | `origin/main` | Verdict |
| --- | --- | --- | --- |
| `pa-types`, `pa-telemetry`, `pa-agent`, `pa-ai`, `pa-models`, `pa-factory` | green | green | — |
| `pa-tui` (lib) | 8 failed | the same 8 names | platform |
| `pa-core` (lib) | 45 failed | 46 failed: the same 45 plus `the_withdrawal_journals_before_the_store_remove` | platform; the merge rewrote that section, so the CRLF test passes on the branch |
| `pa-daemon` (lib) | 44 failed | 43 failed | 43 shared; the branch-only one is `live_auth::an_explicit_key_without_a_provider_binds_after_the_startup_scope`, a scoped-models-era test that upstream deleted in #4316 (not yet merged here), meeting the newer #4157 key-binding rule; the next merge removes it |
| `pa-cli` (lib) | green (288) | — | — |
| `pa-perf` | 1 failed | same test, byte-identical source | platform (below) |

### Three traps on this machine, outside any branch

1. **Port 9 is listening.** Windows "Simple TCP/IP Services" (`simptcp`, `TCPSVCS.EXE`) runs here and accepts on `127.0.0.1:9`, then never answers. Upstream tests use that address as a dead endpoint that refuses at once; on this box they wait until a timeout instead. `print_runtime_e2e` hangs on the branch for this reason (on `main` the same test fails earlier with a stack overflow), and any manual repro with `127.0.0.1:9` as a model `baseUrl` hangs the same way. Check with `netstat -ano | findstr :9` before blaming a change.
2. **The daemon-attached e2e targets are Linux-shaped.** They pass a filesystem path as `--daemon-socket` (a Unix domain socket), which a Windows named-pipe daemon never serves, so every test in the target waits forever: `acp_mode_e2e` (the first test, serially) and `windows_runtime_triage_e2e` hang identically on `main`. Most other `pa-cli` e2e targets are `cfg`-gated to 0 tests on Windows. The print path also overflows the 1 MiB main-thread stack here: a `prime-agent -p` run dies with `thread 'main' has overflowed its stack`, and the `eval_composition_e2e` children exit `0xC00000FD` (`STATUS_STACK_OVERFLOW`). Those two, plus `print_inline_subagents_e2e`, `rpc_mode_e2e`, `packaged_layout_e2e`, `package_resources_e2e` and `release_workflow`, fail on `main` with the same test names (the last four were compared by name only; their cause was not diagnosed).
3. **`pa-perf`'s `the_same_seed_rebuilds_the_identical_tree` normalizes the ledger file name with a forward-slash prefix** (`agent/rlm-ledger/`), and `relative_files` yields backslashes on Windows, so the two roots compare their real hashes. The source is byte-identical on `main`.

The runtime suite matches its table above by name (`test_bash` import, `test_harness` 2 failures + 1 error, `test_mcp` 2 errors, `test_repl` hangs). One module is new since that table: `test_factory` (376 tests) errors twice on Windows, in `FactoryKernelRestartTest::test_a_python_call_lost_with_the_kernel_fails_through_its_policy` and `FactoryRound1PinsTest::test_the_real_kernel_arms_persisted_runs_at_boot`, with `PermissionError: [WinError 32]` on the temp dir while a real kernel still holds it.

### How to run the suites on this machine without losing a day

Do not pipe a capped `cargo test` through `grep`/`head`. When the cap kills `cargo`, the test binary and the daemon it spawned keep running and hold the pipe's write end, so the reader never sees EOF: a "hang" of hours is the pipeline, not the test. Redirect each command to a file, cap each target, and read the file afterwards:

```powershell
cargo test -p pa-cli --tests --no-run        # build once
foreach ($t in $targets) {                   # then cap per target
    cargo test -p pa-cli --test $t *> "$log/$t.log"   # with a timeout wrapper
}
```

A killed target leaves `prime-agent.exe` orphans under `target\debug` that hold `prime-agent.exe` itself (the next build fails with "failed to remove file ... os error 5"). List them by executable path and stop only those; an installed build under `~\.local\prime-agent` is a different path and a live service. Run the runtime suite with an interpreter that has the dependencies and the discover form, because the stdlib `test` package shadows the directory:

```powershell
$env:PYTHONPATH = "src"
~\.prime\agent\kernel-venv\Scripts\python.exe -m unittest discover -s test -p test_mcp.py
```

## Re-baseline 2026-12-05: after merging upstream `5efc589ff`

Same method (scratch worktree of `origin/main`, sorted failure names per crate), on
`wip/block-images-strip` with the third upstream merge (`bc934baf0`):

| Crate | Branch | `origin/main` | Verdict |
| --- | --- | --- | --- |
| `pa-types`, `pa-telemetry`, `pa-agent`, `pa-ai`, `pa-models`, `pa-factory` | 533 passed, 1 failed | the same one | platform: `platform::windows_pipe::tests::second_bind_on_a_live_pipe_name_fails` expects another first-instance error and gets "拒绝访问。 (os error 5)" on this Windows 10 |
| `pa-tui` (lib) | 1681 passed, 8 failed | 1681 passed, 8 failed | the same 8 names |
| `pa-core` (lib) | 1350 passed, 45 failed | 1331 passed, 46 failed | the same 45 plus the CRLF test on `main` |
| `pa-daemon` (lib) | 1235 passed, 38 failed | 1209 passed, 38 failed | the same 38 names (upstream's HOME isolation in #4393 took the list down from 43) |
| `pa-cli` (lib) | 294 passed | — | — |
| `pa-cli` e2e (55 targets) | the targets below | the same names | platform |
| `pa-perf` | 1 failed | the same test | platform |

The `pa-cli` e2e targets that run tests on Windows and still fail do so with the same test
names on `main`: `eval_composition_e2e`, `package_resources_e2e`, `packaged_layout_e2e`,
`print_inline_subagents_e2e`, `print_runtime_e2e`, `release_workflow`, `rpc_mode_e2e`;
`acp_mode_e2e` and `windows_runtime_triage_e2e` hang on both. The new `a2a_mode_e2e` (13
tests) is green here. Once the branch's own blockImages strip was dropped for upstream's
single rule (#4332), `print_runtime_e2e` fails fast on the branch too, as it does on `main`.

The runtime suite on the merged tree: `test_mcp` 100 tests with the two documented
`os.kill` errors, `test_harness` its three, `test_factory` one error where `main` has two
(`test_the_real_kernel_arms_persisted_runs_at_boot`), `test_edit_guard` green.

Two upstream tests are the reason for code on this branch rather than a resolution: an
inbox class must read back as a dedicated TUI row
(`tool_card::ipython_details::tests::every_inbox_class_reads_back_as_a_dedicated_row`), and
a stand-in session's `call_tool` may not take `progress_callback`
(`test_fallback_session_expired_detection_and_stdio_isolation`). Both go red if the `mcp-notice`
row or the signature probe is removed.

### Clippy on this machine

The local toolchain's clippy (rustc 1.98.1) has `clippy::assert_is_empty`, which upstream's
CI toolchain does not. With `-D warnings` it reports 174 sites, every one on a line authored
by an upstream commit and byte-identical to `origin/main` (checked with `git blame` against
`git rev-list origin/main`); none is on this branch's lines. Compare clippy output by file
against `origin/main` instead of expecting a clean exit.

### One more leak

`auth::resolve_config_value::tests::command_resolution_and_cache` (in the `pa-core` list)
leaves a 6-byte file in `crates/pa-core` on each run, named after the temp path
`E:\UserTemp\pa-resolve-retry-<pid>` with the separators dropped and the colon turned
into U+F03A (git shows it as `E\357\200\272UserTemppa-resolve-retry-<pid>`), so a plain
pathspec with a colon does not address it: read the path with `git ls-files -z`.

Never `git add -A` over `crates/`: a merge commit picked four of them up once; they are
excluded through `.git/info/exclude` on this machine only.

### Flaky in a full parallel run: `kill_cancels_the_sessions_scheduled_jobs`

`pa-daemon`'s `worker::tests::kill_broadcast_tests::kill_cancels_the_sessions_scheduled_jobs`
flips between `main` and this branch across days (on 2026-12-08 it failed on `main` and passed
here; on 2026-12-10 the reverse), and passes 3/3 when run alone. Treat a lone appearance of
this name as timing noise, not a regression, and rerun it in isolation before investigating.

### `wait_for_headless_completion_holds_for_an_auto_backgrounded_cell` on this machine

Added by #4522 (2026-12-09). It fails identically on `main` and on this branch here: the
cell's kernel start is refused with "refusing to bootstrap the account's kernel venv … from
a cargo-launched build", because this machine already runs its sessions out of the account
venv (`C:\Users\gxh\.prime\agent\kernel-venv`). To run it deliberately, point the test at a
scratch venv (`PRIME_AGENT_KERNEL_VENV`) or set `PRIME_AGENT_REFUSE_ACCOUNT_KERNEL_VENV=0`;
do not treat its failure as a regression.

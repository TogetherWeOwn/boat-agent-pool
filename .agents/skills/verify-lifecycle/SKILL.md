---
name: verify-lifecycle
description: "Verify the reset and idle-timer lifecycle state machine in src/lifecycle.rs with TLA+ and simulated-time replay tests. Use when editing host wake, stop, idle TTL extension, pending reset tracking, or Policy timing rules."
---

# Verify lifecycle

Check that a host with a waiting agent resumes the agent once without an early stop, a stranded reset, or a double start within a reset cycle when the reset timer and Boat idle timer interact.

## Coverage

| Artifact | Path |
| --- | --- |
| Rust state machine | `src/lifecycle.rs` (`Policy::new`, `reconcile_pool`, `reconcile_phase`, `reconcile_pending_reset`, `decide_host_action`) |
| Replay tests | `tests/lifecycle_replay.rs` |
| TLA+ model | `verification/lifecycle/ResetIdleLifecycle.tla` |
| Model config | `verification/lifecycle/ResetIdleLifecycle.cfg` |
| Statechart view | `verification/lifecycle/ResetIdleLifecycle.view.mjs` |
| Sync commit | `0f159aa5d2500549d591144ea886e749eed5a7a7` |

Run this check whenever a change touches `src/lifecycle.rs` or any caller that persists `HostRecord` or dispatches `HostAction`.

## Properties

- **NoEarlyStop.** Neither Boat idle expiry nor `HostAction::StopExact` stops a host while a waiting reset is inside `worth_stop` or `resume_grace`. Breaking this rule interrupts or strands a waiting agent.
- **NoTtlShortening.** `HostAction::ExtendTtl` never shortens or no-ops an existing longer `idle_until`. Breaking this rule can pull a host's idle stop earlier.
- **NoDoubleStart.** Within the single-host model with constant `short` and succeeding boots, one reset cycle emits at most one `HostAction::Start`. Breaking this rule wastes Boat starts and can trigger paid starts.
- **NoStrandedReset.** A stopped or stopping host with an unresumed waiting agent keeps `pending_reset`. Breaking this rule strands the waiting agent indefinitely.
- **SingleResume.** A waiting agent resumes at most once. Breaking this rule duplicates work.
- **TerminalResumed.** A waiting agent resumes before the model horizon ends. Breaking this rule means the host failed to stay online across the resume window.

## Run

1. Run the `/statechart` skill on `verification/lifecycle/ResetIdleLifecycle.tla` with `verification/lifecycle/ResetIdleLifecycle.cfg` and `verification/lifecycle/ResetIdleLifecycle.view.mjs`, writing output to a scratch directory outside the repo.
2. Run the Rust checks.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## Interpret results

- If `/statechart` reports a broken invariant, replay the numbered steps against `src/lifecycle.rs` in `tests/lifecycle_replay.rs`, one step per action.
- If every step can happen in `src/lifecycle.rs`, fix `src/lifecycle.rs` rather than weakening an invariant.
- If a step cannot happen in `src/lifecycle.rs`, update `verification/lifecycle/ResetIdleLifecycle.tla` to match the code, then verify the updated model still catches a removed guard before accepting the pass.
- Update the sync commit only after confirming the TLA+ model matches `src/lifecycle.rs` at the new commit and both `/statechart` and `cargo test --locked` pass.

## Bounds and exclusions

- Model constants in `ResetIdleLifecycle.cfg` set `EARLY = 1`, `WORTH = 2`, `GRACE = 1`, `MARGIN = 1`, `TTL = 4`, and `MAX_T = 6`.
- The TLA+ model holds `short` constant from `Init`, assumes one controller tick per time unit, assumes `idle_until` starts at least one tick ahead of `now`, assumes a starting boot completes by `reset_at`, and assumes T3 auto-resumes a waiting agent within `GRACE` while the host stays online.
- Dynamic memory shortage clearing before a long wait, failed start retry caps (`max_start_attempts` and `start_backoff`), pre-reset cancellation or postponement, prolonged telemetry outages, `ObservedPower::Unavailable`, multi-host shortage selection, `StartBudget::PaidResetOnly`, `StartBudget::Exhausted`, and `Policy::new` validation sit outside the TLA+ model and run in `tests/lifecycle_replay.rs`.
- Live Boat CLI calls, live T3 SQLite queries, and `/home/ubuntu/.local/bin/t3-agent-pool` integration sit outside both checks.

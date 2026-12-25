---
name: verify-lifecycle
description: "Verify the reset and idle-timer lifecycle state machine in src/lifecycle.rs with TLA+ and simulated-time replay tests. Use when editing host wake, stop, idle TTL extension, pending reset tracking, or Policy timing rules."
---

# Verify lifecycle

Check that a host with a waiting agent resumes the agent once without an early stop, a stranded reset, or a duplicate wake when the reset timer, Boat idle timer, and start failures interact.

## Coverage

| Artifact | Path |
| --- | --- |
| Rust state machine | `src/lifecycle.rs` (`Policy::new`, `reconcile_pool`, `reconcile_phase`, `reconcile_pending_reset`, `reconcile_shortage_state`, `decide_host_action`) |
| Replay tests | `tests/lifecycle_replay.rs` |
| TLA+ model | `verification/lifecycle/ResetIdleLifecycle.tla` |
| Model config | `verification/lifecycle/ResetIdleLifecycle.cfg` |
| Statechart view | `verification/lifecycle/ResetIdleLifecycle.view.mjs` |
| Sync commit | `bd7c10807c6fbc1e2bfca8fbe5f9edc13f363bff` |

Run this check whenever a change touches `src/lifecycle.rs` or any caller that persists `HostRecord` or dispatches `HostAction`.

## Properties

- **NoEarlyStop.** Neither Boat idle expiry nor `HostAction::StopExact` stops a host while a waiting reset is inside `worth_stop` or `resume_grace`. Breaking this rule interrupts or strands a waiting agent.
- **NoTtlShortening.** `HostAction::ExtendTtl` never shortens or no-ops an existing longer `idle_until`. Breaking this rule can pull a host's idle stop earlier.
- **NoDuplicateWake.** No duplicate start fires while `Starting`, retries wait for `BACKOFF`, and at most one successful start runs per reset cycle. Breaking this rule wastes Boat starts and can trigger paid starts.
- **NoStrandedReset.** A stopped or stopping host with an unresumed waiting agent keeps `pending_reset`. Breaking this rule strands the waiting agent indefinitely.
- **SingleResume.** A waiting agent resumes at most once. Breaking this rule duplicates work.
- **TerminalResumed.** A waiting agent resumes before the model horizon ends, including after up to `MAX_FAILS` failed starts or an earlier failed shortage start. Breaking this rule means a transient outage strands the reset.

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

- Model constants in `ResetIdleLifecycle.cfg` set `EARLY = 1`, `WORTH = 2`, `GRACE = 1`, `MARGIN = 1`, `TTL = 4`, `BACKOFF = 1`, `MAX_FAILS = 2`, and `MAX_T = 9`.
- The TLA+ model assumes one controller tick runs per time unit, `idle_until` starts at least one tick ahead of `now`, at most `MAX_FAILS` start attempts fail before Boat recovers, and T3 auto-resumes a waiting agent within `GRACE` of `max(reset_at, woke_at)` while the host stays online.
- Multi-host shortage selection, 6-hour continuous shortage suppression (`ShortageState`), omitted observations carried over as `Hold`, stale past resets reported forever, prolonged telemetry outages, `StartBudget::PaidResetOnly`, `StartBudget::Exhausted`, and `Policy::new` validation sit outside the TLA+ model and run in `tests/lifecycle_replay.rs`.
- Live Boat CLI calls, live T3 SQLite queries, and `/home/ubuntu/.local/bin/t3-agent-pool` integration sit outside both checks.

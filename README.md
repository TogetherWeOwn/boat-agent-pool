# boat-agent-pool

Choose where to run an agent using a snapshot of Boat hosts and native T3 peers.
The CLI reads one JSON object from standard input and writes one JSON report.
It never contacts Boat, T3, or T3 Connect. It cannot wake a host or dispatch work.

## Run a fixture

```sh
cargo run --quiet --locked < tests/fixtures/ready.json
```

The fixture selects host `a`.

```json
{"placement":{"kind":"host","id":"a"},"hosts":[{"id":"a","state":"ready"}]}
```

## Prepare a snapshot

Replace private identifiers with stable aliases **before** sending data to the CLI.
Use the same alias for every occurrence of an ID within its namespace.
Host aliases appear in the report. The CLI can check their format but cannot tell
whether a valid alias contains private information.

```json
{
  "now": 100,
  "local_available": false,
  "hosts": [
    {"id":"a","peer":"p","state":"running","agents":0,"limit":1,"reset":null}
  ],
  "peers": [
    {"id":"p","reachable":true}
  ]
}
```

- Supply every field shown. Use JSON booleans for local capacity and native peer reachability.
- Use 1 to 32 ASCII letters, digits, underscores, or hyphens for aliases. Start with a letter or digit.
- Supply nonnegative integers for counts and Unix seconds for `now` and `reset`.
  Use `agents: null` for an unknown count and `reset: null` for no pending reset.
- Keep duplicate records so the inventory can detect conflicts. Include only hosts you own.
  Match each configured host's `peer` to a native environment's `id`.

Invalid input, including unknown fields, produces a nonzero exit code and a generic
error on standard error. The CLI prints no placement in that case.

## Read the decision

`Snapshot::inventory` reports one state per host ID in case-sensitive ASCII order.
It selects `local` when `local_available` is true. Otherwise it selects the first
`ready` host by ID. If none qualify, it returns `wait` and the earliest `next_reset`
among hosts blocked only by a reset, or `null` if there is no such host.
A wait is a successful decision. Take a new snapshot before retrying.

Hosts in the `idle`, `ready`, and `running` Boat states must pass the same link,
capacity, and reset checks before the inventory reports `ready`.
The first applicable row determines the host state.

| State | Reason |
| --- | --- |
| `duplicate_host` | Several host records have this ID. |
| `shared_peer` | Several host records claim this peer, even if one host is stopped. |
| `duplicate_peer` | Several native peer records have this ID. |
| `stopped` | The host is stopped or archived. |
| `unavailable` | Boat reports an unrecognized state. |
| `stale_link` | The configured peer is missing. |
| `unreachable` | The native peer did not answer. |
| `unknown_capacity` | The agent count is unknown. |
| `busy` | The agent count meets or exceeds the limit. |
| `reset_wait` | The reset is in the future. The report gives its time in `until`. |
| `ready` | The host has spare capacity and no remaining blocker. A reset at `now` has elapsed. |

## Lifecycle state machine

`boat_agent_pool::lifecycle::reconcile_pool` returns updated `HostRecord` state
and at most one `HostAction` per host for a tick. Persist `PoolStep.hosts`
before executing `PoolStep.actions` so retries and overlapping ticks observe the
in-flight transition. Hosts omitted from `observations` stay in `PoolStep.hosts`
unchanged with `HostAction::Hold`. Drop decommissioned hosts from `prior`
explicitly.

Run the TLA+ lifecycle model in `verification/lifecycle/ResetIdleLifecycle.tla`
through `.agents/skills/verify-lifecycle/SKILL.md`.

## Verify locally

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --quiet --locked < tests/fixtures/blocked.json
```

The blocked fixture returns `wait` with `next_reset` set to `101`.

### Recover multiple waits on one host

Persist one `recovery::ResetQueue` per host alongside its `HostRecord`. Call
`observe` for each wait. Reset times must increase for successive waits of the
same agent. On a running host, call `next_running_reset` before `due` and use
the result for `AgentTelemetry.next_reset`. A stale wait expires after grace
without hiding another agent's later reset.

Call `acknowledge` only for confirmed resumes. If the host ran and stopped
between polls, reconcile receipts first and copy `next_offline_reset()` from
the complete queue into `HostRecord.pending_reset` before the next tick.
Without a receipt, a missed cycle and a failed start are indistinguishable.
The queue does not guarantee exactly-once delivery to an external service.

During a shortage, a missing running host defers another start until its last
known idle deadline. An unused, quiet shortage host can idle off when its reset
is more than the stop threshold beyond that deadline.

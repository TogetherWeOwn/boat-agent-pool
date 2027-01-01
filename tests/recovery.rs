use boat_agent_pool::Alias;
use boat_agent_pool::lifecycle::{
    AgentTelemetry, DurationSec, HostAction, HostObservation, HostPhase, HostRecord, ObservedPower,
    Policy, StartBudget, StartReason, TickContext, UnixSec, reconcile_pool,
};
use boat_agent_pool::recovery::ResetQueue;
use std::collections::BTreeMap;

fn alias(name: &str) -> Alias {
    Alias::try_from(name).unwrap()
}

#[test]
fn stale_and_duplicate_samples_cannot_rearm_a_completed_wait() {
    let mut queue = ResetQueue::default();
    let a = alias("a");
    let policy = Policy::default_pool();
    queue.observe(a.clone(), UnixSec(1000));
    assert_eq!(
        queue.next_running_reset(UnixSec(5180), Some(UnixSec(5000)), policy),
        Some(UnixSec(1000))
    );
    assert_eq!(
        queue.next_running_reset(UnixSec(5181), Some(UnixSec(5000)), policy),
        None
    );
    assert!(queue.acknowledge(&a, UnixSec(1000)));
    queue.observe(a.clone(), UnixSec(1000));
    assert!(!queue.acknowledge(&a, UnixSec(1000)));
    queue.observe(a.clone(), UnixSec(6000));
    queue.observe(a.clone(), UnixSec(1000));
    assert!(!queue.acknowledge(&a, UnixSec(1000)));
    assert_eq!(
        queue.next_running_reset(UnixSec(5300), None, policy),
        Some(UnixSec(6000))
    );
}

#[test]
fn second_wake_survives_stale_or_resumed_first_agent_and_restart() {
    let policy = Policy::default_pool();
    let host = alias("host");
    for (first_reset, stale) in [(1000, true), (2000, false)] {
        let mut queue = ResetQueue::default();
        let mut hosts = BTreeMap::from([(host.clone(), HostRecord::running(UnixSec(2400), None))]);
        let mut running = true;
        let mut starts = Vec::new();
        let mut resumes = Vec::new();
        for time in (first_reset..=20500).step_by(20) {
            let now = UnixSec(time);
            if time == 10000 || time == 20020 {
                let saved = serde_json::to_vec(&(&hosts, &queue)).unwrap();
                (hosts, queue) = serde_json::from_slice(&saved).unwrap();
            }
            let mut obs = HostObservation {
                power: ObservedPower::Stopped,
                telemetry: None,
                limit: 2,
            };
            if running {
                let woke_at = match hosts[&host].phase {
                    HostPhase::Running { woke_at, .. } => woke_at,
                    _ => Some(now),
                };
                // Simulate stale telemetry that keeps reporting both waits.
                queue.observe(alias("a"), UnixSec(first_reset));
                queue.observe(alias("b"), UnixSec(20000));
                let next_reset = queue.next_running_reset(now, woke_at, policy);
                for (id, reset) in queue.due(now).collect::<Vec<_>>() {
                    if stale && id == alias("a") {
                        assert!(time <= first_reset + policy.resume_grace().0);
                        continue;
                    }
                    resumes.push((id.clone(), time));
                    assert!(queue.acknowledge(&id, reset));
                }
                obs.power = ObservedPower::Running {
                    idle_until: UnixSec(22000),
                };
                obs.telemetry = Some(AgentTelemetry {
                    active_agents: 0,
                    pending_checks: 0,
                    quiet_for: Some(DurationSec(1000)),
                    next_reset,
                });
            }
            let step = reconcile_pool(
                TickContext {
                    now,
                    local_short: false,
                    budget: StartBudget::Included,
                    policy,
                },
                &hosts,
                &BTreeMap::from([(host.clone(), obs)]),
            );
            hosts = step.hosts;
            match step.actions[&host] {
                HostAction::Start { reason, .. } => {
                    starts.push((time, reason));
                    running = true;
                }
                HostAction::StopExact => running = false,
                HostAction::Hold | HostAction::ExtendTtl { .. } => {}
            }
        }
        assert_eq!(
            starts,
            [(
                19880,
                StartReason::ResetWake {
                    reset_at: UnixSec(20000)
                }
            )]
        );
        if stale {
            assert_eq!(resumes, [(alias("b"), 20000)]);
        } else {
            assert_eq!(resumes, [(alias("a"), 2000), (alias("b"), 20000)]);
        }
    }
}

#[test]
fn confirmed_resume_during_observation_gap_prevents_extra_start() {
    let mut queue = ResetQueue::default();
    queue.observe(alias("a"), UnixSec(1000));
    queue.observe(alias("b"), UnixSec(20000));
    let host = alias("host");
    let mut hosts = BTreeMap::from([(
        host.clone(),
        HostRecord::stopped(queue.next_offline_reset()),
    )]);
    let stopped = BTreeMap::from([(
        host.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 2,
        },
    )]);
    let tick = |now, prior: &BTreeMap<Alias, HostRecord>| {
        reconcile_pool(
            TickContext {
                now: UnixSec(now),
                local_short: false,
                budget: StartBudget::Included,
                policy: Policy::default_pool(),
            },
            prior,
            &stopped,
        )
    };
    let start = tick(880, &hosts);
    assert!(matches!(start.actions[&host], HostAction::Start { .. }));
    hosts = start.hosts;
    // The host ran and idled off between polls. Its durable receipt arrived late.
    assert!(queue.acknowledge(&alias("a"), UnixSec(1000)));
    hosts.get_mut(&host).unwrap().pending_reset = queue.next_offline_reset();
    let gap = tick(4000, &hosts);
    assert_eq!(gap.actions[&host], HostAction::Hold);
    let retry = tick(4600, &gap.hosts);
    assert_eq!(retry.actions[&host], HostAction::Hold);
    assert_eq!(retry.hosts[&host].pending_reset, Some(UnixSec(20000)));
}

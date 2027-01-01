use boat_agent_pool::Alias;
use boat_agent_pool::lifecycle::{
    AgentTelemetry, DurationSec, HostAction, HostObservation, HostPhase, HostRecord, ObservedPower,
    Policy, PolicyConfig, PolicyError, ShortageState, StartBudget, StartReason, TickContext,
    UnixSec, reconcile_pool,
};
use std::collections::BTreeMap;

fn alias(name: &str) -> Alias {
    Alias::try_from(name).unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SimHostState {
    Stopped,
    Starting { ready_at: UnixSec, ttl: DurationSec },
    Running { idle_until: UnixSec },
    Stopping { stopped_at: UnixSec },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SimAgentState {
    Waiting {
        reset_at: UnixSec,
        resume_lag: DurationSec,
        later_reset: Option<UnixSec>,
    },
    Resumed {
        later_reset: Option<UnixSec>,
    },
    Cancelled,
}

struct FakeHost {
    power: SimHostState,
    agent: SimAgentState,
    last_completed_at: UnixSec,
    limit: u64,
    boot_delay: DurationSec,
    stop_delay: DurationSec,
    telemetry_outage_until: Option<UnixSec>,
    starts: u64,
    reset_starts: u64,
    extends: u64,
    planned_stops: u64,
    early_stops: u64,
    resumes: u64,
}

impl FakeHost {
    fn advance_physics(&mut self, now: UnixSec, policy: Policy) {
        if let SimHostState::Starting { ready_at, ttl } = self.power
            && now >= ready_at
        {
            self.power = SimHostState::Running {
                idle_until: ready_at.saturating_add(ttl),
            };
        }
        if let SimHostState::Stopping { stopped_at } = self.power
            && now >= stopped_at
        {
            self.power = SimHostState::Stopped;
        }
        if let SimHostState::Running { idle_until } = self.power
            && now >= idle_until
        {
            if let SimAgentState::Waiting { reset_at, .. } = self.agent
                && reset_at <= now.saturating_add(policy.worth_stop())
            {
                self.early_stops += 1;
            }
            self.power = SimHostState::Stopped;
        }
        if let SimHostState::Running { .. } = self.power
            && let SimAgentState::Waiting {
                reset_at,
                resume_lag,
                later_reset,
            } = self.agent
            && now >= reset_at.saturating_add(resume_lag)
        {
            self.agent = SimAgentState::Resumed { later_reset };
            self.resumes += 1;
        }
    }

    fn observe(&self, now: UnixSec) -> HostObservation {
        let power = match self.power {
            SimHostState::Stopped => ObservedPower::Stopped,
            SimHostState::Starting { .. } => ObservedPower::Starting,
            SimHostState::Running { idle_until } => ObservedPower::Running { idle_until },
            SimHostState::Stopping { .. } => ObservedPower::Stopping,
        };
        let telemetry = match self.power {
            SimHostState::Running { .. }
                if self.telemetry_outage_until.is_none_or(|until| now >= until) =>
            {
                let (active_agents, next_reset) = match self.agent {
                    SimAgentState::Waiting {
                        reset_at,
                        later_reset,
                        ..
                    } => {
                        let reported_reset = if now < reset_at {
                            Some(reset_at)
                        } else {
                            later_reset
                        };
                        (0, reported_reset)
                    }
                    SimAgentState::Resumed { later_reset } => (1, later_reset),
                    SimAgentState::Cancelled => (0, None),
                };
                Some(AgentTelemetry {
                    active_agents,
                    pending_checks: 0,
                    quiet_for: Some(now.elapsed_since(self.last_completed_at)),
                    next_reset,
                })
            }
            _ => None,
        };
        HostObservation {
            power,
            telemetry,
            limit: self.limit,
        }
    }

    fn apply_action(&mut self, now: UnixSec, action: HostAction, policy: Policy) {
        match action {
            HostAction::Hold => {}
            HostAction::ExtendTtl { ttl } => {
                if let SimHostState::Running { .. } = self.power {
                    self.extends += 1;
                    self.power = SimHostState::Running {
                        idle_until: now.saturating_add(ttl),
                    };
                }
            }
            HostAction::StopExact => {
                if let SimAgentState::Waiting { reset_at, .. } = self.agent {
                    if reset_at <= now.saturating_add(policy.worth_stop()) {
                        self.early_stops += 1;
                    } else {
                        self.planned_stops += 1;
                    }
                }
                if self.stop_delay.0 == 0 {
                    self.power = SimHostState::Stopped;
                } else {
                    self.power = SimHostState::Stopping {
                        stopped_at: now.saturating_add(self.stop_delay),
                    };
                }
            }
            HostAction::Start { reason, ttl } => {
                assert!(
                    matches!(self.power, SimHostState::Stopped),
                    "double start on non-stopped host at t={}",
                    now.0
                );
                self.starts += 1;
                if matches!(reason, StartReason::ResetWake { .. }) {
                    self.reset_starts += 1;
                }
                if self.boot_delay.0 == 0 {
                    self.power = SimHostState::Running {
                        idle_until: now.saturating_add(ttl),
                    };
                } else {
                    self.power = SimHostState::Starting {
                        ready_at: now.saturating_add(self.boot_delay),
                        ttl,
                    };
                }
            }
        }
    }
}

fn step_single_host(
    host_id: &Alias,
    sim: &mut FakeHost,
    state: &mut BTreeMap<Alias, HostRecord>,
    now: UnixSec,
    local_short: bool,
    budget: StartBudget,
    policy: Policy,
) -> HostAction {
    sim.advance_physics(now, policy);
    let mut obs = BTreeMap::new();
    obs.insert(host_id.clone(), sim.observe(now));
    let ctx = TickContext {
        now,
        local_short,
        budget,
        policy,
    };
    let step = reconcile_pool(ctx, state, &obs);
    *state = step.hosts;
    let action = step.actions[host_id];
    sim.apply_action(now, action, policy);
    action
}

fn default_config() -> PolicyConfig {
    PolicyConfig {
        early_wake: DurationSec(120),
        worth_stop: DurationSec(600),
        quiet_before_stop: DurationSec(180),
        resume_grace: DurationSec(180),
        extend_margin: DurationSec(180),
        extend_ttl: DurationSec(1800),
        start_timeout: DurationSec(120),
        start_backoff: DurationSec(600),
    }
}

#[test]
fn policy_rejects_unsafe_timer_relations() {
    let valid = Policy::default_pool();
    assert_eq!(valid.early_wake(), DurationSec(120));
    assert_eq!(valid.worth_stop(), DurationSec(600));
    assert_eq!(valid.extend_ttl(), DurationSec(1800));
    assert_eq!(valid.start_backoff(), DurationSec(600));

    assert_eq!(
        Policy::new(PolicyConfig {
            early_wake: DurationSec(0),
            ..default_config()
        }),
        Err(PolicyError::ZeroDuration("early_wake"))
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            early_wake: DurationSec(600),
            worth_stop: DurationSec(600),
            ..default_config()
        }),
        Err(PolicyError::WorthStopNotGreaterThanEarlyWake)
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            extend_ttl: DurationSec(360),
            ..default_config()
        }),
        Err(PolicyError::ExtendTtlTooShortForResumeGrace)
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            resume_grace: DurationSec(0),
            ..default_config()
        }),
        Err(PolicyError::ZeroDuration("resume_grace"))
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            extend_margin: DurationSec(0),
            ..default_config()
        }),
        Err(PolicyError::ZeroDuration("extend_margin"))
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            start_timeout: DurationSec(0),
            ..default_config()
        }),
        Err(PolicyError::ZeroDuration("start_timeout"))
    );
    assert_eq!(
        Policy::new(PolicyConfig {
            start_backoff: DurationSec(0),
            ..default_config()
        }),
        Err(PolicyError::ZeroDuration("start_backoff"))
    );
}

#[test]
fn simultaneous_reset_and_idle_timer_extends_and_resumes_once() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1800))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(1800),
        },
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(1800),
            resume_lag: DurationSec(15),
            later_reset: None,
        },
        last_completed_at: UnixSec(1000),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    let first = step_single_host(
        &h1,
        &mut sim,
        &mut state,
        UnixSec(1740),
        false,
        StartBudget::Included,
        policy,
    );
    assert_eq!(
        first,
        HostAction::ExtendTtl {
            ttl: policy.extend_ttl()
        }
    );

    for t in [1800, 1815, 1860, 1920] {
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            false,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.starts, 0);
    assert_eq!(sim.resumes, 1);
    assert!(sim.extends >= 1);
    assert!(matches!(sim.power, SimHostState::Running { .. }));
    assert_eq!(state[&h1].pending_reset, None);
}

#[test]
fn idle_timer_just_before_reset_never_causes_early_stop_or_extra_start() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1830))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(1800),
        },
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(1830),
            resume_lag: DurationSec(15),
            later_reset: None,
        },
        last_completed_at: UnixSec(1000),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    for t in (1740..=1920).step_by(60) {
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            false,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.starts, 0);
    assert_eq!(sim.resumes, 1);
    assert!(sim.extends >= 1);
}

#[test]
fn long_wait_stops_once_wakes_once_and_ignores_second_reset_during_resume_grace() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1000))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(1800),
        },
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(1000),
            resume_lag: DurationSec(30),
            later_reset: Some(UnixSec(2000)),
        },
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(60),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    let stop_action = step_single_host(
        &h1,
        &mut sim,
        &mut state,
        UnixSec(180),
        false,
        StartBudget::Included,
        policy,
    );
    assert_eq!(stop_action, HostAction::StopExact);
    assert_eq!(state[&h1].pending_reset, Some(UnixSec(1000)));

    for t in (240..=1140).step_by(60) {
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            false,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(sim.planned_stops, 1);
    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.starts, 1);
    assert_eq!(sim.reset_starts, 1);
    assert_eq!(sim.resumes, 1);
    assert_eq!(state[&h1].pending_reset, Some(UnixSec(2000)));
}

#[test]
fn simultaneous_due_reset_and_memory_shortage_never_double_starts() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(1000))))]);

    let obs_stopped = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 4,
        },
    )]);
    let step1 = reconcile_pool(
        TickContext {
            now: UnixSec(880),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs_stopped,
    );
    assert_eq!(
        step1.actions[&h1],
        HostAction::Start {
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1000),
            },
            ttl: policy.extend_ttl(),
        }
    );
    assert_eq!(
        step1.hosts[&h1].phase,
        HostPhase::Starting {
            started_at: UnixSec(880),
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1000),
            },
        }
    );
    state = step1.hosts;

    let step2_stale_stopped = reconcile_pool(
        TickContext {
            now: UnixSec(940),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs_stopped,
    );
    assert_eq!(step2_stale_stopped.actions[&h1], HostAction::Hold);
    assert_eq!(
        step2_stale_stopped.hosts[&h1].pending_reset,
        Some(UnixSec(1000))
    );
    state = step2_stale_stopped.hosts;

    let obs_starting = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Starting,
            telemetry: None,
            limit: 4,
        },
    )]);
    let step3_starting = reconcile_pool(
        TickContext {
            now: UnixSec(970),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs_starting,
    );
    assert_eq!(step3_starting.actions[&h1], HostAction::Hold);
    assert_eq!(step3_starting.hosts[&h1].pending_reset, Some(UnixSec(1000)));
}

#[test]
fn unexpected_stop_at_exact_reset_recovers_once_without_stranding() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1800))),
    )]);

    let obs_running_at_reset = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Running {
                idle_until: UnixSec(1800),
            },
            telemetry: Some(AgentTelemetry {
                active_agents: 0,
                pending_checks: 0,
                quiet_for: Some(DurationSec(500)),
                next_reset: None,
            }),
            limit: 4,
        },
    )]);
    let step1 = reconcile_pool(
        TickContext {
            now: UnixSec(1800),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs_running_at_reset,
    );
    assert_eq!(step1.hosts[&h1].pending_reset, Some(UnixSec(1800)));
    assert_eq!(
        step1.actions[&h1],
        HostAction::ExtendTtl {
            ttl: policy.extend_ttl()
        }
    );
    state = step1.hosts;

    let obs_stopped = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 4,
        },
    )]);
    let step2 = reconcile_pool(
        TickContext {
            now: UnixSec(1860),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs_stopped,
    );
    assert_eq!(
        step2.actions[&h1],
        HostAction::Start {
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1800),
            },
            ttl: policy.extend_ttl(),
        }
    );
    assert_eq!(step2.hosts[&h1].pending_reset, Some(UnixSec(1800)));
}

#[test]
fn start_budget_enforces_exhausted_and_paid_reset_window() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let state = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(1000))))]);
    let obs = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 4,
        },
    )]);

    let exhausted = reconcile_pool(
        TickContext {
            now: UnixSec(940),
            local_short: true,
            budget: StartBudget::Exhausted,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(exhausted.actions[&h1], HostAction::Hold);
    assert_eq!(exhausted.hosts[&h1].pending_reset, Some(UnixSec(1000)));

    let paid_too_early = reconcile_pool(
        TickContext {
            now: UnixSec(939),
            local_short: true,
            budget: StartBudget::PaidResetOnly,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(paid_too_early.actions[&h1], HostAction::Hold);

    let paid_on_time = reconcile_pool(
        TickContext {
            now: UnixSec(940),
            local_short: false,
            budget: StartBudget::PaidResetOnly,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(
        paid_on_time.actions[&h1],
        HostAction::Start {
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1000),
            },
            ttl: policy.extend_ttl(),
        }
    );

    let paid_for_shortage_only = reconcile_pool(
        TickContext {
            now: UnixSec(940),
            local_short: true,
            budget: StartBudget::PaidResetOnly,
            policy,
        },
        &BTreeMap::from([(h1.clone(), HostRecord::stopped(None))]),
        &obs,
    );
    assert_eq!(paid_for_shortage_only.actions[&h1], HostAction::Hold);
}

#[test]
fn transient_telemetry_outage_preserves_pending_reset_and_extends_ttl() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1800))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(1800),
        },
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(1800),
            resume_lag: DurationSec(20),
            later_reset: None,
        },
        last_completed_at: UnixSec(1000),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: Some(UnixSec(1830)),
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    for t in (1620..=1920).step_by(60) {
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            false,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.starts, 0);
    assert_eq!(sim.resumes, 1);
    assert!(sim.extends >= 1);
}

#[test]
fn cancelled_waiting_agent_clears_pending_reset_after_resume_grace() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(2500), Some(UnixSec(1000))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(2500),
        },
        agent: SimAgentState::Cancelled,
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    step_single_host(
        &h1,
        &mut sim,
        &mut state,
        UnixSec(1180),
        false,
        StartBudget::Included,
        policy,
    );
    assert_eq!(state[&h1].pending_reset, Some(UnixSec(1000)));

    step_single_host(
        &h1,
        &mut sim,
        &mut state,
        UnixSec(1181),
        false,
        StartBudget::Included,
        policy,
    );
    assert_eq!(state[&h1].pending_reset, None);
}

#[test]
fn multi_host_due_reset_satisfies_shortage_without_waking_second_host() {
    let policy = Policy::default_pool();
    let a = alias("a");
    let b = alias("b");
    let prior = BTreeMap::from([
        (a.clone(), HostRecord::stopped(None)),
        (b.clone(), HostRecord::stopped(Some(UnixSec(1000)))),
    ]);
    let obs = BTreeMap::from([
        (
            a.clone(),
            HostObservation {
                power: ObservedPower::Stopped,
                telemetry: None,
                limit: 4,
            },
        ),
        (
            b.clone(),
            HostObservation {
                power: ObservedPower::Stopped,
                telemetry: None,
                limit: 4,
            },
        ),
    ]);

    let step = reconcile_pool(
        TickContext {
            now: UnixSec(900),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &prior,
        &obs,
    );
    assert_eq!(step.actions[&a], HostAction::Hold);
    assert_eq!(
        step.actions[&b],
        HostAction::Start {
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1000),
            },
            ttl: policy.extend_ttl(),
        }
    );

    let step_no_reset = reconcile_pool(
        TickContext {
            now: UnixSec(900),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &BTreeMap::from([
            (a.clone(), HostRecord::stopped(None)),
            (b.clone(), HostRecord::stopped(None)),
        ]),
        &obs,
    );
    assert_eq!(
        step_no_reset.actions[&a],
        HostAction::Start {
            reason: StartReason::MemoryShortage,
            ttl: policy.extend_ttl(),
        }
    );
    assert_eq!(step_no_reset.actions[&b], HostAction::Hold);
}

#[test]
fn extend_ttl_never_shortens_longer_existing_idle_deadline() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(2400), Some(UnixSec(2400))),
    )]);
    let obs = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Running {
                idle_until: UnixSec(2400),
            },
            telemetry: Some(AgentTelemetry {
                active_agents: 0,
                pending_checks: 0,
                quiet_for: Some(DurationSec(0)),
                next_reset: Some(UnixSec(2400)),
            }),
            limit: 4,
        },
    )]);

    let step = reconcile_pool(
        TickContext {
            now: UnixSec(0),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(step.actions[&h1], HostAction::Hold);
    assert_eq!(
        step.hosts[&h1].phase,
        HostPhase::Running {
            idle_until: UnixSec(2400),
            woke_at: None,
        }
    );
}

#[test]
fn start_timeout_backs_off_without_wiping_pending_reset_and_retries_once() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let obs_stopped = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 4,
        },
    )]);

    let step1 = reconcile_pool(
        TickContext {
            now: UnixSec(880),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(1000))))]),
        &obs_stopped,
    );
    assert!(matches!(step1.actions[&h1], HostAction::Start { .. }));

    let step2_in_timeout = reconcile_pool(
        TickContext {
            now: UnixSec(999),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &step1.hosts,
        &obs_stopped,
    );
    assert_eq!(step2_in_timeout.actions[&h1], HostAction::Hold);
    assert_eq!(
        step2_in_timeout.hosts[&h1].pending_reset,
        Some(UnixSec(1000))
    );

    let step3_timed_out = reconcile_pool(
        TickContext {
            now: UnixSec(1000),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &step2_in_timeout.hosts,
        &obs_stopped,
    );
    assert_eq!(step3_timed_out.actions[&h1], HostAction::Hold);
    assert_eq!(step3_timed_out.hosts[&h1].phase, HostPhase::Stopped);
    assert_eq!(
        step3_timed_out.hosts[&h1].pending_reset,
        Some(UnixSec(1000))
    );
    assert_eq!(
        step3_timed_out.hosts[&h1].reset_backoff_until,
        Some(UnixSec(1600))
    );
    assert_eq!(step3_timed_out.hosts[&h1].shortage_backoff_until, None);

    let step4_still_in_backoff = reconcile_pool(
        TickContext {
            now: UnixSec(1599),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &step3_timed_out.hosts,
        &obs_stopped,
    );
    assert_eq!(step4_still_in_backoff.actions[&h1], HostAction::Hold);

    let step5_after_backoff = reconcile_pool(
        TickContext {
            now: UnixSec(1600),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &step4_still_in_backoff.hosts,
        &obs_stopped,
    );
    assert_eq!(
        step5_after_backoff.actions[&h1],
        HostAction::Start {
            reason: StartReason::ResetWake {
                reset_at: UnixSec(1000),
            },
            ttl: policy.extend_ttl(),
        }
    );
}

fn json_round_trip(hosts: &BTreeMap<Alias, HostRecord>) -> BTreeMap<Alias, HostRecord> {
    serde_json::from_str(&serde_json::to_string(hosts).unwrap()).unwrap()
}

#[test]
fn multiple_failed_reset_starts_recover_after_outage_with_bounded_retry_rate() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut hosts = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(1200))))]);
    let mut sim = FakeHost {
        power: SimHostState::Stopped,
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(1200),
            resume_lag: DurationSec(30),
            later_reset: Some(UnixSec(5000)),
        },
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };
    let mut start_times = Vec::new();
    let heal_at = UnixSec(1980);

    for now_sec in (0..=4000).step_by(60) {
        let now = UnixSec(now_sec);
        sim.advance_physics(now, policy);
        let obs = BTreeMap::from([(h1.clone(), sim.observe(now))]);
        let step = reconcile_pool(
            TickContext {
                now,
                local_short: false,
                budget: StartBudget::Included,
                policy,
            },
            &hosts,
            &obs,
        );
        let action = step.actions[&h1];
        if let HostAction::Start { reason, .. } = action {
            assert_eq!(
                reason,
                StartReason::ResetWake {
                    reset_at: UnixSec(1200)
                }
            );
            start_times.push(now_sec);
            if now >= heal_at {
                sim.apply_action(now, action, policy);
            }
        } else {
            sim.apply_action(now, action, policy);
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(start_times, vec![1080, 1800, 2520]);
    for pair in start_times.windows(2) {
        assert!(pair[1] - pair[0] >= policy.start_timeout().0 + policy.start_backoff().0);
    }
    assert_eq!(sim.starts, 1);
    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.resumes, 1);
}

#[test]
fn failed_shortage_starts_hours_before_reset_do_not_consume_reset_attempts() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut hosts = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(18000))))]);
    let mut sim = FakeHost {
        power: SimHostState::Stopped,
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(18000),
            resume_lag: DurationSec(15),
            later_reset: None,
        },
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };
    let heal_at = UnixSec(7200);
    let mut attempts = Vec::new();

    for now_sec in (0..=20000).step_by(60) {
        let now = UnixSec(now_sec);
        sim.advance_physics(now, policy);
        let local_short = (600..660).contains(&now_sec)
            || (3600..3660).contains(&now_sec)
            || (17700..17760).contains(&now_sec);
        let obs = BTreeMap::from([(h1.clone(), sim.observe(now))]);
        let step = reconcile_pool(
            TickContext {
                now,
                local_short,
                budget: StartBudget::Included,
                policy,
            },
            &hosts,
            &obs,
        );
        let action = step.actions[&h1];
        if let HostAction::Start { reason, .. } = action {
            attempts.push((now_sec, reason));
            if now >= heal_at && now_sec != 17700 {
                sim.apply_action(now, action, policy);
            }
        } else {
            sim.apply_action(now, action, policy);
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(
        attempts,
        vec![
            (600, StartReason::MemoryShortage),
            (3600, StartReason::MemoryShortage),
            (17700, StartReason::MemoryShortage),
            (
                17880,
                StartReason::ResetWake {
                    reset_at: UnixSec(18000)
                }
            ),
        ]
    );
    assert_eq!(sim.starts, 1);
    assert_eq!(sim.reset_starts, 1);
    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.resumes, 1);
}

#[test]
fn retry_rate_stays_bounded_and_respects_budget_during_prolonged_outage() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let obs_stopped = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 4,
        },
    )]);
    let mut hosts = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(1200))))]);
    let mut attempts = Vec::new();

    for now_sec in (1080..=4680).step_by(60) {
        let budget = if now_sec < 1140 {
            StartBudget::PaidResetOnly
        } else if (2500..3000).contains(&now_sec) {
            StartBudget::Exhausted
        } else {
            StartBudget::PaidResetOnly
        };
        let step = reconcile_pool(
            TickContext {
                now: UnixSec(now_sec),
                local_short: true,
                budget,
                policy,
            },
            &hosts,
            &obs_stopped,
        );
        if let HostAction::Start { reason, .. } = step.actions[&h1] {
            assert_eq!(
                reason,
                StartReason::ResetWake {
                    reset_at: UnixSec(1200)
                }
            );
            attempts.push(now_sec);
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(attempts, vec![1140, 1860, 3000, 3720, 4440]);
    for pair in attempts.windows(2) {
        assert!(pair[1] - pair[0] >= policy.start_timeout().0 + policy.start_backoff().0);
    }
    assert_eq!(hosts[&h1].pending_reset, Some(UnixSec(1200)));
}

#[test]
fn missing_host_observation_preserves_pending_reset_and_holds() {
    let policy = Policy::default_pool();
    let (h1, h2) = (alias("h1"), alias("h2"));
    let mut hosts = BTreeMap::from([
        (h1.clone(), HostRecord::stopped(Some(UnixSec(1000)))),
        (h2.clone(), HostRecord::running(UnixSec(99999), None)),
    ]);
    let mut starts = 0u64;
    let mut h1_up = false;

    for now_sec in (400..=2000).step_by(60) {
        let mut obs = BTreeMap::from([(
            h2.clone(),
            HostObservation {
                power: ObservedPower::Running {
                    idle_until: UnixSec(99999),
                },
                telemetry: Some(AgentTelemetry {
                    active_agents: 1,
                    pending_checks: 0,
                    quiet_for: Some(DurationSec(9999)),
                    next_reset: None,
                }),
                limit: 4,
            },
        )]);
        if now_sec != 520 {
            let h1_obs = if h1_up {
                HostObservation {
                    power: ObservedPower::Running {
                        idle_until: UnixSec(99999),
                    },
                    telemetry: Some(AgentTelemetry {
                        active_agents: 1,
                        pending_checks: 0,
                        quiet_for: Some(DurationSec(0)),
                        next_reset: None,
                    }),
                    limit: 4,
                }
            } else {
                HostObservation {
                    power: ObservedPower::Stopped,
                    telemetry: None,
                    limit: 4,
                }
            };
            obs.insert(h1.clone(), h1_obs);
        }

        let step = reconcile_pool(
            TickContext {
                now: UnixSec(now_sec),
                local_short: false,
                budget: StartBudget::Included,
                policy,
            },
            &hosts,
            &obs,
        );
        if now_sec == 520 {
            assert_eq!(step.actions[&h1], HostAction::Hold);
            assert_eq!(step.hosts[&h1].pending_reset, Some(UnixSec(1000)));
        }
        if matches!(step.actions.get(&h1), Some(HostAction::Start { .. })) {
            starts += 1;
            h1_up = true;
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(starts, 1);
    assert_eq!(hosts[&h1].pending_reset, None);
}

#[test]
fn long_shortage_without_placed_agent_starts_host_once() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut hosts = BTreeMap::from([(h1.clone(), HostRecord::stopped(None))]);
    let mut idle_until: Option<u64> = None;
    let mut starts = 0u64;

    for now_sec in (0..=21600).step_by(60) {
        if let Some(deadline) = idle_until
            && now_sec >= deadline
        {
            idle_until = None;
        }
        let obs = BTreeMap::from([(
            h1.clone(),
            match idle_until {
                Some(deadline) => HostObservation {
                    power: ObservedPower::Running {
                        idle_until: UnixSec(deadline),
                    },
                    telemetry: Some(AgentTelemetry {
                        active_agents: 0,
                        pending_checks: 0,
                        quiet_for: Some(DurationSec(9999)),
                        next_reset: None,
                    }),
                    limit: 4,
                },
                None => HostObservation {
                    power: ObservedPower::Stopped,
                    telemetry: None,
                    limit: 4,
                },
            },
        )]);
        let step = reconcile_pool(
            TickContext {
                now: UnixSec(now_sec),
                local_short: true,
                budget: StartBudget::Included,
                policy,
            },
            &hosts,
            &obs,
        );
        match step.actions[&h1] {
            HostAction::Start { ttl, .. } => {
                starts += 1;
                idle_until = Some(now_sec + ttl.0);
            }
            HostAction::ExtendTtl { ttl } => {
                idle_until = Some(now_sec + ttl.0);
            }
            HostAction::StopExact => {
                idle_until = None;
            }
            HostAction::Hold => {}
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(starts, 1);
    assert_eq!(hosts[&h1].shortage_state, ShortageState::WaitingForAgent);

    let clear_step = reconcile_pool(
        TickContext {
            now: UnixSec(21660),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &hosts,
        &BTreeMap::from([(
            h1.clone(),
            HostObservation {
                power: ObservedPower::Stopped,
                telemetry: None,
                limit: 4,
            },
        )]),
    );
    assert_eq!(clear_step.hosts[&h1].shortage_state, ShortageState::Idle);
}

#[test]
fn shortage_used_host_at_limit_wakes_second_host() {
    let policy = Policy::default_pool();
    let (h1, h2) = (alias("h1"), alias("h2"));
    let prior = BTreeMap::from([
        (
            h1.clone(),
            HostRecord {
                phase: HostPhase::Running {
                    idle_until: UnixSec(2400),
                    woke_at: Some(UnixSec(600)),
                },
                pending_reset: None,
                reset_backoff_until: None,
                shortage_backoff_until: None,
                shortage_state: ShortageState::WaitingForAgent,
            },
        ),
        (h2.clone(), HostRecord::stopped(None)),
    ]);
    let obs = BTreeMap::from([
        (
            h1.clone(),
            HostObservation {
                power: ObservedPower::Running {
                    idle_until: UnixSec(2400),
                },
                telemetry: Some(AgentTelemetry {
                    active_agents: 4,
                    pending_checks: 0,
                    quiet_for: Some(DurationSec(0)),
                    next_reset: None,
                }),
                limit: 4,
            },
        ),
        (
            h2.clone(),
            HostObservation {
                power: ObservedPower::Stopped,
                telemetry: None,
                limit: 4,
            },
        ),
    ]);

    let step = reconcile_pool(
        TickContext {
            now: UnixSec(660),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &prior,
        &obs,
    );
    assert_eq!(step.hosts[&h1].shortage_state, ShortageState::Used);
    assert_eq!(
        step.actions[&h2],
        HostAction::Start {
            reason: StartReason::MemoryShortage,
            ttl: policy.extend_ttl(),
        }
    );
    assert_eq!(
        step.hosts[&h2].shortage_state,
        ShortageState::WaitingForAgent
    );
}

#[test]
fn stale_past_reset_reported_forever_expires_after_resume_grace_and_idles_off() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut hosts = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1000))),
    )]);
    let mut idle_until: Option<u64> = Some(1800);
    let mut extends = 0u64;
    let mut starts = 0u64;

    for now_sec in (1000..=86400).step_by(60) {
        if let Some(deadline) = idle_until
            && now_sec >= deadline
        {
            idle_until = None;
        }
        let obs = BTreeMap::from([(
            h1.clone(),
            match idle_until {
                Some(deadline) => HostObservation {
                    power: ObservedPower::Running {
                        idle_until: UnixSec(deadline),
                    },
                    telemetry: Some(AgentTelemetry {
                        active_agents: 0,
                        pending_checks: 0,
                        quiet_for: Some(DurationSec(9999)),
                        next_reset: Some(UnixSec(1000)),
                    }),
                    limit: 4,
                },
                None => HostObservation {
                    power: ObservedPower::Stopped,
                    telemetry: None,
                    limit: 4,
                },
            },
        )]);
        let step = reconcile_pool(
            TickContext {
                now: UnixSec(now_sec),
                local_short: false,
                budget: StartBudget::Included,
                policy,
            },
            &hosts,
            &obs,
        );
        match step.actions[&h1] {
            HostAction::ExtendTtl { ttl } => {
                extends += 1;
                idle_until = Some(now_sec + ttl.0);
            }
            HostAction::Start { ttl, .. } => {
                starts += 1;
                idle_until = Some(now_sec + ttl.0);
            }
            HostAction::StopExact => {
                idle_until = None;
            }
            HostAction::Hold => {}
        }
        hosts = json_round_trip(&step.hosts);
    }

    assert_eq!(idle_until, None);
    assert_eq!(extends, 0);
    assert_eq!(starts, 0);
    assert_eq!(hosts[&h1].pending_reset, None);
}

#[test]
fn cancelled_reset_before_deadline_clears_without_phantom_stop_or_start() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(2500), Some(UnixSec(10000))),
    )]);
    let obs = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Running {
                idle_until: UnixSec(2500),
            },
            telemetry: Some(AgentTelemetry {
                active_agents: 0,
                pending_checks: 0,
                quiet_for: Some(DurationSec(500)),
                next_reset: None,
            }),
            limit: 4,
        },
    )]);

    let step = reconcile_pool(
        TickContext {
            now: UnixSec(1000),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(step.hosts[&h1].pending_reset, None);
    assert_eq!(step.actions[&h1], HostAction::Hold);
}

#[test]
fn postponed_reset_before_deadline_adopts_later_timestamp() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(2500), Some(UnixSec(3000))),
    )]);
    let obs = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Running {
                idle_until: UnixSec(2500),
            },
            telemetry: Some(AgentTelemetry {
                active_agents: 0,
                pending_checks: 0,
                quiet_for: Some(DurationSec(60)),
                next_reset: Some(UnixSec(20000)),
            }),
            limit: 4,
        },
    )]);

    let step = reconcile_pool(
        TickContext {
            now: UnixSec(1000),
            local_short: false,
            budget: StartBudget::Included,
            policy,
        },
        &state,
        &obs,
    );
    assert_eq!(step.hosts[&h1].pending_reset, Some(UnixSec(20000)));
}

#[test]
fn prolonged_telemetry_outage_stops_extending_after_resume_grace() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(1800))),
    )]);
    let mut sim = FakeHost {
        power: SimHostState::Running {
            idle_until: UnixSec(1800),
        },
        agent: SimAgentState::Cancelled,
        last_completed_at: UnixSec(1000),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(0),
        telemetry_outage_until: Some(UnixSec(100_000)),
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    for t in (1620..=10_000).step_by(60) {
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            false,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(state[&h1].pending_reset, None);
    assert_eq!(sim.power, SimHostState::Stopped);
    assert_eq!(sim.starts, 0);
    assert!(sim.extends >= 1 && sim.extends <= 3);
}

#[test]
fn shortage_wake_then_long_wait_park_and_single_reset_wake() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(2400))))]);
    let mut sim = FakeHost {
        power: SimHostState::Stopped,
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(2400),
            resume_lag: DurationSec(30),
            later_reset: None,
        },
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(60),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    for t in (0..=2700).step_by(60) {
        let local_short = t < 300;
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            local_short,
            StartBudget::Included,
            policy,
        );
    }

    assert_eq!(sim.starts, 2);
    assert_eq!(sim.reset_starts, 1);
    assert_eq!(sim.planned_stops, 1);
    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.resumes, 1);
}

#[test]
fn stopping_delay_and_unavailable_power_preserve_pending_reset_and_hold() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let prior = BTreeMap::from([(
        h1.clone(),
        HostRecord::running(UnixSec(1800), Some(UnixSec(2400))),
    )]);

    let obs_unavailable = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Unavailable,
            telemetry: None,
            limit: 4,
        },
    )]);
    let unavailable_step = reconcile_pool(
        TickContext {
            now: UnixSec(180),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &prior,
        &obs_unavailable,
    );
    assert_eq!(unavailable_step.actions[&h1], HostAction::Hold);
    assert_eq!(
        unavailable_step.hosts[&h1].pending_reset,
        Some(UnixSec(2400))
    );

    let obs_stopping = BTreeMap::from([(
        h1.clone(),
        HostObservation {
            power: ObservedPower::Stopping,
            telemetry: None,
            limit: 4,
        },
    )]);
    let stopping_step = reconcile_pool(
        TickContext {
            now: UnixSec(240),
            local_short: true,
            budget: StartBudget::Included,
            policy,
        },
        &prior,
        &obs_stopping,
    );
    assert_eq!(stopping_step.actions[&h1], HostAction::Hold);
    assert_eq!(
        stopping_step.hosts[&h1].phase,
        HostPhase::Stopping {
            started_at: UnixSec(240)
        }
    );
    assert_eq!(stopping_step.hosts[&h1].pending_reset, Some(UnixSec(2400)));
}

#[test]
fn replays_tla_counterexample_scenarios_under_model_policy() {
    let policy = Policy::new(PolicyConfig {
        early_wake: DurationSec(1),
        worth_stop: DurationSec(2),
        quiet_before_stop: DurationSec(0),
        resume_grace: DurationSec(1),
        extend_margin: DurationSec(1),
        extend_ttl: DurationSec(4),
        start_timeout: DurationSec(1),
        start_backoff: DurationSec(1),
    })
    .unwrap();
    let h1 = alias("h1");

    for (running, reset_at_sec, idle_sec, short, later_reset) in [
        (false, 2u64, 0u64, true, false),
        (true, 2, 2, false, false),
        (true, 2, 2, false, true),
        (true, 4, 2, false, true),
    ] {
        let reset_at = UnixSec(reset_at_sec);
        let (power, init_record) = if running {
            (
                SimHostState::Running {
                    idle_until: UnixSec(idle_sec),
                },
                HostRecord::running(UnixSec(idle_sec), Some(reset_at)),
            )
        } else {
            (SimHostState::Stopped, HostRecord::stopped(Some(reset_at)))
        };
        let mut state = BTreeMap::from([(h1.clone(), init_record)]);
        let mut sim = FakeHost {
            power,
            agent: SimAgentState::Waiting {
                reset_at,
                resume_lag: DurationSec(1),
                later_reset: later_reset.then_some(UnixSec(reset_at_sec + 4)),
            },
            last_completed_at: UnixSec(0),
            limit: 4,
            boot_delay: DurationSec(0),
            stop_delay: DurationSec(0),
            telemetry_outage_until: None,
            starts: 0,
            reset_starts: 0,
            extends: 0,
            planned_stops: 0,
            early_stops: 0,
            resumes: 0,
        };

        for t in 0..=6 {
            step_single_host(
                &h1,
                &mut sim,
                &mut state,
                UnixSec(t),
                short,
                StartBudget::Included,
                policy,
            );
            if matches!(sim.power, SimHostState::Stopped)
                && matches!(sim.agent, SimAgentState::Waiting { .. })
            {
                assert!(state[&h1].pending_reset.is_some());
            }
        }

        assert_eq!(sim.early_stops, 0);
        assert!(sim.starts <= 1);
        assert_eq!(sim.resumes, 1);
    }
}

#[test]
fn exhaustive_simulated_time_grid_resumes_once_without_early_stop_or_double_start() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut scenarios = 0usize;

    for initial_running in [true, false] {
        for reset_at_sec in [300u64, 600, 601, 1200, 2400] {
            let idle_offsets: &[i64] = if initial_running {
                &[-120, -60, -1, 0, 1, 60, 180, 600]
            } else {
                &[0]
            };
            for &idle_offset in idle_offsets {
                let idle_sec = (reset_at_sec as i64 + idle_offset).max(60) as u64;
                for resume_lag_sec in [0u64, 15, 60, 120] {
                    for short_mode in [0u8, 1, 2] {
                        for has_later_reset in [false, true] {
                            for boot_delay_sec in [0u64, 30, 90] {
                                for stop_delay_sec in [0u64, 60] {
                                    scenarios += 1;
                                    let reset_at = UnixSec(reset_at_sec);
                                    let later_reset =
                                        has_later_reset.then_some(UnixSec(reset_at_sec + 1200));
                                    let (power, init_record) = if initial_running {
                                        (
                                            SimHostState::Running {
                                                idle_until: UnixSec(idle_sec),
                                            },
                                            HostRecord::running(UnixSec(idle_sec), Some(reset_at)),
                                        )
                                    } else {
                                        (SimHostState::Stopped, HostRecord::stopped(Some(reset_at)))
                                    };
                                    let mut state = BTreeMap::from([(h1.clone(), init_record)]);
                                    let mut sim = FakeHost {
                                        power,
                                        agent: SimAgentState::Waiting {
                                            reset_at,
                                            resume_lag: DurationSec(resume_lag_sec),
                                            later_reset,
                                        },
                                        last_completed_at: UnixSec(0),
                                        limit: 4,
                                        boot_delay: DurationSec(boot_delay_sec),
                                        stop_delay: DurationSec(stop_delay_sec),
                                        telemetry_outage_until: None,
                                        starts: 0,
                                        reset_starts: 0,
                                        extends: 0,
                                        planned_stops: 0,
                                        early_stops: 0,
                                        resumes: 0,
                                    };

                                    let end_sec = reset_at_sec + 360;
                                    let mut t = 0u64;
                                    while t <= end_sec {
                                        let local_short = match short_mode {
                                            0 => false,
                                            1 => true,
                                            _ => t >= reset_at_sec.saturating_sub(180),
                                        };
                                        step_single_host(
                                            &h1,
                                            &mut sim,
                                            &mut state,
                                            UnixSec(t),
                                            local_short,
                                            StartBudget::Included,
                                            policy,
                                        );
                                        if matches!(
                                            sim.power,
                                            SimHostState::Stopped | SimHostState::Stopping { .. }
                                        ) && matches!(sim.agent, SimAgentState::Waiting { .. })
                                        {
                                            assert!(
                                                state[&h1].pending_reset.is_some(),
                                                "stranded waiting agent at t={t} (running={initial_running}, reset={reset_at_sec}, idle={idle_sec}, short={short_mode})"
                                            );
                                        }
                                        t += 60;
                                    }

                                    assert_eq!(
                                        sim.early_stops, 0,
                                        "early stop (running={initial_running}, reset={reset_at_sec}, idle={idle_sec}, lag={resume_lag_sec}, short={short_mode}, later={has_later_reset}, boot={boot_delay_sec}, stop={stop_delay_sec})"
                                    );
                                    assert!(
                                        sim.starts <= 1,
                                        "double start count={} (running={initial_running}, reset={reset_at_sec}, idle={idle_sec}, lag={resume_lag_sec}, short={short_mode}, later={has_later_reset}, boot={boot_delay_sec}, stop={stop_delay_sec})",
                                        sim.starts
                                    );
                                    assert_eq!(
                                        sim.resumes, 1,
                                        "expected 1 resume, got {} (running={initial_running}, reset={reset_at_sec}, idle={idle_sec}, lag={resume_lag_sec}, short={short_mode}, later={has_later_reset}, boot={boot_delay_sec}, stop={stop_delay_sec})",
                                        sim.resumes
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    assert_eq!(scenarios, 6480);
}

#[test]
fn empty_shortage_host_idles_off_before_distant_reset() {
    let policy = Policy::default_pool();
    let h1 = alias("h1");
    let mut state = BTreeMap::from([(h1.clone(), HostRecord::stopped(Some(UnixSec(20000))))]);
    let mut sim = FakeHost {
        power: SimHostState::Stopped,
        agent: SimAgentState::Waiting {
            reset_at: UnixSec(20000),
            resume_lag: DurationSec(30),
            later_reset: None,
        },
        last_completed_at: UnixSec(0),
        limit: 4,
        boot_delay: DurationSec(0),
        stop_delay: DurationSec(60),
        telemetry_outage_until: None,
        starts: 0,
        reset_starts: 0,
        extends: 0,
        planned_stops: 0,
        early_stops: 0,
        resumes: 0,
    };

    for t in (0..=20300).step_by(60) {
        let local_short = true;
        step_single_host(
            &h1,
            &mut sim,
            &mut state,
            UnixSec(t),
            local_short,
            StartBudget::Included,
            policy,
        );
        if t == 3600 {
            assert_eq!(sim.power, SimHostState::Stopped);
            assert_eq!(sim.extends, 0);
        }
    }

    assert_eq!(sim.starts, 2);
    assert_eq!(sim.reset_starts, 1);
    assert_eq!(sim.planned_stops, 0);
    assert_eq!(sim.early_stops, 0);
    assert_eq!(sim.resumes, 1);
}

#[test]
fn shortage_waits_for_missing_running_host_until_its_idle_deadline() {
    let a = alias("a");
    let b = alias("b");
    let prior = BTreeMap::from([(a.clone(), HostRecord::running(UnixSec(900), None))]);
    let observations = BTreeMap::from([(
        b.clone(),
        HostObservation {
            power: ObservedPower::Stopped,
            telemetry: None,
            limit: 1,
        },
    )]);
    let tick = |now, hosts: &BTreeMap<Alias, HostRecord>| {
        reconcile_pool(
            TickContext {
                now: UnixSec(now),
                local_short: true,
                budget: StartBudget::Included,
                policy: Policy::default_pool(),
            },
            hosts,
            &observations,
        )
    };
    let gap = tick(899, &prior);
    assert_eq!(gap.actions[&a], HostAction::Hold);
    assert_eq!(gap.actions[&b], HostAction::Hold);
    assert!(matches!(
        tick(900, &gap.hosts).actions[&b],
        HostAction::Start {
            reason: StartReason::MemoryShortage,
            ..
        }
    ));
}

#![deny(clippy::wildcard_enum_match_arm)]

use crate::Alias;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixSec(pub u64);

impl UnixSec {
    pub const fn saturating_add(self, duration: DurationSec) -> Self {
        Self(self.0.saturating_add(duration.0))
    }

    pub const fn saturating_sub(self, duration: DurationSec) -> Self {
        Self(self.0.saturating_sub(duration.0))
    }

    pub const fn elapsed_since(self, earlier: Self) -> DurationSec {
        DurationSec(self.0.saturating_sub(earlier.0))
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DurationSec(pub u64);

impl DurationSec {
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyError {
    ZeroDuration(&'static str),
    WorthStopNotGreaterThanEarlyWake,
    ExtendTtlTooShortForResumeGrace,
    ZeroMaxStartAttempts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PolicyConfig {
    pub early_wake: DurationSec,
    pub worth_stop: DurationSec,
    pub quiet_before_stop: DurationSec,
    pub resume_grace: DurationSec,
    pub extend_margin: DurationSec,
    pub extend_ttl: DurationSec,
    pub start_timeout: DurationSec,
    pub start_backoff: DurationSec,
    pub max_start_attempts: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Policy {
    early_wake: DurationSec,
    worth_stop: DurationSec,
    quiet_before_stop: DurationSec,
    resume_grace: DurationSec,
    extend_margin: DurationSec,
    extend_ttl: DurationSec,
    start_timeout: DurationSec,
    start_backoff: DurationSec,
    max_start_attempts: u8,
}

impl Policy {
    pub fn new(config: PolicyConfig) -> Result<Self, PolicyError> {
        if config.early_wake.0 == 0 {
            return Err(PolicyError::ZeroDuration("early_wake"));
        }
        if config.worth_stop <= config.early_wake {
            return Err(PolicyError::WorthStopNotGreaterThanEarlyWake);
        }
        if config.resume_grace.0 == 0 {
            return Err(PolicyError::ZeroDuration("resume_grace"));
        }
        if config.extend_margin.0 == 0 {
            return Err(PolicyError::ZeroDuration("extend_margin"));
        }
        if config.extend_ttl <= config.resume_grace.saturating_add(config.extend_margin) {
            return Err(PolicyError::ExtendTtlTooShortForResumeGrace);
        }
        if config.start_timeout.0 == 0 {
            return Err(PolicyError::ZeroDuration("start_timeout"));
        }
        if config.start_backoff.0 == 0 {
            return Err(PolicyError::ZeroDuration("start_backoff"));
        }
        if config.max_start_attempts == 0 {
            return Err(PolicyError::ZeroMaxStartAttempts);
        }
        Ok(Self {
            early_wake: config.early_wake,
            worth_stop: config.worth_stop,
            quiet_before_stop: config.quiet_before_stop,
            resume_grace: config.resume_grace,
            extend_margin: config.extend_margin,
            extend_ttl: config.extend_ttl,
            start_timeout: config.start_timeout,
            start_backoff: config.start_backoff,
            max_start_attempts: config.max_start_attempts,
        })
    }

    pub const fn default_pool() -> Self {
        Self {
            early_wake: DurationSec(120),
            worth_stop: DurationSec(600),
            quiet_before_stop: DurationSec(180),
            resume_grace: DurationSec(180),
            extend_margin: DurationSec(180),
            extend_ttl: DurationSec(1800),
            start_timeout: DurationSec(120),
            start_backoff: DurationSec(600),
            max_start_attempts: 2,
        }
    }

    pub const fn early_wake(self) -> DurationSec {
        self.early_wake
    }

    pub const fn worth_stop(self) -> DurationSec {
        self.worth_stop
    }

    pub const fn quiet_before_stop(self) -> DurationSec {
        self.quiet_before_stop
    }

    pub const fn resume_grace(self) -> DurationSec {
        self.resume_grace
    }

    pub const fn extend_margin(self) -> DurationSec {
        self.extend_margin
    }

    pub const fn extend_ttl(self) -> DurationSec {
        self.extend_ttl
    }

    pub const fn start_timeout(self) -> DurationSec {
        self.start_timeout
    }

    pub const fn start_backoff(self) -> DurationSec {
        self.start_backoff
    }

    pub const fn max_start_attempts(self) -> u8 {
        self.max_start_attempts
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum StartReason {
    ResetWake { reset_at: UnixSec },
    MemoryShortage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum HostPhase {
    Stopped,
    Starting {
        started_at: UnixSec,
        reason: StartReason,
    },
    Running {
        idle_until: UnixSec,
        woke_at: Option<UnixSec>,
    },
    Stopping {
        started_at: UnixSec,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostRecord {
    pub phase: HostPhase,
    pub pending_reset: Option<UnixSec>,
    pub start_backoff_until: Option<UnixSec>,
    pub consecutive_start_failures: u8,
}

impl HostRecord {
    pub const fn stopped(pending_reset: Option<UnixSec>) -> Self {
        Self {
            phase: HostPhase::Stopped,
            pending_reset,
            start_backoff_until: None,
            consecutive_start_failures: 0,
        }
    }

    pub const fn running(idle_until: UnixSec, pending_reset: Option<UnixSec>) -> Self {
        Self {
            phase: HostPhase::Running {
                idle_until,
                woke_at: None,
            },
            pending_reset,
            start_backoff_until: None,
            consecutive_start_failures: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservedPower {
    Stopped,
    Starting,
    Running { idle_until: UnixSec },
    Stopping,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AgentTelemetry {
    pub active_agents: u64,
    pub pending_checks: u64,
    pub quiet_for: Option<DurationSec>,
    pub next_reset: Option<UnixSec>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostObservation {
    pub power: ObservedPower,
    pub telemetry: Option<AgentTelemetry>,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartBudget {
    Included,
    PaidResetOnly,
    Exhausted,
}

impl StartBudget {
    const fn allows_shortage(self) -> bool {
        match self {
            Self::Included => true,
            Self::PaidResetOnly | Self::Exhausted => false,
        }
    }

    const fn allows_reset(self, now: UnixSec, reset_at: UnixSec) -> bool {
        match self {
            Self::Included => true,
            Self::PaidResetOnly => now.0 >= reset_at.saturating_sub(DurationSec(60)).0,
            Self::Exhausted => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TickContext {
    pub now: UnixSec,
    pub local_short: bool,
    pub budget: StartBudget,
    pub policy: Policy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostAction {
    Hold,
    ExtendTtl {
        ttl: DurationSec,
    },
    StopExact,
    Start {
        reason: StartReason,
        ttl: DurationSec,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolStep {
    pub hosts: BTreeMap<Alias, HostRecord>,
    pub actions: BTreeMap<Alias, HostAction>,
}

pub fn reconcile_pool(
    ctx: TickContext,
    prior: &BTreeMap<Alias, HostRecord>,
    observations: &BTreeMap<Alias, HostObservation>,
) -> PoolStep {
    let mut hosts = BTreeMap::new();
    let mut actions = BTreeMap::new();

    for (id, obs) in observations {
        let prev = prior
            .get(id)
            .cloned()
            .unwrap_or_else(|| HostRecord::stopped(None));
        let (reconciled_phase, start_backoff_until, consecutive_start_failures) =
            reconcile_phase(&prev, obs.power, ctx.now, ctx.policy);
        let pending_reset = reconcile_pending_reset(
            prev.pending_reset,
            reconciled_phase,
            obs,
            ctx.now,
            ctx.policy,
        );
        let reconciled = HostRecord {
            phase: reconciled_phase,
            pending_reset,
            start_backoff_until,
            consecutive_start_failures,
        };
        let (next_phase, action) = decide_host_action(&reconciled, obs, ctx);
        hosts.insert(
            id.clone(),
            HostRecord {
                phase: next_phase,
                pending_reset,
                start_backoff_until,
                consecutive_start_failures,
            },
        );
        actions.insert(id.clone(), action);
    }

    if ctx.local_short
        && ctx.budget.allows_shortage()
        && !pool_has_capacity_or_waking(&hosts, observations)
        && let Some(id) = first_shortage_wake_candidate(&hosts, observations, &actions, ctx)
    {
        let reason = StartReason::MemoryShortage;
        if let Some(record) = hosts.get_mut(&id) {
            record.phase = HostPhase::Starting {
                started_at: ctx.now,
                reason,
            };
        }
        actions.insert(
            id,
            HostAction::Start {
                reason,
                ttl: ctx.policy.extend_ttl,
            },
        );
    }

    PoolStep { hosts, actions }
}

fn reconcile_phase(
    prev: &HostRecord,
    power: ObservedPower,
    now: UnixSec,
    policy: Policy,
) -> (HostPhase, Option<UnixSec>, u8) {
    match power {
        ObservedPower::Running { idle_until } => {
            let woke_at = match prev.phase {
                HostPhase::Running { woke_at, .. } => woke_at,
                HostPhase::Stopped | HostPhase::Starting { .. } | HostPhase::Stopping { .. } => {
                    Some(now)
                }
            };
            (
                HostPhase::Running {
                    idle_until,
                    woke_at,
                },
                None,
                0,
            )
        }
        ObservedPower::Starting => match prev.phase {
            HostPhase::Starting { started_at, reason } => (
                HostPhase::Starting { started_at, reason },
                prev.start_backoff_until,
                prev.consecutive_start_failures,
            ),
            HostPhase::Stopped | HostPhase::Running { .. } | HostPhase::Stopping { .. } => (
                HostPhase::Starting {
                    started_at: now,
                    reason: StartReason::MemoryShortage,
                },
                prev.start_backoff_until,
                prev.consecutive_start_failures,
            ),
        },
        ObservedPower::Stopping => match prev.phase {
            HostPhase::Stopping { started_at } => (
                HostPhase::Stopping { started_at },
                prev.start_backoff_until,
                prev.consecutive_start_failures,
            ),
            HostPhase::Stopped | HostPhase::Starting { .. } | HostPhase::Running { .. } => (
                HostPhase::Stopping { started_at: now },
                prev.start_backoff_until,
                prev.consecutive_start_failures,
            ),
        },
        ObservedPower::Stopped => match prev.phase {
            HostPhase::Starting { started_at, reason } => {
                if now < started_at.saturating_add(policy.start_timeout) {
                    (
                        HostPhase::Starting { started_at, reason },
                        prev.start_backoff_until,
                        prev.consecutive_start_failures,
                    )
                } else {
                    (
                        HostPhase::Stopped,
                        Some(now.saturating_add(policy.start_backoff)),
                        prev.consecutive_start_failures.saturating_add(1),
                    )
                }
            }
            HostPhase::Stopped | HostPhase::Running { .. } | HostPhase::Stopping { .. } => (
                HostPhase::Stopped,
                prev.start_backoff_until,
                prev.consecutive_start_failures,
            ),
        },
        ObservedPower::Unavailable => (
            prev.phase,
            prev.start_backoff_until,
            prev.consecutive_start_failures,
        ),
    }
}

fn reconcile_pending_reset(
    prior: Option<UnixSec>,
    phase: HostPhase,
    obs: &HostObservation,
    now: UnixSec,
    policy: Policy,
) -> Option<UnixSec> {
    match obs.power {
        ObservedPower::Stopped
        | ObservedPower::Starting
        | ObservedPower::Stopping
        | ObservedPower::Unavailable => prior,
        ObservedPower::Running { .. } => {
            let woke_at = match phase {
                HostPhase::Running { woke_at, .. } => woke_at,
                HostPhase::Stopped | HostPhase::Starting { .. } | HostPhase::Stopping { .. } => {
                    None
                }
            };
            let grace_deadline = |r: UnixSec| {
                let anchor = match woke_at {
                    Some(w) if w > r => w,
                    Some(_) | None => r,
                };
                anchor.saturating_add(policy.resume_grace)
            };
            let Some(t) = obs.telemetry else {
                return prior.filter(|&r| now <= grace_deadline(r));
            };
            if t.active_agents > 0 {
                return t.next_reset;
            }
            if let Some(r) = prior
                && now >= r
                && now <= grace_deadline(r)
            {
                return Some(match t.next_reset {
                    Some(obs_reset) if obs_reset < r => obs_reset,
                    Some(_) | None => r,
                });
            }
            t.next_reset
        }
    }
}

fn can_attempt_start(record: &HostRecord, ctx: TickContext) -> bool {
    record.consecutive_start_failures < ctx.policy.max_start_attempts
        && record
            .start_backoff_until
            .is_none_or(|until| ctx.now >= until)
}

fn decide_host_action(
    record: &HostRecord,
    obs: &HostObservation,
    ctx: TickContext,
) -> (HostPhase, HostAction) {
    if matches!(obs.power, ObservedPower::Unavailable) {
        return (record.phase, HostAction::Hold);
    }

    match record.phase {
        HostPhase::Running {
            idle_until,
            woke_at,
        } => {
            let worth_stopping = !ctx.local_short
                && obs.telemetry.is_some_and(|t| {
                    t.active_agents == 0
                        && t.pending_checks == 0
                        && t.quiet_for
                            .is_some_and(|q| q >= ctx.policy.quiet_before_stop)
                })
                && woke_at.is_none_or(|w| ctx.now.elapsed_since(w) >= ctx.policy.quiet_before_stop)
                && record
                    .pending_reset
                    .is_some_and(|r| r > ctx.now.saturating_add(ctx.policy.worth_stop));

            if worth_stopping {
                return (
                    HostPhase::Stopping {
                        started_at: ctx.now,
                    },
                    HostAction::StopExact,
                );
            }

            let active_work = obs
                .telemetry
                .is_some_and(|t| t.active_agents > 0 || t.pending_checks > 0);
            let needs_keep_alive = active_work || record.pending_reset.is_some();
            if needs_keep_alive {
                let base_floor = ctx
                    .now
                    .saturating_add(ctx.policy.extend_margin)
                    .saturating_add(DurationSec(1));
                let required_idle = match record.pending_reset {
                    Some(r) if !active_work => base_floor.max(
                        r.saturating_add(ctx.policy.resume_grace)
                            .saturating_add(ctx.policy.extend_margin),
                    ),
                    Some(_) | None => base_floor,
                };
                let extended_idle = ctx.now.saturating_add(ctx.policy.extend_ttl);
                let must_extend = idle_until < base_floor
                    || (required_idle <= extended_idle && idle_until < required_idle);
                if must_extend {
                    return (
                        HostPhase::Running {
                            idle_until: extended_idle,
                            woke_at,
                        },
                        HostAction::ExtendTtl {
                            ttl: ctx.policy.extend_ttl,
                        },
                    );
                }
            }

            (
                HostPhase::Running {
                    idle_until,
                    woke_at,
                },
                HostAction::Hold,
            )
        }
        HostPhase::Stopped => {
            if let Some(reset_at) = record.pending_reset
                && reset_at <= ctx.now.saturating_add(ctx.policy.early_wake)
                && can_attempt_start(record, ctx)
                && ctx.budget.allows_reset(ctx.now, reset_at)
            {
                let reason = StartReason::ResetWake { reset_at };
                return (
                    HostPhase::Starting {
                        started_at: ctx.now,
                        reason,
                    },
                    HostAction::Start {
                        reason,
                        ttl: ctx.policy.extend_ttl,
                    },
                );
            }
            (HostPhase::Stopped, HostAction::Hold)
        }
        HostPhase::Starting { .. } | HostPhase::Stopping { .. } => (record.phase, HostAction::Hold),
    }
}

fn pool_has_capacity_or_waking(
    hosts: &BTreeMap<Alias, HostRecord>,
    observations: &BTreeMap<Alias, HostObservation>,
) -> bool {
    hosts.iter().any(|(id, record)| match record.phase {
        HostPhase::Starting { .. } => true,
        HostPhase::Running { .. } => {
            let Some(obs) = observations.get(id) else {
                return false;
            };
            match obs.telemetry {
                None => true,
                Some(t) => t.active_agents < obs.limit,
            }
        }
        HostPhase::Stopped | HostPhase::Stopping { .. } => false,
    })
}

fn first_shortage_wake_candidate(
    hosts: &BTreeMap<Alias, HostRecord>,
    observations: &BTreeMap<Alias, HostObservation>,
    actions: &BTreeMap<Alias, HostAction>,
    ctx: TickContext,
) -> Option<Alias> {
    hosts.iter().find_map(|(id, record)| {
        let obs = observations.get(id)?;
        let action = actions.get(id)?;
        let is_stopped = matches!(record.phase, HostPhase::Stopped)
            && matches!(obs.power, ObservedPower::Stopped);
        let is_holding = matches!(action, HostAction::Hold);
        if is_stopped && is_holding && can_attempt_start(record, ctx) {
            Some(id.clone())
        } else {
            None
        }
    })
}

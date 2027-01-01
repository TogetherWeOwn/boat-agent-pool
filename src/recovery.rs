//! Per-host reset history. Persist this alongside the corresponding HostRecord.
use crate::Alias;
use crate::lifecycle::{Policy, UnixSec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Waiting,
    Expired,
    Resumed,
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResetQueue(BTreeMap<Alias, (UnixSec, State)>);

impl ResetQueue {
    /// An agent's reset time identifies its wait. Ignore repeated and older samples.
    pub fn observe(&mut self, agent: Alias, reset: UnixSec) {
        self.0
            .entry(agent)
            .and_modify(|entry| {
                if reset > entry.0 {
                    *entry = (reset, State::Waiting);
                }
            })
            .or_insert((reset, State::Waiting));
    }

    /// After refreshing next_running_reset, check these agents for a resume.
    /// The caller must reconcile prior attempts before retrying an external action.
    pub fn due(&self, now: UnixSec) -> impl Iterator<Item = (Alias, UnixSec)> + '_ {
        self.0
            .iter()
            .filter(move |(_, entry)| entry.1 == State::Waiting && entry.0 <= now)
            .map(|(agent, entry)| (agent.clone(), entry.0))
    }

    /// Record a confirmed resume once, even if confirmation arrived after grace.
    /// A delayed acknowledgement must not clear a newer wait.
    pub fn acknowledge(&mut self, agent: &Alias, reset: UnixSec) -> bool {
        let Some((current, state)) = self.0.get_mut(agent) else {
            return false;
        };
        if *current != reset || *state == State::Resumed {
            return false;
        }
        *state = State::Resumed;
        true
    }

    /// For a stopped host with a complete persisted queue, refresh
    /// HostRecord.pending_reset after reconciling external confirmations.
    /// Never expire an unconfirmed wait just because the host is offline.
    pub fn next_offline_reset(&self) -> Option<UnixSec> {
        self.0
            .values()
            .filter_map(|(reset, state)| (*state == State::Waiting).then_some(*reset))
            .min()
    }

    /// Supply AgentTelemetry.next_reset only for a running host. Pass the time
    /// it was first observed running after a wake (now for a new transition).
    /// Expired samples must stay expired when another agent wakes the host.
    pub fn next_running_reset(
        &mut self,
        now: UnixSec,
        woke_at: Option<UnixSec>,
        policy: Policy,
    ) -> Option<UnixSec> {
        self.0
            .values_mut()
            .filter_map(|(reset, state)| {
                if *state != State::Waiting {
                    return None;
                }
                let anchor = (*reset).max(woke_at.unwrap_or(*reset));
                if now > anchor.saturating_add(policy.resume_grace()) {
                    *state = State::Expired;
                    return None;
                }
                Some(*reset)
            })
            .min()
    }
}

#![forbid(unsafe_code)]

pub mod lifecycle;
mod object;
pub mod recovery;

use object::Object;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(transparent)]
pub struct Snapshot(Object<Fields>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    now: u64,
    local_available: bool,
    hosts: Vec<Object<Host>>,
    peers: Vec<Object<Peer>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(try_from = "String", into = "String")]
pub struct Alias(String);

impl Alias {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<Alias> for String {
    fn from(alias: Alias) -> Self {
        alias.0
    }
}

impl std::str::FromStr for Alias {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

impl TryFrom<&str> for Alias {
    type Error = &'static str;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl TryFrom<String> for Alias {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if (1..=32).contains(&value.len())
            && value.as_bytes()[0].is_ascii_alphanumeric()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            Ok(Self(value))
        } else {
            Err("invalid alias")
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    id: Alias,
    peer: Alias,
    state: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    agents: Option<u64>,
    limit: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    reset: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    id: Alias,
    reachable: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Inventory<'a> {
    pub placement: Placement<'a>,
    pub hosts: Vec<HostReport<'a>>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Placement<'a> {
    Local,
    Host { id: &'a str },
    Wait { next_reset: Option<u64> },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HostReport<'a> {
    pub id: &'a str,
    #[serde(flatten)]
    pub state: HostState,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HostState {
    DuplicateHost,
    SharedPeer,
    DuplicatePeer,
    Stopped,
    Unavailable,
    StaleLink,
    Unreachable,
    UnknownCapacity,
    Busy,
    ResetWait { until: u64 },
    Ready,
}

fn group_by<T>(rows: &[Object<T>], key: impl Fn(&T) -> &Alias) -> BTreeMap<&Alias, Vec<&T>> {
    let mut groups = BTreeMap::new();
    for Object(row) in rows {
        groups.entry(key(row)).or_insert_with(Vec::new).push(row);
    }
    groups
}

impl Snapshot {
    pub fn inventory(&self) -> Inventory<'_> {
        let Snapshot(Object(snapshot)) = self;
        let claims = group_by(&snapshot.hosts, |host| &host.peer);
        let peers = group_by(&snapshot.peers, |peer| &peer.id);
        let hosts: Vec<_> = group_by(&snapshot.hosts, |host| &host.id)
            .into_iter()
            .map(|(id, rows)| {
                let state = match rows.as_slice() {
                    [host] if claims[&host.peer].len() > 1 => HostState::SharedPeer,
                    [host] => host.classify(
                        peers.get(&host.peer).map_or(&[], Vec::as_slice),
                        snapshot.now,
                    ),
                    _ => HostState::DuplicateHost,
                };
                HostReport { id: &id.0, state }
            })
            .collect();

        let placement = if snapshot.local_available {
            Placement::Local
        } else if let Some(host) = hosts.iter().find(|host| host.state == HostState::Ready) {
            Placement::Host { id: host.id }
        } else {
            let next_reset = hosts
                .iter()
                .filter_map(|host| match host.state {
                    HostState::ResetWait { until } => Some(until),
                    _ => None,
                })
                .min();
            Placement::Wait { next_reset }
        };

        Inventory { placement, hosts }
    }
}

impl Host {
    fn classify(&self, peers: &[&Peer], now: u64) -> HostState {
        if peers.len() > 1 {
            return HostState::DuplicatePeer;
        }
        match self.state.as_str() {
            "stopped" | "archived" => return HostState::Stopped,
            "idle" | "ready" | "running" => {}
            _ => return HostState::Unavailable,
        }
        let Some(peer) = peers.first() else {
            return HostState::StaleLink;
        };
        if !peer.reachable {
            return HostState::Unreachable;
        }
        let Some(agents) = self.agents else {
            return HostState::UnknownCapacity;
        };
        if agents >= self.limit {
            return HostState::Busy;
        }
        if let Some(until) = self.reset.filter(|&time| time > now) {
            return HostState::ResetWait { until };
        }
        HostState::Ready
    }
}

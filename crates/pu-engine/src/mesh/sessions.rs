//! The live mesh sessions, both directions (C22 Rev 2.5): what
//! `close_member_sessions` closes, what `pu mesh status` lists, and what
//! the C25 caps count.
//!
//! A session registers once its peer is known (after TLS and the policy
//! check) and stays registered for as long as its [`SessionGuard`] lives.
//! Closing a session here only signals it: the session's own task sees the
//! code on [`SessionGuard::closed`], tells the peer and ends.
//!
//! A close also bumps a generation, per member and for all, so a session
//! admitted before the close cannot register after it: the caller takes a
//! [`Ticket`] before its policy check, and [`Sessions::register`] refuses
//! under its lock if a close landed since (architecture review #4).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Which side dialled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// The peer dialled this computer (this side is the mux server).
    Inbound,
    /// This computer dialled the peer (this side is the mux client).
    Outbound,
}

/// How a session's bytes travel (C38 Rev 2.7, MESH-SSH: `direct|hub|ssh`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RouteKind {
    /// A TCP connection between the two computers.
    #[default]
    Direct,
    /// Spliced by the hub (C34).
    Hub,
    /// Carried by `ssh <host> pu mesh relay` (MESH-SSH).
    Ssh,
}

impl std::fmt::Display for RouteKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Direct => "direct",
            Self::Hub => "hub",
            Self::Ssh => "ssh",
        })
    }
}

/// One live session, as `pu mesh status` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: u64,
    pub member_id: String,
    pub direction: Direction,
    /// The peer's `address:port`.
    pub address: String,
    pub opened_at: i64,
    pub route: RouteKind,
}

/// Why a session could not register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Full {
    /// Already `limit` inbound sessions in all.
    Global { limit: usize },
    /// Already `limit` inbound sessions from this member.
    Member { limit: usize },
    /// The member's sessions (or every session) were closed with `code`
    /// after this one's policy check: a revocation or a leave won the race.
    Closed { code: String },
}

/// The close generations when a caller checked the policy; see
/// [`Sessions::ticket`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    member: u64,
    all: u64,
}

impl Ticket {
    /// Keep an earlier global close generation (e.g. taken before a TLS
    /// handshake so a leave+rejoin mid-handshake still rejects registration).
    pub(crate) fn with_all(mut self, earlier: Ticket) -> Self {
        self.all = earlier.all;
        self
    }
}

/// The caps a registration checks; `None` checks nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Caps {
    pub global: Option<usize>,
    pub per_member: Option<usize>,
    pub pool: Pool,
}

/// Whose inbound places a session takes. The global cap and
/// [`Sessions::inbound`] count the computers' only: devices have their own
/// (C45, C48; `mesh::device::DeviceSessions`), so they can't fill the
/// computers' places.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pool {
    #[default]
    Computers,
    Devices,
}

struct Entry {
    info: SessionInfo,
    pool: Pool,
    close: watch::Sender<Option<String>>,
}

#[derive(Default)]
struct State {
    entries: HashMap<u64, Entry>,
    /// Per member: how many times its sessions were closed, and the last
    /// code.
    member_closes: HashMap<String, (u64, String)>,
    /// How many times every session was closed, and the last code.
    all_closes: (u64, String),
}

#[derive(Default)]
pub struct Sessions {
    state: Mutex<State>,
    #[cfg(test)]
    before_register: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    in_flight: Mutex<HashMap<String, usize>>,
    next_id: AtomicU64,
    /// Bumped when a member opens a session to this computer: it has just
    /// come online, and C44's monitor probes at once (MESH-ISSUE.58).
    /// Neither this computer's own dials (the monitor's probes make them)
    /// nor closes count: an idle session's close is no news, and would
    /// undo the monitor's backoff.
    inbound: watch::Sender<u64>,
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sessions")
            .field("open", &self.list().len())
            .finish()
    }
}

impl Sessions {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The close generations now, for `member_id`: take it before the
    /// policy check that admits a session, and pass it to
    /// [`Self::register`].
    pub fn ticket(&self, member_id: &str) -> Ticket {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ticket {
            member: state.member_closes.get(member_id).map_or(0, |(n, _)| *n),
            all: state.all_closes.0,
        }
    }

    /// Run `hook` at the start of every registration, before its lock (to
    /// put a close between a policy check and the registration).
    #[cfg(test)]
    pub(crate) fn set_before_register(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.before_register.lock().unwrap() = Some(Box::new(hook));
    }

    /// Register with a ticket taken now (tests with no policy check to
    /// race against).
    #[cfg(test)]
    pub(crate) fn register_now(
        self: &Arc<Self>,
        member_id: &str,
        direction: Direction,
        address: &str,
        opened_at: i64,
        caps: Caps,
    ) -> Result<SessionGuard, Full> {
        let ticket = self.ticket(member_id);
        self.register(member_id, direction, address, opened_at, caps, ticket)
    }

    /// Register a session with `member_id`, if no close landed since
    /// `ticket` and the caps allow it. The caps count inbound sessions only
    /// (C25): this computer's own dials are bounded by one per member
    /// (C22).
    pub fn register(
        self: &Arc<Self>,
        member_id: &str,
        direction: Direction,
        address: &str,
        opened_at: i64,
        caps: Caps,
        ticket: Ticket,
    ) -> Result<SessionGuard, Full> {
        #[cfg(test)]
        if let Some(hook) = self.before_register.lock().unwrap().as_ref() {
            hook();
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.all_closes.0 != ticket.all {
            return Err(Full::Closed {
                code: state.all_closes.1.clone(),
            });
        }
        if let Some((n, code)) = state.member_closes.get(member_id)
            && *n != ticket.member
        {
            return Err(Full::Closed { code: code.clone() });
        }
        let entries = &mut state.entries;
        if direction == Direction::Inbound {
            let inbound = || {
                entries
                    .values()
                    .filter(|entry| entry.info.direction == Direction::Inbound)
            };
            if let Some(limit) = caps.global
                && inbound().filter(|entry| entry.pool == caps.pool).count() >= limit
            {
                return Err(Full::Global { limit });
            }
            if let Some(limit) = caps.per_member
                && inbound()
                    .filter(|entry| entry.info.member_id == member_id)
                    .count()
                    >= limit
            {
                return Err(Full::Member { limit });
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (close, closed) = watch::channel(None);
        entries.insert(
            id,
            Entry {
                info: SessionInfo {
                    id,
                    member_id: member_id.to_string(),
                    direction,
                    address: address.to_string(),
                    opened_at,
                    route: RouteKind::Direct,
                },
                pool: caps.pool,
                close,
            },
        );
        drop(state);
        if direction == Direction::Inbound {
            self.inbound.send_modify(|generation| *generation += 1);
        }
        Ok(SessionGuard {
            sessions: self.clone(),
            id,
            member_id: member_id.to_string(),
            closed,
        })
    }

    /// How many computers' inbound sessions are open: the global cap's
    /// count, read before a handshake is spent on a connection (C22 step 1).
    pub fn inbound(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .values()
            .filter(|entry| {
                entry.info.direction == Direction::Inbound && entry.pool == Pool::Computers
            })
            .count()
    }

    /// Signal every session with `member_id`, both directions, to close
    /// with `code` (C20 `close_member_sessions`). Returns how many.
    pub fn close_member(&self, member_id: &str, code: &str) -> usize {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state
            .member_closes
            .entry(member_id.to_string())
            .or_insert((0, String::new()));
        *entry = (entry.0 + 1, code.to_string());
        Self::close_where(&state, code, |info| info.member_id == member_id)
    }

    /// Signal every session to close with `code` (`pu mesh leave`).
    pub fn close_all(&self, code: &str) -> usize {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.all_closes = (state.all_closes.0 + 1, code.to_string());
        Self::close_where(&state, code, |_| true)
    }

    fn close_where(state: &State, code: &str, matches: impl Fn(&SessionInfo) -> bool) -> usize {
        let mut closed = 0;
        for entry in state.entries.values().filter(|entry| matches(&entry.info)) {
            entry.close.send_if_modified(|current| {
                if current.is_some() {
                    return false;
                }
                *current = Some(code.to_string());
                true
            });
            closed += 1;
        }
        closed
    }

    /// Mark session `id` as carried by `route` (C38).
    pub fn set_route(&self, id: u64, route: RouteKind) {
        if let Some(entry) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get_mut(&id)
        {
            entry.info.route = route;
        }
    }

    /// The open sessions, oldest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut list: Vec<SessionInfo> = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .values()
            .map(|entry| entry.info.clone())
            .collect();
        list.sort_by_key(|info| info.id);
        list
    }

    /// Start one request from `member_id` if it has fewer than `limit` in
    /// flight across its sessions (C25); the guard ends it.
    pub fn begin_request(self: &Arc<Self>, member_id: &str, limit: usize) -> Option<InFlight> {
        let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let count = in_flight.entry(member_id.to_string()).or_default();
        if *count >= limit {
            return None;
        }
        *count += 1;
        Some(InFlight {
            sessions: self.clone(),
            member_id: member_id.to_string(),
        })
    }

    fn end_request(&self, member_id: &str) {
        let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = in_flight.get_mut(member_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                in_flight.remove(member_id);
            }
        }
    }

    fn remove(&self, id: u64) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .remove(&id);
    }

    /// Told when a member opens a session to this computer.
    pub fn inbound_changes(&self) -> watch::Receiver<u64> {
        self.inbound.subscribe()
    }
}

/// A registered session; dropping it unregisters the session.
pub struct SessionGuard {
    sessions: Arc<Sessions>,
    pub id: u64,
    pub member_id: String,
    closed: watch::Receiver<Option<String>>,
}

impl SessionGuard {
    /// Resolves with the code once the session is told to close.
    pub async fn closed(&mut self) -> String {
        loop {
            if let Some(code) = self.closed.borrow_and_update().clone() {
                return code;
            }
            if self.closed.changed().await.is_err() {
                // The registry entry is gone without a code: a shutdown.
                return "SHUTDOWN".into();
            }
        }
    }

    /// A receiver that sees the close code, for tasks of this session.
    pub fn watch(&self) -> watch::Receiver<Option<String>> {
        self.closed.clone()
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.sessions.remove(self.id);
    }
}

/// One request in flight; dropping it ends the request.
pub struct InFlight {
    sessions: Arc<Sessions>,
    member_id: String,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.sessions.end_request(&self.member_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPS: Caps = Caps {
        global: Some(3),
        per_member: Some(2),
        pool: Pool::Computers,
    };

    #[test]
    fn given_the_caps_should_count_inbound_sessions_only_and_free_a_slot_on_drop() {
        let sessions = Sessions::new();
        let a1 = sessions
            .register_now("m-a", Direction::Inbound, "10.0.0.2:1", 1, CAPS)
            .unwrap();
        let _a2 = sessions
            .register_now("m-a", Direction::Inbound, "10.0.0.2:2", 1, CAPS)
            .unwrap();
        assert_eq!(
            sessions
                .register_now("m-a", Direction::Inbound, "10.0.0.2:3", 1, CAPS)
                .err(),
            Some(Full::Member { limit: 2 })
        );
        let _b = sessions
            .register_now("m-b", Direction::Inbound, "10.0.0.3:1", 1, CAPS)
            .unwrap();
        assert_eq!(
            sessions
                .register_now("m-c", Direction::Inbound, "10.0.0.4:1", 1, CAPS)
                .err(),
            Some(Full::Global { limit: 3 })
        );
        // An outbound session is never refused by the inbound caps.
        let _out = sessions
            .register_now("m-a", Direction::Outbound, "10.0.0.2:47950", 1, CAPS)
            .unwrap();
        assert_eq!(sessions.inbound(), 3);

        drop(a1);
        sessions
            .register_now("m-c", Direction::Inbound, "10.0.0.4:1", 1, CAPS)
            .unwrap();
    }

    #[tokio::test]
    async fn given_a_member_closed_should_signal_its_sessions_both_ways_and_no_other() {
        let sessions = Sessions::new();
        let mut inbound = sessions
            .register_now("m-a", Direction::Inbound, "a", 1, Caps::default())
            .unwrap();
        let mut outbound = sessions
            .register_now("m-a", Direction::Outbound, "a", 1, Caps::default())
            .unwrap();
        let other = sessions
            .register_now("m-b", Direction::Inbound, "b", 1, Caps::default())
            .unwrap();

        assert_eq!(sessions.close_member("m-a", "REVOKED"), 2);

        assert_eq!(inbound.closed().await, "REVOKED");
        assert_eq!(outbound.closed().await, "REVOKED");
        assert!(other.watch().borrow().is_none());
        // A second close keeps the first code.
        sessions.close_all("LEFT");
        assert_eq!(inbound.closed().await, "REVOKED");
        assert_eq!(other.watch().borrow().as_deref(), Some("LEFT"));
    }

    #[test]
    fn given_the_in_flight_limit_should_refuse_the_next_request_until_one_ends() {
        let sessions = Sessions::new();
        let first = sessions.begin_request("m-a", 2).unwrap();
        let _second = sessions.begin_request("m-a", 2).unwrap();
        assert!(sessions.begin_request("m-a", 2).is_none());
        assert!(sessions.begin_request("m-b", 2).is_some());
        drop(first);
        assert!(sessions.begin_request("m-a", 2).is_some());
    }

    #[test]
    fn given_open_sessions_should_list_them_oldest_first() {
        let sessions = Sessions::new();
        let _a = sessions
            .register_now("m-a", Direction::Inbound, "a:1", 5, Caps::default())
            .unwrap();
        let _b = sessions
            .register_now("m-b", Direction::Outbound, "b:2", 6, Caps::default())
            .unwrap();
        let listed: Vec<(String, Direction)> = sessions
            .list()
            .into_iter()
            .map(|info| (info.member_id, info.direction))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("m-a".to_string(), Direction::Inbound),
                ("m-b".to_string(), Direction::Outbound)
            ]
        );
    }
}

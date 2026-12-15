//! Every roster computer's state, route and health, for Devices (C44,
//! `SubscribeMesh`; Rev 2.8.1 ruling 8).
//!
//! - One prober per daemon, whatever the number of subscribers: it runs
//!   while at least one is open and stops [`IDLE_STOP`] after the last one
//!   leaves (R18).
//! - Each round asks every other roster computer for `Health` over the
//!   router (the session the router already holds), at most [`PROBES`] at
//!   once, each within [`DEADLINE`] (C31 ruling 4). A round runs every
//!   [`EVERY`], and at once on a mesh change (a policy apply), a wake from
//!   sleep or new interface addresses.
//! - An entry is the whole of what is known of one computer; a change
//!   sends the whole entry as an event (no partial merges). Before its
//!   first probe a computer's `state` is `null` ("Checking…"). A revoked
//!   member is `revoked` without a probe.
//! - A computer that leaves the roster, or every computer when this one
//!   leaves the mesh, is dropped, and each subscriber gets a fresh
//!   snapshot without it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use pu_core::mesh::reach::State;
use pu_core::protocol::{MeshFrame, MeshMemberError, MeshMemberState, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::broadcast;

use crate::engine::Engine;

/// How often the computers are probed while someone watches.
pub const EVERY: Duration = Duration::from_secs(30);
/// How long the prober outlives its last subscriber.
pub const IDLE_STOP: Duration = Duration::from_secs(60);
/// Probes in flight at once.
pub const PROBES: usize = 8;
/// One probe's deadline (C31).
pub const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Inner {
    entries: BTreeMap<String, MeshMemberState>,
    subscribers: usize,
    /// When the last subscriber left.
    idle_since: Option<Instant>,
    running: bool,
}

/// What subscribers hear.
#[derive(Debug, Clone)]
pub enum Change {
    /// One computer's whole entry, changed.
    Entry(Box<MeshMemberState>),
    /// Computers were dropped: send a fresh snapshot.
    Reset,
}

/// The mesh monitor an engine keeps.
pub struct Monitor {
    inner: Mutex<Inner>,
    events: broadcast::Sender<Change>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            events: broadcast::channel(256).0,
        }
    }
}

/// An open subscription: the snapshot, then events. Dropping it counts
/// the subscriber out.
pub struct Subscription {
    pub snapshot: Vec<MeshMemberState>,
    pub events: broadcast::Receiver<Change>,
    monitor: Arc<Monitor>,
}

impl Subscription {
    /// The entries now, for a subscriber that fell behind or whose
    /// computers were dropped.
    pub fn resnapshot(&mut self) -> Vec<MeshMemberState> {
        self.events = self.monitor.events.subscribe();
        self.monitor.snapshot()
    }

    /// The next frame to send: an entry's event, or a fresh snapshot when
    /// computers were dropped or this subscriber fell behind. `None` once
    /// the monitor is gone.
    pub async fn next(&mut self) -> Option<MeshFrame> {
        use tokio::sync::broadcast::error::RecvError;
        match self.events.recv().await {
            Ok(Change::Entry(entry)) => Some(MeshFrame::Event(entry)),
            Ok(Change::Reset) | Err(RecvError::Lagged(_)) => Some(MeshFrame::Snapshot {
                members: self.resnapshot(),
            }),
            Err(RecvError::Closed) => None,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut inner = self.monitor.lock();
        inner.subscribers = inner.subscribers.saturating_sub(1);
        if inner.subscribers == 0 {
            inner.idle_since = Some(Instant::now());
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

impl Monitor {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> Vec<MeshMemberState> {
        self.lock().entries.values().cloned().collect()
    }

    /// Keep exactly the computers of `roster` (none outside a mesh), adding
    /// the new ones unprobed. Returns whether any was dropped.
    fn follow(inner: &mut Inner, roster: Option<&[(String, bool)]>) -> bool {
        let before = inner.entries.len();
        let roster = roster.unwrap_or_default();
        inner
            .entries
            .retain(|id, _| roster.iter().any(|(member, _)| member == id));
        let dropped = inner.entries.len() < before;
        for (member, revoked) in roster {
            inner
                .entries
                .entry(member.clone())
                .or_insert_with(|| unprobed(member, *revoked));
        }
        dropped
    }

    /// Subscribe, starting the prober if it isn't running. The snapshot
    /// lists every other roster computer, `null` until probed.
    pub fn subscribe(self: &Arc<Self>, engine: &Arc<Engine>) -> Subscription {
        let roster = roster(engine);
        let start = {
            let mut inner = self.lock();
            inner.subscribers += 1;
            inner.idle_since = None;
            // Subscribers already open hear of a dropped computer; this one
            // listens only after, and its snapshot is fresh.
            if Self::follow(&mut inner, roster.as_deref()) {
                let _ = self.events.send(Change::Reset);
            }
            !std::mem::replace(&mut inner.running, true)
        };
        // Listen before the snapshot is read, so no change falls between.
        let events = self.events.subscribe();
        let snapshot = self.snapshot();
        if start {
            tokio::spawn(run(self.clone(), Arc::downgrade(engine)));
        }
        Subscription {
            snapshot,
            events,
            monitor: self.clone(),
        }
    }

    /// Record `entry`, keeping `since` while the state is unchanged, and
    /// tell subscribers when anything changed.
    fn record(&self, mut entry: MeshMemberState) {
        let mut inner = self.lock();
        let Some(old) = inner.entries.get(&entry.member_id) else {
            // Dropped from the roster meanwhile.
            return;
        };
        if old.state == entry.state {
            entry.since = old.since;
        }
        if *old == entry {
            return;
        }
        inner.entries.insert(entry.member_id.clone(), entry.clone());
        let _ = self.events.send(Change::Entry(Box::new(entry)));
    }

    /// Whether the prober should stop: nobody has watched for
    /// [`IDLE_STOP`]. Stopping forgets every state, so the next subscriber
    /// sees "Checking…" rather than an old answer.
    fn should_stop(&self) -> bool {
        let mut inner = self.lock();
        let stop = inner.subscribers == 0
            && inner
                .idle_since
                .is_none_or(|since| since.elapsed() >= IDLE_STOP);
        if stop {
            inner.running = false;
            inner.entries.clear();
        }
        stop
    }

    /// How long to wait before the next round.
    fn wait(&self) -> Duration {
        let inner = self.lock();
        match (inner.subscribers, inner.idle_since) {
            (0, Some(since)) => IDLE_STOP.saturating_sub(since.elapsed()).min(EVERY),
            _ => EVERY,
        }
    }
}

fn unprobed(member_id: &str, revoked: bool) -> MeshMemberState {
    MeshMemberState {
        member_id: member_id.to_string(),
        state: revoked.then(|| State::Revoked.as_str().to_string()),
        since: now(),
        ..MeshMemberState::default()
    }
}

/// Every roster computer but this one, and whether it is revoked; `None`
/// outside a mesh.
fn roster(engine: &Engine) -> Option<Vec<(String, bool)>> {
    let policy = engine.mesh_policy()?;
    let me = engine.mesh_identity().ok()?.me.member_id;
    Some(
        policy
            .members
            .iter()
            .filter(|entry| entry.kind == pu_core::mesh::root::MemberKind::Computer)
            .filter(|entry| entry.id != me)
            .map(|entry| {
                (
                    entry.id.clone(),
                    policy.is_revoked(&entry.id, &entry.cert_serial),
                )
            })
            .collect(),
    )
}

async fn run(monitor: Arc<Monitor>, engine: Weak<Engine>) {
    let Some(mut changes) = engine.upgrade().map(|engine| engine.mesh_changes()) else {
        return;
    };
    loop {
        if monitor.should_stop() {
            return;
        }
        let Some(strong) = engine.upgrade() else {
            return;
        };
        round(&monitor, &strong).await;
        drop(strong);
        let wait = monitor.wait();
        super::link::wait_to_retry(&mut changes, Some(wait)).await;
    }
}

/// Probe every roster computer once.
async fn round(monitor: &Arc<Monitor>, engine: &Arc<Engine>) {
    let roster = roster(engine);
    if Monitor::follow(&mut monitor.lock(), roster.as_deref()) {
        let _ = monitor.events.send(Change::Reset);
    }
    let Some(roster) = roster else {
        return;
    };
    let presence = engine.mesh_presence_now();
    futures_util::stream::iter(roster)
        .map(|(member, revoked)| {
            let presence = &presence;
            async move {
                let mut entry = if revoked {
                    MeshMemberState {
                        member_id: member.clone(),
                        state: Some(State::Revoked.as_str().into()),
                        since: now(),
                        error: Some(MeshMemberError {
                            code: crate::engine_state::codes::REVOKED.into(),
                            message: format!("{member} is revoked"),
                        }),
                        ..MeshMemberState::default()
                    }
                } else {
                    probe(engine, &member).await
                };
                entry.last_seen = presence
                    .iter()
                    .find(|seen| seen.member_id == member)
                    .map(|seen| seen.last_seen);
                entry
            }
        })
        .buffer_unordered(PROBES)
        .for_each(|entry| {
            monitor.record(entry);
            std::future::ready(())
        })
        .await;
}

/// One computer's `Health`, over the router, within [`DEADLINE`], with the
/// candidates its last dial skipped and its address on a direct session,
/// whichever side dialled (MESH-ISSUE.54).
pub(crate) async fn probe(engine: &Arc<Engine>, member: &str) -> MeshMemberState {
    let mut entry = health(engine, member).await;
    entry.tried = engine
        .mesh_routes()
        .tried(member)
        .filter(|tried| !tried.is_empty());
    if entry.route.as_deref() != Some("hub") {
        entry.address = engine.mesh_member_address(member);
    }
    entry
}

/// One computer's `Health`, over the router, within [`DEADLINE`].
async fn health(engine: &Arc<Engine>, member: &str) -> MeshMemberState {
    let started = Instant::now();
    let failed = |code: &str, message: String| MeshMemberState {
        member_id: member.to_string(),
        state: Some(State::of_code(code).as_str().into()),
        since: now(),
        error: Some(MeshMemberError {
            code: code.to_string(),
            message,
        }),
        ..MeshMemberState::default()
    };
    let asked = tokio::time::timeout(DEADLINE, async {
        let route = engine.mesh_route(member).await?;
        let (read, mut write, _in_use) = route.open().await?;
        let unreachable = |error: std::io::Error| {
            super::peer::PeerError::new(
                crate::engine_state::codes::PEER_UNREACHABLE,
                error.to_string(),
            )
        };
        write
            .write_all(b"{\"type\":\"health\"}\n")
            .await
            .map_err(unreachable)?;
        let mut line = String::new();
        BufReader::new(read)
            .take(1024 * 1024)
            .read_line(&mut line)
            .await
            .map_err(unreachable)?;
        Ok::<_, super::peer::PeerError>((route, line))
    })
    .await;
    let (route, line) = match asked {
        Err(_) => {
            let mut entry = failed(
                "TIMEOUT",
                format!("no answer within {} s", DEADLINE.as_secs()),
            );
            entry.state = Some(State::Timeout.as_str().into());
            return entry;
        }
        Ok(Err(error)) => return failed(&error.code, error.message),
        Ok(Ok(answered)) => answered,
    };
    let rtt_ms = Some(started.elapsed().as_millis() as u64);
    match serde_json::from_str::<Response>(line.trim()) {
        Ok(Response::HealthReport {
            machine_id,
            daemon_version,
            ..
        }) => {
            if machine_id.as_deref() != Some(member) {
                return failed(
                    crate::engine_state::codes::PEER_IDENTITY,
                    format!(
                        "{member} answered as {}",
                        machine_id.as_deref().unwrap_or("no machine")
                    ),
                );
            }
            MeshMemberState {
                member_id: member.to_string(),
                state: Some(State::Ok.as_str().into()),
                route: Some(route.kind.to_string()),
                rtt_ms,
                since: now(),
                daemon_version,
                policy_version: Some(route.session.peer_policy_version),
                ..MeshMemberState::default()
            }
        }
        Ok(Response::Error { code, message, .. }) => failed(&code, message),
        _ => failed(
            crate::engine_state::codes::PEER_UNREACHABLE,
            "no answer to health".into(),
        ),
    }
}

#[cfg(test)]
impl Monitor {
    pub(crate) fn set_for_test(&self, subscribers: usize, idle_since: Option<Instant>) {
        let mut inner = self.lock();
        inner.subscribers = subscribers;
        inner.idle_since = idle_since;
        inner.running = true;
        inner.entries.insert("m-x".into(), unprobed("m-x", false));
    }

    pub(crate) fn should_stop_for_test(&self) -> bool {
        self.should_stop()
    }

    pub(crate) fn wait_for_test(&self) -> Duration {
        self.wait()
    }

    pub(crate) fn record_for_test(&self, entry: MeshMemberState) {
        self.record(entry);
    }

    pub(crate) fn entries_for_test(&self) -> Vec<MeshMemberState> {
        self.snapshot()
    }
}

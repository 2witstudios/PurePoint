//! Every roster computer's state, route and health, for Devices (C44,
//! `SubscribeMesh`; Rev 2.8.1 ruling 8).
//!
//! - One prober per daemon, whatever the number of subscribers: it runs
//!   while at least one is open and stops [`IDLE_STOP`] after the last one
//!   leaves (R18).
//! - Each round asks every other roster computer for `Health` over the
//!   router (the session the router already holds), at most [`PROBES`] at
//!   once, each within [`DEADLINE`] (C31 ruling 4).
//! - A round runs at once on a mesh change (a policy apply), a wake from
//!   sleep, new interface addresses, a new subscriber, or a member opening
//!   a session to this computer (it has just come online). Otherwise the next one comes
//!   [`EVERY`] after a round that changed something, and twice as long
//!   after each round that changed nothing, up to [`QUIET_EVERY`]: an app
//!   that holds the stream for its lifetime costs no steady network or
//!   battery (MESH-ISSUE.58). Round trips and hub sightings alone are no
//!   change.
//! - An entry is the whole of what is known of one computer; a change
//!   sends the whole entry as an event (no partial merges). Before its
//!   first probe a computer's `state` is `null` ("Checking…"). A revoked
//!   member is `revoked` without a probe.
//! - A computer that leaves the roster, or every computer when this one
//!   leaves the mesh, is dropped, and each subscriber gets a fresh
//!   snapshot without it.
//! - The snapshot carries the pending device joins too, and each change
//!   to that list sends the whole list (Rev 2.8.6 ruling 31). The engine
//!   tells the monitor the list after anything that may change it
//!   ([`Monitor::set_pending`]); an unchanged list sends nothing.
//! - Likewise this computer's device sessions (C45, ruling 33): the
//!   registry tells [`Monitor::set_device_sessions`] on every open and
//!   close. Only this computer's; they never travel to peers.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use pu_core::mesh::reach::State;
use pu_core::protocol::{
    MeshAdmins, MeshDeviceSession, MeshFrame, MeshJoining, MeshMemberError, MeshMemberState,
    PendingMember, ProjectSettings, Response,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::broadcast;

use crate::engine::Engine;

/// How soon the computers are probed again after a round that changed
/// something.
pub const EVERY: Duration = Duration::from_secs(30);
/// The longest wait between rounds while nothing changes.
pub const QUIET_EVERY: Duration = Duration::from_secs(15 * 60);
/// How long the prober outlives its last subscriber.
pub const IDLE_STOP: Duration = Duration::from_secs(60);
/// Probes in flight at once.
pub const PROBES: usize = 8;
/// One probe's deadline (C31).
pub const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Inner {
    entries: BTreeMap<String, MeshMemberState>,
    /// The pending device joins last told (ruling 31); kept while the
    /// prober stops, since no probe finds them.
    pending: Vec<PendingMember>,
    /// This computer's device sessions (ruling 33), as last told.
    device_sessions: Vec<MeshDeviceSession>,
    /// The project settings this computer serves (MESH-PROJ.6).
    project_settings: ProjectSettings,
    /// Every roster member's name, by ID, as last seen: a rename
    /// (MESH-NAME) is a reset, so clients read the roster again.
    names: Option<Vec<(String, String)>>,
    /// This computer's own join, as last told (V8).
    joining: Option<Box<MeshJoining>>,
    /// The admins, and this computer's part, as last told (plan A24).
    admins: MeshAdmins,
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
    /// Computers were dropped, or a member renamed: send a fresh snapshot.
    Reset,
    /// The whole pending list, changed.
    Pending(Vec<PendingMember>),
    /// The whole list of this computer's device sessions, changed.
    DeviceSessions(Vec<MeshDeviceSession>),
    /// The whole project settings document, changed (MESH-PROJ.6).
    ProjectSettings(Box<ProjectSettings>),
    /// This computer's own join, changed (V8).
    Joining(Option<Box<MeshJoining>>),
    /// The admins, or this computer's part, changed (plan A24).
    Admins(MeshAdmins),
}

/// The mesh monitor an engine keeps.
pub struct Monitor {
    inner: Mutex<Inner>,
    events: broadcast::Sender<Change>,
    /// A new subscriber asks for a round at once.
    kick: tokio::sync::Notify,
    /// Rounds run (tests).
    #[cfg(test)]
    rounds: std::sync::atomic::AtomicUsize,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            events: broadcast::channel(256).0,
            kick: tokio::sync::Notify::new(),
            #[cfg(test)]
            rounds: Default::default(),
        }
    }
}

/// An open subscription: the snapshot, then events. Dropping it counts
/// the subscriber out.
pub struct Subscription {
    pub snapshot: Vec<MeshMemberState>,
    /// The pending device joins when it opened (ruling 31).
    pub pending: Vec<PendingMember>,
    /// This computer's device sessions when it opened (ruling 33).
    pub device_sessions: Vec<MeshDeviceSession>,
    /// The project settings when it opened (MESH-PROJ.6).
    pub project_settings: ProjectSettings,
    /// This computer's own join when it opened (V8).
    pub joining: Option<Box<MeshJoining>>,
    /// The admins, and this computer's part, when it opened (plan A24).
    pub admins: MeshAdmins,
    pub events: broadcast::Receiver<Change>,
    monitor: Arc<Monitor>,
}

impl Subscription {
    /// The entries now, for a subscriber that fell behind or whose
    /// computers were dropped.
    pub fn resnapshot(&mut self) -> MeshFrame {
        self.events = self.monitor.events.subscribe();
        let (pending, device_sessions, project_settings, joining, admins) = {
            let inner = self.monitor.lock();
            (
                inner.pending.clone(),
                inner.device_sessions.clone(),
                inner.project_settings.clone(),
                inner.joining.clone(),
                inner.admins.clone(),
            )
        };
        MeshFrame::Snapshot {
            members: self.monitor.snapshot(),
            pending,
            device_sessions,
            project_settings,
            joining,
            admins,
        }
    }

    /// The next frame to send: an entry's event, or a fresh snapshot when
    /// computers were dropped or this subscriber fell behind. `None` once
    /// the monitor is gone.
    pub async fn next(&mut self) -> Option<MeshFrame> {
        use tokio::sync::broadcast::error::RecvError;
        match self.events.recv().await {
            Ok(Change::Entry(entry)) => Some(MeshFrame::Event(entry)),
            Ok(Change::Pending(pending)) => Some(MeshFrame::Pending { pending }),
            Ok(Change::DeviceSessions(sessions)) => Some(MeshFrame::DeviceSessions { sessions }),
            Ok(Change::ProjectSettings(settings)) => Some(MeshFrame::ProjectSettings {
                settings: *settings,
            }),
            Ok(Change::Joining(joining)) => Some(MeshFrame::Joining { joining }),
            Ok(Change::Admins(admins)) => Some(MeshFrame::Admins(admins)),
            Ok(Change::Reset) | Err(RecvError::Lagged(_)) => Some(self.resnapshot()),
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

    /// Remember the roster's names; whether a member seen last time is now
    /// called something else (never on the first look, nor outside a mesh).
    /// Members joining or leaving are not renames: they have their own frames.
    fn follow_names(inner: &mut Inner, names: Option<Vec<(String, String)>>) -> bool {
        let Some(names) = names else {
            inner.names = None;
            return false;
        };
        let Some(before) = inner.names.replace(names) else {
            return false;
        };
        let now = inner.names.as_deref().unwrap_or_default();
        before.iter().any(|(id, name)| {
            now.iter()
                .any(|(other, renamed)| other == id && renamed != name)
        })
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
            let dropped = Self::follow(&mut inner, roster.as_deref());
            if Self::follow_names(&mut inner, names(engine)) || dropped {
                let _ = self.events.send(Change::Reset);
            }
            !std::mem::replace(&mut inner.running, true)
        };
        // Listen before the snapshot is read, so no change falls between.
        let events = self.events.subscribe();
        let snapshot = self.snapshot();
        let (pending, device_sessions, project_settings, joining, admins) = {
            let inner = self.lock();
            (
                inner.pending.clone(),
                inner.device_sessions.clone(),
                inner.project_settings.clone(),
                inner.joining.clone(),
                inner.admins.clone(),
            )
        };
        if start {
            tokio::spawn(run(self.clone(), Arc::downgrade(engine)));
        } else {
            // A running prober may be in a long quiet wait: a new
            // subscriber's snapshot is brought up to date at once.
            self.kick.notify_one();
        }
        Subscription {
            snapshot,
            pending,
            device_sessions,
            project_settings,
            joining,
            admins,
            events,
            monitor: self.clone(),
        }
    }

    /// This computer's device sessions now: subscribers hear the whole list
    /// when it differs from the last one told (ruling 33).
    pub fn set_device_sessions(&self, sessions: Vec<MeshDeviceSession>) {
        let mut inner = self.lock();
        if inner.device_sessions == sessions {
            return;
        }
        inner.device_sessions = sessions.clone();
        let _ = self.events.send(Change::DeviceSessions(sessions));
    }

    /// The pending device joins now: subscribers hear the whole list when
    /// it differs from the last one told (ruling 31).
    pub fn set_pending(&self, pending: Vec<PendingMember>) {
        let mut inner = self.lock();
        if inner.pending == pending {
            return;
        }
        inner.pending = pending.clone();
        let _ = self.events.send(Change::Pending(pending));
    }

    /// This computer's own join now: subscribers hear it when it differs
    /// from the last one told (V8).
    pub fn set_joining(&self, joining: Option<Box<MeshJoining>>) {
        let mut inner = self.lock();
        if inner.joining == joining {
            return;
        }
        inner.joining = joining.clone();
        let _ = self.events.send(Change::Joining(joining));
    }

    /// The admins and this computer's part now: subscribers hear them when
    /// they differ from the last ones told (plan A24).
    pub fn set_admins(&self, admins: MeshAdmins) {
        let mut inner = self.lock();
        if inner.admins == admins {
            return;
        }
        inner.admins = admins.clone();
        let _ = self.events.send(Change::Admins(admins));
    }

    /// The project settings now: subscribers hear the whole document when
    /// it differs from the last one told (MESH-PROJ.6).
    pub fn set_project_settings(&self, settings: &ProjectSettings) {
        let mut inner = self.lock();
        if inner.project_settings == *settings {
            return;
        }
        inner.project_settings = settings.clone();
        let _ = self
            .events
            .send(Change::ProjectSettings(Box::new(settings.clone())));
    }

    /// Record `entry`, keeping `since` while the state is unchanged, and
    /// tell subscribers when anything changed. Returns whether it changed
    /// more than its round trip or hub sighting (which keeps the prober
    /// backing off).
    fn record(&self, mut entry: MeshMemberState) -> bool {
        let mut inner = self.lock();
        let Some(old) = inner.entries.get(&entry.member_id) else {
            // Dropped from the roster meanwhile.
            return false;
        };
        if old.state == entry.state {
            entry.since = old.since;
        }
        // What it last spoke with, while it doesn't answer (plan A25).
        if entry.state.as_deref() != Some(State::Ok.as_str()) {
            entry.needs_update = entry.needs_update.or(old.needs_update);
        }
        if *old == entry {
            return false;
        }
        let telling = |state: &MeshMemberState| MeshMemberState {
            rtt_ms: None,
            last_seen: None,
            ..state.clone()
        };
        let changed = telling(old) != telling(&entry);
        inner.entries.insert(entry.member_id.clone(), entry.clone());
        let _ = self.events.send(Change::Entry(Box::new(entry)));
        changed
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

    /// How long to wait before the next round, `every` while someone
    /// watches.
    fn wait(&self, every: Duration) -> Duration {
        let inner = self.lock();
        match (inner.subscribers, inner.idle_since) {
            (0, Some(since)) => IDLE_STOP.saturating_sub(since.elapsed()).min(every),
            _ => every,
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

/// Every roster member's ID and name, sorted by ID; `None` outside a mesh.
fn names(engine: &Engine) -> Option<Vec<(String, String)>> {
    let policy = engine.mesh_policy()?;
    let mut names: Vec<(String, String)> = policy
        .members
        .iter()
        .map(|entry| (entry.id.clone(), entry.name.clone()))
        .collect();
    names.sort();
    Some(names)
}

/// The wait after a round: [`EVERY`] after one that changed something,
/// else twice the last, up to [`QUIET_EVERY`].
fn next_every(every: Duration, changed: bool) -> Duration {
    if changed {
        EVERY
    } else {
        (every * 2).min(QUIET_EVERY)
    }
}

async fn run(monitor: Arc<Monitor>, engine: Weak<Engine>) {
    let Some((mut changes, mut inbound)) = engine.upgrade().map(|engine| {
        (
            engine.mesh_changes(),
            engine.mesh_sessions().inbound_changes(),
        )
    }) else {
        return;
    };
    // The first wait after the first round is EVERY.
    let mut every = EVERY / 2;
    loop {
        if monitor.should_stop() {
            return;
        }
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let changed = round(&monitor, &strong).await;
        drop(strong);
        every = next_every(every, changed);
        let wait = monitor.wait(every);
        let woken = tokio::select! {
            woken = super::link::wait_to_retry(&mut changes, Some(wait)) => woken,
            opened = inbound.changed() => opened.is_ok(),
            () = monitor.kick.notified() => true,
        };
        if woken {
            every = EVERY / 2;
        }
    }
}

/// Probe every roster computer once. Returns whether anything changed
/// (more than round trips and hub sightings).
async fn round(monitor: &Arc<Monitor>, engine: &Arc<Engine>) -> bool {
    #[cfg(test)]
    monitor
        .rounds
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let roster = roster(engine);
    let mut changed = {
        let mut inner = monitor.lock();
        let dropped = Monitor::follow(&mut inner, roster.as_deref());
        Monitor::follow_names(&mut inner, names(engine)) || dropped
    };
    if changed {
        let _ = monitor.events.send(Change::Reset);
    }
    let Some(roster) = roster else {
        return changed;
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
            changed |= monitor.record(entry);
            std::future::ready(())
        })
        .await;
    changed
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

/// `member`'s answer to `Health` over the router, and the session it came
/// over: proof that it is there now, and of what its version can do.
pub(crate) async fn ask_health(
    engine: &Arc<Engine>,
    member: &str,
) -> Result<(Arc<super::route::Route>, String), super::peer::PeerError> {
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
    Ok((route, line))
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
    let asked = tokio::time::timeout(DEADLINE, ask_health(engine, member)).await;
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
                policy_version: Some(route.session.peer_policy.version),
                needs_update: (!route.session.agreed.reads_added_admins()).then_some(true),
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

    pub(crate) fn rounds_for_test(&self) -> usize {
        self.rounds.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn wait_for_test(&self) -> Duration {
        self.wait(EVERY)
    }

    pub(crate) fn record_for_test(&self, entry: MeshMemberState) -> bool {
        self.record(entry)
    }

    pub(crate) fn entries_for_test(&self) -> Vec<MeshMemberState> {
        self.snapshot()
    }
}

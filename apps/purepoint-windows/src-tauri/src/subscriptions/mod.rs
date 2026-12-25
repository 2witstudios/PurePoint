//! Long-lived daemon subscriptions forwarded to the UI as Tauri events (WIN-5.5).
//!
//! Ports `Services/{DaemonStatusSubscription,DaemonWorkspaceSubscription,DaemonProjectsSubscription}.swift`.
//! Each stream runs on its own connection from [`DaemonClient::connect`]:
//!
//! - [`status`]: `subscribe_status` per project root, raising `status-event`. A dropped
//!   established stream, or [`RetryPolicy::STATUS`]'s fourth failed attempt, raises
//!   `subscription-state` `daemon_lost` and ends the loop (the Swift `onDaemonLost`). A refused
//!   one is opened again for as long as the project is followed.
//! - [`workspace`]: `subscribe_workspace` per project root, raising `workspace-event`; the
//!   app's answers are written on the same connection ([`Subscriptions::answer_workspace`]).
//! - [`projects`]: `subscribe_projects` for the app and for each connected machine, raising
//!   `projects-changed` (a machine's with its `machineId`); it never gives up while running.
//! - [`mesh`]: `subscribe_mesh` on the local daemon (C44), raising `mesh-changed` with each raw
//!   `MeshFrame` for Settings › Machines & devices; it never gives up while running.
//!
//! Every stream also raises `subscription-state` (`subscribed`, `retrying`, `daemon_lost`,
//! `failed`). Stopping a stream aborts its task, which closes its connection.
//!
//! A remote project's status and workspace streams (WIN-8.14) run on its machine's daemon, through
//! its virtual machine socket; their events carry the machine's id (`machineId`) beside the project root,
//! and the running streams are keyed by both. They follow the machine's connection gate
//! (MACH-014, `crate::daemon::gate`): no attempt while the machine is down, a uniformly random
//! 0–1 s after it is back, and a failure while it is down does not count against the stream's
//! retries. A failure while it still looks up waits for the supervisor's next probe. A remote
//! workspace stream that subscribed starts its retry count again. Local streams are unchanged.
//!
//! Tauri surface (front end: `ui/src/services/subscriptions.ts`): commands
//! `subscriptions_start_project`, `subscriptions_stop_project`,
//! `subscriptions_start_projects`, `subscriptions_stop_projects`,
//! `subscriptions_start_machine_projects`, `subscriptions_stop_machine_projects`,
//! `subscriptions_start_mesh`, `subscriptions_stop_mesh` and `subscriptions_answer_workspace`.

pub mod mesh;
pub mod projects;
pub mod status;
pub mod workspace;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{AgentStatusReport, Response, WorkspaceAnswer, WorkspaceCommand};
use pu_core::types::WorktreeEntry;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tokio::task::JoinHandle;

use crate::daemon::DaemonState;
use crate::daemon::client::{DaemonClient, DaemonError, LineReader, parse};
use crate::daemon::gate::MachineGate;
use crate::daemon::machine::MachineClients;

pub const STATUS_EVENT: &str = "status-event";
pub const WORKSPACE_EVENT: &str = "workspace-event";
pub const PROJECTS_EVENT: &str = "projects-changed";
pub const MESH_EVENT: &str = "mesh-changed";
pub const STATE_EVENT: &str = "subscription-state";

/// Reconnect timing, as each Swift subscription hard-codes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// First backoff; doubled after every failure up to `max`.
    pub initial: Duration,
    pub max: Duration,
    /// Failures after which the loop gives up (`maxRetries`); `None` never gives up.
    pub max_retries: Option<u32>,
    /// Consecutive failures after which a daemon that never answered counts as lost
    /// (`retriesBeforeDaemonLost`); `None` never reports `daemon_lost`.
    pub daemon_lost_after: Option<u32>,
}

impl RetryPolicy {
    /// `DaemonStatusSubscription`: 0.5 s doubling to 5 s, lost after 4 (~3.5 s).
    pub const STATUS: Self = Self {
        initial: Duration::from_millis(500),
        max: Duration::from_secs(5),
        max_retries: None,
        daemon_lost_after: Some(4),
    };
    /// A status stream the daemon refuses: 0.5 s doubling to 30 s, forever.
    pub const STATUS_REFUSED: Self = Self {
        initial: Duration::from_millis(500),
        max: Duration::from_secs(30),
        max_retries: None,
        daemon_lost_after: None,
    };
    /// The workspace stream: 0.5 s doubling to 5 s, 20 retries.
    pub const WORKSPACE: Self = Self {
        initial: Duration::from_millis(500),
        max: Duration::from_secs(5),
        max_retries: Some(20),
        daemon_lost_after: None,
    };
    /// `DaemonProjectsSubscription`: 0.5 s doubling to 10 s, forever.
    pub const PROJECTS: Self = Self {
        initial: Duration::from_millis(500),
        max: Duration::from_secs(10),
        max_retries: None,
        daemon_lost_after: None,
    };
}

/// The policies a [`Subscriptions`] uses (tests shorten them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policies {
    pub status: RetryPolicy,
    pub status_refused: RetryPolicy,
    pub workspace: RetryPolicy,
    pub projects: RetryPolicy,
}

impl Default for Policies {
    fn default() -> Self {
        Self {
            status: RetryPolicy::STATUS,
            status_refused: RetryPolicy::STATUS_REFUSED,
            workspace: RetryPolicy::WORKSPACE,
            projects: RetryPolicy::PROJECTS,
        }
    }
}

/// Which stream a `subscription-state` event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionKind {
    Status,
    Workspace,
    Projects,
    Mesh,
}

/// A stream's state change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SubscriptionState {
    /// The daemon confirmed the subscription.
    Subscribed,
    /// Attempt `attempt` failed; the next one starts after `delay_ms`.
    Retrying {
        attempt: u32,
        delay_ms: u64,
        message: String,
    },
    /// The daemon went away (status only): the loop has ended. The UI ensures a daemon,
    /// inits the project and starts the subscriptions again (`ProjectState.startWatching`).
    DaemonLost,
    /// The loop has ended: the daemon refused the subscription or the retries ran out.
    Failed { message: String },
}

/// `subscription-state` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateChange {
    pub kind: SubscriptionKind,
    /// `None` for the projects stream.
    pub project_root: Option<String>,
    #[serde(flatten)]
    pub state: SubscriptionState,
}

/// What a subscription raises; `name()` is the Tauri event, the value its payload.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum SubscriptionEvent {
    /// `status-event`: a project's full status (`status_event`).
    Status {
        project_root: String,
        worktrees: Vec<WorktreeEntry>,
        agents: Vec<AgentStatusReport>,
    },
    /// `workspace-event`: a workspace command for the app to apply and answer
    /// (`workspace_event`).
    Workspace {
        project_root: String,
        request_id: String,
        caller: Option<String>,
        workspace: Option<String>,
        command: WorkspaceCommand,
    },
    /// `projects-changed`: the daemon's registered roots (`projects_changed`), with each root's
    /// git identity (MESH-PROJ.1, protocol 23) when the daemon sends it, in the roots' order; an
    /// older daemon sends none and the front end reads them from `inventory(kind: projects)`.
    Projects {
        projects: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        identities: Option<Vec<pu_core::protocol::ProjectIdentityEntry>>,
    },
    /// `mesh-changed`: one `SubscribeMesh` frame (C44), as the daemon sent it.
    Mesh(pu_core::protocol::MeshFrame),
    /// `subscription-state`.
    State(StateChange),
    /// Any of the above from a machine's daemon: the event's own fields plus `machineId`.
    Remote(RemoteEvent),
}

/// A machine's subscription event: the local event's payload with `machineId` added.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteEvent {
    #[serde(skip)]
    name: &'static str,
    #[serde(flatten)]
    payload: serde_json::Map<String, serde_json::Value>,
}

impl RemoteEvent {
    /// `event`, tagged as coming from `machine_id`'s daemon.
    pub fn new(machine_id: &str, event: &SubscriptionEvent) -> Self {
        let mut payload = match serde_json::to_value(event) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        payload.insert("machineId".into(), machine_id.into());
        Self {
            name: event.name(),
            payload,
        }
    }

    /// The machine's id.
    pub fn machine_id(&self) -> Option<&str> {
        self.payload.get("machineId").and_then(|v| v.as_str())
    }
}

impl SubscriptionEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status { .. } => STATUS_EVENT,
            Self::Workspace { .. } => WORKSPACE_EVENT,
            Self::Projects { .. } => PROJECTS_EVENT,
            Self::Mesh(_) => MESH_EVENT,
            Self::State(_) => STATE_EVENT,
            Self::Remote(remote) => remote.name,
        }
    }
}

/// The running streams' key: the root, qualified by its machine (the front end's project key).
fn project_key(project_root: &str, machine_id: Option<&str>) -> String {
    match machine_id {
        Some(machine) => format!("machine:{}:{project_root}", machine.to_ascii_lowercase()),
        None => project_root.to_owned(),
    }
}

/// Delivers events (the app emits them to every window).
pub type Emit = Arc<dyn Fn(SubscriptionEvent) + Send + Sync>;

fn emit_state(
    emit: &Emit,
    kind: SubscriptionKind,
    project_root: Option<&str>,
    state: SubscriptionState,
) {
    emit(SubscriptionEvent::State(StateChange {
        kind,
        project_root: project_root.map(str::to_owned),
        state,
    }));
}

/// Why one connection's stream ended.
#[derive(Debug)]
enum Failure {
    /// Reconnect after the backoff (the Swift catch-all).
    Retry(DaemonError),
    /// The daemon refused the subscription.
    Fatal(String),
}

/// The next reply: the outer error is a closed or broken stream, the inner one a line
/// that did not parse (or `BUSY`).
async fn next_reply(reader: &mut LineReader) -> Result<Result<Response, DaemonError>, DaemonError> {
    match reader.next_line().await {
        Ok(Some(line)) => Ok(parse(line)),
        Ok(None) => Err(DaemonError::Eof),
        Err(e) => Err(DaemonError::Io(format!(
            "Reading from the daemon failed: {e}"
        ))),
    }
}

/// The retry bookkeeping shared by the three loops.
struct Retries {
    policy: RetryPolicy,
    backoff: Duration,
    count: u32,
}

impl Retries {
    fn new(policy: RetryPolicy) -> Self {
        Self {
            policy,
            backoff: policy.initial,
            count: 0,
        }
    }

    /// Count a failure; false once the retries ran out.
    fn fail(&mut self) -> bool {
        self.count += 1;
        self.policy.max_retries.is_none_or(|max| self.count <= max)
    }

    fn daemon_lost(&self) -> bool {
        self.policy.daemon_lost_after == Some(self.count)
    }

    fn retrying(&self, error: &impl std::fmt::Display) -> SubscriptionState {
        SubscriptionState::Retrying {
            attempt: self.count,
            delay_ms: u64::try_from(self.backoff.as_millis()).unwrap_or(u64::MAX),
            message: error.to_string(),
        }
    }

    async fn sleep(&mut self) {
        tokio::time::sleep(self.backoff).await;
        self.backoff = (self.backoff * 2).min(self.policy.max);
    }
}

/// A remote stream's connection gate (MACH-014); a local stream has none and is unaffected.
struct Gated {
    gate: Option<MachineGate>,
    /// The gate's confirmation count when the last attempt failed.
    failed_at: Option<u64>,
}

impl Gated {
    fn new(client: &DaemonClient) -> Self {
        Self {
            gate: client.gate(),
            failed_at: None,
        }
    }

    fn is_remote(&self) -> bool {
        self.gate.is_some()
    }

    /// Wait until the machine allows an attempt, plus the resume jitter if it had to wait.
    async fn before_attempt(&mut self) {
        if let Some(gate) = &self.gate {
            gate.resume(self.failed_at.take()).await;
        }
    }

    /// Record a failed attempt; whether it counts against the stream's retries: not while
    /// the machine is down, since then the machine failed, not the stream.
    fn failure_counts(&mut self) -> bool {
        let Some(gate) = &self.gate else {
            return true;
        };
        let state = gate.state();
        self.failed_at = Some(state.confirmed);
        state.open
    }
}

struct ProjectSubscriptions {
    status: JoinHandle<()>,
    workspace: JoinHandle<()>,
    answers: workspace::AnswerWriter,
}

impl Drop for ProjectSubscriptions {
    fn drop(&mut self) {
        self.status.abort();
        self.workspace.abort();
    }
}

#[derive(Default)]
struct Running {
    projects: HashMap<String, ProjectSubscriptions>,
    list: Option<JoinHandle<()>>,
    /// Each machine's projects list, by its lowercased id.
    machine_lists: HashMap<String, JoinHandle<()>>,
    /// The local daemon's mesh stream (C44).
    mesh: Option<JoinHandle<()>>,
}

/// The app's running subscriptions (Tauri state).
pub struct Subscriptions {
    emit: Emit,
    policies: Policies,
    running: Mutex<Running>,
}

impl Subscriptions {
    pub fn new(emit: Emit, policies: Policies) -> Self {
        Self {
            emit,
            policies,
            running: Mutex::new(Running::default()),
        }
    }

    /// Subscriptions that emit to every window of `app`.
    pub fn for_app(app: AppHandle) -> Self {
        Self::new(
            Arc::new(move |event: SubscriptionEvent| {
                let _ = app.emit(event.name(), &event);
            }),
            Policies::default(),
        )
    }

    /// Emits `machine`'s events with its (lowercased) id.
    fn machine_emit(&self, machine: &str) -> Emit {
        let emit = self.emit.clone();
        let machine_id = machine.to_ascii_lowercase();
        Arc::new(move |event: SubscriptionEvent| {
            emit(SubscriptionEvent::Remote(RemoteEvent::new(
                &machine_id,
                &event,
            )));
        })
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Start `project_root`'s status and workspace subscriptions, replacing any running ones
    /// (`ProjectState.startStatusSubscription` and `startWorkspaceSubscription`). Must be called
    /// inside a Tokio runtime.
    pub fn start_project(&self, client: &DaemonClient, project_root: &str) {
        self.start_project_on(client, project_root, None);
    }

    /// [`Self::start_project`] on `machine_id`'s daemon when given: its events carry the id.
    pub fn start_project_on(
        &self,
        client: &DaemonClient,
        project_root: &str,
        machine_id: Option<&str>,
    ) {
        let emit = match machine_id {
            None => self.emit.clone(),
            Some(machine) => self.machine_emit(machine),
        };
        let answers = workspace::AnswerWriter::default();
        let status = tokio::spawn(status::run(
            client.clone(),
            project_root.to_owned(),
            self.policies.status,
            self.policies.status_refused,
            emit.clone(),
        ));
        let workspace = tokio::spawn(workspace::run(
            client.clone(),
            project_root.to_owned(),
            self.policies.workspace,
            emit,
            answers.clone(),
        ));
        let previous = self.running().projects.insert(
            project_key(project_root, machine_id),
            ProjectSubscriptions {
                status,
                workspace,
                answers,
            },
        );
        drop(previous);
    }

    /// Stop `project_root`'s subscriptions; false if none were running.
    pub fn stop_project(&self, project_root: &str) -> bool {
        self.stop_project_on(project_root, None)
    }

    /// Stop a project's subscriptions on `machine_id`'s daemon (or the local one).
    pub fn stop_project_on(&self, project_root: &str, machine_id: Option<&str>) -> bool {
        let removed = self
            .running()
            .projects
            .remove(&project_key(project_root, machine_id));
        removed.is_some()
    }

    /// Follow the registered projects unless already following them
    /// (`AppState.followLocalProjects`): `before` runs first (the app ensures a daemon).
    /// False if it was already running. Must be called inside a Tokio runtime.
    pub fn start_projects(
        &self,
        client: &DaemonClient,
        before: impl Future<Output = ()> + Send + 'static,
    ) -> bool {
        let mut running = self.running();
        if running
            .list
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return false;
        }
        let run = projects::run(client.clone(), self.policies.projects, self.emit.clone());
        running.list = Some(tokio::spawn(async move {
            before.await;
            run.await;
        }));
        true
    }

    /// Stop following the registered projects; false if it was not running.
    pub fn stop_projects(&self) -> bool {
        let task = self.running().list.take();
        task.map(|task| task.abort()).is_some()
    }

    /// Follow the local daemon's mesh stream (C44) unless already following it: `before` runs
    /// first (the app ensures a daemon). False if it was already running. Must be called inside
    /// a Tokio runtime.
    pub fn start_mesh(
        &self,
        client: &DaemonClient,
        before: impl Future<Output = ()> + Send + 'static,
    ) -> bool {
        let mut running = self.running();
        if running
            .mesh
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return false;
        }
        let run = mesh::run(client.clone(), self.policies.projects, self.emit.clone());
        running.mesh = Some(tokio::spawn(async move {
            before.await;
            run.await;
        }));
        true
    }

    /// Stop following the mesh stream; false if it was not running.
    pub fn stop_mesh(&self) -> bool {
        let task = self.running().mesh.take();
        task.map(|task| task.abort()).is_some()
    }

    /// Follow `machine_id`'s registered projects and their identities (C16 upstream included)
    /// on its daemon, through the relay, unless already following them. Its `projects-changed`
    /// events carry the machine's id. False if it was already running. Must be called inside a
    /// Tokio runtime.
    pub fn start_projects_on(&self, client: &DaemonClient, machine_id: &str) -> bool {
        let key = machine_id.to_ascii_lowercase();
        let mut running = self.running();
        if running
            .machine_lists
            .get(&key)
            .is_some_and(|task| !task.is_finished())
        {
            return false;
        }
        let task = tokio::spawn(projects::run(
            client.clone(),
            self.policies.projects,
            self.machine_emit(machine_id),
        ));
        running.machine_lists.insert(key, task);
        true
    }

    /// Stop following `machine_id`'s projects; false if it was not running.
    pub fn stop_projects_on(&self, machine_id: &str) -> bool {
        let task = self
            .running()
            .machine_lists
            .remove(&machine_id.to_ascii_lowercase());
        task.map(|task| task.abort()).is_some()
    }

    /// Write the app's answer to workspace request `request_id` on `project_root`'s
    /// workspace connection (on `machine_id`'s daemon, or the local one); false when it has
    /// none or the write failed.
    pub async fn answer_workspace(
        &self,
        project_root: &str,
        machine_id: Option<&str>,
        request_id: &str,
        answer: WorkspaceAnswer,
    ) -> bool {
        let writer = self
            .running()
            .projects
            .get(&project_key(project_root, machine_id))
            .map(|subs| subs.answers.clone());
        match writer {
            Some(writer) => writer.answer(project_root, request_id, answer).await,
            None => false,
        }
    }

    /// Stops every project's subscriptions and the projects list (the page that started them
    /// reloaded or its renderer crashed). Returns how many project subscriptions stopped.
    pub fn stop_all(&self) -> usize {
        let (projects, list, machine_lists, mesh) = {
            let mut running = self.running();
            let projects: Vec<_> = running.projects.drain().collect();
            let machine_lists: Vec<_> = running
                .machine_lists
                .drain()
                .map(|(_, task)| task)
                .collect();
            (
                projects,
                running.list.take(),
                machine_lists,
                running.mesh.take(),
            )
        };
        for task in list.into_iter().chain(mesh) {
            task.abort();
        }
        for task in machine_lists {
            task.abort();
        }
        projects.len()
    }

    /// Roots with running status and workspace subscriptions.
    pub fn project_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = self.running().projects.keys().cloned().collect();
        roots.sort();
        roots
    }
}

/// Start (or restart) a project's status and workspace subscriptions, on `machine_id`'s daemon
/// when given.
#[tauri::command]
pub async fn subscriptions_start_project(
    daemon: State<'_, DaemonState>,
    machines: State<'_, MachineClients>,
    subscriptions: State<'_, Subscriptions>,
    project_root: String,
    machine_id: Option<String>,
) -> Result<(), DaemonError> {
    match machine_id {
        Some(machine) => subscriptions.start_project_on(
            &machines.client(&machine),
            &project_root,
            Some(&machine),
        ),
        None => {
            crate::files::roots::global().add(&project_root);
            subscriptions.start_project(daemon.ready_lifecycle().await?.client(), &project_root)
        }
    }
    Ok(())
}

/// Stop a project's subscriptions; false if none were running.
#[tauri::command]
pub fn subscriptions_stop_project(
    subscriptions: State<'_, Subscriptions>,
    project_root: String,
    machine_id: Option<String>,
) -> bool {
    subscriptions.stop_project_on(&project_root, machine_id.as_deref())
}

/// Follow the daemon's registered projects, starting the daemon first if needed.
#[tauri::command]
pub async fn subscriptions_start_projects(
    daemon: State<'_, DaemonState>,
    subscriptions: State<'_, Subscriptions>,
) -> Result<bool, DaemonError> {
    let lifecycle = daemon.ready_lifecycle().await?;
    let client = lifecycle.client().clone();
    Ok(subscriptions.start_projects(&client, async move {
        let _ = lifecycle.ensure_daemon().await;
    }))
}

/// Stop following the registered projects.
#[tauri::command]
pub fn subscriptions_stop_projects(subscriptions: State<'_, Subscriptions>) -> bool {
    subscriptions.stop_projects()
}

/// Follow the local daemon's mesh stream (C44), starting the daemon first if needed; false if
/// already following it.
#[tauri::command]
pub async fn subscriptions_start_mesh(
    daemon: State<'_, DaemonState>,
    subscriptions: State<'_, Subscriptions>,
) -> Result<bool, DaemonError> {
    let lifecycle = daemon.ready_lifecycle().await?;
    let client = lifecycle.client().clone();
    Ok(subscriptions.start_mesh(&client, async move {
        let _ = lifecycle.ensure_daemon().await;
    }))
}

/// Stop following the mesh stream.
#[tauri::command]
pub fn subscriptions_stop_mesh(subscriptions: State<'_, Subscriptions>) -> bool {
    subscriptions.stop_mesh()
}

/// Follow a machine's registered projects and identities on its daemon (through the relay);
/// false if already following them.
#[tauri::command]
pub async fn subscriptions_start_machine_projects(
    machines: State<'_, MachineClients>,
    subscriptions: State<'_, Subscriptions>,
    machine_id: String,
) -> Result<bool, DaemonError> {
    // Async so the stream is spawned on the Tokio runtime (sync commands run on the main thread).
    Ok(subscriptions.start_projects_on(&machines.client(&machine_id), &machine_id))
}

/// Stop following a machine's registered projects.
#[tauri::command]
pub fn subscriptions_stop_machine_projects(
    subscriptions: State<'_, Subscriptions>,
    machine_id: String,
) -> bool {
    subscriptions.stop_projects_on(&machine_id)
}

/// Answer a workspace command on a project's workspace subscription; false when it has none.
#[tauri::command]
pub async fn subscriptions_answer_workspace(
    subscriptions: State<'_, Subscriptions>,
    project_root: String,
    request_id: String,
    answer: WorkspaceAnswer,
    machine_id: Option<String>,
) -> Result<bool, DaemonError> {
    Ok(subscriptions
        .answer_workspace(&project_root, machine_id.as_deref(), &request_id, answer)
        .await)
}

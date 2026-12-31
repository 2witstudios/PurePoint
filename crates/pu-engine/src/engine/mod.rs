mod agent_lifecycle;
pub(crate) use mesh::{addressed_agent, configured_hub_addresses};
mod attach_file;
mod build_cache;
mod calling;
mod channel_removal;
mod chat;
mod chat_actions;
mod commit_checks;
pub use chat_actions::{ActionContext, ActionFuture, ActionRoute};
mod confirmed;
#[cfg(all(test, windows))]
mod conpty_tests;
mod control;
mod definitions;
mod finished_output;
mod fs_ops;
mod git_identity;
mod guardian_link;
mod had_a_say;
mod helpers;
mod inventory;
mod launch_runs;
mod let_in;
pub use control::{ControlError, ControlView, InputAck, SequencedInput};
mod machine_home;
mod machine_identity;
mod machine_stats;
pub(crate) mod machine_update;
mod mesh;
mod mesh_admin;
mod mesh_devices;
mod mesh_role;
pub(crate) mod own_tools;
mod placement;
pub use machine_identity::MachineIdentityState;
pub(crate) use mesh::computer_name;
#[cfg(all(test, unix))]
mod naming_tests;
mod point_guard_names;
mod point_guard_removal;
mod pr_watch;
mod project_settings;
mod projects_push;
mod pty_operations;
mod push;
pub(crate) use push::agent_name;
mod ssh_removal;
pub(crate) mod workspace_context;
pub(crate) use launch_runs::RunLauncher;
pub(crate) use pty_operations::{
    AttachmentCursor, AttachmentUpdate, NeedsRoom, OutputRoom, PtySize,
};
mod launch;
mod locations;
mod mirror;
mod opencode_server;
mod reach;
mod read;
mod session_repair;
mod skills;
mod source;
mod spawn;
mod status;
mod status_feed;
mod subscriptions;
mod terminal_names;
pub use subscriptions::WorkspaceRequest;
mod trigger_executor;
mod trigger_state;
mod triggers;
mod upkeep;
mod worktree_migration;
mod worktree_ops;
mod worktree_relocation;
mod worktree_setup;

#[cfg(test)]
use session_repair::repair_session_file;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, RwLock};

use pu_core::canon::same_path;
use pu_core::config;
use pu_core::protocol::{AgentConfigInfo, PROTOCOL_VERSION, Request, Response};
use pu_core::types::{Manifest, format_launch_args};
use tokio::sync::OnceCell;

use crate::parts::{Parts, TooLarge, send_inventory, send_records};
use crate::principal::{Launcher, Principal};
use crate::pty_manager::{AgentHandle, NativePtyHost};
#[cfg(unix)]
use crate::pty_manager::{descendants_from_tree, snapshot_process_tree};
use pu_transport::budget::Making;

pub(crate) type LoginEnvironment = OnceCell<Vec<(String, String)>>;

/// Parameters for spawning an agent, extracted to avoid too many positional args.
pub(super) struct SpawnParams {
    project_root: String,
    prompt: String,
    agent_type: String,
    name: Option<String>,
    base: Option<String>,
    parent_worktree_id: Option<String>,
    root: bool,
    worktree: Option<String>,
    terminal_command: Option<String>,
    /// Launch the bare command, ignoring configured launch args. One-off override;
    /// does not affect resume (resume always reads from config).
    no_auto: bool,
    /// Extra CLI args from --agent-args, appended after launch args.
    extra_args: Vec<String>,
    plan_mode: bool,
    /// A trigger preset to add to the new chat.
    trigger: Option<String>,
    /// The app tab the agent is for, stored on its manifest entry.
    placement: Option<pu_core::types::SpawnPlacement>,
    /// Chat or terminal; unset uses the configured mode or capability-based default.
    mode: Option<pu_core::types::AgentMode>,
    /// Fetch the base before creating a new worktree (C6): the request's
    /// `fetch_base` unless `allow_local_base` overrides it.
    fetch_base: bool,
    /// Start a new worktree at exactly this commit, from this computer's
    /// sources (MESH-BRIDGE, see `source`).
    base_commit: Option<String>,
    /// Launched for another computer in the mesh: on macOS its run
    /// disclaims responsibility (C14 Rev 2.2.6).
    launched_by: Launcher,
    /// The role to start it in; without one, that of who asks.
    role: Option<String>,
}

// Project root, agent type, and the configured command at the time of the spawn.
type ChatFallbackKey = (String, String, String);
type ProbeFlights =
    std::sync::Mutex<HashMap<String, Weak<Mutex<Option<pu_core::protocol::AgentHealth>>>>>;
type WorktreeActivity = std::sync::Mutex<HashMap<(String, String), Weak<RwLock<()>>>>;

#[cfg(test)]
type EarlyChatStartProbe = (
    tokio::sync::oneshot::Sender<bool>,
    tokio::sync::oneshot::Sender<()>,
);

/// Told once a worktree's agents are stopped; the deletion then waits.
#[cfg(test)]
type WorktreeDeleteProbe = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// The longest the login shell may take to report its environment, and so
/// the longest any background work that waits on it, like probe warm-up,
/// may run.
pub(crate) const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Engine {
    /// Opened once at startup (MESH-ID); unset when there is none.
    /// Replaced only when a removed machine joins a mesh again (V8).
    machine_identity: std::sync::RwLock<Option<MachineIdentityState>>,
    /// The `.pu` directory that identity is kept in.
    machine_identity_home: std::sync::OnceLock<std::path::PathBuf>,
    /// The person's skill folders, when this daemon keeps them (the default
    /// socket's); see `init_skills`.
    skill_home: std::sync::OnceLock<pu_core::skills::SkillHome>,
    /// One skills change at a time: the merge, installs, links and the hub's
    /// edits all move folders.
    skills_lock: Arc<std::sync::Mutex<()>>,
    /// One change at a time to the saved agents and swarms, together with what
    /// is checked before it.
    saving_definitions: tokio::sync::Mutex<()>,
    /// This computer's mesh state (MESH-ROOT); unset without a state home.
    mesh: std::sync::OnceLock<pu_core::mesh::store::MeshStore>,
    /// Every member's last published wake interfaces (C51).
    mesh_wake: crate::mesh::wake::WakeBook,
    /// A restart asked for by `daemon_restart` or an update (C51).
    restart: mesh_admin::RestartSignal,
    /// The last update of this machine, and the desktop app that installs
    /// them (C51).
    updates: machine_update::Updates,
    /// The mesh audit's writer thread, started by the first line.
    mesh_audit_writer: std::sync::OnceLock<crate::audit::AuditWriter>,
    /// What this machine's agents did.
    agents_audit: Arc<crate::audit::AgentsAudit>,
    /// Set once the app has to prove what only the person may ask.
    #[cfg(any(target_os = "macos", test))]
    app_proofs: std::sync::OnceLock<Arc<crate::app_proof::AppProofs>>,
    /// Set once what only the person may ask has to come from the app here.
    #[cfg(windows)]
    the_app: std::sync::OnceLock<crate::desktop_app::TheApp>,
    /// Whom agents let into the mesh.
    let_in_notes: let_in::Notes,
    /// Who may answer for the person here.
    confirming: confirmed::Confirming,
    had_a_say: had_a_say::HadASay,
    /// What each agent may do.
    roles: crate::roles::Roles,
    /// Revoked mesh members' principal keys (C20).
    revocations: mesh::Revocations,
    /// Held across every mesh request that changes the mesh state, so two
    /// never edit the policy at once (P1 gate A2; the store's file lock
    /// covers the CLI).
    mesh_edits: tokio::sync::Mutex<()>,
    /// How many times a machine was stopped being an admin here: one asked
    /// for while another is still being made an admin wins (plan A20).
    mesh_admin_stops: std::sync::atomic::AtomicU64,
    /// Live mesh sessions, both directions (C22).
    mesh_sessions: Arc<crate::mesh::sessions::Sessions>,
    mesh_budget: pu_transport::budget::Budget,
    /// Live device sessions (C45).
    mesh_device_sessions: Arc<crate::mesh::device::DeviceSessions>,
    /// Outbound mesh sessions, one per member (C22).
    mesh_routes: crate::mesh::route::Routes,
    /// How many times a request's project was resolved (tests).
    #[cfg(test)]
    pub(crate) project_resolutions: std::sync::atomic::AtomicUsize,
    /// The mesh listener while this computer is in a mesh (C21).
    mesh_listener: std::sync::Mutex<Option<crate::mesh::edge::Listener>>,
    /// The virtual machine sockets the last reconcile could not bind (C41).
    unbound_machine_sockets: std::sync::Mutex<Vec<pu_core::protocol::UnboundMachineSocket>>,
    /// This computer's session identity and TLS server configuration, read
    /// once and kept until the mesh state changes or the certificate
    /// expires (review #3).
    mesh_edge: std::sync::Mutex<Option<crate::mesh::EdgeState>>,
    /// DNS-SD browsing (and advertising, through the listener) while this
    /// computer is in a mesh (C23).
    mesh_discovery: std::sync::Mutex<Option<Arc<crate::mesh::discovery::Discovery>>>,
    /// This engine, for the listener started by a create or join.
    mesh_self: std::sync::OnceLock<std::sync::Weak<Engine>>,
    /// Bumped on every change of the mesh state (policy, membership), for
    /// the link and the hub to react (C35, C36).
    mesh_changed: tokio::sync::watch::Sender<u64>,
    /// This member's link to the hub (C35).
    mesh_link: crate::mesh::link::LinkState,
    /// Which policy each machine is known to hold (V9).
    mesh_spread: crate::mesh::spread::Spread,
    /// Every roster computer's state for Devices (C44).
    mesh_monitor: Arc<crate::mesh::monitor::Monitor>,
    /// The hub-side project settings this computer serves, read from disk
    /// on first use (MESH-PROJ.6).
    project_settings: std::sync::Mutex<Option<pu_core::protocol::ProjectSettings>>,
    /// The links this computer holds while it is the hub (C35).
    mesh_hub_links: crate::mesh::link::HubLinks,
    /// The splices waiting for a dial-back (C34).
    mesh_splices: crate::mesh::hub::Splices,
    /// The link and handover tasks run once per engine.
    mesh_link_task: std::sync::OnceLock<()>,
    /// Dial-back admission while no listener runs (C34).
    mesh_dial_back: std::sync::OnceLock<Arc<crate::mesh::edge::Accepting>>,
    /// `meshPort`, read once (it takes a daemon restart to change).
    mesh_port: std::sync::OnceLock<u16>,
    /// Device invites, enrolment caps and joins announced here (C46).
    mesh_enrolment: crate::mesh::enroll::Enrolment,
    /// This machine's own join, while it waits (V8).
    mesh_join_wait: crate::mesh::join::JoinWait,
    /// How many times call candidates were resolved (tests).
    #[cfg(test)]
    pub(crate) mesh_resolutions: std::sync::atomic::AtomicUsize,
    /// Durable runs, control and operations (MESH-STATE); unset when the
    /// daemon has no state home (most unit tests).
    engine_state: std::sync::OnceLock<crate::engine_state::EngineState>,
    /// Each agent's current run as status reports it, kept in step with
    /// `engine_state` so status never waits on the database.
    run_states: Arc<std::sync::Mutex<HashMap<String, pu_core::protocol::AgentRunState>>>,
    /// Per-agent control locks and active writers (C13).
    controls: control::Controls,
    /// The run guardian's state (C14).
    guardian: Arc<guardian_link::GuardianLink>,
    sizes: Mutex<HashMap<String, pty_operations::SizeState>>,
    signal_states: crate::signals::SignalStates,
    push: Arc<crate::push::PushService>,
    native_sources: Arc<crate::signals::NativeSources>,
    project_registry_path: Option<std::path::PathBuf>,
    project_registry_updates: Arc<Mutex<()>>,
    /// `$HOME` at startup. It, its ancestors and `/` are never projects.
    home: Option<std::path::PathBuf>,
    /// The machine Home's private folder, canonical since startup.
    machine_home_state: Option<std::path::PathBuf>,
    machine_home: OnceCell<machine_home::MachineHome>,
    home_launch_admission: Mutex<()>,
    start_time: Instant,
    pty_host: NativePtyHost,
    sessions: Arc<Mutex<HashMap<String, AgentHandle>>>,
    pending_initial_inputs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// Spawns share access until they register. Removal claims exclusive access.
    worktree_activity: WorktreeActivity,
    /// Per-agent locks so concurrent sends/triggers never interleave keystrokes.
    delivery_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Per-agent input written outside prompt delivery.
    other_input: Arc<std::sync::Mutex<HashMap<String, Arc<crate::delivery::OtherInput>>>>,
    login_env: Arc<LoginEnvironment>,
    reaped_projects: Arc<std::sync::Mutex<HashSet<String>>>,
    /// Recent canonical forms of project roots requests named (MESH-ISSUE.52).
    canonical_roots: std::sync::Mutex<HashMap<String, (String, std::time::Instant)>>,
    /// Per-project queues carrying workspace commands to the apps, oldest subscriber first.
    workspace_channels: Arc<
        Mutex<HashMap<String, Vec<tokio::sync::mpsc::Sender<subscriptions::WorkspaceRequest>>>>,
    >,
    /// Workspace commands waiting for an app's answer, by request id.
    workspace_waiters: Arc<
        std::sync::Mutex<
            HashMap<String, tokio::sync::oneshot::Sender<pu_core::protocol::WorkspaceAnswer>>,
        >,
    >,
    workspace_seq: std::sync::atomic::AtomicU64,
    /// Per-project broadcast channels for status push updates.
    status_channels: Arc<Mutex<HashMap<String, tokio::sync::broadcast::Sender<()>>>>,
    /// Per-project status feeds: one build per change, sent to every subscriber.
    status_feeds: status_feed::StatusFeeds,
    /// Projects added with `Init` and not removed since — background upkeep scans these —
    /// in the order clients show them.
    project_registry: Arc<std::sync::Mutex<inventory::ProjectRegistry>>,
    project_activity: Arc<std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>>,
    /// Signalled whenever a project is added, removed or reordered in the
    /// registry, or a registered project's git identity changes.
    /// The project list push, coalesced per daemon (MESH-ISSUE.25).
    projects_changed: projects_push::ProjectsPush,
    /// Registered projects' git identities, refreshed by watching `.git`.
    git_identities: Arc<git_identity::GitIdentities>,
    /// Clones in flight, by request ID; signalled to cancel one.
    clones: placement::Clones,
    /// Keys local-only projects (D-H16); read lazily from `install_id_path`.
    install_id: std::sync::OnceLock<String>,
    /// `<daemon state dir>/install-id`; `None` keeps a per-engine random ID.
    install_id_path: Option<std::path::PathBuf>,
    /// Whether startup finished checking the legacy registry for removals.
    registry_scan_done: tokio::sync::watch::Sender<bool>,
    /// Agents with a resume in progress, so two resumes of one agent can never
    /// both spawn `claude --resume` on the same transcript.
    resuming: Arc<std::sync::Mutex<HashSet<String>>>,
    /// Pids of the agent processes daemon teardown is killing. Those agents
    /// must stay resumable, so their exits are not recorded as Broken; any
    /// other exit (including one that happened just before teardown) is.
    shutdown_killed: Arc<std::sync::Mutex<HashSet<u32>>>,
    /// Live chat agents by agent id. Never held across an await.
    chats: Arc<std::sync::Mutex<HashMap<String, Arc<crate::chat::ChatSession>>>>,
    /// The writers of retired chats whose last save still runs, by agent id,
    /// with their project. Each goes when its writer has ended.
    late_writers: chat::LateWriters,
    /// Who is behind each process this daemon started.
    pub(crate) callers: Arc<crate::callers::Callers>,
    chat_epochs: Option<Arc<crate::chat_revision::Epochs>>,
    #[cfg(test)]
    early_chat_start_probe: std::sync::Mutex<Option<EarlyChatStartProbe>>,
    #[cfg(test)]
    worktree_delete_probe: std::sync::Mutex<Option<WorktreeDeleteProbe>>,
    /// Holds a spawn after its process starts, before it takes the project
    /// lock to publish the agent.
    #[cfg(test)]
    before_spawn_publish: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    chat_heartbeat: Arc<std::sync::atomic::AtomicBool>,
    chat_shutdown: std::sync::atomic::AtomicBool,
    chat_trigger_engine: std::sync::OnceLock<std::sync::Weak<Self>>,
    /// The commit checks and chats' checks running now.
    checks: crate::gate::RunningChecks,
    /// What the last passive look at each agent's program found, by command.
    agent_probes: Arc<std::sync::Mutex<HashMap<String, (Instant, pu_core::protocol::AgentHealth)>>>,
    /// This machine's load (MESH-LOAD): the 2 s cache and its subscribers.
    machine_stats: Arc<crate::machine_stats::Sampler>,
    /// Per project, held while Git adds or removes a worktree for a spawn or
    /// worktree creation: Git cannot add worktrees to one repository at once.
    worktree_git: std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>,
    /// Per repository (git common dir), held while a fetch-first worktree
    /// fetches its base: our own fetches of one repository would otherwise
    /// race for `refs/remotes/...` locks. Never held with a project lock.
    worktree_fetch: std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>,
    /// Probes in progress by probe key, so concurrent callers share one.
    agent_probe_flights: ProbeFlights,
    /// Last automatic terminal fallback that cannot be recomputed passively.
    chat_fallbacks: Arc<std::sync::Mutex<HashMap<ChatFallbackKey, String>>>,
    /// Engine-side handlers for conversation actions, by agent type.
    action_routes: Arc<std::sync::Mutex<chat_actions::ActionRoutes>>,
    /// The machine browser every project's tabs are in (`docs/product/browser.md`).
    browsers: Arc<crate::browser::BrowserManager>,
    sims: crate::sim::SimManager,
    /// The person's own tools, and what runs of them.
    own_tools: Arc<crate::own_tools::OwnTools>,
    /// What gives agents PurePoint's own tools; unset, they get none.
    agent_tools: Option<crate::agent_tools::AgentTools>,
    /// Records what the simulator engines run as this daemon's.
    sim_owner: crate::sim::Owner,
    /// Held while deleting trashed worktrees, so one deletion runs at a time.
    trash_lock: Arc<std::sync::Mutex<()>>,
    /// How many times a request entered the dispatcher
    /// ([`Engine::handle_prepared_request_as`]); tests prove a launch enters
    /// it once (MESH-ISSUE.76).
    #[cfg(test)]
    dispatches: std::sync::atomic::AtomicUsize,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// Build a `ConfigReport` response from a loaded config.
/// Filters out the terminal agent (no launch args to configure).
fn config_to_report(
    cfg: &pu_core::types::Config,
    project_root: &Path,
    env: &[(String, String)],
) -> Response {
    let agents = cfg
        .agents
        .iter()
        .filter(|(name, _)| name.as_str() != "terminal")
        .map(|(name, ac)| {
            (
                name,
                ac,
                catalog_executable_available(ac, name, project_root, env),
            )
        })
        .filter(|(name, ac, available)| *available || !only_known(name, ac))
        .map(|(name, ac, available)| {
            let resolved = pu_core::types::resolved_launch_args(name, ac.configured_launch_args());
            let resolved_command = if resolved.is_empty() {
                ac.command.clone()
            } else {
                format!("{} {}", ac.command, format_launch_args(&resolved))
            };
            AgentConfigInfo {
                id: Some(name.clone()),
                available: Some(available),
                name: ac.name.clone(),
                command: ac.command.clone(),
                launch_args: ac.launch_args.clone(),
                resolved_launch_args: resolved,
                interactive: ac.interactive,
                project_launch_args: ac.launch_args.as_deref().map(format_launch_args),
                machine_launch_args: ac.machine_launch_args.as_deref().map(format_launch_args),
                resolved_command: Some(resolved_command),
                project_command: ac.project_command.clone(),
                inherited_command: Some(ac.inherited_command(name)),
                origin: Some(agent_origin(name, ac).into()),
            }
        })
        .collect();
    Response::ConfigReport {
        terminal_available: Some(
            config::resolve_agent(cfg, "terminal")
                .is_some_and(|ac| catalog_executable_available(ac, "terminal", project_root, env)),
        ),
        default_agent: cfg.default_agent.clone(),
        agents,
    }
}

/// Whether PurePoint knows this agent but neither ships it nor finds it in a
/// config file. It is offered only while its program is installed.
fn only_known(name: &str, ac: &pu_core::types::AgentConfig) -> bool {
    ac.is_unset() && pu_core::types::known_agents().any(|agent| agent.id == name)
}

fn agent_origin(name: &str, ac: &pu_core::types::AgentConfig) -> &'static str {
    if pu_core::types::default_agents().contains_key(name) || only_known(name, ac) {
        "builtin"
    } else if ac.machine_command.is_some() || ac.machine_launch_args.is_some() {
        "machine"
    } else {
        "project"
    }
}

/// Root-cwd executable hint using Spawn parsing and login PATH, without running it.
/// A worktree-relative command or its arguments may still fail at launch.
/// Root-cwd executable hint using Spawn parsing and login PATH, without running it.
fn catalog_executable_available(
    ac: &pu_core::types::AgentConfig,
    id: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> bool {
    resolve_catalog_executable(ac, id, cwd, env).is_some()
}

fn resolve_catalog_executable(
    ac: &pu_core::types::AgentConfig,
    id: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> Option<std::path::PathBuf> {
    let (command, _) = Engine::parse_agent_command(ac, id).ok()?;
    #[cfg(windows)]
    return crate::pty_manager::windows_agent_program(&command, env, cwd);
    #[cfg(unix)]
    crate::chat::unix_agent_program(&command, env, cwd)
}

/// Requests that change nothing and may have a long reply that goes in one
/// line, so it can be made again if there is no memory for it. Longer ones
/// (`read`, `inventory`, `diff`, …) have their own way in [`Parts`].
fn is_long_read(request: &Request) -> bool {
    matches!(
        request,
        Request::Status { .. }
            | Request::Pulse { .. }
            | Request::AgentHealth { .. }
            | Request::GetConfig { .. }
            | Request::ListTemplates { .. }
            | Request::GetTemplate { .. }
            | Request::ListAgentDefs { .. }
            | Request::GetAgentDef { .. }
            | Request::RoleList { .. }
            | Request::ListSwarmDefs { .. }
            | Request::GetSwarmDef { .. }
            | Request::ListTriggerPresets { .. }
            | Request::GetTriggerPreset { .. }
            | Request::ConversationReviewSources { .. }
            | Request::ConversationComputer { .. }
            | Request::ConversationDelivery { .. }
            | Request::MeshProjectSettingsGet
            | Request::SkillsList { .. }
            | Request::SkillRead { .. }
            | Request::OwnToolList { .. }
            | Request::OwnToolCatalog { .. }
            | Request::ComputerTrust
            | Request::OwnToolPhones { .. }
    )
}

impl Engine {
    /// Keep push devices in `dir` instead of `~/.pu/push`.
    pub fn with_push_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.push = Arc::new(crate::push::PushService::new(Some(dir)));
        self
    }

    /// Push through `push` (tests: a recording transport).
    #[cfg(test)]
    pub(crate) fn with_push(mut self, push: Arc<crate::push::PushService>) -> Self {
        self.push = push;
        self
    }

    /// Keep the browser's profile and screenshots in `dir` instead of `~/.pu/browser`.
    pub fn with_browser_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.browsers = Arc::new(crate::browser::BrowserManager::new(Some(dir)));
        self
    }

    /// Use the browser profile of the daemon on `socket`: the shared one on the default
    /// socket, one of its own on any other.
    pub fn with_browser_profile_for(mut self, socket: &Path) -> Self {
        let default = pu_core::paths::daemon_socket_path().ok();
        let name = crate::browser::profile::name_for_socket(socket, default.as_deref());
        self.browsers = Arc::new(crate::browser::BrowserManager::default().with_profile_name(name));
        self
    }

    /// Move browser logins kept per project by older versions to the shared profile.
    pub fn start_browser_profile_adoption(&self) {
        let browsers = self.browsers.clone();
        tokio::spawn(async move { browsers.adopt_old_profiles().await });
    }

    /// Give every agent PurePoint's own tools.
    pub fn with_agent_tools(mut self, tools: crate::agent_tools::AgentTools) -> Self {
        self.agent_tools = Some(tools);
        self
    }

    /// Show and drive this machine's simulators. What a daemon starts and notes about them
    /// is its own socket's; the installed engines are shared.
    pub fn with_simulators_for(mut self, socket: &Path) -> Self {
        let Ok(shared) = pu_core::paths::global_pu_dir() else {
            return self;
        };
        let dirs = crate::sim::seams::SimDirs {
            shared: shared.join("sim"),
            run: crate::engine_state::state_dir_for_socket(socket).join("sim"),
        };
        self.sims = crate::sim::SimManager::real(dirs, self.sim_owner.clone());
        self
    }

    #[cfg(test)]
    pub(crate) fn with_sims(mut self, sims: crate::sim::SimManager) -> Self {
        self.sims = sims;
        self
    }

    /// This machine's simulators, for the attach stream.
    pub(crate) fn sims(&self) -> &crate::sim::SimManager {
        &self.sims
    }

    /// Take over an earlier daemon's simulators, then keep ending claims and turning off
    /// idle ones.
    pub fn start_simulators(self: &Arc<Self>) {
        if let Some(state) = self.engine_state() {
            self.sim_owner.record_in(state.clone());
        }
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            if let Some(engine) = engine.upgrade() {
                engine.sims.resume().await;
            }
            let mut interval = tokio::time::interval(crate::sim::UPKEEP_EVERY);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let mut running: HashSet<String> = {
                    let sessions = engine.sessions.lock().await;
                    sessions
                        .iter()
                        .filter(|(_, handle)| handle.exit_rx.borrow().is_none())
                        .map(|(id, _)| id.clone())
                        .collect()
                };
                running.extend(engine.live_chat_ids());
                engine.sims.upkeep(|agent| running.contains(agent)).await;
            }
        });
    }

    /// Who asks for a simulator: the agent named `id`, or the person.
    pub(crate) async fn sim_caller(
        &self,
        id: Option<String>,
        asker: crate::sim::Asker<'_>,
    ) -> crate::sim::SimResult<crate::sim::Caller> {
        let Some(id) = id else {
            return Ok(crate::sim::Caller::Person);
        };
        // Where this daemon runs it, if it does.
        let home = match self.live_chat(&id) {
            Some(chat) => Some(chat.project_root.clone()),
            None => {
                let sessions = self.sessions.lock().await;
                let handle = sessions.get(&id);
                handle
                    .filter(|handle| handle.exit_rx.borrow().is_none())
                    .and_then(|handle| handle.project_root.clone())
            }
        };
        let home = home.map(|home| match same_path(&home, asker.project) {
            true => asker.project.to_string(),
            false => home,
        });
        crate::sim::Caller::agent(id, home.as_deref(), asker)
    }

    /// The machine browser, for the attach stream.
    pub fn browsers(&self) -> &Arc<crate::browser::BrowserManager> {
        &self.browsers
    }

    pub fn new() -> Self {
        // In-process tests (this crate's, and pu-cli's integration tests through
        // the `test-support` feature) keep their worktree homes out of the user's home.
        #[cfg(any(test, feature = "test-support"))]
        crate::test_isolation::isolate_user_dirs();
        let mesh_monitor = Arc::new(crate::mesh::monitor::Monitor::default());
        let callers: Arc<crate::callers::Callers> = Arc::default();
        let login_env = Arc::new(OnceCell::new());
        let home = pu_core::paths::home_dir().ok();
        let own_tools = crate::own_tools::OwnTools::new(
            None,
            Arc::clone(&callers),
            Arc::clone(&login_env),
            home.clone().unwrap_or_default(),
        );
        Self {
            machine_identity: Default::default(),
            machine_identity_home: Default::default(),
            skill_home: std::sync::OnceLock::new(),
            skills_lock: Arc::default(),
            saving_definitions: Default::default(),
            mesh: std::sync::OnceLock::new(),
            mesh_audit_writer: std::sync::OnceLock::new(),
            agents_audit: Arc::default(),
            #[cfg(any(target_os = "macos", test))]
            app_proofs: std::sync::OnceLock::new(),
            #[cfg(windows)]
            the_app: std::sync::OnceLock::new(),
            let_in_notes: Default::default(),
            confirming: Default::default(),
            had_a_say: Default::default(),
            roles: Default::default(),
            mesh_wake: Default::default(),
            restart: Default::default(),
            updates: Default::default(),
            revocations: Default::default(),
            mesh_edits: tokio::sync::Mutex::new(()),
            mesh_admin_stops: std::sync::atomic::AtomicU64::new(0),
            mesh_sessions: crate::mesh::sessions::Sessions::new(),
            mesh_budget: pu_transport::budget::Budget::for_machine(),
            mesh_device_sessions: Arc::new(crate::mesh::device::DeviceSessions::telling(
                mesh_monitor.clone(),
            )),
            mesh_routes: Default::default(),
            #[cfg(test)]
            project_resolutions: Default::default(),
            mesh_listener: std::sync::Mutex::new(None),
            unbound_machine_sockets: std::sync::Mutex::new(Vec::new()),
            mesh_edge: std::sync::Mutex::new(None),
            mesh_discovery: std::sync::Mutex::new(None),
            mesh_self: std::sync::OnceLock::new(),
            mesh_changed: tokio::sync::watch::channel(0).0,
            mesh_link: Default::default(),
            mesh_spread: Default::default(),
            mesh_monitor,
            project_settings: std::sync::Mutex::new(None),
            mesh_hub_links: Default::default(),
            mesh_splices: Default::default(),
            mesh_link_task: std::sync::OnceLock::new(),
            mesh_dial_back: std::sync::OnceLock::new(),
            mesh_port: std::sync::OnceLock::new(),
            mesh_enrolment: Default::default(),
            mesh_join_wait: Default::default(),
            #[cfg(test)]
            mesh_resolutions: Default::default(),
            engine_state: std::sync::OnceLock::new(),
            run_states: Arc::default(),
            controls: Default::default(),
            guardian: Arc::default(),
            sizes: Mutex::new(HashMap::new()),
            signal_states: Arc::new(std::sync::Mutex::new(HashMap::new())),
            push: Arc::new(crate::push::PushService::new(
                pu_core::paths::global_pu_dir().ok().map(|d| d.join("push")),
            )),
            native_sources: Arc::default(),
            project_registry_path: None,
            project_registry_updates: Arc::new(Mutex::new(())),
            home,
            machine_home_state: None,
            machine_home: OnceCell::new(),
            home_launch_admission: Mutex::new(()),
            start_time: Instant::now(),
            pty_host: NativePtyHost::new(),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            pending_initial_inputs: Arc::new(Mutex::new(HashMap::new())),
            worktree_activity: Default::default(),
            delivery_locks: Arc::new(Mutex::new(HashMap::new())),
            other_input: Arc::new(std::sync::Mutex::new(HashMap::new())),
            login_env,
            reaped_projects: Arc::new(std::sync::Mutex::new(HashSet::new())),
            canonical_roots: Default::default(),
            workspace_channels: Arc::new(Mutex::new(HashMap::new())),
            workspace_waiters: Arc::default(),
            workspace_seq: std::sync::atomic::AtomicU64::new(1),
            status_channels: Arc::new(Mutex::new(HashMap::new())),
            status_feeds: Arc::default(),
            project_registry: Arc::default(),
            project_activity: Arc::default(),
            projects_changed: projects_push::ProjectsPush::new(),
            git_identities: Arc::default(),
            clones: Default::default(),
            install_id: std::sync::OnceLock::new(),
            install_id_path: None,
            registry_scan_done: tokio::sync::watch::Sender::new(true),
            resuming: Arc::new(std::sync::Mutex::new(HashSet::new())),
            shutdown_killed: Arc::new(std::sync::Mutex::new(HashSet::new())),
            chats: Arc::default(),
            late_writers: Arc::default(),
            checks: crate::gate::RunningChecks::known_to(Arc::clone(&callers)),
            callers,
            chat_epochs: None,
            #[cfg(test)]
            early_chat_start_probe: Default::default(),
            #[cfg(test)]
            worktree_delete_probe: Default::default(),
            #[cfg(test)]
            before_spawn_publish: Default::default(),
            chat_heartbeat: Arc::default(),
            chat_shutdown: std::sync::atomic::AtomicBool::new(false),
            chat_trigger_engine: std::sync::OnceLock::new(),
            agent_probes: Arc::default(),
            machine_stats: Arc::default(),
            agent_probe_flights: Default::default(),
            worktree_git: Default::default(),
            worktree_fetch: Default::default(),
            chat_fallbacks: Arc::default(),
            action_routes: Arc::default(),
            browsers: Arc::default(),
            sims: Default::default(),
            own_tools,
            agent_tools: None,
            sim_owner: Default::default(),
            trash_lock: Arc::default(),
            #[cfg(test)]
            dispatches: Default::default(),
        }
    }

    /// Start a background task that periodically removes session handles for
    /// processes that have exited naturally, and cleans up broadcast channels
    /// with no subscribers. Without this, HashMap entries leak.
    pub fn start_session_reaper(self: &Arc<Self>) {
        let sessions = self.sessions.clone();
        let signal_states = self.signal_states.clone();
        let pending_initial_inputs = self.pending_initial_inputs.clone();
        let workspace_channels = self.workspace_channels.clone();
        let status_channels = self.status_channels.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;

                // Reap dead sessions
                let dead_ids: Vec<String> = {
                    let mut sessions = sessions.lock().await;
                    let dead: Vec<String> = sessions
                        .iter()
                        .filter(|(_, handle)| handle.exit_rx.borrow().is_some())
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in &dead {
                        sessions.remove(id);
                    }
                    dead
                };
                if !dead_ids.is_empty() {
                    let mut pending_initial_inputs = pending_initial_inputs.lock().await;
                    for id in &dead_ids {
                        signal_states.lock().unwrap().remove(id);
                        pending_initial_inputs.remove(id);
                    }
                    tracing::debug!(count = dead_ids.len(), "reaped dead session handles");
                }

                // Forget workspace streams that have ended
                {
                    let mut channels = workspace_channels.lock().await;
                    channels.retain(|_, apps| {
                        apps.retain(|tx| !tx.is_closed());
                        !apps.is_empty()
                    });
                }

                // Clean up status channels with no subscribers
                {
                    let mut channels = status_channels.lock().await;
                    channels.retain(|_, tx| tx.receiver_count() > 0);
                }
            }
        });
    }

    /// Windows has no login shell to replay: the daemon's environment merged
    /// with the current registry environment (WINAPP-007).
    #[cfg(windows)]
    async fn resolve_login_env() -> Vec<(String, String)> {
        tokio::task::spawn_blocking(|| {
            crate::win_env::login_env(crate::win_env::daemon_env(), &crate::win_env::LiveRegistry)
        })
        .await
        .unwrap_or_else(|_| crate::win_env::daemon_env())
    }

    /// Asks `shell` for the environment a login gives, in a session of its own:
    /// an interactive shell that finds the daemon's terminal, but not itself in
    /// the foreground of it, stops its whole process group, the daemon too.
    #[cfg(unix)]
    fn login_env_command(shell: &str) -> tokio::process::Command {
        let mut command = tokio::process::Command::from(pu_core::process::command(shell));
        command
            .args(["-li", "-c", "env -0"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        // SAFETY: setsid(2) is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()
                    .map(drop)
                    .map_err(std::io::Error::from)
            });
        }
        command
    }

    #[cfg(unix)]
    async fn resolve_login_env() -> Vec<(String, String)> {
        let shell = crate::os::login_shell();
        // Every spawn and resume waits on this one probe (it fills a OnceCell),
        // so a login shell that hangs on a prompt must not hang them all.
        let probe = Self::login_env_command(&shell).output();
        match tokio::time::timeout(LOGIN_SHELL_TIMEOUT, probe).await {
            Ok(Ok(output)) if output.status.success() => output
                .stdout
                .split(|&b| b == 0)
                .filter_map(|entry| {
                    let s = std::str::from_utf8(entry).ok()?;
                    let (k, v) = s.split_once('=')?;
                    if k.is_empty() {
                        return None;
                    }
                    Some((k.to_string(), v.to_string()))
                })
                .collect(),
            // Fallback: use the daemon's own env
            _ => std::env::vars().collect(),
        }
    }

    pub(super) fn signal_snapshot(
        &self,
        id: &str,
        worktree_id: Option<&str>,
    ) -> Option<pu_core::signals::SignalSnapshot> {
        let observed = self
            .signal_states
            .lock()
            .ok()
            .and_then(|states| states.get(id)?.snapshot());
        observed.or_else(|| self.chat_signal(id, worktree_id))
    }

    pub fn registered_projects(&self) -> Vec<String> {
        self.project_registry
            .lock()
            .map(|p| p.registered.clone())
            .unwrap_or_default()
    }

    /// Everything a daemon does on its way out, within `budget`: running
    /// checks are killed, and chat agents are stopped and their conversations
    /// saved while terminal agents get `pty_grace` to exit. They stay resumable.
    pub async fn shutdown(&self, budget: Duration, pty_grace: Duration) {
        let _ = tokio::time::timeout(budget, async {
            tokio::join!(
                // First: a chat then takes no killed check for a failed one.
                self.stop_all_chats(budget),
                self.checks.close(),
                self.kill_all_sessions(pty_grace),
                // Beside the sessions: a recording may take long to save.
                self.sims.shutdown(budget),
                self.own_tools.shutdown(budget),
                self.shutdown_routes()
            )
        })
        .await;
        // The audit lines the shutdown itself queued, written before the
        // daemon exits (MESH-ISSUE.46).
        self.flush_audits(Duration::from_secs(1)).await;
        // This incarnation's cgroup base goes with it (P0 gate C6).
        #[cfg(unix)]
        if let Some(delegation) = self.guardian.delegation.get() {
            let base = delegation.base().to_path_buf();
            let _ = tokio::task::spawn_blocking(move || {
                crate::guardian::cgroup::kill_base(
                    &base,
                    std::time::Instant::now() + crate::guardian::SWEEP_DEADLINE,
                )
            })
            .await;
        }
    }

    /// Drain every active session and stop its whole tree with the `kill`
    /// stop sequence (keystrokes, `ClosePseudoConsole`, grace, job kill).
    /// Used by shutdown and the managed-mode parent-died path, since
    /// `process::exit(0)` skips `Drop`.
    ///
    /// Only processes still running when drained are recorded as killed by
    /// shutdown (and so left resumable); an agent that had already exited keeps
    /// its natural exit.
    #[cfg(windows)]
    pub async fn kill_all_sessions(&self, grace: Duration) {
        self.browsers.shutdown().await;
        let handles: Vec<AgentHandle> = {
            let mut sessions = self.sessions.lock().await;
            sessions.drain().map(|(_, h)| h).collect()
        };
        if handles.is_empty() {
            return;
        }
        // Mark only the agents still running before their stop starts, as on
        // Unix, so the exit watcher always sees the mark.
        {
            let mut killed = self
                .shutdown_killed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            killed.extend(
                handles
                    .iter()
                    .filter(|h| h.exit_rx.borrow().is_none())
                    .map(|h| h.pid),
            );
        }
        // Every agent runs the same stop sequence as `kill`, as one batch, so
        // the whole drain takes one grace period.
        let batch: Vec<&AgentHandle> = handles.iter().collect();
        let results = NativePtyHost::new().kill_many(&batch, grace).await;
        for (handle, result) in handles.iter().zip(results) {
            if let Err(e) = result {
                tracing::debug!(pid = handle.pid, "kill failed: {e}");
            }
        }
    }

    /// Drain every active session and kill its process group (SIGTERM, brief wait, SIGKILL).
    /// Used by the managed-mode parent-died path so a force-quit of the macOS app reaps
    /// agents and their grandchildren (vitest/node workers, dev servers) before the
    /// daemon exits — `process::exit(0)` skips `Drop`, so this must run explicitly.
    ///
    /// Only processes still running when drained are recorded as killed by
    /// shutdown (and so left resumable); an agent that had already exited keeps
    /// its natural exit.
    #[cfg(unix)]
    pub async fn kill_all_sessions(&self, grace: Duration) {
        self.browsers.shutdown().await;
        let handles: Vec<AgentHandle> = {
            let mut sessions = self.sessions.lock().await;
            sessions.drain().map(|(_, h)| h).collect()
        };
        if handles.is_empty() {
            return;
        }
        // One process-tree snapshot for all handles — cheaper than one per agent.
        let tree = snapshot_process_tree().await;
        let all_descendants: Vec<i32> = handles
            .iter()
            .filter_map(|h| i32::try_from(h.pid).ok())
            .flat_map(|pid| descendants_from_tree(&tree, pid))
            .collect();

        // Mark only the agents still running at the moment they are signalled,
        // with no await in between: an agent that exits on its own before this
        // point (including during the snapshot above) keeps its natural exit.
        // The mark lands before the signal, so the exit watcher always sees it.
        {
            let mut killed = self
                .shutdown_killed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            killed.extend(
                handles
                    .iter()
                    .filter(|h| h.exit_rx.borrow().is_none())
                    .map(|h| h.pid),
            );
        }

        for handle in &handles {
            if let Ok(pid) = i32::try_from(handle.pid) {
                unsafe {
                    libc::killpg(pid, libc::SIGTERM);
                }
            }
        }
        for &desc in &all_descendants {
            unsafe {
                libc::kill(desc, libc::SIGTERM);
            }
        }

        // Wait for every exit report together, up to one shared deadline.
        let deadline = tokio::time::Instant::now() + grace;
        futures_util::future::join_all(
            handles
                .iter()
                .map(|h| crate::pty_manager::wait_for_exit(h, deadline)),
        )
        .await;

        for handle in &handles {
            if handle.exit_rx.borrow().is_some() {
                continue;
            }
            if let Ok(pid) = i32::try_from(handle.pid) {
                unsafe {
                    libc::killpg(pid, libc::SIGKILL);
                }
            }
        }
        for &desc in &all_descendants {
            unsafe {
                if libc::kill(desc, 0) == 0 {
                    libc::kill(desc, libc::SIGKILL);
                }
            }
        }
    }

    /// Handles a request from a local client ([`Principal::Local`]).
    pub async fn handle_request(&self, request: Request) -> Response {
        self.handle_request_as(&Principal::Local, request).await
    }

    /// Handles a request on behalf of `principal`, which must be allowed to call it
    /// (see [`crate::principal`]); otherwise the reply is `not_granted`.
    pub async fn handle_request_as(&self, principal: &Principal, mut request: Request) -> Response {
        // REVOKED wins over not_granted (C20); a peer is then checked against
        // the signed policy in force (MESH-ISSUE.24).
        if let Err(refusal) = self.authorize_request(principal, &request).await {
            return *refusal;
        }
        if let Err(response) = self.prepare_request(&mut request).await {
            return response;
        }

        self.handle_prepared_request_as(principal, request).await
    }

    /// Handles a prepared request from a local client.
    #[cfg(test)]
    pub(crate) async fn handle_prepared_request(&self, request: Request) -> Response {
        self.handle_prepared_request_as(&Principal::Local, request)
            .await
    }

    /// Handles a prepared request on behalf of `principal`; the reply comes
    /// back whole.
    pub(crate) async fn handle_prepared_request_as(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        let parts = Parts::collect();
        let closing = self.answer_in_parts(principal, request, &parts).await;
        parts.whole(closing)
    }

    /// Handles a prepared request on behalf of `principal`: a reply that may
    /// be large goes to `parts` in batches, then its end is returned.
    pub(crate) async fn answer_in_parts(
        &self,
        principal: &Principal,
        mut request: Request,
        parts: &Parts,
    ) -> Response {
        #[cfg(test)]
        self.dispatches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Checked again here: preparation may rewrite a request, and this is the
        // one entry every dispatch path shares.
        if let Err(refusal) = self.authorize_request(principal, &request).await {
            return *refusal;
        }
        principal.settle_claims(&mut request);
        if let Some(refusal) = self.refuse_unregistered_root(principal, &request) {
            return refusal;
        }
        if let Err(refusal) = self.may_act_through(principal, &request).await {
            return *refusal;
        }
        // Nobody saves between what is checked of a saved agent and its change.
        let _saving = match &request {
            Request::SaveAgentDef { .. }
            | Request::DeleteAgentDef { .. }
            | Request::SaveSwarmDef { .. }
            | Request::DeleteSwarmDef { .. } => Some(self.saving_definitions.lock().await),
            _ => None,
        };
        if let Err(refusal) = self.may_leave_for_others(principal, &request).await {
            return *refusal;
        }
        if let Err(refusal) = self.may_change_for_others(principal, &request).await {
            return *refusal;
        }
        if let Err(refusal) = self.note_a_say(principal, &request).await {
            return *refusal;
        }
        if let Some((kind, op_id)) = launch::take_op_id(&mut request) {
            let launch = Box::pin(self.launch_once(principal, kind, op_id, request, parts));
            return parts.cover(launch.await);
        }
        if parts.charged() && is_long_read(&request) {
            let source = match &request {
                Request::Status { project_root, .. } | Request::Pulse { project_root } => {
                    status::manifest_len(project_root).await
                }
                _ => 0,
            };
            let read = || Box::pin(self.dispatch(principal, request.clone(), parts));
            return parts
                .again(source, read)
                .await
                .unwrap_or_else(Response::from);
        }
        parts.cover(self.dispatch(principal, request, parts).await)
    }

    /// Runs a request that [`Self::answer_in_parts`] has checked
    /// (authorized, peer claims stripped, its project registered) and, for a
    /// launch with an operation ID, begun a receipt for. Every request passes
    /// through here once: [`Self::launch_once`] calls it directly rather than
    /// the checks again (MESH-ISSUE.76), so a launch is no deeper than any
    /// other request.
    pub(super) async fn dispatch(
        &self,
        principal: &Principal,
        request: Request,
        parts: &Parts,
    ) -> Response {
        let (request, parent_worktree_id) = match request {
            Request::NestedWorktree {
                project_root,
                parent_worktree_id,
                mut request,
            } => {
                if !matches!(
                    *request,
                    Request::CreateWorktree { .. }
                        | Request::Spawn {
                            root: false,
                            worktree: None,
                            placement: None,
                            ..
                        }
                ) {
                    return Self::inventory_error(
                        "INVALID_ARGUMENT",
                        "nested worktree requires an empty creation or a new-worktree spawn".into(),
                    );
                }
                if let Err(response) = self.prepare_request(&mut request).await {
                    return response;
                }
                if request
                    .project_root_mut()
                    .is_none_or(|root| *root != project_root)
                {
                    return Self::inventory_error(
                        "INVALID_ARGUMENT",
                        "nested worktree and its creation must use the same project".into(),
                    );
                }
                (*request, Some(parent_worktree_id))
            }
            request => (request, None),
        };
        if let Some(response) = self.handle_standalone_request(&request).await {
            return response;
        }
        match request {
            Request::Inventory {
                project_root,
                kind,
                state,
            } => {
                let tell = |too_large: TooLarge| {
                    too_large.tell(
                        "the list of projects and agents",
                        "ask for one project, or remove agents and worktrees that are done",
                    )
                };
                if parts.charged()
                    && let Err(too_large) = self.inventory_fits(project_root.as_deref()).await
                {
                    return tell(too_large);
                }
                let inventory = || self.inventory(project_root.clone(), kind, state);
                match parts.build(Making::Inventory, inventory).await {
                    Ok(report) => send_inventory(report, parts).await,
                    Err(too_large) => tell(too_large),
                }
            }
            Request::ReorderProjects { project_roots } => {
                self.wait_for_registry_scan().await;
                match self.reorder_projects(project_roots).await {
                    Ok(project_roots) => Response::ProjectOrder { project_roots },
                    Err(response) => response,
                }
            }
            Request::ResolveAgent {
                agent_id,
                project_root,
            } => match self.resolve_agent(&agent_id, project_root).await {
                Ok((project_root, worktree_id)) => {
                    let mode = self.agent_mode(project_root.as_deref(), &agent_id).await;
                    Response::AgentResolved {
                        agent_id,
                        project_root,
                        worktree_id,
                        mode,
                    }
                }
                Err(response) => response,
            },
            Request::Health => {
                let mut health = self.handle_health().await;
                // A peer gets the count, never the roots (P3 ruling 12.2):
                // health is a default read and has no project to deny.
                if principal.peer_member_id().is_some()
                    && let Response::HealthReport { projects, .. } = &mut health
                {
                    projects.clear();
                }
                health
            }
            Request::WhoAmI => self.who_am_i(principal),
            // Its proof, where one is needed, was taken before this.
            Request::AppProof if principal.is_the_person() => Response::Ok,
            Request::AppProof => crate::roles::not_the_persons_app(),
            Request::Audit {
                about,
                since,
                limit,
            } => self.read_audits(about, since, limit).await,
            // The connection takes it as its first line (ipc_server).
            Request::Identify { .. } => Response::error(
                "INVALID_ARGUMENT",
                "Identify is the first line of a daemon connection",
            ),
            Request::MachineStats => match self.machine_stats().await {
                Ok(stats) => Response::MachineStats(stats),
                Err(why) => Response::error("MACHINE_STATS_UNAVAILABLE", why),
            },
            // A stream the connection that sent it serves (ipc_server).
            Request::SubscribeMachineStats => Response::error(
                "INVALID_ARGUMENT",
                "SubscribeMachineStats is served over a daemon connection",
            ),
            Request::PushRegister { device } => {
                match principal.refuse_foreign_push_id(&device.device_id) {
                    Some(refusal) => refusal,
                    None => self.handle_push_register(device, principal.peer_member_id()),
                }
            }
            Request::PushUnregister { device_id } => {
                match principal.refuse_foreign_push_id(&device_id) {
                    Some(refusal) => refusal,
                    None => self.handle_push_unregister(&device_id, principal.peer_member_id()),
                }
            }
            Request::PushDevices => self.handle_push_devices(),
            Request::PushTest { device_id } => self.handle_push_test(&device_id).await,
            Request::OpenMachineHome => self.handle_open_machine_home().await,
            Request::SpawnMachineHome {
                scope,
                request_id,
                launch,
            } => {
                Box::pin(self.handle_spawn_machine_home(
                    &scope,
                    &request_id,
                    *launch,
                    principal.launcher(),
                ))
                .await
            }
            Request::AddProject {
                project_root,
                scope,
            } => self.add_git_project(&project_root, &scope).await,
            Request::Init { project_root } => self.open_project(&project_root, false).await,
            Request::ReopenProject { project_root } => self.open_project(&project_root, true).await,
            Request::MigrateWorktrees {
                project_root,
                apply,
            } => self.handle_migrate_worktrees(&project_root, apply).await,

            Request::RemoveProject {
                project_root,
                suspend_agents,
            } => {
                self.wait_for_registry_scan().await;
                self.remove_project(principal, &project_root, suspend_agents)
                    .await
            }
            Request::SubscribeProjects => Response::ProjectsSubscribed,
            Request::Rename {
                project_root,
                agent_id,
                name,
            } => self.handle_rename(&project_root, &agent_id, &name).await,
            request @ (Request::AgentTriggersGet { .. }
            | Request::AgentTriggerAdd { .. }
            | Request::AgentTriggerAddPreset { .. }
            | Request::AgentTriggerUpdate { .. }
            | Request::AgentTriggerSet { .. }
            | Request::AgentTriggerRemove { .. }
            | Request::AgentTriggerReport { .. }
            | Request::AgentPrOfferDismiss { .. }
            | Request::AgentPrSubscribe { .. }) => {
                Box::pin(self.handle_trigger_request(principal, request)).await
            }
            Request::GetConfig { project_root } => self.handle_get_config(&project_root).await,
            Request::GetGlobalAgentSettings => self.handle_global_agent_settings(None).await,
            Request::UpdateGlobalAgentSettings {
                launch_args,
                agent_status_tracking,
                agent_tools,
                commands,
                remove_agents,
            } => {
                self.handle_global_agent_settings(Some(config::GlobalAgentSettingsUpdate {
                    agent_status_tracking,
                    agent_tools,
                    commands: commands.unwrap_or_default(),
                    launch_args: launch_args.unwrap_or_default(),
                    remove_agents: remove_agents.unwrap_or_default(),
                }))
                .await
            }
            Request::UpdateAgentConfig {
                project_root,
                agent_name,
                launch_args,
                command,
                remove,
            } => {
                let update = config::AgentConfigUpdate {
                    command,
                    launch_args,
                    remove,
                };
                self.handle_update_agent_config(&project_root, &agent_name, update)
                    .await
            }
            Request::Shutdown => Response::ShuttingDown,
            Request::PublishProject {
                project_root,
                remote_url,
                remote_name,
                push,
            } => {
                self.handle_publish_project(&project_root, &remote_url, remote_name, push)
                    .await
            }
            Request::SuggestCloneDir { remote_url } => self.suggest_clone_dir(&remote_url),
            Request::CloneProject {
                request_id,
                remote_url,
                dest_dir,
            } => {
                self.clone_project(principal, &request_id, &remote_url, &dest_dir, None)
                    .await
            }
            Request::CancelClone { request_id } => self.cancel_clone(principal, &request_id),
            Request::MeshJoin { code } => self.mesh_join(principal, code).await,
            Request::MeshConfirm { members } => self.mesh_confirm(members).await,
            Request::MeshNotMine { member } => self.mesh_not_mine(member).await,
            Request::AgentsWhose => self.agents_whose(principal).await,
            Request::AgentsSayWhose { mine, not_mine } => {
                self.agents_say_whose(principal, mine, not_mine).await
            }
            request @ (Request::MeshCreate { .. }
            | Request::MeshStatus
            | Request::MeshLeave { .. }
            | Request::MeshGrant { .. }
            | Request::MeshUngrant { .. }
            | Request::MeshRevoke { .. }
            | Request::MeshRename { .. }
            | Request::MeshStopAdmin { .. }
            | Request::MeshRecover { .. }
            | Request::MeshPolicyGet
            | Request::MeshPeerAdd { .. }
            | Request::MeshPeerRemove { .. }
            | Request::MeshPeers
            | Request::MeshHubSet { .. }
            | Request::MeshPresence) => self.handle_mesh(request).await,
            request @ (Request::MeshRestart { .. }
            | Request::MeshUpdate { .. }
            | Request::MeshUpdateStatus { .. }
            | Request::MeshWake { .. }
            | Request::DaemonRestart
            | Request::DaemonUpdate { .. }
            | Request::DaemonUpdateStatus
            | Request::ReportAppUpdate { .. }
            | Request::Wake { .. }) => self.handle_mesh_admin(principal, request).await,
            Request::MeshEffectiveGrants { member } => self.mesh_effective_grants(&member),
            request @ (Request::MeshAddAdmin { .. }
            | Request::MeshAdminCheck
            | Request::MeshRootKeyGet) => self.handle_mesh_role(principal, request).await,
            request @ (Request::MeshInvite { .. }
            | Request::MeshPending
            | Request::MeshApprove { .. }
            | Request::MeshRefuse { .. }
            | Request::MeshJoinAnnounce { .. }
            | Request::MeshJoinClaim { .. }
            | Request::MeshJoinDeliver { .. }) => {
                self.handle_mesh_devices(principal, request).await
            }
            // A local client may call anything; a bound device connection
            // answers this itself (ipc_server), and a peer computer never
            // reaches here (an admin request).
            Request::CheckGrant {
                op,
                project_id,
                any_project,
            } => self.check_grant(principal, &op, project_id.as_deref(), any_project),
            // A device's own connection answers these (ipc_server).
            Request::DeviceHello { .. } | Request::DeviceGrants { .. } => Response::error(
                "INVALID_ARGUMENT",
                "DeviceHello and DeviceGrants are answered on a device session",
            ),
            // Served on a peer channel (ipc_server): from anyone else, or
            // nested, it is refused.
            Request::AsDevice { .. } => Response::error(
                crate::principal::NOT_GRANTED,
                "AsDevice is sent only by a machine relaying for a device",
            ),
            Request::Within { .. } => Response::error(
                crate::principal::NOT_GRANTED,
                "Within is sent only by a machine, for one of its agents",
            ),
            // Streams the connection that sent them serves (ipc_server).
            Request::MirrorFetch { .. } | Request::MirrorPush { .. } => Response::error(
                "INVALID_ARGUMENT",
                "the mirror is served over a daemon connection",
            ),
            Request::MirrorPublish {
                project_root,
                commit,
            } => self.handle_mirror_publish(&project_root, &commit).await,
            request @ (Request::ProjectSettingsUpdate { .. }
            | Request::MeshProjectSettingsGet
            | Request::MeshProjectSettingsUpdate { .. }
            | Request::MeshProjectSettingsPush { .. }) => {
                self.handle_project_settings(principal, request).await
            }
            // A stream the connection that sent it serves (ipc_server).
            Request::RegisterApp { .. } => Response::error(
                "INVALID_ARGUMENT",
                "RegisterApp is served over a daemon connection",
            ),
            Request::SubscribeMesh => Response::error(
                "INVALID_ARGUMENT",
                "SubscribeMesh is served over a daemon connection",
            ),
            // Relayed by the connection that sent it (ipc_server).
            Request::MeshPeerCall { .. } => Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: "MeshPeerCall is relayed over a daemon connection".into(),
                detail: None,
            },
            Request::RecoverRun {
                agent_id,
                mark_interrupted,
            } => self.handle_recover_run(&agent_id, mark_interrupted).await,
            Request::Status {
                project_root,
                agent_id,
            } => self.handle_status(&project_root, agent_id.as_deref()).await,
            Request::SpawnShell { cwd } => self.handle_spawn_shell(&cwd, principal).await,
            // Boxed, like the other launches: a spawn's future (placement,
            // fetching an exact commit) is the largest of the dispatcher's
            // and would otherwise sit inline in every request's future.
            request @ Request::Spawn { .. } => {
                Box::pin(self.dispatch_spawn(request, parent_worktree_id, principal.launcher()))
                    .await
            }
            Request::CreateWorktree {
                project_root,
                name,
                base,
                fetch_base,
                allow_local_base,
                base_commit,
            } => {
                if let Some(refusal) = Self::refuse_unpinned(
                    &principal.launched_by(),
                    parent_worktree_id.is_none(),
                    base_commit.as_deref(),
                ) {
                    return refusal;
                }
                // C6 Rev 2.1: the local base overrides fetching; nested never fetches.
                let fetch_base = fetch_base && !allow_local_base && parent_worktree_id.is_none();
                Box::pin(self.handle_create_worktree(
                    &project_root,
                    worktree_ops::NewWorktree {
                        name,
                        base,
                        parent_worktree_id,
                        fetch_base,
                        base_commit,
                    },
                    &principal.launcher(),
                ))
                .await
            }
            Request::NestedWorktree { .. } => unreachable!("validated above"),
            Request::Kill {
                project_root,
                target,
                exclude,
            } => self.handle_kill(&project_root, target, &exclude).await,
            Request::Suspend {
                project_root,
                target,
            } => self.handle_suspend(&project_root, target).await,
            Request::Resume {
                project_root,
                agent_id,
                op_id: _,
            } => {
                self.handle_resume(&project_root, &agent_id, principal.launched_by())
                    .await
            }
            Request::ProjectLocations { project_root } => {
                self.handle_project_locations(&project_root).await
            }
            Request::Logs { agent_id, tail } => self.handle_logs(&agent_id, tail, parts).await,
            Request::ConversationGet {
                agent_id,
                limit,
                before_item_id,
                queue_preview,
            } => {
                self.handle_conversation_get(
                    &agent_id,
                    limit,
                    before_item_id.as_deref(),
                    queue_preview,
                    parts,
                )
                .await
            }
            Request::ConversationPoll {
                agent_id,
                after_revision,
                limit,
                queue_preview,
            } => {
                self.handle_conversation_poll(
                    &agent_id,
                    after_revision,
                    limit,
                    queue_preview,
                    parts,
                )
                .await
            }
            Request::AgentHealth { project_root } => self.handle_agent_health(&project_root).await,
            // The IPC server answers this itself so the snapshot and the
            // stream that follows it have no gap; here it only validates.
            Request::ConversationSubscribe { agent_id, .. } => {
                self.check_conversation(&agent_id).await
            }
            Request::ConversationSend {
                agent_id,
                text,
                expected_session_id,
                attachments,
                mentions,
            } => {
                let message = pu_core::conversation::UserMessage {
                    sender: chat::proven_sender(principal).await,
                    text,
                    attachments,
                    mentions,
                };
                self.handle_conversation_message(&agent_id, message, expected_session_id.as_deref())
                    .await
            }
            Request::ConversationSubmit {
                follow_up,
                follow_up_turn_id,
                expected_session_id,
                agent_id,
                request_id,
                text,
                attachments,
                mentions,
                ui,
            } => {
                self.handle_conversation_submit(
                    &agent_id,
                    &request_id,
                    pu_core::conversation::UserMessage {
                        text,
                        attachments,
                        mentions,
                        sender: None,
                    },
                    ui,
                    if follow_up || follow_up_turn_id.is_some() {
                        crate::chat::SubmitMode::FollowUp {
                            expected_turn: follow_up_turn_id.as_deref(),
                        }
                    } else {
                        crate::chat::SubmitMode::Fifo
                    },
                    expected_session_id.as_deref(),
                    principal,
                )
                .await
            }
            Request::ConversationSubmitSteered {
                agent_id,
                request_id,
                text,
                attachments,
                mentions,
                ui,
                expected_turn_id,
                expected_session_id,
            } => {
                self.handle_conversation_submit(
                    &agent_id,
                    &request_id,
                    pu_core::conversation::UserMessage {
                        text,
                        attachments,
                        mentions,
                        sender: None,
                    },
                    ui,
                    crate::chat::SubmitMode::Steer {
                        expected_turn: expected_turn_id.as_deref(),
                    },
                    expected_session_id.as_deref(),
                    principal,
                )
                .await
            }
            Request::ConversationDelivery {
                agent_id,
                request_id,
                turn_id,
            } => {
                self.handle_conversation_delivery(
                    &agent_id,
                    request_id.as_deref(),
                    turn_id.as_deref(),
                )
                .await
            }
            Request::ConversationAttachmentRead {
                agent_id,
                item_id,
                attachment_index,
                offset,
            } => {
                self.handle_conversation_attachment_read(
                    &agent_id,
                    &item_id,
                    attachment_index,
                    offset,
                    parts,
                )
                .await
            }
            Request::ConversationPlan {
                agent_id,
                request_id,
            } => {
                self.handle_conversation_plan(principal, &agent_id, &request_id)
                    .await
            }
            Request::ConversationSigned {
                agent_id,
                request_id,
            } => {
                self.handle_conversation_signed(&agent_id, &request_id)
                    .await
            }
            Request::ConversationSign {
                agent_id,
                request_id,
                allow,
                key,
                signature,
            } => {
                let yes = (&*allow, &*key, &*signature);
                self.handle_conversation_sign(principal, &agent_id, &request_id, yes)
                    .await
            }
            Request::ConversationSetModel { agent_id, model } => {
                self.handle_conversation_set_model(&agent_id, &model).await
            }
            Request::ConversationSetMode { agent_id, mode } => {
                self.handle_conversation_set_mode(&agent_id, &mode).await
            }
            Request::ConversationSetEffort { agent_id, effort } => {
                self.handle_conversation_set_effort(&agent_id, &effort)
                    .await
            }
            Request::ConversationSetSetting {
                agent_id,
                setting_id,
                value,
            } => {
                self.handle_conversation_set_setting(&agent_id, &setting_id, &value)
                    .await
            }
            Request::ConversationAction { agent_id, action } => {
                Box::pin(self.handle_conversation_action(&agent_id, action, principal.launcher()))
                    .await
            }
            Request::ConversationReviewSources { agent_id } => {
                self.handle_conversation_review_sources(&agent_id).await
            }
            Request::ConversationSteer {
                agent_id,
                queued_id,
            } => {
                self.handle_conversation_steer(&agent_id, &queued_id, principal)
                    .await
            }
            Request::ConversationSteerTracked {
                agent_id,
                queued_id,
                expected_turn_id,
            } => {
                self.handle_conversation_steer_tracked(
                    &agent_id,
                    &queued_id,
                    expected_turn_id.as_deref(),
                    principal,
                )
                .await
            }
            Request::ConversationUnqueue {
                agent_id,
                queued_id,
            } => {
                self.handle_conversation_unqueue(&agent_id, &queued_id)
                    .await
            }
            Request::ConversationCompact { agent_id } => {
                self.handle_conversation_compact(&agent_id).await
            }
            Request::ConversationRetry { agent_id } => {
                self.handle_conversation_retry(&agent_id).await
            }
            Request::ConversationInterrupt { agent_id } => {
                self.handle_conversation_interrupt(&agent_id).await
            }
            Request::ConversationRespond {
                agent_id,
                request_id,
                decision,
            } => {
                self.handle_conversation_respond(principal, &agent_id, &request_id, &decision)
                    .await
            }
            Request::Read {
                project_root,
                agent_id,
                limit,
                since,
                session_id,
            } => {
                let read = || async {
                    let mut read = self
                        .handle_read(
                            &project_root,
                            &agent_id,
                            limit,
                            since.as_deref(),
                            session_id.as_deref(),
                            parts.room_in_use(),
                        )
                        .await;
                    parts.shorten_records(&mut read);
                    read
                };
                match parts.build(Making::Read, read).await {
                    Ok(read) => send_records(read, parts).await,
                    Err(too_large) => too_large.tell(
                        "this part of the transcript",
                        "ask for fewer records at once (`--limit`)",
                    ),
                }
            }
            Request::Attach { agent_id, .. } => self.handle_attach(&agent_id).await,
            Request::Browser { project_root, op } => {
                let caller = crate::browser::Caller::Agent;
                self.browsers.reply(&project_root, op, caller, parts).await
            }
            Request::BrowserAttach {
                project_root,
                tab_id,
            } => match self.browsers.attach(&project_root, tab_id.as_deref()).await {
                Ok(tab) => Response::BrowserAttached { tab: tab.info() },
                Err(error) => error.into_response(),
            },
            Request::Sim {
                project_root,
                caller,
                op,
            } => {
                let asker = crate::sim::Asker {
                    project: &project_root,
                    peer: principal.is_peer(),
                };
                match self.sim_caller(caller, asker).await {
                    Ok(caller) => Box::pin(self.sims.handle(asker, op, &caller)).await,
                    Err(refused) => refused.into_response(),
                }
            }
            Request::SimAttach {
                project_root,
                sim_id,
            } => {
                let asker = crate::sim::Asker {
                    project: &project_root,
                    peer: principal.is_peer(),
                };
                match self.sims.peek(asker, &sim_id).await {
                    Ok(sim) => Response::SimAttached { sim },
                    Err(refused) => refused.into_response(),
                }
            }
            Request::Input {
                agent_id,
                data,
                submit,
                ..
            } => self.handle_input(&agent_id, &data, submit).await,
            Request::ClaimSize { .. } => Response::Error {
                code: "ATTACH_REQUIRED".into(),
                message: "claim_size requires an attachment".into(),
                detail: None,
            },
            Request::Resize {
                agent_id,
                cols,
                rows,
            } => self.handle_legacy_resize(&agent_id, cols, rows).await,
            Request::SubscribeWorkspace { project_root } => {
                self.handle_subscribe_workspace(&project_root).await
            }
            Request::SubscribeStatus { project_root } => {
                self.handle_subscribe_status(&project_root).await
            }
            Request::Workspace {
                project_root,
                caller,
                workspace,
                command,
            } => {
                self.handle_workspace(&project_root, caller, workspace, command)
                    .await
            }
            Request::AnswerWorkspace {
                request_id, answer, ..
            } => {
                self.answer_workspace(&request_id, answer);
                Response::Ok
            }
            Request::DeleteWorktree {
                project_root,
                worktree_id,
                agreed,
            } => {
                self.handle_delete_worktree(&project_root, &worktree_id, true, agreed.as_ref())
                    .await
            }
            Request::DeleteWorktreeLocal {
                project_root,
                worktree_id,
                agreed,
            } => {
                self.handle_delete_worktree(&project_root, &worktree_id, false, agreed.as_ref())
                    .await
            }
            // Template CRUD
            Request::ListTemplates { project_root } => {
                self.handle_list_templates(&project_root).await
            }
            Request::GetTemplate {
                project_root,
                name,
                scope,
            } => self.handle_get_template(&project_root, &name, scope).await,
            Request::SaveTemplate {
                project_root,
                name,
                description,
                agent,
                body,
                scope,
                command,
            } => {
                self.handle_save_template(
                    &project_root,
                    &name,
                    &description,
                    &agent,
                    &body,
                    &scope,
                    command,
                )
                .await
            }
            Request::DeleteTemplate {
                project_root,
                name,
                scope,
            } => {
                self.handle_delete_template(&project_root, &name, &scope)
                    .await
            }
            // Agent def CRUD
            Request::ListAgentDefs { project_root } => {
                self.handle_list_agent_defs(&project_root).await
            }
            Request::GetAgentDef {
                project_root,
                name,
                scope,
            } => self.handle_get_agent_def(&project_root, &name, scope).await,
            Request::SaveAgentDef {
                project_root,
                name,
                agent_type,
                template,
                inline_prompt,
                tags,
                scope,
                available_in_command_dialog,
                icon,
                command,
                role,
            } => {
                self.handle_save_agent_def(
                    &project_root,
                    &name,
                    &agent_type,
                    template,
                    inline_prompt,
                    tags,
                    &scope,
                    available_in_command_dialog,
                    icon,
                    command,
                    role,
                )
                .await
            }
            Request::RoleList { project_root } => self.handle_role_list(&project_root).await,
            request @ (Request::OwnToolList { .. }
            | Request::OwnToolSave { .. }
            | Request::OwnToolSwitch { .. }
            | Request::OwnToolRemove { .. }
            | Request::OwnToolTry { .. }
            | Request::OwnToolsFind
            | Request::OwnToolsBringIn { .. }
            | Request::OwnToolSignIn { .. }
            | Request::OwnToolSignedIn { .. }
            | Request::OwnToolSignOut { .. }
            | Request::OwnToolCatalog { .. }) => {
                Box::pin(self.handle_own_tools(principal, request)).await
            }
            // Its progress takes a stream: `ipc_server` answers it.
            Request::OwnToolCall { .. } => {
                Response::error("INVALID_REQUEST", "a call takes a connection of its own")
            }
            Request::ComputerTrust => {
                let mut answer = self.own_tools().computer();
                if let Response::ComputerTrust { confirm_first, .. } = &mut answer {
                    *confirm_first = self.confirm_first(principal);
                }
                answer
            }
            Request::ConversationComputer { agent_id, after } => {
                let access = || self.live_chat(&agent_id).map(|chat| chat.access());
                let tools = self.own_tools();
                let first = || self.confirm_to_answer(principal);
                tools
                    .in_chat(&agent_id, access, first, after.as_deref())
                    .await
            }
            Request::ComputerTrustSet { trust } => match principal.is_the_person() {
                true => self.own_tools().set_computer(trust),
                false => crate::roles::not_the_persons_choice(),
            },
            Request::OwnToolFetch {
                name,
                runs,
                secret,
                from,
            } => match principal.is_the_person() {
                true => {
                    let answer = self.own_tools().fetch(&name, &runs, &secret, from);
                    self.say_changeable(answer)
                }
                false => crate::roles::not_theirs_to_fetch(),
            },
            Request::NeverAskSet { on } => match principal.is_the_person() {
                true => {
                    // Off again only takes away.
                    if on && let Err(refused) = self.may_answer_for_the_person(principal) {
                        return *refused;
                    }
                    let device = principal.peer_member_id();
                    let device = device.map(|id| (id.to_owned(), self.machine_name(Some(id))));
                    self.own_tools().set_never_ask(on, device)
                }
                false => crate::roles::not_the_persons_choice(),
            },
            Request::OwnToolPhoneConnect { entry, key, name } => match principal.is_the_person() {
                true => {
                    let tools = Arc::clone(self.own_tools());
                    tools.connect_phone(&entry, &key, &name).await
                }
                false => crate::roles::not_the_persons_choice(),
            },
            Request::OwnToolPhones { entry } => match principal.is_the_person() {
                true => self.own_tools().phones(&entry).await,
                false => crate::roles::not_the_persons_choice(),
            },
            Request::ComputerRuleAdd { rule } => match principal.is_the_person() {
                true => self.own_tools().add_computer_rule(rule),
                false => crate::roles::not_the_persons_choice(),
            },
            Request::ComputerRuleRemove { id } => match principal.is_the_person() {
                true => self.own_tools().remove_computer_rule(&id),
                false => crate::roles::not_the_persons_choice(),
            },
            Request::RoleApprove {
                project_root,
                name,
                digest,
            } => {
                self.handle_role_approve(principal, &project_root, &name, &digest)
                    .await
            }
            Request::RoleTrustSet {
                project_root,
                name,
                digest,
                trust,
            } => {
                let role = (project_root.as_str(), name.as_str(), digest.as_str());
                self.handle_role_trust_set(principal, role, trust).await
            }
            Request::DeleteAgentDef {
                project_root,
                name,
                scope,
            } => {
                self.handle_delete_agent_def(&project_root, &name, &scope)
                    .await
            }
            // Swarm def CRUD
            Request::ListSwarmDefs { project_root } => {
                self.handle_list_swarm_defs(&project_root).await
            }
            Request::GetSwarmDef {
                project_root,
                name,
                scope,
            } => self.handle_get_swarm_def(&project_root, &name, scope).await,
            Request::SaveSwarmDef {
                project_root,
                name,
                worktree_count,
                worktree_template,
                roster,
                include_terminal,
                scope,
            } => {
                self.handle_save_swarm_def(
                    &project_root,
                    &name,
                    worktree_count,
                    &worktree_template,
                    roster,
                    include_terminal,
                    &scope,
                )
                .await
            }
            Request::DeleteSwarmDef {
                project_root,
                name,
                scope,
            } => {
                self.handle_delete_swarm_def(&project_root, &name, &scope)
                    .await
            }
            // Execution
            Request::RunSwarm {
                project_root,
                swarm_name,
                vars,
                base_commit,
            } => {
                self.handle_run_swarm(
                    &project_root,
                    &swarm_name,
                    vars,
                    base_commit,
                    principal.launcher(),
                )
                .await
            }
            Request::ListTriggerPresets { project_root } => {
                self.handle_list_trigger_presets(&project_root).await
            }
            Request::GetTriggerPreset {
                project_root,
                name,
                scope,
            } => {
                self.handle_get_trigger_preset(&project_root, &name, scope)
                    .await
            }
            Request::SaveTriggerPreset {
                project_root,
                name,
                description,
                triggers,
                scope,
            } => {
                self.handle_save_trigger_preset(project_root, name, description, triggers, scope)
                    .await
            }
            Request::DeleteTriggerPreset {
                project_root,
                name,
                scope,
            } => {
                self.handle_delete_trigger_preset(project_root, name, scope)
                    .await
            }
            Request::CommitChecksGet { project_root } => {
                self.handle_commit_checks_get(&project_root).await
            }
            Request::CommitCheckSet {
                project_root,
                phase,
                command,
                enabled,
            } => {
                self.handle_commit_check_set(&project_root, phase, command, enabled)
                    .await
            }
            Request::EvaluateGate {
                event,
                project_root,
                worktree_path,
            } => {
                self.handle_evaluate_gate(principal, &event, &project_root, &worktree_path)
                    .await
            }
            Request::EvaluateHookGate {
                project_root,
                worktree_path,
                git_dir,
                input,
            } => {
                self.handle_evaluate_hook_gate(
                    principal,
                    &project_root,
                    &worktree_path,
                    &git_dir,
                    input,
                )
                .await
            }
            Request::Diff {
                project_root,
                worktree_id,
                stat,
            } => {
                let diff = || self.handle_diff(&project_root, worktree_id.as_deref(), stat);
                parts.diff(diff).await.unwrap_or_else(|too_large| {
                    too_large.tell(
                        "the diff",
                        "ask for its summary (`--stat`), or for one worktree",
                    )
                })
            }
            Request::HostBranch {
                project_root,
                worktree_id,
            } => self.handle_host_branch(&project_root, &worktree_id).await,
            Request::WorktreeChanges {
                project_root,
                worktree_id,
                file,
            } => {
                let changes = || async {
                    let answer = self
                        .handle_worktree_changes(&project_root, &worktree_id, file.as_deref())
                        .await;
                    match Self::whole_file(&answer, file.as_deref()) {
                        Some(reads) => match self.authorize_request(principal, &reads).await {
                            Ok(()) => answer,
                            Err(refusal) => *refusal,
                        },
                        None => answer,
                    }
                };
                parts.diff(changes).await.unwrap_or_else(|too_large| {
                    too_large.tell("what changed", "read the files themselves")
                })
            }
            Request::Pulse { project_root } => self.handle_pulse(&project_root).await,
            request @ (Request::FsList { .. }
            | Request::FsStat { .. }
            | Request::FsRead { .. }
            | Request::FsWrite { .. }
            | Request::FsDelete { .. }
            | Request::SubscribeFs { .. }
            | Request::GitExec { .. }) => self.handle_fs_request(principal, request, parts).await,
            request @ Request::AttachFile { .. } => self.handle_attach_file(request).await,
            request @ (Request::SkillsList { .. }
            | Request::SkillRead { .. }
            | Request::SkillCreate { .. }
            | Request::SkillDuplicate { .. }
            | Request::SkillImport { .. }
            | Request::SkillDelete { .. }
            | Request::SkillResolveConflict { .. }) => {
                self.handle_skills_request(principal, request).await
            }
        }
    }

    /// `remote`: launched for another computer in the mesh (MESH-BRIDGE).
    async fn dispatch_spawn(
        &self,
        request: Request,
        parent_worktree_id: Option<String>,
        launched_by: Launcher,
    ) -> Response {
        let Request::Spawn {
            project_root,
            prompt,
            agent,
            name,
            base,
            root,
            worktree,
            command,
            no_auto,
            extra_args,
            plan_mode,
            trigger,
            placement,
            mode,
            prefer_chat: _,
            fetch_base,
            allow_local_base,
            base_commit,
            op_id: _,
            role,
        } = request
        else {
            unreachable!("spawn variant checked by dispatcher");
        };
        let new_top_level = !root && worktree.is_none() && parent_worktree_id.is_none();
        if let Some(refusal) =
            Self::refuse_unpinned(&launched_by, new_top_level, base_commit.as_deref())
        {
            return refusal;
        }
        // C6 Rev 2.1: the local base overrides fetching; nested never fetches.
        let fetch_base = fetch_base && !allow_local_base && parent_worktree_id.is_none();
        self.handle_spawn(SpawnParams {
            project_root,
            prompt,
            agent_type: agent,
            name,
            base,
            parent_worktree_id,
            root,
            worktree,
            terminal_command: command,
            no_auto,
            extra_args,
            plan_mode,
            trigger,
            placement,
            mode,
            fetch_base,
            base_commit,
            launched_by,
            role,
        })
        .await
    }

    async fn handle_health(&self) -> Response {
        // Restore without provisioning: a machine that never opened Home has
        // no scope, and machine views treat its absence as no Home section.
        // Before the sessions lock, so restore never waits on this holder.
        // Bounded: a stalled Home initialization (slow storage, held
        // manifest lock) must not fail health checks for the whole daemon —
        // a later health call, an app Home open or an ag-home resolve
        // finishes the restoration instead.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.restore_machine_home(),
        )
        .await;
        let home_scope = self.machine_home.get().map(|home| home.scope.clone());
        let sessions = self.sessions.lock().await;
        let (machine_id, machine_identity_error) = match self.machine_identity() {
            Some(Ok(key)) => (Some(key.machine_id()), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, None),
        };
        Response::HealthReport {
            machine_id,
            machine_identity_error,
            pid: std::process::id(),
            uptime_seconds: self.start_time.elapsed().as_secs(),
            protocol_version: PROTOCOL_VERSION,
            projects: self.registered_projects(),
            agent_count: sessions
                .values()
                .filter(|handle| handle.exit_rx.borrow().is_none())
                .count(),
            home_scope,
            daemon_version: Some(pu_core::VERSION.to_string()),
        }
    }

    async fn add_git_project(&self, root: &str, scope: &str) -> Response {
        match self.open_machine_home().await {
            Ok(home) if home.scope == scope => {}
            Ok(_) => {
                return Self::inventory_error(
                    "HOME_SCOPE_CHANGED",
                    "refresh the machine and select the project folder again".into(),
                );
            }
            Err(error) => return error,
        }
        if !Path::new(root).is_absolute() || !Path::new(root).is_dir() {
            return Self::inventory_error(
                "INVALID_PROJECT_FOLDER",
                "select an existing project folder".into(),
            );
        }
        self.open_project_with_git(root, true, true).await
    }

    async fn open_project(&self, root: &str, explicit: bool) -> Response {
        self.open_project_with_git(root, explicit, false).await
    }

    async fn open_project_with_git(
        &self,
        root: &str,
        explicit: bool,
        initialize_git: bool,
    ) -> Response {
        // This machine judges the root: a client on another OS sends it as
        // typed, and a relative one would name a folder of the daemon's own.
        if !Path::new(root).is_absolute() {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                format!("{root} must be an absolute path on this machine"),
            );
        }
        // An open cannot create a manifest before startup checks for the
        // legacy removal marker. A guarded root must finish its old removal
        // before either registration path can touch the checkout.
        self.wait_for_registry_scan().await;
        let _activity = self.lock_project(root).await;
        if let Err(error) = self.finish_pending_legacy_removal(root).await {
            return error;
        }
        if !explicit && let Some(error) = self.project_removed(root) {
            return error;
        }
        if initialize_git && let Err(error) = crate::git::initialize_project(Path::new(root)).await
        {
            return Self::inventory_error("GIT_INIT_FAILED", error.to_string());
        }
        // A chat's files are read and written below.
        if let Err(error) = self.await_late_writers(root, None).await {
            return error;
        }
        let added = !self.is_registered(root).await;
        if added {
            // What it brings along may still act by itself: opening it stops
            // the processes it names.
            if let Err(error) = self.make_inert(root).await {
                return Self::error_response(&error);
            }
        } else if let Err(error) = self.migrate_triggers(root).await {
            tracing::warn!(root, %error, "could not convert triggers");
        }
        let response = self.handle_init(root).await;
        if matches!(response, Response::InitResult { .. }) {
            if let Err(error) = self.register_project(root, explicit).await {
                return error;
            }
            self.unshare_agent_settings(root).await;
            self.migrate_hook_triggers(root, added).await;
            self.sync_project_skills(root);
        }
        response
    }

    async fn handle_init(&self, project_root: &str) -> Response {
        let project_root = project_root.to_string();
        // Agents this daemon is running. Init runs on every project open and
        // every `pu init`, so reconcile must never touch these. Checked live,
        // not snapshotted: one can be spawned or resumed while reconcile runs.
        // Nothing holds the sessions lock while waiting on the manifest lock,
        // so taking it inside the manifest update cannot deadlock.
        let sessions = self.sessions.clone();
        let root_name = project_root.clone();
        let response = tokio::task::spawn_blocking(move || {
            let root = Path::new(&project_root);
            let initial = Manifest::new(project_root.clone());
            match pu_core::manifest::initialize_manifest(root, &initial) {
                Ok(false) => {
                    Self::reconcile_agents_on_init(&project_root, |id| {
                        sessions.blocking_lock().contains_key(id)
                    });
                    return Response::InitResult { created: false };
                }
                Ok(true) => {}
                Err(error) => return Self::error_response(&error),
            }

            if let Err(e) = config::write_default_config(root) {
                return Response::Error {
                    code: "IO_ERROR".into(),
                    message: format!("failed to write config: {e}"),
                    detail: None,
                };
            }

            Response::InitResult { created: true }
        })
        .await
        .unwrap_or_else(|e| Response::Error {
            code: "INTERNAL_ERROR".into(),
            message: format!("task join error: {e}"),
            detail: None,
        });
        // Reconcile may have retired agents a previous daemon left running.
        if matches!(response, Response::InitResult { .. }) {
            self.notify_status_change(&root_name).await;
        }
        response
    }

    /// Load the machine settings, or save `update` first when given.
    async fn handle_global_agent_settings(
        &self,
        update: Option<config::GlobalAgentSettingsUpdate>,
    ) -> Response {
        tokio::task::spawn_blocking(move || {
            let result = match update {
                Some(update) => config::save_global_agent_settings(update),
                None => config::load_global_agent_settings(),
            };
            match result {
                Ok(settings) => Response::GlobalAgentSettingsReport {
                    codex_yolo: false,
                    agent_status_tracking: settings.agent_status_tracking,
                    agent_tools: settings.agent_tools,
                    launch_args: settings
                        .launch_args
                        .iter()
                        .map(|(agent, args)| (agent.clone(), format_launch_args(&args.0)))
                        .collect(),
                    commands: Some(settings.commands),
                },
                Err(e) => Response::Error {
                    code: e.code().into(),
                    message: e.to_string(),
                    detail: None,
                },
            }
        })
        .await
        .unwrap_or_else(|e| Response::Error {
            code: "INTERNAL_ERROR".into(),
            message: format!("task join error: {e}"),
            detail: None,
        })
    }

    async fn handle_get_config(&self, project_root: &str) -> Response {
        let pr = project_root.to_string();
        let cwd = self.root_agent_cwd(project_root).to_owned();
        let env = self.agent_env().await;
        tokio::task::spawn_blocking(move || {
            let root = Path::new(&pr);
            match config::load_config_strict(root) {
                Ok(cfg) => config_to_report(&cfg, Path::new(&cwd), &env),
                Err(e) => Response::Error {
                    code: e.code().into(),
                    message: e.to_string(),
                    detail: None,
                },
            }
        })
        .await
        .unwrap_or_else(|e| Response::Error {
            code: "INTERNAL_ERROR".into(),
            message: format!("task join error: {e}"),
            detail: None,
        })
    }

    async fn handle_update_agent_config(
        &self,
        project_root: &str,
        agent_name: &str,
        update: config::AgentConfigUpdate,
    ) -> Response {
        let pr = project_root.to_string();
        let name = agent_name.to_string();
        let env = self.agent_env().await;
        tokio::task::spawn_blocking(move || {
            let root = Path::new(&pr);
            match config::update_agent_config(root, &name, update) {
                Ok(cfg) => config_to_report(&cfg, root, &env),
                Err(e) => Response::Error {
                    code: e.code().into(),
                    message: e.to_string(),
                    detail: None,
                },
            }
        })
        .await
        .unwrap_or_else(|e| Response::Error {
            code: "INTERNAL_ERROR".into(),
            message: format!("task join error: {e}"),
            detail: None,
        })
    }
}

impl Drop for Engine {
    #[cfg(windows)]
    fn drop(&mut self) {
        // Terminate each agent's job so descendants do not outlive the daemon.
        if let Ok(sessions) = self.sessions.try_lock() {
            for handle in sessions.values() {
                self.pty_host.kill_now(handle);
            }
        }
    }

    #[cfg(unix)]
    fn drop(&mut self) {
        // Kill the whole process group of each child (PID == PGID via setsid at spawn)
        // so descendants like vitest/node workers don't orphan to launchd.
        if let Ok(sessions) = self.sessions.try_lock() {
            for handle in sessions.values() {
                unsafe {
                    libc::killpg(handle.pid as i32, libc::SIGKILL);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::init_and_spawn;
    use pu_core::canon::CanonicalPath;
    use pu_core::protocol::{Request, Response};
    use tempfile::TempDir;

    /// Sharing the daemon's group and terminal, an interactive shell would stop
    /// a daemon started in the background of one.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_the_login_shell_is_asked_for_its_environment_should_run_apart_from_the_daemon() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let shell = tmp.path().join("shell");
        std::fs::write(&shell, "#!/bin/sh\necho $$ $(ps -o pgid= -o tty= -p $$)\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();

        let output = Engine::login_env_command(shell.to_str().unwrap())
            .output()
            .await
            .unwrap();

        let said = String::from_utf8(output.stdout).unwrap();
        let [pid, group, terminal] = said.split_whitespace().collect::<Vec<_>>()[..] else {
            panic!("{said:?}");
        };
        assert_eq!(pid, group);
        assert!(terminal.starts_with('?'), "{said}");
    }

    #[tokio::test]
    async fn given_initialized_project_should_expose_it_in_global_health() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp
            .path()
            .canonical()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let engine = Engine::new();
        assert!(matches!(
            engine
                .handle_request(Request::Init {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { .. }
        ));
        match engine.handle_request(Request::Health).await {
            Response::HealthReport {
                projects,
                agent_count,
                ..
            } => {
                assert_eq!(projects, vec![root]);
                assert_eq!(agent_count, 0);
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawned_agent_should_return_attach_handles() {
        let (engine, agent_id, _tmp) = init_and_spawn().await;

        let handles = engine.get_attach_handles(&agent_id).await;
        assert!(
            handles.is_some(),
            "expected attach handles for spawned agent"
        );

        let (buffer, _fd, _exit_rx) = handles.unwrap();
        // Buffer exists and has a valid offset
        let _ = buffer.current_offset();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_unknown_agent_should_return_none() {
        let engine = Engine::new();
        let handles = engine.get_attach_handles("ag-nonexistent").await;
        assert!(handles.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_spawn_with_prompt_should_inject_in_background() {
        let tmp = TempDir::new().unwrap();
        let project_root = tmp.path().join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let pr = project_root.to_string_lossy().to_string();

        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;

        let resp = engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: None,
                project_root: pr,
                prompt: "hello world".into(),
                agent: "terminal".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;

        let agent_id = match resp {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        };

        // The background task should eventually drain pending_initial_inputs.
        // Allow up to 5s for the injection to complete (includes readiness
        // timeout + chunked write delays).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let still_pending = engine
                .pending_initial_inputs
                .lock()
                .await
                .contains_key(&agent_id);
            if !still_pending {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("prompt was never consumed from pending_initial_inputs");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_spawn_with_placement_should_record_it_on_manifest_and_status() {
        let tmp = TempDir::new().unwrap();
        let project_root = tmp.path().join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let pr = project_root.to_string_lossy().to_string();
        let placement = pu_core::types::SpawnPlacement {
            workspace: "ws-ag-1".into(),
            surface: 4,
        };

        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        let resp = engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: None,
                project_root: pr.clone(),
                prompt: String::new(),
                agent: "terminal".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: Some(placement.clone()),
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;
        let agent_id = match resp {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        };

        let m = pu_core::manifest::read_manifest(&project_root).unwrap();
        let Some(pu_core::types::AgentLocation::Root(agent)) = m.find_agent(&agent_id) else {
            panic!("agent missing from manifest");
        };
        assert_eq!(agent.placement, Some(placement.clone()));

        let status = engine
            .handle_request(Request::Status {
                project_root: pr,
                agent_id: Some(agent_id.clone()),
            })
            .await;
        match status {
            Response::AgentStatus(report) => assert_eq!(report.placement, Some(placement)),
            other => panic!("expected AgentStatus, got {other:?}"),
        }
        engine.kill_agents(&[agent_id]).await;
    }

    #[test]
    fn given_claude_prompt_should_inject_via_stdin() {
        assert!(Engine::should_inject_prompt_via_stdin(
            "claude", true, None, "hello"
        ));
    }

    #[test]
    fn given_codex_prompt_should_not_inject_via_stdin() {
        assert!(!Engine::should_inject_prompt_via_stdin(
            "codex", true, None, "hello"
        ));
    }

    #[test]
    fn given_non_interactive_agent_should_not_inject_via_stdin() {
        assert!(!Engine::should_inject_prompt_via_stdin(
            "terminal", false, None, "hello"
        ));
    }

    #[test]
    fn given_opencode_without_configured_flag_should_use_prompt_flag() {
        assert_eq!(
            Engine::resolved_prompt_flag("opencode", None),
            Some("--prompt".to_string())
        );
    }

    #[test]
    fn given_codex_without_configured_flag_should_use_positional_prompt() {
        assert_eq!(Engine::resolved_prompt_flag("codex", None), None);
    }

    #[test]
    fn given_configured_prompt_flag_should_be_preserved() {
        assert_eq!(
            Engine::resolved_prompt_flag("codex", Some("--prompt")),
            Some("--prompt".to_string())
        );
    }

    fn agent_cfg(name: &str, launch_args: Option<Vec<String>>) -> pu_core::types::AgentConfig {
        pu_core::types::AgentConfig {
            driver: Default::default(),
            mode: Default::default(),
            model: Default::default(),
            name: name.into(),
            command: name.into(),
            prompt_flag: None,
            interactive: true,
            launch_args,
            machine_launch_args: None,
            project_command: None,
            machine_command: None,
        }
    }

    #[test]
    fn given_project_and_machine_launch_args_should_report_both_and_resolve_project() {
        // given
        let mut cfg = pu_core::types::Config::default();
        let codex = cfg.agents.get_mut("codex").unwrap();
        codex.launch_args = Some(vec!["--search".into()]);
        codex.machine_launch_args = Some(vec!["--sandbox".into(), "read-only".into()]);

        // when
        let Response::ConfigReport { agents, .. } = config_to_report(&cfg, Path::new("/"), &[])
        else {
            panic!("expected ConfigReport");
        };

        // then
        let codex = agents.iter().find(|a| a.name == "codex").unwrap();
        assert_eq!(codex.project_launch_args.as_deref(), Some("--search"));
        assert_eq!(
            codex.machine_launch_args.as_deref(),
            Some("--sandbox read-only")
        );
        assert_eq!(codex.resolved_launch_args, vec!["--search"]);
    }

    #[test]
    fn given_machine_command_and_added_agents_should_report_hints_and_origin() {
        // given
        let mut cfg = pu_core::types::Config::default();
        let claude = cfg.agents.get_mut("claude").unwrap();
        claude.machine_command = Some("scripts/agent-launch.sh claude".into());
        claude.command = "scripts/agent-launch.sh claude".into();
        let mut aider = pu_core::types::AgentConfig::named("aider");
        aider.machine_command = Some("npx aider".into());
        aider.command = "npx aider".into();
        cfg.agents.insert("aider".into(), aider);
        let mut goose = pu_core::types::AgentConfig::named("goose");
        goose.project_command = Some("goose session".into());
        goose.command = "goose session".into();
        cfg.agents.insert("goose".into(), goose);

        // when
        let Response::ConfigReport { agents, .. } = config_to_report(&cfg, Path::new("/"), &[])
        else {
            panic!("expected ConfigReport");
        };

        // then — each grey hint is what runs when the project field is empty
        let get = |id: &str| agents.iter().find(|a| a.id.as_deref() == Some(id)).unwrap();
        let claude = get("claude");
        assert_eq!(claude.project_command, None);
        assert_eq!(
            claude.inherited_command.as_deref(),
            Some("scripts/agent-launch.sh claude")
        );
        assert_eq!(claude.origin.as_deref(), Some("builtin"));
        assert_eq!(get("codex").inherited_command.as_deref(), Some("codex"));
        let aider = get("aider");
        assert_eq!(aider.origin.as_deref(), Some("machine"));
        assert_eq!(aider.command, "npx aider");
        let goose = get("goose");
        assert_eq!(goose.origin.as_deref(), Some("project"));
        assert_eq!(goose.project_command.as_deref(), Some("goose session"));
        assert_eq!(goose.inherited_command.as_deref(), Some("goose"));
    }

    #[test]
    fn given_claude_build_resume_without_launch_args_should_launch_bare() {
        // given
        let engine = Engine::new();
        let agent_cfg = agent_cfg("claude", None);

        // when
        let (cmd, args, sid) = engine
            .build_resume_command("claude", &agent_cfg, Some("sess-123"))
            .unwrap();

        // then — no permission flags unless the user configured them
        assert_eq!(cmd, "claude");
        assert_eq!(args, vec!["--resume", "sess-123"]);
        assert_eq!(sid, Some("sess-123".to_string()));
    }

    #[test]
    fn given_claude_build_resume_with_machine_launch_args_should_include_them() {
        // given — the owner opted into auto mode for all projects
        let engine = Engine::new();
        let mut agent_cfg = agent_cfg("claude", None);
        agent_cfg.machine_launch_args = Some(vec!["--dangerously-skip-permissions".into()]);

        // when
        let (_, args, _) = engine
            .build_resume_command("claude", &agent_cfg, Some("sess-456"))
            .unwrap();

        // then
        assert_eq!(
            args,
            vec!["--dangerously-skip-permissions", "--resume", "sess-456"]
        );
    }

    #[test]
    fn given_claude_build_resume_with_empty_project_args_should_ignore_machine_args() {
        // given
        let engine = Engine::new();
        let mut agent_cfg = agent_cfg("claude", Some(vec![]));
        agent_cfg.machine_launch_args = Some(vec!["--dangerously-skip-permissions".into()]);

        // when
        let (_, args, _) = engine
            .build_resume_command("claude", &agent_cfg, Some("sess-456"))
            .unwrap();

        // then
        assert_eq!(args, vec!["--resume", "sess-456"]);
    }

    #[test]
    fn given_codex_build_resume_with_custom_launch_args_should_place_before_subcommand() {
        // given
        let engine = Engine::new();
        let agent_cfg = agent_cfg("codex", Some(vec!["--search".into()]));

        // when
        let (cmd, args, _) = engine
            .build_resume_command("codex", &agent_cfg, Some("session-exact"))
            .unwrap();

        // then — top-level flags must precede the subcommand
        assert_eq!(cmd, "codex");
        assert_eq!(
            args,
            vec!["--search", "--no-daemon", "resume", "session-exact"]
        );
    }

    #[test]
    fn given_pi_build_resume_should_reopen_a_known_session_and_else_start_afresh() {
        let engine = Engine::new();
        let resumed = |args: Option<Vec<String>>, session| {
            engine
                .build_resume_command("pi", &agent_cfg("pi", args), session)
                .unwrap()
        };
        assert_eq!(
            resumed(None, Some("s1")).1,
            ["--session-id".to_owned(), "s1".into()]
        );
        assert!(resumed(None, None).1.is_empty());
        // Told which session to use, pi is left to it.
        let (_, args, session) = resumed(Some(vec!["--continue".into()]), Some("s1"));
        assert_eq!(args, ["--continue"]);
        assert_eq!(session, None);
    }

    #[test]
    fn given_terminal_build_resume_with_machine_launch_args_should_include_them() {
        // given — the owner configured a login shell for every project
        let engine = Engine::new();
        let mut agent_cfg = agent_cfg("terminal", None);
        agent_cfg.command = "shell".into();
        agent_cfg.machine_launch_args = Some(vec!["-l".into()]);

        // when
        let (cmd, args, sid) = engine
            .build_resume_command("terminal", &agent_cfg, None)
            .unwrap();

        // then — resume restarts the shell with the same options as spawn
        assert_eq!(cmd, crate::os::login_shell());
        assert_eq!(args, vec!["-l"]);
        assert_eq!(sid, None);
    }

    #[test]
    fn given_terminal_build_resume_with_project_launch_args_should_prefer_them() {
        // given
        let engine = Engine::new();
        let mut agent_cfg = agent_cfg("terminal", Some(vec!["-i".into()]));
        agent_cfg.command = "shell".into();
        agent_cfg.machine_launch_args = Some(vec!["-l".into()]);

        // when
        let (cmd, args, _) = engine
            .build_resume_command("terminal", &agent_cfg, None)
            .unwrap();

        // then
        assert_eq!(cmd, crate::os::login_shell());
        assert_eq!(args, vec!["-i"]);
    }

    #[test]
    fn given_codex_build_resume_without_launch_args_should_add_no_permission_flags() {
        // given
        let engine = Engine::new();
        let agent_cfg = agent_cfg("codex", None);

        // when
        let (cmd, args, _) = engine
            .build_resume_command("codex", &agent_cfg, Some("session-exact"))
            .unwrap();

        // then
        assert_eq!(cmd, "codex");
        assert_eq!(args, vec!["--no-daemon", "resume", "session-exact"]);
    }

    #[test]
    fn given_no_auto_should_ignore_project_and_machine_launch_args() {
        // given
        let mut project = agent_cfg("claude", Some(vec!["--verbose".into()]));
        let mut machine = agent_cfg("claude", None);
        machine.machine_launch_args = Some(vec!["--dangerously-skip-permissions".into()]);
        project.machine_launch_args = machine.machine_launch_args.clone();

        // then
        assert!(Engine::spawn_launch_args("claude", &project, true).is_empty());
        assert!(Engine::spawn_launch_args("claude", &machine, true).is_empty());
    }

    #[test]
    fn given_spawn_without_no_auto_should_use_configured_launch_args() {
        let mut cfg = agent_cfg("claude", None);
        assert!(Engine::spawn_launch_args("claude", &cfg, false).is_empty());
        cfg.machine_launch_args = Some(vec!["--model".into(), "opus".into()]);
        assert_eq!(
            Engine::spawn_launch_args("claude", &cfg, false),
            vec!["--model", "opus"]
        );
        cfg.launch_args = Some(vec!["--verbose".into()]);
        assert_eq!(
            Engine::spawn_launch_args("claude", &cfg, false),
            vec!["--verbose"]
        );
    }

    #[test]
    fn given_snapshot_collision_should_nullify_message_id() {
        // given: a session file where a file-history-snapshot reuses a real message uuid
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("session.jsonl");
        let content = [
            r#"{"uuid":"u1","type":"summary","parentUuid":null}"#,
            r#"{"uuid":"u2","type":"assistant","message":{"content":"hello"}}"#,
            r#"{"type":"file-history-snapshot","messageId":"u2","data":{}}"#,
        ]
        .join("\n")
            + "\n";
        std::fs::write(&path, &content).unwrap();

        // when
        let repaired = repair_session_file(&path);

        // then
        assert!(repaired);
        let result = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = result
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // The snapshot's messageId should be null
        assert_eq!(lines[2]["messageId"], serde_json::Value::Null);
        // Backup should exist
        assert!(tmp.path().join("session.jsonl.bak").exists());
    }

    #[test]
    fn given_broken_parent_uuid_should_fix_reference() {
        // given: a session file where an entry's parentUuid points to a non-existent uuid
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("session.jsonl");
        let content = [
            r#"{"uuid":"u1","type":"summary","parentUuid":null}"#,
            r#"{"uuid":"u2","parentUuid":"u1","type":"assistant"}"#,
            r#"{"uuid":"u3","parentUuid":"DOES_NOT_EXIST","type":"assistant"}"#,
        ]
        .join("\n")
            + "\n";
        std::fs::write(&path, &content).unwrap();

        // when
        let repaired = repair_session_file(&path);

        // then
        assert!(repaired);
        let result = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = result
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // u3's parentUuid should now point to u2 (nearest preceding)
        assert_eq!(lines[2]["parentUuid"], "u2");
    }

    #[test]
    fn given_disconnected_root_should_stitch() {
        // given: a session file with two entries having parentUuid: null (disconnected roots)
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("session.jsonl");
        let content = [
            r#"{"uuid":"u1","type":"summary","parentUuid":null}"#,
            r#"{"uuid":"u2","parentUuid":"u1","type":"assistant"}"#,
            r#"{"uuid":"u3","parentUuid":null,"type":"assistant"}"#,
        ]
        .join("\n")
            + "\n";
        std::fs::write(&path, &content).unwrap();

        // when
        let repaired = repair_session_file(&path);

        // then
        assert!(repaired);
        let result = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = result
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // u3's parentUuid should now point to u2 (nearest preceding)
        assert_eq!(lines[2]["parentUuid"], "u2");
    }

    // --- build_resume_command tests ---

    fn dummy_agent_cfg(name: &str) -> pu_core::types::AgentConfig {
        pu_core::types::AgentConfig {
            driver: Default::default(),
            mode: Default::default(),
            model: Default::default(),
            name: name.into(),
            command: name.into(),
            prompt_flag: None,
            interactive: true,
            launch_args: None,
            machine_launch_args: None,
            project_command: None,
            machine_command: None,
        }
    }

    #[test]
    fn given_opencode_resume_should_use_exact_session() {
        let engine = Engine::new();
        let cfg = dummy_agent_cfg("opencode");
        let (cmd, args, _) = engine
            .build_resume_command("opencode", &cfg, Some("ses_exact"))
            .unwrap();
        assert_eq!(cmd, "opencode");
        assert!(args.contains(&"--session".to_string()));
        assert!(args.contains(&"ses_exact".to_string()));
        assert!(!args.contains(&"--continue".to_string()));
        assert!(!args.contains(&"--agent".to_string()));
    }

    #[test]
    fn given_intact_file_should_not_modify() {
        // given: a perfectly valid session file
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("session.jsonl");
        let content = [
            r#"{"uuid":"u1","type":"summary","parentUuid":null}"#,
            r#"{"uuid":"u2","parentUuid":"u1","type":"assistant"}"#,
            r#"{"uuid":"u3","parentUuid":"u2","type":"assistant"}"#,
        ]
        .join("\n")
            + "\n";
        std::fs::write(&path, &content).unwrap();

        // when
        let repaired = repair_session_file(&path);

        // then: no changes needed
        assert!(!repaired);
        // No backup file should be created
        assert!(!tmp.path().join("session.jsonl.bak").exists());
    }
}

// These probe /bin executables and Unix mode bits.
#[cfg(all(test, unix))]
mod workspace_catalog_tests {
    use super::*;
    use pu_core::canon::CanonicalPath;
    use std::os::unix::fs::PermissionsExt;

    fn agent(command: &str) -> pu_core::types::AgentConfig {
        pu_core::types::AgentConfig {
            driver: Default::default(),
            mode: Default::default(),
            model: Default::default(),
            name: "Friendly display label".into(),
            command: command.into(),
            prompt_flag: None,
            interactive: true,
            launch_args: None,
            machine_launch_args: None,
            project_command: None,
            machine_command: None,
        }
    }

    #[test]
    fn given_custom_labels_and_missing_binary_should_report_canonical_id_and_actual_availability() {
        let root = tempfile::tempdir().unwrap();
        let mut cfg = pu_core::types::Config::default();
        cfg.agents.clear();
        cfg.agents.insert("canonical-id".into(), agent("/bin/sh"));
        cfg.agents
            .insert("missing-id".into(), agent("missing-purepoint-test-binary"));
        cfg.agents.insert("terminal".into(), agent("/bin/sh"));
        let Response::ConfigReport {
            agents,
            terminal_available,
            ..
        } = config_to_report(&cfg, root.path(), &[("PATH".into(), "/bin".into())])
        else {
            panic!("expected catalog");
        };
        assert_eq!(agents[0].id.as_deref(), Some("canonical-id"));
        assert_eq!(agents[0].name, "Friendly display label");
        assert_eq!(agents[0].available, Some(true));
        assert_eq!(agents[1].available, Some(false));
        assert_eq!(terminal_available, Some(true));
        assert_eq!(agents.len(), 2);
    }

    #[test]
    fn given_known_agents_should_report_only_those_installed_or_configured() {
        // given: Cursor is installed, Goose configured, Gemini neither
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("cursor-agent");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let known = |id: &str| pu_core::types::AgentConfig {
            command: pu_core::types::default_command(id),
            ..pu_core::types::AgentConfig::named(id)
        };
        let mut cfg = pu_core::types::Config::default();
        cfg.agents.clear();
        for id in ["cursor", "gemini", "goose"] {
            cfg.agents.insert(id.into(), known(id));
        }
        cfg.agents["goose"].machine_command = Some("goose".into());
        let path = root.path().display().to_string();

        // when
        let Response::ConfigReport { agents, .. } =
            config_to_report(&cfg, root.path(), &[("PATH".into(), path)])
        else {
            panic!("expected catalog");
        };

        // then
        let reported: Vec<_> = agents
            .iter()
            .map(|agent| {
                (
                    agent.id.as_deref().unwrap(),
                    agent.available.unwrap(),
                    agent.origin.as_deref().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            reported,
            [("cursor", true, "builtin"), ("goose", false, "machine")]
        );
        assert_eq!(agents[0].command, "cursor-agent");
    }

    #[tokio::test]
    async fn given_scoped_terminal_spawn_should_publish_root_and_worktree_inventory_membership() {
        use pu_core::protocol::{InventoryKind, Request};
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let project = project.canonical().unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ],
        ] {
            assert!(
                pu_core::git_env::git()
                    .args(args)
                    .current_dir(&project)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let engine = Engine::with_project_registry(temp.path().join("registry.json")).unwrap();
        engine
            .login_env
            .set(vec![("PATH".into(), "/usr/bin:/bin".into())])
            .unwrap();
        let root = project.to_string_lossy().into_owned();
        assert!(matches!(
            engine
                .handle_request(Request::Init {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { .. }
        ));
        let Response::CreateWorktreeResult { worktree_id, .. } = engine
            .handle_request(Request::CreateWorktree {
                project_root: root.clone(),
                name: Some("terminal-fixture".into()),
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            })
            .await
        else {
            panic!("worktree fixture creation failed");
        };
        let mut ids = vec![];
        for worktree in [None, Some(worktree_id.clone())] {
            let request: Request = serde_json::from_value(serde_json::json!({"type":"spawn", "project_root":root, "agent":"terminal", "prompt":"", "root":worktree.is_none(), "worktree":worktree})).unwrap();
            let response = engine.handle_request(request).await;
            let Response::SpawnResult { agent_id, .. } = response else {
                engine.kill_all_sessions(Duration::from_millis(50)).await;
                panic!("terminal launch failed: {response:?}");
            };
            ids.push(agent_id);
        }
        let Response::Inventory(agents) = engine
            .handle_request(Request::Inventory {
                project_root: None,
                kind: InventoryKind::Agents,
                state: None,
            })
            .await
        else {
            panic!("expected inventory");
        };
        engine.kill_all_sessions(Duration::from_millis(50)).await;
        for (index, id) in ids.iter().enumerate() {
            let agent = agents.agents.iter().find(|a| &a.id == id).unwrap();
            assert_eq!(agent.project_root.as_deref(), Some(root.as_str()));
            assert_eq!(
                agent.worktree_id.as_deref(),
                if index == 0 {
                    None
                } else {
                    Some(worktree_id.as_str())
                }
            );
        }
        let Response::Inventory(worktrees) = engine
            .handle_request(Request::Inventory {
                project_root: None,
                kind: InventoryKind::Worktrees,
                state: None,
            })
            .await
        else {
            panic!("expected worktrees");
        };
        assert!(
            worktrees
                .worktrees
                .iter()
                .any(|w| w.id == worktree_id && w.agent_ids.contains(&ids[1]))
        );
    }

    /// Review of SIM: a recording may take a minute to save, and agents have seconds.
    #[tokio::test]
    async fn given_a_recording_that_does_not_end_should_still_stop_agents_gracefully() {
        use std::sync::atomic::Ordering;
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().canonical().unwrap().join("project");
        std::fs::create_dir(&project).unwrap();
        let root = project.to_string_lossy().into_owned();
        let fake = crate::sim::fakes::Fake::with(&[]);
        fake.finish_ms.store(60_000, Ordering::SeqCst);
        let engine = Engine::with_project_registry(temp.path().join("registry.json"))
            .unwrap()
            .with_sims(fake.manager(temp.path()));
        engine
            .login_env
            .set(vec![("PATH".into(), "/usr/bin:/bin".into())])
            .unwrap();
        let ask = |request: serde_json::Value| {
            engine.handle_request(serde_json::from_value(request).unwrap())
        };
        ask(serde_json::json!({"type": "init", "project_root": root})).await;
        let agent = ask(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "", "root": true,
        }))
        .await;
        assert!(matches!(agent, Response::SpawnResult { .. }), "{agent:?}");
        for op in [
            serde_json::json!({"action": "open"}),
            serde_json::json!({"action": "record", "on": true}),
        ] {
            let answer = ask(serde_json::json!({
                "type": "sim", "project_root": root, "caller": "ag-1", "op": op,
            }))
            .await;
            assert!(matches!(answer, Response::Sim { .. }), "{answer:?}");
        }
        let pid = engine.sessions.lock().await.values().next().unwrap().pid;
        engine
            .shutdown(Duration::from_secs(3), Duration::from_millis(100))
            .await;
        assert!(engine.sessions.lock().await.is_empty());
        assert!(engine.shutdown_killed.lock().unwrap().contains(&pid));
        assert!(fake.stopped.load(Ordering::SeqCst) > 0, "the engines ended");
    }

    #[test]
    fn given_login_path_and_root_relative_executables_should_probe_without_execution() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("tools")).unwrap();
        let executable = root.path().join("tools/worker");
        std::fs::write(&executable, "#!/bin/sh\nexit 99\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let env = [(
            "PATH".into(),
            root.path().join("tools").display().to_string(),
        )];
        assert!(catalog_executable_available(
            &agent("worker --flag"),
            "custom",
            root.path(),
            &env
        ));
        assert!(catalog_executable_available(
            &agent("./tools/worker"),
            "custom",
            root.path(),
            &[]
        ));
        assert!(!catalog_executable_available(
            &agent("worker"),
            "custom",
            &root.path().join("tools"),
            &[("PATH".into(), "".into())]
        ));
        assert!(!catalog_executable_available(
            &agent("./tools/worker"),
            "custom",
            &root.path().join("tools"),
            &[]
        ));
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!catalog_executable_available(
            &agent("worker"),
            "custom",
            root.path(),
            &env
        ));
        assert!(!catalog_executable_available(
            &agent(""),
            "custom",
            root.path(),
            &env
        ));
    }
}

#[cfg(all(test, windows))]
mod windows_catalog_tests {
    use super::*;

    fn agent(command: &str) -> pu_core::types::AgentConfig {
        pu_core::types::AgentConfig {
            driver: None,
            mode: None,
            model: None,
            name: "Agent".into(),
            command: command.into(),
            prompt_flag: None,
            interactive: true,
            launch_args: None,
            machine_launch_args: None,
            project_command: None,
            machine_command: None,
        }
    }

    #[test]
    fn given_cmd_only_agent_in_path_with_spaces_should_be_available() {
        let root = tempfile::tempdir().unwrap();
        let tools = root.path().join("Program Files").join("npm tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("codex.cmd"), "@echo off\r\n").unwrap();
        let elsewhere = root.path().join("empty dir");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let path = pu_core::env_path::join_unique([elsewhere, tools.clone()]);
        let env = [("PATH".to_string(), path)];

        assert!(catalog_executable_available(
            &agent("codex --flag"),
            "codex",
            root.path(),
            &env
        ));
        assert!(!catalog_executable_available(
            &agent("claude"),
            "claude",
            root.path(),
            &env
        ));
        // A root-relative command resolves against the cwd, PATHEXT included.
        std::fs::create_dir(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin").join("worker.bat"), "@echo off\r\n").unwrap();
        assert!(catalog_executable_available(
            &agent(r".\bin\worker"),
            "custom",
            root.path(),
            &[]
        ));
        assert!(!catalog_executable_available(
            &agent(""),
            "custom",
            root.path(),
            &env
        ));
    }

    #[tokio::test]
    async fn given_windows_agent_env_should_find_cmd_and_ping_through_its_path() {
        let env = Engine::new().agent_env().await;
        let path: Vec<_> = env
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .collect();
        assert_eq!(path.len(), 1, "{path:?}");
        let parts: Vec<_> = std::env::split_paths(&path[0].1).collect();
        assert!(parts.iter().all(|p| !p.as_os_str().is_empty()), "{parts:?}");
        assert_eq!(std::env::join_paths(&parts).unwrap(), path[0].1.as_str());
        for tool in ["cmd", "ping"] {
            assert!(
                which::which_in(tool, Some(&path[0].1), ".").is_ok(),
                "{tool} not found in {}",
                path[0].1
            );
        }
        assert!(!env.iter().any(|(k, _)| k.eq_ignore_ascii_case("NO_COLOR")));
    }

    #[test]
    fn given_shell_sentinel_should_resolve_windows_shell() {
        let (command, args) =
            Engine::parse_agent_command(&agent("shell -NoLogo"), "terminal").unwrap();
        assert_eq!(command, crate::os::login_shell());
        assert_eq!(args, ["-NoLogo"]);
        let name = std::path::Path::new(&command)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_lowercase();
        assert!(
            ["pwsh.exe", "powershell.exe", "cmd.exe"].contains(&name.as_str()),
            "{command}"
        );
    }
}

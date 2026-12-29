mod batches;
mod browser;
mod caller;
mod encoding;
mod inventory;
pub mod operations;
pub mod own_tools;
mod payloads;
mod placement;
mod project_settings;
mod push;
mod sim;
mod skills;
mod targets;
mod triggers;
mod update;
mod workspace;

#[cfg(test)]
mod tests;

pub use batches::*;
pub use browser::*;
pub use caller::*;
pub use inventory::*;
pub use operations::{Operation, Permission, Reach};
pub use own_tools::{
    AddedBy, FetchedFrom, FoundTool, Lasting, Offered, OwnTool, OwnToolCall, OwnToolInfo,
    OwnToolState, OwnToolset, PersonAnswer, PersonAnswered, PersonQuestion, PhoneAnswered,
    PhoneSaid, PlanText, RULE_GONE, Runs, Secret, Secrets, SignIn, SignInState,
};
pub use payloads::*;
pub use placement::*;
pub use project_settings::*;
pub use push::*;
pub use sim::*;
pub use skills::*;
pub use targets::*;
pub use triggers::*;
pub use update::*;
pub use workspace::*;

use serde::{Deserialize, Serialize};

use crate::types::{AgentStatus, CommitCheckPhase, CommitChecks, TriggerDraft, WorktreeEntry};
use indexmap::IndexMap;

pub const PROTOCOL_VERSION: u32 = 28;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
// Every `Option` field may be left out of a request (serde reads it as `None`).
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum Request {
    /// The first line of a connection, from a caller with something to say
    /// of who it is. The daemon knows it by its process as well, and takes
    /// neither field as a way to be more than that. Nothing answers it; one
    /// that is refused gets an `Error` and the connection closes.
    Identify {
        /// A chat's `pu mcp` proves its agent with this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        credential: Option<Credential>,
        /// The run the caller's environment names (`PU_RUN_ID`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        run_id: Option<String>,
        /// What the connection's requests are for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        call: Option<ToolCall>,
    },
    /// Which agent the daemon takes this caller for.
    WhoAmI,
    /// Whether PurePoint's app can prove to the daemon of its Mac that it is
    /// the one that asks: refused (`APP_ONLY`) as what only it may do, and
    /// (`PERSON_ONLY`) where an agent could be behind it. → `Ok`
    AppProof,
    /// What agents and other machines did through this daemon, newest last.
    Audit {
        /// Only what this agent or machine did, or what was done to it.
        #[serde(default)]
        about: Option<String>,
        /// Unix seconds.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(type = "number | null", optional))]
        since: Option<i64>,
        /// The most entries: the newest are kept.
        limit: u32,
    },
    Read {
        project_root: String,
        agent_id: String,
        limit: usize,
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        session_id: Option<String>,
    },
    /// A daemon-owned inventory; no project root means all registered projects.
    Inventory {
        #[serde(default)]
        project_root: Option<String>,
        kind: InventoryKind,
        #[serde(default)]
        state: Option<AgentQueryState>,
    },
    ResolveAgent {
        agent_id: String,
        #[serde(default)]
        project_root: Option<String>,
    },
    /// Set the registered projects' order, which every client shows. Registered
    /// roots left out follow in their current order; unknown roots are ignored.
    ReorderProjects {
        project_roots: Vec<String>,
    },
    /// Register (or update) an app install for push notifications.
    PushRegister {
        device: PushDeviceRegistration,
    },
    /// Stop pushing to a device.
    PushUnregister {
        device_id: String,
    },
    /// The devices this daemon pushes to.
    PushDevices,
    /// Send a test push to one device and report the relay's answer.
    PushTest {
        device_id: String,
    },
    /// Restart this daemon (MESH-ADMIN, C51): it answers, stops its agents
    /// as a shutdown does (they resume), and starts again. Operation
    /// `daemon_restart`, granted by name only.
    DaemonRestart,
    /// Install a published release the way this computer was installed (its
    /// desktop app, or the release installer), then restart (C51). Answered
    /// at once by `UpdateStatus`; one already running is answered instead of
    /// starting a second. `version` defaults to the latest, and is refused
    /// where the desktop app updates. Operation `daemon_update`, granted by
    /// name only.
    DaemonUpdate {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        version: Option<String>,
    },
    /// The last update this daemon was asked for (`UpdateStatus`). Operation
    /// `daemon_update`.
    DaemonUpdateStatus,
    /// The desktop app that installed this daemon, on a connection it keeps
    /// open for as long as it runs. Answered by `Ok`, then an
    /// `AppUpdateRequested` for each update it is to install. Remembered on
    /// disk, so the daemon can open the app when it is closed. Any further
    /// line ends the stream. Local only: refused for every peer.
    RegisterApp {
        /// The app to open: the `.app` bundle on a Mac, the installed
        /// `purepoint-windows.exe` on Windows. Absolute.
        path: String,
        version: String,
        /// Whether this copy can install updates (a development build can't).
        can_update: bool,
    },
    /// How far the app got with the update `id` it was asked for. Answered
    /// by `UpdateStatus`. An error means stop: the update is over, isn't the
    /// running one, or whoever asked for it was removed from the mesh.
    /// Report `done` only when already on the latest version (`to_version`
    /// is then the running one); otherwise the restarted daemon writes it.
    /// Local only: refused for every peer.
    ReportAppUpdate {
        id: String,
        phase: UpdatePhase,
        /// The version being installed, once known. Left out keeps what was
        /// reported before.
        #[serde(default)]
        to_version: Option<String>,
        /// With `failed`: why, in one plain sentence.
        #[serde(default)]
        message: Option<String>,
    },
    /// Send magic packets for `member` on this computer's own networks
    /// (C51), to the targets this computer recorded for it from the hub's
    /// presence, never ones the caller names. Operation `wake`, granted by
    /// name only.
    Wake {
        member: String,
    },
    Health,
    /// This machine's load, memory, disk, running agents and heavy builds,
    /// battery and installed agent CLIs (MESH-LOAD): one
    /// `Response::MachineStats`, sampled on demand and cached for 2 s. A
    /// default read between machines, like `Health`; it names no project.
    MachineStats,
    /// A `Response::MachineStats` now and every 3 s after, until the client
    /// hangs up or sends anything. Nothing is sampled while nobody is
    /// subscribed (MESH-ISSUE.58). A default read, routable to a member
    /// with `MeshPeerCall`.
    SubscribeMachineStats,
    /// Negotiate the authenticated daemon account's durable Home workspace.
    OpenMachineHome,
    /// Spawn request for Home. The inner Spawn must have an empty project scope.
    SpawnMachineHome {
        scope: String,
        request_id: String,
        launch: Box<Request>,
    },
    /// Initialize Git if needed, then explicitly register the selected folder.
    AddProject {
        project_root: String,
        scope: String,
    },
    Init {
        project_root: String,
    },
    /// Explicitly add a project, including one that was previously removed.
    ReopenProject {
        project_root: String,
    },
    /// Forget a registered project on this daemon. Its files and `.pu/` are kept
    /// so that it can be added again with ReopenProject. A peer needs the
    /// `projects` grant (C42), and `suspend` and `kill` to stop its agents.
    RemoveProject {
        project_root: String,
        /// Suspend the project's live agents instead of refusing the removal.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        suspend_agents: bool,
    },
    /// Preview, or with `apply` perform, the one-time worktree manifest
    /// migration of a project on this computer: what `pu migrate-worktrees`
    /// does in its primary checkout. A peer needs the `projects` grant (C42),
    /// as for reopening the project. Answers `WorktreeMigration`.
    MigrateWorktrees {
        project_root: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        apply: bool,
    },
    /// Stream the registered project roots: once now, then on every change.
    SubscribeProjects,
    /// Add a remote to a registered project after `git ls-remote` reads it,
    /// and optionally push the current branch (C4, protocol 24). Answers
    /// `PublishProjectResult`, then pushes `ProjectsChanged`.
    PublishProject {
        project_root: String,
        remote_url: String,
        /// The remote's name; `origin` when left out.
        #[serde(default)]
        remote_name: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        push: bool,
    },
    /// Where `CloneProject` would put `remote_url` by default (C5, protocol 24).
    SuggestCloneDir {
        remote_url: String,
    },
    /// Clone `remote_url` into `dest_dir` and register it (C5, protocol 24).
    /// Streams `CloneProgress`, then ends with `CloneProjectResult` or `Error`.
    CloneProject {
        request_id: String,
        remote_url: String,
        dest_dir: String,
    },
    /// Cancel a `CloneProject`. Answers `Ok` at once, also for an unknown or
    /// finished `request_id`; the clone's own stream ends with `CANCELLED`.
    CancelClone {
        request_id: String,
    },
    Spawn {
        project_root: String,
        prompt: String,
        /// Blank: the `defaultAgent` of the project's config.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        agent: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        root: bool,
        #[serde(default)]
        worktree: Option<String>,
        #[serde(default)]
        command: Option<String>,
        /// Launch the bare agent command, ignoring configured launch args (project and machine).
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        no_auto: bool,
        /// Additional CLI args appended after launch args (from --agent-args)
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        extra_args: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        plan_mode: bool,
        /// A trigger preset to add to the new chat.
        #[serde(default)]
        trigger: Option<String>,
        /// The app tab this agent is for; recorded on its manifest entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<crate::types::SpawnPlacement>,
        /// Host the agent as a chat the daemon drives, or as a terminal.
        /// Unset uses the agent's configured mode or the daemon's capability-based default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<crate::types::AgentMode>,
        /// Legacy hint from clients that render chat. The daemon now applies
        /// the same capability-based default even if the hint is absent.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        prefer_chat: bool,
        /// Fetch `base` from the identifying remote first and branch from the
        /// remote-tracking ref (C6, protocol 24). A failed fetch answers
        /// `WorktreeFetchFailed` and creates nothing.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        fetch_base: bool,
        /// With `fetch_base`, the explicit "Use local <base>" choice after a
        /// `WorktreeFetchFailed`: branch from the local base without fetching.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        allow_local_base: bool,
        /// Start the new worktree at exactly this commit (MESH-BRIDGE, R2
        /// source preparation): the receiver takes it from its own objects or
        /// fetches it from one of its sources (the identifying remote; later
        /// the hub mirror), verifies it, and otherwise answers
        /// `SOURCE_UNAVAILABLE` and creates nothing. Never a branch tip in
        /// its place. `base` still names the branch the worktree is based on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        base_commit: Option<String>,
        /// The caller's operation ID (C11, MESH-BRIDGE): a repeat with the
        /// same request returns the first one's answer instead of launching
        /// again; with another request it is `OP_CONFLICT`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        op_id: Option<String>,
        /// The role to start it in (ROLE-6). Unset: that of the agent that
        /// asks, or for the person one that may do everything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        role: Option<String>,
    },
    /// The current state of a chat agent's conversation.
    ConversationGet {
        agent_id: String,
        /// Only the newest this many items; the snapshot says how many were left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        /// Limit the page to items strictly older than this item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        before_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        queue_preview: bool,
    },
    /// What changed after a revision the client already holds, for clients
    /// that poll instead of subscribing. Replies with `conversation_updates`,
    /// or a whole `conversation` when the daemon no longer holds the changes.
    ConversationPoll {
        agent_id: String,
        #[cfg_attr(feature = "ts", ts(type = "number"))]
        after_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        queue_preview: bool,
    },
    /// What a chat's agent may do with the apps on the computer it runs on,
    /// and which it is using now: at once, or once that is something else than
    /// at revision `after`, or after a while. → `ConversationComputer`
    ConversationComputer {
        agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        after: Option<String>,
    },
    /// Whether each configured agent is installed, signed in and usable as a
    /// chat. Runs only quick, passive commands: it never opens a session.
    AgentHealth {
        project_root: String,
    },
    /// The current state, then every change as it happens. Any later
    /// request on the connection ends the stream.
    ConversationSubscribe {
        agent_id: String,
        /// Only the newest this many items in the first snapshot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Submit a message. It runs as its own turn, after any turn in progress;
    /// while one runs it waits in the snapshot's `queued` list.
    ConversationSend {
        agent_id: String,
        text: String,
        /// Bind to the displayed native ID. An empty string binds to no native ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected_session_id: Option<String>,
        /// Files uploaded with `attach_file`, sent only to an agent that
        /// reports `attachments`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        attachments: Vec<crate::conversation::Attachment>,
        /// Files named with `@`, relative to the agent's working directory.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        mentions: Vec<crate::conversation::Mention>,
    },
    /// Idempotent chat submission. The request ID is scoped to the target chat.
    ConversationSubmit {
        agent_id: String,
        request_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected_session_id: Option<String>,
        /// Prefer non-interrupting delivery to the running turn.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        follow_up: bool,
        /// Bind follow-up to the turn the composer displayed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        follow_up_turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        attachments: Vec<crate::conversation::Attachment>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        mentions: Vec<crate::conversation::Mention>,
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        ui: bool,
    },
    /// Explicitly steer a durable submission, falling back to its FIFO slot.
    ConversationSubmitSteered {
        agent_id: String,
        request_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected_session_id: Option<String>,
        /// A composer can bind the action to the turn the person saw.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected_turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        attachments: Vec<crate::conversation::Attachment>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        mentions: Vec<crate::conversation::Mention>,
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        ui: bool,
    },
    /// Look up a receipt after reconnecting. Select by request or turn ID.
    ConversationDelivery {
        agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        turn_id: Option<String>,
    },
    /// Read a preview chunk from an attachment on a conversation item.
    ConversationAttachmentRead {
        agent_id: String,
        item_id: String,
        attachment_index: usize,
        #[cfg_attr(feature = "ts", ts(type = "number"))]
        offset: u64,
    },
    /// The question that a request stands in for, whose ID says that it brings
    /// a plan ([`crate::conversation::PERSON_PLAN`]).
    ConversationPlan {
        agent_id: String,
        request_id: String,
    },
    /// The question that a request stands in for, whose ID says that a phone
    /// signs the answer ([`crate::conversation::PERSON_SIGNED`]).
    ConversationSigned {
        agent_id: String,
        request_id: String,
    },
    /// The person's yes to that question, signed on their phone. A no is an
    /// ordinary answer.
    ConversationSign {
        agent_id: String,
        request_id: String,
        /// One of the answers that the question offers: `once`.
        allow: String,
        /// The phone's public key: the point, 65 bytes in base64url.
        key: String,
        /// Over P-256 and SHA-256, r and s: 64 bytes in base64url.
        signature: String,
    },
    /// Change the agent's model. Needs `set_model`.
    ConversationSetModel {
        agent_id: String,
        model: String,
    },
    /// Change the agent's mode, such as its permission mode. Needs `set_mode`.
    ConversationSetMode {
        agent_id: String,
        mode: String,
    },
    /// Change the agent's reasoning effort. Needs `set_effort`.
    ConversationSetEffort {
        agent_id: String,
        effort: String,
    },
    /// Change one of the session's `settings`: a choice ID, or `"true"` /
    /// `"false"` for a toggle. `NOT_SUPPORTED` when the agent lists no
    /// settings, `INVALID_STATE` for an unknown setting or value.
    ConversationSetSetting {
        agent_id: String,
        setting_id: String,
        value: String,
    },
    /// Do or ask something of the agent's session (list sessions, fork,
    /// rewind, share, ...). Answered with `conversation_action_result`, or
    /// an error: `NOT_SUPPORTED` when the capability is off, `TIMEOUT` when
    /// the agent never answered.
    ConversationAction {
        agent_id: String,
        action: crate::conversation::ConversationAction,
    },
    /// What a review of this chat agent's folder can target: the
    /// uncommitted changes, the recorded base branch, other branches and this
    /// branch's commits. Answered with `conversation_review_sources`; for
    /// clients without git (a phone, a remote machine).
    ConversationReviewSources {
        agent_id: String,
    },
    /// Send a queued message now instead of after the running turn. Needs `steer`.
    ConversationSteer {
        agent_id: String,
        queued_id: String,
    },
    /// Send Now for a queued message, returning its durable delivery receipt.
    ConversationSteerTracked {
        agent_id: String,
        queued_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expected_turn_id: Option<String>,
    },
    /// Remove a queued message so it is never sent.
    ConversationUnqueue {
        agent_id: String,
        queued_id: String,
    },
    /// Compact the conversation, as a turn of its own. Needs `compact`.
    ConversationCompact {
        agent_id: String,
    },
    /// Send the last failed or stopped turn's message again.
    ConversationRetry {
        agent_id: String,
    },
    /// Stop the running turn without ending the session.
    ConversationInterrupt {
        agent_id: String,
    },
    /// Answer an approval or question the agent is waiting on.
    ConversationRespond {
        agent_id: String,
        request_id: String,
        /// Required: a missing decision must not read as a dismissal.
        decision: crate::conversation::Decision,
    },
    Status {
        project_root: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    Kill {
        project_root: String,
        target: KillTarget,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        exclude: Vec<String>,
    },
    Suspend {
        project_root: String,
        target: SuspendTarget,
    },
    Resume {
        project_root: String,
        agent_id: String,
        /// The caller's operation ID, as on `Spawn` (MESH-BRIDGE).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        op_id: Option<String>,
    },
    Logs {
        agent_id: String,
        #[serde(default = "default_tail")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        tail: usize,
    },
    SpawnShell {
        cwd: String,
    },
    Attach {
        agent_id: String,
        #[serde(default)]
        replay: Option<Replay>,
        #[serde(default)]
        client_id: Option<String>,
    },
    ClaimSize {
        cols: u16,
        rows: u16,
    },
    Input {
        agent_id: String,
        #[serde(with = "encoding")]
        #[cfg_attr(feature = "ts", ts(type = "string"))]
        data: Vec<u8>,
        /// When true, the engine types data and submits it with Enter (\r).
        /// For agents with a readable input box (Claude) delivery is confirmed
        /// against the screen and failure returns `DELIVERY_FAILED`, or
        /// `DELIVERY_UNCONFIRMED` when Enter cleared the box but no echo was
        /// seen and nothing else wrote to the agent meanwhile (probably
        /// delivered; do not resend), or `DELIVERY_UNKNOWN` when the box could
        /// not be read after Enter or other input reached the agent during
        /// delivery (outcome unknown; check the agent before resending); other
        /// agents get chunked typing plus a delayed Enter.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        submit: bool,
        #[serde(default)]
        // A dedicated operation socket: EOF cancels any remaining delivery steps.
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        cancel_on_disconnect: bool,
    },
    Resize {
        agent_id: String,
        cols: u16,
        rows: u16,
    },
    /// Receive `WorkspaceEvent`s for the project and answer them with `AnswerWorkspace` on the
    /// same connection (the app that owns the project's layout).
    SubscribeWorkspace {
        project_root: String,
    },
    SubscribeStatus {
        project_root: String,
    },
    /// A workspace command for the app showing the project. → `WorkspaceResult` once the app
    /// answers; an error when no app is subscribed or none answers in time.
    Workspace {
        project_root: String,
        /// The agent asking (`PU_AGENT_ID`): commands act on its workspace and record it as the
        /// opener of what they create. `None` for the person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<String>,
        /// A workspace named explicitly by id; `None` means the caller's, or the
        /// one on screen when there is no caller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        command: WorkspaceCommand,
    },
    /// The subscribed app's answer to the `WorkspaceEvent` with `request_id`.
    AnswerWorkspace {
        project_root: String,
        request_id: String,
        answer: WorkspaceAnswer,
    },
    /// A browser operation on the machine browser, in the project's tabs (`docs/product/browser.md`).
    Browser {
        project_root: String,
        op: BrowserOp,
    },
    /// Watch and drive a tab: `BrowserAttached`, then `BrowserFrame` and
    /// `BrowserTabState` until the tab closes (`BrowserTabClosed`) or the
    /// client sends a line that is not a `browser` request.
    BrowserAttach {
        project_root: String,
        #[serde(default)]
        tab_id: Option<String>,
    },
    /// An operation on one of this machine's simulators (`docs/product/simulator.md`).
    Sim {
        project_root: String,
        /// The agent asking (`PU_AGENT_ID`), which holds the claim; `None` for the person.
        /// Ignored on an attach stream.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<String>,
        op: SimOp,
    },
    /// Watch and drive a simulator: `SimAttached`, then `SimFrame` and `SimState` until it
    /// is gone (`SimClosed`) or the client sends a line that is not a `sim` request. One
    /// that is off or booting may be attached to: its frames follow once it is on.
    SimAttach {
        project_root: String,
        sim_id: String,
    },
    Rename {
        project_root: String,
        agent_id: String,
        name: String,
    },
    /// A chat's triggers. Every request about them answers `AgentTriggers`.
    AgentTriggersGet {
        project_root: String,
        agent_id: String,
    },
    AgentTriggerAdd {
        project_root: String,
        agent_id: String,
        triggers: Vec<TriggerDraft>,
    },
    /// Copy a preset's triggers to the chat.
    AgentTriggerAddPreset {
        project_root: String,
        agent_id: String,
        name: String,
    },
    AgentTriggerUpdate {
        project_root: String,
        agent_id: String,
        trigger_id: String,
        trigger: TriggerDraft,
    },
    AgentTriggerSet {
        project_root: String,
        agent_id: String,
        trigger_id: String,
        state: TriggerSwitch,
    },
    AgentTriggerRemove {
        project_root: String,
        agent_id: String,
        trigger_id: String,
    },
    /// The agent, about its own loop. No `trigger_id` means the one running.
    AgentTriggerReport {
        project_root: String,
        agent_id: String,
        #[serde(default)]
        trigger_id: Option<String>,
        report: TriggerReport,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Don't offer this chat's pull request events again.
    AgentPrOfferDismiss {
        project_root: String,
        agent_id: String,
    },
    /// Follow this chat's pull request (C2.5): the daemon makes sure failed
    /// checks, reviews and conflicts each have a trigger that is on, and
    /// closes the offer. Answers `AgentTriggers`.
    AgentPrSubscribe {
        project_root: String,
        agent_id: String,
    },
    CreateWorktree {
        project_root: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        base: Option<String>,
        /// Fetch `base` from the identifying remote first and branch from the
        /// remote-tracking ref (C6, protocol 24). A failed fetch answers
        /// `WorktreeFetchFailed` and creates nothing.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        fetch_base: bool,
        /// With `fetch_base`, the explicit "Use local <base>" choice after a
        /// `WorktreeFetchFailed`: branch from the local base without fetching.
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        allow_local_base: bool,
        /// Start the new worktree at exactly this full commit ID, from the
        /// receiver's sources (MESH-BRIDGE); a peer's must carry it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        base_commit: Option<String>,
    },
    /// Create a checkout under a managed worktree. Older daemons reject the
    /// operation instead of ignoring a parent field on a top-level request.
    NestedWorktree {
        project_root: String,
        parent_worktree_id: String,
        request: Box<Request>,
    },
    DeleteWorktree {
        project_root: String,
        worktree_id: String,
        /// As in `DeleteWorktreeLocal`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agreed: Option<AgreedLoss>,
    },
    /// Separate wire operation so earlier daemons cannot run remote deletion.
    DeleteWorktreeLocal {
        project_root: String,
        worktree_id: String,
        /// Refused with `WORKTREE_CHANGED` when more, or other work, would be
        /// lost than this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agreed: Option<AgreedLoss>,
    },
    // Template/Prompt CRUD
    ListTemplates {
        project_root: String,
    },
    GetTemplate {
        project_root: String,
        name: String,
        /// `local` or `global` for only the one kept there. Default: the one
        /// the project uses.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        scope: Option<String>,
    },
    SaveTemplate {
        project_root: String,
        name: String,
        description: String,
        agent: String,
        body: String,
        scope: String,
        #[serde(default)]
        command: Option<String>,
    },
    DeleteTemplate {
        project_root: String,
        name: String,
        scope: String,
    },
    // Agent def CRUD
    ListAgentDefs {
        project_root: String,
    },
    GetAgentDef {
        project_root: String,
        name: String,
        /// `local` or `global` for only the one kept there. Default: the one
        /// the project uses.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        scope: Option<String>,
    },
    SaveAgentDef {
        project_root: String,
        name: String,
        agent_type: String,
        #[serde(default)]
        template: Option<String>,
        #[serde(default)]
        inline_prompt: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        tags: Vec<String>,
        scope: String,
        #[serde(default = "crate::serde_defaults::default_true")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        available_in_command_dialog: bool,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        command: Option<String>,
        /// The role its agents start in (ROLE-6). Left out, a saved one keeps
        /// the role it has: `full` takes its limits away.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        role: Option<String>,
    },
    /// The roles an agent can be started in here. → `RoleList`
    RoleList {
        project_root: String,
    },
    /// The person allows role `name` as its file is now, whose `digest` says
    /// what they saw. No agent may, nor anything run in one of PurePoint's
    /// terminals. → `Ok`
    RoleApprove {
        project_root: String,
        name: String,
        digest: String,
    },
    /// The person chooses how much agents in the role `name` may do with the
    /// apps. That is written into its file, whose `digest` says what they saw
    /// and had approved, and counts as approved. Less counts at once, more for
    /// agents started from then on. `None`: what the computer allows. No agent
    /// may, nor anything run in one of PurePoint's terminals. → `RoleList`
    RoleTrustSet {
        project_root: String,
        name: String,
        digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        trust: Option<crate::roles::Trust>,
    },
    /// How much agents may do with the apps on this computer. → `ComputerTrust`
    ComputerTrust,
    /// The person chooses that. No agent may, nor anything run in one of
    /// PurePoint's terminals. → `ComputerTrust`
    ComputerTrustSet {
        trust: crate::roles::Trust,
    },
    /// The person chooses whether anything on this computer may ask them. No
    /// agent may, nor anything run in one of PurePoint's terminals.
    /// → `ComputerTrust`
    NeverAskSet {
        on: bool,
    },
    /// The person makes a rule for every agent that uses the apps on this
    /// computer. No agent may, nor anything run in one of PurePoint's
    /// terminals. → `ComputerTrust`
    ComputerRuleAdd {
        rule: crate::roles::Rule,
    },
    /// The person takes back a rule that this computer keeps. No agent may,
    /// nor anything run in one of PurePoint's terminals. → `ComputerTrust`
    ComputerRuleRemove {
        id: String,
    },
    /// The person's own tools on this computer, by name: at once, or once
    /// that is something else than at revision `after`, or after a while.
    /// → `OwnTools`
    OwnToolList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        after: Option<String>,
    },
    /// Keep `tool`: a new one, or `change`, the name of the one it takes the
    /// place of. Of `secrets` only new values are sent; the others stay as
    /// they were, and those it no longer uses are forgotten. → `OwnTool`
    OwnToolSave {
        tool: OwnTool,
        #[serde(default, skip_serializing_if = "Secrets::is_empty")]
        secrets: Secrets,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        change: Option<String>,
    },
    /// Have the entry `name` fetch its secret `secret` each time it starts,
    /// or no longer. `runs` is what the person sees it run: it isn't fetched
    /// for anything else. Only the person can, on this computer. → `OwnTool`
    OwnToolFetch {
        name: String,
        runs: Runs,
        secret: String,
        /// Without it, PurePoint has no value until one is given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        from: Option<FetchedFrom>,
    },
    /// Turn an entry on or off. → `OwnTool`
    OwnToolSwitch {
        name: String,
        on: bool,
    },
    /// Forget an entry, its secrets and its sign-in. → `Ok`
    OwnToolRemove {
        name: String,
    },
    /// Start it again, and ask what tools it has. → `OwnTool`
    OwnToolTry {
        name: String,
    },
    /// The servers that harnesses on this computer already have.
    /// → `OwnToolsFound`
    OwnToolsFind,
    /// Copy those of these names, as `OwnToolsFound` gave them, with their
    /// secrets. → `OwnTools`, all there are now
    OwnToolsBringIn {
        names: Vec<String>,
    },
    /// Begin a sign-in to a web server: `return_to` is where the person's
    /// browser goes after it. → `OwnToolSignInAt`
    OwnToolSignIn {
        name: String,
        return_to: String,
    },
    /// End it with `address`, where their browser went. → `OwnTool`
    OwnToolSignedIn {
        name: String,
        address: Secret,
    },
    OwnToolSignOut {
        name: String,
    },
    /// Let the phone with the public key `key` (65 bytes, in base64url) sign
    /// the person's answers for a tool of theirs. The person at that computer
    /// says yes or no to it, within 5 minutes. No agent may, nor anything run
    /// in one of PurePoint's terminals. → `OwnToolPhone`
    OwnToolPhoneConnect {
        entry: String,
        key: String,
        /// What the phone calls itself.
        name: String,
    },
    /// Which phones can. → `OwnToolPhones`
    OwnToolPhones {
        entry: String,
    },
    /// Every tool agents get from the entries here, once that is something
    /// else than at revision `after`, or after half a minute.
    /// → `OwnToolCatalog`
    OwnToolCatalog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        after: Option<String>,
    },
    /// Call one. Streams `OwnToolProgress`, then ends with `OwnToolResult` or
    /// `Error`. Hanging up cancels it.
    OwnToolCall {
        call: OwnToolCall,
    },
    DeleteAgentDef {
        project_root: String,
        name: String,
        scope: String,
    },
    // Swarm def CRUD
    ListSwarmDefs {
        project_root: String,
    },
    GetSwarmDef {
        project_root: String,
        name: String,
        /// `local` or `global` for only the one kept there. Default: the one
        /// the project uses.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        scope: Option<String>,
    },
    SaveSwarmDef {
        project_root: String,
        name: String,
        #[serde(default = "crate::serde_defaults::default_worktree_count")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        worktree_count: u32,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        worktree_template: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        roster: Vec<SwarmRosterEntryPayload>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        include_terminal: bool,
        scope: String,
    },
    DeleteSwarmDef {
        project_root: String,
        name: String,
        scope: String,
    },
    // Agent skills, for every harness: the person's in `~/.agents/skills`
    // (built-ins among them) and a project's in `<project>/.agents/skills`.
    /// Every skill agents get, with the project's when `project_root` is set,
    /// and the conflicts waiting for the person. Answered by `SkillList`.
    SkillsList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// One skill's `SKILL.md` and files. Answered by `SkillDetail`.
    SkillRead {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// A new skill from a blank `SKILL.md`, the person's or (with
    /// `project_root`) the project's. Answered by `SkillDetail`.
    SkillCreate {
        name: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
        description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// Copy skill `name` (the project's at `from_project_root`, else the
    /// person's or a built-in) to `new_name`, the person's or the project's
    /// at `project_root`. Answered by `SkillDetail`.
    SkillDuplicate {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        from_project_root: Option<String>,
        new_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// Delete the person's or the project's skill. Built-ins cannot be.
    /// Answered by `Ok`.
    SkillDelete {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// Copy skills from a folder on this computer into the person's folder or
    /// (with `project_root`) the project's: `path` is one skill's folder or a
    /// folder of them. Taken names are skipped. Answered by `SkillImportResult`.
    SkillImport {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project_root: Option<String>,
    },
    /// Settle a `SkillConflict` with the copy `keep` names (`current`, a
    /// parked copy's source, or `purepoint` for a built-in). Answered by `Ok`.
    SkillResolveConflict {
        id: String,
        keep: String,
    },
    // Execution
    RunSwarm {
        project_root: String,
        swarm_name: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        vars: std::collections::HashMap<String, String>,
        /// Start each worktree the swarm creates at exactly this full commit ID, from the
        /// receiver's sources (MESH-BRIDGE); a peer's must carry it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        base_commit: Option<String>,
    },
    // Config
    GetGlobalAgentSettings,
    /// Fields left out keep their stored value.
    UpdateGlobalAgentSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_status_tracking: Option<bool>,
        /// Whether agents get PurePoint's own tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        agent_tools: Option<bool>,
        /// Machine-level launch args string per agent type; a blank string
        /// removes that agent's entry. Agents left out keep their stored value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch_args: Option<IndexMap<String, String>>,
        /// Machine-level command per agent type; a blank string removes it.
        /// An agent type that is not built in adds that agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commands: Option<IndexMap<String, String>>,
        /// Agent types whose machine-level command and launch args are removed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remove_agents: Option<Vec<String>>,
    },
    GetConfig {
        project_root: String,
    },
    UpdateAgentConfig {
        project_root: String,
        agent_name: String,
        /// A shell-style string or a list of args; `null` clears the project value.
        #[serde(
            default,
            deserialize_with = "crate::types::launch_args_serde::deserialize"
        )]
        #[cfg_attr(feature = "ts", ts(optional = nullable, type = "string | Array<string> | null"))]
        launch_args: Option<Vec<String>>,
        /// The project's command; left out keeps it, a blank string clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Drop the agent from the project config.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        remove: bool,
    },
    /// Every trigger preset, invalid files included. Answers `TriggerPresets`.
    ListTriggerPresets {
        project_root: String,
    },
    GetTriggerPreset {
        project_root: String,
        name: String,
        /// `local` or `global` for only the one kept there. Default: the one
        /// the project uses.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        scope: Option<String>,
    },
    SaveTriggerPreset {
        project_root: String,
        name: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        description: String,
        triggers: Vec<TriggerDraft>,
        /// `local` or `global`
        scope: String,
    },
    DeleteTriggerPreset {
        project_root: String,
        name: String,
        scope: String,
    },
    /// The project's commit checks and which are on here. This and
    /// `CommitCheckSet` answer `CommitChecks`.
    CommitChecksGet {
        project_root: String,
    },
    CommitCheckSet {
        project_root: String,
        phase: CommitCheckPhase,
        command: String,
        enabled: bool,
    },
    EvaluateGate {
        event: String,
        project_root: String,
        worktree_path: String,
    },
    EvaluateHookGate {
        project_root: String,
        worktree_path: String,
        git_dir: String,
        input: crate::git_hook::GitHookInput,
    },
    Shutdown,
    /// Settle an agent's `unknown` runs (C12, Rev 2.2.3; local admin only):
    /// sweep each one again; a run the sweep confirms gone is marked
    /// `interrupted` and frees its capacity. With `mark_interrupted` every
    /// one is marked `interrupted` whatever the sweep found. Additive: an
    /// older daemon answers `PARSE_ERROR`.
    RecoverRun {
        agent_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        mark_interrupted: bool,
    },
    /// MESH-ROOT (C17–C20), local admin only. Additive: an older daemon
    /// answers `PARSE_ERROR`. Make a mesh with this computer as its first
    /// admin; the reply carries the paper recovery key, shown once.
    MeshCreate {
        #[serde(default)]
        name: Option<String>,
    },
    /// This computer's mesh membership and policy.
    MeshStatus,
    /// Join a mesh with the code `pu mesh invite` printed on one of its
    /// machines (V8). Running it is the one local approval: the mesh's
    /// machines may then use this one. Answered by `MeshJoinResult` once the
    /// other machine holds the join for an admin, or by an `Error` whose
    /// `JOIN_…` code says why not; the daemon does the waiting, over
    /// restarts, and tells `SubscribeMesh` (`joining`). A machine that was
    /// removed from its mesh leaves it and gets a new key first.
    /// `MeshLeave` cancels a join that waits.
    MeshJoin {
        code: String,
    },
    /// Forget this computer's certificate, pin and policy (the machine key
    /// stays). A root holder must pass `forget_root`.
    MeshLeave {
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        forget_root: bool,
    },
    /// On an admin: add a grant and re-sign.
    MeshGrant {
        grant: crate::mesh::policy::Grant,
    },
    /// On an admin: re-sign without the grants from `from` to `to`: with
    /// `ops` only those ops; without `projects` from every grant, with
    /// `projects: []` only from unscoped grants, with a list only those
    /// projects' scoping (a grant left with none is removed) (Rev 2.8.4
    /// rulings 16 and 18). Nothing matching answers the current policy.
    /// With `exact` (ruling 19), only the one grant equal to it goes, and
    /// none equal is `MESH_GRANT_NOT_FOUND`; `from` and `to` must be its
    /// own, and `ops` and `projects` absent. Answered by `MeshPolicyResult`.
    MeshUngrant {
        from: String,
        to: String,
        #[serde(default)]
        ops: Option<Vec<String>>,
        #[serde(default)]
        projects: Option<Vec<String>>,
        #[serde(default)]
        exact: Option<crate::mesh::policy::Grant>,
    },
    /// On an admin: revoke a member (by ID or name) and re-sign.
    MeshRevoke {
        member: String,
        #[serde(default)]
        reason: Option<String>,
        /// The paper recovery key: revoking a founding admin takes it
        /// (`RECOVERY_KEY_NEEDED` without it; MESH-ISSUE.23). With it this
        /// computer is a founding admin after.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        recovery_key: Option<String>,
        /// With `recovery_key`: as for [`Request::MeshRecover`], without
        /// `member`.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        keep: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        drop: Vec<String>,
    },
    /// On an admin: give a member (by ID or name) a new roster name and
    /// re-sign (MESH-NAME.1). The name follows the join rules and no other
    /// member holds it, in any case. Answered by `MeshPolicyResult`.
    MeshRename {
        member: String,
        name: String,
    },
    /// On an admin: end the admin role of `member` (by ID or name), which a
    /// founding admin added. It stays in the mesh (plan A22). A founding
    /// admin is `RECOVERY_KEY_NEEDED`. Answered by `MeshPolicyResult`, with
    /// the policy as it is when the member is no admin.
    MeshStopAdmin {
        member: String,
    },
    /// On a founding admin: make `member` (by ID or name), a computer, an
    /// admin (plan A20). It runs [`Request::MeshAdminCheck`] first and
    /// refuses with `MACHINES_NEED_UPDATE` or `MACHINES_UNREACHABLE`;
    /// `anyway` goes ahead past machines that don't answer, never past ones
    /// that are too old. `member` itself has to answer. Answered by
    /// `MeshPolicyResult`, with the policy as it is when it is an admin.
    MeshAddAdmin {
        member: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        anyway: bool,
    },
    /// Ask every other computer whether it can read added admins (plan
    /// A21), within 10 s; changes nothing. Answered by
    /// `MeshAdminCheckResult`.
    MeshAdminCheck,
    /// From an admin's daemon to another's: the mesh's root key, which it
    /// needs to approve joins (plan A7). Only daemons ask, and only one
    /// whose machine is an admin in the policy in force here is answered:
    /// no grant, client, phone or relayed call gets it. Answered by
    /// `MeshRootKeyResult`.
    MeshRootKeyGet,
    /// Take the mesh root and recovery key from the paper key; this computer
    /// keeps the root and joins the admin set (MESH-ISSUE.23).
    ///
    /// `keep` and `drop` name every other admin between them, by ID: those
    /// in `drop` stop being admins and stay in the mesh (plan A26).
    /// Otherwise the answer is `CONFIRM_ADMINS`, with the ones to name in
    /// `detail.admins`, and the key wasn't used.
    MeshRecover {
        recovery_key: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        keep: Vec<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        drop: Vec<String>,
    },
    /// The signed policy in force here, as an envelope
    /// (answered by `MeshPolicyResult`).
    MeshPolicyGet,
    /// Keep an address for a member (its ID or roster name) to dial:
    /// `host` or `host:port` (default port 47950). A local hint, never a
    /// trust anchor (C23). Answered by `MeshPeersResult`.
    MeshPeerAdd {
        member: String,
        address: String,
    },
    /// Forget the addresses kept for a member. Answered by `MeshPeersResult`.
    MeshPeerRemove {
        member: String,
    },
    /// The addresses kept for members (`MeshPeersResult`).
    MeshPeers,
    /// On an admin: name the hub and where members link to it, sign the
    /// policy and apply it (C33 Rev 2.7). `member: None` turns hub mode off.
    /// The new policy reaches members through the current hub's links.
    MeshHubSet {
        #[serde(default)]
        member: Option<String>,
        #[serde(default)]
        addresses: Vec<String>,
    },
    /// Who the hub reports online, and where (C36). `HUB_UNREACHABLE`
    /// without a link to the hub.
    MeshPresence,
    /// Restart `member`'s daemon (MESH-ADMIN, C51): `daemon_restart` on it,
    /// or this computer's own when it names this computer. Answered by
    /// `MeshAdminResult` once the target accepted it.
    MeshRestart {
        member: String,
    },
    /// Install a published release on `member` and restart its daemon
    /// (C51): `daemon_update` on it. `version` defaults to the latest.
    /// Answered by `UpdateStatus`; its `update` is null when `member`
    /// started one but runs a version too old to report progress.
    MeshUpdate {
        member: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        version: Option<String>,
    },
    /// The last update `member` was asked for: `DaemonUpdateStatus` on it,
    /// answered by `UpdateStatus`.
    MeshUpdateStatus {
        member: String,
    },
    /// Wake `member` with Wake-on-LAN (C51) from a computer online on its
    /// network: `via`, or the first that is (this one first). Uses the
    /// interfaces `member` last published.
    MeshWake {
        member: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        via: Option<String>,
    },
    /// Invite a member (C46, V8), from any machine in the mesh: a new
    /// single-use token, replacing a live one of the same kind.
    /// `computer`: the code for `MeshJoin`, for 15 minutes. `device`: the QR
    /// a phone or tablet scans, for 5. Answered by `MeshInviteResult`.
    MeshInvite {
        r#for: crate::mesh::root::MemberKind,
    },
    /// The joins waiting for an admin: held here, and on an admin those
    /// other machines announced (C46). `MeshPendingResult`.
    MeshPending,
    /// On an admin: approve a pending member with a preset (`view`,
    /// `control`, `manage`) or named `ops`, granted on `to` (`*computers` by
    /// default); without either, a device gets `manage`. All three are for
    /// devices: a machine is a full member (V5.1), so it is refused with any
    /// of them. The first approval wins (Rev 2.8.5 ruling 23). Answered by
    /// `MeshPolicyResult`. `admin`, for a machine, makes it an admin too
    /// (plan A23), as `MeshAddAdmin` with `anyway` would: the machines are
    /// checked before anything is approved, and when the join went through
    /// but this didn't, the answer's `admin_error` says why.
    MeshApprove {
        member: String,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        ops: Option<Vec<String>>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        admin: bool,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        anyway: bool,
    },
    /// The person says that `members`, by ID alone, may answer for them on
    /// this computer (HAND-5.12). Refused for several at once when an agent
    /// here let one of them in, or when that can't be read. Never an agent's
    /// to ask, whatever the person chose. Answered by `MeshResult`, as
    /// `MeshStatus` is.
    MeshConfirm {
        members: Vec<String>,
    },
    /// The person says that `member`, by its ID, may not answer for them on
    /// this computer: a confirmation is taken back, and it isn't offered
    /// again beside a question. It stays in the mesh, and `MeshConfirm` still
    /// takes it. Guarded and answered as that is.
    MeshNotMine {
        member: String,
    },
    /// Of which agents and terminals on this computer nobody knows who is
    /// behind them, and the person hasn't said it (HAND-5.15). Such a one does
    /// nothing in the place of the person, and changes nothing that every
    /// agent gets. The person's alone to ask, here or from a phone or tablet
    /// of theirs. → `AgentsWhose`
    AgentsWhose,
    /// The person says which of them are theirs, by ID alone, and which
    /// aren't. Those of `mine` count from then on as if they had started them
    /// here; those of `not_mine` stay as they are, and nobody is asked about
    /// them again, but `mine` still takes them. Never an agent's to say,
    /// whatever the person chose, and `mine` not a terminal's: only PurePoint's
    /// app here can say that. A phone or tablet has to be confirmed here for
    /// both. → `AgentsWhose`
    AgentsSayWhose {
        #[serde(default)]
        mine: Vec<String>,
        #[serde(default)]
        not_mine: Vec<String>,
    },
    /// On an admin: refuse a pending member. `MeshPendingResult`.
    MeshRefuse {
        member: String,
    },
    /// From a roster computer to an admin: a join it holds (C46,
    /// ruling 23; a default operation, at most 16 per announcer). The
    /// holder is the caller. Answered by `Ok`.
    MeshJoinAnnounce {
        member_id: String,
        name: String,
        at: i64,
        expires_at: i64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        needs_update: bool,
    },
    /// From an admin to the computer holding a join: the signed
    /// request, and a 60 s lease on approving it (`mesh_join`; ruling 23).
    /// Answered by `MeshJoinClaimResult`, or `OP_CONFLICT` while another
    /// admin holds the lease.
    MeshJoinClaim {
        member: String,
    },
    /// From an admin to the holder: the decision, `bundle` to approve, none
    /// to refuse (`mesh_join`). The holder checks the bundle against its pin
    /// and the request it holds. Answered by `Ok`.
    MeshJoinDeliver {
        member: String,
        #[serde(default)]
        bundle: Option<crate::mesh::join::JoinBundle>,
    },
    /// From a client: change one hub-side project setting (MESH-PROJ.6).
    /// The hub keeps them when the mesh has one elsewhere, and this
    /// computer forwards the change to it; otherwise this computer keeps
    /// them. Answered by `ProjectSettingsResult` with the document after
    /// it; every `SubscribeMesh` subscriber hears it as `project_settings`.
    ProjectSettingsUpdate {
        change: ProjectSettingsChange,
    },
    /// From a roster computer to the hub: its project settings document
    /// (MESH-PROJ.6; a default operation between roster computers).
    /// Answered by `ProjectSettingsResult`.
    MeshProjectSettingsGet,
    /// From a roster computer to the hub: a client's change, forwarded
    /// (MESH-PROJ.6; a default operation between roster computers).
    /// Answered by `ProjectSettingsResult`.
    MeshProjectSettingsUpdate {
        change: ProjectSettingsChange,
    },
    /// From the hub to each roster computer: the document after a change,
    /// for its cache (MESH-PROJ.6; taken from the hub only). Answered by
    /// `Ok`.
    MeshProjectSettingsPush {
        settings: ProjectSettings,
    },
    /// What this computer may call on `member` (an ID or roster name) by the
    /// signed policy in force (C43): a hint for greying out actions, never
    /// a decision. Answered by `MeshEffectiveGrantsResult`.
    MeshEffectiveGrants {
        member: String,
    },
    /// Where `project_root`'s new worktrees can go (MESH-PLACE): this
    /// computer and each mesh computer, with that project's checkout there
    /// and whether this computer may spawn there; the default is the
    /// project's `last_location` in the project settings (MESH-PROJ.6),
    /// set with `ProjectSettingsUpdate`. Answered by `ProjectLocations`.
    /// Local only: it is this computer's view.
    ProjectLocations {
        project_root: String,
    },
    /// From a location, to the hub (MESH-MIRROR): the hub's mirror of
    /// `project_id` sends a git bundle holding `commit` and whatever it
    /// needs that `have` (commits the caller holds) does not reach, as
    /// `MirrorChunk` lines ending in `MirrorDone`. The hub fetches from
    /// the origin of its own checkout first if its mirror lacks the
    /// commit; a hub mirrors only projects it has a checkout of.
    /// `SOURCE_UNAVAILABLE` when no copy has it.
    MirrorFetch {
        project_id: String,
        commit: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        have: Vec<String>,
    },
    /// To the hub (MESH-MIRROR): keep `commit` in the mirror of
    /// `project_id`. Answered `MirrorPushReady`; unless the hub `has` it,
    /// the caller then sends a bundle of it, without what `tips` reach, as
    /// `MirrorChunk` lines ending in `MirrorDone`, answered `Ok`. A bundle
    /// that would take the mirror past its quota is refused.
    MirrorPush {
        project_id: String,
        commit: String,
    },
    /// Put `commit` (in `project_root`'s repository) into the hub's mirror
    /// of the project (MESH-MIRROR), so every location can start from it
    /// without the project's origin. Answered `Ok`; `MIRROR_UNAVAILABLE`
    /// when the mesh has no hub or the hub keeps no mirror. Local only.
    MirrorPublish {
        project_root: String,
        commit: String,
    },
    /// Whether the caller may call `op` (an operation or C42 group name)
    /// on `project_id` by the signed policy in force (C45, Rev 2.8.5
    /// ruling 25): `Ok`, or `not_granted` with C43's detail. With
    /// `any_project`, whether it may on no project or on some project a
    /// grant names (a device's View/Control and management, ruling 3).
    /// Answered on a device's own connection, and locally (always `Ok`);
    /// never for a peer computer.
    CheckGrant {
        op: String,
        #[serde(default)]
        project_id: Option<String>,
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        any_project: bool,
    },
    /// A device's first request on its `pu-device/3` session (C1, C2.1):
    /// the session it holds here. `protocol_version` is the device's own
    /// [`PROTOCOL_VERSION`]; a different one answers `PROTOCOL_MISMATCH`
    /// (an `Error`, which every version decodes) so the device can say
    /// "update PurePoint". Answered by `DeviceHello` on a device's own
    /// connection only, whatever its grants.
    DeviceHello {
        protocol_version: u32,
    },
    /// What the calling device may do on this machine (C2.1): a hint for
    /// its UI, never a decision (every request is still authorized on its
    /// own). With `subscribe`, a new `DeviceGrants` frame follows each time
    /// the report changes, until the session ends. Answered on a device's
    /// own connection, and (without `subscribe`) for a device a machine
    /// relays for (`MeshPeerCall` from the device).
    DeviceGrants {
        #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        subscribe: bool,
    },
    /// Between computers only (MESH-AGG): run `request` for the device
    /// `device` (its member ID), whose session this computer holds. The
    /// member answering checks the device in its signed roster and
    /// authorizes `request` for both the device and this computer, so a
    /// device reaches every computer through the one it is connected to
    /// with no more than its own grants, and the relaying computer with no
    /// more than its own. `CheckGrant` inside answers for the device. A
    /// local client, a device and a nested `AsDevice` are refused.
    AsDevice {
        device: String,
        request: Box<Request>,
    },
    /// Between computers only (ROLE-6): run `request` for an agent of the
    /// sending computer that has only `access`, or start an agent in a role
    /// that was approved there. `approved` are the digests of the role files
    /// the person approved there, which count here too: the roles themselves
    /// are read here, from this computer's checkout. `agent` is who asks,
    /// where that matters: a change to the person's own tools, or a call of one.
    /// An `AsDevice`
    /// can be inside. A local client and a device are refused.
    Within {
        access: crate::roles::Access,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        agent: Option<AddedBy>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        approved: Vec<String>,
        /// It is the person there who asks, and nothing an agent could be
        /// behind. Said only where that matters: a question that nobody else
        /// can answer.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional = nullable))]
        person: bool,
        /// The daemon there puts a tool's questions to its person itself
        /// (`OwnToolAsks`), and passes on nothing that the agent sends.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional = nullable))]
        asks: bool,
        /// It can show them a whole plan too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional = nullable))]
        plans: bool,
        /// And one that a phone answers with a signature (`OwnToolSigns`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional = nullable))]
        signs: bool,
        /// What the agent is at there, for a call of a tool: the turn of its
        /// chat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        job: Option<String>,
        request: Box<Request>,
    },
    /// Every roster computer's state, route and health (C44, Rev 2.8.1
    /// ruling 8): a `MeshFrame::Snapshot`, then a `MeshFrame::Event` each
    /// time one computer's entry changes. While a subscriber is open the
    /// daemon probes each computer's `Health` every 30 s, and at once on a
    /// policy apply. Local only.
    SubscribeMesh,
    /// Send `request` to `member` over this computer's session to it, and
    /// relay its response lines (and stream, if it opens one) back on this
    /// connection. Errors before the relay starts are this daemon's own:
    /// `NOT_IN_MESH`, `PEER_UNREACHABLE`, `PEER_IDENTITY`, `PEER_VERSION`,
    /// `PEER_BUSY`, `CERT_EXPIRED`, `REVOKED`.
    MeshPeerCall {
        member: String,
        request: Box<Request>,
    },
    Diff {
        project_root: String,
        #[serde(default)]
        worktree_id: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        stat: bool,
    },
    /// What a worktree holds that its base branch does not: each file with its
    /// counts, and with `file` that one's patch. Unlike `Diff` it includes files
    /// Git doesn't track yet, and says what would be lost with the worktree.
    /// → `WorktreeChanges`
    WorktreeChanges {
        project_root: String,
        worktree_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        file: Option<String>,
    },
    /// A worktree's branch on the git host, asked there. → `HostBranch`
    HostBranch {
        project_root: String,
        worktree_id: String,
    },
    Pulse {
        project_root: String,
    },
    // File and git access confined to registered projects (MACH-007).
    FsList {
        path: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        recursive: bool,
        #[serde(default = "crate::serde_defaults::default_true")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        include_hidden: bool,
        #[serde(default = "default_fs_list_max_entries")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        max_entries: usize,
        /// Folder browsing for choosing a project root (the iPad's Open Project): lists
        /// only the subdirectories of any directory the daemon user can read, never
        /// files, non-recursively. `~` names the daemon user's home.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        directories_only: bool,
    },
    FsStat {
        path: String,
    },
    FsRead {
        path: String,
        #[serde(default = "default_fs_read_max_bytes")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        max_bytes: u64,
    },
    FsWrite {
        path: String,
        data_base64: String,
        #[serde(default)]
        expected_modified_ms: Option<i64>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        create_dirs: bool,
    },
    FsDelete {
        path: String,
    },
    SubscribeFs {
        root: String,
        #[serde(default = "crate::serde_defaults::default_true")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        recursive: bool,
    },
    /// One chunk of a file sent to the daemon's machine, so an agent there can
    /// read it by path. Chunks arrive in order: `offset` is the number of bytes
    /// already received, and 0 starts the upload over.
    AttachFile {
        upload_id: String,
        name: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        offset: u64,
        data_base64: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        done: bool,
    },
    GitExec {
        cwd: String,
        program: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        args: Vec<String>,
        #[serde(default)]
        stdin_base64: Option<String>,
        #[serde(default = "default_git_exec_timeout_ms")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        timeout_ms: u64,
    },
}

fn default_tail() -> usize {
    500
}

/// One live mesh session, as `pu mesh status` lists it (C22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshSession {
    pub member_id: String,
    /// `inbound` (the member dialled this computer) or `outbound`.
    pub direction: String,
    /// The member's `address:port`.
    pub address: String,
    /// Unix seconds.
    pub opened_at: i64,
    /// `direct` or `hub` (C38 Rev 2.7). Absent before P4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub route: Option<String>,
}

/// A virtual machine socket (C41) this daemon could not bind, in
/// `MeshStatus`. The daemon retries it every few seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UnboundMachineSocket {
    /// The computer the socket is for (`m-…`).
    pub member_id: String,
    /// Why the last bind failed.
    pub error: String,
}

/// Whether phones and tablets can connect to this computer (`pu-device/3`,
/// C1), in `MeshStatus`: they can while its mesh listener is bound or its
/// link to the hub is up (the hub splices them through, C34).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshDeviceAccess {
    /// Whether a device can reach `pu-device/3` here, directly or through
    /// the hub.
    pub offered: bool,
    /// Why it isn't, when it isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
    /// The device sessions open on this computer.
    pub sessions: u32,
}

/// This computer's link to the hub (C35), in `MeshStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshHubStatus {
    /// The hub the policy in force names.
    pub member_id: String,
    /// This computer is the hub.
    pub is_hub: bool,
    /// A link to the hub is up (always false on the hub itself).
    pub linked: bool,
    /// Unix seconds since the link came up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub since: Option<i64>,
}

/// Another admin's policy conflicts with the one in force here (V9), in
/// `MeshStatus`: neither replaces the other until an admin signs again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshPolicyConflict {
    /// The admin machine that signed the other policy.
    pub signer: String,
    /// The other policy's version.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub version: u64,
    /// Settling it takes the recovery key (`pu mesh recover`), not just an
    /// admin's next change.
    pub recovery: bool,
    /// What happened and what to do, to show as it is.
    pub message: String,
    /// With `recovery`: the admins only the other side has. The recovery key
    /// asks about them too (plan A26).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub admins: Option<Vec<crate::mesh::store::MeshAdmin>>,
}

/// A `SubscribeMesh` frame (C44, Rev 2.8.1 ruling 8): the first is a
/// snapshot of every roster computer but this one; each event replaces
/// its member's whole entry (no partial merges). The snapshot also carries
/// the device joins `MeshPending` would list, and `pending` replaces
/// that whole list on every change to it (Rev 2.8.6 ruling 31). It also
/// carries the device sessions open on this computer, and
/// `device_sessions` replaces that whole list on every open or close
/// (C45, ruling 33). It carries the hub-side project settings too, and
/// `project_settings` replaces the whole document on every change
/// (MESH-PROJ.6). `joining` is this machine's own join (V8). The admins and
/// this machine's part come with it, and again as `admins` on every change
/// (plan A24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MeshFrame {
    Snapshot {
        members: Vec<MeshMemberState>,
        pending: Vec<PendingMember>,
        device_sessions: Vec<MeshDeviceSession>,
        /// The hub-side project settings this computer serves (MESH-PROJ.6).
        project_settings: ProjectSettings,
        /// This machine's own join, waiting or ended (V8).
        joining: Option<Box<MeshJoining>>,
        /// The admins, and this machine's part (plan A24).
        #[serde(flatten)]
        admins: MeshAdmins,
    },
    Event(Box<MeshMemberState>),
    Pending {
        pending: Vec<PendingMember>,
    },
    /// The whole project settings document, on every change (MESH-PROJ.6).
    ProjectSettings {
        settings: ProjectSettings,
    },
    DeviceSessions {
        sessions: Vec<MeshDeviceSession>,
    },
    /// This machine's own join changed (V8): waiting, ended, or none.
    Joining {
        joining: Option<Box<MeshJoining>>,
    },
    /// The admins changed, or what this machine can do as one (plan A24).
    Admins(MeshAdmins),
}

/// The admins in force, and this machine's part (plan A24).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshAdmins {
    /// In roster order; empty outside a mesh.
    pub admins: Vec<crate::mesh::store::MeshAdmin>,
    /// This machine can make others an admin.
    pub founding: bool,
    /// This machine can approve joins.
    pub root_key: bool,
    /// The policy names an admin another one made, or one whose role ended:
    /// a machine too old to read that misses the mesh's changes.
    pub added_admins: bool,
    /// As in [`Response::MeshResult`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub known: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub tried: Vec<String>,
}

/// An agent or a terminal of which this computer doesn't know who is behind it
/// ([`Response::AgentsWhose`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WhoseAgent {
    pub id: String,
    pub name: String,
    /// The folder of its project; none for one of this computer's Home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub terminal: bool,
    /// The phone or the computer that started it, as this computer noted it,
    /// or else as the project's list says. An agent can change that list, so
    /// nothing here is no proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub from: Option<String>,
    /// The phone or tablet on which the person said that it is theirs, and
    /// that may not answer for them any more: so they are asked again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub said_on: Option<String>,
}

/// A device's session on this machine (`Response::DeviceHello`, C2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceHelloReport {
    /// The session's ID, as `SubscribeMesh` lists it.
    pub session: String,
    /// The device, `d-…`, from its certificate.
    pub member_id: String,
    pub mesh_id: String,
    /// This machine's member ID (`m-…`).
    pub machine: String,
    /// The device certificate's serial.
    pub cert_serial: String,
    /// Where this machine's policy stands: the device compares
    /// (admin_epoch, policy_version) with its own, epoch first, to decide
    /// whether to fetch it (`MeshPolicyGet`, MESH-ISSUE.23).
    pub admin_epoch: u64,
    pub policy_version: u64,
    /// This daemon's [`PROTOCOL_VERSION`].
    pub protocol_version: u32,
    /// The device's `ip:port` as this machine saw it.
    pub address: String,
    /// The hub it came through, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub via_hub: Option<String>,
}

/// How far a device may go with agents and terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DeviceAccess {
    /// Nothing.
    Off,
    /// Watch (`attach`) without typing.
    View,
    /// Watch and type (`attach` and `input`).
    Control,
}

/// How far a device may go with chat agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ConversationAccess {
    Off,
    /// Read conversations.
    Read,
    /// Read and act (send, answer, interrupt, …).
    Act,
}

/// What a device may do on this machine (`Response::DeviceGrants`, C2.1),
/// from the signed policy and this machine's local denies. A hint for the
/// device's UI: every request is authorized on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceGrantsReport {
    /// Agents and terminals in some project.
    pub terminals: DeviceAccess,
    /// Agents and terminals on no project (the whole machine).
    pub machine_terminals: DeviceAccess,
    /// Chat agents, following terminals: View reads, Control acts.
    pub conversations: ConversationAccess,
    /// `create_worktree` in some project (Manage).
    pub workspace_management: bool,
    /// `machine_home`: this machine's Home workspace.
    pub machine_home: bool,
    /// `push_register`: this device's notification token.
    pub push: bool,
    /// `daemon_update`: updating PurePoint on this machine. Its own grant,
    /// in no preset. False from a daemon too old to say.
    #[serde(default)]
    pub update: bool,
}

/// A phone or tablet's `pu-device/3` session open on this computer (C45,
/// ruling 33). Only this computer's: sessions never travel in peer state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshDeviceSession {
    /// The session's ID (128 random bits, lowercase hex), as
    /// `DeviceHello` names it.
    pub session: String,
    /// The device, `d-…`.
    pub member_id: String,
    /// Unix seconds it opened.
    pub since: i64,
    /// The device's `ip:port` as this computer saw it (the hub's, through
    /// the hub).
    pub address: String,
    /// Whether it came through the hub (ruling 33's addendum: a bool).
    pub via_hub: bool,
}

/// One computer as this daemon last found it (C44). Every field but
/// `member_id` and `since` is optional; `state` is `null` until the first
/// probe ("Checking…").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshMemberState {
    pub member_id: String,
    /// A C31 state: `ok`, `unreachable`, `timeout`, `not_granted`,
    /// `revoked`, `identity`, `version`, `expired`, `not_listed` (it doesn't
    /// know this computer yet) or `error`.
    #[serde(default)]
    pub state: Option<String>,
    /// `direct` or `hub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub route: Option<String>,
    /// The direct route's `ip:port`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub address: Option<String>,
    /// The last probe's round trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rtt_ms: Option<u64>,
    /// Unix seconds since `state` last changed.
    pub since: i64,
    /// When the hub last saw it (C36), Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last_seen: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub daemon_version: Option<String>,
    /// The policy version it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub policy_version: Option<u64>,
    /// Routes the last dial skipped, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub tried: Option<Vec<TriedRoute>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<MeshMemberError>,
    /// It last spoke with a version that can't read added admins, so it
    /// needs an update (plan A25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub needs_update: Option<bool>,
}

/// A route candidate the last dial tried and skipped (C44, MESH-ISSUE.54).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriedRoute {
    /// The candidate's `ip:port` (for the hub route, the hub's).
    pub candidate: String,
    /// Why it was skipped: `identity` (it answered as another member, or
    /// not as a computer), `rule` (the policy refused it: revoked, another
    /// mesh, an expired certificate), `timeout` (no handshake or hello in
    /// time), `version` (no common peer protocol) or `unreachable` (any
    /// other failure, such as a refused connection).
    pub skipped: String,
    /// `direct` or `hub`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub route: Option<String>,
}

/// Why the last probe failed (C44).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshMemberError {
    pub code: String,
    pub message: String,
}

/// Why an approved machine isn't an admin yet (plan A23): as the refusal of
/// `MeshAddAdmin` would say it, `detail` included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshAdminError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub detail: Option<Box<ErrorDetail>>,
}

/// What a waiting machine already is in the mesh (V8): it left without being
/// removed, and an approval gives it that back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PendingReturn {
    Member,
    Admin,
}

/// A join waiting for an admin (C46, V8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PendingMember {
    pub member_id: String,
    /// A machine, or a phone or tablet.
    pub kind: crate::mesh::root::MemberKind,
    /// What the member shows while it waits, to compare before approving
    /// (Rev 2.8.6 ruling 28): `pu_core::mesh::join::fingerprint`.
    pub fingerprint: String,
    pub name: String,
    /// When the invite was used (Unix seconds).
    pub at: i64,
    pub expires_at: i64,
    /// The computer holding the request.
    pub via: String,
    /// Set when the mesh lists it already: a machine that left comes back as
    /// what it was, an admin included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub returning: Option<PendingReturn>,
    /// Its PurePoint can't read added admins (plan A25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub needs_update: Option<bool>,
}

/// That an agent let a member into the mesh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LetIn {
    pub member: String,
    pub how: LetInAs,
    pub agent: String,
    /// What it was called then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent_name: Option<String>,
    /// Unix seconds.
    pub at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LetInAs {
    Member,
    Admin,
    /// This computer, which joined a mesh.
    Here,
}

/// Where this machine's own join stands (V8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum JoiningState {
    /// Held, waiting for an admin.
    Waiting,
    /// It ended without a membership; `reason` and `message` say why.
    Refused,
    /// No admin decided within a day.
    Expired,
}

/// This machine's own join, until it is in the mesh (V8). An ended one stays
/// until the next `MeshJoin`, `MeshCreate` or `MeshLeave`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshJoining {
    pub member_id: String,
    /// What the admin compares before approving.
    pub fingerprint: String,
    /// The machine that made the code.
    pub via: String,
    pub state: JoiningState,
    /// The refusal's code, as `MeshJoin`'s `Error` has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
    /// The refusal in words, to show as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub message: Option<String>,
    pub expires_at: i64,
}

/// One member as the hub reports it (C36). Addresses are hints, never
/// trust anchors; `observed` is for display only and never dialled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PresenceEntry {
    pub member_id: String,
    pub online: bool,
    /// What the member reported as its edge addresses, `ip:port`.
    pub addresses: Vec<String>,
    /// The source address the hub saw the link from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub observed: Option<String>,
    /// Unix seconds.
    pub last_seen: i64,
    /// The interfaces the member can be woken on (C51).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<Vec<crate::mesh::wake::WakeTarget>>", optional)
    )]
    pub wake: Vec<crate::mesh::wake::WakeTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// `None` for the person.
    Caller {
        agent: Option<CallingAgent>,
    },
    Audit {
        entries: Vec<AuditEntry>,
        /// Older ones matched too.
        more: bool,
    },
    Inventory(InventoryReport),
    /// The answer to `Request::MachineStats`, and each frame of
    /// `Request::SubscribeMachineStats`.
    MachineStats(MachineStats),
    AgentResolved {
        agent_id: String,
        project_root: Option<String>,
        worktree_id: Option<String>,
        /// Chat or terminal, from the owning project's manifest (C29, Rev
        /// 2.6): a remote `pu send` picks its one write from it. Absent from
        /// an older daemon, or when the manifest can't be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        mode: Option<crate::types::AgentMode>,
    },
    /// The registered projects in their new order.
    ProjectOrder {
        project_roots: Vec<String>,
    },
    HealthReport {
        pid: u32,
        uptime_seconds: u64,
        protocol_version: u32,
        projects: Vec<String>,
        agent_count: usize,
        /// This computer's machine ID (`m-…`, MESH-ID contract C9). Absent from
        /// daemons without an identity, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_id: Option<String>,
        /// Why this daemon has no machine identity (for example a lost key that
        /// needs re-enrolment).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_identity_error: Option<String>,
        /// The machine Home workspace's scope, when this daemon has restored
        /// one (a machine that never opened Home has none). Absent from older
        /// daemons; machine views use it to scope Home sessions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home_scope: Option<String>,
        /// The daemon's release version (C44's `daemon_version`). Absent
        /// from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon_version: Option<String>,
    },
    MachineHome {
        scope: String,
        cwd: String,
        available: bool,
    },
    InitResult {
        created: bool,
    },
    ProjectRemoved {
        project_root: String,
        /// False when the root was not registered.
        removed: bool,
        /// Agents suspended so they can be resumed once the project is added again.
        suspended: Vec<String>,
        /// Live sessions the manifest did not list, which cannot be resumed.
        #[serde(default)]
        killed: Vec<String>,
    },
    /// `MigrateWorktrees`: the migration's report (as `pu migrate-worktrees
    /// --json` prints it).
    WorktreeMigration {
        project_root: String,
        report: crate::manifest::WorktreeMigrationReport,
        /// Applied, and the project holds agents whose startup recovery
        /// (resuming a running chat, delivering held messages, an active
        /// trigger) was skipped while it needed migrating: relaunch the
        /// daemon once to recover them.
        #[serde(default)]
        recovery_needed: bool,
    },
    ProjectsSubscribed,
    ProjectsChanged {
        projects: Vec<String>,
        /// Each root's git identity, in `projects` order (protocol 23). Sent
        /// again whenever an identity changes, even when the roots do not.
        /// Older daemons leave it out; clients then read
        /// `inventory(kind: projects)` after each change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        identities: Option<Vec<ProjectIdentityEntry>>,
    },
    /// `PublishProject` added the remote (and pushed `pushed_branch`).
    PublishProjectResult {
        project_root: String,
        identity: ProjectGitIdentity,
        #[serde(default)]
        pushed_branch: Option<String>,
    },
    SuggestedCloneDir {
        path: String,
    },
    CloneProgress {
        request_id: String,
        phase: ClonePhase,
        #[serde(default)]
        percent: Option<u8>,
    },
    CloneProjectResult {
        request_id: String,
        project_root: String,
        identity: ProjectGitIdentity,
    },
    /// A `fetch_base` worktree request could not fetch `base`; nothing was
    /// created. `local_tip` is the local base's commit, for a retry with
    /// `allow_local_base`.
    WorktreeFetchFailed {
        project_root: String,
        base: String,
        reason: String,
        #[serde(default)]
        local_tip: Option<String>,
    },
    SpawnResult {
        worktree_id: Option<String>,
        agent_id: String,
        status: AgentStatus,
        /// Variables the project's `env` names that the machine doesn't set.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        missing_env: Vec<String>,
        /// The project's env files a new worktree did not get.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        env_files_not_copied: Vec<String>,
    },
    StatusReport {
        worktrees: Vec<WorktreeEntry>,
        agents: Vec<AgentStatusReport>,
    },
    AgentStatus(AgentStatusReport),
    KillResult {
        killed: Vec<String>,
        exit_codes: std::collections::HashMap<String, Option<i32>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skipped: Vec<String>,
    },
    SuspendResult {
        suspended: Vec<String>,
    },
    ResumeResult {
        agent_id: String,
        status: AgentStatus,
    },
    LogsResult {
        agent_id: String,
        data: String,
    },
    ReadResult(crate::read::ReadReport),
    AttachReady {
        buffered_bytes: usize,
    },
    Resync,
    PtySize {
        cols: u16,
        rows: u16,
        owner_client_id: Option<String>,
    },
    Output {
        agent_id: String,
        #[serde(with = "encoding")]
        #[cfg_attr(feature = "ts", ts(type = "string"))]
        data: Vec<u8>,
    },
    BrowserTab {
        tab: BrowserTabInfo,
        /// `Open` answered an existing tab of the same opener on the same address.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        reused: bool,
    },
    BrowserTabs {
        tabs: Vec<BrowserTabInfo>,
    },
    BrowserSnapshot {
        tab: BrowserTabInfo,
        /// Indented accessibility outline; interactive elements carry `[ref=eN]`.
        tree: String,
    },
    BrowserScreenshot {
        tab_id: String,
        /// A PNG on the daemon's machine.
        path: String,
    },
    /// What a page or a simulator looks like (`Picture`).
    Pictures {
        /// The tab's or simulator's ID.
        of: String,
        /// One, or a long page from top to bottom in several.
        pictures: Vec<Picture>,
        /// The page goes on below the last one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        goes_on: bool,
    },
    BrowserConsole {
        tab_id: String,
        entries: Vec<BrowserConsoleEntry>,
    },
    BrowserEvalResult {
        tab_id: String,
        value: serde_json::Value,
    },
    BrowserAttached {
        tab: BrowserTabInfo,
    },
    /// One screencast frame. The viewer acks it with a `frame_ack` op; at most
    /// two frames are unacknowledged, and older undrawn frames are skipped.
    BrowserFrame {
        tab_id: String,
        seq: u64,
        /// Base64 JPEG.
        data: String,
        /// The CSS viewport the frame shows, for mapping input coordinates.
        width: f64,
        height: f64,
    },
    BrowserTabState {
        tab: BrowserTabInfo,
    },
    BrowserTabClosed {
        tab_id: String,
    },
    Sim {
        sim: SimInfo,
    },
    SimList {
        /// PurePoint's own first, then the ones that are on, then by name.
        sims: Vec<SimInfo>,
        /// One entry per platform.
        support: Vec<SimSupport>,
    },
    SimSnapshot {
        sim: SimInfo,
        /// Indented outline; usable elements carry `[ref=eN]`.
        tree: String,
    },
    SimScreenshot {
        sim_id: String,
        /// A PNG on the daemon's machine.
        path: String,
    },
    SimPicked {
        element: SimElement,
        /// A PNG of it with a margin, on the daemon's machine.
        path: String,
    },
    SimRecording {
        sim_id: String,
        /// An MP4 on the daemon's machine.
        path: String,
    },
    SimApps {
        sim_id: String,
        apps: Vec<SimApp>,
    },
    SimLogs {
        sim_id: String,
        /// The app the lines are from, when one was named or is in front.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        app_id: Option<String>,
        lines: Vec<String>,
    },
    SimAttached {
        sim: SimInfo,
    },
    /// One video frame. The viewer acks it with a `frame_ack` op; at most two frames are
    /// unacknowledged, and older undrawn frames are skipped.
    SimFrame {
        sim_id: String,
        seq: u64,
        /// Base64 JPEG, not turned: a simulator in landscape still sends portrait pictures.
        data: String,
        /// The picture's size in pixels, before turning.
        width: u32,
        height: u32,
        /// Degrees to turn the picture clockwise to show it upright: 0, 90, 180 or 270.
        rotation: u16,
    },
    SimState {
        sim: SimInfo,
    },
    /// The stream is over.
    SimClosed {
        sim_id: String,
        reason: SimClosedReason,
        /// In words for the person.
        message: String,
    },
    WorkspaceSubscribed,
    /// A command for the subscribed app to apply and answer (`Request::AnswerWorkspace`).
    WorkspaceEvent {
        project_root: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caller: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        command: WorkspaceCommand,
    },
    WorkspaceResult {
        answer: WorkspaceAnswer,
    },
    /// Part of a conversation's items, before the `conversation` or
    /// `conversation_subscribed` that closes it. An item sent again replaces
    /// the earlier copy.
    ConversationItems {
        agent_id: String,
        /// The first batch of a snapshot: drop any items kept so far.
        start: bool,
        items: Vec<crate::conversation::Item>,
    },
    Conversation {
        snapshot: Box<crate::conversation::Snapshot>,
        /// With `conversation_items` before it: the snapshot's items are those
        /// batches', from this one on, brought up to date with `items` here.
        /// Without it, `items` is all there is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        first_item_id: Option<String>,
    },
    /// Closes the first snapshot of a conversation stream; also sent again
    /// if the subscriber fell behind and must start over from a full
    /// snapshot.
    ConversationSubscribed {
        snapshot: Box<crate::conversation::Snapshot>,
        /// With `conversation_items` before it: the snapshot's items are those
        /// batches', from this one on, brought up to date with `items` here.
        /// Without it, `items` is all there is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        first_item_id: Option<String>,
    },
    ConversationUpdate {
        agent_id: String,
        /// The snapshot revision after this event. A gap means events were missed.
        #[cfg_attr(feature = "ts", ts(type = "number"))]
        revision: u64,
        event: Box<crate::conversation::Event>,
    },
    ConversationSent {
        agent_id: String,
        turn_id: String,
    },
    ConversationReceipt {
        agent_id: String,
        delivery: Box<crate::conversation::Delivery>,
        requests: Vec<crate::conversation::RuntimeRequest>,
    },
    ConversationAttachmentData {
        data_base64: String,
    },
    ConversationPlan {
        /// As it is to be shown, with the answers it offers.
        request: crate::conversation::RuntimeRequest,
        /// What it will do, in the tool's words: all of it, as plain text.
        plan: Vec<String>,
        /// The whole text behind some of these lines. Plain text too, and of
        /// what nobody sees only the line breaks are left as they are.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        texts: Vec<PlanText>,
    },
    OwnToolPhone {
        connected: bool,
        /// Also after the tool ended.
        kept: bool,
        /// Why it isn't connected, in the tool's word: `not-open`, `refused`,
        /// `busy`, `time`, `locked` or `wrong`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        why: Option<String>,
    },
    OwnToolPhones {
        /// The IDs of their keys: SHA-256 of each, in base64url.
        keys: Vec<String>,
    },
    ConversationSigned {
        /// The question as the tool wrote it, in base64url: the signature is
        /// for just these bytes.
        question: String,
        /// The IDs of the keys that can sign: SHA-256 of each, in base64url.
        keys: Vec<String>,
        /// What PurePoint says itself: which tool asks, and on which machine.
        entry: String,
        machine: String,
    },
    /// Bytes of a `fs_read_result`, `git_exec_result` or
    /// `conversation_attachment_data` that follows. The pieces of one part
    /// join as base64 text, the closing reply's own last.
    DataChunk {
        part: DataPart,
        data_base64: String,
    },
    /// Rows of an `inventory` that follows; its own come last.
    InventoryRows {
        projects: Vec<ProjectInventoryEntry>,
        agents: Vec<AgentInventoryEntry>,
        worktrees: Vec<WorktreeInventoryEntry>,
    },
    /// Records of a `read_result` that follows; its own come last.
    ReadRecords {
        records: Vec<crate::read::ReadRecord>,
    },
    ConversationActionResult {
        agent_id: String,
        result: crate::conversation::ActionResult,
    },
    ConversationReviewSources {
        agent_id: String,
        sources: ReviewSources,
    },
    ConversationUpdates {
        agent_id: String,
        /// The revision after the last event, or the one asked about when nothing changed.
        #[cfg_attr(feature = "ts", ts(type = "number"))]
        revision: u64,
        events: Vec<crate::conversation::Event>,
    },
    AgentHealthReport {
        agents: Vec<AgentHealth>,
        /// Processes running beside chat agents (the OpenCode server sidecar).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        companions: Vec<CompanionHealth>,
    },
    StatusSubscribed,
    StatusEvent {
        worktrees: Vec<WorktreeEntry>,
        agents: Vec<AgentStatusReport>,
    },
    RenameResult {
        agent_id: String,
        name: String,
    },
    AgentTriggers(AgentTriggers),
    CreateWorktreeResult {
        worktree_id: String,
        /// The project's env files a new worktree did not get.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
        env_files_not_copied: Vec<String>,
    },
    DeleteWorktreeResult {
        worktree_id: String,
        killed_agents: Vec<String>,
        branch_deleted: bool,
        remote_deleted: bool,
        directory_removed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    TemplateList {
        templates: Vec<TemplateInfo>,
    },
    TemplateDetail {
        name: String,
        description: String,
        agent: String,
        body: String,
        source: String,
        variables: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// Answers `SkillsList`.
    SkillList {
        skills: Vec<SkillInfo>,
        conflicts: Vec<SkillConflict>,
    },
    /// Answers `SkillRead`, `SkillCreate` and `SkillDuplicate`: the skill,
    /// its `SKILL.md` and its files (relative, `SKILL.md` first).
    SkillDetail {
        skill: SkillInfo,
        content: String,
        files: Vec<String>,
    },
    /// Answers `SkillImport`: the skills copied in, those left out because
    /// their name was taken or is not a skill name, and those that could not
    /// be copied.
    SkillImportResult {
        imported: Vec<String>,
        skipped: Vec<String>,
        failed: Vec<String>,
    },
    AgentDefList {
        agent_defs: Vec<AgentDefInfo>,
    },
    AgentDefDetail {
        name: String,
        agent_type: String,
        template: Option<String>,
        inline_prompt: Option<String>,
        tags: Vec<String>,
        scope: String,
        available_in_command_dialog: bool,
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// The role its agents start in (ROLE-6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        role: Option<String>,
    },
    RoleList {
        roles: Vec<RoleInfo>,
    },
    ComputerTrust {
        trust: crate::roles::Trust,
        /// What the person said of single steps, apps and websites, oldest
        /// first.
        rules: Vec<crate::roles::ShownRule>,
        /// The tools it is about, but for those switched off.
        #[serde(default)]
        tools: Vec<crate::roles::ComputerTool>,
        /// The person said yes to whatever a tool here asks: nothing asks
        /// them.
        #[serde(default)]
        never_ask: bool,
        /// Since when, and from where, while it is on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        never_ask_since: Option<NeverAskSince>,
        /// What the person has to do before the phone or computer that asks
        /// can turn that on: it isn't confirmed here (HAND-5.12).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        confirm_first: Option<String>,
    },
    ConversationComputer {
        /// Names these contents, for `after`.
        revision: String,
        /// `None`: there is no tool for it here, one that can't be held to a
        /// level, or no such chat is running. Then nothing can be promised.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        level: Option<ComputerLevel>,
        /// The last it began to use first.
        using: Vec<AppInUse>,
        /// Nothing on this computer asks the person.
        #[serde(default)]
        never_ask: bool,
        /// What the person has to do before the phone or computer that asks
        /// can answer for them here: it isn't confirmed (HAND-5.12).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        confirm_first: Option<String>,
    },
    OwnTools {
        /// Names these contents, for `after`.
        revision: String,
        tools: Vec<OwnToolInfo>,
    },
    OwnTool {
        tool: Box<OwnToolInfo>,
    },
    OwnToolsFound {
        found: Vec<FoundTool>,
    },
    /// Where the person signs in.
    OwnToolSignInAt {
        url: String,
    },
    OwnToolCatalog {
        /// Names these contents, for `after`.
        revision: String,
        sets: Vec<OwnToolset>,
        /// What the caller's harness gives it itself, by
        /// [`OwnTool::sameness`]: it needs those only once.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        has: Vec<String>,
    },
    OwnToolProgress {
        progress: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        total: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        message: Option<String>,
    },
    /// A tool asks what only the person can answer. Sent to a daemon that said
    /// it `asks` ([`Request::Within`]), which answers with a
    /// [`PersonAnswered`] on the same channel.
    OwnToolAsks {
        question: PersonQuestion,
    },
    /// Nobody waits for the answer to that question any more, and the call goes
    /// on. Sent to a daemon that `asks`.
    OwnToolAsked {
        /// [`PersonQuestion::id`].
        person_question: String,
    },
    /// A tool asks what the person answers on their phone with a signature.
    /// Sent to a daemon that `signs` ([`Request::Within`]), which answers with
    /// a [`PhoneAnswered`] on the same channel.
    OwnToolSigns {
        /// As in `ConversationSigned`.
        question: String,
        keys: Vec<String>,
    },
    /// That question is over. Sent to a daemon that `signs`.
    OwnToolSigned {
        /// Its own `id`.
        phone_question: String,
        /// `window`, `time`, `stopped`, `locked`, or something else.
        how: String,
    },
    /// The call uses this app, for the header of the agent's chat. Sent to a
    /// daemon that `asks`, before anything else.
    OwnToolUses {
        app: String,
    },
    /// The tool asks the person on the screen of its computer now, and not in
    /// the chat, which says so. Sent to a daemon that `asks`.
    OwnToolWindow {
        /// Why, in the tool's words.
        why: String,
        /// How long the window stays open.
        seconds: u32,
    },
    /// MCP's own result, or its question for the person.
    OwnToolResult {
        #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
        result: serde_json::Value,
    },
    SwarmDefList {
        swarm_defs: Vec<SwarmDefInfo>,
    },
    SwarmDefDetail {
        name: String,
        worktree_count: u32,
        worktree_template: String,
        roster: Vec<SwarmRosterEntryPayload>,
        include_terminal: bool,
        scope: String,
    },
    RunSwarmResult {
        spawned_agents: Vec<String>,
    },
    RunSwarmPartial {
        spawned_agents: Vec<String>,
        error_code: String,
        error_message: String,
    },
    GlobalAgentSettingsReport {
        /// Deprecated and always `false`: Codex YOLO was removed. Still sent so
        /// protocol-12 apps that require the field can decode the report; drop it
        /// with the next protocol version bump.
        #[serde(default)]
        codex_yolo: bool,
        #[serde(default = "crate::serde_defaults::default_true")]
        agent_status_tracking: bool,
        #[serde(default = "crate::serde_defaults::default_true")]
        agent_tools: bool,
        /// Machine-level launch args string per agent type.
        #[serde(default)]
        launch_args: IndexMap<String, String>,
        /// Machine-level command per agent type. `None` from daemons that
        /// predate machine-level commands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commands: Option<IndexMap<String, String>>,
    },
    ConfigReport {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal_available: Option<bool>,
        default_agent: String,
        agents: Vec<AgentConfigInfo>,
    },
    TriggerPresets {
        presets: Vec<TriggerPreset>,
    },
    TriggerPreset {
        preset: TriggerPreset,
    },
    CommitChecks(CommitChecks),
    GateResult {
        passed: bool,
        output: String,
    },
    DiffResult {
        diffs: Vec<WorktreeDiffEntry>,
    },
    WorktreeChanges {
        changes: WorktreeChanges,
    },
    HostBranch {
        branch: HostBranch,
    },
    PulseReport {
        worktrees: Vec<WorktreePulseEntry>,
        root_agents: Vec<AgentPulseEntry>,
    },
    FsListResult {
        path: String,
        entries: Vec<FsEntry>,
        truncated: bool,
    },
    FsStatResult {
        path: String,
        exists: bool,
        is_dir: bool,
        size: u64,
        modified_ms: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        supports_exclusive_create: Option<bool>,
    },
    FsReadResult {
        path: String,
        data_base64: String,
        size: u64,
        modified_ms: i64,
        truncated: bool,
    },
    FsWriteResult {
        path: String,
        size: u64,
        modified_ms: i64,
    },
    FsSubscribed,
    FsEvent {
        root: String,
        paths: Vec<String>,
    },
    /// `path` is set once the last chunk (`done`) is written.
    AttachFileResult {
        received: u64,
        #[serde(default)]
        path: Option<String>,
    },
    GitExecResult {
        exit_code: i32,
        stdout_base64: String,
        stderr_base64: String,
        truncated: bool,
    },
    /// The devices this daemon pushes to.
    PushDevices {
        devices: Vec<PushDeviceSummary>,
    },
    /// A test push's outcome: `sent`, `gone` (the device was removed),
    /// `retry` or `failed`, with the relay's reason when it gave one.
    PushTestResult {
        result: String,
        #[serde(default)]
        reason: Option<String>,
    },
    Ok,
    ShuttingDown,
    /// This computer's mesh, after a `Mesh*` request that changes or reads
    /// it. `recovery_key` only from `MeshCreate`, once.
    MeshResult {
        mesh: Option<crate::mesh::store::MeshSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        recovery_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        policy: Option<Box<crate::mesh::policy::Policy>>,
        /// The live mesh sessions (`MeshStatus` only, C22).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        sessions: Option<Vec<MeshSession>>,
        /// The addresses the mesh listener is bound to, `address:port`
        /// (`MeshStatus` only, C21).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        listening: Option<Vec<String>>,
        /// The hub and this computer's link to it (`MeshStatus` only, C35).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        hub: Option<MeshHubStatus>,
        /// The virtual machine sockets that could not be bound and are
        /// being retried (`MeshStatus` only, C41); left out when none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        unbound_machine_sockets: Option<Vec<UnboundMachineSocket>>,
        /// Whether phones and tablets can connect here (`MeshStatus` only,
        /// C45, ruling 26).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        devices: Option<MeshDeviceAccess>,
        /// This machine's own join, waiting or ended (`MeshStatus` only, V8).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        joining: Option<Box<MeshJoining>>,
        /// Another admin's policy conflicts with the one in force here
        /// (`MeshStatus` only, V9); left out when none does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        policy_conflict: Option<MeshPolicyConflict>,
        /// The admins in force here, in roster order (`MeshStatus` only, plan
        /// A24).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        admins: Option<Vec<crate::mesh::store::MeshAdmin>>,
        /// Who is in by an agent of this computer, for a person who chose
        /// never to be asked (`MeshStatus` only, HAND-5.12).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        let_in: Vec<LetIn>,
        /// The members that may answer for the person on this computer: they
        /// let them in or confirmed them here (`MeshStatus` only, HAND-5.12).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        known: Option<Vec<String>>,
        /// Those that the person may have wanted to answer from, and that
        /// aren't confirmed (`MeshStatus` only).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        tried: Vec<String>,
    },
    /// The question which agents are the person's: open while `agents` has one.
    AgentsWhose {
        agents: Vec<WhoseAgent>,
        /// Those of which the person said that they aren't theirs. Nobody asks
        /// about them, and the person can still say that one is.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        not_mine: Vec<WhoseAgent>,
        /// PurePoint had a note of who is behind them, and lost it.
        #[serde(default)]
        lost: bool,
        /// What the person has to do before this phone or tablet can say
        /// whose they are.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        confirm_first: Option<String>,
    },
    /// An invite (C46, V8): the code for `MeshJoin`, or the phone's QR as
    /// compact JSON.
    MeshInviteResult {
        payload: String,
        expires_at: i64,
    },
    /// Joins waiting for an admin (C46).
    MeshPendingResult {
        pending: Vec<PendingMember>,
    },
    /// This machine's join is held and waits for an admin (`MeshJoin`).
    MeshJoinResult {
        joining: MeshJoining,
    },
    /// The hub-side project settings (MESH-PROJ.6).
    ProjectSettingsResult {
        settings: ProjectSettings,
    },
    /// A held join, for the admin who claimed it (C46).
    MeshJoinClaimResult {
        request: crate::mesh::join::SignedJoinRequest,
    },
    /// What this computer may call on `member_id` (C43). `all`: this
    /// computer is an admin, so every operation; `ops` is empty then.
    MeshEffectiveGrantsResult {
        member_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        all: bool,
        #[serde(default)]
        ops: Vec<crate::mesh::policy::EffectiveOp>,
    },
    ProjectLocations(ProjectLocationsReport),
    /// `MirrorPush`'s first answer: whether the hub's mirror already `has`
    /// the commit, and the commits its refs point at (at most 256), which
    /// the bundle need not carry.
    MirrorPushReady {
        has: bool,
        #[serde(default)]
        tips: Vec<String>,
    },
    /// Part of a git bundle (MESH-MIRROR), base64: in a `MirrorFetch`
    /// answer, and from the caller after `MirrorPushReady`.
    MirrorChunk {
        data: String,
    },
    /// The end of a bundle: its length and lowercase-hex SHA-256.
    MirrorDone {
        bytes: u64,
        sha256: String,
    },
    /// A machine's last update, running or over (`MeshUpdate`,
    /// `MeshUpdateStatus`, `DaemonUpdate`, `DaemonUpdateStatus`,
    /// `ReportAppUpdate`).
    UpdateStatus {
        /// The machine's member ID; null when it is in no mesh.
        member: Option<String>,
        /// Null when it was never asked for one. In the answer to
        /// `MeshUpdate`: started, but that version can't report progress.
        update: Option<UpdateState>,
    },
    /// To the app on its `RegisterApp` connection: install the newest
    /// release now, asking nothing, and report as `id`. The same `id` may
    /// come twice (here and as `--install-update <id>`): it is one update.
    AppUpdateRequested {
        id: String,
    },
    /// A mesh restart or wake was accepted (C51): `op` on `member`, through
    /// `via` for a wake.
    MeshAdminResult {
        op: String,
        member: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        via: Option<String>,
    },
    /// A device's session here (`Request::DeviceHello`).
    DeviceHello(DeviceHelloReport),
    /// What the calling device may do here (`Request::DeviceGrants`).
    DeviceGrants(DeviceGrantsReport),
    /// Who the hub reports online (C36).
    MeshPresenceResult {
        hub: String,
        members: Vec<PresenceEntry>,
    },
    /// The addresses kept for members (C23).
    MeshPeersResult {
        peers: Vec<crate::mesh::store::PeerHint>,
    },
    /// The policy now in force here, and the members it newly revoked.
    MeshPolicyResult {
        envelope: crate::mesh::policy::Envelope,
        version: u64,
        #[serde(default)]
        revoked: Vec<String>,
        /// `MeshApprove` with `admin`: the machine joined, but isn't an
        /// admin yet, and why (plan A23).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        admin_error: Option<MeshAdminError>,
    },
    /// The computers that can't take an added admin yet (plan A21), by ID:
    /// too old, or no answer in time.
    MeshAdminCheckResult {
        needs_update: Vec<String>,
        unreachable: Vec<String>,
    },
    /// The root key, from one admin's daemon to another's (plan A7).
    MeshRootKeyResult {
        key: crate::mesh::root::RootKey,
    },
    /// What [`Request::RecoverRun`] did to each of the agent's `unknown` runs.
    RecoverRunResult {
        agent_id: String,
        runs: Vec<RecoveredRun>,
    },
    Error {
        code: String,
        message: String,
        /// What was refused and where (C43, Rev 2.8 rulings 7 and 8): on
        /// `not_granted`, `REVOKED`, `PEER_*`, `CERT_EXPIRED` and
        /// `NOT_IN_MESH` from a mesh call. Absent from every other error and
        /// from older daemons, whose clients fall back to the code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        detail: Option<Box<ErrorDetail>>,
    },
}

/// What a mesh refusal names (C43). Every field is optional; it carries IDs
/// and operation names only, never a path or content.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ErrorDetail {
    /// The operation name a grant would name (C8, C42), e.g. `input`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub op: Option<String>,
    /// The computer the call was for (`m-…`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub member_id: Option<String>,
    /// The project (`p-…`) when the request has one the target resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_id: Option<String>,
    /// The exact `pu mesh grant …` an admin would run. Filled only on an
    /// admin computer (ruling 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub grant_hint: Option<String>,
    /// On `CERT_EXPIRED`: `self` (the asking computer's certificate) or
    /// `peer` (the other computer's), as the client reading it sees it
    /// (ruling 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub whose: Option<String>,
    /// On `not_granted`: `false` when no grant can allow it on that
    /// computer (a local deny there, a policy it cannot read, another
    /// mesh's certificate, a request only local clients may call), so no
    /// grant hint is offered. Left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub grantable: Option<bool>,
    /// The computers too old to read added admins, by ID (plan A27).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub needs_update: Option<Vec<String>>,
    /// The computers that didn't answer, by ID (plan A27).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub unreachable: Option<Vec<String>>,
    /// The admins the refusal is about (plan A27).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub admins: Option<Vec<crate::mesh::store::MeshAdmin>>,
    /// On `APP_ONLY`: how the app proves that it asks, and not another
    /// program. Left out when it can't any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub prove: Option<ProveApp>,
    /// On `APP_ONLY`: why the proof that was given doesn't count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub unproven: Option<String>,
}

/// How PurePoint's app proves to the daemon of its Mac that a request is its
/// own: it sends the Mach service `service` the SHA-256 of `service`, a line
/// break, `once`, a line break and the request's line without its end, and
/// then the request again. The daemon knows the app by the message's sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProveApp {
    /// This daemon's alone.
    pub service: String,
    /// Good for one request, for ten seconds.
    pub once: String,
}

impl Response {
    /// This response with `detail` set, if it is an error.
    pub fn with_detail(self, detail: ErrorDetail) -> Self {
        match self {
            Self::Error { code, message, .. } => Self::Error {
                code,
                message,
                detail: Some(Box::new(detail)),
            },
            other => other,
        }
    }

    /// An error without detail.
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
            detail: None,
        }
    }
}

impl Request {
    /// Mutable project scope for legacy project-scoped operations.
    pub fn project_root_mut(&mut self) -> Option<&mut String> {
        with_project_root!(self, project_root => project_root)
    }

    /// The project root a project-scoped operation names (as sent: not yet
    /// canonicalized, and empty when an agent ID stands for it).
    pub fn project_root(&self) -> Option<&str> {
        // Named as it was registered, and never rewritten
        // (`project_root_mut`): its folder may be gone.
        if let Self::RemoveProject { project_root, .. } = self {
            return Some(project_root);
        }
        with_project_root!(self, project_root => project_root.as_str())
    }
}

/// Matches every request that names a `project_root`, binding it to `$root`.
macro_rules! with_project_root {
    ($request:expr, $root:ident => $value:expr) => {
        match $request {
            Self::Read {
                project_root: $root,
                ..
            }
            | Self::AddProject {
                project_root: $root,
                ..
            }
            | Self::Init {
                project_root: $root,
                ..
            }
            | Self::MirrorPublish {
                project_root: $root,
                ..
            }
            | Self::ReopenProject {
                project_root: $root,
                ..
            }
            | Self::MigrateWorktrees {
                project_root: $root,
                ..
            }
            | Self::PublishProject {
                project_root: $root,
                ..
            }
            | Self::Spawn {
                project_root: $root,
                ..
            }
            | Self::Status {
                project_root: $root,
                ..
            }
            | Self::Kill {
                project_root: $root,
                ..
            }
            | Self::Suspend {
                project_root: $root,
                ..
            }
            | Self::Resume {
                project_root: $root,
                ..
            }
            | Self::SubscribeWorkspace {
                project_root: $root,
                ..
            }
            | Self::SubscribeStatus {
                project_root: $root,
                ..
            }
            | Self::Workspace {
                project_root: $root,
                ..
            }
            | Self::AnswerWorkspace {
                project_root: $root,
                ..
            }
            | Self::Browser {
                project_root: $root,
                ..
            }
            | Self::BrowserAttach {
                project_root: $root,
                ..
            }
            | Self::Sim {
                project_root: $root,
                ..
            }
            | Self::SimAttach {
                project_root: $root,
                ..
            }
            | Self::Rename {
                project_root: $root,
                ..
            }
            | Self::AgentTriggersGet {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerAdd {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerAddPreset {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerUpdate {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerSet {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerRemove {
                project_root: $root,
                ..
            }
            | Self::AgentTriggerReport {
                project_root: $root,
                ..
            }
            | Self::AgentPrOfferDismiss {
                project_root: $root,
                ..
            }
            | Self::AgentPrSubscribe {
                project_root: $root,
                ..
            }
            | Self::CreateWorktree {
                project_root: $root,
                ..
            }
            | Self::NestedWorktree {
                project_root: $root,
                ..
            }
            | Self::DeleteWorktree {
                project_root: $root,
                ..
            }
            | Self::DeleteWorktreeLocal {
                project_root: $root,
                ..
            }
            | Self::WorktreeChanges {
                project_root: $root,
                ..
            }
            | Self::HostBranch {
                project_root: $root,
                ..
            }
            | Self::ListTemplates {
                project_root: $root,
                ..
            }
            | Self::GetTemplate {
                project_root: $root,
                ..
            }
            | Self::SaveTemplate {
                project_root: $root,
                ..
            }
            | Self::DeleteTemplate {
                project_root: $root,
                ..
            }
            | Self::ListAgentDefs {
                project_root: $root,
                ..
            }
            | Self::GetAgentDef {
                project_root: $root,
                ..
            }
            | Self::SaveAgentDef {
                project_root: $root,
                ..
            }
            | Self::RoleList {
                project_root: $root,
                ..
            }
            | Self::RoleApprove {
                project_root: $root,
                ..
            }
            | Self::RoleTrustSet {
                project_root: $root,
                ..
            }
            | Self::DeleteAgentDef {
                project_root: $root,
                ..
            }
            | Self::ListSwarmDefs {
                project_root: $root,
                ..
            }
            | Self::GetSwarmDef {
                project_root: $root,
                ..
            }
            | Self::SaveSwarmDef {
                project_root: $root,
                ..
            }
            | Self::DeleteSwarmDef {
                project_root: $root,
                ..
            }
            | Self::RunSwarm {
                project_root: $root,
                ..
            }
            | Self::GetConfig {
                project_root: $root,
                ..
            }
            | Self::UpdateAgentConfig {
                project_root: $root,
                ..
            }
            | Self::ListTriggerPresets {
                project_root: $root,
                ..
            }
            | Self::GetTriggerPreset {
                project_root: $root,
                ..
            }
            | Self::SaveTriggerPreset {
                project_root: $root,
                ..
            }
            | Self::DeleteTriggerPreset {
                project_root: $root,
                ..
            }
            | Self::CommitChecksGet {
                project_root: $root,
                ..
            }
            | Self::CommitCheckSet {
                project_root: $root,
                ..
            }
            | Self::EvaluateGate {
                project_root: $root,
                ..
            }
            | Self::EvaluateHookGate {
                project_root: $root,
                ..
            }
            | Self::Diff {
                project_root: $root,
                ..
            }
            | Self::AgentHealth {
                project_root: $root,
                ..
            }
            | Self::Pulse {
                project_root: $root,
                ..
            } => Some($value),
            _ => None,
        }
    };
}
use with_project_root;

/// Replay strategy. Omission preserves retained raw replay for legacy clients.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Replay {
    #[default]
    Full,
    Snapshot,
}

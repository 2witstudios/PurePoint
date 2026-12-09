//! The engine's operation boundary (Hub mesh RF-1, MESH-OPS).
//!
//! Every request reaches dispatch with a [`Principal`]: who is asking. Local IPC
//! (the owner-only socket or pipe) is [`Principal::Local`] and may call anything.
//! A future mesh peer is [`Principal::Peer`] and may call only the operations
//! classified [`RequestClass::Operation`]; admin requests answer `not_granted`.
//!
//! The classification is one list per class, expanded into an exhaustive
//! `match` with no wildcard arm: a new `Request` variant does not compile until
//! it is placed in one of them. The record of the split lives in
//! `docs/architecture/ipc-api.md` (IPC-006).

use pu_core::protocol::{Request, Response};

/// Who is asking. Local is the only principal today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// A client on this computer's owner-only socket or pipe.
    Local,
    /// A remote mesh principal (reserved for MESH-INGRESS; nothing constructs it yet).
    Peer(PeerContext),
}

/// What the engine knows about a remote caller. The fields are settled by the
/// mesh trust contracts; for now it names the calling machine only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerContext {
    pub machine_id: String,
}

/// The two surfaces of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestClass {
    /// Daemon-wide or machine-wide state: shutdown, the project registry,
    /// configuration and saved definitions, devices and credentials, machine Home,
    /// unbound shells and local-only integrations. Local IPC only.
    Admin,
    /// Project, worktree and agent operations. Allowlisted for a peer, which grants
    /// can narrow further.
    Operation,
}

/// The error code a principal gets for a request it may not call.
pub const NOT_GRANTED: &str = "not_granted";

macro_rules! request_classes {
    (admin: [$($admin:ident),* $(,)?], operation: [$($op:ident),* $(,)?] $(,)?) => {
        /// The class of a request. Exhaustive: no wildcard arm.
        pub fn classify(request: &Request) -> RequestClass {
            match request {
                $(Request::$admin { .. })|* => RequestClass::Admin,
                $(Request::$op { .. })|* => RequestClass::Operation,
            }
        }

        /// The variant names of every admin request.
        pub const ADMIN_REQUESTS: &[&str] = &[$(stringify!($admin)),*];
        /// The variant names a non-local principal may call: the peer allowlist.
        pub const PEER_OPERATIONS: &[&str] = &[$(stringify!($op)),*];
    };
}

request_classes! {
    admin: [
        // Daemon lifecycle.
        Shutdown,
        // Releasing runs a dead daemon left (C12): local only.
        RecoverRun,
        // Project registry edits.
        AddProject,
        Init,
        ReopenProject,
        RemoveProject,
        ReorderProjects,
        // Configuration: machine-level and project agent settings.
        GetGlobalAgentSettings,
        UpdateGlobalAgentSettings,
        UpdateAgentConfig,
        // Saved definitions that persist (project or global scope) and run later.
        SaveTemplate,
        DeleteTemplate,
        SaveAgentDef,
        DeleteAgentDef,
        SaveSwarmDef,
        DeleteSwarmDef,
        SaveSchedule,
        DeleteSchedule,
        EnableSchedule,
        DisableSchedule,
        SaveTrigger,
        DeleteTrigger,
        // Machine management: push devices, machine Home, shells at any path.
        PushRegister,
        PushUnregister,
        PushDevices,
        PushTest,
        OpenMachineHome,
        SpawnMachineHome,
        SpawnShell,
        // Local integrations with their own credentials or local paths.
        PointGuardConversation,
        EvaluateHookGate,
    ],
    operation: [
        Health,
        Inventory,
        ResolveAgent,
        SubscribeProjects,
        // Agents and worktrees.
        Spawn,
        Status,
        Kill,
        Suspend,
        Resume,
        Rename,
        AssignTrigger,
        Logs,
        Read,
        AgentHealth,
        CreateWorktree,
        NestedWorktree,
        DeleteWorktree,
        DeleteWorktreeLocal,
        Diff,
        Pulse,
        EvaluateGate,
        RunSwarm,
        // Terminals.
        Attach,
        ClaimSize,
        Input,
        Resize,
        // Workspaces and status streams.
        SubscribeWorkspace,
        SubscribeStatus,
        Workspace,
        AnswerWorkspace,
        // Browser.
        Browser,
        BrowserAttach,
        // Channels.
        ChannelRead,
        ChannelSend,
        ChannelEdit,
        ChannelReact,
        // Conversations.
        ConversationGet,
        ConversationPoll,
        ConversationSubscribe,
        ConversationSend,
        ConversationSubmit,
        ConversationSubmitSteered,
        ConversationDelivery,
        ConversationAttachmentRead,
        ConversationSetModel,
        ConversationSetMode,
        ConversationSetEffort,
        ConversationSetSetting,
        ConversationAction,
        ConversationReviewSources,
        ConversationSteer,
        ConversationSteerTracked,
        ConversationUnqueue,
        ConversationCompact,
        ConversationRetry,
        ConversationInterrupt,
        ConversationRespond,
        // Read-only configuration and definitions.
        GetConfig,
        ListTemplates,
        GetTemplate,
        ListAgentDefs,
        GetAgentDef,
        ListSwarmDefs,
        GetSwarmDef,
        ListSchedules,
        GetSchedule,
        ListTriggers,
        GetTrigger,
        // Files and git, confined to registered projects (MACH-007).
        FsList,
        FsStat,
        FsRead,
        FsWrite,
        FsDelete,
        SubscribeFs,
        AttachFile,
        GitExec,
    ],
}

impl Principal {
    /// Whether this principal may call `request`. A nested request (a nested
    /// worktree's creation) is checked as well as its wrapper.
    pub fn may_call(&self, request: &Request) -> bool {
        match self {
            Principal::Local => true,
            Principal::Peer(_) => {
                classify(request) == RequestClass::Operation
                    && match request {
                        Request::NestedWorktree { request, .. } => self.may_call(request),
                        _ => true,
                    }
            }
        }
    }

    /// `Ok` when this principal may call `request`; otherwise [`NotGranted`].
    pub fn authorize(&self, request: &Request) -> Result<(), NotGranted> {
        if self.may_call(request) {
            Ok(())
        } else {
            Err(NotGranted)
        }
    }
}

/// A principal asked for a request outside what it may call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotGranted;

impl NotGranted {
    /// The reply: `Error { code: "not_granted" }`.
    pub fn into_response(self) -> Response {
        Response::Error {
            code: NOT_GRANTED.into(),
            message: "this operation is available only to local clients".into(),
        }
    }
}

#[cfg(test)]
mod tests;

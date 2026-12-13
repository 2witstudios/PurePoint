//! The engine's operation boundary (Hub mesh RF-1, MESH-OPS).
//!
//! Every request reaches dispatch with a [`Principal`]: who is asking. Local IPC
//! (the owner-only socket or pipe) is [`Principal::Local`] and may call anything.
//! A future mesh peer is [`Principal::Peer`] and may call only the operations
//! classified [`RequestClass::Operation`] that its grants cover; admin requests,
//! and operations outside its grants, answer `not_granted`.
//!
//! The classification is one list per class, expanded into an exhaustive
//! `match` with no wildcard arm: a new `Request` variant does not compile until
//! it is placed in one of them. The record of the split lives in
//! `docs/architecture/ipc-api.md` (IPC-006).

use std::collections::BTreeSet;

use pu_core::protocol::{Request, Response};

/// Who is asking. Local is the only principal today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// A client on this computer's owner-only socket or pipe.
    Local,
    /// A remote mesh principal (reserved for MESH-INGRESS; nothing constructs it yet).
    Peer(PeerContext),
}

impl Principal {
    /// The principal as operation records and the revocation fence name it:
    /// `local`, or `peer:<member ID>`.
    pub fn key(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Peer(peer) => peer_key(&peer.machine_id),
        }
    }
}

/// The principal key of mesh member `member_id`.
pub fn peer_key(member_id: &str) -> String {
    format!("peer:{member_id}")
}

/// What the engine knows about a remote caller: the calling machine and the
/// operations its grants cover (C19), by MESH-OPS operation name (the request's
/// wire tag, such as `status`). An empty set denies every operation (P0 gate
/// A6). [`ALL_PLAIN_OPERATIONS`] covers every operation except those that need
/// an explicit grant ([`EXPLICIT_GRANT_OPERATIONS`]), which are covered only by
/// their own name.
///
/// MESH-ISSUE.24 (before MESH-INGRESS constructs any `Principal::Peer`): carry
/// the verified `MemberCert` here instead, and authorize each request with
/// `pu_core::mesh::policy::authorize` against the signed policy (project
/// scope, expiry, local deny, roster serial; fail closed when unreadable),
/// deleting or mapping the `*` wildcard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerContext {
    pub machine_id: String,
    pub grants: BTreeSet<String>,
}

/// The grant entry that covers every operation not needing an explicit grant.
pub const ALL_PLAIN_OPERATIONS: &str = "*";

impl PeerContext {
    /// Whether this peer's grants cover `request`, an operation.
    fn granted(&self, request: &Request) -> bool {
        let name = operation_name(request);
        self.grants.contains(&name)
            || (!needs_explicit_grant(request) && self.grants.contains(ALL_PLAIN_OPERATIONS))
    }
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
    (
        admin: [$($admin:ident),* $(,)?],
        operation: [$($op:ident),* $(,)?],
        explicit_grant: [$($explicit:ident),* $(,)?] $(,)?
    ) => {
        /// The class of a request. Exhaustive: no wildcard arm.
        pub fn classify(request: &Request) -> RequestClass {
            match request {
                $(Request::$admin { .. })|* => RequestClass::Admin,
                $(Request::$op { .. })|* => RequestClass::Operation,
                $(Request::$explicit { .. })|* => RequestClass::Operation,
            }
        }

        /// Whether `request` is an operation only its own grant covers.
        pub fn needs_explicit_grant(request: &Request) -> bool {
            matches!(request, $(Request::$explicit { .. })|*)
        }

        /// The request's variant name. Exhaustive: no wildcard arm.
        fn variant_name(request: &Request) -> &'static str {
            match request {
                $(Request::$admin { .. } => stringify!($admin),)*
                $(Request::$op { .. } => stringify!($op),)*
                $(Request::$explicit { .. } => stringify!($explicit),)*
            }
        }

        /// The variant names of every admin request.
        pub const ADMIN_REQUESTS: &[&str] = &[$(stringify!($admin)),*];
        /// The variant names a non-local principal may call: the peer allowlist.
        pub const PEER_OPERATIONS: &[&str] = &[$(stringify!($op),)* $(stringify!($explicit)),*];
        /// The peer operations that need an explicit grant: they change disk or
        /// the registry on the target (C8).
        pub const EXPLICIT_GRANT_OPERATIONS: &[&str] = &[$(stringify!($explicit)),*];
    };
}

/// The MESH-OPS operation name of `request`: its wire tag (`FsWrite` is
/// `fs_write`), which is what a grant names.
pub fn operation_name(request: &Request) -> String {
    let mut name = String::new();
    for (index, ch) in variant_name(request).char_indices() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                name.push('_');
            }
            name.push(ch.to_ascii_lowercase());
        } else {
            name.push(ch);
        }
    }
    name
}

request_classes! {
    admin: [
        // Daemon lifecycle.
        Shutdown,
        // Releasing runs a dead daemon left (C12): local only.
        RecoverRun,
        // The mesh root, membership and policy (MESH-ROOT C17–C20).
        MeshCreate,
        MeshStatus,
        MeshSign,
        MeshJoin,
        MeshLeave,
        MeshPolicyApply,
        MeshGrant,
        MeshRevoke,
        MeshAdminImport,
        MeshRecover,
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
        // Files, confined to registered projects (MACH-007).
        FsList,
        FsStat,
        FsRead,
        SubscribeFs,
        AttachFile,
        // Project placement (PF-2, C5): a destination suggestion reads nothing
        // but the target's home and registry.
        SuggestCloneDir,
    ],
    // Operations that change disk or the registry on the target: a peer needs
    // a grant naming each one (C8).
    explicit_grant: [
        FsWrite,
        FsDelete,
        GitExec,
        // Project placement (PF-2, C4/C5). Even with its grant, cancel_clone
        // stops only clones the same principal (or the owner) started: the
        // clone handle records its starter (C5 Rev 2.1.2, MESH-ISSUE.18).
        PublishProject,
        CloneProject,
        CancelClone,
    ],
}

impl Principal {
    /// Whether this principal may call `request`. A nested request (a nested
    /// worktree's creation) is checked as well as its wrapper.
    pub fn may_call(&self, request: &Request) -> bool {
        match self {
            Principal::Local => true,
            Principal::Peer(peer) => {
                classify(request) == RequestClass::Operation
                    && peer.granted(request)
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
            message: "this operation is available only to local clients or with a grant".into(),
        }
    }
}

#[cfg(test)]
mod tests;

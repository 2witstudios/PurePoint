//! The engine's operation boundary (Hub mesh RF-1, MESH-OPS).
//!
//! Every request reaches dispatch with a [`Principal`]: who is asking. Local IPC
//! (the owner-only socket or pipe) is [`Principal::Local`] and may call anything.
//! A mesh peer is [`Principal::Peer`]: it may call only the operations classified
//! [`RequestClass::Operation`], and each call is authorized against the signed
//! policy in force at that moment (C19, MESH-ISSUE.24): its certificate's
//! roster entry, the grants for the operation and project, their expiry and the
//! local denies, all through `pu_core::mesh::policy::authorize`. When the
//! policy cannot be read, a peer may call nothing. Admin requests, and
//! operations outside its grants, answer `not_granted`.
//!
//! The classification is one list per class, expanded into an exhaustive
//! `match` with no wildcard arm: a new `Request` variant does not compile until
//! it is placed in one of them. The record of the split lives in
//! `docs/architecture/ipc-api.md` (IPC-006).

use std::sync::Arc;

use pu_core::mesh::policy::{self, Decision, LocalRestrictions, Policy, ProjectScope};
use pu_core::mesh::root::MemberCert;
use pu_core::protocol::{Request, Response};
use pu_core::roles::Access;

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// The person, on this computer's owner-only socket or pipe.
    Local,
    /// A process that this daemon started for the person, such as a terminal
    /// of theirs, or `pu mcp` in a harness it didn't start. It may do what
    /// they may, but an agent can type there or calls the tools, so it isn't
    /// enough where only the person will do.
    Terminal(TerminalCaller),
    /// One of this daemon's agents, on the same socket, as the daemon
    /// established it ([`crate::callers`]): nothing here is its own claim.
    Agent(AgentCaller),
    /// A mesh member calling over a session (MESH-INGRESS builds it from the
    /// session's verified certificate).
    Peer(PeerContext),
}

/// In [`pu_core::types::AgentEntry::started_by`]: it was asked for in one of
/// the person's terminals here, where an agent can type.
pub(crate) const IN_A_TERMINAL: &str = "terminal";

/// Among those who had a say in an agent or a terminal: one of the person's
/// tools. Nobody knows who once added it, so nobody can confirm it.
pub(crate) const A_TOOL: &str = "tool";

impl Principal {
    /// Who a launch made for this principal is for (MESH-BRIDGE).
    pub fn launched_by(&self) -> pu_core::types::LaunchedBy {
        match self {
            Self::Local | Self::Terminal(_) | Self::Agent(_) => pu_core::types::LaunchedBy::Local,
            Self::Peer(peer) => pu_core::types::LaunchedBy::Peer {
                member: peer.cert.member_id.clone(),
            },
        }
    }

    /// [`Self::launched_by`], and the agents between a launch and the person.
    pub fn launcher(&self) -> Launcher {
        Launcher {
            by: self.launched_by(),
            agents: match self {
                Self::Local => Vec::new(),
                Self::Terminal(_) => vec![IN_A_TERMINAL.to_owned()],
                Self::Agent(agent) => agent.and_above(),
                // What a phone asks through a computer is that computer's word.
                Self::Peer(peer) => std::iter::once(peer.member_id())
                    .chain(peer.relay.as_deref().map(|relay| relay.member_id.as_str()))
                    .map(str::to_owned)
                    .collect(),
            },
            access: self.access(),
            approved: match self {
                Self::Peer(peer) => peer.within.approved.clone(),
                Self::Local | Self::Terminal(_) | Self::Agent(_) => ApprovedThere::default(),
            },
            made_from: None,
            by_a_tool: matches!(self, Self::Agent(agent) if agent.by_a_tool),
            terminal: match self {
                Self::Terminal(terminal) => Some(terminal.clone()),
                Self::Local | Self::Agent(_) | Self::Peer(_) => None,
            },
        }
    }

    /// What it may do, as far as roles say: for a mesh member its grants say
    /// it too.
    pub fn access(&self) -> Arc<Access> {
        match self {
            Self::Agent(agent) => Arc::clone(&agent.access),
            Self::Local | Self::Terminal(_) => Arc::default(),
            Self::Peer(peer) => Arc::clone(&peer.within.access),
        }
    }

    /// Whether this is the person themselves, beyond what an agent could
    /// bring about: at this computer, on their phone, or at another computer
    /// whose daemon says so.
    pub fn is_the_person(&self) -> bool {
        match self {
            Self::Local => true,
            Self::Terminal(_) | Self::Agent(_) => false,
            // A device holds a key of its own, and runs no agents.
            Self::Peer(peer) if peer.relay.is_none() => {
                peer.cert.kind == pu_core::mesh::root::MemberKind::Device || peer.within.person
            }
            Self::Peer(peer) => peer.within.person,
        }
    }

    /// Whether its steer may cut off what Claude is doing. An agent's never
    /// does, nor one from a terminal here, where an agent can type.
    pub(crate) fn may_cut_off_to_steer(&self) -> bool {
        match self {
            Self::Local => true,
            Self::Terminal(_) | Self::Agent(_) => false,
            Self::Peer(peer) => peer.within.agent.is_none(),
        }
    }

    /// Who a process stands for that the daemon starts for this one. A
    /// member's is the person's, there as here, unless an agent of theirs
    /// asked: then it keeps to what that may do.
    pub(crate) fn behind_a_process(&self) -> Self {
        match self {
            Self::Local | Self::Terminal(_) | Self::Agent(_) => self.clone(),
            Self::Peer(_) => self.launcher().principal(""),
        }
    }

    /// Who the process of one of the person's tools stands for that this one
    /// uses: the same, but whoever added the tool isn't known, so it does
    /// nothing in the place of the person, nor does whom it tells something.
    pub(crate) fn behind_a_tool(&self) -> Self {
        match self.behind_a_process() {
            Self::Agent(agent) => Self::Agent(AgentCaller {
                by_a_tool: true,
                ..agent
            }),
            other => {
                let mut terminal = match other {
                    Self::Terminal(terminal) => terminal,
                    _ => TerminalCaller::default(),
                };
                if !terminal.started_by.iter().any(|by| by == A_TOOL) {
                    terminal.started_by.push(A_TOOL.to_owned());
                }
                Self::Terminal(terminal)
            }
        }
    }

    /// Whether it is [`Self::behind_a_tool`].
    pub(crate) fn is_a_tool(&self) -> bool {
        match self {
            Self::Agent(agent) => agent.by_a_tool,
            Self::Terminal(terminal) => terminal.started_by.iter().any(|by| by == A_TOOL),
            Self::Local | Self::Peer(_) => false,
        }
    }

    /// The calling agent, if one is.
    pub fn agent(&self) -> Option<&AgentCaller> {
        match self {
            Self::Agent(agent) => Some(agent),
            Self::Local | Self::Terminal(_) | Self::Peer(_) => None,
        }
    }

    /// Replace what a request only claims about its sender with what is
    /// known of it: a peer's `ui` (P3 ruling 12.1) and an agent's. Neither is
    /// the person at this computer, and an agent is only ever itself.
    pub fn settle_claims(&self, request: &mut Request) {
        if matches!(self, Self::Local | Self::Terminal(_)) {
            return;
        }
        match request {
            Request::ConversationSubmit { ui, .. }
            | Request::ConversationSubmitSteered { ui, .. } => *ui = false,
            Request::Workspace { caller, .. } | Request::Sim { caller, .. } => {
                if let Self::Agent(agent) = self {
                    *caller = Some(agent.agent_id.clone());
                }
            }
            _ => {}
        }
    }

    /// The calling device's member ID (`d-…`), from its certificate; `None`
    /// for a local client or a computer.
    pub fn device_member_id(&self) -> Option<&str> {
        match self {
            Self::Peer(peer) if peer.cert.kind == pu_core::mesh::root::MemberKind::Device => {
                Some(peer.member_id())
            }
            _ => None,
        }
    }

    /// A device's attach `client_id` is its own (C2.1): prefixed with its
    /// member ID, so it can never hold or release another client's size
    /// claim. Applied once, where the request is first parsed.
    pub fn scope_client_id(&self, request: &mut Request) {
        let Some(member) = self.device_member_id() else {
            return;
        };
        if let Request::Attach {
            client_id: Some(id),
            ..
        } = request
        {
            *id = format!("{member}:{id}");
        }
    }

    /// A device registers and removes only its own push token (C2.1): the
    /// `device_id` must be [`device_push_id`] of its member ID.
    pub fn refuse_foreign_push_id(&self, device_id: &str) -> Option<Response> {
        let member = self.device_member_id()?;
        let own = device_push_id(member);
        (device_id != own).then(|| {
            Response::error(
                NOT_GRANTED,
                format!("a device registers push only as its own device ID, {own}"),
            )
        })
    }

    /// Whether this is another computer of the mesh, and no phone, also not one
    /// that it passes on.
    pub fn is_a_computer(&self) -> bool {
        matches!(self, Self::Peer(peer) if peer.cert.kind == pu_core::mesh::root::MemberKind::Computer)
    }

    /// Whether this is a mesh peer: what it launches runs for another
    /// computer (MESH-BRIDGE).
    pub fn is_peer(&self) -> bool {
        matches!(self, Self::Peer(_))
    }

    /// The calling mesh member's ID, from its verified certificate; `None`
    /// for a local client.
    pub fn peer_member_id(&self) -> Option<&str> {
        match self {
            Self::Local | Self::Terminal(_) | Self::Agent(_) => None,
            Self::Peer(peer) => Some(peer.member_id()),
        }
    }

    /// The principal as operation records and the revocation fence name it:
    /// `local` for anyone on this computer, or `peer:<member ID>`.
    pub fn key(&self) -> String {
        match self {
            Self::Local | Self::Terminal(_) | Self::Agent(_) => "local".into(),
            Self::Peer(peer) => peer_key(&peer.cert.member_id),
        }
    }
}

/// Where a process that no agent is behind was started: a terminal, or a
/// command that the daemon ran for somebody. Who had a say there is behind what
/// it asks for (HAND-5.12). It is empty for a process of which nothing shows
/// that anybody but the person at this computer is behind it, such as a
/// `pu mcp` outside PurePoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalCaller {
    /// The terminal, by its agent ID.
    pub agent_id: Option<String>,
    /// [`pu_core::types::AgentEntry::started_by`].
    pub started_by: Vec<String>,
}

impl TerminalCaller {
    /// Itself, for another computer where that is told of agents only.
    pub(crate) fn as_an_agent(&self) -> pu_core::protocol::AddedBy {
        pu_core::protocol::AddedBy {
            agent_id: self.agent_id.clone().unwrap_or(IN_A_TERMINAL.into()),
            name: "a terminal".into(),
        }
    }
}

/// An agent that called, from its credential or its process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCaller {
    pub agent_id: String,
    /// The run the call came from. A terminal the agent opened has its own.
    pub run_id: String,
    pub project_root: String,
    /// Who started it, nearest first, empty when the person did ([`pu_core::types::AgentEntry::started_by`]).
    pub started_by: Vec<String>,
    /// The tool call this is for, by its own word: only the audit reads it.
    pub call: Option<pu_core::protocol::ToolCall>,
    /// What its role lets it do.
    pub access: Arc<Access>,
    /// It is one of the person's tools that runs for this agent, and no word
    /// of the agent's own.
    pub by_a_tool: bool,
}

/// The most agents a chain names. An agent this deep keeps the nearest ones
/// and the first, which the person started, or who asked for that one there.
const LONGEST_CHAIN: usize = 32;

impl AgentCaller {
    /// What an agent it starts is started by.
    fn and_above(&self) -> Vec<String> {
        let mut chain = vec![self.agent_id.clone()];
        chain.extend(self.started_by.iter().cloned());
        if chain.len() > LONGEST_CHAIN {
            // The first agent, or the members that asked for it.
            let agents = chain.iter().take_while(|by| by.starts_with("ag-")).count();
            let first = chain.split_off(agents.min(chain.len() - 1));
            chain.truncate(LONGEST_CHAIN - first.len());
            chain.extend(first);
        }
        chain
    }
}

/// The role files that the person approved on the computer a launch comes
/// from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovedThere {
    pub digests: Arc<[String]>,
    /// Set where that computer isn't confirmed here: then they don't count,
    /// and this says what the person has to do.
    pub confirm_first: Option<Arc<str>>,
}

/// Who a launch is for, and the agents that asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Default))]
pub struct Launcher {
    pub by: pu_core::types::LaunchedBy,
    /// [`pu_core::types::AgentEntry::started_by`] of what is launched.
    pub agents: Vec<String>,
    /// What whoever asked may do: what is launched never gets more.
    pub access: Arc<Access>,
    pub approved: ApprovedThere,
    /// The agent whose conversation it goes on with, which another one had
    /// until now.
    pub made_from: Option<Box<AgentCaller>>,
    /// The terminal that it was asked for in.
    pub terminal: Option<TerminalCaller>,
    /// [`AgentCaller::by_a_tool`] of whoever asked.
    pub by_a_tool: bool,
}

impl Launcher {
    /// What an agent that this launches is started by, as far as roles go.
    /// Another computer says who asked there only where it matters, and in a
    /// terminal nobody can tell. Where it isn't sure that it was the person,
    /// it counts as an agent's.
    pub(crate) fn above(&self) -> std::borrow::Cow<'_, Access> {
        use pu_core::roles::Who;
        let typed = self.agents.first().is_some_and(|by| by == IN_A_TERMINAL);
        let asked_by = match &self.by {
            _ if !self.access.chain.is_empty() => None,
            pu_core::types::LaunchedBy::Peer { member } => {
                let machine = member.clone();
                (!self.is_a_phone()).then_some(Who::NoRoleOn { machine })
            }
            pu_core::types::LaunchedBy::Local => typed.then_some(Who::NoRole),
        };
        match asked_by {
            Some(who) => std::borrow::Cow::Owned((*self.access).clone().asked_by(who)),
            None => std::borrow::Cow::Borrowed(&self.access),
        }
    }

    fn is_a_phone(&self) -> bool {
        let first = self.agents.first();
        first.is_some_and(|member| pu_core::mesh::is_device(member))
    }

    /// Who a command run in `project_root` for this launch acts for.
    pub fn principal(&self, project_root: &str) -> Principal {
        match self.agents.split_first() {
            // One of another machine has only that machine's name here.
            Some((agent, above)) if agent.starts_with("ag-") || !self.access.is_full() => {
                Principal::Agent(AgentCaller {
                    agent_id: agent.clone(),
                    run_id: String::new(),
                    project_root: project_root.into(),
                    started_by: above.to_vec(),
                    call: None,
                    access: Arc::clone(&self.access),
                    by_a_tool: self.by_a_tool,
                })
            }
            Some(_) => {
                Principal::Terminal(self.terminal.clone().unwrap_or_else(|| TerminalCaller {
                    agent_id: None,
                    started_by: self.agents.clone(),
                }))
            }
            None => Principal::Local,
        }
    }
}

impl std::ops::Deref for Launcher {
    type Target = pu_core::types::LaunchedBy;

    fn deref(&self) -> &Self::Target {
        &self.by
    }
}

/// As the person's: only tests may leave out who asked.
#[cfg(test)]
impl From<pu_core::types::LaunchedBy> for Launcher {
    fn from(by: pu_core::types::LaunchedBy) -> Self {
        Self {
            by,
            ..Self::default()
        }
    }
}

/// The push `device_id` of device `member_id`, a phone or a tablet (V3.1):
/// `device-<member ID>`.
pub fn device_push_id(member_id: &str) -> String {
    format!("device-{member_id}")
}

/// The principal key of mesh member `member_id`.
pub fn peer_key(member_id: &str) -> String {
    format!("peer:{member_id}")
}

/// A remote caller: its mesh certificate, already verified against the
/// pinned root. What it may do is never stored here; it is read from the
/// signed policy for every request (MESH-ISSUE.24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerContext {
    pub cert: MemberCert,
    /// The project of the one request a peer channel carries, resolved once
    /// for both its authorization and its audit line (MESH-ISSUE.29);
    /// `None` until then.
    pub project: Option<ResolvedProject>,
    /// The mesh session the call came over, for the audit (0 when there is
    /// none).
    pub session: u64,
    /// The computer relaying for this device (MESH-AGG, `AsDevice`): every
    /// request and stream frame must be allowed for it too, so neither the
    /// device nor the computer gets more than its own grants here.
    pub relay: Option<Box<MemberCert>>,
    /// What the agent there that asks may do, as its computer says
    /// (`Within`).
    pub within: Within,
}

/// The roles side of a call from another computer: that of its own person,
/// unless it says otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Within {
    pub access: Arc<Access>,
    pub approved: ApprovedThere,
    /// Which agent, where its computer says so.
    pub agent: Option<pu_core::protocol::AddedBy>,
    /// It is the person there.
    pub person: bool,
    /// The daemon there puts a tool's questions to them.
    pub asks: bool,
    /// A whole plan too.
    pub plans: bool,
    /// And one that a phone signs.
    pub signs: bool,
    /// The turn of its chat, there.
    pub job: Option<String>,
}

impl PeerContext {
    /// Whether it is the person's phone or tablet on a connection of its own:
    /// no computer, which runs agents, and none that relays for a device and
    /// would read what passes. That it may answer questions is checked apart.
    fn may_look_at_the_rules(&self, grants: Option<&Grants>) -> bool {
        let denied = grants.is_none_or(|grants| {
            let denied = |name: &&str| {
                policy::denied_locally(&grants.local, &self.cert, &snake(name), EVERY_PROJECT)
            };
            RULES.iter().any(denied)
        });
        self.cert.kind == pu_core::mesh::root::MemberKind::Device
            && self.relay.is_none()
            && self.within == Within::default()
            && !denied
    }

    pub fn new(cert: MemberCert) -> Self {
        Self {
            cert,
            project: None,
            session: 0,
            relay: None,
            within: Within::default(),
        }
    }
}

impl PeerContext {
    pub fn member_id(&self) -> &str {
        &self.cert.member_id
    }
}

/// What a peer's request is authorized against, read when it arrives: the
/// policy in force, the local denies, this computer's member ID and the time
/// (unix seconds).
#[derive(Debug, Clone)]
pub struct Grants {
    pub policy: Policy,
    pub local: LocalRestrictions,
    pub me: String,
    pub now: i64,
}

impl Grants {
    /// Whether any grant or local deny names projects: only then does a
    /// request's project need resolving.
    pub fn scoped_by_project(&self) -> bool {
        self.policy.grants.iter().any(|g| g.projects.is_some())
            || self.local.deny.iter().any(|d| d.projects.is_some())
    }
}

/// The two surfaces of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestClass {
    /// Daemon-wide or machine-wide state: shutdown, the project registry,
    /// configuration and saved definitions, devices and credentials, machine Home,
    /// unbound shells and local-only integrations. Local IPC only.
    Admin,
    /// Project, worktree and agent operations. Allowlisted for a peer, which
    /// may call one when the signed policy grants it.
    Operation,
    /// Between the daemons of two admin computers (plan A7): no client, no
    /// device, no relayed call and no grant.
    Daemon,
}

/// The error code a principal gets for a request it may not call.
pub const NOT_GRANTED: &str = "not_granted";

macro_rules! request_classes {
    (
        admin: [$($admin:ident),* $(,)?],
        operation: [$($op:ident),* $(,)?],
        explicit_grant: [$($explicit:ident),* $(,)?],
        daemon: [$($daemon:ident),* $(,)?] $(,)?
    ) => {
        /// The class of a request. Exhaustive: no wildcard arm.
        pub fn classify(request: &Request) -> RequestClass {
            match request {
                $(Request::$admin { .. })|* => RequestClass::Admin,
                $(Request::$op { .. })|* => RequestClass::Operation,
                $(Request::$explicit { .. })|* => RequestClass::Operation,
                $(Request::$daemon { .. })|* => RequestClass::Daemon,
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
                $(Request::$daemon { .. } => stringify!($daemon),)*
            }
        }

        /// The variant names of every admin request.
        pub const ADMIN_REQUESTS: &[&str] = &[$(stringify!($admin)),*];
        /// The variant names a non-local principal may call: the peer allowlist.
        pub const PEER_OPERATIONS: &[&str] = &[$(stringify!($op),)* $(stringify!($explicit)),*];
        /// The variant names only another admin's daemon may call.
        pub const DAEMON_REQUESTS: &[&str] = &[$(stringify!($daemon)),*];
        /// The peer operations that change disk or the registry on the
        /// target (C8): recorded so a policy author knows which grants are
        /// mutations. No grant covers them but one naming each.
        pub const EXPLICIT_GRANT_OPERATIONS: &[&str] = &[$(stringify!($explicit)),*];
    };
}

/// The MESH-OPS operation name of `request`: its wire tag (`FsWrite` is
/// `fs_write`), which is what a grant names, or for C42's groups the
/// group's name (`AddProject` is `projects`). Listing browser tabs is
/// `browser_attach`, and listing simulators `sim_attach`.
pub fn operation_name(request: &Request) -> String {
    use pu_core::mesh::policy::{
        OP_DAEMON_UPDATE, OP_MACHINE_HOME, OP_MESH_JOIN, OP_PROJECTS, OP_PUSH_REGISTER,
    };
    match request {
        Request::DaemonUpdateStatus => return OP_DAEMON_UPDATE.into(),
        Request::MeshJoinClaim { .. } | Request::MeshJoinDeliver { .. } => {
            return OP_MESH_JOIN.into();
        }
        Request::Init { .. }
        | Request::AddProject { .. }
        | Request::ReopenProject { .. }
        | Request::MigrateWorktrees { .. }
        | Request::ReorderProjects { .. }
        | Request::RemoveProject { .. } => return OP_PROJECTS.into(),
        Request::OpenMachineHome
        | Request::SpawnMachineHome { .. }
        | Request::SpawnShell { .. } => return OP_MACHINE_HOME.into(),
        Request::PushRegister { .. } | Request::PushUnregister { .. } => {
            return OP_PUSH_REGISTER.into();
        }
        // Listing tabs only reads, so it goes with watching one, not with driving.
        Request::Browser {
            op: pu_core::protocol::BrowserOp::List,
            ..
        } => return snake("BrowserAttach"),
        Request::Sim {
            op: pu_core::protocol::SimOp::List,
            ..
        } => return snake("SimAttach"),
        _ => {}
    }
    snake(variant_name(request))
}

/// Whether `request` only looks, for the audit: the same look is written once
/// in a while, everything else each time.
pub(crate) fn only_reads(request: &Request) -> bool {
    use pu_core::protocol::{BrowserOp, Permission, SimOp, operations};
    match request {
        Request::Browser { op, .. } => matches!(op, BrowserOp::List | BrowserOp::Snapshot { .. }),
        Request::Sim { op, .. } => matches!(op, SimOp::List | SimOp::Snapshot { .. }),
        Request::Health | Request::WhoAmI | Request::AppProof | Request::OwnToolCatalog { .. } => {
            true
        }
        _ => operations::operation(request).needs == Some(Permission::Read),
    }
}

/// Starting or ending a browser sign-in opens or closes a window on this machine's
/// screen, so only a local client may, whatever a grant says. That includes anyone with a
/// shell here as this user, over SSH too.
fn is_browser_sign_in(request: &Request) -> bool {
    matches!(
        request,
        Request::Browser {
            op: pu_core::protocol::BrowserOp::SignIn { .. },
            ..
        }
    )
}

/// The variants granted under another name (C42's groups, and reading an
/// update's progress as `daemon_update`), never by their own tag.
const GROUPED: &[&str] = &[
    "Init",
    "AddProject",
    "ReopenProject",
    "MigrateWorktrees",
    "ReorderProjects",
    "RemoveProject",
    "OpenMachineHome",
    "SpawnMachineHome",
    "SpawnShell",
    "PushRegister",
    "PushUnregister",
    "DaemonUpdateStatus",
];

/// The variants no grant names: changing a project's skills is `fs_write`
/// there, and the person's `machine_home` ([`Need`]).
const SKILL_CHANGES: &[&str] = &[
    "SkillCreate",
    "SkillDuplicate",
    "SkillDelete",
    "SkillResolveConflict",
];

/// What agents may do with the apps here, and the person's rules: they name
/// apps, websites and what was filled in, as the questions do that a device
/// answers. And what that comes to for a chat's agent, with the apps it uses. It
/// comes with answering them ([`PeerContext::may_look_at_the_rules`]), and so
/// does saying yes to all of them at once, which agents are the person's, and
/// letting a phone sign the answers.
const RULES: [&str; 7] = [
    "ComputerTrust",
    "ConversationComputer",
    "NeverAskSet",
    "AgentsWhose",
    "AgentsSayWhose",
    "OwnToolPhoneConnect",
    "OwnToolPhones",
];
/// What the rules are about: the whole computer. Neither a grant for some
/// projects covers it, nor a deny for some leaves it.
const EVERY_PROJECT: ProjectScope<'static> = ProjectScope::Unknown;

/// Whether a grant naming `op` can allow anything: an operation's name, or
/// one of C42's group names (a grant hint is offered only for these).
pub fn is_grantable(op: &str) -> bool {
    use pu_core::mesh::policy::{OP_MACHINE_HOME, OP_PROJECTS, OP_PUSH_REGISTER};
    [OP_PROJECTS, OP_MACHINE_HOME, OP_PUSH_REGISTER].contains(&op)
        || PEER_OPERATIONS.iter().any(|name| {
            !GROUPED.contains(name)
                && !SKILL_CHANGES.contains(name)
                && !RULES.contains(name)
                && snake(name) == op
        })
}

/// `FsWrite` → `fs_write`.
fn snake(variant: &str) -> String {
    let mut name = String::new();
    for (index, ch) in variant.char_indices() {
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
        // Who a caller on this computer is, and what its agents did: another
        // computer proves itself, and has an audit of its own.
        Identify,
        WhoAmI,
        AppProof,
        Audit,
        // Daemon lifecycle.
        Shutdown,
        // Releasing runs a dead daemon left (C12): local only.
        RecoverRun,
        // The mesh root, membership and policy (MESH-ROOT C17–C20).
        MeshCreate,
        MeshStatus,
        MeshJoin,
        MeshLeave,
        MeshGrant,
        MeshUngrant,
        MeshRevoke,
        MeshRename,
        MeshStopAdmin,
        MeshAddAdmin,
        MeshAdminCheck,
        MeshRecover,
        MeshPolicyGet,
        // Explicit peer addresses and relayed calls (C23, P2).
        MeshPeerAdd,
        MeshPeerRemove,
        MeshPeers,
        MeshPeerCall,
        // The hub (C33, C36, P4).
        MeshHubSet,
        MeshPresence,
        // Looking after a computer from here (MESH-ADMIN, C51): each routes
        // one operation below to the target or a relay.
        MeshRestart,
        MeshUpdate,
        MeshUpdateStatus,
        MeshWake,
        // This computer's own desktop app (C51): what the daemon opens to
        // install an update, and how that goes. Never a peer's to say.
        RegisterApp,
        ReportAppUpdate,
        // What this computer may call elsewhere, and every computer's
        // state (C43, C44, P5): this computer's own view.
        MeshEffectiveGrants,
        SubscribeMesh,
        // Where a project's worktrees can go (MESH-PLACE): this computer's
        // view of the mesh, and its own default location.
        ProjectLocations,
        // Putting a commit into the hub's mirror (MESH-MIRROR): this
        // computer's own repository, sent on by its own daemon.
        MirrorPublish,
        // Device sign-in (C46): invites and an admin's decisions.
        MeshInvite,
        MeshPending,
        MeshApprove,
        MeshConfirm,
        MeshNotMine,
        MeshRefuse,
        // A grant check, answered only on a device's own connection (C45).
        CheckGrant,
        AsDevice,
        Within,
        // A device's session and grants (C2.1): answered on a device's own
        // connection (or for a relayed device), never authorized as an op.
        DeviceHello,
        DeviceGrants,
        // A client's change to the hub-side project settings (MESH-PROJ.6):
        // local only; its daemon forwards it to the hub.
        ProjectSettingsUpdate,
        // Configuration: machine-level and project agent settings.
        GetGlobalAgentSettings,
        UpdateGlobalAgentSettings,
        UpdateAgentConfig,
        // Saved definitions that persist (project or global scope) and run later.
        SaveTemplate,
        DeleteTemplate,
        RoleApprove,
        RoleTrustSet,
        // What agents may do with the apps here, which only its person says.
        ComputerTrustSet,
        OwnToolFetch,
        ComputerRuleAdd,
        ComputerRuleRemove,
        SaveAgentDef,
        DeleteAgentDef,
        SaveSwarmDef,
        DeleteSwarmDef,
        SaveTriggerPreset,
        DeleteTriggerPreset,
        CommitCheckSet,
        // Copies skills from a path on this computer.
        SkillImport,
        // Push devices: listing them and test pushes stay local; a client
        // registering its own token is the `push_register` grant (C42).
        PushDevices,
        PushTest,
        // Local integrations with their own credentials or local paths.
        EvaluateHookGate,
    ],
    operation: [
        Health,
        // A machine's own load (MESH-LOAD): a default read, no project.
        MachineStats,
        SubscribeMachineStats,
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
        AgentTriggersGet,
        AgentTriggerAdd,
        AgentTriggerAddPreset,
        AgentTriggerUpdate,
        AgentTriggerSet,
        AgentTriggerRemove,
        AgentTriggerReport,
        AgentPrOfferDismiss,
        AgentPrSubscribe,
        Logs,
        Read,
        AgentHealth,
        CreateWorktree,
        NestedWorktree,
        DeleteWorktree,
        DeleteWorktreeLocal,
        Diff,
        WorktreeChanges,
        HostBranch,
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
        // Simulators.
        Sim,
        SimAttach,
        // Conversations.
        // What agents may do with the apps here: only to look, and only for
        // a device that may answer their questions.
        ComputerTrust,
        ConversationComputer,
        // Such a device may also say yes to all of them, and which agents here
        // are the person's (HAND-5.15).
        NeverAskSet,
        AgentsWhose,
        AgentsSayWhose,
        // Such a phone may sign the answers of a tool that takes them
        // (HAND-5.3). Its code is looked at on that computer.
        OwnToolPhoneConnect,
        OwnToolPhones,
        ConversationGet,
        ConversationPoll,
        ConversationSubscribe,
        ConversationSend,
        ConversationSubmit,
        ConversationSubmitSteered,
        ConversationDelivery,
        ConversationAttachmentRead,
        ConversationPlan,
        ConversationSigned,
        ConversationSign,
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
        RoleList,
        ListAgentDefs,
        GetAgentDef,
        ListSwarmDefs,
        GetSwarmDef,
        ListTriggerPresets,
        GetTriggerPreset,
        CommitChecksGet,
        // The person's own tools (TOOL-2). Each comes with `spawn`, which
        // runs whatever an agent is told to.
        OwnToolList,
        OwnToolSave,
        OwnToolSwitch,
        OwnToolRemove,
        OwnToolTry,
        OwnToolsFind,
        OwnToolsBringIn,
        OwnToolSignIn,
        OwnToolSignedIn,
        OwnToolSignOut,
        OwnToolCatalog,
        OwnToolCall,
        // Agent skills: listing and reading come with `spawn`; a change is
        // judged by where the skills are ([`Need`]), never by its own name.
        SkillsList,
        SkillRead,
        SkillCreate,
        SkillDuplicate,
        SkillDelete,
        SkillResolveConflict,
        // Files, confined to registered projects (MACH-007).
        FsList,
        FsStat,
        FsRead,
        SubscribeFs,
        AttachFile,
        // Project placement (PF-2, C5): a destination suggestion reads nothing
        // but the target's home and registry.
        SuggestCloneDir,
        // A device join a roster computer holds, told to an admin (C46,
        // Rev 2.8.5 ruling 23): a baseline op between roster computers.
        MeshJoinAnnounce,
        // The hub's project mirror (MESH-MIRROR): a location fetching an
        // exact commit. Granted per project, like `fs_read`.
        MirrorFetch,
        // The hub-side project settings (MESH-PROJ.6): between roster
        // computers reading and the hub's push are baseline ops. A change,
        // and a device's read, come with `projects` on the hub; the handler
        // takes only an order from a device, and a push from the hub only.
        MeshProjectSettingsGet,
        MeshProjectSettingsUpdate,
        MeshProjectSettingsPush,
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
        // C42 (Rev 2.8 ruling 2): what the apps do to a computer, granted
        // by group name only (`operation_name`). `projects`:
        Init,
        AddProject,
        ReopenProject,
        // Converting a registered project's v1 worktree manifest: what
        // reopening it there needs first, so the same grant.
        MigrateWorktrees,
        ReorderProjects,
        // Forgetting a project, whose files stay. Stopping its agents takes
        // `suspend` and `kill` as well, which the engine asks for.
        RemoveProject,
        // `machine_home`: a shell with the owner's authority, outside any
        // project (Manage, never Control).
        OpenMachineHome,
        SpawnMachineHome,
        SpawnShell,
        // `push_register`: this client's own notification token.
        PushRegister,
        PushUnregister,
        // `mesh_join` (ruling 23): an admin claiming and deciding a device
        // join another computer holds. Admins hold every grant.
        MeshJoinClaim,
        MeshJoinDeliver,
        // Storing a commit in the hub's project mirror (MESH-MIRROR).
        MirrorPush,
        // MESH-ADMIN (C51): restart this daemon, update it, send magic
        // packets for a member on this computer's networks. In no preset.
        DaemonRestart,
        DaemonUpdate,
        DaemonUpdateStatus,
        Wake,
    ],
    // From one admin's daemon to another's (plan A7).
    daemon: [
        MeshRootKeyGet,
    ],
}

impl Principal {
    /// `Ok` when this principal may call `request` on `project` (as this
    /// computer resolved it: see [`ProjectScope`]). A peer is checked
    /// against `grants`, the signed policy in force; `None` (the policy could
    /// not be read) refuses it. A nested request (a nested worktree's
    /// creation) is checked as well as its wrapper.
    pub fn authorize(
        &self,
        request: &Request,
        grants: Option<&Grants>,
        project: ProjectScope<'_>,
    ) -> Result<(), Denied> {
        let class = classify(request);
        let Principal::Peer(peer) = self else {
            return match class {
                RequestClass::Daemon => Err(Denied::NotGranted),
                _ => Ok(()),
            };
        };
        if class == RequestClass::Admin || is_browser_sign_in(request) {
            return Err(Denied::NotGranted);
        }
        if class == RequestClass::Daemon {
            return peer.authorize_daemon(grants.ok_or(Denied::PolicyUnavailable)?);
        }
        // Only [`Self::authorize_needs`] allows one, even to an admin.
        if SKILL_CHANGES.contains(&variant_name(request)) {
            return Err(Denied::NotGranted);
        }
        if RULES.contains(&variant_name(request)) {
            self.holds("conversation_respond", grants, EVERY_PROJECT)?;
            return match peer.may_look_at_the_rules(grants) {
                true => Ok(()),
                false => Err(Denied::NotGranted),
            };
        }
        self.holds(&operation_name(request), grants, project)?;
        match request {
            Request::NestedWorktree { request, .. } => self.authorize(request, grants, project),
            _ => Ok(()),
        }
    }

    /// `Ok` when this principal, and the computer relaying for it, may use
    /// `op` on `project` under `grants`.
    fn holds(
        &self,
        op: &str,
        grants: Option<&Grants>,
        project: ProjectScope<'_>,
    ) -> Result<(), Denied> {
        let Principal::Peer(peer) = self else {
            return Ok(());
        };
        let Some(grants) = grants else {
            return Err(Denied::PolicyUnavailable);
        };
        for cert in std::iter::once(&peer.cert).chain(peer.relay.as_deref()) {
            if cert.mesh_id != grants.policy.mesh_id {
                return Err(Denied::NotGranted);
            }
            if grants.now >= cert.expires_at {
                return Err(Denied::CertExpired);
            }
            match policy::authorize(
                &grants.policy,
                &grants.local,
                cert,
                &grants.me,
                op,
                project,
                grants.now,
            ) {
                Decision::Allowed => {}
                Decision::Revoked => return Err(Denied::Revoked),
                Decision::NotGranted => return Err(Denied::NotGranted),
            }
        }
        Ok(())
    }

    /// `Ok` when this principal may call `request`, on `project`, by holding
    /// every one of `needs`, and no local deny names the request's own
    /// operation. A refusal comes with the need it names and whether a grant
    /// of it could help.
    pub fn authorize_needs<'a>(
        &self,
        request: &Request,
        needs: &'a [Need],
        grants: Option<&Grants>,
        project: ProjectScope<'_>,
    ) -> Result<(), (Denied, &'a Need, bool)> {
        let Principal::Peer(peer) = self else {
            return Ok(());
        };
        let own = operation_name(request);
        let certs = || std::iter::once(&peer.cert).chain(peer.relay.as_deref());
        let denied = |op: &str, scope| {
            grants.is_some_and(|grants| {
                certs().any(|cert| policy::denied_locally(&grants.local, cert, op, scope))
            })
        };
        for need in needs {
            let scope = need.project.scope();
            if let Err(why) = self.holds(need.op, grants, scope) {
                let grantable = why == Denied::NotGranted
                    && !denied(need.op, scope)
                    && !denied(need.grant, scope)
                    && !denied(&own, project);
                return Err((why, need, grantable));
            }
        }
        match needs.first() {
            Some(need) if denied(&own, project) => Err((Denied::NotGranted, need, false)),
            _ => Ok(()),
        }
    }
}

/// What a request about agent skills takes, where that is not a grant of the
/// request's own name: the operation `op` on `project`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub op: &'static str,
    /// The operation a refusal names: the grant that would allow `op`.
    pub grant: &'static str,
    pub project: ResolvedProject,
}

impl Need {
    /// Listing or reading skills (`op`), which comes with `spawn` there.
    pub fn read(op: &'static str, project: ResolvedProject) -> Self {
        Self {
            op,
            grant: "spawn",
            project,
        }
    }

    /// The grant of `op` itself.
    pub fn grant(op: &'static str, project: ResolvedProject) -> Self {
        Self {
            op,
            grant: op,
            project,
        }
    }
}

impl PeerContext {
    /// Whether the caller is the daemon of a computer that is an admin in the
    /// policy in force here (plan A7). No grant, and no local deny, counts.
    fn authorize_daemon(&self, grants: &Grants) -> Result<(), Denied> {
        let cert = &self.cert;
        let policy = &grants.policy;
        if cert.mesh_id != policy.mesh_id
            || self.relay.is_some()
            || cert.kind != pu_core::mesh::root::MemberKind::Computer
        {
            return Err(Denied::NotGranted);
        }
        if grants.now >= cert.expires_at {
            return Err(Denied::CertExpired);
        }
        if policy.is_revoked(&cert.member_id, &cert.serial) {
            return Err(Denied::Revoked);
        }
        let admin = policy
            .member(&cert.member_id)
            .is_some_and(|entry| entry.admin);
        if !admin || !policy.lists(&cert.member_id, &cert.serial) {
            return Err(Denied::NotGranted);
        }
        Ok(())
    }
}

impl Principal {
    /// What a refusal of `request` names (C43, ruling 12): the operation
    /// that was refused (a nested request's inner one when its wrapper is
    /// allowed), and whether a grant could allow it here (no local deny,
    /// a readable policy of this mesh, an operation a grant can name).
    pub fn refusal(
        &self,
        request: &Request,
        grants: Option<&Grants>,
        project: ProjectScope<'_>,
    ) -> (String, bool) {
        // What the caller lacks is `projects`, which a change of the mesh's
        // project settings, and a device's read of them, come with. A machine
        // from before that names the request itself, which is how a caller
        // tells the two apart.
        let own = operation_name(request);
        let op = match request {
            Request::MeshProjectSettingsUpdate { .. } => policy::OP_PROJECTS.into(),
            Request::MeshProjectSettingsGet if self.device_member_id().is_some() => {
                policy::OP_PROJECTS.into()
            }
            _ => own.clone(),
        };
        let (Principal::Peer(peer), Some(grants)) = (self, grants) else {
            return (op, false);
        };
        let cert = &peer.cert;
        if classify(request) != RequestClass::Operation
            || is_browser_sign_in(request)
            || cert.mesh_id != grants.policy.mesh_id
            || grants.now >= cert.expires_at
        {
            return (op, false);
        }
        if let Request::NestedWorktree { request: inner, .. } = request
            && policy::authorize(
                &grants.policy,
                &grants.local,
                cert,
                &grants.me,
                &op,
                project,
                grants.now,
            ) == Decision::Allowed
        {
            return self.refusal(inner, Some(grants), project);
        }
        let denied = |op: &str| policy::denied_locally(&grants.local, cert, op, project);
        let grantable = is_grantable(&op) && !denied(&op) && !denied(&own);
        (op, grantable)
    }
}

/// A request's project as this computer resolved it (owned
/// [`ProjectScope`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedProject {
    None,
    Unknown,
    Id(String),
}

impl ResolvedProject {
    pub fn scope(&self) -> ProjectScope<'_> {
        match self {
            Self::None => ProjectScope::None,
            Self::Unknown => ProjectScope::Unknown,
            Self::Id(id) => ProjectScope::Id(id),
        }
    }
}

/// Why a principal may not call a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Outside what it may call.
    NotGranted,
    /// Its certificate is revoked in the policy in force.
    Revoked,
    /// The policy could not be read, so nothing is allowed (fail closed).
    PolicyUnavailable,
    /// Its certificate has expired (C25 `CERT_EXPIRED`).
    CertExpired,
}

impl Denied {
    /// The reply: `not_granted`, `REVOKED` (C20) or `CERT_EXPIRED` (C25).
    pub fn into_response(self) -> Response {
        let (code, message) = match self {
            Self::NotGranted => (
                NOT_GRANTED,
                "this operation is available only to local clients or with a grant",
            ),
            Self::Revoked => (
                crate::engine_state::codes::REVOKED,
                "this member's mesh certificate is revoked",
            ),
            Self::PolicyUnavailable => (
                NOT_GRANTED,
                "this machine's mesh policy cannot be read, so no peer operation is allowed",
            ),
            Self::CertExpired => (
                crate::engine_state::codes::CERT_EXPIRED,
                "this member's mesh certificate has expired",
            ),
        };
        Response::Error {
            code: code.into(),
            message: message.into(),
            detail: None,
        }
    }
}

#[cfg(test)]
mod tests;

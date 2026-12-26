use crate::types::WorktreeStatus;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum InventoryKind {
    Summary,
    Projects,
    Agents,
    Worktrees,
}

/// Observed process state, distinct from the persisted resumable agent status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AgentQueryState {
    Running,
    Suspended,
    Broken,
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InventoryCounts {
    pub projects: usize,
    pub worktrees: usize,
    pub agents: usize,
    pub running: usize,
    pub suspended: usize,
    pub broken: usize,
    pub unknown: usize,
    pub running_ai_agents: usize,
    pub running_terminals: usize,
}

/// A project root's git identity (MESH-PROJ.1, plan D-H15 to D-H17, D-H21):
/// what clients group checkouts of one repository by. Every field is
/// optional so older clients ignore it; a daemon older than protocol 23
/// sends none of them, and clients then fall back to `(machine, root)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectGitIdentity {
    /// `p-` + base32(SHA-256(remote_key))[..16], or with no identifying
    /// remote `l-` + the same over `"<daemon install id>\n<canonical root>"`.
    /// Set by a protocol 23 daemon, except when the read timed out or
    /// panicked (`git_identity_error` says so; C1 Rev 2.1.2): then clients
    /// keep the last identity they had for the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub project_id: Option<String>,
    /// The normalized identifying remote, e.g. `github.com/owner/repo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub remote_key: Option<String>,
    /// The identifying remote's URL with userinfo, tokens and query removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub remote_url: Option<String>,
    /// The repository's name in its original case, from the identifying
    /// remote's path (`PurePoint` for `github.com/2witstudios/purepoint`'s
    /// `…/PurePoint.git`), for project titles (C1 Rev 2.1.2). Clients fall
    /// back to the tail of `remote_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub repo_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub default_branch: Option<String>,
    /// `None` when HEAD is detached (show `head` instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub current_branch: Option<String>,
    /// The full commit SHA HEAD points at; `None` on an unborn branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub head: Option<String>,
    /// Why the identity could not be read (not a repository, a broken
    /// config, an unparseable remote). The project stays available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub git_identity_error: Option<String>,
    /// The current branch against its upstream (MESH-DIVERGE, C16). `None`
    /// with no upstream, on a detached HEAD, on an unborn branch, and from
    /// daemons that predate it. No protocol bump: clients ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub upstream: Option<UpstreamStatus>,
}

/// How a checkout's branch stands against its upstream, from local refs
/// only: the daemon never fetches for it, so `fetched_at_ms` says how fresh
/// the remote view is (C16). A configured upstream whose tracking ref is
/// gone is reported with `gone` (Rev 2.3.2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UpstreamStatus {
    /// The upstream as git abbreviates it, e.g. `origin/main`.
    pub upstream_ref: String,
    /// Commits on the branch that its upstream lacks.
    pub ahead: u32,
    /// Commits on the upstream that the branch lacks.
    pub behind: u32,
    /// When the remote view was last fetched (`FETCH_HEAD`'s modification
    /// time, Unix milliseconds); `None` when the checkout was never fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable, type = "number | null"))]
    pub fetched_at_ms: Option<u64>,
    /// The branch names an upstream (`branch.<name>.merge` is set) whose
    /// tracking ref is missing: the remote branch was deleted and pruned,
    /// typically after a merge. `ahead` and `behind` are then 0 (C16 Rev
    /// 2.3.2, MESH-ISSUE.26). Absent means false, so there is no protocol
    /// bump and older daemons never report it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub gone: bool,
}

/// One registered root with its git identity, as the project registry push
/// sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectIdentityEntry {
    pub project_root: String,
    #[serde(flatten)]
    pub identity: ProjectGitIdentity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectInventoryEntry {
    pub project_root: String,
    pub name: String,
    pub available: bool,
    pub error: Option<String>,
    pub counts: InventoryCounts,
    /// This computer is macOS and the checkout is in a folder its privacy
    /// settings (TCC) guard (MESH-PLACE): the computer holding it decides.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub tcc_protected: bool,
    #[serde(flatten)]
    pub identity: ProjectGitIdentity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentInventoryEntry {
    /// Optional passive observation; absence means unknown, never idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<crate::signals::SignalSnapshot>,
    #[serde(default)]
    pub screen_aware: bool,
    #[serde(default)]
    pub phase: Option<String>,
    pub project_root: Option<String>,
    pub cwd: String,
    pub worktree_id: Option<String>,
    pub id: String,
    pub name: String,
    pub agent_type: String,
    pub state: AgentQueryState,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub idle_seconds: Option<u64>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "crate::types::AgentMode::is_terminal")]
    pub mode: crate::types::AgentMode,
    /// Its triggers in short, present for every chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub triggers: Option<crate::types::TriggerSummary>,
    /// The name of its role, when that keeps anything from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorktreeInventoryEntry {
    pub project_root: String,
    pub id: String,
    pub name: String,
    pub path: String,
    pub branch: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub parent_worktree_id: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub base_branch: Option<String>,
    pub status: WorktreeStatus,
    pub agent_ids: Vec<String>,
    /// The owning project's ID, so a worktree row needs no lookup through
    /// its root. `None` from daemons older than protocol 23.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InventoryReport {
    pub observed_at: DateTime<Utc>,
    /// None denotes the entire selected daemon's registered project inventory.
    pub project_root: Option<String>,
    pub complete: bool,
    /// Counts are for the whole scope, before the optional agent-state filter.
    pub summary: InventoryCounts,
    pub projects: Vec<ProjectInventoryEntry>,
    pub agents: Vec<AgentInventoryEntry>,
    pub worktrees: Vec<WorktreeInventoryEntry>,
}

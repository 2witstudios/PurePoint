use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::types::AgentStatus;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SwarmRosterEntryPayload {
    pub agent_def: String,
    pub role: String,
    #[serde(default = "crate::serde_defaults::default_quantity")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub quantity: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TemplateInfo {
    pub name: String,
    pub description: String,
    pub agent: String,
    pub source: String,
    pub variables: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentDefInfo {
    pub name: String,
    pub agent_type: String,
    pub template: Option<String>,
    pub inline_prompt: Option<String>,
    pub tags: Vec<String>,
    pub scope: String,
    pub available_in_command_dialog: bool,
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The role its agents start in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub role: Option<String>,
}

/// When the person last chose never to be asked, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct NeverAskSince {
    /// Unix seconds.
    pub at: i64,
    /// What the phone or tablet was called then that it was done on. Nothing:
    /// on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub device: Option<String>,
    /// Its member ID: anybody can have a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub device_id: Option<String>,
}

/// An agent that approved a role for a person who chose never to be asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoleApprover {
    pub agent: String,
    /// What it was called then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agent_name: Option<String>,
    /// Unix seconds.
    pub at: i64,
    /// The level for the apps on a computer that the person had approved,
    /// when the role allows more now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub raised_from: Option<crate::roles::Trust>,
}

/// A role as its file is now, for choosing and approving it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoleInfo {
    pub name: String,
    pub place: crate::roles::RolePlace,
    /// What the file says, unless `problem` says why it can't be used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub role: Option<crate::roles::Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
    /// Which of its rules for the apps on a computer don't count, and why. The
    /// rest of the role does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub left_out: Option<String>,
    /// The person approved exactly this, or it is built in.
    pub approved: bool,
    /// What the person approved of this name before, when it is not this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub approved_before: Option<String>,
    /// The agent that approved this, if the person didn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub approved_by: Option<RoleApprover>,
    /// Names these contents, for `RoleApprove`.
    pub digest: String,
    /// The file.
    pub content: String,
    /// Where it is, unless it is built in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub path: Option<String>,
    /// Its rules for the apps on a computer, in words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(
        feature = "ts",
        ts(as = "Option<Vec<crate::roles::ShownRoleRule>>", optional)
    )]
    pub rules: Vec<crate::roles::ShownRoleRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SwarmDefInfo {
    pub name: String,
    pub worktree_count: u32,
    pub worktree_template: String,
    pub roster: Vec<SwarmRosterEntryPayload>,
    pub include_terminal: bool,
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub struct AgentStatusReport {
    /// Optional passive observation; absence means unknown, never idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Box<crate::signals::SignalSnapshot>>,
    pub id: String,
    pub name: String,
    pub agent_type: String,
    pub status: AgentStatus,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub idle_seconds: Option<u64>,
    pub worktree_id: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub prompt: Option<String>,
    /// The command a terminal was started with (`pu spawn --command`), which
    /// the terminal ends with. Absent for a shell, an agent or a chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub command: Option<String>,
    #[serde(default)]
    pub suspended: bool,
    /// Present for every chat, absent for a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub triggers: Option<crate::types::TriggerSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::types::SpawnPlacement>,
    #[serde(default, skip_serializing_if = "crate::types::AgentMode::is_terminal")]
    pub mode: crate::types::AgentMode,
    /// The name of its role, when that keeps anything from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub role: Option<String>,
    /// Durable run and control state (C11); every field absent when unknown.
    #[serde(flatten, default)]
    pub run: AgentRunState,
}

/// How much a chat's agent may do with the apps on the computer it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ComputerLevel {
    /// What comes out: the strictest of the computer, the agent's role and the
    /// roles above it.
    pub trust: crate::roles::Trust,
    /// What the computer allows.
    pub computer: crate::roles::Trust,
    /// The role that allows less than the computer, by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub role: Option<String>,
}

/// An app that an agent is using through a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AppInUse {
    /// As the agent named it.
    pub app: String,
    /// The machine it is on, by name. `None`: the one the agent runs on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub machine: Option<String>,
}

/// An agent's current run and control state from the engine database (C11).
/// Additive: every field is optional and omitted when unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentRunState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub control_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub session_revision: Option<i64>,
    /// The run's stage: `accepted`, `starting`, `running`, `exited`,
    /// `failed`, `interrupted` or `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub lifecycle: Option<String>,
    /// `job`, `cgroup` or `tree-sweep` (C14); `none` where no mechanism
    /// guarantees the run ends with the daemon yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub lifetime_mechanism: Option<String>,
}

/// What a review can target in a chat agent's folder
/// (`conversation_review_sources`), for clients with no git of their own:
/// each list feeds one of the `ReviewTarget` kinds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReviewSources {
    /// Staged, unstaged and untracked changes against `HEAD`.
    pub uncommitted: UncommittedChanges,
    /// The branch the agent's worktree was made from, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub base_branch: Option<String>,
    /// Branches to compare against: local ones (the checked-out one left
    /// out), then remote ones such as `origin/main`, each most recently
    /// committed first.
    pub branches: Vec<String>,
    /// Commits on this branch since it left `base_branch`, newest first; the
    /// latest commits when there is no recorded base. At most
    /// [`REVIEW_COMMITS`].
    pub commits: Vec<ReviewCommit>,
}

/// Most commits `conversation_review_sources` lists.
pub const REVIEW_COMMITS: usize = 50;
/// Most branches `conversation_review_sources` lists.
pub const REVIEW_BRANCHES: usize = 100;

/// The size of the uncommitted changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UncommittedChanges {
    /// Files changed, untracked ones included.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub files: u64,
    /// Lines added in tracked files.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub added: u64,
    /// Lines removed in tracked files.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub removed: u64,
}

/// One commit a review can target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReviewCommit {
    /// The full SHA.
    pub sha: String,
    /// The subject line.
    pub title: String,
    pub author: String,
    /// The commit time, in Unix milliseconds.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub struct WorktreeDiffEntry {
    pub worktree_id: String,
    pub worktree_name: String,
    pub branch: String,
    pub base_branch: Option<String>,
    pub diff_output: String,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a worktree holds that its base branch does not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorktreeChanges {
    pub worktree_id: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub base_branch: Option<String>,
    pub files: Vec<ChangedFile>,
    /// Files Git ignores, lost with the worktree: without build output and
    /// copies of the project's own. A folder ends with `/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
    /// Submodules with work of their own: it is only in this worktree.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submodules: Vec<SubmoduleWork>,
    /// Commits that no other branch has, here or as last fetched from a
    /// remote: lost with the branch.
    pub commits_only_here: u32,
    /// Stands for all that would be lost with the worktree, as it is now:
    /// another word once any of it changed.
    pub state: String,
    /// The patch of the file asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub patch: Option<String>,
}

/// What a submodule holds that is nowhere else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SubmoduleWork {
    pub path: String,
    pub commits_only_here: u32,
    pub uncommitted_files: usize,
}

/// What a removal of a worktree was agreed to for. It goes ahead only while
/// that is still so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgreedLoss {
    /// [`WorktreeChanges::state`], or `None` when its folder is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub state: Option<String>,
    /// The agents in it, which end with it.
    pub agents: Vec<String>,
    /// [`HostBranch::tip`]. `DeleteWorktree` deletes the branch on the git
    /// host only while it is at this commit, and leaves it without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub host_branch: Option<String>,
}

/// A worktree's branch on the git host, as it is there now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HostBranch {
    /// Its last commit. `None` when the host doesn't have the branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub tip: Option<String>,
    /// Commits on it that no other branch has. `None` when some of them were
    /// never fetched here, so they can't be counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub commits_only_there: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ChangedFile {
    pub path: String,
    /// Lines. `None` for a binary file, and for untracked ones too large to
    /// count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub removed: Option<u64>,
    /// All or part of it is in no commit: lost with the worktree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub uncommitted: bool,
    /// Git doesn't track it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub untracked: bool,
}

/// A picture for a model to look at, no larger than models see in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Picture {
    /// `image/png`, or `image/jpeg` where that is much smaller.
    pub mime_type: String,
    /// Base64.
    pub data: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentConfigInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<bool>,
    pub name: String,
    pub command: String,
    pub launch_args: Option<Vec<String>>,
    pub resolved_launch_args: Vec<String>,
    pub interactive: bool,
    /// Project `launchArgs` as a shell-style string; `None` when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_launch_args: Option<String>,
    /// Machine-level launch args string from `~/.pu/agent-settings.yaml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_launch_args: Option<String>,
    /// Preview of `command` plus the resolved launch args.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_command: Option<String>,
    /// Project `command`; `None` when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_command: Option<String>,
    /// The command used when the project leaves it unset: machine-level, else
    /// the built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited_command: Option<String>,
    /// Where the agent is defined: `builtin`, `machine` (added for all
    /// projects) or `project` (added in this project's config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub struct AgentPulseEntry {
    pub id: String,
    pub name: String,
    pub agent_type: String,
    pub status: AgentStatus,
    pub exit_code: Option<i32>,
    pub runtime_seconds: i64,
    pub idle_seconds: Option<u64>,
    pub prompt_snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub struct WorktreePulseEntry {
    pub worktree_id: String,
    pub worktree_name: String,
    pub branch: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub parent_worktree_id: Option<String>,
    pub elapsed_seconds: i64,
    pub agents: Vec<AgentPulseEntry>,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_error: Option<String>,
}

/// One directory entry in an `FsListResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub ignored: bool,
}

pub fn default_fs_list_max_entries() -> usize {
    20_000
}

pub fn default_fs_read_max_bytes() -> u64 {
    1_048_576
}

pub fn default_git_exec_timeout_ms() -> u64 {
    30_000
}

/// Whether an agent can be driven as a chat on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ChatSupport {
    /// The installed program has the mode PurePoint drives it through.
    Supported,
    /// It is installed but too old (or otherwise lacks that mode).
    Unsupported,
    /// It has a chat driver, but nothing quick can confirm the mode.
    Unknown,
    /// This agent type has no chat driver.
    None,
}

/// A process PurePoint runs beside one chat agent, such as the
/// `opencode serve` sidecar behind OpenCode's undo, rename and MCP sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CompanionHealth {
    pub agent_id: String,
    /// The agent's key in the config.
    pub agent: String,
    /// What runs, e.g. `opencode serve`.
    pub kind: String,
    /// The worktree it serves.
    pub directory: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub port: Option<u16>,
    /// Whether it listens only on this machine's loopback address.
    pub loopback: bool,
    /// When the chat's session info was last re-read from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub last_refresh_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last_error: Option<String>,
}

/// What a quick, passive look at one agent's program found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentHealth {
    /// The agent's key in the config.
    pub agent: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub version: Option<String>,
    /// Absent when the agent offers no quick way to tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub signed_in: Option<bool>,
    pub chat: ChatSupport,
    /// The version this agent's chat mode was last run against, when the
    /// installed one is older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub tested_version: Option<String>,
    /// Why the default launch falls back to a terminal, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub chat_fallback_reason: Option<String>,
}

/// One `unknown` run [`super::Request::RecoverRun`] looked at (C12): what the
/// sweep found (`confirmed` gone or `uncertain`, with why), and where it left
/// the run (`interrupted`, released; or still `unknown`, holding capacity).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveredRun {
    pub run_id: String,
    pub sweep: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub detail: Option<String>,
    pub lifecycle: String,
}

/// One machine's snapshot of its own resources (MESH-LOAD.1): what an
/// agent reads to choose a machine for work (`pu status --json`,
/// then `pu spawn --at`). Facts about the machine, never about a project:
/// no project roots. Answered by `Request::MachineStats`, and every 3 s on
/// `Request::SubscribeMachineStats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MachineStats {
    /// Logical CPUs.
    pub cpu_count: u32,
    /// The 1-minute load average: runnable work in CPUs, so `load_1m /
    /// cpu_count` near 1 is a busy machine. Windows has no load average:
    /// there it is the CPU busy fraction over a short window (about 200 ms)
    /// times `cpu_count`, which means the same at a glance.
    pub load_1m: f64,
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
    /// Free and total space on the volume that holds worktrees
    /// (`~/.pu/worktrees`); both 0 when it can't be read.
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    /// Agents this daemon is running now (Home sessions included).
    pub agents_running: u32,
    /// What restarting the daemon does to those agents: this many can be
    /// resumed afterwards (chats, and terminal agents with a session to go
    /// back to), and [`Self::agents_ending`] end for good. The two add up to
    /// `agents_running`. Absent from a daemon too old to say, and while a
    /// project there can't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agents_resumable: Option<u32>,
    /// Plain terminals, and agents with no session to go back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub agents_ending: Option<u32>,
    /// Heavy builds holding this machine's lock (`scripts/heavy-build.sh`,
    /// `~/.pu/heavy-build.lock`): 0 or 1, since one runs per host.
    pub heavy_builds_running: u32,
    /// `Some(true)` running on battery, `Some(false)` on mains power,
    /// absent when the machine has no battery or it can't be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub on_battery: Option<bool>,
    /// The built-in agent CLIs, then the other known ones that are installed.
    pub agent_clis: Vec<AgentCli>,
    /// The machine's operating system: `macos`, `linux` or `windows`.
    /// Absent from a daemon too old to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub os: Option<String>,
    pub sampled_at: DateTime<Utc>,
}

/// One built-in agent CLI and whether it is on the PATH agents launch
/// with. Whether it is signed in is not reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentCli {
    /// The agent's key in the built-in catalog (`claude`, `codex`, …).
    pub name: String,
    pub installed: bool,
}

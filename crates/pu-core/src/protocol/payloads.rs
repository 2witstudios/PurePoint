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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerActionPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GatePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GatePayload {
    pub run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_exit: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerInfo {
    pub name: String,
    pub description: Option<String>,
    pub on: String,
    pub sequence: Vec<TriggerActionPayload>,
    pub variables: std::collections::HashMap<String, String>,
    pub scope: String,
}

impl From<crate::trigger_def::TriggerDef> for TriggerInfo {
    fn from(d: crate::trigger_def::TriggerDef) -> Self {
        let on = match &d.on {
            crate::trigger_def::TriggerEvent::AgentIdle => "agent_idle",
            crate::trigger_def::TriggerEvent::PreCommit => "pre_commit",
            crate::trigger_def::TriggerEvent::PrePush => "pre_push",
        };
        TriggerInfo {
            name: d.name,
            description: d.description,
            on: on.to_string(),
            sequence: d
                .sequence
                .into_iter()
                .map(TriggerActionPayload::from)
                .collect(),
            variables: d.variables,
            scope: d.scope,
        }
    }
}

impl From<crate::trigger_def::TriggerAction> for TriggerActionPayload {
    fn from(a: crate::trigger_def::TriggerAction) -> Self {
        TriggerActionPayload {
            inject: a.inject,
            gate: a.gate.map(GatePayload::from),
            max_retries: a.max_retries,
        }
    }
}

impl From<crate::trigger_def::GateDef> for GatePayload {
    fn from(g: crate::trigger_def::GateDef) -> Self {
        GatePayload {
            run: g.run,
            expect_exit: g.expect_exit,
        }
    }
}

impl From<TriggerActionPayload> for crate::trigger_def::TriggerAction {
    fn from(a: TriggerActionPayload) -> Self {
        crate::trigger_def::TriggerAction {
            inject: a.inject,
            gate: a.gate.map(crate::trigger_def::GateDef::from),
            max_retries: a.max_retries,
        }
    }
}

impl From<GatePayload> for crate::trigger_def::GateDef {
    fn from(g: GatePayload) -> Self {
        crate::trigger_def::GateDef {
            run: g.run,
            expect_exit: g.expect_exit,
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_seq_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_state: Option<crate::types::TriggerState>,
    /// The trigger stopped because its adapter could not prove eligibility or delivery.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub trigger_unsupported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::types::SpawnPlacement>,
    #[serde(default, skip_serializing_if = "crate::types::AgentMode::is_terminal")]
    pub mode: crate::types::AgentMode,
    /// Durable run and control state (C11); every field absent when unknown.
    #[serde(flatten, default)]
    pub run: AgentRunState,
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
/// agent reads to choose a machine for work (`pu status --mesh --json`,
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

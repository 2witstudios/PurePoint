use serde::{Deserialize, Serialize};

/// Which Git operation waits for a commit check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CommitCheckPhase {
    BeforeCommit,
    BeforePush,
}

/// A command that must pass before Git commits or pushes, as this machine
/// has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommitCheck {
    pub phase: CommitCheckPhase,
    /// Empty when the project's config names no command to turn on.
    pub command: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub timeout_secs: u64,
    pub enabled: bool,
    /// Why the check can't run. One that is on refuses the commit or push.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
}

/// Whether Git runs a project's commit checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum HooksState {
    Installed,
    /// `core.hooksPath` names the person's own hooks folder, left alone.
    CustomHooksPath,
    NotInstalled,
}

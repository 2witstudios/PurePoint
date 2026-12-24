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
    pub timeout_secs: u64,
    pub enabled: bool,
    /// Why the check can't run. One that is on refuses the commit or push.
    #[serde(default)]
    pub error: Option<String>,
}

/// Whether Git runs a project's commit checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CommitHooks {
    Installed,
    /// `core.hooksPath` names the person's own hooks folder, left alone.
    CustomHooksPath,
    NotInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommitChecks {
    /// `NotInstalled` is normal while no check is on.
    pub hooks: CommitHooks,
    pub checks: Vec<CommitCheck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_commit_checks_should_have_the_shape_the_apps_read() {
        let checks = CommitChecks {
            hooks: CommitHooks::CustomHooksPath,
            checks: vec![CommitCheck {
                phase: CommitCheckPhase::BeforePush,
                command: "make".into(),
                timeout_secs: 300,
                enabled: true,
                error: None,
            }],
        };
        let response = crate::protocol::Response::CommitChecks(checks);
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({
                "type": "commit_checks",
                "hooks": "custom_hooks_path",
                "checks": [{
                    "phase": "before_push",
                    "command": "make",
                    "timeout_secs": 300,
                    "enabled": true,
                    "error": null,
                }],
            })
        );
    }
}

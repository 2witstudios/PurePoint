use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::agent::AgentEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum WorktreeStatus {
    Active,
    Merging,
    Merged,
    Failed,
    Cleaned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub branch: String,
    pub base_branch: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub parent_worktree_id: Option<String>,
    pub status: WorktreeStatus,
    pub agents: IndexMap<String, AgentEntry>,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub merged_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AgentStatus, WorktreeStatus};
    use serde_json;

    #[test]
    fn given_worktree_status_should_round_trip_json() {
        let statuses = vec![
            WorktreeStatus::Active,
            WorktreeStatus::Merging,
            WorktreeStatus::Merged,
            WorktreeStatus::Failed,
            WorktreeStatus::Cleaned,
        ];
        for status in statuses {
            let json = serde_json::to_string(&status).unwrap();
            let parsed: WorktreeStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, status);
        }
    }

    #[test]
    fn given_worktree_entry_should_round_trip_json() {
        let mut agents = IndexMap::new();
        agents.insert(
            "ag-1".to_string(),
            AgentEntry {
                mode: Default::default(),
                id: "ag-1".into(),
                name: "claude".into(),
                naming: None,
                agent_type: "claude".into(),
                status: AgentStatus::Running,
                prompt: Some("test".into()),
                started_at: chrono::Utc::now(),
                completed_at: None,
                exit_code: None,
                error: None,
                pid: None,
                session_id: None,
                suspended_at: None,
                suspended: false,
                command: None,
                plan_mode: false,
                trigger_seq_index: None,
                trigger_state: None,
                trigger_total: None,
                gate_attempts: None,
                trigger_checkpoint: None,
                no_trigger: false,
                trigger_name: None,
                signal: None,
                bare_launch: false,
                has_chat_launch_args: false,
                placement: None,
                launched_by: Default::default(),
            },
        );
        let entry = WorktreeEntry {
            id: "wt-abc".into(),
            name: "fix-auth".into(),
            path: "/tmp/wt".into(),
            branch: "pu/fix-auth".into(),
            base_branch: Some("main".into()),
            parent_worktree_id: None,
            status: WorktreeStatus::Active,
            agents,
            created_at: chrono::Utc::now(),
            merged_at: None,
            error: None,
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: WorktreeEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.id, "wt-abc");
        assert_eq!(parsed.branch, "pu/fix-auth");
        assert!(parsed.agents.contains_key("ag-1"));
        assert!(parsed.error.is_none());
    }

    #[test]
    fn given_worktree_entry_with_error_should_round_trip_json() {
        let entry = WorktreeEntry {
            id: "wt-failed".into(),
            name: "stuck".into(),
            path: "/tmp/wt-failed".into(),
            branch: "pu/stuck".into(),
            base_branch: Some("main".into()),
            parent_worktree_id: None,
            status: WorktreeStatus::Failed,
            agents: IndexMap::new(),
            created_at: chrono::Utc::now(),
            merged_at: None,
            error: Some("git worktree remove failed: permission denied".into()),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: WorktreeEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.status, WorktreeStatus::Failed);
        assert_eq!(
            parsed.error.as_deref(),
            Some("git worktree remove failed: permission denied")
        );
    }
}

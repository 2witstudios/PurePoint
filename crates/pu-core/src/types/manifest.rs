use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use super::agent::AgentEntry;
use super::worktree::WorktreeEntry;

pub const WORKTREE_MANIFEST_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: u32,
    pub project_root: String,
    #[serde(rename = "worktreesById", deserialize_with = "deserialize_worktrees")]
    pub worktrees: IndexMap<String, WorktreeEntry>,
    #[serde(default)]
    pub agents: IndexMap<String, AgentEntry>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Manifest {
    pub fn new(project_root: String) -> Self {
        let now = Utc::now();
        Self {
            version: WORKTREE_MANIFEST_VERSION,
            project_root,
            worktrees: IndexMap::new(),
            agents: IndexMap::new(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn validate_worktrees(&self) -> Result<(), crate::error::PuError> {
        use crate::error::PuError;

        if self.version != WORKTREE_MANIFEST_VERSION {
            return Err(PuError::InvalidArgument(format!(
                "unsupported manifest version {}",
                self.version
            )));
        }
        let mut checked = HashSet::new();
        for (id, entry) in &self.worktrees {
            if entry.id != *id {
                return Err(PuError::InvalidArgument(format!(
                    "worktree key {id} does not match its id {}",
                    entry.id
                )));
            }
            let mut path = HashSet::new();
            let mut current = Some(id.as_str());
            while let Some(id) = current {
                if checked.contains(id) {
                    break;
                }
                if !path.insert(id) {
                    return Err(PuError::InvalidArgument(format!(
                        "worktree parent cycle includes {id}"
                    )));
                }
                let worktree = self.worktrees.get(id).ok_or_else(|| {
                    PuError::InvalidArgument(format!("unknown parent worktree {id}"))
                })?;
                current = worktree.parent_worktree_id.as_deref();
            }
            checked.extend(path);
        }
        Ok(())
    }

    pub fn find_agent(&self, agent_id: &str) -> Option<AgentLocation<'_>> {
        if let Some(agent) = self.agents.get(agent_id) {
            return Some(AgentLocation::Root(agent));
        }
        for wt in self.worktrees.values() {
            if let Some(agent) = wt.agents.get(agent_id) {
                return Some(AgentLocation::Worktree {
                    worktree: wt,
                    agent,
                });
            }
        }
        None
    }

    pub fn all_agents(&self) -> Vec<&AgentEntry> {
        let mut agents: Vec<&AgentEntry> = self.agents.values().collect();
        for wt in self.worktrees.values() {
            agents.extend(wt.agents.values());
        }
        agents
    }

    pub fn find_agent_mut(&mut self, id: &str) -> Option<&mut AgentEntry> {
        if let Some(agent) = self.agents.get_mut(id) {
            return Some(agent);
        }
        for wt in self.worktrees.values_mut() {
            if let Some(agent) = wt.agents.get_mut(id) {
                return Some(agent);
            }
        }
        None
    }
}

fn deserialize_worktrees<'de, D>(
    deserializer: D,
) -> Result<IndexMap<String, WorktreeEntry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PersistedWorktree {
        #[serde(deserialize_with = "Option::deserialize")]
        parent_worktree_id: Option<String>,
        #[serde(flatten)]
        entry: WorktreeEntry,
    }

    Ok(
        IndexMap::<String, PersistedWorktree>::deserialize(deserializer)?
            .into_iter()
            .map(|(id, worktree)| {
                let mut entry = worktree.entry;
                entry.parent_worktree_id = worktree.parent_worktree_id;
                (id, entry)
            })
            .collect(),
    )
}

pub enum AgentLocation<'a> {
    Root(&'a AgentEntry),
    Worktree {
        worktree: &'a WorktreeEntry,
        agent: &'a AgentEntry,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AgentStatus, WorktreeStatus};
    use indexmap::IndexMap;

    #[test]
    fn given_new_manifest_should_have_version_2_and_empty_collections() {
        let m = Manifest::new("/test".into());
        assert_eq!(m.version, WORKTREE_MANIFEST_VERSION);
        assert!(m.worktrees.is_empty());
        assert!(m.agents.is_empty());
        assert_eq!(m.project_root, "/test");
    }

    #[test]
    fn given_manifest_with_root_agent_should_find_by_id() {
        let mut m = Manifest::new("/test".into());
        m.agents.insert(
            "ag-1".into(),
            AgentEntry {
                mode: Default::default(),
                id: "ag-1".into(),
                name: "claude".into(),
                naming: None,
                agent_type: "claude".into(),
                status: AgentStatus::Running,
                prompt: None,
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
        assert!(matches!(m.find_agent("ag-1"), Some(AgentLocation::Root(_))));
        assert!(m.find_agent("ag-999").is_none());
    }

    #[test]
    fn given_manifest_with_worktree_agent_should_find_by_id() {
        let mut m = Manifest::new("/test".into());
        let mut agents = IndexMap::new();
        agents.insert(
            "ag-2".to_string(),
            AgentEntry {
                mode: Default::default(),
                id: "ag-2".into(),
                name: "claude".into(),
                naming: None,
                agent_type: "claude".into(),
                status: AgentStatus::Running,
                prompt: None,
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
        m.worktrees.insert(
            "wt-1".into(),
            WorktreeEntry {
                id: "wt-1".into(),
                name: "test".into(),
                path: "/tmp".into(),
                branch: "pu/test".into(),
                base_branch: None,
                parent_worktree_id: None,
                status: WorktreeStatus::Active,
                agents,
                created_at: chrono::Utc::now(),
                merged_at: None,
                error: None,
            },
        );
        assert!(matches!(
            m.find_agent("ag-2"),
            Some(AgentLocation::Worktree { .. })
        ));
    }

    #[test]
    fn given_manifest_with_mixed_agents_should_return_all() {
        let mut m = Manifest::new("/test".into());
        let now = chrono::Utc::now();
        let make_agent = |id: &str| AgentEntry {
            mode: Default::default(),
            id: id.into(),
            name: "claude".into(),
            naming: None,
            agent_type: "claude".into(),
            status: AgentStatus::Running,
            prompt: None,
            started_at: now,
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
        };
        m.agents.insert("ag-root".into(), make_agent("ag-root"));
        let mut wt_agents = IndexMap::new();
        wt_agents.insert("ag-wt".to_string(), make_agent("ag-wt"));
        m.worktrees.insert(
            "wt-1".into(),
            WorktreeEntry {
                id: "wt-1".into(),
                name: "test".into(),
                path: "/tmp".into(),
                branch: "pu/test".into(),
                base_branch: None,
                parent_worktree_id: None,
                status: WorktreeStatus::Active,
                agents: wt_agents,
                created_at: now,
                merged_at: None,
                error: None,
            },
        );
        let all = m.all_agents();
        assert_eq!(all.len(), 2);
    }
}

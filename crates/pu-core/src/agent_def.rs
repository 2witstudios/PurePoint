use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::definition_file::{self, DefinitionFile};
use crate::paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDef {
    pub name: String,
    #[serde(default = "crate::serde_defaults::default_agent_type")]
    pub agent_type: String,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub inline_prompt: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// "local" or "global" — set at load time
    #[serde(skip)]
    pub scope: String,
    #[serde(default = "crate::serde_defaults::default_true")]
    pub available_in_command_dialog: bool,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The role its agents start in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl DefinitionFile for AgentDef {
    const EXTENSION: &'static str = "yaml";

    fn parse(content: &str, _file_name: &str, scope: &str) -> Result<Self, String> {
        let def = serde_yaml_ng::from_str::<Self>(content).map_err(|error| error.to_string())?;
        Ok(Self {
            scope: scope.to_owned(),
            ..def
        })
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// Scan both local and global agent definition directories. Local defs take priority.
pub fn list_agent_defs(project_root: &Path) -> Vec<AgentDef> {
    let mut seen = HashMap::new();
    let mut result = Vec::new();

    // Local first
    if let Some(local_dir) = paths::of_project(project_root, paths::agents_dir) {
        for def in definition_file::list::<AgentDef>(&local_dir, "local") {
            seen.insert(def.name.clone(), result.len());
            result.push(def);
        }
    }

    // Global second (skip duplicates)
    if let Ok(global_dir) = paths::global_agents_dir()
        && global_dir.is_dir()
    {
        for def in definition_file::list::<AgentDef>(&global_dir, "global") {
            if !seen.contains_key(&def.name) {
                result.push(def);
            }
        }
    }

    result
}

/// The role that the definition `name` in `dir` has now.
pub fn saved_role(dir: &Path, name: &str) -> Option<String> {
    definition_file::find::<AgentDef>(dir, name, "")?.role
}

/// Find an agent definition by name. Checks local first, then global.
pub fn find_agent_def(project_root: &Path, name: &str) -> Option<AgentDef> {
    find_agent_def_in(project_root, name, None)
}

/// As [`find_agent_def`], or only the one kept in `scope`: `local` or `global`.
pub fn find_agent_def_in(project_root: &Path, name: &str, scope: Option<&str>) -> Option<AgentDef> {
    let global = paths::global_agents_dir().ok();
    let local = paths::of_project(project_root, paths::agents_dir);
    definition_file::find_in(local.as_deref(), global.as_deref(), name, scope)
}

/// Save an agent definition as a YAML file. Creates the directory if needed.
pub fn save_agent_def(dir: &Path, def: &AgentDef) -> Result<(), std::io::Error> {
    let yaml = serde_yaml_ng::to_string(def).map_err(std::io::Error::other)?;
    definition_file::save::<AgentDef>(dir, &def.name, &yaml)
}

/// Delete an agent definition's file. Returns true if there was one.
pub fn delete_agent_def(dir: &Path, name: &str) -> Result<bool, std::io::Error> {
    definition_file::delete::<AgentDef>(dir, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn isolate_home(tmp: &TempDir) {
        paths::set_home_override(Some(tmp.path().to_path_buf()));
    }

    #[test]
    fn given_agent_def_yaml_should_deserialize() {
        let yaml = "name: reviewer\nagent_type: claude\ntags:\n  - review\n  - code\n";
        let def: AgentDef = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(def.name, "reviewer");
        assert_eq!(def.agent_type, "claude");
        assert_eq!(def.tags, vec!["review", "code"]);
        assert!(def.available_in_command_dialog);
        assert_eq!(def.scope, ""); // skip_deserializing
    }

    #[test]
    fn given_minimal_yaml_should_use_defaults() {
        let yaml = "name: basic\n";
        let def: AgentDef = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(def.agent_type, "claude");
        assert!(def.template.is_none());
        assert!(def.inline_prompt.is_none());
        assert!(def.tags.is_empty());
        assert!(def.available_in_command_dialog);
        assert!(def.icon.is_none());
    }

    #[test]
    fn given_local_and_global_agent_defs_should_list_local_first() {
        let tmp = TempDir::new().unwrap();
        isolate_home(&tmp);
        let root = tmp.path();
        let local_dir = paths::agents_dir(root);
        std::fs::create_dir_all(&local_dir).unwrap();
        std::fs::write(
            local_dir.join("reviewer.yaml"),
            "name: reviewer\nagent_type: claude\n",
        )
        .unwrap();
        std::fs::write(
            local_dir.join("builder.yaml"),
            "name: builder\nagent_type: codex\n",
        )
        .unwrap();

        let defs = list_agent_defs(root);
        assert_eq!(defs.len(), 2);
        // Sorted alphabetically
        assert_eq!(defs[0].name, "builder");
        assert_eq!(defs[1].name, "reviewer");
        assert_eq!(defs[0].scope, "local");
    }

    #[test]
    fn given_agent_def_name_should_find_by_name() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let local_dir = paths::agents_dir(root);
        std::fs::create_dir_all(&local_dir).unwrap();
        std::fs::write(
            local_dir.join("reviewer.yaml"),
            "name: reviewer\nagent_type: claude\n",
        )
        .unwrap();

        let def = find_agent_def(root, "reviewer");
        assert!(def.is_some());
        assert_eq!(def.unwrap().name, "reviewer");
    }

    #[test]
    fn given_no_agent_defs_should_return_empty_list() {
        let tmp = TempDir::new().unwrap();
        isolate_home(&tmp);
        let defs = list_agent_defs(tmp.path());
        assert!(defs.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn given_a_link_named_like_an_agent_should_save_and_leave_its_target() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("target");
        std::fs::write(&target, "kept").unwrap();
        let dir = tmp.path().join("defs");
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&target, dir.join("mine.yaml")).unwrap();
        let def: AgentDef = serde_yaml_ng::from_str("name: mine\n").unwrap();

        save_agent_def(&dir, &def).unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        let saved = std::fs::read_to_string(dir.join("mine.yaml")).unwrap();
        assert!(saved.contains("mine"), "{saved}");
    }

    #[test]
    fn given_agent_def_should_save_and_load() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("agents");
        let def = AgentDef {
            name: "tester".to_string(),
            agent_type: "claude".to_string(),
            template: Some("test-template".to_string()),
            inline_prompt: None,
            tags: vec!["test".to_string()],
            scope: "local".to_string(),
            available_in_command_dialog: true,
            icon: None,
            command: None,
            role: None,
        };

        save_agent_def(&dir, &def).unwrap();

        let path = dir.join("tester.yaml");
        assert!(path.is_file());

        let content = std::fs::read_to_string(&path).unwrap();
        let loaded: AgentDef = serde_yaml_ng::from_str(&content).unwrap();
        assert_eq!(loaded.name, "tester");
        assert_eq!(loaded.template, Some("test-template".to_string()));
        assert_eq!(loaded.tags, vec!["test"]);
    }

    #[test]
    fn given_existing_agent_def_should_delete_and_return_true() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("agents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("reviewer.yaml"), "name: reviewer\n").unwrap();

        let deleted = delete_agent_def(&dir, "reviewer").unwrap();
        assert!(deleted);
        assert!(!dir.join("reviewer.yaml").exists());
    }

    #[test]
    fn given_nonexistent_agent_def_should_return_false() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("agents");
        std::fs::create_dir_all(&dir).unwrap();

        let deleted = delete_agent_def(&dir, "nonexistent").unwrap();
        assert!(!deleted);
    }

    #[test]
    fn given_duplicate_name_in_local_and_global_should_prefer_local() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        // Create local agent def
        let local_dir = paths::agents_dir(root);
        std::fs::create_dir_all(&local_dir).unwrap();
        std::fs::write(
            local_dir.join("reviewer.yaml"),
            "name: reviewer\nagent_type: claude\n",
        )
        .unwrap();

        // find_agent_def checks local first
        let def = find_agent_def(root, "reviewer").unwrap();
        assert_eq!(def.scope, "local");
    }

    #[test]
    fn given_agent_def_with_command_should_deserialize() {
        let yaml = "name: dev-server\nagent_type: terminal\ncommand: \"npm run dev\"\n";
        let def: AgentDef = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(def.name, "dev-server");
        assert_eq!(def.agent_type, "terminal");
        assert_eq!(def.command, Some("npm run dev".to_string()));
    }

    #[test]
    fn given_agent_def_without_command_should_default_to_none() {
        let yaml = "name: basic\n";
        let def: AgentDef = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(def.command.is_none());
    }

    #[test]
    fn given_agent_def_with_command_should_round_trip_yaml() {
        let def = AgentDef {
            name: "test".to_string(),
            agent_type: "terminal".to_string(),
            template: None,
            inline_prompt: None,
            tags: vec![],
            scope: "local".to_string(),
            available_in_command_dialog: true,
            icon: None,
            command: Some("cargo test".to_string()),
            role: None,
        };
        let yaml = serde_yaml_ng::to_string(&def).unwrap();
        assert!(yaml.contains("command: cargo test"));
        let loaded: AgentDef = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(loaded.command, Some("cargo test".to_string()));
    }

    #[test]
    fn given_path_traversal_name_should_return_none() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let local_dir = paths::agents_dir(root);
        std::fs::create_dir_all(&local_dir).unwrap();
        std::fs::write(local_dir.join("legit.yaml"), "name: legit\n").unwrap();

        // Path traversal attempts should return None
        assert!(find_agent_def(root, "../../etc/passwd").is_none());
        assert!(find_agent_def(root, "../evil").is_none());
        assert!(find_agent_def(root, "foo/bar").is_none());
        assert!(find_agent_def(root, ".hidden").is_none());
    }

    #[test]
    fn given_a_file_with_another_name_should_save_and_delete_the_definition_in_it() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let file = dir.join("old.yaml");
        std::fs::write(&file, "name: renamed\n").unwrap();

        let mut def: AgentDef = serde_yaml_ng::from_str("name: renamed\n").unwrap();
        def.agent_type = "codex".into();
        save_agent_def(dir, &def).unwrap();
        assert!(!dir.join("renamed.yaml").exists());
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("agent_type: codex"), "{saved}");

        assert!(delete_agent_def(dir, "renamed").unwrap());
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn given_a_file_that_cannot_be_read_as_one_should_still_delete_it() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("broken.yaml"), "name: [").unwrap();
        assert!(delete_agent_def(tmp.path(), "broken").unwrap());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}

use std::path::{Path, PathBuf};

use pu_core::conversation::DriverKind;

use super::Engine;

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceContext {
    project: String,
    id: String,
    name: String,
    worktree: Option<String>,
    cwd: String,
    browser: bool,
    machine_home: bool,
}

impl Engine {
    pub(super) fn workspace_context(
        &self,
        project: &str,
        id: &str,
        name: &str,
        worktree: Option<&str>,
        cwd: &str,
    ) -> WorkspaceContext {
        WorkspaceContext {
            project: project.into(),
            id: id.into(),
            name: name.into(),
            worktree: worktree.map(str::to_owned),
            cwd: cwd.into(),
            browser: !self.is_machine_home(project) && self.browsers.available(),
            machine_home: self.is_machine_home(project),
        }
    }
}

impl WorkspaceContext {
    fn path(&self) -> PathBuf {
        pu_core::paths::pu_dir(Path::new(&self.project))
            .join("agent-context")
            .join(format!("{}.md", self.id))
    }

    pub(crate) fn set_env(&self, env: &mut Vec<(String, String)>) {
        let identity = [
            ("PU_AGENT_ID", self.id.clone()),
            ("PU_PROJECT_ROOT", self.project.clone()),
            ("PU_AGENT_CONTEXT", self.path().display().to_string()),
        ];
        env.retain(|(key, _)| {
            !identity
                .iter()
                .any(|(name, _)| key.eq_ignore_ascii_case(name))
        });
        env.extend(identity.map(|(key, value)| (key.to_owned(), value)));
    }

    fn render(&self) -> String {
        if self.machine_home {
            return format!(
                "# PurePoint workspace context\n\nYou are {:?} ({:?}), a machine Home agent working in {:?}.\n\n\
                - Use `pu --home status --agent {} --json` for your current name and exact identity.\n\
                - Use `pu --home status` to list Home sessions. `pu read <agent-id>` reads an agent’s conversation.\n\
                - `PU_AGENT_ID` is your own ID. Avoid targeting it with lifecycle commands.\n",
                self.name, self.id, self.cwd, self.id,
            );
        }
        // Quote display data so embedded newlines cannot introduce instructions.
        let role = match &self.worktree {
            Some(id) => format!("worktree agent in {id:?} at {:?}", self.cwd),
            None => "project-root agent".to_owned(),
        };
        let mut note = format!(
            "# PurePoint workspace context\n\nYou are {:?} ({:?}), a {role}.\nProject on this host: {:?}.\n\n\
            - `pu --project <project-root> status --agent {} --json` is your exact self lookup. Use its current name if you are renamed. `PU_AGENT_ID` is your own ID.\n\
            - `pu status` lists agents in your project. `pu read <agent-id>` reads an agent’s conversation. `pu send <agent-id> \"message\"` sends a message to that agent.\n\
            - Use the value of `PU_PROJECT_ROOT` for `<project-root>`. Quote the path when routing explicitly.\n\
            - Avoid targeting your own ID with lifecycle commands. Read this note at the path in `PU_AGENT_CONTEXT`.\n",
            self.name, self.id, self.project, self.id,
        );
        if self.browser {
            note.push_str("- Project browser: `pu browser open <url>`, `pu browser tabs`, then `pu browser --tab <tab-id> snapshot`. Use the snapshot refs with `click` or `type` and refresh the snapshot after the page changes.\n");
        }
        note.push_str("- If your adapter lists the PurePoint `pu` skill or `/pu` slash command (Claude plugin: `/pu:pu`), open it in the adapter’s skill/command picker for the CLI reference.");
        if self.worktree.is_none() {
            note.push_str(" If assigned as Point Guard, look there for `/orchestrate` (Claude plugin: `/pu:orchestrate`).");
        }
        note.push_str(" These are adapter entries. Run CLI commands in the shell.\n");
        note
    }

    async fn publish(&self, note: &str) -> std::io::Result<()> {
        if !self.id.starts_with("ag-") || !crate::read_source::valid_session_id(&self.id) {
            return Err(std::io::Error::other("invalid managed agent ID"));
        }
        let path = self.path();
        let bytes = note.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            let dir = path.parent().expect("context directory");
            // Never chmod or populate a user-supplied link at the context path.
            match pu_core::private_fs::create_new_private_dir(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !dir.symlink_metadata()?.file_type().is_dir() {
                        return Err(error);
                    }
                    pu_core::private_fs::check_private(dir)?;
                }
                Err(error) => return Err(error),
            }
            pu_core::private_fs::write_private_file(&path, &bytes)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub(crate) async fn write(&self) -> Option<String> {
        let note = self.render();
        match self.publish(&note).await {
            Ok(()) => Some(note),
            Err(error) => {
                tracing::warn!(agent_id = %self.id, %error, "could not publish workspace context");
                None
            }
        }
    }

    /// Re-resolve from the owner manifest when opening a new chat process.
    /// On initial spawn, the launch identity may precede manifest publication.
    pub(crate) async fn refresh(&self) -> Option<String> {
        let mut context = self.clone();
        let project = self.project.clone();
        let id = self.id.clone();
        if let Ok(Some(name)) = tokio::task::spawn_blocking(move || {
            let manifest = pu_core::manifest::read_manifest(Path::new(&project)).ok()?;
            Some(match manifest.find_agent(&id)? {
                pu_core::types::AgentLocation::Root(agent)
                | pu_core::types::AgentLocation::Worktree { agent, .. } => agent.name.clone(),
            })
        })
        .await
        {
            context.name = name;
        }
        context.write().await
    }

    pub(crate) fn claude_args(&self, args: &[String], resume_version: Option<&str>) -> Vec<String> {
        if args.iter().any(|arg| {
            matches!(
                arg.split('=').next().unwrap_or_default(),
                "--append-system-prompt" | "--append-system-prompt-file"
            )
        }) {
            return Vec::new();
        }
        let mut flags = vec![
            "--append-system-prompt-file".into(),
            self.path().display().to_string(),
        ];
        // Newer Claude versions can use current instructions on resume even
        // when the underlying conversation recorded an earlier system prompt.
        if resume_version
            .and_then(pu_core::conversation::version_parts)
            .is_some_and(|version| version.as_slice() >= &[2, 1, 257])
            && !args
                .iter()
                .any(|arg| arg.split('=').next() == Some("--system-prompt-snapshot"))
        {
            flags.extend(["--system-prompt-snapshot".into(), "off".into()]);
        }
        flags
    }

    pub(super) async fn terminal_args(
        &self,
        agent_type: &str,
        command: &str,
        args: &[String],
        resume_version: Option<&str>,
    ) -> Vec<String> {
        let Some(note) = self.write().await else {
            return Vec::new();
        };
        // Wrapper and arbitrary terminal commands have no inferred flag contract.
        if Path::new(command).file_stem() != Some(std::ffi::OsStr::new(agent_type)) {
            return Vec::new();
        }
        match DriverKind::for_agent(agent_type) {
            Some(DriverKind::Claude) => self.claude_args(args, resume_version),
            Some(DriverKind::Codex)
                if !args
                    .iter()
                    .any(|arg| arg.contains("developer_instructions")) =>
            {
                // TOML basic strings and JSON strings share the escapes used here.
                vec![
                    "-c".into(),
                    format!("developer_instructions={}", serde_json::json!(note)),
                ]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn given_concurrent_agents_should_publish_separate_identity_and_project_context() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("remote project");
        let work = project.join(".pu/worktrees/wt-feature");
        std::fs::create_dir_all(&work).unwrap();
        let mut first = WorkspaceContext {
            project: project.display().to_string(),
            id: "ag-first".into(),
            name: "River".into(),
            worktree: Some("wt-feature".into()),
            cwd: work.display().to_string(),
            browser: true,
            machine_home: false,
        };
        let second = WorkspaceContext {
            id: "ag-second".into(),
            name: "Guard".into(),
            worktree: None,
            cwd: first.project.clone(),
            browser: false,
            machine_home: false,
            ..first.clone()
        };
        let (note, guard) = tokio::join!(first.write(), second.write());
        let note = note.unwrap();
        let guard = guard.unwrap();
        assert_eq!(std::fs::read_to_string(first.path()).unwrap(), note);
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), guard);
        assert!(note.contains("You are \"River\" (\"ag-first\")"));
        assert!(note.contains("worktree agent in \"wt-feature\""));
        assert!(note.contains("pu browser"));
        assert!(!note.contains("/orchestrate"));
        assert!(guard.contains("You are \"Guard\" (\"ag-second\")"));
        assert!(guard.contains("project-root agent"));
        assert!(guard.contains("/orchestrate"));
        assert!(!guard.contains("pu browser"));

        let mut env = vec![
            ("PU_AGENT_ID".into(), second.id.clone()),
            ("PU_PROJECT_ROOT".into(), "/unrelated/project".into()),
        ];
        first.set_env(&mut env);
        assert_eq!(
            env,
            [
                ("PU_AGENT_ID".into(), first.id.clone()),
                ("PU_PROJECT_ROOT".into(), first.project.clone()),
                (
                    "PU_AGENT_CONTEXT".into(),
                    first.path().display().to_string()
                ),
            ]
        );
        first.name = "River Renamed".into();
        let flags = first
            .terminal_args("claude", "claude", &[], Some("2.1.334"))
            .await;
        assert_eq!(
            flags,
            [
                "--append-system-prompt-file",
                &first.path().display().to_string(),
                "--system-prompt-snapshot",
                "off",
            ]
        );
        assert!(
            std::fs::read_to_string(&flags[1])
                .unwrap()
                .contains("River Renamed")
        );
        assert_eq!(std::fs::read_to_string(second.path()).unwrap(), guard);

        let replacement = WorkspaceContext {
            id: "ag-replacement".into(),
            ..first
        };
        let args = replacement.terminal_args("codex", "codex", &[], None).await;
        assert_eq!(args[0], "-c");
        let serialized = args[1].strip_prefix("developer_instructions=").unwrap();
        let delivered: String = serde_json::from_str(serialized).unwrap();
        assert_eq!(
            std::fs::read_to_string(replacement.path()).unwrap(),
            delivered
        );
        assert!(delivered.contains("You are \"River Renamed\" (\"ag-replacement\")"));
        assert!(!delivered.contains("ag-first"));
        assert!(
            replacement
                .terminal_args("codex", "custom-wrapper", &[], None)
                .await
                .is_empty()
        );
    }
}

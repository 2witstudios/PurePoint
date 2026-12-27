use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pu_core::conversation::DriverKind;
use pu_core::roles::Access;

use super::Engine;
use crate::agent_tools::{InTerminal, Terminal};
use crate::callers::Callers;

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceContext {
    project: String,
    id: String,
    name: String,
    worktree: Option<String>,
    cwd: String,
    browser: bool,
    simulator: bool,
    machine_home: bool,
    /// Whether the process about to start was given PurePoint's tools. `None`
    /// for one that runs already, when the note is written for a new name:
    /// [`Self::callers`] knows. Shared by clones.
    tools: Arc<Mutex<Option<bool>>>,
    callers: Arc<Callers>,
    access: Arc<Access>,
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
            simulator: !self.is_machine_home(project) && self.sims.available(),
            machine_home: self.is_machine_home(project),
            tools: Arc::default(),
            callers: Arc::clone(&self.callers),
            access: self.roles().of(id, None, &[]).unwrap_or_default(),
        }
    }

    /// The version of an agent about to start in a terminal, where how it is
    /// started depends on that.
    pub(super) async fn terminal_version(
        &self,
        agent_type: &str,
        agent_cfg: &pu_core::types::AgentConfig,
        cwd: &str,
    ) -> Option<String> {
        match agent_type {
            "pi" | "opencode" => self.agent_health(agent_type, agent_cfg, cwd).await.version,
            _ => None,
        }
    }

    /// PurePoint's tools for an agent about to start in a terminal, if it can
    /// have them. The note that is written next says which it was.
    pub(super) async fn terminal_tools(
        &self,
        context: &WorkspaceContext,
        agent_type: &str,
        command: &str,
        args: &[String],
        version: Option<&str>,
        env: &mut Vec<(String, String)>,
    ) -> Option<InTerminal> {
        let given = match &self.agent_tools {
            Some(tools) => {
                let terminal = Terminal {
                    agent_type,
                    command,
                    args,
                    version,
                    agent_id: &context.id,
                    project: context.tools_project(),
                    cwd: &context.cwd,
                    env,
                };
                tools
                    .for_terminal(terminal)
                    .await
                    .unwrap_or_else(|reason| {
                        tracing::warn!(agent = %context.id, %reason, "a terminal agent has no PurePoint tools");
                        None
                    })
            }
            None => None,
        };
        context.set_tools(given.is_some());
        if let Some((name, value)) = given.as_ref().and_then(|given| given.env.clone()) {
            env.retain(|(key, _)| *key != name);
            env.push((name, value));
        }
        given
    }
}

impl WorkspaceContext {
    /// For an agent whose role isn't kept yet.
    pub(super) fn with_access(mut self, access: Arc<Access>) -> Self {
        self.access = access;
        self
    }

    /// What its role keeps it from, so that it needn't find out by trying.
    fn role(&self) -> String {
        let Some(role) = self.access.name() else {
            return String::new();
        };
        let list = |items: Vec<String>| match items.is_empty() {
            true => "none".to_owned(),
            false => items.join(", "),
        };
        let permissions = self.access.permissions.iter().map(|p| format!("`{p}`"));
        let mut note = format!(
            "- Your role is `{role}`. In PurePoint you have only these permissions: {}. What you may not do is refused: don't look for a way around it, ask whoever started you.\n",
            list(permissions.collect()),
        );
        if self.access.is_confined() {
            for confine in &self.access.confines {
                let commands = confine.commands.iter().map(ToString::to_string).collect();
                note.push_str(&format!(
                    "- Your shell runs only commands that begin with these, without variables, substitution or writing to files: {}. Read and search files with your own tools.\n",
                    list(commands),
                ));
            }
            note.push_str("- The project's own instructions, skills and settings are not loaded for you. Before you start, read `CLAUDE.md` or `AGENTS.md` in your folder, if there is one.\n");
        }
        note
    }

    pub(crate) fn path(&self) -> PathBuf {
        pu_core::paths::pu_dir(Path::new(&self.project))
            .join("agent-context")
            .join(format!("{}.md", self.id))
    }

    /// Teach the tools instead of the commands that do the same, from the
    /// next time the note is written.
    pub(crate) fn set_tools(&self, has_tools: bool) {
        *self.tools.lock().unwrap() = Some(has_tools);
    }

    fn has_tools(&self) -> bool {
        let given = *self.tools.lock().unwrap();
        given.unwrap_or_else(|| self.callers.has_tools(&self.id))
    }

    /// The project the agent's tools work in unless told otherwise: none for
    /// machine Home, which is no project.
    pub(crate) fn tools_project(&self) -> &str {
        if self.machine_home { "" } else { &self.project }
    }

    pub(crate) fn set_env(&self, env: &mut Vec<(String, String)>) {
        let identity = [
            ("PU_AGENT_ID", self.id.clone()),
            ("PU_PROJECT_ROOT", self.project.clone()),
            ("PU_AGENT_CONTEXT", self.path().display().to_string()),
        ];
        // What another launch was given says nothing about this one.
        env.retain(|(key, _)| {
            !key.eq_ignore_ascii_case(pu_core::config::CREDENTIAL_ENV)
                && !identity
                    .iter()
                    .any(|(name, _)| key.eq_ignore_ascii_case(name))
        });
        env.extend(identity.map(|(key, value)| (key.to_owned(), value)));
    }

    fn render(&self) -> String {
        let tools = self.has_tools();
        if self.machine_home {
            let mut note = format!(
                "# PurePoint workspace context\n\nYou are {:?} ({:?}), a machine Home agent working in {:?}.\n\n\
                - Use `pu --home status --agent {} --json` for your current name and exact identity.\n\
                - Use `pu --home status` to list Home sessions. `pu read <agent-id>` reads an agent’s conversation.\n\
                - `PU_AGENT_ID` is your own ID. Avoid targeting it with lifecycle commands.\n",
                self.name, self.id, self.cwd, self.id,
            );
            if tools {
                note.push_str(HOME_TOOLS);
            }
            return note;
        }
        // Quote display data so embedded newlines cannot introduce instructions.
        let role = match &self.worktree {
            Some(id) => format!("worktree agent in {id:?} at {:?}", self.cwd),
            None => "project-root agent".to_owned(),
        };
        let mut note = format!(
            "# PurePoint workspace context\n\nYou are {:?} ({:?}), a {role}.\nProject on this host: {:?}.\n\n",
            self.name, self.id, self.project,
        );
        if tools {
            note.push_str(TOOLS);
        } else {
            note.push_str(&format!(
                "- `pu --project <project-root> status --agent {} --json` is your exact self lookup. Use its current name if you are renamed. `PU_AGENT_ID` is your own ID.\n\
                - `pu status` lists agents in your project. `pu read <agent-id>` reads an agent’s conversation. `pu send <agent-id> \"message\"` sends a message to that agent.\n\
                - Use the value of `PU_PROJECT_ROOT` for `<project-root>`. Quote the path when routing explicitly.\n\
                - Avoid targeting your own ID with lifecycle commands. Read this note at the path in `PU_AGENT_CONTEXT`.\n",
                self.id,
            ));
        }
        note.push_str(&self.role());
        if self.access.is_confined() {
            // The rest is done with commands.
            return note;
        }
        if self.browser && tools {
            note.push_str("- Browser (its sign-ins are shared by every project on this machine; your tabs are your project's): `browser_open`, then `browser_act` by the refs in the outline it returns. A login page is the person's to complete: show it to them with `page_show` and ask them to click Sign In… in its pane, on the machine this project runs on.\n");
        } else if self.browser {
            note.push_str("- Browser (its sign-ins are shared by every project on this machine; your tabs are your project's): `pu browser open <url>`, `pu browser tabs`, then `pu browser --tab <tab-id> snapshot`. Use the snapshot refs with `click` or `type` and refresh the snapshot after the page changes. A login page is the person's to complete: show it to them and ask them to click Sign In… in its pane, on the machine this project runs on.\n");
        }
        if self.browser {
            note.push_str("- To design an interface (a mock-up the person can look at), use the `pu-design` skill.\n");
        }
        if self.simulator && tools {
            note.push_str("- Phone simulator: `sim_power` starts one and shows it to the person, then `sim_act` by the refs in the outlines of `sim_snapshot`.\n");
        } else if self.simulator {
            note.push_str("- Phone simulator: `pu sim open` starts one and shows it to the person, then `pu sim snapshot` and `tap` or `type` by its refs. `pu sim --help` has the rest.\n");
        }
        note.push_str("- PurePoint's skills reach every agent, whatever its harness: the `pu` skill has the CLI reference.");
        if self.worktree.is_none() {
            note.push_str(" If assigned as Point Guard, use the `pu-orchestrate` skill.");
        }
        note.push_str(match tools {
            true => " Run CLI commands in the shell, for what the tools don't do.\n",
            false => " Run CLI commands in the shell.\n",
        });
        if self.browser {
            note.push('\n');
            note.push_str(match tools {
                true => pu_core::guidance::WORKSPACE_TOOLS,
                false => pu_core::guidance::WORKSPACE,
            });
        }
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
        if let Some(name) = self.current_name().await {
            context.name = name;
        }
        loop {
            let tools = context.has_tools();
            let note = context.write().await?;
            // Renamed or started anew while this was written: the other note
            // may have come first, and what it says must stay.
            match self.current_name().await {
                Some(name) if name != context.name => context.name = name,
                _ if context.has_tools() != tools => {}
                _ => return Some(note),
            }
        }
    }

    /// The agent's name in its manifest, once it is there.
    async fn current_name(&self) -> Option<String> {
        let project = self.project.clone();
        let id = self.id.clone();
        tokio::task::spawn_blocking(move || {
            let manifest = pu_core::manifest::read_manifest(Path::new(&project)).ok()?;
            Some(match manifest.find_agent(&id)? {
                pu_core::types::AgentLocation::Root(agent)
                | pu_core::types::AgentLocation::Worktree { agent, .. } => agent.name.clone(),
            })
        })
        .await
        .ok()
        .flatten()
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
        match flag_contract(agent_type, command) {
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
            // pi reads the file when the flag names one.
            Some(DriverKind::Pi) => vec![
                "--append-system-prompt".into(),
                self.path().display().to_string(),
            ],
            _ => Vec::new(),
        }
    }
}

/// How an agent with PurePoint's tools works with other agents. The tools'
/// own descriptions say how each is used.
const TOOLS: &str = "\
- You have PurePoint's tools: `agent_*` and `worktree_*` to work with other agents, `browser_*` and `sim_*` to check your work, `workspace_*` and `page_show` for the person's screen, and `trigger_*`, `swarm_run`, `machine_list` and others. Use them, not the `pu` commands that do the same. If you don't see them, search your tools for `purepoint`; if they aren't there either, the `pu` skill has the commands.
- `agent_list` marks you with `you`, and shows your current name if you were renamed. `PU_AGENT_ID` is your own ID, and this note is at the path in `PU_AGENT_CONTEXT`.
";

/// The same for an agent of the machine Home, which the tools don't cover.
const HOME_TOOLS: &str = "\
- For agents in projects, use PurePoint's tools: `agent_list`, `agent_read`, `agent_send`, `agent_spawn`, `agent_wait` and the others. Name the `project`, or list with `all_projects`. If you don't see them, search your tools for `purepoint`; if they aren't there either, the `pu` skill has the commands.
";

/// The driver whose instruction flags `command` takes, when it is that agent's own CLI.
/// Wrapper and arbitrary terminal commands have no inferred flag contract.
fn flag_contract(agent_type: &str, command: &str) -> Option<DriverKind> {
    if Path::new(command).file_stem() != Some(std::ffi::OsStr::new(agent_type)) {
        return None;
    }
    DriverKind::for_agent(agent_type).filter(|kind| {
        matches!(
            kind,
            DriverKind::Claude | DriverKind::Codex | DriverKind::Pi
        )
    })
}

/// The opening prompt of a terminal agent launch. An agent the note cannot reach through
/// launch flags (a wrapper command, or an agent without an instruction flag) is told
/// where to read it, after the task.
pub(crate) fn terminal_prompt(agent_type: &str, command: &str, prompt: &str) -> String {
    if prompt.is_empty() || agent_type == "terminal" || flag_contract(agent_type, command).is_some()
    {
        return prompt.to_string();
    }
    format!("{prompt}\n\n{CONTEXT_POINTER}")
}

/// What an agent without the note in its instructions is asked to read. It follows the task, so
/// it never competes with a task that must come first (plan mode).
pub(crate) const CONTEXT_POINTER: &str = "Also read your PurePoint workspace context early on: \
the file at the path in the PU_AGENT_CONTEXT environment variable. It says who you are, how to \
reach other agents, and how to show the person your work.";

#[cfg(test)]
mod tests {

    use super::*;

    #[tokio::test]
    async fn given_concurrent_agents_should_publish_separate_identity_and_project_context() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("remote project");
        let work = temp.path().join("worktrees/wt-feature");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(pu_core::paths::pu_dir(&project)).unwrap();
        let mut first = WorkspaceContext {
            project: project.display().to_string(),
            id: "ag-first".into(),
            name: "River".into(),
            worktree: Some("wt-feature".into()),
            cwd: work.display().to_string(),
            browser: true,
            simulator: true,
            machine_home: false,
            tools: Arc::default(),
            callers: Arc::default(),
            access: Arc::default(),
        };
        let second = WorkspaceContext {
            id: "ag-second".into(),
            name: "Guard".into(),
            worktree: None,
            cwd: first.project.clone(),
            browser: false,
            simulator: false,
            machine_home: false,
            tools: Arc::default(),
            callers: Arc::default(),
            access: Arc::default(),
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
        assert!(note.contains("pu sim open"));
        assert!(!note.contains("`pu-orchestrate`"));
        assert!(guard.contains("You are \"Guard\" (\"ag-second\")"));
        assert!(guard.contains("project-root agent"));
        assert!(guard.contains("`pu-orchestrate` skill"));
        assert!(!guard.contains("pu browser"));
        assert!(!guard.contains("pu sim"));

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
        assert_eq!(
            replacement.terminal_args("pi", "pi", &[], None).await,
            [
                "--append-system-prompt".to_owned(),
                replacement.path().display().to_string()
            ]
        );
        assert!(
            replacement
                .terminal_args("codex", "custom-wrapper", &[], None)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn given_a_project_agent_should_learn_workspace_habits_and_find_the_design_skill() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pu_core::paths::pu_dir(temp.path())).unwrap();
        let context = WorkspaceContext {
            project: temp.path().display().to_string(),
            id: "ag-design".into(),
            name: "Ada".into(),
            worktree: None,
            cwd: temp.path().display().to_string(),
            browser: true,
            simulator: true,
            machine_home: false,
            tools: Arc::default(),
            callers: Arc::default(),
            access: Arc::default(),
        };
        let note = context.write().await.unwrap();
        assert!(note.contains(pu_core::guidance::WORKSPACE));
        assert!(note.contains("the `pu-design` skill"));
        assert!(note.contains("the `pu` skill"));
        assert!(note.contains("`pu read <agent-id>`"));
        assert!(!note.contains("agent_read"));

        // Given the tools, it is taught those and not the same commands.
        let renamed = context.clone();
        context.set_tools(true);
        let note = renamed.write().await.unwrap();
        assert!(note.contains("You are \"Ada\" (\"ag-design\")"));
        assert!(note.contains("`agent_*`"));
        for command in [
            "status",
            "read",
            "send",
            "--project",
            "browser",
            "sim",
            "tab",
        ] {
            assert!(!note.contains(&format!("pu {command}")), "{command}");
        }
        assert!(note.contains("`browser_open`") && note.contains("`sim_power`"));
        assert!(note.contains(pu_core::guidance::WORKSPACE_TOOLS));

        // Reopened without them.
        context.set_tools(false);
        assert!(!context.write().await.unwrap().contains("agent_read"));
    }

    /// The note for a new name can be written after the one of a process that
    /// starts meanwhile, and then says what the last process had.
    #[tokio::test]
    async fn given_tools_while_the_note_for_a_new_name_is_written_should_say_so() {
        let engine = Engine::new();
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().to_str().unwrap();
        std::fs::create_dir_all(pu_core::paths::pu_dir(temp.path())).unwrap();
        let subject = crate::callers::Subject {
            agent_id: "ag-1".into(),
            project_root: project.into(),
            terminal: false,
            started_by: Vec::new(),
            access: Arc::default(),
        };
        engine.callers.accepted("r-1", subject);
        let renamed = engine.workspace_context(project, "ag-1", "Host", None, project);
        let path = renamed.path();
        // It goes on only when polled here, so stops after its first note.
        let refresh = loop {
            let mut refresh = Box::pin(renamed.refresh());
            let mut over = false;
            while !over && !path.exists() {
                over = std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(refresh.as_mut().poll(cx).is_ready())
                })
                .await;
                tokio::task::yield_now().await;
            }
            if !over {
                break refresh;
            }
            std::fs::remove_file(&path).unwrap();
        };
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("`agent_*`")
        );
        engine.callers.given_tools("r-1");
        refresh.await.unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("`agent_*`")
        );
    }

    #[tokio::test]
    async fn given_a_home_agent_with_tools_should_be_told_to_name_the_project() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pu_core::paths::pu_dir(temp.path())).unwrap();
        let context = WorkspaceContext {
            project: temp.path().display().to_string(),
            id: "ag-home".into(),
            name: "Ada".into(),
            worktree: None,
            cwd: temp.path().display().to_string(),
            browser: false,
            simulator: false,
            machine_home: true,
            tools: Arc::default(),
            callers: Arc::default(),
            access: Arc::default(),
        };
        assert!(!context.write().await.unwrap().contains("agent_list"));
        context.set_tools(true);
        let note = context.write().await.unwrap();
        assert!(note.contains("pu --home status"));
        assert!(note.contains("Name the `project`"));
        assert_eq!(context.tools_project(), "");
    }

    #[test]
    fn given_a_launch_the_note_cannot_reach_should_point_the_prompt_at_it() {
        let pointed = terminal_prompt("claude", "my-claude-wrapper", "fix the bug");
        assert_eq!(pointed, format!("fix the bug\n\n{CONTEXT_POINTER}"));
        assert!(terminal_prompt("opencode", "opencode", "go").ends_with(CONTEXT_POINTER));
        assert_eq!(terminal_prompt("claude", "claude", "go"), "go");
        assert_eq!(terminal_prompt("codex", "/usr/bin/codex", "go"), "go");
        assert_eq!(terminal_prompt("terminal", "zsh", "ls"), "ls");
        assert_eq!(terminal_prompt("opencode", "opencode", ""), "");
    }

    #[test]
    fn given_a_role_should_say_what_it_allows_and_where_the_projects_instructions_are() {
        let engine = Engine::new();
        let note = |yaml: Option<&str>| {
            let role = yaml.map(|yaml| pu_core::roles::Role::parse(yaml).unwrap());
            let access = role.map_or_else(Access::full, |role| {
                role.within(pu_core::roles::Who::role_here("tester"), &Access::full())
            });
            let context = engine.workspace_context("/p", "ag-1", "River", None, "/p");
            context.with_access(Arc::new(access)).render()
        };
        assert!(!note(None).contains("Your role"));
        let limited = note(Some("permissions: [read, message]"));
        assert!(limited.contains("Your role is `tester`") && limited.contains("`read`, `message`"));
        assert!(!limited.contains("CLAUDE.md"));
        let confined = note(Some("permissions: [read]\ncommands: [git status]"));
        assert!(confined.contains("`git status`") && confined.contains("read `CLAUDE.md`"));
        assert!(!confined.contains("`pu browser"));
    }
}

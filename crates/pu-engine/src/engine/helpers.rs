use std::path::Path;

use pu_core::error::PuError;
use pu_core::manifest;
use pu_core::protocol::Response;
use pu_core::types::{AgentEntry, AgentStatus, Manifest};

use crate::daemon_lifecycle;

use super::Engine;

/// Agent types that can continue their conversation with a stored session id.
pub(super) fn is_resumable(a: &AgentEntry) -> bool {
    a.session_id.is_some()
        && matches!(
            a.agent_type.as_str(),
            "claude" | "codex" | "opencode" | "pi" | "copilot" | "gemini"
        )
}

/// Retire an agent the manifest says is running but no daemon is running: a
/// resumable agent becomes suspended so it can be resumed, anything else Broken.
fn retire_stale_agent(agent: &mut AgentEntry, now: chrono::DateTime<chrono::Utc>) {
    if is_resumable(agent) {
        agent.suspended = true;
        agent.pid = None;
        agent.suspended_at = Some(now);
    } else {
        agent.status = AgentStatus::Broken;
        agent.completed_at = Some(now);
    }
}

impl Engine {
    /// Parse an agent config's command string into (program, args), resolving
    /// the "shell" sentinel to the user's login shell.
    #[allow(clippy::result_large_err)]
    pub(super) fn parse_agent_command(
        agent_cfg: &pu_core::types::AgentConfig,
        agent_type: &str,
    ) -> Result<(String, Vec<String>), Response> {
        let invalid = || Response::Error {
            code: "CONFIG_ERROR".into(),
            message: format!("agent type '{agent_type}' has an empty or invalid command"),
            detail: None,
        };
        let config = agent_cfg.command.trim_start();
        let (program, tail) = config
            .split_once(char::is_whitespace)
            .unwrap_or((config, ""));
        #[cfg(windows)]
        let (program, tail) = match config.strip_prefix('"') {
            Some(rest) => rest.split_once('"').ok_or_else(invalid)?,
            None => (program, tail),
        };
        if program.is_empty() {
            return Err(invalid());
        }
        let command = program.to_owned();
        let parts = tail.split_whitespace().map(String::from).collect();
        let command = if command == "shell" {
            crate::os::login_shell()
        } else {
            command
        };
        Ok((command, parts))
    }

    pub(super) fn should_inject_prompt_via_stdin(
        agent_type: &str,
        interactive: bool,
        prompt_flag: Option<&str>,
        prompt: &str,
    ) -> bool {
        !prompt.is_empty()
            && interactive
            && match agent_type {
                "claude" | "terminal" => true,
                // Kimi's prompt flag answers and exits, Goose and Kiro take a
                // prompt only after a subcommand, and Cline approves every tool
                // when given one as an argument: it is typed in, unless the
                // person configured a flag.
                "kimi" | "goose" | "kiro" | "cline" => prompt_flag.is_none(),
                _ => false,
            }
    }

    /// `prompt`, asking the agent to plan first. Only Claude has a tool for it.
    pub(super) fn plan_prompt(agent_type: &str, prompt: &str) -> String {
        let ask = if agent_type == "claude" {
            "You MUST call the EnterPlanMode tool immediately before doing anything else. \
             Do not read files, do not explore — call EnterPlanMode first. \
             Once in plan mode, research and plan before making changes."
        } else {
            "Research first and answer with a plan. Do not edit files or run commands that \
             change anything until the plan is approved."
        };
        format!("[PLAN MODE] {ask}\n\n{prompt}")
    }

    /// What the person asked in a [`plan_prompt`](Self::plan_prompt).
    pub(super) fn without_plan_ask(prompt: &str) -> &str {
        prompt
            .strip_prefix("[PLAN MODE] ")
            .and_then(|asked| asked.split_once("\n\n"))
            .map_or(prompt, |(_, prompt)| prompt)
    }

    /// The flag that opens an agent's own screen with a prompt. `None` passes
    /// the prompt as the last argument.
    pub(super) fn resolved_prompt_flag(
        agent_type: &str,
        prompt_flag: Option<&str>,
    ) -> Option<String> {
        match (agent_type, prompt_flag) {
            (_, Some(flag)) => Some(flag.to_string()),
            // A bare argument is the project folder to these two.
            ("opencode" | "kilo", None) => Some("--prompt".to_string()),
            ("antigravity" | "copilot" | "gemini" | "qwen" | "qoder", None) => {
                Some("-i".to_string())
            }
            ("devin", None) => Some("--".to_string()),
            _ => None,
        }
    }

    /// Reconcile agents that the manifest says are running but this daemon is not
    /// running (`is_live` says whether it is). Liveness is asked at the point of
    /// use, not snapshotted, because an agent can be spawned or resumed while
    /// reconcile runs (stopping orphans can take seconds).
    ///
    /// Resumable agents (see `is_resumable`) with a session_id get marked
    /// suspended so the Swift side can auto-resume them. Others get marked Broken.
    ///
    /// A resumable agent whose process outlived its daemon is still writing its
    /// transcript; it is stopped first, because resuming next to it would put two
    /// writers on one conversation.
    /// Called synchronously inside handle_init so state is correct before the first status read.
    pub(super) fn reconcile_agents_on_init(project_root: &str, is_live: impl Fn(&str) -> bool) {
        let root = Path::new(project_root);
        let Ok(m) = manifest::read_manifest(root) else {
            return;
        };
        let is_stale = |a: &AgentEntry| {
            // A chat agent's process is disposable; it reopens on the next message.
            !a.mode.is_chat()
                && !a.suspended
                && matches!(a.status, AgentStatus::Running)
                && !is_live(&a.id)
        };
        let stale: Vec<&AgentEntry> = m
            .agents
            .values()
            .chain(m.worktrees.values().flat_map(|wt| wt.agents.values()))
            .filter(|a| is_stale(a))
            .collect();
        if stale.is_empty() {
            return;
        }
        for a in stale.iter().filter(|a| is_resumable(a)) {
            if is_live(&a.id) {
                continue;
            }
            if let (Some(pid), Some(sid)) = (a.pid, a.session_id.as_deref())
                && Self::is_orphaned_session(pid, sid)
            {
                tracing::warn!(agent_id = %a.id, pid, "stopping orphaned agent before resume");
                Self::stop_process_group(pid);
            }
        }
        let now = chrono::Utc::now();
        manifest::update_manifest(root, move |mut m| {
            for agent in m.agents.values_mut().chain(
                m.worktrees
                    .values_mut()
                    .flat_map(|wt| wt.agents.values_mut()),
            ) {
                if is_stale(agent) {
                    retire_stale_agent(agent, now);
                }
            }
            m
        })
        .ok();
    }

    /// True if `pid` is alive and is still the agent process for `session_id`
    /// (not an unrelated process that reused the pid).
    fn is_orphaned_session(pid: u32, session_id: &str) -> bool {
        if !daemon_lifecycle::is_process_alive(pid) {
            return false;
        }
        crate::os::process_command(pid).is_some_and(|command| command.contains(session_id))
    }

    /// Terminate the process tree rooted at `pid` (an agent that outlived its
    /// daemon), descendants included, so none keeps running beside the
    /// resumed agent.
    #[cfg(windows)]
    fn stop_process_group(pid: u32) {
        // No console to type into and no process group: end the root and its
        // descendants (Toolhelp32 snapshot) by handle.
        crate::pty_manager::stop_process_tree(pid);
    }

    /// SIGTERM the process group led by `pid` (agents are spawned with setsid),
    /// wait up to 3s for the whole group to exit, then SIGKILL whatever is left.
    /// Waiting on the leader alone would let a child that ignores SIGTERM keep
    /// running beside the resumed agent.
    #[cfg(unix)]
    fn stop_process_group(pid: u32) {
        let Ok(pgid) = i32::try_from(pid) else {
            return;
        };
        unsafe {
            libc::killpg(pgid, libc::SIGTERM);
        }
        let group_alive = || unsafe { libc::killpg(pgid, 0) } == 0;
        for _ in 0..30 {
            if !group_alive() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
    }

    pub(super) fn agent_not_found(agent_id: &str) -> Response {
        Response::Error {
            code: "AGENT_NOT_FOUND".into(),
            message: format!("no active session for agent {agent_id}"),
            detail: None,
        }
    }

    pub(super) fn error_response(e: &PuError) -> Response {
        Response::Error {
            code: e.code().into(),
            message: e.to_string(),
            detail: None,
        }
    }

    /// Read manifest from disk (off async runtime).
    pub(super) async fn read_manifest_async(
        &self,
        project_root: &str,
    ) -> Result<Manifest, PuError> {
        let pr = project_root.to_string();
        tokio::task::spawn_blocking(move || manifest::read_manifest(Path::new(&pr)))
            .await
            .unwrap_or_else(|e| Err(PuError::Io(std::io::Error::other(e))))
    }

    // --- Scope resolution helper ---

    pub(super) fn resolve_scope_dir(
        project_root: &str,
        scope: &str,
        local_fn: fn(&Path) -> std::path::PathBuf,
        global_fn: fn() -> Result<std::path::PathBuf, std::io::Error>,
    ) -> Result<std::path::PathBuf, String> {
        match scope {
            "global" => global_fn().map_err(|e| e.to_string()),
            "local" => Ok(local_fn(Path::new(project_root))),
            other => Err(format!(
                "unknown scope: {other} (expected 'local' or 'global')"
            )),
        }
    }
}

#[cfg(test)]
mod reconcile_tests {
    use super::*;
    use tempfile::TempDir;

    /// The PTY spawn returns right after fork, while the child is still closing
    /// descriptors; until it execs, its command line is this test binary's.
    /// A real orphan (left by a previous daemon) exec'd long ago.
    #[cfg(unix)]
    async fn wait_for_exec(pid: u32, marker: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !crate::os::process_command(pid).is_some_and(|c| c.contains(marker)) {
            assert!(std::time::Instant::now() < deadline, "agent never exec'd");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    fn agent(id: &str, agent_type: &str, session_id: Option<&str>) -> AgentEntry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": id,
            "agentType": agent_type,
            "status": "running",
            "startedAt": "2026-01-01T00:00:00Z",
            "pid": 999_999_999u32,
            "sessionId": session_id,
            "suspended": false,
        }))
        .unwrap()
    }

    fn project_with(entries: Vec<AgentEntry>) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let manifest_path = pu_core::paths::manifest_path(tmp.path());
        std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
        let mut m = Manifest::new(tmp.path().to_string_lossy().into_owned());
        for e in entries {
            m.agents.insert(e.id.clone(), e);
        }
        manifest::write_manifest(tmp.path(), &m).unwrap();
        tmp
    }

    fn read(tmp: &TempDir, id: &str) -> AgentEntry {
        manifest::read_manifest(tmp.path()).unwrap().agents[id].clone()
    }

    /// Canonical, as dispatch hands it on.
    fn root(tmp: &TempDir) -> String {
        let root = pu_core::canon::canonicalize(tmp.path()).unwrap();
        root.to_string_lossy().into_owned()
    }

    #[test]
    fn given_agent_live_in_this_daemon_should_leave_it_running() {
        let tmp = project_with(vec![agent("ag-1", "claude", Some("sid-1"))]);
        Engine::reconcile_agents_on_init(&root(&tmp), |id| id == "ag-1");

        let a = read(&tmp, "ag-1");
        assert!(!a.suspended);
        assert_eq!(a.pid, Some(999_999_999));
        assert_eq!(a.status, AgentStatus::Running);
    }

    #[test]
    fn given_dead_resumable_agent_should_mark_suspended() {
        let tmp = project_with(vec![agent("ag-1", "claude", Some("sid-1"))]);

        Engine::reconcile_agents_on_init(&root(&tmp), |_| false);

        let a = read(&tmp, "ag-1");
        assert!(a.suspended);
        assert_eq!(a.pid, None);
        assert_eq!(a.status, AgentStatus::Running);
    }

    #[test]
    fn given_a_dead_agent_that_takes_our_session_id_should_mark_it_suspended() {
        for kind in ["pi", "copilot", "gemini"] {
            let tmp = project_with(vec![agent("ag-1", kind, Some("sid-1"))]);

            Engine::reconcile_agents_on_init(&root(&tmp), |_| false);

            let a = read(&tmp, "ag-1");
            assert!(a.suspended, "{kind}");
            assert_eq!(a.status, AgentStatus::Running, "{kind}");
        }
    }

    #[test]
    fn given_plan_mode_should_name_claudes_tool_only_to_claude() {
        assert!(Engine::plan_prompt("claude", "go").contains("EnterPlanMode"));
        for agent in ["codex", "opencode", "gemini"] {
            let prompt = Engine::plan_prompt(agent, "go");
            assert!(!prompt.contains("EnterPlanMode"), "{agent}");
            assert!(
                prompt.contains("plan") && prompt.ends_with("\n\ngo"),
                "{agent}"
            );
        }
    }

    #[test]
    fn given_a_known_agent_should_open_its_screen_with_the_prompt() {
        for (agent, configured, flag, typed) in [
            ("codex", None, None, false),
            ("cursor", None, None, false),
            ("minimax", None, None, false),
            ("qoder", None, Some("-i"), false),
            ("kilo", None, Some("--prompt"), false),
            ("antigravity", None, Some("-i"), false),
            ("copilot", None, Some("-i"), false),
            ("qwen", None, Some("-i"), false),
            ("qwen", Some("--ask"), Some("--ask"), false),
            ("devin", None, Some("--"), false),
            ("kimi", None, None, true),
            ("goose", None, None, true),
            ("kiro", None, None, true),
            ("cline", None, None, true),
            ("kimi", Some("--ask"), Some("--ask"), false),
        ] {
            let actual = Engine::resolved_prompt_flag(agent, configured);
            assert_eq!(actual.as_deref(), flag, "{agent}");
            let actual = Engine::should_inject_prompt_via_stdin(agent, true, configured, "go");
            assert_eq!(actual, typed, "{agent}");
        }
    }

    #[test]
    fn given_dead_agent_without_session_should_mark_broken() {
        let tmp = project_with(vec![agent("ag-1", "terminal", None)]);

        Engine::reconcile_agents_on_init(&root(&tmp), |_| false);

        let a = read(&tmp, "ag-1");
        assert!(!a.suspended);
        assert_eq!(a.status, AgentStatus::Broken);
    }

    #[test]
    fn given_agent_becoming_live_after_reconcile_starts_should_leave_it_running() {
        let tmp = project_with(vec![agent("ag-1", "terminal", None)]);
        // Not live when reconcile first looks, live by the time it writes
        // (spawned or resumed in between).
        let checks = std::cell::Cell::new(0);
        let is_live = |_: &str| {
            checks.set(checks.get() + 1);
            checks.get() > 1
        };

        Engine::reconcile_agents_on_init(&root(&tmp), is_live);

        let a = read(&tmp, "ag-1");
        assert_eq!(a.status, AgentStatus::Running);
        assert!(!a.suspended);
    }

    #[test]
    fn given_pid_reused_by_unrelated_process_should_not_be_orphan() {
        // Our own pid is alive but its command line has no session id.
        assert!(!Engine::is_orphaned_session(
            std::process::id(),
            "not-a-session-id-xyz"
        ));
    }

    /// A process with `session_id` in its command line, as an agent's has.
    #[cfg(unix)]
    async fn process_of(engine: &Engine, session_id: &str) -> crate::pty_manager::AgentHandle {
        let process = engine
            .pty_host
            .spawn(crate::pty_manager::SpawnConfig {
                command: "/bin/sh".into(),
                // `; true` keeps sh from exec-ing sleep; the session id rides in
                // sh's own argv ($0), as it does in an agent's command line.
                args: vec!["-c".into(), "sleep 30; true".into(), session_id.into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();
        wait_for_exec(process.pid, session_id).await;
        process
    }

    /// Whoever wrote the manifest of a project this computer doesn't have may
    /// have named any process in it.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_project_not_on_this_computer_should_stop_no_process_it_names() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::with_project_registry(home.path().join("projects.json")).unwrap();
        let process = process_of(&engine, "sid-named-xyz").await;
        let mut entry = agent("ag-1", "claude", Some("sid-named-xyz"));
        entry.pid = Some(process.pid);
        let tmp = project_with(vec![entry]);
        let init = || pu_core::protocol::Request::Init {
            project_root: root(&tmp),
        };

        engine.handle_status(&root(&tmp), None).await;
        // Its manifest can be read but not changed.
        let lock = pu_core::paths::manifest_lock_path(tmp.path());
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir(&lock).unwrap();
        let refused = engine.handle_request(init()).await;
        assert!(matches!(refused, Response::Error { .. }), "{refused:?}");
        assert!(process.exit_rx.borrow().is_none());

        std::fs::remove_dir(&lock).unwrap();
        let added = engine.handle_request(init()).await;
        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
        engine.handle_status(&root(&tmp), None).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(process.exit_rx.borrow().is_none(), "it was stopped");
        assert_eq!(read(&tmp, "ag-1").status, AgentStatus::Broken);
        Engine::stop_process_group(process.pid);
    }

    /// An engine of a computer whose only project is `root`.
    fn engine_with(home: &TempDir, root: &Path) -> Engine {
        let registry = home.path().join("projects.json");
        let known = serde_json::json!({ "registered": [root], "removed": [] });
        std::fs::write(&registry, known.to_string()).unwrap();
        Engine::with_project_registry(registry).unwrap()
    }

    /// Status knows a project by the root it is given: looking the path up
    /// takes long on Windows (MESH-ISSUE.52). A lookup would find another
    /// path through the link, and answer the opposite in both tests.
    #[tokio::test]
    async fn given_a_registered_root_should_reconcile_it_without_a_path_lookup() {
        let tmp = project_with(vec![agent("ag-1", "terminal", None)]);
        let home = tempfile::tempdir().unwrap();
        let known = home.path().join("project");
        crate::test_helpers::link_folder(tmp.path(), &known);
        let engine = engine_with(&home, &known);

        engine.handle_status(&known.to_string_lossy(), None).await;

        assert_eq!(read(&tmp, "ag-1").status, AgentStatus::Broken);
    }

    #[tokio::test]
    async fn given_an_unregistered_root_should_leave_it_until_added_without_a_path_lookup() {
        let tmp = project_with(vec![agent("ag-1", "terminal", None)]);
        let home = tempfile::tempdir().unwrap();
        let engine = engine_with(&home, Path::new(&root(&tmp)));
        let unknown = home.path().join("project");
        crate::test_helpers::link_folder(tmp.path(), &unknown);
        let unknown = unknown.to_string_lossy();

        engine.handle_status(&unknown, None).await;
        assert_eq!(read(&tmp, "ag-1").status, AgentStatus::Running);

        let registered = &engine.project_registry;
        registered.lock().unwrap().registered = vec![unknown.clone().into_owned()];
        engine.handle_status(&unknown, None).await;
        assert_eq!(read(&tmp, "ag-1").status, AgentStatus::Broken);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_orphan_on_first_status_should_stop_it_and_mark_suspended() {
        // An agent process that outlived its daemon: alive, running its session,
        // but not in this daemon's session map.
        let host = Engine::new();
        let orphan = process_of(&host, "sid-orphan-xyz").await;
        let mut entry = agent("ag-1", "claude", Some("sid-orphan-xyz"));
        entry.pid = Some(orphan.pid);
        let tmp = project_with(vec![entry]);
        let home = tempfile::tempdir().unwrap();
        let engine = engine_with(&home, Path::new(&root(&tmp)));

        engine.handle_status(&root(&tmp), None).await;

        // No polling: the first status awaits reconcile, so a `send` issued
        // right after it never sees the orphan as Running.
        let a = read(&tmp, "ag-1");
        assert!(a.suspended, "first status returned before reconciling");
        assert_eq!(a.pid, None);
        // Stopped, not left running: its exit has been observed. (kill(pid, 0)
        // would still see the unreaped zombie, since this test is its parent.)
        let mut exit_rx = orphan.exit_rx.clone();
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while exit_rx.borrow_and_update().is_none() {
                if exit_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        assert!(stopped.is_ok(), "orphan was not stopped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_orphan_child_ignoring_sigterm_should_stop_whole_group() {
        let engine = Engine::new();
        // Leader exits on SIGTERM; its background child ignores it (and the SIGHUP
        // sent when the session leader exits).
        let orphan = engine
            .pty_host
            .spawn(crate::pty_manager::SpawnConfig {
                command: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "(trap '' TERM HUP; sleep 30) & sleep 30; true".into(),
                    "sid-group-xyz".into(),
                ],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let pgid = i32::try_from(orphan.pid).unwrap();

        tokio::task::spawn_blocking(move || Engine::stop_process_group(pgid as u32))
            .await
            .unwrap();

        // SIGKILL reached the SIGTERM-ignoring child too; allow it to be reaped.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while unsafe { libc::killpg(pgid, 0) } == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "process group survived"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn given_orphan_tree_on_windows_should_stop_root_and_descendants() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // An agent tree that outlived its daemon: not in any job of ours.
        let mut orphan = std::process::Command::new("cmd")
            .args(["/d", "/c", "ping -t 127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let pid = orphan.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let ping = loop {
            if let Some(p) = crate::pty_manager::descendant_probes(pid)
                .into_iter()
                .find(|p| p.name.eq_ignore_ascii_case("ping.exe"))
            {
                break p;
            }
            assert!(std::time::Instant::now() < deadline, "ping never started");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };

        tokio::task::spawn_blocking(move || Engine::stop_process_group(pid))
            .await
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while ping.is_alive() {
            assert!(std::time::Instant::now() < deadline, "grandchild survived");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let status = orphan.wait().unwrap();
        assert_eq!(status.code(), Some(137));
    }
}

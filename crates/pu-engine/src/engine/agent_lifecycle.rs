use pu_core::types::LaunchedBy;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use pu_core::config;
use pu_core::error::PuError;
use pu_core::manifest;
use pu_core::protocol::{KillTarget, Response, SuspendTarget};
use pu_core::types::AgentStatus;

use crate::pty_manager::{AgentHandle, SpawnConfig};

use super::Engine;

impl Engine {
    pub(super) async fn handle_kill(
        &self,
        project_root: &str,
        target: KillTarget,
        exclude: &[String],
    ) -> Response {
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        let all_ids: Vec<String> = match &target {
            KillTarget::Agent(id) => vec![id.clone()],
            KillTarget::Worktree(wt_id) => match m.worktrees.get(wt_id) {
                Some(wt) => wt.agents.keys().cloned().collect(),
                None => {
                    return Response::Error {
                        code: "WORKTREE_NOT_FOUND".into(),
                        message: format!("worktree {wt_id} not found"),
                        detail: None,
                    };
                }
            },
            KillTarget::All => {
                let mut ids: Vec<String> = m.agents.keys().cloned().collect();
                for wt in m.worktrees.values() {
                    ids.extend(wt.agents.keys().cloned());
                }
                ids
            }
            KillTarget::AllWorktrees => {
                let mut ids: Vec<String> = Vec::new();
                for wt in m.worktrees.values() {
                    ids.extend(wt.agents.keys().cloned());
                }
                ids
            }
        };

        // Apply exclusions (self-protection + root-protection)
        let (agent_ids, skipped): (Vec<String>, Vec<String>) =
            all_ids.into_iter().partition(|id| !exclude.contains(id));

        // Kill agents: remove pending inputs, extract handles, kill PTY processes.
        let handles_killed = self.kill_agents(&agent_ids).await;
        let exit_codes: HashMap<String, Option<i32>> = handles_killed
            .iter()
            .map(|(id, handle)| (id.clone(), *handle.exit_rx.borrow()))
            .collect();

        // Update manifest: remove all targeted agents (off async runtime)
        let killed = agent_ids.clone();
        let pr = project_root.to_string();
        let killed_for_manifest = killed.clone();
        // The processes are already gone, so the kill is still reported as done. A failed
        // write leaves them listed; clients show them again once their kill deadline passes.
        let written = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), move |mut m| {
                for id in &killed_for_manifest {
                    m.agents.shift_remove(id);
                    for wt in m.worktrees.values_mut() {
                        wt.agents.shift_remove(id);
                    }
                }
                m
            })
        })
        .await;
        match written {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, project_root, agents = ?agent_ids, "killed agents stay in the manifest: could not write it");
            }
            Err(error) => {
                tracing::warn!(%error, project_root, agents = ?agent_ids, "killed agents stay in the manifest: the write task failed");
            }
        }

        // After the manifest no longer names them, so a request arriving now
        // cannot rebuild a session for an agent that is being killed.
        self.remove_chats(project_root, &agent_ids).await;
        self.notify_status_change(project_root).await;

        Response::KillResult {
            killed,
            exit_codes,
            skipped,
        }
    }

    /// Tell the live terminal, the clients, then the agent's own note about a
    /// name just written. Whether `manifest` has the agent.
    pub(super) async fn publish_name(
        &self,
        project_root: &str,
        agent_id: &str,
        manifest: &pu_core::types::Manifest,
    ) -> bool {
        use pu_core::types::AgentLocation;
        let Some(location) = manifest.find_agent(agent_id) else {
            return false;
        };
        let name = match location {
            AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. } => &agent.name,
        };
        if let Some(handle) = self.sessions.lock().await.get_mut(agent_id) {
            handle.name.clone_from(name);
        }
        // Status comes from the manifest, so clients learn of the name as
        // soon as it is written. The context note is fsync'd files and must
        // not delay it.
        self.notify_status_change(project_root).await;
        let (agent, worktree, cwd) = match location {
            AgentLocation::Root(agent) => (agent, None, self.root_agent_cwd(project_root)),
            AgentLocation::Worktree { agent, worktree } => {
                (agent, Some(worktree.id.as_str()), worktree.path.as_str())
            }
        };
        self.workspace_context(project_root, agent_id, &agent.name, worktree, cwd)
            .refresh()
            .await;
        true
    }

    pub(super) async fn handle_rename(
        &self,
        project_root: &str,
        agent_id: &str,
        name: &str,
    ) -> Response {
        let pr = project_root.to_string();
        let aid = agent_id.to_string();
        let new_name = name.to_string();
        let new_name2 = new_name.clone();

        let result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), |mut m| {
                if let Some(agent) = m.find_agent_mut(&aid) {
                    agent.name = new_name.clone();
                    // Chosen, so a title still on its way leaves it alone.
                    agent.naming = None;
                }
                m
            })
        })
        .await;

        match result {
            Ok(Ok(updated)) => {
                if self.publish_name(project_root, agent_id, &updated).await {
                    Response::RenameResult {
                        agent_id: agent_id.to_string(),
                        name: new_name2,
                    }
                } else {
                    Self::agent_not_found(agent_id)
                }
            }
            Ok(Err(e)) => Self::error_response(&e),
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("rename task failed: {e}"),
                detail: None,
            },
        }
    }

    pub(super) async fn handle_assign_trigger(
        &self,
        project_root: &str,
        agent_id: &str,
        trigger_name: &str,
    ) -> Response {
        let pr = project_root.to_string();
        let tn = trigger_name.to_string();

        let trigger = tokio::task::spawn_blocking(move || {
            pu_core::trigger_def::triggers_for_event(
                Path::new(&pr),
                &pu_core::trigger_def::TriggerEvent::AgentIdle,
            )
            .into_iter()
            .find(|t| t.name == tn)
        })
        .await;

        let trigger = match trigger {
            Ok(Some(t)) => t,
            Ok(None) => {
                return Response::Error {
                    code: "NOT_FOUND".into(),
                    message: format!("trigger '{trigger_name}' not found"),
                    detail: None,
                };
            }
            Err(e) => {
                return Response::Error {
                    code: "INTERNAL_ERROR".into(),
                    message: format!("trigger lookup failed: {e}"),
                    detail: None,
                };
            }
        };

        let sequence_len = trigger.sequence.len() as u32;
        if sequence_len == 0 {
            return Response::Error {
                code: "INVALID_TRIGGER".into(),
                message: format!("trigger '{trigger_name}' has empty sequence"),
                detail: None,
            };
        }

        // Verify the agent exists in the manifest before assigning
        let pr_check = project_root.to_string();
        let aid_check = agent_id.to_string();
        let agent_exists = tokio::task::spawn_blocking(move || {
            manifest::read_manifest(Path::new(&pr_check))
                .map(|m| m.find_agent(&aid_check).is_some())
        })
        .await;

        match agent_exists {
            Ok(Ok(false)) | Ok(Err(_)) => {
                return Response::Error {
                    code: "NOT_FOUND".into(),
                    message: format!("agent '{agent_id}' not found"),
                    detail: None,
                };
            }
            Err(e) => {
                return Response::Error {
                    code: "INTERNAL_ERROR".into(),
                    message: format!("agent lookup failed: {e}"),
                    detail: None,
                };
            }
            Ok(Ok(true)) => {} // proceed
        }

        let pr2 = project_root.to_string();
        let aid2 = agent_id.to_string();
        let tn2 = trigger_name.to_string();
        let result = tokio::task::spawn_blocking(move || {
            let mut assigned = false;
            manifest::update_manifest(Path::new(&pr2), |mut m| {
                if let Some(agent) = m.find_agent_mut(&aid2)
                    && matches!(
                        agent.trigger_checkpoint,
                        None | Some(pu_core::types::TriggerCheckpoint::Unsupported)
                    )
                    && agent.trigger_state != Some(pu_core::types::TriggerState::Gating)
                {
                    agent.trigger_name = Some(tn2.clone());
                    agent.no_trigger = false;
                    agent.trigger_state = Some(pu_core::types::TriggerState::Active);
                    agent.trigger_checkpoint = None;
                    agent.trigger_seq_index = Some(0);
                    agent.trigger_total = Some(sequence_len);
                    agent.gate_attempts = Some(0);
                    assigned = true;
                }
                m
            })?;
            Ok::<_, pu_core::error::PuError>(assigned)
        })
        .await;

        match result {
            Ok(Ok(true)) => {
                if let Some(chat) = self.live_chat(agent_id) {
                    self.watch_chat_triggers(&chat);
                }
                self.notify_status_change(project_root).await;
                Response::AssignTriggerResult {
                    agent_id: agent_id.to_string(),
                    trigger_name: trigger_name.to_string(),
                    sequence_len,
                }
            }
            Ok(Ok(false)) => Response::Error {
                code: "INVALID_STATE".into(),
                message: "Cannot reassign a trigger while its current step is pending".into(),
                detail: None,
            },
            Ok(Err(e)) => Self::error_response(&e),
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("assign trigger task failed: {e}"),
                detail: None,
            },
        }
    }

    pub(super) async fn handle_suspend(
        &self,
        project_root: &str,
        target: SuspendTarget,
    ) -> Response {
        let _activity = self.lock_project(project_root).await;
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        // Collect suspendable agents — must be alive and not already suspended.
        let agent_ids: Vec<String> = match &target {
            SuspendTarget::Agent(id) => match m.find_agent(id) {
                Some(loc) => {
                    let agent = match loc {
                        pu_core::types::AgentLocation::Root(a) => a,
                        pu_core::types::AgentLocation::Worktree { agent, .. } => agent,
                    };
                    if !agent.status.is_alive() || agent.suspended {
                        return Response::SuspendResult { suspended: vec![] };
                    }
                    vec![id.clone()]
                }
                None => return Self::agent_not_found(id),
            },
            SuspendTarget::All | SuspendTarget::AllExcept(_) => m
                .all_agents()
                .into_iter()
                .filter(|a| a.status.is_alive() && !a.suspended)
                .filter(|a| !matches!(&target, SuspendTarget::AllExcept(id) if id == &a.id))
                .map(|a| a.id.clone())
                .collect(),
        };

        let suspended = match self.persist_suspension(project_root, &agent_ids).await {
            Ok(ids) => ids,
            Err(error) => return Self::error_response(&error),
        };
        self.kill_agents(&suspended).await;
        self.stop_chats(project_root, &suspended).await;
        self.notify_status_change(project_root).await;
        Response::SuspendResult { suspended }
    }

    /// Save resumable state before stopping processes. The exit watcher ignores
    /// suspended agents, so their termination cannot mark them broken.
    pub(super) async fn persist_suspension(
        &self,
        project_root: &str,
        agent_ids: &[String],
    ) -> Result<Vec<String>, PuError> {
        if agent_ids.is_empty() {
            return Ok(Vec::new());
        }
        let root = project_root.to_owned();
        let ids = agent_ids.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut suspended = Vec::new();
            manifest::update_manifest(Path::new(&root), |mut m| {
                let now = chrono::Utc::now();
                for id in ids {
                    if let Some(agent) = m.find_agent_mut(&id) {
                        agent.status = AgentStatus::Running;
                        agent.suspended = true;
                        agent.pid = None;
                        agent.suspended_at = Some(now);
                        agent.exit_code = None;
                        agent.completed_at = None;
                        suspended.push(id);
                    }
                }
                m
            })?;
            Ok(suspended)
        })
        .await
        .map_err(|error| PuError::Io(std::io::Error::other(error)))?
    }

    /// `remote`: resumed for another computer in the mesh (MESH-BRIDGE), so
    /// on macOS the new run disclaims responsibility (C14 Rev 2.2.6).
    pub(super) async fn handle_resume(
        &self,
        project_root: &str,
        agent_id: &str,
        launched_by: LaunchedBy,
    ) -> Response {
        let _perf = crate::perf::span("resume");
        // One resume per agent at a time, and never for an agent this daemon is
        // already running: either would put a second `--resume` process on the
        // same transcript and orphan the first.
        let Some(_resuming) = ResumeGuard::claim(&self.resuming, agent_id) else {
            return Response::Error {
                code: "INVALID_STATE".into(),
                message: format!("agent {agent_id} is already being resumed"),
                detail: None,
            };
        };
        let _activity = self.lock_project(project_root).await;
        if let Some(error) = self.project_removed(project_root) {
            return error;
        }
        let root_path = Path::new(project_root);

        // 1. Read manifest, find the suspended agent
        let m = match self.read_manifest_async(project_root).await {
            Ok(m) => m,
            Err(e) => return Self::error_response(&e),
        };

        let (agent_entry, worktree_id, cwd) = match m.find_agent(agent_id) {
            Some(pu_core::types::AgentLocation::Root(a)) => {
                let cwd = match self.verify_root_agent_cwd(project_root).await {
                    Ok(cwd) => cwd,
                    Err(error) => return error,
                };
                (a.clone(), None::<String>, cwd.to_owned())
            }
            Some(pu_core::types::AgentLocation::Worktree { worktree, agent }) => (
                agent.clone(),
                Some(worktree.id.clone()),
                worktree.path.clone(),
            ),
            None => return Self::agent_not_found(agent_id),
        };

        let home_terminal = self.is_machine_home(project_root)
            && agent_entry.agent_type == "terminal"
            && !agent_entry.mode.is_chat();
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(handle) = sessions.get(agent_id) {
                if !home_terminal || handle.exit_rx.borrow().is_none() {
                    return Response::Error {
                        code: "INVALID_STATE".into(),
                        message: format!("agent {agent_id} is already running"),
                        detail: None,
                    };
                }
                // The exit monitor may not have published the final status yet.
                // Its PID comparison fences it from the new launch.
                sessions.remove(agent_id);
            } else if !(agent_entry.suspended
                || home_terminal && agent_entry.status == AgentStatus::Broken)
            {
                return Response::Error {
                    code: "INVALID_STATE".into(),
                    message: "agent is not suspended or an ended Home terminal".into(),
                    detail: None,
                };
            }
        }

        // A chat agent has no process to bring back: clearing the flag is the
        // whole resume, and its next message reopens the session.
        if agent_entry.mode.is_chat() {
            let pr = project_root.to_string();
            let id = agent_id.to_string();
            let result = tokio::task::spawn_blocking(move || {
                manifest::update_manifest(Path::new(&pr), move |mut m| {
                    if let Some(agent) = m.find_agent_mut(&id) {
                        agent.suspended = false;
                        agent.suspended_at = None;
                        // Resumed for another computer: its next start (the
                        // message that reopens it) disclaims, as a spawn would.
                        agent.launched_by = agent.launched_by.and(&launched_by);
                    }
                    m
                })
            })
            .await
            .map_err(|error| PuError::Io(std::io::Error::other(error)))
            .and_then(|result| result);
            if let Err(error) = result {
                return Self::error_response(&error);
            }
            self.notify_status_change(project_root).await;
            return Response::ResumeResult {
                agent_id: agent_id.to_string(),
                status: AgentStatus::Running,
            };
        }

        // A one-off command resumes as a user terminal, without replaying the command.
        let launch_type = if agent_entry
            .command
            .as_deref()
            .is_some_and(|command| !command.is_empty())
        {
            "terminal"
        } else {
            agent_entry.agent_type.as_str()
        };

        // 2. Load agent config
        let cfg = match config::load_config_strict(root_path) {
            Ok(c) => c,
            Err(e) => {
                return Response::Error {
                    code: "CONFIG_ERROR".into(),
                    message: format!("failed to load config: {e}"),
                    detail: None,
                };
            }
        };
        let mut agent_cfg = match config::resolve_agent(&cfg, launch_type) {
            Some(c) => c.clone(),
            None => {
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: format!("unknown agent type: {launch_type}"),
                    detail: None,
                };
            }
        };

        // 3. Repair corrupted session files before resume (claude-code#24304)
        let mut env = self.pty_env(launch_type).await;
        let binding_root = project_root.to_owned();
        let binding_agent = agent_id.to_owned();
        let binding = tokio::task::spawn_blocking(move || {
            crate::read_source::load_binding(Path::new(&binding_root), &binding_agent)
        })
        .await;
        match binding {
            Ok(Ok(binding)) => {
                let runtime = match launch_type {
                    "claude" => pu_core::read::Runtime::Claude,
                    "codex" => pu_core::read::Runtime::Codex,
                    "opencode" => pu_core::read::Runtime::Opencode,
                    "pi" => pu_core::read::Runtime::Pi,
                    _ => pu_core::read::Runtime::Terminal,
                };
                if binding.runtime != runtime
                    || binding.cwd != cwd
                    || agent_entry.session_id.as_deref() != Some(&binding.session_id)
                    || crate::read_source::validate_resume_root(&binding, &env).is_err()
                {
                    return Response::Error {code:"READ_IDENTITY_MISMATCH".into(),message:"resume storage differs from its native binding; restore the worker's original storage-root settings".into(),detail:None};
                }
            }
            Ok(Err(crate::read_source::SourceError::Io(e)))
                if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(Err(e)) => {
                return Response::Error {
                    code: "READ_SOURCE_UNAVAILABLE".into(),
                    message: e.to_string(),
                    detail: None,
                };
            }
            Err(e) => {
                return Response::Error {
                    code: "READ_SOURCE_UNAVAILABLE".into(),
                    message: e.to_string(),
                    detail: None,
                };
            }
        }
        if launch_type == "claude"
            && let Some(ref sid) = agent_entry.session_id
        {
            let cwd_clone = cwd.clone();
            let sid_clone = sid.clone();
            tokio::task::spawn_blocking(move || {
                Self::repair_session_files(&cwd_clone, &sid_clone);
            })
            .await
            .ok();
        }
        let mut effective_session_id = agent_entry.session_id.clone();
        if agent_entry.bare_launch {
            // Spawned with --no-auto: keep the bare command across resume.
            agent_cfg.clear_launch_args();
        }
        if crate::read_source::takes_session_id(launch_type)
            && super::chat::is_wrapper(launch_type, &agent_cfg)
        {
            effective_session_id = None;
        }
        // Gemini stops at a session it saved nothing in: that one starts anew.
        let mut gemini_id = None;
        if launch_type == "gemini"
            && let Some(id) = effective_session_id.clone()
        {
            let env = env.clone();
            let replied =
                tokio::task::spawn_blocking(move || crate::read_source::gemini_replied(&id, &env))
                    .await
                    .unwrap_or(false);
            if !replied {
                effective_session_id = None;
                gemini_id = Some(pu_core::id::session_id());
            }
        }

        // 4. Construct resume command based on agent type
        let (command, mut args, mut session_id) = match self.build_resume_command(
            launch_type,
            &agent_cfg,
            effective_session_id.as_deref(),
        ) {
            Ok(result) => result,
            Err(response) => return response,
        };
        if let Some(id) = gemini_id
            && let Ok(taken) = crate::read_source::prepare_session_args(launch_type, &mut args, &id)
        {
            session_id = taken;
        }

        // 5. Spawn PTY process
        let context = self.workspace_context(
            project_root,
            agent_id,
            &agent_entry.name,
            worktree_id.as_deref(),
            &cwd,
        );
        context.set_env(&mut env);
        let version = if agent_entry.agent_type == "claude"
            && Path::new(&command)
                .file_stem()
                .is_some_and(|name| name == "claude")
        {
            self.agent_health("claude", &agent_cfg, &cwd).await.version
        } else {
            None
        };
        let flags = context
            .terminal_args(&agent_entry.agent_type, &command, &args, version.as_deref())
            .await;
        let index = if agent_entry.agent_type == "codex" {
            args.len() - 2
        } else {
            args.len()
        };
        let index = args
            .iter()
            .position(|arg| arg == "--")
            .map_or(index, |end| end.min(index));
        args.splice(index..index, flags);
        crate::build_cache::apply_cargo_target_env(
            &mut env,
            worktree_id.as_ref().map(|_| Path::new(&cwd)),
        );
        let observation = if crate::signals::tracking_enabled().await {
            crate::signals::prepare(
                project_root,
                &cwd,
                agent_id,
                worktree_id.clone(),
                launch_type,
                session_id.as_deref(),
                true,
                &command,
                &mut args,
                &mut env,
            )
            .await
        } else {
            crate::signals::strip_inherited(&mut env);
            None
        };
        // A resume is a new run (C11): accepted, starting, then running.
        let run = match self.accept_run(agent_id, "resume", None).await {
            Ok(run) => run,
            Err(error) => return error,
        };
        if let Some(run) = &run {
            run.set_env(&mut env);
            if let Err(error) = run.starting().await {
                return error;
            }
        }
        // Launched or resumed for another computer: it disclaims (C14).
        let launched_by = agent_entry.launched_by.and(&launched_by);
        // A one-off command resumes as the person's shell (above).
        let plain_shell = launch_type == "terminal";
        let mut spawn_config = SpawnConfig::for_launch(
            launch_type,
            command,
            args,
            cwd,
            env,
            &launched_by,
            plain_shell,
        );
        spawn_config.cgroup_procs = run.as_ref().and_then(|run| run.cgroup_procs());

        let mut handle = match self.spawn_pty(spawn_config, launch_type).await {
            Ok(h) => h,
            Err(e) => {
                return Response::Error {
                    code: "RESUME_FAILED".into(),
                    message: format!("failed to spawn process: {e}"),
                    detail: None,
                };
            }
        };
        if let Some(run) = run
            && let Err(error) = run
                .running(
                    handle.pid,
                    handle.exit_rx.clone(),
                    self.shutdown_killed.clone(),
                )
                .await
        {
            self.pty_host
                .kill(&handle, Duration::from_secs(2))
                .await
                .ok();
            return error;
        }

        if let Some(observation) = observation {
            handle.signal_launch_id = Some(observation.launch_id());
            observation
                .with_output(handle.output_buffer.clone())
                .activate_with_sources(
                    &self.signal_states,
                    project_root,
                    &handle.cwd,
                    handle.pid,
                    handle.exit_rx.clone(),
                    self.status_channels.clone(),
                    self.native_sources.clone(),
                );
        }
        handle.screen_aware = launch_type == "claude";
        handle.project_root = Some(project_root.to_string());
        handle.name = agent_entry.name.clone();
        handle.agent_type = agent_entry.agent_type.clone();
        handle.worktree_id = worktree_id.clone();
        let pid = handle.pid;

        // Store handle in session map BEFORE writing manifest.
        // ManifestWatcher in Swift fires on manifest write and immediately
        // tries to attach — the session must already be in the map.
        self.watch_natural_exit(project_root, agent_id, handle.pid, handle.exit_rx.clone());
        self.sessions
            .lock()
            .await
            .insert(agent_id.to_string(), handle);

        // 6. Update manifest: Suspended → Running, new PID
        let aid = agent_id.to_string();
        let sid = session_id.clone();
        let pr = project_root.to_string();
        let manifest_result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(Path::new(&pr), move |mut m| {
                if let Some(agent) = m.find_agent_mut(&aid) {
                    agent.status = AgentStatus::Running;
                    agent.suspended = false;
                    // Its one-off command is not run again: it is a shell now,
                    // with no command for `pu wait` to see the end of.
                    if agent.command.take().is_some_and(|c| !c.is_empty()) {
                        agent.agent_type = "terminal".into();
                    }
                    agent.launched_by = agent.launched_by.and(&launched_by);
                    agent.pid = Some(pid);
                    agent.completed_at = None;
                    agent.exit_code = None;
                    agent.error = None;
                    agent.suspended_at = None;
                    if let Some(ref s) = sid {
                        agent.session_id = Some(s.clone());
                    }
                }
                m
            })
        })
        .await
        .unwrap_or_else(|e| Err(PuError::Io(std::io::Error::other(e))));

        if let Err(e) = manifest_result {
            // Rollback: remove session and kill process
            if let Some(handle) = self.sessions.lock().await.remove(agent_id) {
                self.pty_host
                    .kill(&handle, Duration::from_secs(2))
                    .await
                    .ok();
            }
            return Response::Error {
                code: "RESUME_FAILED".into(),
                message: format!("failed to update manifest: {e}"),
                detail: None,
            };
        }

        self.notify_status_change(project_root).await;

        Response::ResumeResult {
            agent_id: agent_id.to_string(),
            status: AgentStatus::Running,
        }
    }

    /// Construct the resume command for a given agent type.
    /// Returns Ok((command, args, session_id)) or Err(Response) on failure.
    #[allow(clippy::result_large_err)]
    pub(super) fn build_resume_command(
        &self,
        agent_type: &str,
        agent_cfg: &pu_core::types::AgentConfig,
        session_id: Option<&str>,
    ) -> Result<(String, Vec<String>, Option<String>), Response> {
        // Preserve the configured executable and wrapper prefix on resume, just
        // as on initial spawn. Resume flags belong to the wrapped agent.
        let (command, mut args) = Self::parse_agent_command(agent_cfg, agent_type)?;
        let launch_args =
            pu_core::types::resolved_launch_args(agent_type, agent_cfg.configured_launch_args());
        let mut policy_args = args.clone();
        policy_args.extend(launch_args.clone());
        crate::read_source::prepare_session_args(agent_type, &mut policy_args, "validation")
            .map_err(|e| Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: e.to_string(),
                detail: None,
            })?;
        match agent_type {
            "claude" => {
                let sid = session_id
                    .filter(|id| crate::read_source::valid_session_id(id))
                    .ok_or_else(|| Response::Error {
                        code: "RESUME_FAILED".into(),
                        message: "cannot resume Claude agent: no session_id preserved".into(),
                        detail: None,
                    })?;
                args.extend(launch_args);
                args.push("--resume".into());
                args.push(sid.to_string());
                Ok((command, args, Some(sid.to_string())))
            }
            "codex" => {
                // Top-level flags (e.g. --sandbox) must precede the subcommand
                args.extend(launch_args);
                let sid = session_id.filter(|id| crate::read_source::valid_session_id(id)).ok_or_else(|| Response::Error {
                    code: "READ_IDENTITY_UNAVAILABLE".into(), message: "cannot resume without an exact native session; bind it with pu read --session ID".into(),
                    detail: None,
                })?;
                if !args.iter().any(|arg| arg == "--no-daemon") {
                    args.push("--no-daemon".into());
                }
                args.push("resume".into());
                args.push(sid.into());
                Ok((command, args, Some(sid.into())))
            }
            "opencode" => {
                args.extend(launch_args);
                let sid = session_id.filter(|id| crate::read_source::valid_session_id(id)).ok_or_else(|| Response::Error {
                    code: "READ_IDENTITY_UNAVAILABLE".into(), message: "cannot resume without an exact native session; bind it with pu read --session ID".into(),
                    detail: None,
                })?;
                args.push("--session".into());
                args.push(sid.into());
                Ok((command, args, Some(sid.into())))
            }
            "gemini" => {
                args.extend(launch_args);
                let sid = session_id
                    .filter(|id| crate::read_source::valid_session_id(id))
                    .map(str::to_owned);
                if let Some(id) = &sid {
                    args.extend(["--resume".into(), id.clone()]);
                }
                Ok((command, args, sid))
            }
            "pi" | "copilot" => {
                args.extend(launch_args);
                // It makes the session if it never wrote one.
                let sid = session_id.filter(|id| crate::read_source::valid_session_id(id));
                let sid = match sid {
                    Some(id) => crate::read_source::prepare_session_args(agent_type, &mut args, id)
                        .map_err(|e| Response::Error {
                            code: "INVALID_ARGUMENT".into(),
                            message: e.to_string(),
                            detail: None,
                        })?,
                    None => None,
                };
                Ok((command, args, sid))
            }
            _ => {
                // Terminal / unknown: fresh shell in same directory, launched
                // with the same configured args as the initial spawn.
                args.extend(launch_args);
                Ok((command, args, None))
            }
        }
    }

    /// Remove pending inputs and session handles for the given agent IDs, then kill their
    /// PTY processes. Returns the extracted handles (for callers that need exit codes).
    /// Stop `agent_ids`' processes as `Kill` does, without the manifest write
    /// and status work after it, which can take hundreds of milliseconds on a
    /// slow disk: for a test that times something against the agents' exit
    /// (MESH-ISSUE.50).
    #[cfg(test)]
    pub(crate) async fn stop_agents_for_test(&self, agent_ids: &[String]) {
        self.kill_agents(agent_ids).await;
    }

    pub(super) async fn kill_agents(&self, agent_ids: &[String]) -> Vec<(String, AgentHandle)> {
        let _perf = crate::perf::span("kill");
        {
            let mut pending_inputs = self.pending_initial_inputs.lock().await;
            for id in agent_ids {
                pending_inputs.remove(id);
            }
        }
        for id in agent_ids {
            self.signal_states.lock().unwrap().remove(id);
        }
        let handles: Vec<(String, AgentHandle)> = {
            let mut sessions = self.sessions.lock().await;
            agent_ids
                .iter()
                .filter_map(|id| sessions.remove(id).map(|h| (id.clone(), h)))
                .collect()
        };
        // One batch: a single process-tree snapshot and one shared grace.
        let batch: Vec<&AgentHandle> = handles.iter().map(|(_, h)| h).collect();
        let results = self
            .pty_host
            .kill_many(&batch, Duration::from_secs(5))
            .await;
        for ((id, _), result) in handles.iter().zip(results) {
            if let Err(e) = result {
                tracing::debug!(agent_id = id, "kill failed: {e}");
            }
        }
        handles
    }
}

/// Marks an agent as being resumed for as long as the guard lives.
struct ResumeGuard {
    set: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    agent_id: String,
}

impl ResumeGuard {
    fn claim(
        set: &std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        agent_id: &str,
    ) -> Option<Self> {
        let mut ids = set.lock().unwrap_or_else(|e| e.into_inner());
        ids.insert(agent_id.to_string()).then(|| Self {
            set: set.clone(),
            agent_id: agent_id.to_string(),
        })
    }
}

impl Drop for ResumeGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.agent_id);
    }
}

#[cfg(test)]
mod resume_command_tests {
    use super::*;

    #[test]
    fn given_missing_or_conflicting_native_identity_should_reject_resume() {
        // given
        let engine = Engine::new();
        for kind in ["codex", "opencode"] {
            let config = pu_core::types::AgentConfig {
                driver: Default::default(),
                mode: Default::default(),
                model: Default::default(),
                name: kind.into(),
                command: kind.into(),
                prompt_flag: None,
                interactive: true,
                launch_args: Some(vec![]),
                machine_launch_args: None,
                project_command: None,
                machine_command: None,
            };
            // when / then
            assert!(engine.build_resume_command(kind, &config, None).is_err());
            let mut conflicting = config.clone();
            conflicting.launch_args = Some(vec!["--continue".into()]);
            if kind == "opencode" {
                assert!(
                    engine
                        .build_resume_command(kind, &conflicting, Some("ses_exact"))
                        .is_err()
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_wrapped_agents_should_run_wrapper_setup_on_resume() {
        // given: setup performed by a wrapper, then an executable supplied by config
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("agent-launch.sh");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nprintf 'wrapper-ready\\n'\nexec \"$@\"\n",
        )
        .unwrap();
        let engine = Engine::new();
        for (agent_type, session_id, resume_args) in [
            ("claude", Some("sess-123"), vec!["--resume", "sess-123"]),
            (
                "codex",
                Some("sess-123"),
                vec!["--no-daemon", "resume", "sess-123"],
            ),
            (
                "opencode",
                Some("ses_exact"),
                vec!["--session", "ses_exact"],
            ),
            ("pi", Some("id-1"), vec!["--session-id", "id-1"]),
            ("copilot", Some("id-1"), vec!["--session-id", "id-1"]),
            ("gemini", Some("id-1"), vec!["--resume", "id-1"]),
            ("grok", None, vec![]),
            ("gemini", None, vec![]),
        ] {
            let cfg = pu_core::types::AgentConfig {
                driver: Default::default(),
                mode: Default::default(),
                model: Default::default(),
                name: agent_type.into(),
                command: format!(
                    "/bin/sh {} /usr/bin/printf %s\\n --configured shared",
                    wrapper.display()
                ),
                prompt_flag: None,
                interactive: true,
                launch_args: Some(vec!["--first".into(), "shared".into()]),
                machine_launch_args: None,
                project_command: None,
                machine_command: None,
            };

            // when
            let (command, args, sid) = engine
                .build_resume_command(agent_type, &cfg, session_id)
                .unwrap();

            // then: config prefix and launch options precede the resume arguments
            assert_eq!(command, "/bin/sh", "{agent_type}");
            let mut expected_args = vec![
                wrapper.to_string_lossy().into_owned(),
                "/usr/bin/printf".into(),
                "%s\\n".into(),
                "--configured".into(),
                "shared".into(),
                "--first".into(),
                "shared".into(),
            ];
            expected_args.extend(resume_args.iter().map(|arg| arg.to_string()));
            assert_eq!(args, expected_args, "{agent_type}");
            assert_eq!(sid.as_deref(), session_id, "{agent_type}");
            let output = std::process::Command::new(command)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "{agent_type}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!(
                    "wrapper-ready\n--configured\nshared\n--first\nshared\n{}",
                    resume_args
                        .iter()
                        .map(|arg| format!("{arg}\n"))
                        .collect::<String>()
                ),
                "{agent_type}"
            );
        }
    }
    /// Windows: the same resume contract with a pwsh wrapper and agent.
    #[cfg(windows)]
    #[test]
    fn given_wrapped_agents_should_run_wrapper_setup_on_resume() {
        // given: setup performed by a wrapper, then an executable supplied by config
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("agent-launch.ps1");
        std::fs::write(
            &wrapper,
            "Write-Output wrapper-ready\n$agent, $rest = $args\n& $agent @rest\nexit $LASTEXITCODE\n",
        )
        .unwrap();
        let agent = dir.path().join("agent.ps1");
        std::fs::write(&agent, "$args | ForEach-Object { $_ }\n").unwrap();
        let engine = Engine::new();
        for (agent_type, session_id, resume_args) in [
            ("claude", Some("sess-123"), vec!["--resume", "sess-123"]),
            (
                "codex",
                Some("sess-123"),
                vec!["--no-daemon", "resume", "sess-123"],
            ),
            (
                "opencode",
                Some("ses_exact"),
                vec!["--session", "ses_exact"],
            ),
        ] {
            let cfg = pu_core::types::AgentConfig {
                driver: None,
                mode: None,
                model: None,
                name: agent_type.into(),
                command: format!(
                    "pwsh -NoProfile -File {} pwsh -NoProfile -File {} --configured shared",
                    wrapper.display(),
                    agent.display()
                ),
                prompt_flag: None,
                interactive: true,
                launch_args: Some(vec!["--first".into(), "shared".into()]),
                machine_launch_args: None,
                project_command: None,
                machine_command: None,
            };

            // when
            let (command, args, sid) = engine
                .build_resume_command(agent_type, &cfg, session_id)
                .unwrap();

            // then: config prefix and launch options precede the resume arguments
            assert_eq!(command, "pwsh", "{agent_type}");
            let mut expected_args = vec![
                "-NoProfile".to_string(),
                "-File".into(),
                wrapper.to_string_lossy().into_owned(),
                "pwsh".into(),
                "-NoProfile".into(),
                "-File".into(),
                agent.to_string_lossy().into_owned(),
                "--configured".into(),
                "shared".into(),
                "--first".into(),
                "shared".into(),
            ];
            expected_args.extend(resume_args.iter().map(|arg| arg.to_string()));
            assert_eq!(args, expected_args, "{agent_type}");
            assert_eq!(sid.as_deref(), session_id, "{agent_type}");
            let output = std::process::Command::new(command)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(0),
                "{agent_type}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
                format!(
                    "wrapper-ready\n--configured\nshared\n--first\nshared\n{}\n",
                    resume_args.join("\n")
                ),
                "{agent_type}"
            );
        }
    }
}

#[cfg(test)]
mod bare_launch_resume_tests {
    use pu_core::protocol::{Request, Response, SuspendTarget};
    use pu_core::types::AgentLocation;

    use super::*;

    /// Spawn a root terminal agent whose config carries launch args, then
    /// suspend and resume it. Returns the manifest entry's `bare_launch` flag
    /// and the resumed process's argv as `ps` reports it.
    async fn spawn_suspend_resume(no_auto: bool) -> (bool, String) {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let pr = root.to_string_lossy().to_string();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        // `LAUNCH_ARG` stands in for any configured launch arg (project or machine).
        std::fs::write(
            pu_core::paths::config_path(&root),
            format!(
                "agents:\n  terminal:\n    name: terminal\n    command: shell\n    launchArgs: {LAUNCH_ARG}\n"
            ),
        )
        .unwrap();
        let agent_id = match engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: None,
                project_root: pr.clone(),
                prompt: String::new(),
                agent: "terminal".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto,
                extra_args: vec![],
                plan_mode: false,
                no_trigger: true,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
            })
            .await
        {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        };
        engine
            .handle_request(Request::Suspend {
                project_root: pr.clone(),
                target: SuspendTarget::Agent(agent_id.clone()),
            })
            .await;
        let resumed = engine
            .handle_request(Request::Resume {
                project_root: pr.clone(),
                agent_id: agent_id.clone(),
                op_id: None,
            })
            .await;
        assert!(
            matches!(resumed, Response::ResumeResult { .. }),
            "{resumed:?}"
        );
        let m = manifest::read_manifest(&root).unwrap();
        let Some(AgentLocation::Root(agent)) = m.find_agent(&agent_id) else {
            panic!("agent missing from manifest");
        };
        let pid = agent.pid.expect("resumed agent has a pid");
        // Read the command line once the process has settled into it: just after a
        // resume, `ps` can still report a transitional one (bare `bash`), with the
        // launch args not yet visible. A no-auto resume never shows them, so it
        // just reads the final value after the same wait.
        let mut argv = resumed_argv(pid);
        for _ in 0..40 {
            if has_launch_arg(&argv) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            argv = resumed_argv(pid);
        }
        let bare = agent.bare_launch;
        engine.kill_agents(&[agent_id]).await;
        (bare, argv)
    }

    #[test]
    fn given_a_rename_should_signal_status_before_refreshing_the_context_note() {
        // One thread for disk work, so holding it holds the note back.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(async {
                // given: a renamed root agent with no context note yet
                let temp = tempfile::tempdir().unwrap();
                let root = pu_core::canon::canonicalize(temp.path()).unwrap();
                let project_root = root.display().to_string();
                let engine = Engine::new();
                engine
                    .handle_request(Request::Init {
                        project_root: project_root.clone(),
                    })
                    .await;
                let agent_id = "ag-renamex1";
                let manifest = pu_core::manifest::update_manifest(&root, |mut m| {
                    m.agents.insert(
                        agent_id.into(),
                        serde_json::from_value(serde_json::json!({
                            "id": agent_id, "name": "New", "agentType": "claude",
                            "status": "running", "prompt": "", "startedAt": "2026-01-01T00:00:00Z",
                        }))
                        .unwrap(),
                    );
                    m
                })
                .unwrap();
                let note = pu_core::paths::pu_dir(&root)
                    .join("agent-context")
                    .join(format!("{agent_id}.md"));
                let mut changes = engine.status_change_receiver(&project_root).await;

                // when: its name is published while disk work is held up
                let (release, held) = std::sync::mpsc::channel::<()>();
                tokio::task::spawn_blocking(move || held.recv());
                let publish = engine.publish_name(&project_root, agent_id, &manifest);
                tokio::pin!(publish);
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    tokio::select! {
                        biased;
                        _ = &mut publish => panic!("published without its note"),
                        signal = changes.recv() => signal.unwrap(),
                    }
                })
                .await
                .expect("the status signal waited for the context note");

                // then: the note still follows with the new name
                assert!(!note.exists());
                release.send(()).unwrap();
                assert!(publish.await);
                assert!(std::fs::read_to_string(&note).unwrap().contains("\"New\""));
            });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_renamed_claude_terminal_should_receive_current_context_on_resume() {
        use std::{os::unix::fs::PermissionsExt, time::Duration};
        let temp = tempfile::tempdir().unwrap();
        let root = pu_core::canon::canonicalize(temp.path())
            .unwrap()
            .join("project");
        std::fs::create_dir(&root).unwrap();
        let project_root = root.display().to_string();
        let instructions = root.join("CLAUDE.md");
        std::fs::write(&instructions, "User-authored instruction").unwrap();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: project_root.clone(),
            })
            .await;
        let executable = temp.path().join("claude");
        std::fs::write(&executable, r#"#!/bin/sh
case "$1" in
  --help) echo stream-json; exit ;;
  --version) echo 'Claude Code 2.1.334'; exit ;;
esac
printf '%s\n' "$PU_AGENT_ID" "$PU_PROJECT_ROOT" "$PU_AGENT_CONTEXT" "$@" > "$PU_PROJECT_ROOT/capture"
cp "$PU_AGENT_CONTEXT" "$PU_PROJECT_ROOT/delivered"
exec /bin/cat
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            pu_core::paths::config_path(&root),
            format!(
                "agents:\n  claude:\n    name: claude\n    command: {}\n",
                executable.display()
            ),
        )
        .unwrap();

        let result = engine
            .handle_request(Request::Spawn {
                project_root: project_root.clone(),
                prompt: String::new(),
                agent: "claude".into(),
                name: Some("Original".into()),
                root: true,
                mode: Some(pu_core::types::AgentMode::Terminal),
                no_trigger: true,
                prefer_chat: Default::default(),
                base: None,
                worktree: None,
                command: None,
                no_auto: true,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
            })
            .await;
        let Response::SpawnResult { agent_id, .. } = result else {
            panic!("{result:?}");
        };
        let delivered = root.join("delivered");
        let wait_for_delivery = || async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(note) = std::fs::read_to_string(&delivered)
                        && note.ends_with('\n')
                    {
                        return note;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
        };
        assert!(wait_for_delivery().await.contains("You are \"Original\""));
        let capture = root.join("capture");
        let args = std::fs::read_to_string(&capture).unwrap();
        let mut lines = args.lines();
        assert_eq!(lines.next(), Some(agent_id.as_str()));
        assert_eq!(lines.next(), Some(project_root.as_str()));
        let context = lines.next().unwrap();
        assert!(context.ends_with(&format!(".pu/agent-context/{agent_id}.md")));
        assert!(args.contains(&format!("--append-system-prompt-file\n{context}\n")));
        let result = engine
            .handle_request(Request::Suspend {
                project_root: project_root.clone(),
                target: SuspendTarget::Agent(agent_id.clone()),
            })
            .await;
        assert!(
            matches!(result, Response::SuspendResult { .. }),
            "{result:?}"
        );
        engine
            .handle_request(Request::Rename {
                project_root: project_root.clone(),
                agent_id: agent_id.clone(),
                name: "Changed".into(),
            })
            .await;
        std::fs::remove_file(&delivered).unwrap();
        let result = engine
            .handle_request(Request::Resume {
                project_root,
                agent_id: agent_id.clone(),
                op_id: None,
            })
            .await;
        assert!(
            matches!(result, Response::ResumeResult { .. }),
            "{result:?}"
        );
        assert!(
            wait_for_delivery()
                .await
                .contains(&format!("You are \"Changed\" (\"{agent_id}\")"))
        );
        let args = std::fs::read_to_string(capture).unwrap();
        assert!(args.contains("--resume\n"));
        assert!(args.contains("--system-prompt-snapshot\noff\n"));
        assert_eq!(
            std::fs::read_to_string(instructions).unwrap(),
            "User-authored instruction"
        );
        engine.kill_agents(&[agent_id]).await;
    }

    /// A launch arg the login shell accepts and keeps running with.
    #[cfg(unix)]
    const LAUNCH_ARG: &str = "-i";
    #[cfg(windows)]
    const LAUNCH_ARG: &str = "-NoLogo";

    /// The resumed process's argv as `ps` reports it.
    #[cfg(unix)]
    fn resumed_argv(pid: u32) -> String {
        let ps = std::process::Command::new("ps")
            .args(["-o", "args=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&ps.stdout).trim().to_string()
    }

    /// The resumed process's command line (Windows has no `ps`).
    #[cfg(windows)]
    fn resumed_argv(pid: u32) -> String {
        crate::os::process_command(pid).expect("resumed agent is running")
    }

    fn has_launch_arg(argv: &str) -> bool {
        argv.split_whitespace().skip(1).any(|arg| arg == LAUNCH_ARG)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_no_auto_spawn_should_resume_without_configured_launch_args() {
        // given / when
        let (bare, argv) = spawn_suspend_resume(true).await;
        // then
        assert!(bare, "--no-auto should persist on the manifest entry");
        assert!(!has_launch_arg(&argv), "resumed with launch args: {argv}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_default_spawn_should_resume_with_configured_launch_args() {
        // given / when
        let (bare, argv) = spawn_suspend_resume(false).await;
        // then — control: the check above would catch leaked args
        assert!(!bare);
        assert!(has_launch_arg(&argv), "resumed without launch args: {argv}");
    }
}

#[cfg(all(test, unix))]
mod batch_kill_tests {
    use pu_core::protocol::{KillTarget, Request, Response};
    use std::time::{Duration, Instant};

    /// PERF-AG-6: killing five agents has them all exited and reported
    /// within the 1s budget.
    #[tokio::test]
    async fn given_five_agents_to_kill_should_have_all_exited_and_reported_within_one_second() {
        let (engine, first, tmp) =
            crate::test_helpers::init_and_spawn_command(Some("/bin/sleep 60")).await;
        let root = tmp.path().join("project").to_string_lossy().into_owned();
        let mut ids = vec![first];
        for _ in 0..4 {
            let spawned = engine
                .handle_request(
                    serde_json::from_value(serde_json::json!({
                        "type": "spawn", "project_root": root, "root": true,
                        "agent": "terminal", "prompt": "", "no_trigger": true,
                        "command": "/bin/sleep 60",
                    }))
                    .unwrap(),
                )
                .await;
            let Response::SpawnResult { agent_id, .. } = spawned else {
                panic!("expected a spawn, got {spawned:?}");
            };
            ids.push(agent_id);
        }
        let handles: Vec<_> = {
            let sessions = engine.sessions.lock().await;
            ids.iter().map(|id| sessions[id].exit_rx.clone()).collect()
        };

        let started = Instant::now();
        let killed = engine
            .handle_request(Request::Kill {
                project_root: root,
                target: KillTarget::All,
                exclude: Vec::new(),
            })
            .await;
        let elapsed = started.elapsed();

        let Response::KillResult {
            mut killed,
            exit_codes,
            ..
        } = killed
        else {
            panic!("expected a kill result, got {killed:?}");
        };
        killed.sort();
        ids.sort();
        assert_eq!(killed, ids);
        assert!(exit_codes.values().all(Option::is_some), "{exit_codes:?}");
        assert!(handles.iter().all(|exit| exit.borrow().is_some()));
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }
}

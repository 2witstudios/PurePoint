use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use pu_core::config;
use pu_core::error::PuError;
use pu_core::manifest;
use pu_core::naming;
use pu_core::protocol::{ChatSupport, Permission, Response};
use pu_core::roles::Access;
use pu_core::types::{AgentEntry, AgentMode, AgentStatus, WorktreeEntry, WorktreeStatus};
use pu_core::worktree_layout::WorktreeLayout;

use crate::principal::{Launcher, Principal};
use crate::roles;

use super::SpawnParams;
use super::worktree_ops::WorktreeBase;
use crate::git;
use crate::pty_manager::SpawnConfig;

use super::Engine;

/// The commit `base` names in `root`, recorded as a run's source commit so a
/// restart can tell whether its worktree gained commits.
async fn resolve_commit(root: &Path, base: &str) -> Option<String> {
    let output = tokio::process::Command::from(pu_core::git_env::git())
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{base}^{{commit}}"))
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub(super) fn resolve_spawn_mode(
    requested: Option<AgentMode>,
    configured: Option<AgentMode>,
    terminal_only: bool,
    support: ChatSupport,
) -> Option<AgentMode> {
    if terminal_only {
        return (requested != Some(AgentMode::Chat)).then_some(AgentMode::Terminal);
    }
    match (requested.or(configured), support) {
        (Some(AgentMode::Terminal), _) => Some(AgentMode::Terminal),
        (_, ChatSupport::Supported) => Some(AgentMode::Chat),
        (None, _) => Some(AgentMode::Terminal),
        (Some(AgentMode::Chat), _) => None,
    }
}

/// A chat agent ready to be recorded: everything `handle_spawn` resolved
/// before the point where a terminal agent would get its PTY.
pub(super) struct ChatSpawn {
    pub project_root: String,
    pub agent_cfg: pu_core::types::AgentConfig,
    pub agent_id: String,
    pub agent_name: String,
    pub naming: Option<pu_core::types::Naming>,
    pub agent_type: String,
    pub prompt: String,
    pub cwd: String,
    pub worktree_id: Option<String>,
    pub created_worktree: bool,
    pub base_branch: String,
    pub parent_worktree_id: Option<String>,
    pub session_id: Option<String>,
    pub extra_args: Vec<String>,
    pub plan_mode: bool,
    pub triggers: Vec<pu_core::types::TriggerSpec>,
    pub bare_launch: bool,
    pub placement: Option<pu_core::types::SpawnPlacement>,
    /// Open an existing native session, or a fork of one, instead of a new one.
    pub origin: Option<pu_core::conversation::SessionOrigin>,
    /// The mode it starts in: that of the chat it was made from.
    pub current_mode: Option<String>,
    /// Launched for another computer in the mesh (MESH-BRIDGE): on macOS
    /// the host process disclaims responsibility.
    pub launched_by: Launcher,
    /// What it may do.
    pub access: Arc<Access>,
}

impl Engine {
    /// Record a chat agent and start its process, submitting a prompt if supplied.
    pub(super) async fn spawn_chat(&self, spawn: ChatSpawn) -> Response {
        let ChatSpawn {
            project_root,
            agent_cfg,
            agent_id,
            agent_name,
            naming,
            agent_type,
            prompt,
            cwd,
            worktree_id,
            created_worktree,
            base_branch,
            parent_worktree_id,
            session_id,
            extra_args,
            plan_mode,
            triggers,
            bare_launch,
            placement,
            origin,
            current_mode,
            launched_by,
            access,
        } = spawn;
        // Reject missing working directories before recording the chat.
        if !Path::new(&cwd).is_dir() {
            let what = worktree_id
                .as_deref()
                .map_or_else(|| cwd.clone(), |id| format!("worktree {id}"));
            // A worktree this spawn made, gone already: undo it as any other
            // failure would, so its branch cannot block a retry. One it did
            // not make is left alone.
            if created_worktree {
                let root_path = Path::new(&project_root);
                if let Some(id) = worktree_id.as_deref() {
                    // Git still registers it; forget this worktree alone.
                    let _git = self.lock_worktree_git(root_path).await;
                    if let Ok(layout) = WorktreeLayout::for_project(root_path) {
                        let gone = layout.new_path(id);
                        let _ = git::unregister_missing_worktree(root_path, &gone).await;
                    }
                }
                self.rollback_worktree(
                    root_path,
                    worktree_id.as_deref(),
                    Some(&format!("pu/{agent_name}")),
                )
                .await;
            }
            return Response::Error {
                code: "SPAWN_FAILED".into(),
                message: format!("{what} does not exist"),
                detail: None,
            };
        }
        let root_path = Path::new(&project_root);
        let rollback_branch = created_worktree.then(|| format!("pu/{agent_name}"));
        let mut agent_entry = AgentEntry {
            mode: pu_core::types::AgentMode::Chat,
            signal: None,
            id: agent_id.clone(),
            name: agent_name.clone(),
            naming,
            agent_type,
            status: AgentStatus::Running,
            prompt: Some(prompt.clone()),
            started_at: chrono::Utc::now(),
            completed_at: None,
            exit_code: None,
            error: None,
            pid: None,
            session_id,
            suspended_at: None,
            suspended: false,
            command: None,
            plan_mode,
            triggers: Vec::new(),
            trigger_revision: 0,
            trigger_turn: None,
            trigger_summary: None,
            pull_request: None,
            bare_launch,
            has_chat_launch_args: !extra_args.is_empty(),
            placement,
            launched_by: launched_by.by.clone(),
            started_by: launched_by.agents.clone(),
            role: access.name().map(str::to_owned),
        };
        if !triggers.is_empty() {
            agent_entry.trigger_turn = Some(String::new());
        }
        for spec in triggers {
            super::trigger_state::add(&mut agent_entry, spec, !prompt.trim().is_empty());
        }
        if let Some(origin) = &origin
            && let Err(e) = Self::save_chat_origin(root_path, &agent_id, origin).await
        {
            return Response::Error {
                code: "SPAWN_FAILED".into(),
                message: format!("failed to save which session to open: {e}"),
                detail: None,
            };
        }
        // Until the session is registered, nothing else removes the origin
        // of an agent that never started.
        let forget_origin = async || {
            if origin.is_some() {
                let _ = tokio::fs::remove_file(Self::chat_origin_path(root_path, &agent_id)).await;
            }
        };
        let given = self.roles.give(&agent_id, &access).await;
        let launch = async {
            given?;
            self.note_a_start(&agent_id, &launched_by, false)?;
            self.chat_launch(
                &project_root,
                &agent_cfg,
                &agent_entry,
                &cwd,
                worktree_id.as_deref(),
                &extra_args,
            )
            .await
        };
        let launch = match launch.await {
            Ok(launch) => launch,
            Err(e) => {
                self.roles.forget(&agent_id).await;
                self.forget_said(std::slice::from_ref(&agent_id));
                forget_origin().await;
                if created_worktree {
                    self.rollback_worktree(
                        root_path,
                        worktree_id.as_deref(),
                        rollback_branch.as_deref(),
                    )
                    .await;
                }
                return e;
            }
        };
        let has_trigger = !agent_entry.triggers.is_empty();
        // In the map before the manifest names it, so a client that reacts to
        // the manifest write finds the session. Its triggers are read from the
        // manifest, so they wait for that write.
        let session = match self.open_chat(
            &project_root,
            &agent_id,
            launch,
            None,
            false,
            naming.is_none(),
        ) {
            Ok(session) => session,
            Err(error) => {
                forget_origin().await;
                if created_worktree {
                    self.rollback_worktree(
                        root_path,
                        worktree_id.as_deref(),
                        rollback_branch.as_deref(),
                    )
                    .await;
                }
                return error;
            }
        };
        if let Some(mode) = current_mode {
            session.start_in_mode(mode).await;
        }
        self.attach_routes(&agent_entry.agent_type, &project_root, &cwd, &session)
            .await;

        let undo_unregistered = async |message: String| {
            self.remove_chats(&project_root, std::slice::from_ref(&agent_id))
                .await;
            if created_worktree {
                self.rollback_worktree(
                    root_path,
                    worktree_id.as_deref(),
                    rollback_branch.as_deref(),
                )
                .await;
            }
            Response::Error {
                code: "SPAWN_FAILED".into(),
                message,
                detail: None,
            }
        };
        if !extra_args.is_empty()
            && let Err(e) =
                Self::save_chat_args(Self::chat_args_path(root_path, &agent_id), extra_args).await
        {
            return undo_unregistered(format!("failed to save chat launch arguments: {e}")).await;
        }

        let wt_id_for_manifest = worktree_id.clone();
        let agent_id_clone = agent_id.clone();
        let manifest_root = root_path.to_path_buf();
        let manifest_cwd = cwd.clone();
        let manifest_result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(&manifest_root, move |mut m| {
                if let Some(ref wt_id) = wt_id_for_manifest {
                    let wt_entry =
                        m.worktrees
                            .entry(wt_id.clone())
                            .or_insert_with(|| WorktreeEntry {
                                id: wt_id.clone(),
                                name: agent_name.clone(),
                                path: manifest_cwd.clone(),
                                branch: format!("pu/{agent_name}"),
                                base_branch: Some(base_branch.clone()),
                                parent_worktree_id,
                                status: WorktreeStatus::Active,
                                agents: IndexMap::new(),
                                created_at: chrono::Utc::now(),
                                merged_at: None,
                                error: None,
                            });
                    wt_entry.agents.insert(agent_id_clone, agent_entry);
                } else {
                    m.agents.insert(agent_id_clone, agent_entry);
                }
                m
            })
        })
        .await
        .unwrap_or_else(|e| Err(PuError::Io(std::io::Error::other(e))));

        if let Err(e) = manifest_result {
            return undo_unregistered(format!("failed to update manifest: {e}")).await;
        }
        if has_trigger {
            self.watch_chat_triggers(&session);
        }
        // A confined chat is told whose words these are: only the person's may
        // bring files or be a command.
        let the_persons = access.is_confined() && launched_by.agents.is_empty();
        let first = pu_core::conversation::UserMessage {
            sender: the_persons.then(|| {
                pu_core::conversation::Sender::from_source(pu_core::conversation::SenderSource::Ui)
            }),
            text: prompt.clone(),
            ..Default::default()
        };
        if !first.text.trim().is_empty()
            && let Err(e) = session.send_message(first).await
        {
            let mut message = e.to_string();
            if let Some(id) = worktree_id.as_deref().filter(|_| created_worktree) {
                // The child is already registered, so undo it through the
                // normal removal path. Its gate is distinct from the parent's
                // shared gate held by the spawn, and deletion never pushes here.
                let removed = self
                    .handle_delete_worktree(&project_root, id, false, None)
                    .await;
                match removed {
                    Response::DeleteWorktreeResult {
                        directory_removed: true,
                        branch_deleted: true,
                        error: None,
                        ..
                    } => {}
                    Response::DeleteWorktreeResult {
                        error: Some(error), ..
                    }
                    | Response::Error { message: error, .. } => {
                        message.push_str(&format!("; cleanup of worktree {id} failed: {error}"));
                    }
                    _ => message.push_str(&format!(
                        "; PurePoint could not finish removing worktree {id} and its local branch"
                    )),
                }
            } else {
                let pr = project_root.clone();
                let id = agent_id.clone();
                let removed = tokio::task::spawn_blocking(move || {
                    manifest::update_manifest(Path::new(&pr), move |mut m| {
                        m.agents.shift_remove(&id);
                        for wt in m.worktrees.values_mut() {
                            wt.agents.shift_remove(&id);
                        }
                        m
                    })
                })
                .await
                .unwrap_or_else(|error| Err(PuError::Io(std::io::Error::other(error))));
                if let Err(error) = removed {
                    message.push_str(&format!("; cleanup of agent {agent_id} failed: {error}"));
                }
                self.remove_chats(&project_root, std::slice::from_ref(&agent_id))
                    .await;
                self.notify_status_change(&project_root).await;
            }
            return Response::Error {
                code: "SPAWN_FAILED".into(),
                message,
                detail: None,
            };
        }
        if prompt.trim().is_empty() {
            let activity = self.project_activity_lock(&project_root);
            #[cfg(test)]
            let probe = self.early_chat_start_probe.lock().unwrap().take();
            tokio::spawn(async move {
                // Removal can win the lock after Spawn returns. Retiring the
                // session then disables this deferred start.
                let permit = activity.lock_owned();
                #[cfg(test)]
                let (permit, finished) = if let Some((waiting, finished)) = probe {
                    use std::future::Future;
                    use std::task::Poll;
                    tokio::pin!(permit);
                    let first =
                        std::future::poll_fn(|cx| Poll::Ready(permit.as_mut().poll(cx))).await;
                    let _ = waiting.send(first.is_pending());
                    let permit = match first {
                        Poll::Pending => permit.await,
                        Poll::Ready(permit) => permit,
                    };
                    (permit, Some(finished))
                } else {
                    (permit.await, None)
                };
                #[cfg(not(test))]
                let permit = permit.await;
                session.start_early().await;
                drop(permit);
                #[cfg(test)]
                if let Some(finished) = finished {
                    let _ = finished.send(());
                }
            });
        }
        self.notify_status_change(&project_root).await;
        Response::SpawnResult {
            worktree_id,
            agent_id,
            status: AgentStatus::Running,
            missing_env: Vec::new(),
            env_files_not_copied: Vec::new(),
        }
    }

    pub(super) async fn handle_spawn_shell(&self, cwd: &str, principal: &Principal) -> Response {
        let shell = crate::os::login_shell();
        let agent_id = pu_core::id::agent_id();

        let mut env = self.terminal_env().await;
        env.extend(self.callers.environment(principal));
        if let Err(refused) = self.note_a_start(&agent_id, &principal.launcher(), true) {
            return refused;
        }
        let spawn_config = SpawnConfig {
            args: crate::os::interactive_shell_args(&shell),
            command: shell,
            cwd: cwd.to_string(),
            env,
            env_remove: vec![],
            cols: 120,
            rows: 40,
            cgroup_procs: None,
            disclaim: crate::run_responsibility::disclaims(&principal.launched_by()),
            low_priority: false,
        };

        let handle = match self.pty_host.spawn_terminal(spawn_config).await {
            Ok(h) => h,
            Err(e) => {
                return Response::Error {
                    code: "SPAWN_FAILED".into(),
                    message: format!("failed to spawn shell: {e}"),
                    detail: None,
                };
            }
        };

        let registered = (self.callers).register_shell(handle.pid, &agent_id, principal);

        // Start exit monitor (cleans up session map when shell exits)
        let exit_rx = handle.exit_rx.clone();
        let sessions = self.sessions.clone();
        let aid = agent_id.clone();
        let engine = self.mesh_self.get().cloned();
        tokio::spawn(async move {
            let mut rx = exit_rx;
            while rx.changed().await.is_ok() {
                if rx.borrow().is_some() {
                    break;
                }
            }
            drop(registered);
            sessions.lock().await.remove(&aid);
            if let Some(engine) = engine.and_then(|engine| engine.upgrade()) {
                engine.forget_said(&[aid]);
            }
        });

        self.sessions.lock().await.insert(agent_id.clone(), handle);

        Response::SpawnResult {
            worktree_id: None,
            agent_id,
            status: AgentStatus::Running,
            missing_env: Vec::new(),
            env_files_not_copied: Vec::new(),
        }
    }

    pub(super) async fn handle_spawn(&self, params: SpawnParams) -> Response {
        let SpawnParams {
            project_root,
            prompt,
            agent_type,
            name,
            base,
            parent_worktree_id,
            root,
            worktree,
            terminal_command,
            no_auto,
            extra_args,
            plan_mode,
            trigger,
            placement,
            mode,
            fetch_base,
            base_commit,
            launched_by,
            role,
        } = params;
        let _perf = crate::perf::span("spawn");
        // The project lock orders spawns against project removal. Removal
        // already queued wins here; one that comes later is caught when the
        // agent is published (below). Preparing the agent (its worktree and
        // process) holds no project lock, so a swarm's spawns overlap.
        if let Some(error) = self.project_removed_after_activity(&project_root).await {
            return error;
        }
        let root_path = Path::new(&project_root);
        let root_cwd = match self.verify_root_agent_cwd(&project_root).await {
            Ok(cwd) => cwd,
            Err(error) => return error,
        };

        let manifest = match self.read_manifest_async(&project_root).await {
            Ok(manifest) => manifest,
            Err(error) => return Self::error_response(&error),
        };

        // Resolve agent config (strict: surface YAML parse errors)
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
        let unnamed = agent_type.is_empty();
        let agent_type = if unnamed {
            cfg.default_agent.clone()
        } else {
            agent_type
        };
        let agent_cfg = match config::resolve_agent(&cfg, &agent_type) {
            Some(c) => c.clone(),
            None => {
                let message = if unnamed {
                    format!("unknown agent type: '{agent_type}' (defaultAgent in config.yaml)")
                } else {
                    format!("unknown agent type: {agent_type}")
                };
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message,
                    detail: None,
                };
            }
        };

        let shell = agent_type == "terminal"
            || terminal_command
                .as_deref()
                .is_some_and(|command| !command.trim().is_empty());
        if shell && !launched_by.access.allows(Permission::TerminalInput) {
            return roles::refuse(&launched_by.access, Permission::TerminalInput);
        }
        let by = &launched_by;
        // Before its role is read: what is chosen from here on counts for it.
        // Once a choice is counted, what the file said before isn't approved.
        // Without a role none of it counts, and what can't be read there stops
        // nobody.
        let role_name = role.as_deref();
        let lowerings = match self.own_tools().lowerings() {
            Ok(lowerings) => lowerings,
            Err(_) if role_name.is_none() && by.access.is_full() => 0,
            Err(refused) => return *refused,
        };
        let settled = roles::settle(&self.roles, &project_root, role_name, by, shell, lowerings);
        let access = match settled.await {
            Ok(access) => access,
            Err(refused) => return refused,
        };
        if access.is_confined() {
            let set_up = no_auto || !extra_args.is_empty() || mode == Some(AgentMode::Terminal);
            if set_up {
                return super::chat::cannot_confine(
                    &access,
                    "it starts as it is set up: leave out its arguments and `--terminal`",
                );
            }
            if let Err(refused) = super::chat::confinable(&access, &agent_type, &agent_cfg) {
                return refused;
            }
        }
        // A confined agent is a chat or nothing.
        let mode = access.is_confined().then_some(AgentMode::Chat).or(mode);

        let mut terminal_only = agent_type == "terminal"
            || terminal_command
                .as_deref()
                .is_some_and(|command| !command.is_empty());
        let asked = mode.or(agent_cfg.mode);
        let automatic_chat =
            asked.is_none() && !terminal_only && Self::chat_driver(&agent_cfg, &agent_type).is_ok();
        let mut argument_reason = None;
        let health = if !terminal_only && asked != Some(AgentMode::Terminal) {
            match Self::prepare_chat_command(&agent_cfg, &agent_type, no_auto, &extra_args) {
                Ok(_) => Some(self.agent_health(&agent_type, &agent_cfg, root_cwd).await),
                Err(Response::Error {
                    code,
                    message,
                    detail: _,
                }) if mode == Some(AgentMode::Chat) => {
                    return Response::Error {
                        code,
                        message: format!(
                            "cannot spawn '{agent_type}' as a chat: {message}. Use --terminal."
                        ),
                        detail: None,
                    };
                }
                Err(error) if mode == Some(AgentMode::Chat) => return error,
                Err(error) => {
                    if let Response::Error { message, .. } = error {
                        argument_reason = Some(message);
                    }
                    terminal_only = true;
                    None
                }
            }
        } else {
            None
        };
        let support = health
            .as_ref()
            .map_or(ChatSupport::None, |health| health.chat);
        let Some(mode) = resolve_spawn_mode(mode, agent_cfg.mode, terminal_only, support) else {
            let reason = match health {
                None => "a terminal agent or command requires a terminal".to_owned(),
                Some(health) if !health.installed => {
                    "the agent program is not installed or could not be located".into()
                }
                Some(health) if support == ChatSupport::Unsupported => {
                    let version = health.version.as_deref();
                    super::chat::too_old_for_chat(&agent_type, &agent_cfg, version).unwrap_or_else(
                        || {
                            format!(
                                "the installed program ({}) does not support the chat protocol",
                                version.unwrap_or("unknown version")
                            )
                        },
                    )
                }
                Some(health) => health.chat_fallback_reason.unwrap_or_else(|| {
                    "the installed program's chat support could not be confirmed".into()
                }),
            };
            return Response::Error {
                code: if terminal_only {
                    "INVALID_ARGUMENT"
                } else {
                    "SPAWN_FAILED"
                }
                .into(),
                message: format!(
                    "cannot spawn '{agent_type}' as a chat: {reason}. Use --terminal to open a terminal."
                ),
                detail: None,
            };
        };

        if automatic_chat {
            let health_reason = health
                .as_ref()
                .and_then(|health| health.chat_fallback_reason.as_deref());
            let reason = argument_reason.as_deref().or(health_reason);
            if let Some(reason) = reason {
                tracing::warn!(%project_root, %agent_type, %reason, "default agent mode fell back to terminal");
            }
            // Reports can recompute trusted programs and configured arguments.
            // A one-off override affects only the daemon log for that spawn.
            if extra_args.is_empty() && !no_auto {
                let key = (
                    project_root.clone(),
                    agent_type.clone(),
                    agent_cfg.command.clone(),
                );
                let mut reasons = self
                    .chat_fallbacks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let project_probe = super::chat::command_chosen_by_project(&agent_type, &agent_cfg)
                    && health.as_ref().is_some_and(|health| health.installed);
                if project_probe && let Some(reason) = health_reason {
                    reasons.insert(key, reason.to_owned());
                } else {
                    reasons.remove(&key);
                }
            }
        }

        let triggers = match &trigger {
            None => Vec::new(),
            Some(_) if !mode.is_chat() => {
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: "triggers are for chats, and this agent starts in a terminal".into(),
                    detail: None,
                };
            }
            Some(preset) => match self.resolve_preset(&project_root, preset).await {
                Ok(triggers) => {
                    let allowed = super::triggers::checks_allowed(&access, root_path, &triggers);
                    if let Err(refused) = allowed {
                        return *refused;
                    }
                    triggers
                }
                Err(refused) => return *refused,
            },
        };

        // Home IDs use a distinct namespace so a pairing bridge can fence
        // conversation operations before forwarding an unscoped agent request.
        let agent_id = if self.is_machine_home(&project_root) {
            format!("ag-home-{}", pu_core::id::session_id())
        } else {
            pu_core::id::agent_id()
        };
        let creating_new_worktree = !root && worktree.is_none();
        let is_terminal = agent_type == "terminal"
            || terminal_command
                .as_deref()
                .is_some_and(|command| !command.trim().is_empty());
        let chosen = name.filter(|name| !name.trim().is_empty());
        let naming = (chosen.is_none() && !is_terminal).then_some(pu_core::types::Naming::Pending);
        let mut numbered = false;
        let agent_name = if creating_new_worktree {
            // Worktree spawns require a user-provided name (becomes the branch slug)
            let Some(raw) = chosen else {
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: "worktree spawn requires a name".into(),
                    detail: None,
                };
            };
            let normalized = pu_core::id::normalize_worktree_name(&raw);
            if normalized.is_empty() {
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: "worktree spawn requires a name".into(),
                    detail: None,
                };
            }
            normalized
        } else if let Some(name) = chosen {
            name
        } else if !is_terminal {
            naming::placeholder(&agent_type)
        } else if let Some(name) = terminal_command.as_deref().and_then(naming::command) {
            name
        } else {
            numbered = true;
            naming::terminal(&manifest)
        };
        // Normalize empty command to None
        let terminal_command = terminal_command.filter(|c| !c.trim().is_empty());

        // Plan mode is asked for in the prompt, so it needs a prompt-driven agent.
        // Reject early for terminal agents or terminal_command spawns where the
        // prefix would be meaningless or actively harmful.
        if plan_mode
            && !mode.is_chat()
            && (prompt.is_empty() || terminal_command.is_some() || agent_type == "terminal")
        {
            return Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: "plan mode requires a prompt-driven non-terminal agent".into(),
                detail: None,
            };
        }

        // Refused here: a chat that cannot plan would be saved and never open.
        if plan_mode
            && mode.is_chat()
            && let Some(name) = super::chat::cannot_plan(&agent_type, &agent_cfg)
        {
            return Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: format!(
                    "cannot spawn '{agent_type}' with --plan: {name} is not known to have a plan mode in chat. Leave out --plan, or use --terminal, where the prompt asks for a plan."
                ),
                detail: None,
            };
        }

        // In a terminal, plan mode is asked for in the prompt, which keeps the configured
        // launch args as the base rather than adding a conflicting CLI flag.
        let prompt = if plan_mode && !mode.is_chat() {
            Self::plan_prompt(&agent_type, &prompt)
        } else {
            prompt
        };
        let prompt = &prompt;

        // When a terminal command is set, it becomes the PTY process directly
        let mut opening_prompt = prompt.clone();
        let (command, mut args, session_id, inject_prompt_via_stdin, prompt_index) =
            if mode.is_chat() {
                // The chat host builds its own command line. Claude accepts a
                // session ID chosen up front; other agents assign their own.
                let session_id = (agent_type == "claude").then(pu_core::id::session_id);
                (String::new(), Vec::new(), session_id, false, None)
            } else if let Some(ref cmd) = terminal_command {
                let has_metacharacters = cmd.contains('|')
                    || cmd.contains("&&")
                    || cmd.contains(';')
                    || cmd.contains('>')
                    || cmd.contains('<')
                    || cmd.contains('$');

                let (cmd_bin, cmd_args) = if has_metacharacters {
                    let shell = crate::os::login_shell();
                    let args = crate::os::shell_command_args(&shell, cmd);
                    (shell, args)
                } else {
                    let parts: Vec<&str> = cmd.split_whitespace().collect();
                    if parts.is_empty() {
                        // Shouldn't happen after filter, but handle gracefully
                        let shell = crate::os::login_shell();
                        (shell, vec![])
                    } else {
                        (
                            parts[0].to_string(),
                            parts[1..].iter().map(ToString::to_string).collect(),
                        )
                    }
                };
                (cmd_bin, cmd_args, None, false, None)
            } else {
                // Standard agent flow
                let (command, cmd_args) = match Self::parse_agent_command(&agent_cfg, &agent_type) {
                    Ok(v) => v,
                    Err(e) => return e,
                };
                let mut args = cmd_args;

                // Configured launch args: project, else machine-level, else none.
                // --no-auto launches the bare command, ignoring all of them.
                let launch_args = Self::spawn_launch_args(&agent_type, &agent_cfg, no_auto);
                Self::append_launch_args(&mut args, launch_args);

                // Append extra args from --agent-args (always applied, even with --no-auto)
                args.extend(extra_args.iter().cloned());

                let generated_id = if agent_type == "opencode" {
                    format!("ses_{}", &pu_core::id::session_id().replace('-', "")[..26])
                } else {
                    pu_core::id::session_id()
                };
                let takes_id = !crate::read_source::takes_session_id(&agent_type)
                    || !super::chat::is_wrapper(&agent_type, &agent_cfg);
                let prepared = if takes_id {
                    crate::read_source::prepare_session_args(&agent_type, &mut args, &generated_id)
                } else {
                    Ok(None)
                };
                let session_id = match prepared {
                    Ok(id) => id,
                    Err(e) => {
                        return Response::Error {
                            code: "INVALID_ARGUMENT".into(),
                            message: e.to_string(),
                            detail: None,
                        };
                    }
                };

                opening_prompt =
                    super::workspace_context::terminal_prompt(&agent_type, &command, prompt);
                let prompt = &opening_prompt;
                // A wrapper under a known agent's name may not take its flags.
                let prompt_style = if super::chat::is_wrapper(&agent_type, &agent_cfg) {
                    ""
                } else {
                    agent_type.as_str()
                };
                // Claude prompt via argv can stall first render in some terminals; keep stdin injection
                // for Claude (and terminal agent). Codex/OpenCode accept startup prompts via CLI args.
                let inject_prompt_via_stdin = Self::should_inject_prompt_via_stdin(
                    prompt_style,
                    agent_cfg.interactive,
                    agent_cfg.prompt_flag.as_deref(),
                    prompt,
                );
                let prompt_index = args
                    .iter()
                    .position(|arg| arg == "--")
                    .unwrap_or(args.len());
                if !inject_prompt_via_stdin && !prompt.is_empty() {
                    let prompt_flag =
                        Self::resolved_prompt_flag(prompt_style, agent_cfg.prompt_flag.as_deref());
                    if let Some(flag) = prompt_flag {
                        args.push(flag);
                        args.push(prompt.to_string());
                    } else {
                        // Default prompt style is positional (for example codex [PROMPT]).
                        args.push(prompt.to_string());
                    }
                }

                (
                    command,
                    args,
                    session_id,
                    inject_prompt_via_stdin,
                    Some(prompt_index),
                )
            };

        // MESH-BRIDGE: an exact base commit is for a new top-level worktree,
        // and it is the whole start point: nothing is fetched by branch.
        if let Some(commit) = &base_commit {
            if root || worktree.is_some() || parent_worktree_id.is_some() || fetch_base {
                return Self::inventory_error(
                    "INVALID_ARGUMENT",
                    "base_commit starts a new top-level worktree; it can't be used with \
                     root, an existing or nested worktree, or fetch_base"
                        .into(),
                );
            }
            if let Err(error) = self
                .obtain_commit(&project_root, commit, &launched_by)
                .await
            {
                return error;
            }
        }
        // C6: only a new worktree fetches its base.
        let fetch_base = fetch_base && !root && worktree.is_none();
        let (base, start) = match self
            .prefetch_worktree_base(&project_root, base, fetch_base)
            .await
        {
            Ok(fetched) => fetched,
            Err(error) => return error,
        };
        let WorktreeBase {
            branch: base_branch,
            start,
            pinned_commit,
            parent_worktree_id,
            _parent_activity,
        } = match self
            .resolve_worktree_base(&project_root, base, parent_worktree_id, start)
            .await
        {
            Ok(base) => base,
            Err(error) => return error,
        };
        // The verified commit is where the worktree starts and what its run
        // records (C11 `source_commit`).
        let pinned_commit = base_commit.or(pinned_commit);
        let mut existing_worktree_path = None;
        let worktree_guard = if let Some(id) = worktree.as_deref() {
            let Ok(guard) = self.worktree_activity(&project_root, id).try_read_owned() else {
                return Response::Error {
                    code: "WORKTREE_BUSY".into(),
                    message: format!("worktree {id} is being removed"),
                    detail: None,
                };
            };
            let current = match self.read_manifest_async(&project_root).await {
                Ok(current) => current,
                Err(error) => return Self::error_response(&error),
            };
            let layout = match WorktreeLayout::for_project(root_path) {
                Ok(layout) => layout,
                Err(e) => {
                    return Response::Error {
                        code: "CONFIG_ERROR".into(),
                        message: format!("cannot find the worktree home: {e}"),
                        detail: None,
                    };
                }
            };
            let located = current
                .worktrees
                .get(id)
                .map(|entry| layout.locate(id, Some(Path::new(&entry.path))));
            let Some(located) = located.filter(|path| path.is_dir()) else {
                return Response::Error {
                    code: "SPAWN_FAILED".into(),
                    message: format!("worktree {id} does not exist"),
                    detail: None,
                };
            };
            existing_worktree_path = Some(located);
            Some(guard)
        } else {
            None
        };

        // C12 step 1: reserve capacity and record the run before anything is
        // created. Chats run under their own host and are not runs yet.
        let run = if mode.is_chat() {
            None
        } else {
            let source_commit = match pinned_commit.clone() {
                Some(commit) => Some(commit),
                None if creating_new_worktree => {
                    resolve_commit(root_path, start.as_deref().unwrap_or(&base_branch)).await
                }
                None => None,
            };
            let subject = crate::callers::Subject {
                agent_id: agent_id.clone(),
                project_root: project_root.clone(),
                terminal: agent_type == "terminal" || terminal_command.is_some(),
                started_by: launched_by.agents.clone(),
                access: Arc::clone(&access),
            };
            match self.accept_run(subject, "spawn", source_commit).await {
                Ok(run) => run,
                Err(error) => return error,
            }
        };

        // Determine working directory
        let mut env_files_not_copied = Vec::new();
        let (cwd, worktree_id) = if root || worktree.is_some() {
            // Spawn in project root or existing worktree
            let wt_id = worktree.clone();
            let dir = if let Some(path) = existing_worktree_path {
                path.to_string_lossy().to_string()
            } else {
                root_cwd.to_owned()
            };
            (dir, wt_id)
        } else {
            // Create new worktree
            let wt_id = pu_core::id::worktree_id();
            let wt_path = match WorktreeLayout::for_project(root_path) {
                Ok(layout) => layout.new_path(&wt_id),
                Err(e) => {
                    return Response::Error {
                        code: "CONFIG_ERROR".into(),
                        message: format!("cannot place the worktree: {e}"),
                        detail: None,
                    };
                }
            };
            let branch = format!("pu/{agent_name}");

            // C12 step 2: record the worktree before creating it.
            if let Some(run) = &run
                && let Err(error) = run.record_worktree(&wt_path.to_string_lossy()).await
            {
                return error;
            }
            if let Err(e) = self
                .checkout_worktree(
                    root_path,
                    &wt_path,
                    &branch,
                    start.as_deref().unwrap_or(&base_branch),
                    pinned_commit.as_deref(),
                )
                .await
            {
                return Response::Error {
                    code: "SPAWN_FAILED".into(),
                    message: format!("failed to create worktree: {e}"),
                    detail: None,
                };
            }

            env_files_not_copied = self.furnish_worktree(root_path, &wt_path, &cfg).await;
            if let Err(error) = self
                .set_up_worktree(&project_root, &wt_path, &cfg, &launched_by)
                .await
            {
                let removed = self
                    .rollback_worktree(root_path, Some(&wt_id), Some(&branch))
                    .await;
                return Self::after_rollback(error, removed, &wt_path);
            }

            (wt_path.to_string_lossy().to_string(), Some(wt_id))
        };

        let missing_env = if creating_new_worktree {
            self.missing_env(root_path, &cfg).await
        } else {
            Vec::new()
        };

        if mode.is_chat() {
            // A chat is recorded and sent its prompt under the lock, as removal
            // stops chats by what the manifest records.
            let _publish = self.lock_project(&project_root).await;
            if let Some(error) = self.project_removed(&project_root) {
                if creating_new_worktree {
                    self.rollback_worktree(
                        root_path,
                        worktree_id.as_deref(),
                        Some(&format!("pu/{agent_name}")),
                    )
                    .await;
                }
                return error;
            }
            let mut response = self
                .spawn_chat(ChatSpawn {
                    project_root,
                    agent_cfg,
                    agent_id,
                    agent_name,
                    naming,
                    agent_type,
                    prompt: prompt.clone(),
                    cwd,
                    worktree_id,
                    created_worktree: creating_new_worktree,
                    base_branch,
                    parent_worktree_id,
                    session_id,
                    extra_args,
                    plan_mode,
                    triggers,
                    bare_launch: no_auto,
                    placement,
                    origin: None,
                    current_mode: None,
                    launched_by,
                    access,
                })
                .await;
            if let Response::SpawnResult {
                missing_env: missing,
                env_files_not_copied: not_copied,
                ..
            } = &mut response
            {
                *missing = missing_env;
                *not_copied = env_files_not_copied;
            }
            return response;
        }

        // Spawn PTY process
        let launch_type = if terminal_command.is_some() {
            "terminal"
        } else {
            agent_type.as_str()
        };
        let mut env = self.pty_env(launch_type).await;
        let context = self
            .workspace_context(
                &project_root,
                &agent_id,
                &agent_name,
                worktree_id.as_deref(),
                &cwd,
            )
            .with_access(Arc::clone(&access));
        context.set_env(&mut env);
        if let Some(run) = &run {
            run.set_env(&mut env);
        }
        let mut tools = None;
        let version = self.terminal_version(launch_type, &agent_cfg, &cwd).await;
        let version = version.as_deref();
        if let Some(index) = prompt_index {
            tools = self
                .terminal_tools(
                    &context,
                    launch_type,
                    &command,
                    &args[..index],
                    version,
                    &mut env,
                )
                .await;
            // Before the note is written: see `WorkspaceContext::refresh`.
            if let Some(run) = run.as_ref().filter(|_| tools.is_some()) {
                run.with_tools();
            }
            let mut flags = tools.as_ref().map_or_else(Vec::new, |t| t.args.clone());
            flags.extend(
                context
                    .terminal_args(launch_type, &command, &args[..index], None)
                    .await,
            );
            args.splice(index..index, flags);
        } else {
            context.write().await;
        }
        crate::build_cache::apply_cargo_target_env(
            &mut env,
            worktree_id.as_ref().map(|_| Path::new(&cwd)),
        );
        let started = self
            .own_opencode_server(
                super::opencode_server::Starting {
                    agent_type: launch_type,
                    command: &command,
                    version,
                    cwd: &cwd,
                    launched_by: &launched_by,
                    run: run.as_ref(),
                },
                &mut args,
                &mut env,
            )
            .await;
        let server = match started {
            Ok(server) => server,
            Err(error) => {
                if creating_new_worktree {
                    self.rollback_worktree(
                        root_path,
                        worktree_id.as_deref(),
                        Some(&format!("pu/{agent_name}")),
                    )
                    .await;
                }
                return error;
            }
        };
        let initial_binding = session_id.as_deref().and_then(|id| {
            let runtime = match launch_type {
                "claude" => pu_core::read::Runtime::Claude,
                "opencode" => pu_core::read::Runtime::Opencode,
                _ => return None,
            };
            crate::read_source::resolve_exact(runtime, id, &cwd, &env).ok()
        });
        let observation = if crate::signals::tracking_enabled().await {
            crate::signals::prepare(
                &project_root,
                &cwd,
                &agent_id,
                worktree_id.clone(),
                launch_type,
                session_id.as_deref(),
                false,
                &command,
                &mut args,
                &mut env,
            )
            .await
        } else {
            crate::signals::strip_inherited(&mut env);
            None
        };
        let read_cwd = cwd.clone();
        let read_type = launch_type.to_owned();
        let plain_shell = launch_type == "terminal" && terminal_command.is_none();
        let mut spawn_config = SpawnConfig::for_launch(
            launch_type,
            command,
            args,
            cwd.clone(),
            env,
            &launched_by,
            plain_shell,
        );
        spawn_config.cgroup_procs = run.as_ref().and_then(|run| run.cgroup_procs());

        // Track whether we created a new worktree (for rollback on failure)
        let created_worktree = !root && worktree.is_none() && worktree_id.is_some();
        let rollback_branch = if created_worktree {
            Some(format!("pu/{agent_name}"))
        } else {
            None
        };

        // C12 step 3, then step 4 as soon as the process exists: the prompt
        // is delivered only after the run is recorded as running.
        let given = self.roles.give(&agent_id, &access).await;
        let speaks = launch_type == "terminal" || terminal_command.is_some();
        let noted = given.and_then(|()| self.note_a_start(&agent_id, &launched_by, speaks));
        let started = match (noted, &run) {
            (Ok(()), Some(run)) => run.starting().await,
            (noted, _) => noted,
        };
        let spawned = match started {
            Ok(()) => self
                .spawn_pty(spawn_config, launch_type)
                .await
                .map_err(|e| Response::Error {
                    code: "SPAWN_FAILED".into(),
                    message: format!("failed to spawn process: {e}"),
                    detail: None,
                }),
            Err(error) => Err(error),
        };
        let spawned = match (spawned, run) {
            (Ok(handle), Some(run)) => match run
                .running(
                    handle.pid,
                    handle.exit_rx.clone(),
                    self.shutdown_killed.clone(),
                )
                .await
            {
                Ok(()) => Ok(handle),
                Err(error) => {
                    self.pty_host
                        .kill(&handle, Duration::from_secs(2))
                        .await
                        .ok();
                    Err(error)
                }
            },
            (spawned, _) => spawned,
        };
        let mut handle = match spawned {
            Ok(h) => h,
            Err(error) => {
                if created_worktree {
                    self.rollback_worktree(
                        root_path,
                        worktree_id.as_deref(),
                        rollback_branch.as_deref(),
                    )
                    .await;
                }
                return error;
            }
        };

        if let Some(tools) = tools {
            tools.keep_until(handle.exit_rx.clone());
        }
        if let Some(server) = server {
            server.keep_until(handle.exit_rx.clone());
        }

        // Claude draws a readable input box: its prompt is delivered with
        // screen confirmation before spawn returns (see below). Other stdin
        // agents (terminal) keep the background quiet-period injection.
        let confirmed_prompt = inject_prompt_via_stdin && agent_type == "claude";
        handle.screen_aware = launch_type == "claude";

        if confirmed_prompt {
            self.pending_initial_inputs
                .lock()
                .await
                .insert(agent_id.clone(), opening_prompt.as_bytes().to_vec());
        } else if inject_prompt_via_stdin {
            let pending = self.pending_initial_inputs.clone();
            pending
                .lock()
                .await
                .insert(agent_id.clone(), opening_prompt.as_bytes().to_vec());

            let output_buffer = handle.output_buffer.clone();
            let mut exit_rx = handle.exit_rx.clone();
            // The prompt is an ordinary durable delivery under the run's
            // epoch (C13, Rev 2.2.3): recorded, fenced and settled like a send.
            let deliverer = self.deliverer();
            let prompt = opening_prompt.clone();
            let aid = agent_id.clone();

            tokio::spawn(async move {
                let mut watcher = output_buffer.subscribe();
                let timeout = tokio::time::sleep(Duration::from_millis(1800));
                tokio::pin!(timeout);

                loop {
                    tokio::select! {
                        _ = &mut timeout => {
                            // Fallback or quiet-period expired — inject now
                            break;
                        }
                        Ok(()) = exit_rx.changed() => {
                            // Process exited before we could inject — abort
                            pending.lock().await.remove(&aid);
                            tracing::debug!(agent_id = %aid, "prompt injection aborted: process exited");
                            return;
                        }
                        Ok(()) = watcher.changed() => {
                            // Got output — reset to a 450ms quiet period
                            timeout
                                .as_mut()
                                .reset(tokio::time::Instant::now() + Duration::from_millis(450));
                        }
                    }
                }

                // Inject the prompt
                if prompt.is_empty() {
                    pending.lock().await.remove(&aid);
                    return;
                }
                match deliverer.deliver(&aid, &prompt).await {
                    Ok(true) => tracing::debug!(agent_id = %aid, "prompt injected at spawn time"),
                    Ok(false) => {
                        tracing::warn!(agent_id = %aid, "agent gone before its prompt was injected")
                    }
                    Err(error) => {
                        tracing::warn!(agent_id = %aid, %error, "failed to inject prompt at spawn time")
                    }
                }
                pending.lock().await.remove(&aid);
            });
        }

        handle.project_root = Some(project_root.clone());
        handle.name = agent_name.clone();
        handle.agent_type = agent_type.clone();
        handle.worktree_id = worktree_id.clone();
        let pid = handle.pid;

        if let Some(observation) = observation {
            handle.signal_launch_id = Some(observation.launch_id());
            observation
                .with_output(handle.output_buffer.clone())
                .activate_with_sources(
                    &self.signal_states,
                    &project_root,
                    &handle.cwd,
                    handle.pid,
                    handle.exit_rx.clone(),
                    self.status_channels.clone(),
                    self.native_sources.clone(),
                );
        }

        // Store handle in session map BEFORE writing manifest.
        // ManifestWatcher in Swift fires on manifest write and immediately
        // tries to attach — the session must already be in the map.
        self.watch_natural_exit(&project_root, &agent_id, handle.pid, handle.exit_rx.clone());
        self.keep_output_when_finished(&project_root, &agent_id, &handle);
        self.sessions.lock().await.insert(agent_id.clone(), handle);
        // Begin ownership capture immediately; startup may precede manifest publication.
        if read_type == "codex" {
            self.watch_codex_binding(project_root.to_owned(), agent_id.clone(), read_cwd)
                .await;
        }

        // Update manifest
        let mut agent_entry = AgentEntry {
            mode,
            signal: None,
            id: agent_id.clone(),
            name: agent_name.clone(),
            naming,
            agent_type,
            status: AgentStatus::Running,
            prompt: Some(prompt.to_string()),
            started_at: chrono::Utc::now(),
            completed_at: None,
            exit_code: None,
            error: None,
            pid: Some(pid),
            session_id,
            suspended_at: None,
            suspended: false,
            command: terminal_command,
            plan_mode,
            triggers: Vec::new(),
            trigger_revision: 0,
            trigger_turn: None,
            trigger_summary: None,
            pull_request: None,
            bare_launch: no_auto,
            has_chat_launch_args: false,
            placement,
            launched_by: launched_by.by.clone(),
            started_by: launched_by.agents.clone(),
            role: access.name().map(str::to_owned),
        };

        #[cfg(test)]
        let held = self.before_spawn_publish.lock().unwrap().take();
        #[cfg(test)]
        if let Some(held) = held {
            let _ = held.await;
        }
        // Publish under the project lock: a removal that took it first has
        // unregistered the project without seeing this agent, so undo it.
        let publish = self.lock_project(&project_root).await;
        if let Some(error) = self.project_removed(&project_root) {
            if let Some(handle) = self.sessions.lock().await.remove(&agent_id) {
                self.pty_host
                    .kill(&handle, Duration::from_secs(2))
                    .await
                    .ok();
            }
            self.pending_initial_inputs.lock().await.remove(&agent_id);
            if created_worktree {
                self.rollback_worktree(
                    root_path,
                    worktree_id.as_deref(),
                    rollback_branch.as_deref(),
                )
                .await;
            }
            return error;
        }

        let wt_id_for_manifest = worktree_id.clone();
        let agent_id_clone = agent_id.clone();
        // Off the async runtime: update_manifest blocks on the manifest file lock,
        // and a parked worker thread here stalls every other request.
        let manifest_root = root_path.to_path_buf();
        let manifest_result = tokio::task::spawn_blocking(move || {
            manifest::update_manifest(&manifest_root, move |mut m| {
                if numbered {
                    // Another terminal may have taken the number meanwhile.
                    agent_entry.name = naming::terminal(&m);
                }
                if let Some(ref wt_id) = wt_id_for_manifest {
                    // Add or update worktree entry
                    let wt_entry =
                        m.worktrees
                            .entry(wt_id.clone())
                            .or_insert_with(|| WorktreeEntry {
                                id: wt_id.clone(),
                                name: agent_name.clone(),
                                path: cwd.clone(),
                                branch: format!("pu/{agent_name}"),
                                base_branch: Some(base_branch.clone()),
                                parent_worktree_id,
                                status: WorktreeStatus::Active,
                                agents: IndexMap::new(),
                                created_at: chrono::Utc::now(),
                                merged_at: None,
                                error: None,
                            });
                    wt_entry.agents.insert(agent_id_clone, agent_entry);
                } else {
                    m.agents.insert(agent_id_clone, agent_entry);
                }
                m
            })
        })
        .await
        .unwrap_or_else(|e| Err(PuError::Io(std::io::Error::other(e))));

        if let Err(e) = manifest_result {
            // Rollback: remove session and kill process
            if let Some(handle) = self.sessions.lock().await.remove(&agent_id) {
                self.pty_host
                    .kill(&handle, Duration::from_secs(2))
                    .await
                    .ok();
            }
            if created_worktree {
                self.rollback_worktree(
                    root_path,
                    worktree_id.as_deref(),
                    rollback_branch.as_deref(),
                )
                .await;
            }
            return Response::Error {
                code: "SPAWN_FAILED".into(),
                message: format!("failed to update manifest: {e}"),
                detail: None,
            };
        }

        if let Some(binding) = initial_binding
            && let Err(e) = crate::read_source::save_binding(root_path, &agent_id, &binding)
        {
            tracing::warn!(agent_id, error = %e, "native binding could not be persisted");
        }
        self.record_exit_if_ended(&project_root, &agent_id).await;
        // Its number may have changed as it was written.
        let numbered = match numbered {
            true => self.read_manifest_async(&project_root).await.ok(),
            false => None,
        };
        match numbered {
            Some(manifest) => {
                self.publish_name(&project_root, &agent_id, &manifest).await;
            }
            None => self.notify_status_change(&project_root).await,
        }

        // Removal (of the project, this worktree or its parent) can now see
        // and stop this agent even while prompt delivery waits.
        drop(publish);
        drop(worktree_guard);
        drop(_parent_activity);
        if confirmed_prompt {
            let delivered = self.deliver_text(&agent_id, &opening_prompt).await;
            self.pending_initial_inputs.lock().await.remove(&agent_id);
            match delivered {
                Ok(true) => tracing::debug!(agent_id = %agent_id, "prompt delivered at spawn time"),
                Ok(false) => {
                    return Response::Error {
                        code: "PROMPT_DELIVERY_FAILED".into(),
                        message: format!("agent {agent_id} exited before its prompt was delivered"),
                        detail: None,
                    };
                }
                Err(e) => {
                    let outcome = match e {
                        crate::delivery::DeliveryError::Unconfirmed => "was not confirmed",
                        crate::delivery::DeliveryError::Unobserved
                        | crate::delivery::DeliveryError::Interfered => {
                            "may not have been delivered"
                        }
                        _ => "was not delivered",
                    };
                    return Response::Error {
                        code: "PROMPT_DELIVERY_FAILED".into(),
                        message: format!(
                            "agent {agent_id} was spawned but its prompt {outcome}: {e}"
                        ),
                        detail: None,
                    };
                }
            }
        }

        Response::SpawnResult {
            worktree_id,
            agent_id,
            status: AgentStatus::Running,
            missing_env,
            env_files_not_copied,
        }
    }

    pub(super) fn spawn_launch_args(
        agent_type: &str,
        agent_cfg: &pu_core::types::AgentConfig,
        no_auto: bool,
    ) -> Vec<String> {
        if no_auto {
            return Vec::new();
        }
        pu_core::types::resolved_launch_args(agent_type, agent_cfg.configured_launch_args())
    }

    pub(super) fn append_launch_args(args: &mut Vec<String>, launch_args: Vec<String>) {
        // Keep wrapper arguments (including the agent executable) first. Treat
        // launch args as an ordered sequence: deduplicating individual tokens
        // can remove values shared by unrelated options.
        args.extend(launch_args);
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn given_spawn_preferences_should_resolve_mode_with_terminal_fallback() {
        use AgentMode::{Chat, Terminal};
        use ChatSupport::{Supported, Unknown, Unsupported};
        for (requested, configured, terminal_only, support, expected) in [
            (None, None, false, Supported, Some(Chat)),
            (Some(Terminal), Some(Chat), false, Supported, Some(Terminal)),
            (Some(Chat), Some(Terminal), false, Supported, Some(Chat)),
            (None, Some(Terminal), false, Supported, Some(Terminal)),
            (None, Some(Chat), false, Supported, Some(Chat)),
            (None, Some(Chat), true, Supported, Some(Terminal)),
            (Some(Chat), None, true, Supported, None),
            (Some(Chat), None, false, Unsupported, None),
            (None, Some(Chat), false, Unknown, None),
            (None, None, false, Unknown, Some(Terminal)),
            (None, None, false, ChatSupport::None, Some(Terminal)),
        ] {
            assert_eq!(
                resolve_spawn_mode(requested, configured, terminal_only, support),
                expected,
                "{requested:?}, {configured:?}, {terminal_only}, {support:?}",
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_wrapper_command_should_execute_agent_with_launch_args() {
        // given: a wrapper that becomes its first argument, like agent-launch.sh
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("agent-launch.sh");
        std::fs::write(&wrapper, "#!/bin/sh\nexec \"$@\"\n").unwrap();
        let mut args = vec!["/usr/bin/printf".into(), "%s\\n".into()];

        // when
        Engine::append_launch_args(
            &mut args,
            vec![
                "-s".into(),
                "danger-full-access".into(),
                "-a".into(),
                "on-request".into(),
            ],
        );
        let output = std::process::Command::new("/bin/sh")
            .arg(wrapper)
            .args(args)
            .output()
            .unwrap();

        // then: the wrapper runs the agent, rather than trying to exec -s
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "-s\ndanger-full-access\n-a\non-request\n"
        );
    }

    /// Windows: the same wrapper contract with a pwsh wrapper and agent.
    #[cfg(windows)]
    #[test]
    fn given_wrapper_command_should_execute_agent_with_launch_args() {
        // given: a wrapper that runs its first argument with the rest
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("agent-launch.ps1");
        std::fs::write(
            &wrapper,
            "$agent, $rest = $args\n& $agent @rest\nexit $LASTEXITCODE\n",
        )
        .unwrap();
        let agent = dir.path().join("agent.ps1");
        std::fs::write(&agent, "$args | ForEach-Object { $_ }\n").unwrap();
        let mut args = vec![
            "pwsh".into(),
            "-NoProfile".into(),
            "-File".into(),
            agent.display().to_string(),
        ];

        // when
        Engine::append_launch_args(
            &mut args,
            vec![
                "-s".into(),
                "danger-full-access".into(),
                "-a".into(),
                "on-request".into(),
            ],
        );
        let output = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-File"])
            .arg(wrapper)
            .args(args)
            .output()
            .unwrap();

        // then: the wrapper runs the agent, rather than trying to run -s
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            "-s\ndanger-full-access\n-a\non-request\n"
        );
    }

    /// A terminal command with shell metacharacters runs under the login
    /// shell with that shell's own script flags (pwsh `-Command`, not `-c`).
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn given_piped_terminal_command_should_run_under_the_windows_login_shell() {
        let (engine, id, _tmp) = crate::test_helpers::init_and_spawn_command(Some(
            "Write-Output ('pu-' + 'piped') | ForEach-Object { $_ + '-ok' }",
        ))
        .await;
        let buffer = engine.get_attach_handles(&id).await.unwrap().0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let found = loop {
            let mut parser = vt100::Parser::new(40, 120, 0);
            parser.process(&buffer.read_all());
            let screen = parser.screen().contents();
            if screen.contains("pu-piped-ok") || tokio::time::Instant::now() >= deadline {
                break screen;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        engine.kill_agents(&[id]).await;
        assert!(found.contains("pu-piped-ok"), "{found}");
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn user_terminals_can_run_sibling_cmd_and_relative_path_tools_on_spawn_and_resume() {
        use pu_core::protocol::{Request, Response, SuspendTarget};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let tools = root.join("relative-tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(root.join("pu-test-sibling.cmd"), "@echo ok > %1\r\n").unwrap();
        std::fs::write(tools.join("pu-test-on-path.cmd"), "@echo ok > %1\r\n").unwrap();
        let project_root = root.to_string_lossy().into_owned();
        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let inherited_path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(Path::new("relative-tools").to_path_buf())
                .chain(std::env::split_paths(&inherited_path)),
        )
        .unwrap();
        let mut env: Vec<_> = std::env::vars()
            .filter(|(key, _)| {
                !key.eq_ignore_ascii_case("PATH")
                    && !key.eq_ignore_ascii_case("NoDefaultCurrentDirectoryInExePath")
            })
            .collect();
        env.push(("PATH".into(), path.to_string_lossy().into_owned()));
        engine.login_env.set(env).unwrap();
        let initialized = engine
            .handle_request(Request::Init {
                project_root: project_root.clone(),
            })
            .await;
        assert!(
            matches!(initialized, Response::InitResult { .. }),
            "{initialized:?}"
        );
        std::fs::write(
            pu_core::paths::config_path(&root),
            "agents:\n  terminal:\n    name: Terminal\n    command: cmd.exe /d /q\n  custom:\n    name: Custom\n    command: cmd.exe /d /q\n",
        ).unwrap();

        for (kind, command, allows_project_tools) in [
            ("terminal", None, true),
            ("claude", Some("cmd.exe /d /q"), true),
            ("custom", None, false),
        ] {
            let spawned = engine
                .handle_request(
                    serde_json::from_value(serde_json::json!({
                        "type": "spawn", "project_root": project_root, "agent": kind,
                        "root": true, "prompt": "", "command": command, "mode": "terminal",
                    }))
                    .unwrap(),
                )
                .await;
            let Response::SpawnResult { agent_id, .. } = spawned else {
                panic!("{spawned:?}")
            };

            for resume in [false, true] {
                // Fresh marker names on every pass (MESH-ISSUE.34). Deleting and
                // rewriting one name races a scanner that still holds the old
                // file open: it stays delete-pending, and recreating it is
                // refused, so a tool that ran looked as if it had not.
                let tag = format!("{kind}-{resume}");
                let [sibling, path_tool, done] =
                    ["sibling", "path-tool", "check-done"].map(|name| format!("{name}-{tag}.txt"));
                if resume {
                    let result = engine
                        .handle_request(Request::Suspend {
                            project_root: project_root.clone(),
                            target: SuspendTarget::Agent(agent_id.clone()),
                        })
                        .await;
                    assert!(
                        matches!(result, Response::SuspendResult { suspended } if suspended == [agent_id.clone()])
                    );
                    let result = engine
                        .handle_request(Request::Resume {
                            project_root: project_root.clone(),
                            agent_id: agent_id.clone(),
                            op_id: None,
                        })
                        .await;
                    assert!(
                        matches!(result, Response::ResumeResult { .. }),
                        "{kind}: {result:?}"
                    );
                }
                let result = engine.handle_request(Request::Input {
                    agent_id: agent_id.clone(),
                    data: format!(
                        "pu-test-sibling.cmd {sibling} & pu-test-on-path.cmd {path_tool} & echo done>{done}\r"
                    )
                    .into_bytes(),
                    submit: false,
                    cancel_on_disconnect: false,
                }).await;
                assert!(matches!(result, Response::Ok), "{result:?}");
                tokio::time::timeout(Duration::from_secs(15), async {
                    while !root.join(&done).exists() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("{kind} resumed={resume} never ran its command"));
                for marker in [&sibling, &path_tool] {
                    assert_eq!(
                        root.join(marker).exists(),
                        allows_project_tools,
                        "{kind} resumed={resume}: {marker}"
                    );
                }
            }
            engine.kill_agents(&[agent_id]).await;
        }

        std::fs::write(
            tools.join("pu-test-direct.cmd"),
            "@echo ok > direct-tool-ran.txt\r\n",
        )
        .unwrap();
        let spawned = engine
            .handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": project_root, "agent": "claude",
                    "root": true, "prompt": "", "command": "pu-test-direct",
                }))
                .unwrap(),
            )
            .await;
        assert!(
            matches!(spawned, Response::SpawnResult { .. }),
            "{spawned:?}"
        );
        tokio::time::timeout(Duration::from_secs(15), async {
            while !root.join("direct-tool-ran.txt").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the direct command on relative PATH never ran");
    }

    #[test]
    fn given_launch_args_with_shared_values_should_preserve_flag_value_pairs() {
        // given
        let mut args = vec!["codex".into(), "--existing".into(), "shared".into()];

        // when
        Engine::append_launch_args(
            &mut args,
            vec![
                "--first".into(),
                "shared".into(),
                "--second".into(),
                "shared".into(),
            ],
        );

        // then
        assert_eq!(
            args,
            [
                "codex",
                "--existing",
                "shared",
                "--first",
                "shared",
                "--second",
                "shared"
            ]
        );
    }
}

#[cfg(all(test, unix))]
mod chat_spawn_tests {
    use std::path::Path;

    use pu_core::protocol::{Request, Response};
    use pu_core::types::AgentConfig;
    use tempfile::TempDir;

    use super::ChatSpawn;
    use crate::engine::Engine;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = pu_core::git_env::git()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn given_a_worktree_this_spawn_made_that_has_gone_should_roll_it_back() {
        // given: a worktree and branch made for this spawn, whose directory is gone
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "start"]);
        let pr = root.to_string_lossy().to_string();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        let wt_path = pu_core::worktree_layout::new_worktree_path(&root, "wt-ghost").unwrap();
        crate::git::create_worktree(&root, &wt_path, "pu/ghost", "HEAD")
            .await
            .unwrap();
        std::fs::remove_dir_all(&wt_path).unwrap();

        // when
        let response = engine
            .spawn_chat(ChatSpawn {
                project_root: pr,
                agent_cfg: AgentConfig::named("claude"),
                agent_id: "ag-ghost".into(),
                agent_name: "ghost".into(),
                naming: None,
                agent_type: "claude".into(),
                prompt: String::new(),
                cwd: wt_path.to_string_lossy().to_string(),
                worktree_id: Some("wt-ghost".into()),
                created_worktree: true,
                base_branch: "HEAD".into(),
                parent_worktree_id: None,
                session_id: None,
                extra_args: vec![],
                plan_mode: false,
                triggers: Vec::new(),
                bare_launch: false,
                placement: None,
                origin: None,
                current_mode: None,
                launched_by: crate::principal::Launcher::default(),
                access: Default::default(),
            })
            .await;

        // then: refused, and nothing it made is left to block a retry
        assert!(matches!(response, Response::Error { .. }), "{response:?}");
        assert_eq!(git(&root, &["branch", "--list", "pu/ghost"]).trim(), "");
        assert!(
            !git(&root, &["worktree", "list", "--porcelain"]).contains("wt-ghost"),
            "{}",
            git(&root, &["worktree", "list", "--porcelain"])
        );
    }
}

#[cfg(all(test, unix))]
mod project_lock_tests {
    use std::path::Path;
    use std::time::Duration;

    use pu_core::protocol::{Request, Response};
    use pu_core::types::AgentStatus;

    use crate::test_helpers::fake_claude_project as project;

    fn spawn(root: &str, name: Option<&str>, prompt: &str) -> Request {
        serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "claude",
            "prompt": prompt, "name": name, "root": name.is_none(),
        }))
        .unwrap()
    }

    fn agents(root: &str) -> Vec<pu_core::types::AgentEntry> {
        pu_core::manifest::read_manifest(Path::new(root))
            .unwrap()
            .all_agents()
            .into_iter()
            .cloned()
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_claude_spawn_waiting_to_deliver_its_prompt_should_release_the_project_lock() {
        // given: the input box appears only after 1.5s
        let (engine, root, _tmp) = project(1500).await;
        let request = spawn(&root, None, "hello there");
        let spawning = engine.handle_request(request);
        tokio::pin!(spawning);

        // when: the agent is published and its prompt delivery is waiting
        let lock_free = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    reply = &mut spawning => panic!("spawn returned before the box was ready: {reply:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                // Publishing happens under the lock; it must come free while the prompt
                // is still waiting for the box (the spawn has not returned).
                if !agents(&root).is_empty() && engine.project_activity_lock(&root).try_lock().is_ok() {
                    return true;
                }
            }
        })
        .await
        .expect("the agent was never published");

        // then: the project lock is free, and the prompt still arrives
        assert!(lock_free, "prompt delivery held the project lock");
        let reply = tokio::time::timeout(Duration::from_secs(20), spawning)
            .await
            .unwrap();
        assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_many_worktree_spawns_at_once_should_create_every_worktree() {
        // given: Git cannot add worktrees to one repository concurrently
        let (engine, root, _tmp) = project(0).await;

        // when
        let replies = futures_util::future::join_all(
            (0..12).map(|i| engine.handle_request(spawn(&root, Some(&format!("crowd-{i}")), ""))),
        )
        .await;

        // then
        for reply in &replies {
            assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");
        }
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_one_name_claimed_by_concurrent_spawns_and_a_worktree_create_should_give_it_to_one()
     {
        // given: four requests for a worktree named `same` at once. Its
        // branch `pu/same` is the reservation, made under the repository's
        // worktree-git lock.
        let (engine, root, _tmp) = project(0).await;
        let create = Request::CreateWorktree {
            project_root: root.clone(),
            name: Some("same".into()),
            base: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
        };

        // when
        let replies = futures_util::future::join_all([
            engine.handle_request(spawn(&root, Some("same"), "")),
            engine.handle_request(spawn(&root, Some("same"), "")),
            engine.handle_request(create),
            engine.handle_request(spawn(&root, Some("same"), "")),
        ])
        .await;

        // then: exactly one gets it, the others fail cleanly
        let won = replies
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    Response::SpawnResult { .. } | Response::CreateWorktreeResult { .. }
                )
            })
            .count();
        assert_eq!(won, 1, "{replies:?}");
        for reply in &replies {
            if let Response::Error { code, .. } = reply {
                assert!(
                    code == "SPAWN_FAILED" || code == "CREATE_WORKTREE_FAILED",
                    "{reply:?}"
                );
            }
        }
        let manifest = pu_core::manifest::read_manifest(Path::new(&root)).unwrap();
        let named: Vec<_> = manifest
            .worktrees
            .values()
            .filter(|wt| wt.branch == "pu/same")
            .collect();
        assert_eq!(named.len(), 1, "{named:?}");
        assert!(Path::new(&named[0].path).is_dir());
        let listed = pu_core::git_env::git()
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&root)
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout);
        assert_eq!(listed.matches("refs/heads/pu/same").count(), 1, "{listed}");
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_a_worktree_being_added_should_hold_the_next_worktree_spawn_until_it_is_done() {
        // given: another spawn's worktree add in progress
        let (engine, root, _tmp) = project(0).await;
        // A first spawn pays for the login shell, which would hide the wait.
        let warm = engine.handle_request(spawn(&root, None, "")).await;
        assert!(matches!(warm, Response::SpawnResult { .. }), "{warm:?}");
        let adding = engine.lock_worktree_git(Path::new(&root)).await;

        // when: a worktree spawn arrives
        let spawning = engine.handle_request(spawn(&root, Some("next"), ""));
        tokio::pin!(spawning);
        let waited = tokio::time::timeout(Duration::from_millis(500), &mut spawning).await;

        // then: it waits for that add, then makes its worktree
        assert!(
            waited.is_err(),
            "the spawn added its worktree alongside another"
        );
        drop(adding);
        let reply = spawning.await;
        assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_project_removed_while_a_spawn_prepares_should_undo_the_spawn() {
        // given: a worktree spawn whose process has started, held before it
        // publishes the agent
        let (engine, root, _tmp) = project(0).await;
        let (release, held) = tokio::sync::oneshot::channel();
        *engine.before_spawn_publish.lock().unwrap() = Some(held);
        let request = spawn(&root, Some("late"), "");
        let spawning = engine.handle_request(request);
        tokio::pin!(spawning);
        tokio::time::timeout(Duration::from_secs(10), async {
            while engine.sessions.lock().await.is_empty() {
                tokio::select! {
                    reply = &mut spawning => panic!("spawn finished early: {reply:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        })
        .await
        .expect("the spawn never started its process");

        // when: the project is removed, then the spawn goes on to publish
        let removed = engine.handle_remove_project(&root, true).await;
        assert!(
            matches!(removed, Response::ProjectRemoved { removed: true, .. }),
            "{removed:?}"
        );
        let _ = release.send(());
        let reply = spawning.await;

        // then: refused, with no agent, process or worktree left behind
        assert!(
            matches!(&reply, Response::Error { code, .. } if code == "PROJECT_REMOVED"),
            "{reply:?}"
        );
        assert!(engine.sessions.lock().await.is_empty());
        assert!(agents(&root).is_empty(), "{:?}", agents(&root));
        let worktrees = pu_core::worktree_layout::new_worktree_path(Path::new(&root), "wt")
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let left = std::fs::read_dir(&worktrees).map_or(0, |dir| {
            dir.flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .count()
        });
        assert_eq!(left, 0, "a worktree was left in {}", worktrees.display());
    }

    /// A command that ends before its agent is published (a
    /// fast `git log -1`) had its exit lost, and the next project open
    /// retired it as broken with no exit code. Its exit is recorded once the
    /// agent is published, as done (code 0).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn given_a_command_that_ends_before_its_agent_is_published_should_record_its_exit() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.to_string_lossy().into_owned();
        let engine = crate::engine::Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        let (release, held) = tokio::sync::oneshot::channel();
        *engine.before_spawn_publish.lock().unwrap() = Some(held);
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "terminal",
            "prompt": "", "root": true, "command": "true",
        }))
        .unwrap();
        let spawning = engine.handle_request(request);
        tokio::pin!(spawning);
        // The command ends while the spawn is held before publishing.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let ended = engine
                    .sessions
                    .lock()
                    .await
                    .values()
                    .any(|h| h.exit_rx.borrow().is_some());
                if ended {
                    break;
                }
                tokio::select! {
                    reply = &mut spawning => panic!("spawn finished early: {reply:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        })
        .await
        .expect("the command never ended");
        let _ = release.send(());
        let reply = spawning.await;
        assert!(matches!(reply, Response::SpawnResult { .. }), "{reply:?}");

        let recorded = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let agent = agents(&root).remove(0);
                if agent.status == AgentStatus::Broken {
                    break agent;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the exit is recorded in the manifest");
        assert_eq!(recorded.exit_code, Some(0));
        assert!(recorded.completed_at.is_some());
        // Its output is kept too, though it ended before it was published.
        let kept = crate::engine::Engine::finished_output_path(Path::new(&root), &recorded.id);
        tokio::time::timeout(Duration::from_secs(10), async {
            while !kept.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the output is kept");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(kept.exists(), "kept, not removed as an orphan");
    }
}

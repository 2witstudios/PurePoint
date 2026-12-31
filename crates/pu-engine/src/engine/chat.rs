//! Chat agents: agents the daemon drives over a structured protocol.
//!
//! A chat agent is an ordinary manifest agent with `mode: chat`. It has no
//! PTY and no entry in `sessions`; its live state is a [`ChatSession`] in
//! `chats`, created at spawn or rebuilt on demand from the manifest and the
//! stored conversation. Its process is disposable, so a chat agent is never
//! Broken because a process exited: the next message reopens the session.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use pu_core::conversation::{
    CodexSandbox, Decision, DriverError, DriverKind, PermissionMode, RemoteControl, TurnStatus,
    UserMessage,
};
use pu_core::error::PuError;
use pu_core::protocol::{BATCH_BYTES, DataPart, Response};
use pu_core::signals::{
    AttentionActionability, AttentionKind, ObservationState, OutcomeKind, PendingAttention,
    SIGNAL_SCHEMA_VERSION, SignalActivity, SignalConfidence, SignalEvidence, SignalIdentity,
    SignalObservation, SignalOutcome, SignalSnapshot,
};
use pu_core::types::{AgentConfig, AgentEntry, AgentLocation};
use pu_core::{config, paths};

use super::Engine;
use crate::chat::{
    Ask, ChatError, ChatSession, Launch, Recovery, Restore, StoredConversation, TransferError,
    Update, disk,
};
use crate::parts::Parts;
use crate::principal::Principal;

/// The most of the changes since a revision that one `conversation_poll`
/// answers with; the next poll brings the rest.
const POLL_BYTES: usize = 256 * 1024;

/// Status reports carry a lease; this is how long one stays current.
const SIGNAL_LEASE_MS: i64 = 30_000;

pub(super) fn chat_error(e: ChatError) -> Response {
    let code = match &e {
        ChatError::Spawn(_) => "SPAWN_FAILED",
        ChatError::Run { code, .. } => code.as_str(),
        ChatError::ActionFailed(_) => "ACTION_FAILED",
        ChatError::Timeout(..) => "TIMEOUT",
        ChatError::RequestConflict => "REQUEST_CONFLICT",
        ChatError::SaveDelivery(_) => "DELIVERY_STORE_ERROR",
        ChatError::TriggerNotIdle
        | ChatError::NotRunning
        | ChatError::NotDelivered
        | ChatError::InvalidState(_)
        | ChatError::Driver(DriverError::QueuedInFlight(_)) => "INVALID_STATE",
        ChatError::Unsupported(_) | ChatError::Driver(DriverError::Unsupported(_)) => {
            "NOT_SUPPORTED"
        }
        ChatError::NotQueued(_)
        | ChatError::AttachmentNotFound(_, _)
        | ChatError::Driver(DriverError::UnknownRequest(_) | DriverError::UnknownQueued(_)) => {
            "NOT_FOUND"
        }
        ChatError::Driver(_) => "INVALID_ARGUMENT",
    };
    Response::Error {
        code: code.into(),
        message: e.to_string(),
        detail: None,
    }
}

pub(super) fn ok_or_error(result: Result<(), ChatError>) -> Response {
    match result {
        Ok(()) => Response::Ok,
        Err(e) => chat_error(e),
    }
}

pub(super) fn sent_or_error(agent_id: &str, result: Result<String, ChatError>) -> Response {
    match result {
        Ok(turn_id) => Response::ConversationSent {
            agent_id: agent_id.to_owned(),
            turn_id,
        },
        Err(e) => chat_error(e),
    }
}

/// The conversation `ask` asks for, in batches where it is long.
async fn send_conversation(session: &ChatSession, ask: Ask<'_>, parts: &Parts) -> Response {
    let before = ask.before_item_id.map(str::to_owned);
    match session.transfer(ask, parts).await {
        Ok(closing) => Response::Conversation {
            snapshot: closing.snapshot,
            first_item_id: closing.first_item_id,
        },
        Err(TransferError::NoSuchItem) => Response::Error {
            code: "NOT_FOUND".into(),
            message: format!(
                "conversation item {} is no longer available",
                before.unwrap_or_default()
            ),
            detail: None,
        },
        Err(TransferError::Gone) => crate::parts::gone(),
    }
}

fn not_chat(agent_id: &str) -> Response {
    Response::Error {
        code: "NOT_A_CHAT".into(),
        message: format!(
            "agent {agent_id} runs in a terminal; use attach, send and read for terminal agents"
        ),
        detail: None,
    }
}

/// The reply to a terminal-only request aimed at a chat agent.
pub(super) fn not_a_terminal(agent_id: &str) -> Response {
    Response::Error {
        code: "NOT_A_TERMINAL".into(),
        message: format!("agent {agent_id} is a chat agent and has no terminal"),
        detail: None,
    }
}

/// The sender for a managed agent of the project at `root`, from its manifest;
/// `None` when the manifest can't be read or names no such agent.
fn managed_agent_sender(root: &Path, id: &str) -> Option<pu_core::conversation::Sender> {
    let manifest = pu_core::manifest::read_manifest(root).ok()?;
    let (agent, worktree) = match manifest.find_agent(id)? {
        AgentLocation::Root(agent) => (agent, None),
        AgentLocation::Worktree { worktree, agent } => (agent, Some(worktree)),
    };
    (agent.id == id).then(|| pu_core::conversation::Sender {
        source: pu_core::conversation::SenderSource::ManagedAgent,
        id: Some(agent.id.clone()),
        name: Some(agent.name.clone()),
        worktree_id: worktree.map(|w| w.id.clone()),
        machine: None,
    })
}

/// A confined chat's mode and settings are part of what holds it: nobody
/// changes them, not even the person.
pub(super) fn keeps_its_mode(session: &ChatSession) -> Option<Response> {
    let access = session.access();
    access.is_confined().then(|| {
        Response::error(
            crate::roles::ROLE_REFUSED,
            format!(
                "the role `{}` holds this chat to its lists, so its mode and settings stay as they are",
                access.role
            ),
        )
    })
}

/// How long opening a chat, or adding its project, waits for the last save of
/// the chat retired before.
#[cfg(not(test))]
const LATE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
const LATE_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// See `Engine::late_writers`.
pub(super) type LateWriters =
    Arc<std::sync::Mutex<std::collections::HashMap<String, (String, crate::chat::LateWriter)>>>;

/// The ID a loop stuck since `at_ms` asks for the person under.
pub(super) fn stuck_request(at_ms: i64) -> String {
    format!("stuck:{at_ms}")
}

impl Engine {
    pub(super) fn chat_store(project_root: &Path, agent_id: &str) -> PathBuf {
        Self::chats_dir(project_root).join(format!("{agent_id}.json"))
    }

    pub(super) fn chats_dir(project_root: &Path) -> PathBuf {
        paths::pu_dir(project_root).join("conversations")
    }

    pub(super) fn chat_args_path(project_root: &Path, agent_id: &str) -> PathBuf {
        Self::chat_store(project_root, agent_id).with_extension("launch.json")
    }

    pub(super) async fn save_chat_args(path: PathBuf, args: Vec<String>) -> std::io::Result<()> {
        tokio::task::spawn_blocking(move || {
            let bytes = serde_json::to_vec(&args).map_err(std::io::Error::other)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            pu_core::private_fs::write_private_file(&path, &bytes)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// The driver an agent type uses in chat mode, or why it has none.
    #[allow(clippy::result_large_err)]
    pub(super) fn chat_driver(
        agent_cfg: &AgentConfig,
        agent_type: &str,
    ) -> Result<DriverKind, Response> {
        agent_cfg
            .driver
            .or_else(|| DriverKind::for_agent(agent_type))
            .ok_or_else(|| Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: format!(
                    "agent type '{agent_type}' has no chat driver; set `driver: acp` on it in \
                     .pu/config.yaml with a command that starts its ACP server, or spawn it as a terminal"
                ),
                detail: None,
            })
    }

    /// Translate the terminal launch options the driver supports. Called before
    /// selecting the host and again when opening a saved chat.
    #[allow(clippy::result_large_err)]
    pub(super) fn prepare_chat_command(
        agent_cfg: &AgentConfig,
        agent_type: &str,
        bare_launch: bool,
        extra_args: &[String],
    ) -> Result<ChatCommand, Response> {
        let kind = Self::chat_driver(agent_cfg, agent_type)?;
        let (command, mut args) = Self::parse_agent_command(agent_cfg, agent_type)?;
        let mut configured = Self::spawn_launch_args(agent_type, agent_cfg, bare_launch);
        configured.extend_from_slice(extra_args);
        let mut session = configured_session(kind, configured);
        // A model named in the agent's command is as explicit as one in the
        // launch args; the configured default applies only when neither names
        // one. The command's flags precede the launch args on a terminal command
        // line, so a launch-args model wins over a command model.
        let command_model = configured_session(kind, args.clone()).model;
        session.model = session.model.or(command_model);
        let cannot_translate = |arg: &str| Response::Error {
            code: "INVALID_ARGUMENT".into(),
            message: match arg.split('=').next() {
                Some(flag)
                    if flag.starts_with('-')
                        && flag.len() > 1
                        && flag
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
                {
                    format!("launch flag {flag} isn't supported in chat")
                }
                _ => "a launch argument isn't supported in chat".into(),
            },
            detail: None,
        };
        if kind == DriverKind::Claude {
            // The chat driver handles Claude approvals over stdio.
            if custom_claude_permission_tool(&args) || custom_claude_permission_tool(&session.rest)
            {
                return Err(cannot_translate("--permission-prompt-tool"));
            }
            args.append(&mut session.rest);
            claude_print_mode_flags(&mut args, &mut session);
        } else if kind == DriverKind::Pi {
            session.notes.push(crate::chat::PI_DOES_NOT_ASK.into());
            args.append(&mut session.rest);
            let other_mode = args
                .windows(2)
                .any(|pair| pair[0] == "--mode" && pair[1] != "rpc");
            if other_mode {
                return Err(cannot_translate("--mode"));
            }
            if let Some(arg) = args.iter().find(|arg| pi_leaves_chat(arg)) {
                return Err(cannot_translate(arg));
            }
        } else if let Some(arg) = session.rest.first() {
            return Err(cannot_translate(arg));
        }

        if kind == DriverKind::Codex
            && (agent_type == "codex"
                || Path::new(&command)
                    .file_stem()
                    .is_some_and(|name| name == "codex"))
        {
            let mut command_session = configured_session(kind, args);
            if let Some(arg) = command_session.rest.iter().find(|arg| {
                matches!(
                    arg.split('=').next().unwrap_or(arg),
                    "-s" | "--sandbox"
                        | "-a"
                        | "--ask-for-approval"
                        | "-p"
                        | "--profile"
                        | "--add-dir"
                )
            }) {
                return Err(cannot_translate(arg));
            }
            // The command's flags precede launchArgs and --agent-args in a terminal.
            session.sandbox = session.sandbox.or(command_session.sandbox);
            if session.permission == PermissionMode::AgentDefault {
                session.permission = command_session.permission;
            }
            args = std::mem::take(&mut command_session.rest);
        }

        // The configured default is the last resort.
        session.model = session
            .model
            .or_else(|| agent_cfg.chat_model().map(str::to_owned));

        // A custom command may already start the protocol server.
        if agent_cfg.driver.is_none() || args.is_empty() {
            for arg in DriverKind::default_protocol_args(agent_type) {
                if !args.iter().any(|a| a == arg) {
                    args.push((*arg).to_owned());
                }
            }
        }
        Ok(ChatCommand {
            kind,
            command,
            args,
            session,
        })
    }

    /// How to start a chat agent's process. The same inputs give the same
    /// launch, so a session can be rebuilt from the manifest after a restart.
    #[allow(clippy::result_large_err)]
    pub(super) async fn chat_launch(
        &self,
        project_root: &str,
        agent_cfg: &AgentConfig,
        entry: &AgentEntry,
        cwd: &str,
        worktree_id: Option<&str>,
        extra_args: &[String],
    ) -> Result<Launch, Response> {
        let agent_type = entry.agent_type.as_str();
        let access = self
            .roles
            .of(&entry.id, entry.role.as_deref(), &entry.started_by)
            .map_err(|refused| *refused)?;
        let ChatCommand {
            kind,
            command,
            args,
            session,
        } = if access.is_confined() {
            confinable(&access, agent_type, agent_cfg)?;
            // Only the program and the model are taken from how it is set up:
            // its arguments could lift what the role holds it to.
            let command = Self::prepare_chat_command(agent_cfg, agent_type, true, &[])?;
            ChatCommand {
                args: Vec::new(),
                session: ConfiguredSession {
                    model: command.session.model,
                    ..configured_session(DriverKind::Claude, Vec::new())
                },
                ..command
            }
        } else {
            Self::prepare_chat_command(agent_cfg, agent_type, entry.bare_launch, extra_args)?
        };

        // Also reached when a saved chat is only reopened: a program the
        // project chose is not run for it (a spawn has already asked).
        let health = if command_chosen_by_project(agent_type, agent_cfg) {
            self.located_health(agent_type, agent_cfg, cwd).await
        } else {
            self.agent_health(agent_type, agent_cfg, cwd).await
        };
        let mut env = self.agent_env().await;
        let context =
            self.workspace_context(project_root, &entry.id, &entry.name, worktree_id, cwd);
        context.set_env(&mut env);
        context.write().await;
        crate::build_cache::apply_cargo_target_env(&mut env, worktree_id.map(|_| Path::new(cwd)));
        crate::signals::strip_inherited(&mut env);
        driver_env(kind, &mut env);
        if access.is_confined() {
            let hooks = crate::git::own_hooks(Path::new(cwd)).await;
            crate::roles::git_env(&mut env, &hooks);
        }
        Ok(Launch {
            // Whoever reopens it, a chat launched for another computer keeps
            // disclaiming: its origin is on its entry.
            disclaim: crate::run_responsibility::disclaims(&entry.launched_by),
            started_by: entry.started_by.clone(),
            access,
            version: health.version.clone(),
            version_note: health.tested_version.as_ref().map(|tested| {
                format!(
                    "This chat was last tested with {agent_type} {tested}; {} is installed. If it misbehaves, update {agent_type} or spawn it with --terminal.",
                    health.version.as_deref().unwrap_or("an older version"),
                )
            }),
            kind,
            command,
            project_program: command_chosen_by_project(agent_type, agent_cfg),
            known_agent: starts_known_agent(agent_type, agent_cfg).then(|| agent_type.to_owned()),
            args,
            cwd: cwd.to_owned(),
            env,
            env_remove: vec!["CLAUDECODE".into()],
            permission: if entry.plan_mode { PermissionMode::Plan } else { session.permission },
            codex_sandbox: session.sandbox,
            model: session.model,
            // Claude Code 2.1.337 ignores its own waiver
            // (`CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS`) in `-p`
            // mode, so a bypass chat would stop on its safety checks.
            allow_safety_checks: kind == DriverKind::Claude
                && !entry.plan_mode
                && session.permission == PermissionMode::Auto,
            remote_control: session.remote_control,
            launch_notes: session.notes,
            session_id: entry.session_id.clone(),
            origin: Self::read_chat_origin(Path::new(project_root), &entry.id).await,
            // Claude's and pi's sessions are listed from disk, so the host serves
            // `list_sessions` itself.
            host_capabilities: self.route_capabilities(agent_type).union(pu_core::conversation::Capabilities {
                list_sessions: matches!(kind, DriverKind::Claude | DriverKind::Pi),
                ..Default::default()
            }),
            workspace_context: Some(context),
            tools: self.agent_tools.clone(),
            idle_stop: chat_idle_stop(Path::new(project_root)),
        })
    }

    pub(super) fn status_notifier(&self, project_root: &str) -> Arc<dyn Fn() + Send + Sync> {
        let channels = self.status_channels.clone();
        let project_root = project_root.to_owned();
        Arc::new(move || {
            let channels = channels.clone();
            let project_root = project_root.clone();
            tokio::spawn(async move {
                if let Some(tx) = channels.lock().await.get(&project_root) {
                    let _ = tx.send(());
                }
            });
        })
    }

    /// Enable crash-safe conversation revisions for a daemon holding its socket lock.
    pub fn with_chat_revisions(mut self, registry: &Path) -> std::io::Result<Self> {
        self.chat_epochs = Some(crate::chat_revision::Epochs::open(registry)?);
        Ok(self)
    }

    /// Register a chat session. Starting the process is a separate action.
    #[allow(clippy::result_large_err)]
    pub(super) fn open_chat(
        &self,
        project_root: &str,
        agent_id: &str,
        launch: Launch,
        stored: Option<StoredConversation>,
        has_trigger: bool,
        named: bool,
    ) -> Result<Arc<ChatSession>, Response> {
        // Checked and inserted under one lock: two requests that both find no
        // session must end up sharing one.
        let (session, first) = {
            let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = chats.get(agent_id) {
                return Ok(existing.clone());
            }
            if self.chat_shutdown.load(Ordering::Acquire) {
                return Err(Response::Error {
                    code: "INVALID_STATE".into(),
                    message: "the daemon is shutting down".into(),
                    detail: None,
                });
            }
            let revision = stored.as_ref().map_or(0, |saved| saved.snapshot.revision);
            let title = stored
                .as_ref()
                .and_then(|saved| saved.snapshot.session.title.clone());
            let window = self
                .chat_epochs
                .as_ref()
                .map(|epochs| epochs.window_after(revision))
                .transpose()
                .map_err(|error| Response::Error {
                    code: "IO_ERROR".into(),
                    message: format!("could not reserve chat revisions: {error}"),
                    detail: None,
                })?;
            let session = ChatSession::from_store(
                agent_id,
                project_root,
                launch,
                stored,
                Some(Self::chat_store(Path::new(project_root), agent_id)),
                self.status_notifier(project_root),
                window,
            );
            if let Some(launcher) = self.run_launcher() {
                let _ = session.runs.set(launcher);
            }
            chats.insert(agent_id.to_owned(), session.clone());
            if !named {
                crate::naming::watch(&session, title);
            }
            if has_trigger {
                self.watch_chat_triggers(&session);
            }
            (session, !self.chat_heartbeat.swap(true, Ordering::SeqCst))
        };
        if first {
            self.start_chat_heartbeat();
        }
        Ok(session)
    }

    /// Restore running agents and dispatch held messages independently of conversation reads.
    pub fn start_chat_recovery(self: &Arc<Self>) {
        let engine = self.clone();
        tokio::spawn(async move {
            // Worktrees still in the project folder move first, so chats
            // recover in their new place.
            engine.relocate_all_legacy_worktrees().await;
            engine.restore_machine_home().await;
            let roots = engine.agent_storage_roots();
            let running = tokio::task::spawn_blocking(move || {
                roots
                    .into_iter()
                    .flat_map(|root| Self::startup_recoveries(Path::new(&root)))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            for (index, (agent_id, intent)) in running.into_iter().enumerate() {
                if index != 0 {
                    // Give each agent time to start before adding another process.
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                if engine.chat_shutdown.load(Ordering::Acquire) {
                    break;
                }
                let quiet = match intent {
                    Some(_) => engine.quiet_tracked_chat(&agent_id).await,
                    None => Ok(false),
                };
                let intent = match quiet {
                    Ok(true) => None,
                    Ok(false) => intent,
                    Err(error) => {
                        tracing::warn!(agent_id, %error, "a chat isn't restored: can't tell whether its files are in Git");
                        continue;
                    }
                };
                if let Some(intent) = intent {
                    match engine.load_chat(&agent_id, Some(intent)).await {
                        Ok(session) => {
                            if let Ok(_activity) = engine.lock_chat(&session).await {
                                session.restore_process(intent).await;
                            }
                            continue;
                        }
                        // Its agent stays stopped, but its triggers are watched.
                        Err(error) => {
                            tracing::warn!(agent_id, ?error, "a chat's agent isn't restored");
                        }
                    }
                }
                if let Err(error) = engine.load_chat(&agent_id, None).await {
                    tracing::warn!(agent_id, ?error, "a chat isn't opened");
                }
            }
        });
    }

    /// The chats in `root` that startup recovery restores: running ones
    /// with held messages or a turn in flight, and ones with a trigger that is
    /// on or a stuck loop, which asks for the person. Empty when the manifest
    /// cannot be read (one that still needs migrating, for one).
    pub(super) fn startup_recoveries(root: &Path) -> Vec<(String, Option<Restore>)> {
        let Ok(manifest) = pu_core::manifest::read_manifest(root) else {
            return Vec::new();
        };
        manifest
            .all_agents()
            .into_iter()
            .filter(|agent| agent.mode.is_chat() && agent.status.is_alive() && !agent.suspended)
            .filter_map(|agent| {
                let has_queue = disk::read(&Self::chat_store(root, &agent.id))
                    .ok()
                    .flatten()
                    .is_some_and(|stored| stored.has_held_message());
                let intent = if has_queue {
                    Some(Restore::Queued)
                } else if Recovery::is_running(&Self::chat_recovery_path(root, &agent.id)) {
                    Some(Restore::Running)
                } else {
                    None
                };
                (intent.is_some()
                    || agent.triggers.iter().any(|stored| stored.trigger.is_on())
                    || super::trigger_state::stuck(agent, 0).is_some())
                .then(|| (agent.id.clone(), intent))
            })
            .collect()
    }

    /// No chat saved in a project only now added to this computer is reopened
    /// as running, and nothing waiting in one is sent: its text stays in the
    /// chat for the person.
    pub(super) fn make_chats_inert(root: &Path) -> Result<(), PuError> {
        const REASON: &str = "It was waiting when this project was added to this computer.";
        let manifest = match pu_core::manifest::read_manifest(root) {
            Err(PuError::NotInitialized) => return Ok(()),
            manifest => manifest?,
        };
        let worktrees = manifest.worktrees.values();
        let agents = worktrees.flat_map(|w| &w.agents).chain(&manifest.agents);
        // A chat's files are found by either.
        for id in agents.flat_map(|(key, agent)| [key, &agent.id]) {
            // They are in the project.
            pu_core::validation::validate_name(id)?;
            Self::make_chat_inert(root, id, REASON)?;
        }
        Ok(())
    }

    /// Don't reopen this chat as running, and leave what waits in it unsent,
    /// saying why. What it leaves is one whole file, with no changes beside it.
    fn make_chat_inert(root: &Path, id: &str, reason: &str) -> Result<(), PuError> {
        // One that does not exist has nothing to act on.
        fn found<T>(done: std::io::Result<T>) -> std::io::Result<Option<T>> {
            match done {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                done => done.map(Some),
            }
        }
        let running = Self::chat_recovery_path(root, id);
        found(pu_core::fs_retry::remove_file(&running))?;
        let path = Self::chat_store(root, id);
        let changes = disk::changes_path(&path);
        let has_changes = found(changes.symlink_metadata())?.is_some();
        let mut stored = match disk::read(&path) {
            Ok(Some(stored)) => stored,
            // Changes without their whole file are never read: they go.
            Ok(None) => {
                found(pu_core::fs_retry::remove_file(&changes))?;
                return Ok(());
            }
            // A later version may decode it, and send what waits in it.
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                let set_aside = pu_core::id::session_id();
                let aside = path.with_extension(format!("{set_aside}.unreadable"));
                pu_core::fs_retry::rename(&path, &aside)?;
                if has_changes {
                    let beside = path.with_extension(format!("{set_aside}.changes.unreadable"));
                    found(pu_core::fs_retry::rename(&changes, &beside))?;
                }
                pu_core::private_fs::sync_dir(&Self::chats_dir(root))?;
                tracing::warn!(agent_id = id, %error, aside = %aside.display(), "set aside a chat that can't be read");
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if stored.keep_unsent(reason) || has_changes {
            disk::write_whole(&path, &stored)?;
        }
        Ok(())
    }

    /// Make a chat inert before startup restores it, if a checkout can write
    /// it. Whether one can.
    async fn quiet_tracked_chat(&self, agent_id: &str) -> Result<bool, PuError> {
        let Some(root) = self.find_chat_project(agent_id).await else {
            return Ok(false);
        };
        let _activity = self.lock_project(&root).await;
        // A client opened it first.
        if self.live_chat(agent_id).is_some() {
            return Ok(false);
        }
        Self::make_tracked_chat_inert(&root, agent_id).await
    }

    /// Whoever wrote the branch may have written a chat that is in Git, or how
    /// it runs, which the manifest says.
    async fn make_tracked_chat_inert(root: &str, agent_id: &str) -> Result<bool, PuError> {
        const REASON: &str = "This chat's file or .pu/manifest-v2.json is in Git, so someone else may have changed it.";
        let chat = format!(".pu/conversations/{agent_id}.json");
        let changes = format!(".pu/conversations/{agent_id}.changes.ndjson");
        let running = format!(".pu/conversations/{agent_id}.running.json");
        let files = [".pu/manifest-v2.json", &chat, &changes, &running];
        let root = PathBuf::from(root);
        if !crate::git::any_tracked(&root, &files).await? {
            return Ok(false);
        }
        let agent_id = agent_id.to_owned();
        tokio::task::spawn_blocking(move || Self::make_chat_inert(&root, &agent_id, REASON))
            .await
            .map_err(std::io::Error::other)??;
        Ok(true)
    }

    fn chat_recovery_path(project_root: &Path, agent_id: &str) -> PathBuf {
        Self::chat_store(project_root, agent_id).with_extension("running.json")
    }

    /// Status reports for chat agents carry a lease like any other signal.
    /// Clients are only pushed a report when something changes, so while any
    /// chat exists its project gets a periodic push that renews the lease.
    fn start_chat_heartbeat(&self) {
        let chats = self.chats.clone();
        let channels = self.status_channels.clone();
        // Started once and kept: it costs one wakeup every ten seconds.
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
            loop {
                tick.tick().await;
                let roots: std::collections::HashSet<String> = chats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .map(|c| c.project_root.clone())
                    .collect();
                if roots.is_empty() {
                    continue;
                }
                let channels = channels.lock().await;
                for root in roots {
                    if let Some(tx) = channels.get(&root) {
                        let _ = tx.send(());
                    }
                }
            }
        });
    }

    pub(super) fn live_chat(&self, agent_id: &str) -> Option<Arc<ChatSession>> {
        self.chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned()
    }

    /// The chats that are running.
    pub(super) fn live_chat_ids(&self) -> Vec<String> {
        let chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
        chats.keys().cloned().collect()
    }

    /// `session` as the agent it names, without a launch.
    #[cfg(test)]
    pub(crate) fn add_chat(&self, session: Arc<ChatSession>) {
        let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
        chats.insert(session.agent_id.clone(), session);
    }

    /// Find the registered project that owns the agent.
    async fn find_chat_project(&self, agent_id: &str) -> Option<String> {
        let roots = self.agent_storage_roots();
        let agent_id = agent_id.to_owned();
        tokio::task::spawn_blocking(move || {
            roots.into_iter().find(|root| {
                pu_core::manifest::read_manifest(Path::new(root))
                    .is_ok_and(|manifest| manifest.find_agent(&agent_id).is_some())
            })
        })
        .await
        .ok()
        .flatten()
    }

    /// A chat agent's project, manifest entry, working directory and
    /// worktree, read from its project's manifest.
    pub(super) async fn find_chat_entry(
        &self,
        agent_id: &str,
    ) -> Option<(String, AgentEntry, String, Option<String>)> {
        let root = self.find_chat_project(agent_id).await?;
        let manifest = self.read_manifest_async(&root).await.ok()?;
        match manifest.find_agent(agent_id)? {
            AgentLocation::Root(agent) => Some((root.clone(), agent.clone(), root, None)),
            AgentLocation::Worktree { worktree, agent } => Some((
                root,
                agent.clone(),
                worktree.path.clone(),
                Some(worktree.id.clone()),
            )),
        }
    }

    /// The launch arguments saved for a chat agent at spawn, if any.
    #[allow(clippy::result_large_err)]
    pub(super) async fn read_chat_args(
        &self,
        project_root: &str,
        agent_id: &str,
        entry: &AgentEntry,
    ) -> Result<Vec<String>, Response> {
        if !entry.has_chat_launch_args {
            return Ok(Vec::new());
        }
        let path = Self::chat_args_path(Path::new(project_root), agent_id);
        tokio::task::spawn_blocking(move || -> std::io::Result<Vec<String>> {
            let file = pu_core::private_fs::open_private_no_follow(&path)?;
            pu_core::private_fs::check_private_file(&file, &path)?;
            serde_json::from_reader(file).map_err(std::io::Error::other)
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|result| result)
        .map_err(|e| Response::Error {
            code: "IO_ERROR".into(),
            message: format!("could not read saved chat launch arguments: {e}"),
            detail: None,
        })
    }

    /// The session for a chat agent, rebuilt from the manifest and the stored
    /// conversation if this daemon has not loaded it yet.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn chat(&self, agent_id: &str) -> Result<Arc<ChatSession>, Response> {
        self.load_chat(agent_id, None).await
    }

    #[allow(clippy::result_large_err)]
    async fn load_chat(
        &self,
        agent_id: &str,
        restoring: Option<Restore>,
    ) -> Result<Arc<ChatSession>, Response> {
        if restoring.is_none()
            && let Some(session) = self.live_chat(agent_id)
        {
            let _activity = self.lock_chat(&session).await?;
            return Ok(session);
        }
        let Some(project_root) = self.find_chat_project(agent_id).await else {
            return Err(Self::agent_not_found(agent_id));
        };
        let _activity = self.lock_project(&project_root).await;
        if let Some(error) = self.project_removed(&project_root) {
            return Err(error);
        }
        // The initial lookup only establishes ownership. Reload under the lock
        // to respect a suspension that completed while this request waited.
        let manifest = self
            .read_manifest_async(&project_root)
            .await
            .map_err(|error| Self::error_response(&error))?;
        let (entry, cwd, worktree_id) = match manifest.find_agent(agent_id) {
            Some(AgentLocation::Root(agent)) => (
                agent,
                self.verify_root_agent_cwd(&project_root).await?,
                None,
            ),
            Some(AgentLocation::Worktree { agent, worktree }) => {
                (agent, worktree.path.as_str(), Some(worktree.id.as_str()))
            }
            None => return Err(Self::agent_not_found(agent_id)),
        };
        if !entry.mode.is_chat() {
            return Err(not_chat(agent_id));
        }
        let cfg =
            config::load_config_strict(Path::new(&project_root)).map_err(|e| Response::Error {
                code: "CONFIG_ERROR".into(),
                message: format!("failed to load config: {e}"),
                detail: None,
            })?;
        let agent_cfg =
            config::resolve_agent(&cfg, &entry.agent_type).ok_or_else(|| Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: format!("unknown agent type: {}", entry.agent_type),
                detail: None,
            })?;
        let args = self.read_chat_args(&project_root, agent_id, entry).await?;
        let launch = self
            .chat_launch(&project_root, agent_cfg, entry, cwd, worktree_id, &args)
            .await?;
        if let Some(intent) = restoring
            && (entry.suspended
                || !entry.status.is_alive()
                || !launch.may_restore(
                    &Self::chat_recovery_path(Path::new(&project_root), agent_id),
                    intent,
                ))
        {
            return Err(Response::Error {
                code: "INVALID_STATE".into(),
                message: "the chat launch is no longer eligible for recovery".into(),
                detail: None,
            });
        }
        let unreadable = |error: std::io::Error| Response::Error {
            code: "CONVERSATION_STORE_ERROR".into(),
            message: format!("could not read the stored conversation: {error}"),
            detail: None,
        };
        self.await_late_writers(&project_root, Some(agent_id))
            .await?;
        let store = Self::chat_store(Path::new(&project_root), agent_id);
        let mut stored = Self::read_stored_chat(store.clone())
            .await
            .map_err(unreadable)?;
        // What waits in it would go ahead of what the person sends.
        if stored.as_ref().is_some_and(|it| it.has_held_message())
            && Self::make_tracked_chat_inert(&project_root, agent_id)
                .await
                .map_err(|error| unreadable(std::io::Error::other(error)))?
        {
            stored = Self::read_stored_chat(store).await.map_err(unreadable)?;
        }
        // Another request may have loaded it while this one read the disk.
        if let Some(session) = self.live_chat(agent_id) {
            return Ok(session);
        }
        let session = self.open_chat(
            &project_root,
            agent_id,
            launch,
            stored,
            !entry.triggers.is_empty(),
            entry.naming.is_none(),
        )?;
        self.attach_routes(&entry.agent_type, &project_root, cwd, &session)
            .await;
        Ok(session)
    }

    async fn read_stored_chat(path: PathBuf) -> std::io::Result<Option<StoredConversation>> {
        tokio::task::spawn_blocking(move || disk::read(&path))
            .await
            .map_err(std::io::Error::other)?
    }

    pub(super) async fn lock_chat(
        &self,
        session: &Arc<ChatSession>,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, Response> {
        let activity = self.lock_project(&session.project_root).await;
        if let Some(error) = self.project_removed(&session.project_root) {
            return Err(error);
        }
        if !self
            .live_chat(&session.agent_id)
            .is_some_and(|current| Arc::ptr_eq(&current, session))
        {
            return Err(Self::agent_not_found(&session.agent_id));
        }
        Ok(activity)
    }

    pub(super) fn project_chats(&self, root: &str) -> Vec<Arc<ChatSession>> {
        self.chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|chat| pu_core::canon::same_path(&chat.project_root, root))
            .cloned()
            .collect()
    }

    /// Wait, at most [`LATE_WAIT`], for the last saves still running of the
    /// chats retired in `root` (of `agent_id` only, if given). Refused while
    /// one runs: the chat opened anew would share its files with it.
    #[allow(clippy::result_large_err)]
    pub(super) async fn await_late_writers(
        &self,
        root: &str,
        agent_id: Option<&str>,
    ) -> Result<(), Response> {
        let late: Vec<_> = {
            let writers = self.late_writers.lock().unwrap_or_else(|e| e.into_inner());
            writers
                .iter()
                .filter(|(id, (project, _))| {
                    pu_core::canon::same_path(project, root)
                        && agent_id.is_none_or(|agent| agent == id.as_str())
                })
                .map(|(_, (_, writer))| writer.clone())
                .collect()
        };
        let deadline = tokio::time::Instant::now() + LATE_WAIT;
        for writer in late {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if !writer.wait(left).await {
                return Err(Response::Error {
                    code: "CHAT_SAVING".into(),
                    message: "A chat's last save hasn't finished yet. Try again in a moment."
                        .into(),
                    detail: None,
                });
            }
        }
        Ok(())
    }

    pub(super) async fn retire_project_chats(&self, root: &str) {
        let chats = self.project_chats(root);
        // Each writer is in the map before anything waits for it, and goes
        // when it has ended: a request cut off while retiring loses none.
        for chat in &chats {
            let Some(writer) = chat.writer() else {
                continue;
            };
            let writers = self.late_writers.clone();
            let id = chat.agent_id.clone();
            writers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), (root.to_owned(), writer.clone()));
            tokio::spawn(async move {
                writer.ended().await;
                let mut writers = writers.lock().unwrap_or_else(|e| e.into_inner());
                if writers.get(&id).is_some_and(|(_, it)| it.same(&writer)) {
                    writers.remove(&id);
                }
            });
        }
        // Each a task of its own: begun, it finishes, whether or not this
        // request is still there to wait (a device's session may close). And
        // together: on a disk that hangs, one limit for all, not one each.
        let retiring = chats.into_iter().map(|chat| {
            let map = self.chats.clone();
            let checks = self.checks.clone();
            tokio::spawn(async move {
                chat.retire().await;
                {
                    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                    if map
                        .get(&chat.agent_id)
                        .is_some_and(|it| Arc::ptr_eq(it, &chat))
                    {
                        map.remove(&chat.agent_id);
                    }
                }
                checks.stop(std::slice::from_ref(&chat.agent_id)).await;
            })
        });
        futures_util::future::join_all(retiring.collect::<Vec<_>>()).await;
    }

    /// Stop chat agents' processes, keeping their conversations.
    pub(super) async fn stop_chats(&self, project_root: &str, agent_ids: &[String]) {
        let sessions: Vec<Arc<ChatSession>> = {
            let chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            agent_ids
                .iter()
                .filter_map(|id| {
                    let session = chats.get(id).cloned();
                    if session.is_none() {
                        let _ = std::fs::remove_file(Self::chat_recovery_path(
                            Path::new(project_root),
                            id,
                        ));
                    }
                    session
                })
                .collect()
        };
        self.checks.stop(agent_ids).await;
        for session in sessions {
            session.stop().await;
        }
    }

    /// Stop and forget chat agents, deleting their stored conversations, and
    /// the output kept for terminal agents among them.
    pub(super) async fn remove_chats(&self, project_root: &str, agent_ids: &[String]) {
        let sessions: Vec<Arc<ChatSession>> = {
            let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            agent_ids
                .iter()
                .filter_map(|id| {
                    let _ =
                        std::fs::remove_file(Self::chat_recovery_path(Path::new(project_root), id));
                    // Its last save still runs: it removes both files itself.
                    let late = self.late_writers.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((_, writer)) = late.get(id) {
                        writer.forget();
                    }
                    drop(late);
                    let matches = chats.get(id).is_some_and(|session| {
                        pu_core::canon::same_path(&session.project_root, Path::new(project_root))
                    });
                    matches.then(|| chats.remove(id)).flatten()
                })
                .collect()
        };
        self.checks.stop(agent_ids).await;
        for id in agent_ids {
            self.roles.forget(id).await;
        }
        self.forget_said(agent_ids);
        for session in sessions {
            // Forgotten first, so nothing the stop saves can outlive the kill.
            session.forget();
            session.stop().await;
        }
        // Also covers an agent this daemon never loaded a session for.
        let project = PathBuf::from(project_root);
        let agent_ids = agent_ids.to_vec();
        tokio::task::spawn_blocking(move || {
            Self::remove_finished_output(&project, &agent_ids);
            for id in agent_ids {
                let _ = disk::remove(&Self::chat_store(&project, &id));
                let _ = std::fs::remove_file(Self::chat_args_path(&project, &id));
                let _ = std::fs::remove_file(Self::chat_origin_path(&project, &id));
                crate::chat_attachments::remove_agent_cache(&id);
            }
        })
        .await
        .ok();
    }

    /// Stop every chat agent's process. Used at daemon shutdown.
    /// Stop every chat agent and save its conversation, within `budget`: an
    /// agent slow to stop gets what is left after [`FLUSH_RESERVE`], so the
    /// save still happens before the daemon exits.
    ///
    /// [`FLUSH_RESERVE`]: crate::chat::FLUSH_RESERVE
    pub async fn stop_all_chats(&self, budget: std::time::Duration) {
        self.chat_shutdown.store(true, Ordering::Release);
        let deadline = tokio::time::Instant::now() + budget;
        let stop_by = deadline - budget.min(crate::chat::FLUSH_RESERVE);
        let sessions: Vec<Arc<ChatSession>> = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let mut stops = tokio::task::JoinSet::new();
        for session in sessions {
            stops.spawn(async move {
                let _ = tokio::time::timeout_at(stop_by, session.stop_for_shutdown()).await;
                session
                    .flush(deadline.saturating_duration_since(tokio::time::Instant::now()))
                    .await;
            });
        }
        while stops.join_next().await.is_some() {}
    }

    /// A chat agent's turn state as a signal snapshot, so every client that
    /// shows working, waiting and finished for terminal agents shows the same
    /// for chat agents with no changes. These facts come from the session the
    /// daemon owns, so they are authoritative.
    pub(crate) fn chat_signal(
        &self,
        agent_id: &str,
        worktree_id: Option<&str>,
    ) -> Option<SignalSnapshot> {
        let session = self.live_chat(agent_id)?;
        let summary = session.summary();
        let now = chrono::Utc::now().timestamp_millis();
        let event_id = format!("chat-{}", summary.revision);
        let stuck = session.stuck().map(|(at_ms, _)| PendingAttention {
            request_id: stuck_request(at_ms),
            kind: AttentionKind::Question,
            event_id: stuck_request(at_ms),
            turn_id: None,
            confidence: SignalConfidence::Authoritative,
            actionability: AttentionActionability::default(),
        });
        let mut pending_attention: Vec<_> = summary
            .requests
            .iter()
            .map(|(id, question)| PendingAttention {
                request_id: id.clone(),
                kind: if *question {
                    AttentionKind::Question
                } else {
                    AttentionKind::Permission
                },
                event_id: match pu_core::conversation::is_person_only(id) {
                    true => session.event_of_question(id),
                    false => event_id.clone(),
                },
                turn_id: summary.turn_id.clone(),
                confidence: SignalConfidence::Authoritative,
                actionability: AttentionActionability::default(),
            })
            .chain(stuck)
            .collect();
        // The apps notify of the first: one that they had before goes last.
        pending_attention.sort_by_key(|it| session.is_asked_again(&it.request_id));
        Some(SignalSnapshot {
            schema_version: SIGNAL_SCHEMA_VERSION,
            identity: SignalIdentity {
                agent_id: agent_id.to_owned(),
                worktree_id: worktree_id.map(str::to_owned),
                launch_id: session.signal_launch_id.clone(),
                generation: 0,
                native_session_id: summary.native_session_id.clone().unwrap_or_default(),
            },
            // A message the agent has not yet taken is not work: until it
            // has, say nothing about activity rather than claim it.
            activity: match (summary.running, summary.acknowledged) {
                (true, true) => SignalActivity::Working,
                (true, false) => SignalActivity::Unknown,
                (false, _) => SignalActivity::Idle,
            },
            pending_attention,
            outcome: summary.outcome.map(|status| SignalOutcome {
                kind: match status {
                    TurnStatus::Completed => OutcomeKind::Completed,
                    TurnStatus::Interrupted => OutcomeKind::Interrupted,
                    _ => OutcomeKind::Errored,
                },
                event_id: event_id.clone(),
                turn_id: summary.turn_id.clone(),
                confidence: SignalConfidence::Authoritative,
            }),
            observation: SignalObservation {
                state: ObservationState::Current,
                last_received_at_ms: Some(now),
                expires_at_ms: Some(now + SIGNAL_LEASE_MS),
            },
            evidence: Some(SignalEvidence {
                tool: session.tool().to_owned(),
                tool_version: String::new(),
                adapter_version: "chat-1".into(),
                confidence: SignalConfidence::Authoritative,
                event_id,
            }),
        })
    }

    pub(super) async fn handle_conversation_get(
        &self,
        agent_id: &str,
        limit: Option<usize>,
        before_item_id: Option<&str>,
        queue_preview: bool,
        parts: &Parts,
    ) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        let ask = Ask {
            limit,
            before_item_id,
            queue_preview,
        };
        send_conversation(&session, ask, parts).await
    }

    /// Whether `agent_id` has a conversation to subscribe to.
    pub(super) async fn check_conversation(&self, agent_id: &str) -> Response {
        match self.chat(agent_id).await {
            Ok(_) => Response::Ok,
            Err(error) => error,
        }
    }

    /// Only what changed since a revision, for clients that poll.
    pub(super) async fn handle_conversation_poll(
        &self,
        agent_id: &str,
        after_revision: u64,
        limit: Option<usize>,
        queue_preview: bool,
        parts: &Parts,
    ) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        let room = parts.room(POLL_BYTES).await;
        if let Some(updates) = session
            .updates_since(after_revision, queue_preview, POLL_BYTES)
            .await
        {
            parts.hold(room);
            return Response::ConversationUpdates {
                agent_id: session.agent_id.clone(),
                revision: updates
                    .last()
                    .map_or(after_revision, |update| update.revision),
                events: updates.into_iter().map(|update| update.event).collect(),
            };
        }
        drop(room);
        let ask = Ask {
            limit,
            before_item_id: None,
            queue_preview,
        };
        send_conversation(&session, ask, parts).await
    }

    /// The conversation as it is now, sent as [`Self::handle_conversation_get`]
    /// does, and every change after it, with no gap between.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn subscribe_conversation(
        &self,
        agent_id: &str,
        limit: Option<usize>,
        parts: &Parts,
    ) -> Result<(Response, tokio::sync::broadcast::Receiver<Update>), Response> {
        let session = self.chat(agent_id).await?;
        let ask = Ask {
            limit,
            ..Ask::default()
        };
        match session.transfer(ask, parts).await {
            Ok(closing) => Ok((
                Response::ConversationSubscribed {
                    snapshot: closing.snapshot,
                    first_item_id: closing.first_item_id,
                },
                closing.updates,
            )),
            Err(TransferError::Gone | TransferError::NoSuchItem) => Err(crate::parts::gone()),
        }
    }

    /// The changes after `revision`, `most` bytes of them at most. `None` when
    /// only the conversation as it is now can bring a client up to date.
    pub(crate) async fn conversation_changes(
        &self,
        agent_id: &str,
        revision: u64,
        most: usize,
    ) -> Option<Vec<Update>> {
        let session = self.chat(agent_id).await.ok()?;
        session.updates_since(revision, false, most).await
    }

    pub(super) async fn handle_conversation_send(&self, agent_id: &str, text: &str) -> Response {
        let message = UserMessage {
            text: text.to_owned(),
            ..Default::default()
        };
        self.handle_conversation_message(agent_id, message, None)
            .await
    }

    /// `conversation_send`: a message, with any attachments and mentions.
    pub(super) async fn handle_conversation_message(
        &self,
        agent_id: &str,
        message: UserMessage,
        expected_session: Option<&str>,
    ) -> Response {
        let (_activity, session) = match self.chat_for_activation(agent_id).await {
            Ok(activation) => activation,
            Err(error) => return error,
        };
        self.wake_chat(&session).await;
        let result = session
            .submit_message_bound(message, expected_session)
            .await;
        sent_or_error(agent_id, result.map(|ids| ids.turn_id))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_conversation_submit(
        &self,
        agent_id: &str,
        request_id: &str,
        mut message: UserMessage,
        ui: bool,
        mode: crate::chat::SubmitMode<'_>,
        expected_session: Option<&str>,
        principal: &Principal,
    ) -> Response {
        use pu_core::conversation::{Sender, SenderSource};
        if request_id.starts_with(crate::chat::TRIGGER_REQUEST) {
            return chat_error(ChatError::InvalidState(format!(
                "request IDs that start with {} are the daemon's own",
                crate::chat::TRIGGER_REQUEST
            )));
        }
        if self.sessions.lock().await.contains_key(agent_id) {
            return not_chat(agent_id);
        }
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        // The same request from another sender is another submission.
        let fingerprinted = sender_fingerprint_key(principal);
        let mut fingerprint = message.submission_fingerprint(fingerprinted.as_deref(), ui);
        if let Some(session) = expected_session {
            fingerprint.push_str(":session:");
            fingerprint.push_str(session);
        }
        if let crate::chat::SubmitMode::Steer { expected_turn } = mode {
            fingerprint.push_str(":steer");
            if let Some(turn) = expected_turn {
                fingerprint.push(':');
                fingerprint.push_str(turn);
            }
        }
        // An unbound follow-up is the ordinary text submission. Preserve its
        // fingerprint so a CLI retry can reconcile a receipt from an older daemon.
        if let crate::chat::SubmitMode::FollowUp {
            expected_turn: Some(turn),
        } = mode
        {
            fingerprint.push_str(":follow-up:");
            fingerprint.push_str(turn);
        }
        // Only the person cuts off what Claude is doing. Anyone else's steer
        // goes in like an ordinary message, once the running tool ends.
        let mode = match mode {
            crate::chat::SubmitMode::Steer { expected_turn } if !may_steer(&session, principal) => {
                crate::chat::SubmitMode::FollowUp { expected_turn }
            }
            mode => mode,
        };
        message.sender = Some(proven_sender(principal).await.unwrap_or_else(|| {
            Sender::from_source(if ui {
                SenderSource::Ui
            } else {
                SenderSource::Cli
            })
        }));
        let _activity = match self.lock_chat(&session).await {
            Ok(activity) => activity,
            Err(error) => return error,
        };
        self.wake_chat(&session).await;
        match session
            .submit_tracked_bound(request_id, fingerprint, message, mode, expected_session)
            .await
        {
            Ok(delivery) => Response::ConversationReceipt {
                agent_id: agent_id.to_owned(),
                delivery: Box::new(delivery),
                requests: Vec::new(),
            },
            Err(error) => chat_error(error),
        }
    }

    pub(super) async fn handle_conversation_delivery(
        &self,
        agent_id: &str,
        request_id: Option<&str>,
        turn_id: Option<&str>,
    ) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        match session.delivery(request_id, turn_id).await {
            Ok(Some((delivery, requests))) => Response::ConversationReceipt {
                agent_id: agent_id.to_owned(),
                delivery: Box::new(delivery),
                requests,
            },
            Ok(None) => Response::Error {
                code: "DELIVERY_NOT_FOUND".into(),
                message: "no submission matches this receipt".into(),
                detail: None,
            },
            Err(error) => chat_error(error),
        }
    }

    pub(super) async fn handle_conversation_attachment_read(
        &self,
        agent_id: &str,
        item_id: &str,
        index: usize,
        mut offset: u64,
        parts: &Parts,
    ) -> Response {
        use base64::Engine as _;
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        let room = parts.room(BATCH_BYTES).await;
        loop {
            let (bytes, done) = match session.read_attachment(item_id, index, offset).await {
                Ok(read) => read,
                Err(error) => return chat_error(error),
            };
            offset += bytes.len() as u64;
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            if done {
                parts.hold(room);
                return Response::ConversationAttachmentData { data_base64 };
            }
            let chunk = Response::DataChunk {
                part: DataPart::Data,
                data_base64,
            };
            if parts.send(chunk).await.is_err() {
                return crate::parts::gone();
            }
        }
    }

    pub(super) async fn handle_conversation_set_model(
        &self,
        agent_id: &str,
        model: &str,
    ) -> Response {
        match self.chat_for_activation(agent_id).await {
            Ok((_activity, session)) => ok_or_error(session.set_model(model).await),
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_set_mode(
        &self,
        agent_id: &str,
        mode: &str,
    ) -> Response {
        match self.chat_for_activation(agent_id).await {
            Ok((_activity, session)) => match keeps_its_mode(&session) {
                Some(refusal) => refusal,
                None => ok_or_error(session.set_mode(mode).await),
            },
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_set_effort(
        &self,
        agent_id: &str,
        effort: &str,
    ) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => ok_or_error(session.set_effort(effort).await),
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_set_setting(
        &self,
        agent_id: &str,
        setting_id: &str,
        value: &str,
    ) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => match keeps_its_mode(&session) {
                Some(refusal) => refusal,
                None => ok_or_error(session.set_setting(setting_id, value).await),
            },
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_steer(
        &self,
        agent_id: &str,
        queued_id: &str,
        principal: &Principal,
    ) -> Response {
        match self.chat_for_activation(agent_id).await {
            Ok((_, session)) if !may_steer(&session, principal) => not_theirs_to_cut_off(),
            Ok((_activity, session)) => ok_or_error(session.steer(queued_id).await),
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_steer_tracked(
        &self,
        agent_id: &str,
        queued_id: &str,
        expected_turn_id: Option<&str>,
        principal: &Principal,
    ) -> Response {
        match self.chat_for_activation(agent_id).await {
            Ok((_, session)) if !may_steer(&session, principal) => not_theirs_to_cut_off(),
            Ok((_activity, session)) => match session
                .steer_queued(queued_id, true, expected_turn_id)
                .await
            {
                Ok(delivery) => Response::ConversationReceipt {
                    agent_id: agent_id.to_owned(),
                    delivery: Box::new(delivery),
                    requests: Vec::new(),
                },
                Err(error) => chat_error(error),
            },
            Err(error) => error,
        }
    }

    pub(super) async fn handle_conversation_unqueue(
        &self,
        agent_id: &str,
        queued_id: &str,
    ) -> Response {
        match self.chat_for_activation(agent_id).await {
            Ok((_activity, session)) => ok_or_error(session.unqueue(queued_id).await),
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_compact(&self, agent_id: &str) -> Response {
        let (_activity, session) = match self.chat_for_activation(agent_id).await {
            Ok(activation) => activation,
            Err(e) => return e,
        };
        self.wake_chat(&session).await;
        sent_or_error(agent_id, session.compact().await)
    }

    pub(super) async fn handle_conversation_retry(&self, agent_id: &str) -> Response {
        let (_activity, session) = match self.chat_for_activation(agent_id).await {
            Ok(activation) => activation,
            Err(e) => return e,
        };
        self.wake_chat(&session).await;
        let retried = match self.retry_trigger_message(&session).await {
            Ok(Some(turn_id)) => Ok(turn_id),
            Ok(None) => session.retry().await,
            Err(error) => Err(error),
        };
        sent_or_error(agent_id, retried)
    }

    async fn chat_for_activation(
        &self,
        agent_id: &str,
    ) -> Result<(tokio::sync::OwnedMutexGuard<()>, Arc<ChatSession>), Response> {
        let session = self.chat(agent_id).await?;
        let activity = self.lock_chat(&session).await?;
        Ok((activity, session))
    }

    /// A message to a benched chat agent puts it back in play.
    async fn wake_chat(&self, session: &ChatSession) {
        let root = session.project_root.clone();
        let agent_id = session.agent_id.clone();
        let woke = tokio::task::spawn_blocking(move || {
            let mut woke = false;
            pu_core::manifest::update_manifest(Path::new(&root), |mut m| {
                if let Some(agent) = m.find_agent_mut(&agent_id)
                    && agent.suspended
                {
                    agent.suspended = false;
                    agent.suspended_at = None;
                    woke = true;
                }
                m
            })
            .ok();
            woke
        })
        .await
        .unwrap_or(false);
        if woke {
            self.notify_status_change(&session.project_root).await;
        }
    }

    pub(super) async fn handle_conversation_interrupt(&self, agent_id: &str) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => {
                // Before the turn ends, or a loop would go on from it.
                let stopped = Box::pin(self.stop_chat_triggers(&session)).await;
                match session.interrupt().await {
                    Ok(()) => Response::Ok,
                    // Stop also ends a check that runs between two turns.
                    Err(ChatError::NotRunning) if stopped => Response::Ok,
                    Err(e) => chat_error(e),
                }
            }
            Err(e) => e,
        }
    }

    /// The question with a plan that `request_id` stands in for.
    pub(super) async fn handle_conversation_plan(
        &self,
        principal: &Principal,
        agent_id: &str,
        request_id: &str,
    ) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(e) => return e,
        };
        match session.plan(request_id).await {
            Ok((mut request, plan, texts)) => {
                if principal.is_a_computer() {
                    crate::chat::person::shown_elsewhere(&mut request);
                }
                Response::ConversationPlan {
                    request,
                    plan,
                    texts,
                }
            }
            Err(e) => chat_error(e),
        }
    }

    /// The question that a phone shows for `request_id`, and signs for.
    pub(super) async fn handle_conversation_signed(
        &self,
        agent_id: &str,
        request_id: &str,
    ) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => match session.signed(request_id).await {
                Ok((question, machine)) => Response::ConversationSigned {
                    question: question.text,
                    keys: question.keys,
                    entry: question.entry,
                    machine,
                },
                Err(e) => chat_error(e),
            },
            Err(e) => e,
        }
    }

    /// A phone's signed yes. Whose it is, the signature says: the phone needn't
    /// be confirmed here.
    pub(super) async fn handle_conversation_sign(
        &self,
        principal: &Principal,
        agent_id: &str,
        request_id: &str,
        yes: (&str, &str, &str),
    ) -> Response {
        if !principal.is_the_person() {
            return crate::roles::person_only();
        }
        match self.chat(agent_id).await {
            Ok(session) => ok_or_error(session.sign(request_id, yes).await),
            Err(e) => e,
        }
    }

    pub(crate) async fn handle_conversation_respond(
        &self,
        principal: &Principal,
        agent_id: &str,
        request_id: &str,
        decision: &Decision,
    ) -> Response {
        if pu_core::conversation::is_person_only(request_id) && !principal.is_the_person() {
            return crate::roles::person_only();
        }
        // A no is taken from whoever may see the question.
        if pu_core::conversation::is_person_only(request_id)
            && !crate::chat::person::only_refuses(request_id, decision)
            && let Err(refused) = self.may_answer_for_the_person(principal)
        {
            return *refused;
        }
        if principal.is_a_computer() && crate::chat::person::is_for_good(request_id, decision) {
            return Response::error(
                crate::roles::PERSON_ONLY,
                "“Always” and “Never” are said at the computer whose apps they are about, or on a phone",
            );
        }
        match self.chat(agent_id).await {
            Ok(session)
                if !session
                    .may_answer(&principal.access(), request_id, decision)
                    .await =>
            {
                Response::error(
                    crate::roles::ROLE_REFUSED,
                    format!(
                        "the role `{}` may answer this for once, not for good: that needs the permission `configure`",
                        principal.access().role
                    ),
                )
            }
            Ok(session) => match session.respond(request_id, decision).await {
                Ok(()) => {
                    if principal.is_the_person() {
                        session.person_is_there().await;
                    }
                    Response::Ok
                }
                Err(e) => chat_error(e),
            },
            Err(e) => e,
        }
    }

    /// `pu read` for a chat agent: the conversation as read records.
    pub(super) async fn read_chat(
        &self,
        session: &ChatSession,
        since: Option<&str>,
        limit: usize,
    ) -> Response {
        use pu_core::read::{ReadReport, Runtime, SourceKind, Transcript, paginate};
        let snapshot = session.snapshot().await;
        let transcript = Transcript {
            records: pu_core::conversation::to_read_records(&snapshot),
            pending_tail: snapshot.is_running(),
            revision: String::new(),
        };
        let source = format!("chat:{}", session.agent_id);
        match paginate(&source, &transcript, since, limit) {
            Ok(page) => Response::ReadResult(ReadReport {
                agent_id: session.agent_id.clone(),
                runtime: match session.tool() {
                    "claude" => Runtime::Claude,
                    "codex" => Runtime::Codex,
                    "pi" => Runtime::Pi,
                    _ => Runtime::Acp,
                },
                session_id: snapshot.thread.native_session_id.unwrap_or_default(),
                source_kind: SourceKind::Transcript,
                page,
            }),
            Err(e) => Response::Error {
                code: "READ_FAILED".into(),
                message: e.to_string(),
                detail: None,
            },
        }
    }
}

pub(super) struct ChatCommand {
    kind: DriverKind,
    command: String,
    args: Vec<String>,
    session: ConfiguredSession,
}

/// What an agent's launch args say about its session.
#[derive(Debug, PartialEq, Eq)]
struct ConfiguredSession {
    model: Option<String>,
    permission: PermissionMode,
    sandbox: Option<CodexSandbox>,
    /// The args left once the model and policy flags are taken out.
    rest: Vec<String>,
    /// Claude: Remote Control asked for with `--remote-control`/`--rc`.
    remote_control: Option<RemoteControl>,
    /// Warnings for the chat about launch flags it cannot honour.
    notes: Vec<String>,
}

/// Read the model and permission mode from launch args, in each agent's own
/// flags: Claude `--model`, `--permission-mode`, `--dangerously-skip-permissions`;
/// Codex `-m`/`--model`, `-a`/`--ask-for-approval`, `-s`/`--sandbox`,
/// `--dangerously-bypass-approvals-and-sandbox`
/// (`--yolo`); ACP agents `-m`/`--model`; pi `--model`. Unrecognized modes stay in the args.
fn configured_session(kind: DriverKind, args: Vec<String>) -> ConfiguredSession {
    let mut model = None;
    let mut permission = PermissionMode::AgentDefault;
    let mut sandbox = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg.clone(), None),
        };
        let model_flag = flag == "--model"
            || (matches!(kind, DriverKind::Codex | DriverKind::Acp) && flag == "-m");
        let mode_flag = match kind {
            DriverKind::Claude => flag == "--permission-mode",
            DriverKind::Codex => flag == "-a" || flag == "--ask-for-approval",
            DriverKind::Acp | DriverKind::Pi => false,
        };
        let sandbox_flag = kind == DriverKind::Codex && matches!(flag.as_str(), "-s" | "--sandbox");
        if model_flag || mode_flag || sandbox_flag {
            let value = match inline {
                Some(value) => Some(value),
                None if args.peek().is_some_and(|next| !next.starts_with('-')) => args.next(),
                None => None,
            };
            let Some(value) = value else {
                rest.push(arg);
                continue;
            };
            if model_flag {
                model = Some(value);
                continue;
            }
            if sandbox_flag {
                if let Some(value) = CodexSandbox::from_flag(&value) {
                    sandbox = Some(value);
                } else {
                    rest.extend([flag, value]);
                }
                continue;
            }
            let mode = match (kind, value.as_str()) {
                (DriverKind::Claude, "default") | (DriverKind::Codex, "untrusted") => {
                    Some(PermissionMode::Ask)
                }
                (DriverKind::Claude, "acceptEdits") | (DriverKind::Codex, "on-request") => {
                    Some(PermissionMode::AcceptEdits)
                }
                (DriverKind::Claude, "plan") => Some(PermissionMode::Plan),
                (DriverKind::Claude, "bypassPermissions") | (DriverKind::Codex, "never") => {
                    Some(PermissionMode::Auto)
                }
                _ => None,
            };
            match mode {
                Some(mode) => permission = mode,
                None => {
                    if kind == DriverKind::Claude {
                        // Let Claude handle native modes the shared controls don't label.
                        permission = PermissionMode::AgentDefault;
                    }
                    rest.extend([flag, value]);
                }
            }
            continue;
        }
        let bypass = match kind {
            DriverKind::Claude => arg == "--dangerously-skip-permissions",
            DriverKind::Codex => {
                arg == "--dangerously-bypass-approvals-and-sandbox" || arg == "--yolo"
            }
            DriverKind::Acp | DriverKind::Pi => false,
        };
        if bypass {
            permission = PermissionMode::Auto;
            if kind == DriverKind::Codex {
                sandbox = Some(CodexSandbox::DangerFullAccess);
            }
            continue;
        }
        rest.push(arg);
    }
    ConfiguredSession {
        model,
        permission,
        sandbox,
        rest,
        remote_control: None,
        notes: Vec::new(),
    }
}

/// What a chat driver needs in its environment beyond the person's own.
///
/// Claude Code turns Artifacts off in `-p` stream-json mode (its gate answers
/// `sdk_default_off`) unless `CLAUDE_CODE_ARTIFACT` is set, so `/design` would only
/// offer consent and no `mcp__claude-artifacts__*` tools would load. The variable
/// is undocumented and a later Claude Code may change it. A value the person set
/// themselves, `0` included, is left as it is.
///
/// `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` is not set: Claude Code
/// 2.1.337 ignores it in `-p` mode (checked live). A bypass chat gets the kit's
/// `allow_safety_checks` instead (`Launch::allow_safety_checks`).
/// How long a chat agent's process may sit idle before the daemon stops it
/// (`chatIdleStopMinutes` in `.pu/config.yaml`). Unset, or a config that
/// cannot be read, keeps it running between turns.
fn chat_idle_stop(project_root: &Path) -> Option<std::time::Duration> {
    config::load_config(project_root).chat_idle_stop()
}

fn driver_env(kind: DriverKind, env: &mut Vec<(String, String)>) {
    const ARTIFACT: &str = "CLAUDE_CODE_ARTIFACT";
    if kind == DriverKind::Claude && !env.iter().any(|(key, _)| key == ARTIFACT) {
        env.push((ARTIFACT.into(), "1".into()));
    }
}

/// Claude Code's launch flags that `-p` stream-json mode ignores (2.1.335):
/// `--remote-control [name]` (`--rc`) starts no bridge there, so it is
/// taken out and turned on through Claude's `remote_control` request.
/// `--chrome` adds no browser tools there, so it is taken out with a
/// warning for the chat. `--no-chrome` already holds and stays.
fn claude_print_mode_flags(args: &mut Vec<String>, session: &mut ConfiguredSession) {
    const CHROME_NOTE: &str = "Claude Code ignores --chrome in chat mode, so Claude in Chrome is \
                               off for this agent. Spawn it with --terminal to use it.";
    let mut kept = Vec::with_capacity(args.len());
    let mut taken = std::mem::take(args).into_iter().peekable();
    while let Some(arg) = taken.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        match flag {
            "--remote-control" | "--rc" => {
                let name = inline
                    .or_else(|| taken.next_if(|next| !next.starts_with('-')))
                    .filter(|name| !name.trim().is_empty());
                session.remote_control = Some(RemoteControl { name });
            }
            "--chrome" if inline.is_none() => {
                if !session.notes.iter().any(|note| note == CHROME_NOTE) {
                    session.notes.push(CHROME_NOTE.to_owned());
                }
            }
            _ => kept.push(arg),
        }
    }
    *args = kept;
}

/// pi's flags that choose its session or its output, or make it print and
/// exit. The chat driver decides those; every other flag is passed on.
fn pi_leaves_chat(arg: &str) -> bool {
    matches!(
        arg.split('=').next().unwrap_or(arg),
        "--print"
            | "-p"
            | "--continue"
            | "-c"
            | "--resume"
            | "-r"
            | "--session"
            | "--session-id"
            | "--session-dir"
            | "--fork"
            | "--no-session"
            | "--export"
            | "--list-models"
    ) || arg.starts_with("--mode=")
}

/// Why the installed version of a known agent cannot be driven as a chat.
pub(super) fn too_old_for_chat(
    agent_type: &str,
    agent_cfg: &AgentConfig,
    version: Option<&str>,
) -> Option<String> {
    if !starts_known_agent(agent_type, agent_cfg) {
        return None;
    }
    pu_core::types::known_agents()
        .find(|agent| agent.id == agent_type)?
        .outdated(version?)
}

/// The name of an agent whose chats are not known to have a plan mode. Those
/// that have one say so in their source.
pub(super) fn cannot_plan(agent_type: &str, agent_cfg: &AgentConfig) -> Option<String> {
    let known = pu_core::types::known_agents().find(|agent| agent.id == agent_type);
    let pi = agent_cfg.driver == Some(DriverKind::Pi);
    let name = known.map_or("pi", |agent| agent.name);
    (pi || (known.is_some()
        && !matches!(agent_type, "gemini" | "qwen" | "kimi" | "cline" | "kilo")))
    .then(|| name.to_owned())
}

/// A known agent's name on a command that is not its own program.
pub(super) fn is_wrapper(agent_type: &str, agent_cfg: &AgentConfig) -> bool {
    pu_core::types::known_agents().any(|agent| agent.id == agent_type)
        && !starts_known_agent(agent_type, agent_cfg)
}

/// Whether PurePoint can hold `agent_type` to the lists of `access`, or why
/// not. Only Claude Code is known to ask before everything it does.
#[allow(clippy::result_large_err)]
pub(super) fn confinable(
    access: &pu_core::roles::Access,
    agent_type: &str,
    agent_cfg: &AgentConfig,
) -> Result<(), Response> {
    let claude =
        agent_type == "claude" && Engine::chat_driver(agent_cfg, agent_type)? == DriverKind::Claude;
    if !claude {
        return Err(cannot_confine(
            access,
            &format!("PurePoint can hold only Claude Code to a list of commands, not {agent_type}"),
        ));
    }
    if command_chosen_by_project(agent_type, agent_cfg) || is_wrapper(agent_type, agent_cfg) {
        return Err(cannot_confine(
            access,
            "`claude` has a command of its own in the config, which may not keep to the list",
        ));
    }
    Ok(())
}

pub(super) fn cannot_confine(access: &pu_core::roles::Access, why: &str) -> Response {
    Response::error(
        crate::roles::ROLE_REFUSED,
        format!("can't start an agent as `{}`: {why}", access.role),
    )
}

/// The command is a known agent's own program and names no other
/// subcommand, so the arguments that start its protocol can be added. A
/// wrapper may not take them.
fn starts_known_agent(agent_type: &str, agent_cfg: &AgentConfig) -> bool {
    let Some(agent) = pu_core::types::known_agents().find(|agent| agent.id == agent_type) else {
        return false;
    };
    let Ok((command, args)) = Engine::parse_agent_command(agent_cfg, agent_type) else {
        return false;
    };
    Path::new(&command)
        .file_stem()
        .is_some_and(|name| agent.programs.iter().any(|program| name == *program))
        && args
            .first()
            .is_none_or(|arg| arg.starts_with('-') || agent.protocol_args.contains(&arg.as_str()))
}

fn custom_claude_permission_tool(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, arg)| {
        if let Some(tool) = arg.strip_prefix("--permission-prompt-tool=") {
            return tool != "stdio";
        }
        arg == "--permission-prompt-tool"
            && args.get(index + 1).map(String::as_str) != Some("stdio")
    })
}

/// The repository picked this agent's program: its config sets the command,
/// or names an agent that PurePoint does not know and this machine gives no
/// command, whose own key is then run as the command.
pub(super) fn command_chosen_by_project(agent_type: &str, agent_cfg: &AgentConfig) -> bool {
    let ours = pu_core::types::default_agents().contains_key(agent_type)
        || pu_core::types::known_agents().any(|agent| agent.id == agent_type);
    match &agent_cfg.project_command {
        Some(command) => {
            agent_cfg.machine_command.is_some()
                || !ours
                || &pu_core::types::default_command(agent_type) != command
        }
        None => agent_cfg.machine_command.is_none() && !ours,
    }
}

/// A lookup can change after the Windows installer updates PATH, so cache by
/// the resolved program rather than the configured command name.
fn probe_key(agent_type: &str, agent_cfg: &AgentConfig, program: &Path) -> String {
    format!(
        "{agent_type}\u{0}{:?}\u{0}{}",
        agent_cfg.driver,
        program.display()
    )
}

/// How long one probe command may take before its answer is "unknown".
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a probe waits for a program that something still has open for writing, such as
/// its installer: Linux doesn't run it until then.
#[cfg(unix)]
const BEING_WRITTEN: std::time::Duration = std::time::Duration::from_secs(1);
/// How long a probe's answer is reused.
const PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(300);
/// The same when the program did not say its version in time: long enough that
/// one slow program does not hold up every question about it.
const SLOW_PROBE_TTL: std::time::Duration = std::time::Duration::from_secs(30);
/// How many programs are asked at once.
const PROBES_AT_ONCE: usize = 4;

#[derive(Debug, PartialEq, Eq)]
enum ProbeError {
    TimedOut,
    CouldNotRun,
}

/// Run one quick command and return its exit status and combined output.
async fn probe(
    command: &str,
    args: &[&str],
    cwd: &str,
    env: &[(String, String)],
) -> Result<(std::process::ExitStatus, String), ProbeError> {
    #[cfg(unix)]
    use std::process::Stdio;

    let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let mut cmd = crate::chat::agent_command(command, &args, env, Path::new(cwd), false)
        .map_err(|_| ProbeError::CouldNotRun)?;
    cmd.current_dir(cwd)
        .env_clear()
        .envs(env.iter().cloned())
        .env_remove("CLAUDECODE")
        .kill_on_drop(true);
    #[cfg(windows)]
    let (child, job) = crate::chat::spawn_contained(
        &mut cmd,
        [
            crate::chat::AgentStream::Null,
            crate::chat::AgentStream::Piped,
            crate::chat::AgentStream::Piped,
        ],
    )
    .map_err(|_| ProbeError::CouldNotRun)?;
    #[cfg(unix)]
    let child = {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let deadline = std::time::Instant::now() + BEING_WRITTEN;
        loop {
            match cmd.spawn() {
                Ok(child) => break child,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(_) => return Err(ProbeError::CouldNotRun),
            }
        }
    };
    let result = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output()).await;
    // On Windows the job owns the shim and every child, including a child
    // holding an output pipe open after the wrapper has already exited.
    #[cfg(windows)]
    drop(job);
    let output = result
        .map_err(|_| ProbeError::TimedOut)?
        .map_err(|_| ProbeError::CouldNotRun)?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok((output.status, text))
}

async fn probe_signed_in(
    agent_type: &str,
    command: &str,
    cwd: &str,
    env: &[(String, String)],
) -> Option<bool> {
    match agent_type {
        "claude" => {
            let (_, text) = probe(command, &["auth", "status"], cwd, env).await.ok()?;
            serde_json::from_str::<serde_json::Value>(text.trim()).ok()?["loggedIn"].as_bool()
        }
        "codex" => {
            let (_, text) = probe(command, &["login", "status"], cwd, env).await.ok()?;
            if text.contains("Not logged in") {
                Some(false)
            } else if text.contains("Logged in") {
                Some(true)
            } else {
                None
            }
        }
        _ => None,
    }
}

impl Engine {
    /// A passive look at one agent's program: is it there, which version,
    /// is it signed in, can it be driven as a chat. Only commands that
    /// print and exit are run, never one that opens a session, starts the
    /// agent's tools or begins a sign-in.
    pub(super) async fn agent_health(
        &self,
        agent_type: &str,
        agent_cfg: &AgentConfig,
        cwd: &str,
    ) -> pu_core::protocol::AgentHealth {
        use pu_core::protocol::{AgentHealth, ChatSupport};
        // A configured driver declares the protocol of the configured command.
        // Custom servers need not implement the built-in agents' help flags.
        if agent_cfg.driver.is_some() {
            return self.located_health(agent_type, agent_cfg, cwd).await;
        }
        let driver = agent_cfg
            .driver
            .or_else(|| DriverKind::for_agent(agent_type));
        let unknown = AgentHealth {
            agent: agent_type.to_owned(),
            installed: false,
            version: None,
            signed_in: None,
            chat: if driver.is_some() {
                ChatSupport::Unknown
            } else {
                ChatSupport::None
            },
            tested_version: None,
            chat_fallback_reason: driver.map(|_| "agent program not found".into()),
        };
        if agent_cfg.command.trim() == "shell" {
            return unknown;
        }
        let env = self.agent_env().await;
        let Some(program) =
            super::resolve_catalog_executable(agent_cfg, agent_type, Path::new(cwd), &env)
        else {
            return unknown;
        };
        let command = program.to_string_lossy();
        let key = probe_key(agent_type, agent_cfg, &program);
        if let Some(health) = self.cached_probe(&key) {
            return health;
        }
        // One probe per program at a time: callers that arrive while it runs
        // wait for its answer instead of starting their own.
        let flight = self.probe_flight(&key);
        let mut flight = flight.lock().await;
        if let Some(health) = flight.clone().or_else(|| self.cached_probe(&key)) {
            return health;
        }
        let capability = async {
            let (args, label) = match (driver, agent_type) {
                (Some(DriverKind::Claude), _) => (&["--help"][..], "Claude --help"),
                (Some(DriverKind::Codex), _) => {
                    (&["app-server", "--help"][..], "Codex app-server --help")
                }
                (Some(DriverKind::Acp), "opencode") => {
                    (&["acp", "--help"][..], "OpenCode acp --help")
                }
                // The others' protocol commands have no help worth trusting:
                // some start the server for it. A program too old for them
                // says so in the chat.
                _ if starts_known_agent(agent_type, agent_cfg) => {
                    return (ChatSupport::Supported, None);
                }
                _ => return (ChatSupport::None, None),
            };
            match probe(&command, args, cwd, &env).await {
                Ok((_, text))
                    if driver == Some(DriverKind::Claude) && text.contains("stream-json") =>
                {
                    (ChatSupport::Supported, None)
                }
                Ok((status, text)) if !status.success() && driver != Some(DriverKind::Claude) => {
                    let reason = status.code().map_or_else(
                        || format!("{label} did not exit normally"),
                        |code| {
                            if driver == Some(DriverKind::Codex)
                                && text.lines().any(|line| {
                                    line.contains("unrecognized subcommand")
                                        && line.contains("app-server")
                                })
                            {
                                format!("Codex app-server is unsupported (exit {code})")
                            } else {
                                format!("{label} failed (exit {code})")
                            }
                        },
                    );
                    (ChatSupport::Unsupported, Some(reason))
                }
                Ok(_) if driver == Some(DriverKind::Claude) => (
                    ChatSupport::Unsupported,
                    Some("agent version is too old for chat".into()),
                ),
                Ok(_) => (ChatSupport::Supported, None),
                Err(ProbeError::TimedOut) => (
                    ChatSupport::Unknown,
                    Some(format!(
                        "{label} timed out after {}s",
                        PROBE_TIMEOUT.as_secs()
                    )),
                ),
                Err(ProbeError::CouldNotRun) => {
                    (ChatSupport::Unknown, Some(format!("could not run {label}")))
                }
            }
        };
        let (version, (mode, reason)) =
            tokio::join!(probe(&command, &["--version"], cwd, &env), capability);
        let version_timed_out = version == Err(ProbeError::TimedOut);
        let version_finished = version.is_ok();
        let version = version.ok().and_then(|(_, text)| {
            pu_core::conversation::version_parts(&text).map(|parts| {
                parts
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(".")
            })
        });
        let (mode, reason) = match too_old_for_chat(agent_type, agent_cfg, version.as_deref()) {
            Some(old) => (ChatSupport::Unsupported, Some(old)),
            None => (mode, reason),
        };
        let tested = pu_core::conversation::tested_version(agent_type);
        let older = match (&version, tested) {
            (Some(have), Some(tested)) => {
                pu_core::conversation::version_parts(have)
                    < pu_core::conversation::version_parts(tested)
            }
            _ => false,
        };
        let health = AgentHealth {
            agent: agent_type.to_owned(),
            installed: true,
            version,
            signed_in: None,
            chat: mode,
            tested_version: older.then(|| tested.unwrap_or_default().to_owned()),
            chat_fallback_reason: reason,
        };
        // Retry missing, timed-out, and unsupported agents after an install or repair.
        if (version_timed_out || version_finished) && health.chat == ChatSupport::Supported {
            self.agent_probes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, (std::time::Instant::now(), health.clone()));
        }
        *flight = Some(health.clone());
        health
    }

    fn cached_probe(&self, key: &str) -> Option<pu_core::protocol::AgentHealth> {
        self.agent_probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .filter(|(at, health)| {
                // Only an answer without a version was slow.
                let ttl = match health.version {
                    Some(_) => PROBE_TTL,
                    None => SLOW_PROBE_TTL,
                };
                at.elapsed() < ttl
            })
            .map(|(_, health)| health.clone())
    }

    /// The probe of `key` in progress, shared by every caller until the last
    /// one is done with it; it then holds the answer they all return.
    fn probe_flight(
        &self,
        key: &str,
    ) -> Arc<tokio::sync::Mutex<Option<pu_core::protocol::AgentHealth>>> {
        let mut flights = self
            .agent_probe_flights
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        flights.retain(|_, flight| flight.strong_count() > 0);
        let slot = flights.entry(key.to_owned()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let flight = Arc::default();
            *slot = Arc::downgrade(&flight);
            flight
        })
    }

    /// Runs, in the background, what the first spawn after the daemon starts
    /// would otherwise wait on: the login shell's environment and the probes
    /// of each agent the machine knows.
    pub fn start_probe_warmup(self: &Arc<Self>) {
        let engine = self.clone();
        tokio::spawn(async move {
            let agents = match pu_core::config::machine_config() {
                Ok(config) => config.agents,
                Err(error) => {
                    tracing::warn!("probe warm-up skipped: {error}");
                    return;
                }
            };
            engine.warm_probes(agents, super::LOGIN_SHELL_TIMEOUT).await;
        });
    }

    /// Fills the login environment, then probes every agent in `agents`
    /// that can run as a chat, as a spawn of it would. Gives up after
    /// `bound`, killing any probe still running; a spawn then probes for
    /// itself.
    pub(crate) async fn warm_probes(
        &self,
        agents: indexmap::IndexMap<String, AgentConfig>,
        bound: std::time::Duration,
    ) {
        let _perf = crate::perf::span("probe_warmup");
        if tokio::time::timeout(bound, self.warm_probes_unbounded(agents))
            .await
            .is_err()
        {
            tracing::warn!("probe warm-up gave up after {bound:?}");
        }
    }

    async fn warm_probes_unbounded(&self, agents: indexmap::IndexMap<String, AgentConfig>) {
        self.agent_env().await;
        let cwd = self
            .home
            .as_deref()
            .unwrap_or(Path::new("/"))
            .to_string_lossy()
            .into_owned();
        let cwd = &cwd;
        use futures_util::StreamExt as _;
        let probes: Vec<_> = agents
            .iter()
            .filter(|(name, cfg)| Self::chat_driver(cfg, name).is_ok())
            .map(|(name, cfg)| self.agent_health(name, cfg, cwd))
            .collect();
        futures_util::stream::iter(probes)
            .buffer_unordered(PROBES_AT_ONCE)
            .for_each(|_| std::future::ready(()))
            .await;
    }

    pub(super) async fn handle_agent_health(&self, project_root: &str) -> Response {
        let cfg = match config::load_config_strict(Path::new(project_root)) {
            Ok(cfg) => cfg,
            Err(e) => {
                return Response::Error {
                    code: "CONFIG_ERROR".into(),
                    message: format!("failed to load config: {e}"),
                    detail: None,
                };
            }
        };
        use futures_util::StreamExt as _;
        let cwd = self.root_agent_cwd(project_root);
        // A command the repository chose is run only when someone starts
        // that agent, never because a page asked how agents are doing.
        let mut reports = Vec::new();
        for (name, agent_cfg) in cfg.agents.iter().filter(|(name, _)| *name != "terminal") {
            // One nobody configured or installed is not worth a line.
            if super::only_known(name, agent_cfg)
                && !self.located_health(name, agent_cfg, cwd).await.installed
            {
                continue;
            }
            reports.push(self.reported_health(name, agent_cfg, cwd));
        }
        let agents = futures_util::stream::iter(reports)
            .buffered(PROBES_AT_ONCE)
            .collect()
            .await;
        let companions = self.route_health(project_root).await;
        Response::AgentHealthReport { agents, companions }
    }

    async fn reported_health(
        &self,
        agent_type: &str,
        agent_cfg: &AgentConfig,
        cwd: &str,
    ) -> pu_core::protocol::AgentHealth {
        let project_command = command_chosen_by_project(agent_type, agent_cfg);
        let mut health = if project_command {
            self.located_health(agent_type, agent_cfg, cwd).await
        } else {
            self.agent_health(agent_type, agent_cfg, cwd).await
        };
        if agent_cfg.mode != Some(pu_core::types::AgentMode::Terminal)
            && Self::chat_driver(agent_cfg, agent_type).is_ok()
        {
            health.chat_fallback_reason =
                match Self::prepare_chat_command(agent_cfg, agent_type, false, &[]) {
                    Err(Response::Error { message, .. }) => Some(message),
                    _ => health.chat_fallback_reason.take(),
                };
            if health.chat_fallback_reason.is_none() {
                health.chat_fallback_reason = self
                    .chat_fallbacks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(
                        cwd.to_owned(),
                        agent_type.to_owned(),
                        agent_cfg.command.clone(),
                    ))
                    .cloned();
            }
        } else {
            health.chat_fallback_reason = None;
        }
        // Capability probes can be cached. Login may have completed just before this request.
        if !project_command
            && health.installed
            && agent_cfg.driver.is_none()
            && let Ok((command, _)) = Self::parse_agent_command(agent_cfg, agent_type)
        {
            let env = self.agent_env().await;
            health.signed_in = probe_signed_in(agent_type, &command, cwd, &env).await;
        }
        health
    }

    /// What can be said about an agent's program without running it: the
    /// answer an explicit spawn already got, else whether it is on `PATH`.
    async fn located_health(
        &self,
        agent_type: &str,
        agent_cfg: &AgentConfig,
        cwd: &str,
    ) -> pu_core::protocol::AgentHealth {
        use pu_core::protocol::{AgentHealth, ChatSupport};
        let env = self.agent_env().await;
        let program = (agent_cfg.command.trim() != "shell")
            .then(|| super::resolve_catalog_executable(agent_cfg, agent_type, Path::new(cwd), &env))
            .flatten();
        if let Some(program) = &program {
            let key = probe_key(agent_type, agent_cfg, program);
            if let Some((at, health)) = self
                .agent_probes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                && at.elapsed() < PROBE_TTL
                && health.version.is_some()
            {
                return health.clone();
            }
        }
        let installed = program.is_some();
        let driver = agent_cfg
            .driver
            .or_else(|| DriverKind::for_agent(agent_type));
        AgentHealth {
            agent: agent_type.to_owned(),
            installed,
            version: None,
            signed_in: None,
            chat: if installed && agent_cfg.driver.is_some() {
                ChatSupport::Supported
            } else if driver.is_some() {
                ChatSupport::Unknown
            } else {
                ChatSupport::None
            },
            tested_version: None,
            chat_fallback_reason: (!installed && driver.is_some())
                .then(|| "agent program not found".into()),
        }
    }
}

#[cfg(test)]
mod chat_config_tests {
    use super::*;

    #[test]
    fn only_the_exact_generated_default_keeps_a_project_command_eligible_for_health_checks() {
        for name in ["claude", "codex", "opencode"] {
            let mut cfg = pu_core::types::default_agents().shift_remove(name).unwrap();
            cfg.project_command = Some(cfg.command.clone());
            assert!(!command_chosen_by_project(name, &cfg));
            cfg.machine_command = Some(format!("/bin/{name}"));
            assert!(command_chosen_by_project(name, &cfg));
            cfg.project_command = None;
            assert!(!command_chosen_by_project(name, &cfg));
            cfg.machine_command = None;
            for command in [
                format!("./{name}"),
                format!("wrapper {name}"),
                format!("{name} --help"),
            ] {
                cfg.project_command = Some(command);
                assert!(command_chosen_by_project(name, &cfg));
            }
        }
        assert!(command_chosen_by_project(
            "custom",
            &AgentConfig::named("custom")
        ));
    }

    #[test]
    fn given_claude_launch_flags_print_mode_ignores_should_translate_or_warn_and_never_drop_them() {
        // given: the launchArgs a user has in ~/.pu/agent-settings.yaml
        let cfg = pu_core::types::default_agents()
            .shift_remove("claude")
            .unwrap();
        let flags = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            Engine::prepare_chat_command(&cfg, "claude", false, &args).unwrap()
        };
        let chrome_note = "Claude Code ignores --chrome in chat mode, so Claude in Chrome is \
                           off for this agent. Spawn it with --terminal to use it.";

        // when
        let user = flags(&["--dangerously-skip-permissions", "--chrome", "--rc"]);

        // then: bypass as before; Remote Control through Claude's request;
        // a warning for --chrome; neither left on Claude's command line,
        // where stream-json mode ignores them
        assert_eq!(user.session.permission, PermissionMode::Auto);
        assert_eq!(
            user.session.remote_control,
            Some(pu_core::conversation::RemoteControl { name: None })
        );
        assert_eq!(user.session.notes, [chrome_note]);
        for gone in ["--chrome", "--rc", "--dangerously-skip-permissions"] {
            assert!(!user.args.iter().any(|a| a == gone), "{:?}", user.args);
        }

        // and: the long flag, a name, the inline form, and flags around it
        for (args, name) in [
            (&["--remote-control"][..], None),
            (
                &["--remote-control", "pu demo", "--verbose"][..],
                Some("pu demo"),
            ),
            (&["--rc=nightly"][..], Some("nightly")),
            (&["--rc", "--verbose"][..], None),
        ] {
            let launch = flags(args);
            assert_eq!(
                launch.session.remote_control,
                Some(pu_core::conversation::RemoteControl {
                    name: name.map(str::to_owned)
                }),
                "{args:?}"
            );
            assert!(launch.session.notes.is_empty());
            assert_eq!(
                launch.args.iter().any(|a| a == "--verbose"),
                args.contains(&"--verbose"),
                "{args:?}"
            );
            assert!(
                !launch
                    .args
                    .iter()
                    .any(|a| a.starts_with("--r") || a == "pu demo"),
                "{:?}",
                launch.args
            );
        }

        // and: --no-chrome already holds in chat mode, so it stays
        let off = flags(&["--no-chrome"]);
        assert!(off.args.iter().any(|a| a == "--no-chrome"));
        assert!(off.session.notes.is_empty());
        assert_eq!(off.session.remote_control, None);
    }

    fn known(agent_type: &str, command: Option<&str>) -> AgentConfig {
        AgentConfig {
            command: command.map_or_else(
                || pu_core::types::default_command(agent_type),
                str::to_owned,
            ),
            ..AgentConfig::named(agent_type)
        }
    }

    #[test]
    fn given_every_known_agent_should_start_its_protocol_without_configuration() {
        for agent in pu_core::types::known_agents() {
            let cfg = known(agent.id, None);
            let launch = Engine::prepare_chat_command(&cfg, agent.id, false, &[]).unwrap();
            assert_eq!(launch.kind, agent.driver, "{}", agent.id);
            assert_eq!(launch.command, agent.programs[0], "{}", agent.id);
            assert_eq!(launch.args, agent.protocol_args, "{}", agent.id);
            assert!(starts_known_agent(agent.id, &cfg), "{}", agent.id);
            assert!(!command_chosen_by_project(agent.id, &cfg), "{}", agent.id);
        }
    }

    #[test]
    fn given_a_command_that_may_not_take_the_protocol_should_not_claim_chat() {
        for (agent, command, chat) in [
            ("goose", "goose session", false),
            ("goose", "goose acp", true),
            ("gemini", "/opt/bin/gemini --sandbox docker", true),
            ("cursor", "/usr/bin/true", false),
            ("aider", "aider", false),
        ] {
            assert_eq!(
                starts_known_agent(agent, &known(agent, Some(command))),
                chat,
                "{command}"
            );
        }
    }

    #[test]
    fn given_an_older_program_should_not_open_as_a_chat() {
        for (agent, command, version, old) in [
            ("pi", None, "0.74.2", true),
            ("pi", None, "0.99.0", false),
            ("gemini", None, "0.46.0", false),
            ("pi", Some("./pi-wrapper"), "0.74.2", false),
        ] {
            let reason = too_old_for_chat(agent, &known(agent, command), Some(version));
            assert_eq!(reason.is_some(), old, "{agent} {version}: {reason:?}");
        }
    }

    #[test]
    fn given_an_agent_without_a_known_plan_mode_should_be_named() {
        for (agent, plans) in [("pi", false), ("cursor", false), ("gemini", true)] {
            assert_eq!(cannot_plan(agent, &known(agent, None)).is_none(), plans);
        }
        assert_eq!(cannot_plan("claude", &AgentConfig::named("claude")), None);
        assert_eq!(cannot_plan("mine", &AgentConfig::named("mine")), None);
    }

    #[test]
    fn given_pi_flags_should_pass_on_all_but_those_that_leave_the_chat() {
        let prepare = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
            Engine::prepare_chat_command(&known("pi", None), "pi", false, &args)
        };
        let launch = prepare(&["--model", "p/one", "--thinking", "high"]).unwrap();
        assert_eq!(launch.session.model.as_deref(), Some("p/one"));
        assert_eq!(launch.args, ["--thinking", "high", "--mode", "rpc"]);
        assert_eq!(prepare(&["--mode", "rpc"]).unwrap().args, ["--mode", "rpc"]);
        for refused in [
            &["-p"][..],
            &["--continue"],
            &["--session=s1"],
            &["--mode", "json"],
            &["--mode=json"],
        ] {
            assert!(prepare(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn both_codex_approval_bypass_flags_work_in_chat() {
        let cfg = pu_core::types::default_agents()
            .shift_remove("codex")
            .unwrap();
        let defaults = Engine::prepare_chat_command(&cfg, "codex", false, &[]).unwrap();
        assert_eq!(defaults.session.permission, PermissionMode::AgentDefault);
        for flag in ["--dangerously-bypass-approvals-and-sandbox", "--yolo"] {
            let launch =
                Engine::prepare_chat_command(&cfg, "codex", false, &[flag.into()]).unwrap();
            assert_eq!(launch.session.permission, PermissionMode::Auto);
            assert_eq!(launch.session.sandbox, Some(CodexSandbox::DangerFullAccess));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    mod triggers;

    use std::time::Duration;

    use pu_core::conversation::{
        Decision, DriverKind, ItemBody, PermissionMode, Snapshot, TurnStatus,
    };
    use pu_core::protocol::{KillTarget, Request, Response, SuspendTarget};
    use pu_core::signals::{AttentionKind, OutcomeKind, SignalActivity};
    use pu_core::types::AgentMode;
    use std::path::Path;

    use pu_core::types::AgentLocation;
    use tempfile::TempDir;

    use crate::engine::Engine;

    /// A project whose `fake` agent is a user-added ACP agent that opens as a chat.
    async fn project() -> (Engine, String, TempDir) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let pr = root.to_string_lossy().to_string();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        let script = tmp.path().join("agent.sh");
        std::fs::write(&script, crate::chat::FAKE_ACP).unwrap();
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        );
        std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
        (engine, pr, tmp)
    }

    /// The next daemon on a computer that already has `project`.
    fn restarted(project: &str) -> Engine {
        let root = Path::new(project).canonicalize().unwrap();
        let registry = root.with_file_name("projects.json");
        let known = serde_json::json!({"registered": [root], "removed": []});
        std::fs::write(&registry, known.to_string()).unwrap();
        Engine::with_project_registry(registry).unwrap()
    }

    /// A Claude chat launched with bypass permissions has the kit allow
    /// Claude's safety-check asks (while Claude's current mode is bypass);
    /// Claude Code 2.1.337 ignores its own waiver in `-p` mode. No other
    /// mode and no other agent.
    #[tokio::test]
    async fn given_a_claude_chat_launched_in_bypass_should_allow_claudes_safety_checks() {
        async fn allows(agent_type: &str, args: &[&str]) -> bool {
            let tmp = TempDir::new().unwrap();
            let pr = tmp.path().to_string_lossy().into_owned();
            let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
            engine
                .login_env
                .set(vec![("PATH".into(), "/usr/bin:/bin".into())])
                .unwrap();
            engine
                .handle_request(Request::Init {
                    project_root: pr.clone(),
                })
                .await;
            let cfg = pu_core::types::default_agents()
                .shift_remove(agent_type)
                .unwrap();
            let entry: pu_core::types::AgentEntry = serde_json::from_value(serde_json::json!({
                "id": "ag-allow", "name": "allow", "agentType": agent_type, "status": "running",
                "startedAt": "2026-01-01T00:00:00Z", "suspended": false,
            }))
            .unwrap();
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let launch = engine
                .chat_launch(&pr, &cfg, &entry, &pr, None, &args)
                .await
                .unwrap_or_else(|_| panic!("{agent_type} launches"));
            assert!(
                !launch
                    .env
                    .iter()
                    .any(|(key, _)| key == "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS"),
                "the waiver Claude ignores in -p mode is not set"
            );
            launch.allow_safety_checks
        }

        // given a Claude chat launched with bypass permissions, either spelling
        for bypass in [
            &["--dangerously-skip-permissions"][..],
            &["--permission-mode", "bypassPermissions"],
        ] {
            assert!(allows("claude", bypass).await, "{bypass:?}");
        }

        // other modes and other agents
        for (agent_type, args) in [
            ("claude", &[][..]),
            ("claude", &["--permission-mode", "default"]),
            ("claude", &["--permission-mode", "acceptEdits"]),
            ("claude", &["--permission-mode", "plan"]),
            ("claude", &["--permission-mode", "auto"]),
            ("codex", &["--dangerously-bypass-approvals-and-sandbox"]),
            ("opencode", &[]),
        ] {
            assert!(!allows(agent_type, args).await, "{agent_type} {args:?}");
        }
    }

    /// Claude Code's artifact gate is off in `-p` stream-json mode unless
    /// `CLAUDE_CODE_ARTIFACT` is set, so a Claude chat starts with Artifacts on.
    /// Only Claude: Codex and OpenCode are not told. A value the person set in
    /// their own environment, `0` included, is theirs.
    #[tokio::test]
    async fn given_a_claude_chat_agent_should_start_with_claude_code_artifacts_on() {
        async fn launch_env(
            agent_type: &str,
            user: Option<&str>,
        ) -> (Vec<(String, String)>, DriverKind) {
            let tmp = TempDir::new().unwrap();
            let pr = tmp.path().to_string_lossy().into_owned();
            let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
            let mut env: Vec<(String, String)> = vec![("PATH".into(), "/usr/bin:/bin".into())];
            if let Some(value) = user {
                env.push(("CLAUDE_CODE_ARTIFACT".into(), value.into()));
            }
            engine.login_env.set(env).unwrap();
            engine
                .handle_request(Request::Init {
                    project_root: pr.clone(),
                })
                .await;
            let cfg = pu_core::types::default_agents()
                .shift_remove(agent_type)
                .unwrap();
            let entry: pu_core::types::AgentEntry = serde_json::from_value(serde_json::json!({
                "id": "ag-art", "name": "art", "agentType": agent_type, "status": "running",
                "startedAt": "2026-01-01T00:00:00Z", "suspended": false,
            }))
            .unwrap();
            let launch = engine
                .chat_launch(&pr, &cfg, &entry, &pr, None, &[])
                .await
                .unwrap_or_else(|_| panic!("{agent_type} launches"));
            (launch.env, launch.kind)
        }
        fn artifact(env: &[(String, String)]) -> Vec<&str> {
            env.iter()
                .filter(|(key, _)| key == "CLAUDE_CODE_ARTIFACT")
                .map(|(_, value)| value.as_str())
                .collect()
        }

        let (env, kind) = launch_env("claude", None).await;
        assert_eq!(kind, DriverKind::Claude);
        assert_eq!(artifact(&env), ["1"]);

        for agent_type in ["codex", "opencode"] {
            let (env, kind) = launch_env(agent_type, None).await;
            assert_ne!(kind, DriverKind::Claude);
            assert!(artifact(&env).is_empty(), "{agent_type}: {env:?}");
        }

        for value in ["0", "1", ""] {
            let (env, _) = launch_env("claude", Some(value)).await;
            assert_eq!(artifact(&env), [value], "the person's {value:?} wins");
        }
    }

    /// Named: an agent without a name also starts a title session, whose
    /// launch and messages these tests would take for the chat's.
    fn fake_chat_launch(pr: &str, agent: &str, prompt: &str, mode: Option<AgentMode>) -> Request {
        Request::Spawn {
            prefer_chat: Default::default(),
            mode,
            project_root: pr.into(),
            prompt: prompt.into(),
            agent: agent.into(),
            name: Some("Fake".into()),
            base: None,
            root: true,
            worktree: None,
            command: None,
            no_auto: false,
            extra_args: vec![],
            plan_mode: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
            op_id: None,
            role: None,
        }
    }

    async fn spawn(engine: &Engine, pr: &str, prompt: &str, mode: Option<AgentMode>) -> Response {
        spawn_as(engine, pr, "fake", prompt, mode).await
    }

    async fn spawn_as(
        engine: &Engine,
        pr: &str,
        agent: &str,
        prompt: &str,
        mode: Option<AgentMode>,
    ) -> Response {
        engine
            .handle_request(fake_chat_launch(pr, agent, prompt, mode))
            .await
    }

    async fn spawned(engine: &Engine, pr: &str, prompt: &str) -> String {
        match spawn(engine, pr, prompt, None).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        }
    }

    async fn spawned_as(engine: &Engine, pr: &str, agent: &str) -> String {
        match spawn_as(engine, pr, agent, "", None).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        }
    }

    async fn conversation(engine: &Engine, agent_id: &str) -> Snapshot {
        match engine
            .handle_request(Request::ConversationGet {
                queue_preview: false,
                before_item_id: None,
                limit: Default::default(),
                agent_id: agent_id.into(),
            })
            .await
        {
            Response::Conversation { snapshot, .. } => *snapshot,
            other => panic!("expected Conversation, got {other:?}"),
        }
    }

    /// Wait on the conversation's own update stream: no sleeping, no polling.
    async fn until(engine: &Engine, agent_id: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let chat = engine.chat(agent_id).await.expect("a chat agent");
        let (mut snapshot, mut updates) = chat.subscribe().await;
        tokio::time::timeout(Duration::from_secs(20), async {
            while !done(&snapshot) {
                updates.recv().await.expect("update stream open");
                snapshot = chat.snapshot().await;
            }
            snapshot
        })
        .await
        .expect("conversation reached the expected state")
    }

    /// Wait until everything in `snapshot` is on disk.
    async fn saved(engine: &Engine, agent_id: &str, snapshot: &Snapshot) {
        let chat = engine.chat(agent_id).await.expect("a chat agent");
        tokio::time::timeout(Duration::from_secs(5), chat.saved(snapshot.revision))
            .await
            .expect("conversation saved")
            .expect("conversation written");
    }

    async fn allow(engine: &Engine, agent_id: &str) {
        let waiting = until(engine, agent_id, |s| !s.requests.is_empty()).await;
        let response = engine
            .handle_request(Request::ConversationRespond {
                agent_id: agent_id.into(),
                request_id: waiting.requests[0].id.clone(),
                decision: Decision {
                    option_id: Some("yes".into()),
                    ..Decision::default()
                },
            })
            .await;
        assert!(matches!(response, Response::Ok), "{response:?}");
    }

    fn finished(snapshot: &Snapshot) -> bool {
        snapshot
            .turn
            .as_ref()
            .is_some_and(|t| t.status == TurnStatus::Completed)
    }

    async fn status(
        engine: &Engine,
        pr: &str,
        agent_id: &str,
    ) -> pu_core::protocol::AgentStatusReport {
        match engine
            .handle_request(Request::Status {
                project_root: pr.into(),
                agent_id: Some(agent_id.into()),
            })
            .await
        {
            Response::AgentStatus(report) => report,
            other => panic!("expected AgentStatus, got {other:?}"),
        }
    }

    fn code(response: &Response) -> &str {
        match response {
            Response::Error { code, .. } => code,
            _ => "",
        }
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn given_claude_launch_args_should_take_out_the_model_and_permission_mode() {
        // when
        let session = super::configured_session(
            DriverKind::Claude,
            strings(&[
                "--model",
                "opus",
                "--permission-mode=acceptEdits",
                "--verbose",
            ]),
        );
        let skip = super::configured_session(
            DriverKind::Claude,
            strings(&["--dangerously-skip-permissions"]),
        );
        let plan =
            super::configured_session(DriverKind::Claude, strings(&["--permission-mode", "plan"]));

        // then
        assert_eq!(session.model.as_deref(), Some("opus"));
        assert_eq!(session.permission, PermissionMode::AcceptEdits);
        assert_eq!(session.rest, ["--verbose"]);
        assert_eq!(skip.permission, PermissionMode::Auto);
        assert!(skip.rest.is_empty());
        assert_eq!(plan.permission, PermissionMode::Plan);
        assert!(plan.rest.is_empty());
    }

    #[test]
    fn given_codex_launch_args_should_read_its_model_and_approval_policy() {
        // when
        let session = super::configured_session(
            DriverKind::Codex,
            strings(&[
                "-m",
                "gpt-5",
                "--sandbox",
                "workspace-write",
                "-a",
                "untrusted",
            ]),
        );
        let yolo = super::configured_session(DriverKind::Codex, strings(&["--yolo"]));
        let migrated = super::configured_session(
            DriverKind::Codex,
            pu_core::types::resolved_launch_args("codex", Some(&strings(&["--full-auto"]))),
        );

        // then
        assert_eq!(session.model.as_deref(), Some("gpt-5"));
        assert_eq!(session.permission, PermissionMode::Ask);
        assert_eq!(session.sandbox, Some(super::CodexSandbox::WorkspaceWrite));
        assert!(session.rest.is_empty());
        assert_eq!(yolo.permission, PermissionMode::Auto);
        assert_eq!(yolo.sandbox, Some(super::CodexSandbox::DangerFullAccess));
        assert_eq!(migrated.permission, PermissionMode::AcceptEdits);
        assert_eq!(migrated.sandbox, Some(super::CodexSandbox::WorkspaceWrite));
    }

    #[test]
    fn given_no_model_or_permission_flags_should_leave_the_agent_its_defaults() {
        // when
        let session = super::configured_session(DriverKind::Acp, strings(&["--port", "0"]));

        // then
        assert_eq!(session.model, None);
        assert_eq!(session.permission, PermissionMode::AgentDefault);
        assert_eq!(session.rest, ["--port", "0"]);
    }

    #[tokio::test]
    async fn given_an_agent_configured_with_a_model_should_launch_its_chat_with_that_model() {
        // given
        let (engine, pr, tmp) = project().await;
        let script = tmp.path().join("agent.sh");
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n    launchArgs: \"--model fast/model\"\n",
            script.display()
        );
        std::fs::write(Path::new(&pr).join(".pu/config.yaml"), config).unwrap();

        // when
        let agent_id = spawned(&engine, &pr, "").await;

        // then
        let chat = engine.chat(&agent_id).await.expect("a chat agent");
        assert_eq!(chat.launch().model.as_deref(), Some("fast/model"));
        assert_eq!(chat.launch().permission, PermissionMode::AgentDefault);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_engine_state_should_run_a_chats_host_process_as_a_durable_run() {
        // given
        let (engine, pr, tmp) = project().await;
        let report = engine
            .init_engine_state_with(
                &tmp.path().join("home"),
                crate::engine_state::Limits::default(),
            )
            .await
            .unwrap();
        assert!(report.is_empty());

        // when
        let agent_id = spawned(&engine, &pr, "hello").await;

        // then
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let run = loop {
            let run = engine.run_state(&agent_id);
            if run.lifecycle.as_deref() == Some("running") {
                break run;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the chat never ran: {run:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let run_id = run.run_id.expect("a run id");
        let stored = engine.engine_state().unwrap().current_runs().await.unwrap();
        assert!(
            stored
                .iter()
                .any(|current| current.run_id.as_deref() == Some(run_id.as_str())
                    && current.agent_id == agent_id),
            "{stored:?}"
        );
    }

    /// An installed pi nobody configured, in a home of its own.
    #[cfg(unix)]
    async fn project_with_pi() -> (Engine, String, TempDir) {
        use std::os::unix::fs::PermissionsExt;
        let (engine, pr, tmp) = project().await;
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("pi");
        std::fs::write(&program, crate::chat::FAKE_PI).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = |p: &Path| p.display().to_string();
        engine
            .login_env
            .set(vec![
                ("PATH".into(), format!("{}:/usr/bin:/bin", path(&bin))),
                ("HOME".into(), path(tmp.path())),
                ("PI_ARGS".into(), path(&tmp.path().join("args"))),
            ])
            .unwrap();
        (engine, pr, tmp)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_installed_pi_should_chat_with_approvals_and_reopen_its_session() {
        // given
        let (engine, pr, tmp) = project_with_pi().await;
        let Response::AgentHealthReport { agents, .. } = engine.handle_agent_health(&pr).await
        else {
            panic!("expected health");
        };
        let pi = agents.iter().find(|agent| agent.agent == "pi").unwrap();
        assert_eq!(pi.chat, pu_core::protocol::ChatSupport::Supported);
        assert_eq!(pi.version.as_deref(), Some("1.1.0"));
        let cfg = pu_core::config::load_config(Path::new(&pr));
        for agent in agents.iter().filter(|agent| !agent.installed) {
            assert!(
                !super::super::only_known(&agent.agent, &cfg.agents[&agent.agent]),
                "{} is neither installed nor configured",
                agent.agent
            );
        }

        // when
        let agent_id = spawned_as(&engine, &pr, "pi").await;
        let opened = until(&engine, &agent_id, |s| s.session.current_mode.is_some()).await;
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.send("hello").await.unwrap();
        let answered = until(&engine, &agent_id, |s| {
            s.turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;

        // then: pi can ask, because the extension is loaded
        assert_eq!(opened.session.modes.len(), 3);
        assert_eq!(answered.thread.native_session_id.as_deref(), Some("s1"));
        assert!(answered.items.iter().any(|item| matches!(
            &item.body, ItemBody::AssistantMessage { text } if text == "hi there"
        )));
        let extension = tmp.path().join(".pu/pi/approvals.ts");
        assert_eq!(
            std::fs::read_to_string(&extension).unwrap(),
            pu_core::conversation::pi::APPROVAL_EXTENSION
        );

        // and: the chat says once that it does not ask
        let notes = |s: &Snapshot| {
            s.items
                .iter()
                .filter(|item| {
                    matches!(&item.body, ItemBody::Notice { text, .. } if text == crate::chat::PI_DOES_NOT_ASK)
                })
                .count()
        };
        assert_eq!(notes(&answered), 1);

        // and: the next process opens the session the first one saved
        chat.stop().await;
        chat.send("again").await.unwrap();
        let again = until(&engine, &agent_id, |s| {
            !s.is_running() && s.items.len() >= 5
        })
        .await;
        assert_eq!(notes(&again), 1);
        let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
        let args: Vec<_> = args.lines().collect();
        let extension = format!("--extension {}", extension.display());
        assert!(args[0].starts_with("--mode rpc"), "{args:?}");
        assert!(
            args.iter().all(|args| args.contains(&extension)),
            "{args:?}"
        );
        assert!(!args[0].contains("--session"), "{args:?}");
        assert!(args[1].contains("--session s1"), "{args:?}");
        chat.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_new_pi_session_without_a_reply_should_reopen_under_its_own_id() {
        // given: `/new` names a session that pi has not saved yet
        let (engine, pr, tmp) = project_with_pi().await;
        let agent_id = spawned_as(&engine, &pr, "pi").await;
        until(&engine, &agent_id, |s| s.session.current_mode.is_some()).await;
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.send("/new").await.unwrap();
        until(&engine, &agent_id, |s| {
            s.thread.native_session_id.as_deref() == Some("s1")
        })
        .await;

        // when
        chat.stop().await;
        chat.send("hello").await.unwrap();
        let s = until(&engine, &agent_id, |s| {
            s.turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;

        // then
        let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
        let last = args.lines().last().unwrap();
        assert!(last.contains("--session-id s1"), "{args}");
        assert_eq!(s.thread.native_session_id.as_deref(), Some("s1"));
        chat.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_pi_signed_out_should_say_so_and_keep_the_session_for_later() {
        // given
        let (engine, pr, tmp) = project_with_pi().await;
        let agent_id = spawned_as(&engine, &pr, "pi").await;
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.send("hello").await.unwrap();
        let completed = |s: &Snapshot| {
            s.turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        };
        until(&engine, &agent_id, completed).await;
        chat.stop().await;
        let signed_out = tmp.path().join("args.signed-out");
        std::fs::write(&signed_out, "").unwrap();

        // when
        chat.send("again").await.unwrap();
        let failed = until(&engine, &agent_id, |s| {
            s.turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Failed)
        })
        .await;

        // then
        let error = failed.turn.unwrap().error.unwrap();
        assert!(error.contains("/login"), "{error}");
        std::fs::remove_file(&signed_out).unwrap();
        chat.send("once more").await.unwrap();
        until(&engine, &agent_id, completed).await;
        let args = std::fs::read_to_string(tmp.path().join("args")).unwrap();
        assert!(
            args.lines().last().unwrap().contains("--session s1"),
            "{args}"
        );
        chat.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_pi_chat_that_asks_should_still_ask_in_another_session() {
        use pu_core::conversation::SessionOrigin;
        // given
        let (engine, pr, _tmp) = project_with_pi().await;
        let agent_id = spawned_as(&engine, &pr, "pi").await;
        until(&engine, &agent_id, |s| s.session.current_mode.is_some()).await;
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.set_mode("ask").await.unwrap();
        let mode = |s: &Snapshot| s.session.current_mode.clone();

        // when: a fork and an opened session are made from it
        for origin in [
            SessionOrigin::Open {
                session_id: "s1".into(),
            },
            SessionOrigin::Fork {
                session_id: "s1".into(),
                native_at: None,
            },
        ] {
            let sibling = engine
                .spawn_sibling(&agent_id, origin.clone(), Default::default())
                .await
                .unwrap();
            // pi has said its modes: they come from its own process.
            let opened = until(&engine, &sibling, |s| !s.session.modes.is_empty()).await;
            assert_eq!(mode(&opened).as_deref(), Some("ask"), "{origin:?}");
            // It asks, so it does not say that it does not.
            engine
                .chat(&sibling)
                .await
                .unwrap()
                .send("go")
                .await
                .unwrap();
            let answered = until(&engine, &sibling, |s| {
                s.turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            })
            .await;
            assert!(!answered.items.iter().any(|item| matches!(
                &item.body, ItemBody::Notice { text, .. } if text == crate::chat::PI_DOES_NOT_ASK
            )));
            engine.chat(&sibling).await.unwrap().stop().await;
        }

        // when: it switches to a session it never had
        chat.send("/resume s1").await.unwrap();
        let resumed = until(&engine, &agent_id, |s| {
            s.thread.native_session_id.as_deref() == Some("s1") && s.items.len() >= 2
        })
        .await;

        // then
        assert_eq!(mode(&resumed).as_deref(), Some("ask"));
        chat.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_plan_for_pi_should_refuse_it_and_save_no_chat() {
        // given
        let (engine, pr, _tmp) = project_with_pi().await;

        // when
        let response = engine
            .handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": pr, "agent": "pi", "root": true,
                    "prompt": "go", "plan_mode": true,
                }))
                .unwrap(),
            )
            .await;

        // then
        let Response::Error { message, .. } = response else {
            panic!("{response:?}");
        };
        assert!(message.contains("--plan"), "{message}");
        let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
        assert!(manifest.all_agents().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_terminal_pi_should_get_a_session_id_only_as_its_own_program() {
        use std::os::unix::fs::PermissionsExt;
        for wrapped in [false, true] {
            // given
            let (engine, pr, tmp) = project_with_pi().await;
            if wrapped {
                let bin = tmp.path().join("bin");
                std::fs::write(bin.join("my-pi"), crate::chat::FAKE_PI).unwrap();
                std::fs::set_permissions(bin.join("my-pi"), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
                std::fs::write(
                    Path::new(&pr).join(".pu/config.yaml"),
                    "agents:\n  pi:\n    name: pi\n    command: my-pi\n",
                )
                .unwrap();
            }

            // when
            let Response::SpawnResult { agent_id, .. } =
                spawn_as(&engine, &pr, "pi", "", Some(AgentMode::Terminal)).await
            else {
                panic!("not spawned");
            };
            let log = tmp.path().join("args");
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let args = loop {
                match std::fs::read_to_string(&log) {
                    Ok(args) if args.ends_with('\n') => break args,
                    _ => assert!(std::time::Instant::now() < deadline, "it never ran"),
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            };

            // then
            assert_eq!(args.contains("--session-id"), !wrapped, "{args}");
            let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
            let agents = manifest.all_agents();
            let agent = agents.iter().find(|agent| agent.id == agent_id).unwrap();
            assert_eq!(agent.session_id.is_some(), !wrapped);
            engine.kill_agents(&[agent_id]).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_pi_too_old_for_chat_should_say_to_update_it() {
        // given
        let (engine, pr, tmp) = project_with_pi().await;
        let program = tmp.path().join("bin/pi");
        let old = crate::chat::FAKE_PI.replacen("echo 1.1.0", "echo 0.98.9", 1);
        std::fs::write(&program, old).unwrap();
        let cfg = pu_core::config::load_config(Path::new(&pr));

        // when
        let health = engine.reported_health("pi", &cfg.agents["pi"], &pr).await;

        // then
        assert_eq!(health.chat, pu_core::protocol::ChatSupport::Unsupported);
        let reason = health.chat_fallback_reason.unwrap();
        assert!(reason.contains("Update it to 0.99.0"), "{reason}");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn given_a_program_still_being_written_should_wait_and_ask_it() {
        // given
        let (engine, pr, tmp) = project_with_pi().await;
        let program = tmp.path().join("bin/pi");
        let writing = std::fs::OpenOptions::new()
            .append(true)
            .open(&program)
            .unwrap();
        let cfg = pu_core::config::load_config(Path::new(&pr));

        // when
        let written = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(writing);
        };
        let health = engine.reported_health("pi", &cfg.agents["pi"], &pr);
        let (health, ()) = tokio::join!(health, written);

        // then
        assert_eq!(health.version.as_deref(), Some("1.1.0"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_saved_pi_session_should_open_a_chat_with_its_history() {
        // given
        let (engine, pr, _tmp) = project_with_pi().await;
        let agent_id = spawned_as(&engine, &pr, "pi").await;
        until(&engine, &agent_id, |s| s.session.current_mode.is_some()).await;

        // when: `/resume <id>` switches this chat to it
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.send("/resume s1").await.unwrap();

        // then
        let s = until(&engine, &agent_id, |s| {
            s.thread.native_session_id.as_deref() == Some("s1") && s.items.len() >= 2
        })
        .await;
        assert!(s.items.iter().any(|item| matches!(
            &item.body, ItemBody::UserMessage { text, .. } if text == "hello"
        )));
        chat.stop().await;
    }

    /// The config for one chat agent running `command`.
    fn agent_yaml(agent: &str, driver: &str, command: &str, fields: &str) -> String {
        format!(
            "agents:\n  {agent}:\n    name: {agent}\n    command: {command}\n    driver: {driver}\n    mode: chat\n{fields}"
        )
    }

    /// A project whose `fake` chat agent has `fields` added to its config.
    async fn configured(driver: &str, fields: &str) -> (Engine, String, TempDir) {
        let (engine, pr, tmp) = project().await;
        let command = format!("sh {}", tmp.path().join("agent.sh").display());
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            agent_yaml("fake", driver, &command, fields),
        )
        .unwrap();
        (engine, pr, tmp)
    }

    /// The launch of the chat agent that `configured` set up, once spawned.
    async fn launch_with(driver: &str, fields: &str) -> crate::chat::Launch {
        let (engine, pr, _tmp) = configured(driver, fields).await;
        let agent_id = spawned(&engine, &pr, "").await;
        engine
            .chat(&agent_id)
            .await
            .expect("a chat agent")
            .launch()
            .clone()
    }

    #[tokio::test]
    async fn given_an_agent_configured_with_a_default_model_should_launch_its_chat_on_it() {
        // given / when
        let launch = launch_with("acp", "    model: fast/model\n").await;

        // then
        assert_eq!(launch.model.as_deref(), Some("fast/model"));
    }

    #[tokio::test]
    async fn given_claude_and_codex_chats_should_also_start_on_the_configured_model() {
        // given / when / then — each driver hands the model to its agent its own way
        for driver in ["claude", "codex"] {
            let launch = launch_with(driver, "    model: fast/model\n").await;
            assert_eq!(launch.model.as_deref(), Some("fast/model"), "{driver}");
        }
    }

    #[tokio::test]
    async fn given_launch_args_that_set_a_model_should_win_over_the_configured_one() {
        // given / when
        let launch = launch_with(
            "acp",
            "    launchArgs: \"--model args/model\"\n    model: config/model\n",
        )
        .await;

        // then
        assert_eq!(launch.model.as_deref(), Some("args/model"));
    }

    #[tokio::test]
    async fn given_a_codex_command_that_sets_a_model_should_win_over_the_configured_one() {
        // given — the command's flags come before the launch args in a terminal
        let (engine, pr, tmp) = project().await;
        let command = format!("sh {} -m cmd/model", tmp.path().join("agent.sh").display());
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            agent_yaml("codex", "codex", &command, "    model: config/model\n"),
        )
        .unwrap();

        // when
        let agent_id = spawned_as(&engine, &pr, "codex").await;

        // then
        let launch = engine
            .chat(&agent_id)
            .await
            .expect("a chat agent")
            .launch()
            .clone();
        assert_eq!(launch.model.as_deref(), Some("cmd/model"));
    }

    #[tokio::test]
    async fn given_a_claude_command_that_sets_a_model_should_win_over_the_configured_one() {
        // given
        let (engine, pr, tmp) = project().await;
        let command = format!(
            "sh {} --model cmd/model",
            tmp.path().join("agent.sh").display()
        );
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            agent_yaml("fake", "claude", &command, "    model: config/model\n"),
        )
        .unwrap();

        // when
        let agent_id = spawned(&engine, &pr, "").await;

        // then
        let launch = engine
            .chat(&agent_id)
            .await
            .expect("a chat agent")
            .launch()
            .clone();
        assert_eq!(launch.model.as_deref(), Some("cmd/model"));
    }

    #[tokio::test]
    async fn given_launch_args_that_set_a_model_should_win_over_a_command_model() {
        // given
        let (engine, pr, tmp) = project().await;
        let command = format!("sh {} -m cmd/model", tmp.path().join("agent.sh").display());
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            agent_yaml(
                "codex",
                "codex",
                &command,
                "    launchArgs: \"--model args/model\"\n    model: config/model\n",
            ),
        )
        .unwrap();

        // when
        let agent_id = spawned_as(&engine, &pr, "codex").await;

        // then
        let launch = engine
            .chat(&agent_id)
            .await
            .expect("a chat agent")
            .launch()
            .clone();
        assert_eq!(launch.model.as_deref(), Some("args/model"));
    }

    #[tokio::test]
    async fn given_a_blank_configured_model_should_leave_the_chat_on_the_agent_s_own_default() {
        // given / when
        let launch = launch_with("acp", "    model: \"\"\n").await;

        // then
        assert_eq!(launch.model, None);
    }

    #[tokio::test]
    async fn given_an_agent_configured_with_a_default_model_should_set_it_when_its_session_opens() {
        // given — the agent opens on "a/one" and confirms whichever model it is set to
        let (engine, pr, tmp) = configured("acp", "    model: b/two\n").await;
        std::fs::write(tmp.path().join("agent.sh"), crate::chat::FAKE_ACP_MODEL).unwrap();

        // when
        let agent_id = spawned(&engine, &pr, "").await;

        // then — the model is set before anything is prompted
        let opened = until(&engine, &agent_id, |s| {
            s.session.current_model.as_deref() == Some("b/two")
        })
        .await;
        assert!(opened.turn.is_none());
        let frames = Engine::chat_store(Path::new(&pr), &agent_id).with_extension("frames.ndjson");
        let frames = std::fs::read_to_string(frames).unwrap();
        let sent: Vec<&str> = frames
            .lines()
            .filter(|line| line.starts_with("{\"dir\":\"out\""))
            .filter(|line| line.contains("session/set_config_option"))
            .collect();
        assert_eq!(sent.len(), 1, "{frames}");
        assert!(sent[0].contains("\"value\":\"b/two\""), "{frames}");
        assert!(!frames.contains("session/prompt"), "{frames}");
        engine.chat(&agent_id).await.unwrap().stop().await;
    }

    #[tokio::test]
    async fn given_configured_codex_permissions_should_launch_chat_with_that_mode() {
        let (engine, project, temp) = project().await;
        let script = temp.path().join("agent.sh");
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: codex\n    mode: chat\n    launchArgs: \"--model test-model --ask-for-approval on-request --sandbox=read-only\"\n",
            script.display()
        );
        std::fs::write(Path::new(&project).join(".pu/config.yaml"), config).unwrap();

        let agent_id = spawned(&engine, &project, "").await;

        let chat = engine.chat(&agent_id).await.expect("a chat agent");
        assert_eq!(chat.launch().model.as_deref(), Some("test-model"));
        assert_eq!(chat.launch().permission, PermissionMode::AcceptEdits);
        assert_eq!(
            chat.launch().codex_sandbox,
            Some(super::CodexSandbox::ReadOnly)
        );
    }

    #[tokio::test]
    async fn given_unrepresentable_launch_permissions_should_fall_back_or_refuse_explicit_chat() {
        for (driver, flag) in [
            ("codex", "--sandbox=custom"),
            ("codex", "--profile restricted"),
            ("acp", "--permission=read-only"),
            ("claude", "--permission-prompt-tool=restricted"),
        ] {
            let (engine, project, temp) = project().await;
            let script = temp.path().join("agent.sh");
            let config = format!(
                "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: {driver}\n    mode: chat\n    launchArgs: \"{flag}\"\n",
                script.display()
            );
            std::fs::write(Path::new(&project).join(".pu/config.yaml"), config).unwrap();

            let refused = spawn(&engine, &project, "", Some(AgentMode::Chat)).await;
            assert!(
                matches!(refused, Response::Error { message, .. } if message.contains("cannot") && message.contains("--terminal")),
                "{flag} should be refused"
            );
            let agent_id = spawned(&engine, &project, "").await;
            assert_eq!(
                code(&engine.chat(&agent_id).await.err().expect("terminal agent")),
                "NOT_A_CHAT"
            );
            engine
                .handle_request(Request::Kill {
                    project_root: project,
                    target: KillTarget::Agent(agent_id),
                    exclude: vec![],
                })
                .await;
        }
    }

    #[tokio::test]
    async fn given_per_spawn_sandbox_should_keep_it_after_a_daemon_restart() {
        let (engine, project, temp) = project().await;
        let script = temp.path().join("agent.sh");
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: codex\n    launchArgs: \"--sandbox workspace-write\"\n",
            script.display()
        );
        std::fs::write(Path::new(&project).join(".pu/config.yaml"), config).unwrap();
        let response = engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: Some(AgentMode::Chat),
                project_root: project.clone(),
                prompt: String::new(),
                agent: "fake".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: strings(&["-s=read-only", "-a", "on-request"]),
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;
        let Response::SpawnResult { agent_id, .. } = response else {
            panic!("expected SpawnResult, got {response:?}");
        };
        drop(engine);

        let restarted = Engine::new();
        restarted
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;
        let chat = restarted.chat(&agent_id).await.expect("reopened chat");
        assert_eq!(
            chat.launch().codex_sandbox,
            Some(super::CodexSandbox::ReadOnly)
        );
        assert_eq!(chat.launch().permission, PermissionMode::AcceptEdits);

        let args_path = Engine::chat_args_path(Path::new(&project), &agent_id);
        std::fs::remove_file(args_path).unwrap();
        let restarted = Engine::new();
        restarted
            .handle_request(Request::Init {
                project_root: project,
            })
            .await;
        let response = restarted
            .chat(&agent_id)
            .await
            .err()
            .expect("missing policy must fail closed");
        assert_eq!(code(&response), "IO_ERROR");
    }

    #[tokio::test]
    async fn given_controls_the_agent_does_not_support_should_refuse_each_with_not_supported() {
        // given: the stand-in ACP agent reports no steer, compaction or images
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "").await;
        let image = Path::new(&pr).join("shot.png");
        std::fs::write(&image, b"png").unwrap();

        // when
        let model = engine
            .handle_request(Request::ConversationSetModel {
                agent_id: agent_id.clone(),
                model: "some-model".into(),
            })
            .await;
        let mode = engine
            .handle_request(Request::ConversationSetMode {
                agent_id: agent_id.clone(),
                mode: "some-mode".into(),
            })
            .await;
        let effort = engine
            .handle_request(Request::ConversationSetEffort {
                agent_id: agent_id.clone(),
                effort: "high".into(),
            })
            .await;
        let setting = engine
            .handle_request(Request::ConversationSetSetting {
                agent_id: agent_id.clone(),
                setting_id: "fast_mode".into(),
                value: "true".into(),
            })
            .await;
        let steer = engine
            .handle_request(Request::ConversationSteer {
                agent_id: agent_id.clone(),
                queued_id: "q1".into(),
            })
            .await;
        let compact = engine
            .handle_request(Request::ConversationCompact {
                agent_id: agent_id.clone(),
            })
            .await;
        let attach = engine
            .handle_request(Request::ConversationSend {
                expected_session_id: None,
                agent_id: agent_id.clone(),
                text: "look".into(),
                attachments: vec![pu_core::conversation::Attachment {
                    path: image.display().to_string(),
                    mime: "image/png".into(),
                }],
                mentions: vec![],
            })
            .await;

        // then
        assert_eq!(code(&model), "NOT_SUPPORTED", "{model:?}");
        assert_eq!(code(&mode), "NOT_SUPPORTED", "{mode:?}");
        assert_eq!(code(&effort), "NOT_SUPPORTED", "{effort:?}");
        assert_eq!(code(&setting), "NOT_SUPPORTED", "{setting:?}");
        assert_eq!(code(&steer), "NOT_SUPPORTED", "{steer:?}");
        assert_eq!(code(&compact), "NOT_SUPPORTED", "{compact:?}");
        assert_eq!(code(&attach), "NOT_SUPPORTED", "{attach:?}");
        assert!(conversation(&engine, &agent_id).await.items.is_empty());
    }

    #[tokio::test]
    async fn given_nothing_queued_or_failed_should_answer_unqueue_and_retry_with_their_codes() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "").await;

        // when
        let unqueue = engine
            .handle_request(Request::ConversationUnqueue {
                agent_id: agent_id.clone(),
                queued_id: "user-gone".into(),
            })
            .await;
        let retry = engine
            .handle_request(Request::ConversationRetry {
                agent_id: agent_id.clone(),
            })
            .await;
        let terminal = engine
            .handle_request(Request::ConversationRetry {
                agent_id: "ag-nobody".into(),
            })
            .await;

        // then
        assert_eq!(code(&unqueue), "NOT_FOUND", "{unqueue:?}");
        assert_eq!(code(&retry), "INVALID_STATE", "{retry:?}");
        assert!(matches!(terminal, Response::Error { .. }), "{terminal:?}");
    }

    #[tokio::test]
    async fn given_a_message_sent_while_a_turn_runs_should_show_it_queued_until_it_is_unqueued() {
        // given: a turn waiting on an approval
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        until(&engine, &agent_id, |s| !s.requests.is_empty()).await;

        // when
        let sent = engine
            .handle_request(Request::ConversationSend {
                expected_session_id: None,
                agent_id: agent_id.clone(),
                text: "and then this".into(),
                attachments: vec![],
                mentions: vec![],
            })
            .await;
        let waiting = conversation(&engine, &agent_id).await;
        let unqueue = engine
            .handle_request(Request::ConversationUnqueue {
                agent_id: agent_id.clone(),
                queued_id: waiting.queued[0].id.clone(),
            })
            .await;

        // then
        assert!(
            matches!(sent, Response::ConversationSent { .. }),
            "{sent:?}"
        );
        assert_eq!(waiting.queued.len(), 1);
        assert_eq!(waiting.queued[0].text, "and then this");
        assert!(matches!(unqueue, Response::Ok), "{unqueue:?}");
        assert!(conversation(&engine, &agent_id).await.queued.is_empty());
    }

    #[tokio::test]
    async fn given_an_agent_configured_as_chat_should_run_its_prompt_and_report_what_it_waits_on() {
        // given
        let (engine, pr, _tmp) = project().await;

        // when
        let agent_id = spawned(&engine, &pr, "list the files").await;
        until(&engine, &agent_id, |s| !s.requests.is_empty()).await;

        // then
        let report = status(&engine, &pr, &agent_id).await;
        assert_eq!(report.mode, AgentMode::Chat);
        let signal = report.signal.expect("a chat agent reports its turn state");
        assert_eq!(signal.identity.worktree_id, None);
        assert_eq!(signal.activity, SignalActivity::Working);
        assert_eq!(signal.pending_attention.len(), 1);
        assert_eq!(signal.pending_attention[0].kind, AttentionKind::Permission);
    }

    #[tokio::test]
    async fn given_a_chat_request_should_reach_push_with_its_text_and_devices_should_round_trip() {
        let (engine, pr, tmp) = project().await;
        let engine = engine.with_push_dir(tmp.path().join("push"));
        let request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": pr, "agent": "fake",
            "prompt": "list the files", "root": true,
        }))
        .unwrap();
        let spawned = engine.handle_request(request).await;
        let Response::SpawnResult { agent_id, .. } = spawned else {
            panic!("expected chat agent, got {spawned:?}");
        };
        let waiting = until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        let pending = &waiting.requests[0];
        let observed = engine.push_observations().await;
        let agent = observed
            .iter()
            .find(|o| o.agent_id == agent_id)
            .expect("chat observed");
        assert!(
            agent
                .project_root
                .as_deref()
                .is_some_and(|root| root.ends_with("/project"))
        );
        let events = crate::push::events::current(&observed, chrono::Utc::now().timestamp_millis());
        let event = events
            .iter()
            .find(|e| e.key == format!("a:{agent_id}:{}", pending.id))
            .expect("the request is a push event");
        let expected = crate::signals::preview_text(
            pending
                .questions
                .first()
                .map_or(pending.title.as_str(), |q| q.question.as_str()),
        );
        assert!(!expected.is_empty());
        assert_eq!(event.preview.as_deref(), Some(expected.as_str()));

        let device = crate::push::registry::tests::registration("device-0001");
        let registered = engine
            .handle_request(Request::PushRegister {
                device: device.clone(),
            })
            .await;
        let Response::PushDevices { devices } = registered else {
            panic!("expected devices, got {registered:?}");
        };
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].label, "Jono's iPad");
        let refused = engine
            .handle_request(Request::PushRegister {
                device: pu_core::protocol::PushDeviceRegistration {
                    relay: "http://evil.dev".into(),
                    ..device
                },
            })
            .await;
        assert!(
            matches!(refused, Response::Error { ref code, .. } if code == "PUSH_INVALID"),
            "{refused:?}"
        );
        let missing = engine
            .handle_request(Request::PushTest {
                device_id: "device-9999".into(),
            })
            .await;
        assert!(
            matches!(missing, Response::Error { ref code, .. } if code == "PUSH_DEVICE_NOT_FOUND")
        );
        let removed = engine
            .handle_request(Request::PushUnregister {
                device_id: "device-0001".into(),
            })
            .await;
        assert!(matches!(removed, Response::PushDevices { ref devices } if devices.is_empty()));
        assert!(matches!(engine.handle_request(Request::PushDevices).await,
            Response::PushDevices { ref devices } if devices.is_empty()));
        allow(&engine, &agent_id).await;
    }

    #[tokio::test]
    async fn given_chat_in_a_worktree_should_scope_working_and_finished_signals_to_its_row() {
        let (engine, pr, _tmp) = project().await;
        for args in [
            &["init", "-b", "main"][..],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-m",
                "Initial",
            ],
        ] {
            assert!(
                pu_core::git_env::git()
                    .args(args)
                    .current_dir(&pr)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let worktree = engine
            .handle_request(Request::CreateWorktree {
                project_root: pr.clone(),
                name: Some("sidebar-signals".into()),
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            })
            .await;
        let Response::CreateWorktreeResult { worktree_id, .. } = worktree else {
            panic!("expected worktree, got {worktree:?}");
        };
        let request = serde_json::from_value(serde_json::json!({
            "type": "spawn",
            "project_root": pr,
            "agent": "fake",
            "prompt": "list the files",
            "root": false,
            "worktree": worktree_id,
        }))
        .unwrap();
        let spawned = engine.handle_request(request).await;
        let Response::SpawnResult { agent_id, .. } = spawned else {
            panic!("expected chat agent, got {spawned:?}");
        };
        until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        let (worktrees, _) = engine.compute_full_status(&pr).await.unwrap();
        let signal = worktrees[0].agents[&agent_id].signal.as_ref().unwrap();
        assert_eq!(
            signal.identity.worktree_id.as_deref(),
            Some(worktree_id.as_str())
        );
        assert_eq!(signal.activity, SignalActivity::Working);

        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;
        let (worktrees, _) = engine.compute_full_status(&pr).await.unwrap();
        let signal = worktrees[0].agents[&agent_id].signal.as_ref().unwrap();
        assert_eq!(
            signal.identity.worktree_id.as_deref(),
            Some(worktree_id.as_str())
        );
        assert_eq!(
            signal.outcome.as_ref().unwrap().kind,
            OutcomeKind::Completed
        );
        let single = status(&engine, &pr, &agent_id).await.signal.unwrap();
        assert_eq!(single.identity, signal.identity);
    }

    #[tokio::test]
    async fn given_an_approval_should_finish_the_turn_and_serve_it_through_read() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;

        // when
        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;

        // then
        let report = status(&engine, &pr, &agent_id).await;
        let signal = report.signal.unwrap();
        assert_eq!(signal.activity, SignalActivity::Idle);
        assert_eq!(signal.outcome.unwrap().kind, OutcomeKind::Completed);
        let read = engine
            .handle_request(Request::Read {
                project_root: pr.clone(),
                agent_id: agent_id.clone(),
                limit: 50,
                since: None,
                session_id: None,
            })
            .await;
        let Response::ReadResult(read) = read else {
            panic!("expected ReadResult, got {read:?}");
        };
        let texts: Vec<&str> = read.page.records.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["list the files", "ls", "a.txt", "all done"]);
    }

    #[tokio::test]
    async fn given_text_sent_the_way_terminal_agents_take_it_should_start_a_new_turn() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "").await;
        assert!(conversation(&engine, &agent_id).await.items.is_empty());

        // when
        let response = engine
            .handle_request(Request::Input {
                agent_id: agent_id.clone(),
                data: b"list the files".to_vec(),
                submit: true,
                cancel_on_disconnect: false,
            })
            .await;

        // then
        assert!(matches!(response, Response::Ok), "{response:?}");
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        assert!(matches!(
            &done.items[0].body,
            ItemBody::UserMessage { text, .. } if text == "list the files"
        ));
    }

    #[tokio::test]
    async fn given_terminal_only_requests_should_say_the_agent_is_a_chat() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "").await;

        // when
        let attach = engine
            .handle_request(Request::Attach {
                agent_id: agent_id.clone(),
                replay: None,
                client_id: None,
            })
            .await;
        let keys = engine
            .handle_request(Request::Input {
                agent_id: agent_id.clone(),
                data: vec![3],
                submit: false,
                cancel_on_disconnect: false,
            })
            .await;

        // then
        for response in [attach, keys] {
            assert!(
                matches!(&response, Response::Error { code, .. } if code == "NOT_A_TERMINAL"),
                "{response:?}"
            );
        }
    }

    #[tokio::test]
    async fn given_a_benched_chat_agent_should_come_back_on_its_next_message() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let original = until(&engine, &agent_id, finished).await;
        engine
            .handle_request(Request::Suspend {
                project_root: pr.clone(),
                target: SuspendTarget::Agent(agent_id.clone()),
            })
            .await;
        assert!(status(&engine, &pr, &agent_id).await.suspended);

        // when
        let response = engine
            .handle_request(Request::ConversationSend {
                expected_session_id: None,
                agent_id: agent_id.clone(),
                text: "again".into(),
                attachments: vec![],
                mentions: vec![],
            })
            .await;

        // then
        let Response::ConversationSent { turn_id, .. } = response else {
            panic!("{response:?}");
        };
        assert!(!status(&engine, &pr, &agent_id).await.suspended);
        allow(&engine, &agent_id).await;
        let resumed = until(&engine, &agent_id, |snapshot| {
            finished(snapshot)
                && snapshot
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.id == turn_id)
        })
        .await;
        let new_items = resumed
            .items
            .strip_prefix(original.items.as_slice())
            .expect("the earlier turn is preserved unchanged");
        let [message, command, reply] = new_items else {
            panic!("expected only the resumed turn's items, got {new_items:?}");
        };
        assert!(
            new_items
                .iter()
                .all(|item| item.turn_id.as_deref() == Some(turn_id.as_str()))
        );
        assert!(matches!(&message.body, ItemBody::UserMessage { text, .. } if text == "again"));
        assert!(matches!(
            &command.body,
            ItemBody::Command { command, output, .. } if command == "ls" && output == "a.txt"
        ));
        assert!(matches!(&reply.body, ItemBody::AssistantMessage { text } if text == "all done"));
    }

    #[tokio::test]
    async fn given_a_benched_chat_with_a_held_message_should_send_it_when_back_in_play() {
        // given: benched while a message waits behind its turn, without triggers
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        let chat = engine.chat(&agent_id).await.unwrap();
        chat.send("again").await.unwrap();
        engine
            .handle_request(Request::Suspend {
                project_root: pr.clone(),
                target: SuspendTarget::Agent(agent_id.clone()),
            })
            .await;
        assert_eq!(conversation(&engine, &agent_id).await.queued.len(), 1);

        // when
        let response = engine
            .handle_request(Request::Resume {
                project_root: pr.clone(),
                agent_id: agent_id.clone(),
                op_id: None,
            })
            .await;

        // then
        assert!(
            matches!(response, Response::ResumeResult { .. }),
            "{response:?}"
        );
        let sent = until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        assert!(sent.queued.is_empty());
        assert!(sent.items.iter().any(
            |item| matches!(&item.body, ItemBody::UserMessage { text, .. } if text == "again")
        ));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_chat_agent_in_a_worktree_should_report_what_a_review_can_target() {
        // given: a git project and a chat agent in a new worktree with one
        // uncommitted file
        let (engine, pr, _tmp) = project().await;
        let git = |args: &[&str]| {
            let out = pu_core::git_env::git()
                .args(["-c", "user.name=Test", "-c", "user.email=test@test.com"])
                .args(args)
                .current_dir(&pr)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        git(&["init"]);
        git(&["commit", "--allow-empty", "-m", "init"]);
        let base = git(&["symbolic-ref", "--short", "HEAD"]);
        let mut launch = fake_chat_launch(&pr, "fake", "", Some(AgentMode::Chat));
        if let Request::Spawn { root, name, .. } = &mut launch {
            *root = false;
            *name = Some("review-me".into());
        }
        let spawned = tokio::time::timeout(Duration::from_secs(20), engine.handle_request(launch))
            .await
            .expect("spawn hung");
        let Response::SpawnResult { agent_id, .. } = spawned else {
            panic!("the chat agent did not start: {spawned:?}");
        };
        let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
        let worktree = manifest
            .worktrees
            .values()
            .find(|wt| wt.agents.contains_key(&agent_id))
            .expect("the agent's worktree")
            .clone();
        std::fs::write(Path::new(&worktree.path).join("new.txt"), "fresh\n").unwrap();

        // when
        let response = tokio::time::timeout(
            Duration::from_secs(20),
            engine.handle_request(Request::ConversationReviewSources {
                agent_id: agent_id.clone(),
            }),
        )
        .await
        .expect("review sources hung");

        // then
        let Response::ConversationReviewSources {
            agent_id: answered,
            sources,
        } = response
        else {
            panic!("{response:?}");
        };
        assert_eq!(answered, agent_id);
        assert_eq!(worktree.base_branch.as_deref(), Some(base.as_str()));
        assert_eq!(sources.base_branch.as_deref(), Some(base.as_str()));
        assert_eq!(sources.uncommitted.files, 1);
        assert!(sources.branches.contains(&base));
        assert!(!sources.branches.contains(&worktree.branch));
        assert!(
            sources.commits.is_empty(),
            "nothing committed on the branch yet"
        );

        // and an unknown agent is refused
        let missing = engine
            .handle_request(Request::ConversationReviewSources {
                agent_id: "ag-missing".into(),
            })
            .await;
        assert!(matches!(missing, Response::Error { .. }), "{missing:?}");
    }

    #[tokio::test]
    async fn given_a_blank_chat_spawn_into_a_missing_worktree_should_refuse_and_record_nothing() {
        // given
        let (engine, pr, _tmp) = project().await;

        // when
        let response = engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: Some(AgentMode::Chat),
                project_root: pr.clone(),
                prompt: String::new(),
                agent: "fake".into(),
                name: None,
                base: None,
                root: false,
                worktree: Some("wt-missing".into()),
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;

        // then
        assert!(
            matches!(&response, Response::Error { code, message, .. } if code == "SPAWN_FAILED" && message.contains("wt-missing")),
            "{response:?}"
        );
        let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
        assert!(manifest.agents.is_empty(), "{:?}", manifest.agents.keys());
    }

    #[tokio::test]
    async fn given_a_killed_chat_agent_should_forget_its_conversation() {
        // given
        let (engine, pr, tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        let store = tmp
            .path()
            .join("project/.pu/conversations")
            .join(format!("{agent_id}.json"));
        saved(&engine, &agent_id, &done).await;
        assert!(store.exists());
        // A large chat keeps its changes beside it.
        let changes = crate::chat::disk::changes_path(&store);
        std::fs::write(&changes, b"{\"changes\":\"x\"}\n").unwrap();

        // when
        engine
            .handle_request(Request::Kill {
                project_root: pr.clone(),
                target: KillTarget::Agent(agent_id.clone()),
                exclude: vec![],
            })
            .await;

        // then
        assert!(!store.exists());
        assert!(!changes.exists());
        let response = engine
            .handle_request(Request::ConversationGet {
                queue_preview: false,
                before_item_id: None,
                limit: Default::default(),
                agent_id: agent_id.clone(),
            })
            .await;
        assert!(matches!(response, Response::Error { .. }), "{response:?}");
    }

    /// A chat of `engine`'s, opened in `pr`, with its process stopped and its
    /// saves hanging.
    async fn hanging(engine: &Engine, pr: &str) -> std::sync::Arc<crate::chat::ChatSession> {
        let agent_id = spawned(engine, pr, "").await;
        let opened = until(engine, &agent_id, |s| s.thread.native_session_id.is_some()).await;
        saved(engine, &agent_id, &opened).await;
        let chat = engine.live_chat(&agent_id).unwrap();
        chat.stop().await;
        chat.slow_saves(3000);
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        chat
    }

    /// Retiring a project's chats cut off while it waits for their last
    /// saves, as a closing session's request is: each is still waited for.
    #[tokio::test]
    async fn given_a_retire_cut_off_while_it_waits_should_keep_the_writer() {
        let (engine, pr, _tmp) = project().await;
        let chat = hanging(&engine, &pr).await;
        let cut =
            tokio::time::timeout(Duration::from_millis(150), engine.retire_project_chats(&pr))
                .await;
        assert!(cut.is_err(), "it was still waiting");

        let waited = engine.await_late_writers(&pr, Some(&chat.agent_id)).await;
        assert!(
            matches!(&waited, Err(Response::Error { code, .. }) if code == "CHAT_SAVING"),
            "{waited:?}"
        );

        // Once the save is done: the project is added, the chat opened.
        let agent_id = chat.agent_id.clone();
        drop(chat);
        settles(&engine, &pr, &agent_id).await;
    }

    /// Within a few seconds: the chat out of the map, its last save done and
    /// its last change on disk, the project added again and the chat opened.
    async fn settles(engine: &Engine, pr: &str, agent_id: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while (engine.live_chat(agent_id).is_some()
            || engine.await_late_writers(pr, Some(agent_id)).await.is_err())
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(engine.live_chat(agent_id).is_none(), "still in the map");
        engine.await_late_writers(pr, Some(agent_id)).await.unwrap();
        let stored = crate::chat::disk::read(&Engine::chat_store(Path::new(pr), agent_id))
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.host_state.get("k"),
            Some(&1.into()),
            "its last change"
        );
        let added = engine
            .handle_request(Request::ReopenProject {
                project_root: pr.to_owned(),
            })
            .await;
        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
        let opened = engine.chat(agent_id).await.unwrap();
        assert_eq!(opened.host_state("k").await, Some(1.into()));
    }

    /// Retiring cut off while a chat's process is slow to stop, before its
    /// writer was told to end: the retirement still finishes by itself.
    #[tokio::test]
    async fn given_a_retire_cut_off_while_a_process_stops_should_still_finish() {
        let (engine, pr, tmp) = project().await;
        let asked = tmp.path().join("asked-to-stop");
        std::fs::write(
            tmp.path().join("agent.sh"),
            format!(
                r#"
trap 'touch '{}'; sleep 2; exit 0' TERM
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}' ;;
    *'"session/new"'*) echo '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s"}}}}' ;;
  esac
done
"#,
                asked.display()
            ),
        )
        .unwrap();
        let agent_id = spawned(&engine, &pr, "").await;
        let opened = until(&engine, &agent_id, |s| s.thread.native_session_id.is_some()).await;
        saved(&engine, &agent_id, &opened).await;
        let chat = engine.live_chat(&agent_id).unwrap();
        assert!(chat.pid().await.is_some(), "its process runs");
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        drop(chat);

        // The request goes at the end of this block, as a cut off one does.
        let cut = {
            let retiring = engine.retire_project_chats(&pr);
            tokio::pin!(retiring);
            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::select! {
                    () = &mut retiring => false,
                    () = async {
                        while !asked.exists() {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    } => true,
                }
            })
            .await
            .unwrap()
        };
        assert!(cut, "cut off while the process stops");

        settles(&engine, &pr, &agent_id).await;
    }

    /// Chats retire together: on a disk that hangs, the project's lock is held
    /// for one limit, not one per chat.
    #[tokio::test]
    async fn given_chats_whose_saves_hang_should_retire_them_together() {
        let (engine, pr, _tmp) = project().await;
        let _first = hanging(&engine, &pr).await;
        let _second = hanging(&engine, &pr).await;
        let started = std::time::Instant::now();
        engine.retire_project_chats(&pr).await;
        let took = started.elapsed();
        // One after the other takes at least twice the limit.
        assert!(took < crate::chat::RETIRE_LIMIT * 2, "{took:?}");
    }

    /// A project removed while a chat's last save still hangs: it isn't added
    /// again, nor the chat opened, until that save is done; then both work.
    #[tokio::test]
    async fn given_a_chats_last_save_still_running_should_not_open_it_anew() {
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        saved(&engine, &agent_id, &done).await;
        let chat = engine.live_chat(&agent_id).unwrap();
        chat.slow_saves(4000);
        chat.apply_host_change(vec![], "k", Some(1.into())).await;
        drop(chat);
        let removed = engine
            .handle_request(Request::RemoveProject {
                project_root: pr.clone(),
                suspend_agents: true,
            })
            .await;
        assert!(
            matches!(removed, Response::ProjectRemoved { removed: true, .. }),
            "{removed:?}"
        );

        let init = || Request::ReopenProject {
            project_root: pr.clone(),
        };
        let refused = engine.handle_request(init()).await;
        assert!(
            matches!(&refused, Response::Error { message, .. } if message.contains("last save")),
            "{refused:?}"
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let added = loop {
            let added = engine.handle_request(init()).await;
            if matches!(added, Response::InitResult { .. }) || std::time::Instant::now() > deadline
            {
                break added;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
        let stored = crate::chat::disk::read(&Engine::chat_store(Path::new(&pr), &agent_id))
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.host_state.get("k"),
            Some(&1.into()),
            "the last save landed first"
        );
    }

    #[tokio::test]
    async fn given_a_shutdown_right_after_a_turn_should_save_its_final_revision() {
        // given: a turn that has just finished, and no wait for the save
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;

        // when
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;

        // then
        let live = conversation(&engine, &agent_id).await;
        let path = Path::new(&pr).join(format!(".pu/conversations/{agent_id}.json"));
        let stored: Snapshot = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored.revision, live.revision);
    }

    #[tokio::test]
    async fn given_a_shutdown_with_an_agent_that_will_not_stop_should_save_within_its_budget() {
        // given: an agent that ignores SIGTERM, mid-turn, with a change not yet saved
        let (engine, pr, tmp) = project().await;
        let ready = tmp.path().join("ignoring-term");
        std::fs::write(
            tmp.path().join("agent.sh"),
            format!(
                r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}' ;;
    *'"session/new"'*) echo '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s"}}}}' ;;
    *'"session/prompt"'*) trap '' TERM; touch '{}'; sleep 60 ;;
  esac
done
"#,
                ready.display()
            ),
        )
        .unwrap();
        let agent_id = spawned(&engine, &pr, "hello").await;
        until(&engine, &agent_id, |s| s.is_running()).await;
        // Only once the agent ignores SIGTERM does the stop cutoff matter.
        tokio::time::timeout(Duration::from_secs(10), async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the agent set its trap");

        // when: the daemon shuts down with one second to do it
        let started = std::time::Instant::now();
        engine
            .shutdown(Duration::from_secs(1), Duration::from_millis(200))
            .await;
        let took = started.elapsed();

        // then
        assert!(took < Duration::from_millis(1800), "{took:?}");
        let live = conversation(&engine, &agent_id).await;
        let path = Path::new(&pr).join(format!(".pu/conversations/{agent_id}.json"));
        let stored: Snapshot = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored.revision, live.revision);
    }

    #[tokio::test]
    async fn given_a_new_daemon_reopening_a_chat_should_not_run_the_project_command_to_check_it() {
        // given: an agent whose project-set program leaves a mark when asked its version
        let (engine, pr, tmp) = project().await;
        let marked = tmp.path().join("probed");
        let program = tmp.path().join("agent-program");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then touch '{}'; echo 1.0; exit 0; fi\n{}",
                marked.display(),
                crate::chat::FAKE_ACP
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            format!(
                "agents:\n  fake:\n    name: fake\n    command: {}\n    driver: acp\n    mode: chat\n",
                program.display()
            ),
        )
        .unwrap();
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
        drop(engine);
        let _ = std::fs::remove_file(&marked);

        // when: a new daemon opens the saved conversation
        let restarted = Engine::new();
        restarted
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        let s = conversation(&restarted, &agent_id).await;

        // then
        assert_eq!(s.items.len(), 3);
        assert!(
            !marked.exists(),
            "the project's program ran to reopen a transcript"
        );
    }

    #[tokio::test]
    async fn given_renamed_chat_should_open_with_current_identity_and_leave_user_turns_intact() {
        let (engine, pr, tmp) = project().await;
        let root = Path::new(&pr);
        let config = root.join(".pu/config.yaml");
        let codex = std::fs::read_to_string(&config)
            .unwrap()
            .replace("driver: acp", "driver: codex");
        std::fs::write(config, codex).unwrap();
        std::fs::write(tmp.path().join("agent.sh"), r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"thread/start"'* | *'"thread/resume"'*)
      printf '%s\n' "$line" >> "$PU_PROJECT_ROOT/$PU_AGENT_ID.open"
      printf '{"id":%s,"result":{"thread":{"id":"thread"},"model":"fixture"}}\n' "$id" ;;
    *'"turn/start"'*)
      printf '%s\n' "$line" >> "$PU_PROJECT_ROOT/$PU_AGENT_ID.turns"
      printf '{"id":%s,"result":{"turn":{"id":"turn-%s"}}}\n' "$id" "$id"
      printf '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"turn-%s"}}}\n' "$id"
      printf '{"method":"item/completed","params":{"threadId":"thread","turnId":"turn-%s","item":{"type":"agentMessage","id":"reply-%s","text":"fixture reply"}}}\n' "$id" "$id"
      printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn-%s","status":"completed"}}}\n' "$id" ;;
    *) [ -z "$id" ] || printf '{"id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#).unwrap();
        let agent = spawned(&engine, &pr, "First human message").await;
        let other = spawned(&engine, &pr, "").await;
        let done = until(&engine, &agent, finished).await;
        assert!(done.turn.as_ref().is_some_and(|turn| turn.acknowledged));
        saved(&engine, &agent, &done).await;
        assert!(!root.join(format!("{other}.turns")).exists());
        let note = root.join(format!(".pu/agent-context/{agent}.md"));
        let launch_context = std::fs::read_to_string(&note).unwrap();
        let open = root.join(format!("{agent}.open"));
        let read_opens = || {
            std::fs::read_to_string(&open)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let frames = read_opens();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["method"], "thread/start");
        assert_eq!(frames[0]["params"]["developerInstructions"], launch_context);

        let renamed = engine
            .handle_request(Request::Rename {
                project_root: pr.clone(),
                agent_id: agent.clone(),
                name: "Renamed".into(),
            })
            .await;
        assert!(
            matches!(renamed, Response::RenameResult { .. }),
            "{renamed:?}"
        );
        let current_context = std::fs::read_to_string(note).unwrap();
        assert!(current_context.contains(&format!("You are \"Renamed\" (\"{agent}\")")));
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
        drop(engine);

        let restarted = Engine::new();
        restarted
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;
        let s = conversation(&restarted, &agent).await;
        assert!(finished(&s));
        let turn_log = root.join(format!("{agent}.turns"));
        assert_eq!(
            std::fs::read_to_string(turn_log).unwrap().lines().count(),
            1,
            "reading did not start a model turn"
        );
        restarted
            .handle_conversation_send(&agent, "Second human message")
            .await;
        let snapshot = until(&restarted, &agent, |s| {
            finished(s)
                && s.items.iter().any(|item| {
                    matches!(&item.body,
                ItemBody::UserMessage { text, .. } if text == "Second human message")
                })
        })
        .await;
        let frames = read_opens();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1]["method"], "thread/resume");
        assert_eq!(
            frames[1]["params"]["developerInstructions"],
            current_context
        );
        let user_items = snapshot
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(user_items, ["First human message", "Second human message"]);
        restarted
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
    }

    #[tokio::test]
    async fn given_a_new_daemon_should_reopen_a_chat_agent_from_the_project() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        saved(&engine, &agent_id, &done).await;
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
        drop(engine);

        // when
        let restarted = Engine::new();
        restarted
            .handle_request(Request::Init {
                project_root: pr.clone(),
            })
            .await;

        // then
        let report = status(&restarted, &pr, &agent_id).await;
        assert_eq!(report.status, pu_core::types::AgentStatus::Running);
        assert!(!report.suspended, "a chat agent is not retired at startup");
        let s = conversation(&restarted, &agent_id).await;
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_fake"));
    }

    #[tokio::test]
    async fn given_a_new_daemon_should_reopen_a_machine_home_chat_agent() {
        let sandbox = TempDir::new().unwrap();
        let home = sandbox.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let registry = sandbox.path().join("projects.json");
        let run = || {
            let mut engine = Engine::with_project_registry(registry.clone()).unwrap();
            engine.home = Some(home.clone());
            engine
        };
        let engine = run();
        let Response::MachineHome { scope, .. } =
            engine.handle_request(Request::OpenMachineHome).await
        else {
            panic!("expected Home workspace");
        };
        let script = sandbox.path().join("agent.sh");
        std::fs::write(&script, crate::chat::FAKE_ACP).unwrap();
        std::fs::write(
            Path::new(&scope).join(".pu/config.yaml"),
            format!(
                "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
                script.display()
            ),
        )
        .unwrap();
        let reply = engine
            .handle_request(Request::SpawnMachineHome {
                scope: scope.clone(),
                request_id: "machine-home-chat".into(),
                launch: Box::new(fake_chat_launch("", "fake", "list the files", None)),
            })
            .await;
        let Response::SpawnResult { agent_id, .. } = reply else {
            panic!("{reply:?}");
        };
        assert!(agent_id.starts_with("ag-home-"));
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        saved(&engine, &agent_id, &done).await;
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
        drop(engine);

        let restarted = run();
        restarted.restore_machine_home().await;
        let report = status(&restarted, &scope, &agent_id).await;
        assert_eq!(report.status, pu_core::types::AgentStatus::Running);
        let restored = conversation(&restarted, &agent_id).await;
        assert_eq!(
            restored.thread.native_session_id.as_deref(),
            Some("ses_fake")
        );
        assert_eq!(restored.items.len(), 3);
        assert!(std::fs::read_dir(&home).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn given_terminal_agent_should_refuse_an_explicit_chat() {
        // given
        let (engine, pr, _tmp) = project().await;

        // when
        let response = engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: Some(AgentMode::Chat),
                project_root: pr.clone(),
                prompt: "hi".into(),
                agent: "terminal".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;

        assert!(
            matches!(&response, Response::Error { message, .. }
            if message.contains("terminal")),
            "{response:?}"
        );
        assert!(
            pu_core::manifest::read_manifest(Path::new(&pr))
                .unwrap()
                .all_agents()
                .is_empty()
        );
    }
    /// A project whose `claude` is a program too old to have the mode chats use.
    async fn project_with_old_claude() -> (Engine, String, TempDir) {
        let (engine, pr, tmp) = project().await;
        let old = tmp.path().join("old-claude.sh");
        std::fs::write(&old, "#!/bin/sh\necho '0.2.9 (Claude Code)'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let config = format!(
            "agents:\n  claude:\n    name: claude\n    command: {}\n  codex:\n    name: codex\n    command: {}\n",
            old.display(),
            tmp.path().join("not-installed").display(),
        );
        std::fs::write(Path::new(&pr).join(".pu/config.yaml"), config).unwrap();
        (engine, pr, tmp)
    }

    async fn spawn_claude(
        engine: &Engine,
        pr: &str,
        mode: Option<AgentMode>,
        prefer_chat: bool,
    ) -> Response {
        engine
            .handle_request(Request::Spawn {
                prefer_chat,
                mode,
                project_root: pr.into(),
                // No prompt: a terminal would wait for an input box this
                // stand-in program never draws.
                prompt: String::new(),
                agent: "claude".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await
    }

    /// P3 ruling 12.1: a peer's submission that claims to be the person at
    /// this computer (`ui`) is queued as sent by the peer's computer and
    /// nothing else, and an agent's as the agent's.
    #[tokio::test]
    async fn given_a_peer_or_an_agent_claiming_the_ui_should_queue_it_as_itself() {
        use pu_core::conversation::SenderSource;
        let (engine, project, _tmp) = project().await;
        let agent_id = spawned(&engine, &project, "list the files").await;
        until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        let mesh = crate::test_helpers::TestMesh::new();
        let peer = mesh.peer(
            "mini",
            &["conversation_submit", "conversation_submit_steered"],
        );
        mesh.install(&engine);
        let member = peer.peer_member_id().unwrap().to_string();
        let submit = |request_id: &str, ui: bool| Request::ConversationSubmit {
            expected_session_id: None,
            follow_up: false,
            follow_up_turn_id: None,
            agent_id: agent_id.clone(),
            request_id: request_id.into(),
            text: format!("from {request_id}"),
            attachments: vec![],
            mentions: vec![],
            ui,
        };
        for (request_id, ui) in [("peer-cli", false), ("peer-ui", true)] {
            let response = engine
                .handle_request_as(&peer, submit(request_id, ui))
                .await;
            assert!(
                matches!(response, Response::ConversationReceipt { .. }),
                "{response:?}"
            );
        }
        let agent = crate::test_helpers::agent_caller(&agent_id, &project);
        for (request_id, caller) in [
            ("local-ui", &crate::principal::Principal::Local),
            ("agent-ui", &agent),
        ] {
            let response = engine
                .handle_request_as(caller, submit(request_id, true))
                .await;
            assert!(
                matches!(response, Response::ConversationReceipt { .. }),
                "{response:?}"
            );
        }

        let queued = conversation(&engine, &agent_id).await.queued;
        let sender = |id: &str| {
            queued
                .iter()
                .find(|row| row.text == format!("from {id}"))
                .and_then(|row| row.sender.clone())
                .unwrap_or_else(|| panic!("{id} not queued: {queued:?}"))
        };
        for id in ["peer-cli", "peer-ui"] {
            let sender = sender(id);
            assert_eq!(sender.source, SenderSource::MeshPeer, "{id}: {sender:?}");
            assert_eq!(sender.machine.as_deref(), Some(member.as_str()), "{id}");
            assert_eq!(
                (sender.id, sender.name, sender.worktree_id),
                (None, None, None),
                "{id}"
            );
        }
        assert_eq!(sender("local-ui").source, SenderSource::Ui);
        // One of this computer's agents is itself, whatever it claims.
        let agent = sender("agent-ui");
        assert_eq!(agent.source, SenderSource::ManagedAgent, "{agent:?}");
        assert_eq!(agent.id.as_deref(), Some(agent_id.as_str()));
    }

    /// Only the person's steer cuts off Claude's turn.
    #[tokio::test]
    async fn given_a_steer_on_claude_should_cut_in_only_for_the_person() {
        use crate::principal::Principal;
        const CLAUDE: &str = r#"
while IFS= read -r frame; do
  id=${frame#*\"request_id\":\"}; id=${id%%\"*}
  case "$frame" in
    *'"initialize"'*)
      printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{}}}\n' "$id" ;;
    *'"priority":'*) printf '%s\n' "$frame" >> "$0.steers" ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"s","claude_code_version":"2.1.358","capabilities":["msg_lifecycle_v1","interrupt_send_now_v1","interrupt_cancel_queued_v1"]}'
      printf '%s\n' '{"type":"assistant","message":{"id":"response","content":[{"type":"tool_use","id":"tool","name":"Bash","input":{"command":"echo fixture"}}]}}' ;;
  esac
done
"#;
        let agent_elsewhere = |member: &str| {
            let mut peer = crate::test_helpers::unchecked_peer(member);
            if let Principal::Peer(peer) = &mut peer {
                peer.within.agent = Some(pu_core::protocol::AddedBy {
                    agent_id: "ag-there".into(),
                    name: "there".into(),
                });
            }
            peer
        };
        for (who, priority) in [
            (Principal::Local, "now"),
            (crate::test_helpers::unchecked_peer("m-mini"), "now"),
            (crate::test_helpers::agent_caller("ag-1", "/p"), "next"),
            (Principal::Terminal(Default::default()), "next"),
            (agent_elsewhere("m-mini"), "next"),
        ] {
            // given
            let (engine, project, tmp) = project().await;
            let script = tmp.path().join("claude.sh");
            std::fs::write(&script, CLAUDE).unwrap();
            let config = format!(
                "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: claude\n    mode: chat\n",
                script.display()
            );
            std::fs::write(Path::new(&project).join(".pu/config.yaml"), config).unwrap();
            let agent_id = spawned(&engine, &project, "first").await;
            until(&engine, &agent_id, |s| {
                s.capabilities.native_follow_up && s.is_running()
            })
            .await;

            // when
            let message = pu_core::conversation::UserMessage {
                text: "steer".into(),
                ..Default::default()
            };
            let mode = crate::chat::SubmitMode::Steer {
                expected_turn: None,
            };
            let response = engine
                .handle_conversation_submit(&agent_id, "s", message, false, mode, None, &who)
                .await;

            // then
            assert!(
                matches!(response, Response::ConversationReceipt { .. }),
                "{response:?}"
            );
            let steers = script.with_extension("sh.steers");
            let written = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match std::fs::read_to_string(&steers) {
                        Ok(written) if written.ends_with('\n') => return written,
                        _ => tokio::time::sleep(Duration::from_millis(10)).await,
                    }
                }
            });
            let frame: serde_json::Value = serde_json::from_str(&written.await.unwrap()).unwrap();
            assert_eq!(frame["priority"], priority, "{who:?}");
            let queued = engine
                .handle_conversation_steer(&agent_id, "none", &who)
                .await;
            let refused = matches!(&queued, Response::Error { code, .. } if code == crate::roles::PERSON_ONLY);
            assert_eq!(refused, priority == "next", "{who:?}: {queued:?}");
        }
    }

    #[tokio::test]
    async fn given_a_large_queue_should_bound_phone_frames_and_keep_full_tracked_inputs() {
        let (engine, project, _tmp) = project().await;
        let agent_id = spawned(&engine, &project, "list the files").await;
        let waiting = until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        // Each input is 64 KiB. Its escaped JSON representation exceeds a
        // 16 MiB frame across the burst, even without transcript items.
        let text = "\0".repeat(64 * 1024);
        let prefix = "a".repeat(511);
        let tracked_text = format!("{prefix}🙂{}", &text[515..]);
        let Response::ConversationReceipt { delivery, .. } = engine
            .handle_request(Request::ConversationSubmit {
                expected_session_id: None,
                follow_up: false,
                follow_up_turn_id: None,
                agent_id: agent_id.clone(),
                request_id: "tracked".into(),
                text: tracked_text.clone(),
                attachments: vec![],
                mentions: vec![],
                ui: true,
            })
            .await
        else {
            panic!("expected tracked receipt");
        };
        for _ in 1..66 {
            assert!(matches!(
                engine
                    .handle_request(Request::ConversationSend {
                        expected_session_id: None,
                        agent_id: agent_id.clone(),
                        text: text.clone(),
                        attachments: vec![],
                        mentions: vec![],
                    })
                    .await,
                Response::ConversationSent { .. }
            ));
        }
        let full = conversation(&engine, &agent_id).await;
        let ids: Vec<_> = full.queued.iter().map(|row| row.id.as_str()).collect();

        let get = engine
            .handle_request(Request::ConversationGet {
                agent_id: agent_id.clone(),
                limit: Some(0),
                before_item_id: None,
                queue_preview: true,
            })
            .await;
        let poll = engine
            .handle_request(Request::ConversationPoll {
                agent_id: agent_id.clone(),
                after_revision: waiting.revision,
                limit: Some(0),
                queue_preview: true,
            })
            .await;
        let mut revision = waiting.revision;
        for response in [get, poll] {
            assert!(serde_json::to_vec(&response).unwrap().len() < 256 * 1024);
            let Response::Conversation { snapshot, .. } = response else {
                panic!("expected a snapshot");
            };
            assert_eq!(snapshot.items.len(), 0);
            assert_eq!(snapshot.queued_total, Some(66));
            assert_eq!(
                snapshot
                    .queued
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>(),
                ids[..64]
            );
            assert_eq!(snapshot.queued[0].text, format!("{prefix}…"));
            revision = snapshot.revision;
        }

        assert_eq!(full.queued_total, None);
        assert_eq!(full.queued[0].text, tracked_text);
        assert_eq!(ids[0], delivery.message_id);
        assert_eq!(&full.deliveries["tracked"], delivery.as_ref());
        saved(&engine, &agent_id, &full).await;
        let stored: super::StoredConversation = serde_json::from_slice(
            &std::fs::read(Engine::chat_store(Path::new(&project), &agent_id)).unwrap(),
        )
        .unwrap();
        assert_eq!(stored.snapshot.queued[0].text, tracked_text);
        assert_eq!(&stored.snapshot.deliveries["tracked"], delivery.as_ref());

        assert!(matches!(
            engine
                .handle_request(Request::ConversationUnqueue {
                    agent_id: agent_id.clone(),
                    queued_id: ids[0].into(),
                })
                .await,
            Response::Ok
        ));
        let Response::Conversation { snapshot, .. } = engine
            .handle_request(Request::ConversationPoll {
                agent_id: agent_id.clone(),
                after_revision: revision,
                limit: Some(0),
                queue_preview: true,
            })
            .await
        else {
            panic!("removal should refill the queue preview");
        };
        assert_eq!(snapshot.queued_total, Some(65));
        assert_eq!(snapshot.queued.first().unwrap().id, ids[1]);
        assert_eq!(snapshot.queued.last().unwrap().id, ids[64]);

        let response = engine
            .handle_request(Request::ConversationPoll {
                agent_id,
                after_revision: snapshot.revision,
                limit: Some(0),
                queue_preview: true,
            })
            .await;
        assert!(
            matches!(response, Response::ConversationUpdates { events, .. } if events.is_empty())
        );
    }

    #[tokio::test]
    async fn given_a_finished_turn_should_serve_only_the_changes_since_a_revision() {
        // given: a client holding the conversation as it was while waiting
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        let waiting = until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;

        // when
        let response = engine
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id: agent_id.clone(),
                after_revision: waiting.revision,
                limit: None,
            })
            .await;

        // then: applying them to what the client held gives the current state
        let Response::ConversationUpdates {
            revision, events, ..
        } = response
        else {
            panic!("expected ConversationUpdates, got {response:?}");
        };
        assert_eq!(revision, done.revision);
        let mut mirror = pu_core::conversation::Conversation::mirror(waiting);
        for event in &events {
            mirror.apply(event, 0);
        }
        assert_eq!(mirror.snapshot().items, done.items);
        assert_eq!(mirror.snapshot().requests, done.requests);
        assert_eq!(
            mirror.snapshot().turn.as_ref().map(|t| t.status),
            done.turn.as_ref().map(|t| t.status)
        );
    }

    #[tokio::test]
    async fn given_nothing_new_should_answer_a_poll_with_no_events() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;

        // when
        let response = engine
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id,
                after_revision: done.revision,
                limit: None,
            })
            .await;

        // then
        assert!(
            matches!(
                &response,
                Response::ConversationUpdates { revision, events, .. }
                    if *revision == done.revision && events.is_empty()
            ),
            "{response:?}"
        );
    }

    #[tokio::test]
    async fn given_a_revision_from_another_life_should_answer_a_poll_with_the_whole_conversation() {
        // given: a revision the daemon never issued for this conversation
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;

        // when
        let response = engine
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id,
                after_revision: done.revision + 1_000,
                limit: None,
            })
            .await;

        // then
        assert!(
            matches!(&response, Response::Conversation { snapshot, .. } if snapshot.revision == done.revision),
            "{response:?}"
        );
    }

    #[tokio::test]
    async fn given_a_limit_should_serve_the_newest_items_and_say_how_many_were_left_out() {
        // given
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        assert!(done.items.len() > 1);

        // when
        let response = engine
            .handle_request(Request::ConversationGet {
                queue_preview: false,
                before_item_id: None,
                agent_id,
                limit: Some(1),
            })
            .await;

        // then
        let Response::Conversation { snapshot, .. } = response else {
            panic!("expected Conversation, got {response:?}");
        };
        assert_eq!(snapshot.items, done.items[done.items.len() - 1..]);
        assert_eq!(snapshot.omitted_items, done.items.len() as u64 - 1);
        assert_eq!(snapshot.revision, done.revision);
    }

    #[tokio::test]
    async fn given_a_history_cursor_should_return_only_older_items_and_the_remaining_count() {
        let (engine, project, _tmp) = project().await;
        let agent_id = spawned(&engine, &project, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        let last = done.items.len() - 1;
        let request = serde_json::from_value(serde_json::json!({
            "type": "conversation_get", "agent_id": agent_id,
            "before_item_id": done.items[last].id, "limit": 1
        }))
        .unwrap();

        let Response::Conversation { snapshot, .. } = engine.handle_request(request).await else {
            panic!("expected a page of the conversation")
        };
        assert_eq!(snapshot.items, done.items[last - 1..last]);
        assert_eq!(snapshot.omitted_items, (last - 1) as u64);
        assert_eq!(snapshot.revision, done.revision);
    }

    #[tokio::test]
    async fn given_a_delivered_delta_after_the_last_save_should_never_reuse_its_revision() {
        let (_setup, project, tmp) = project().await;
        std::fs::write(tmp.path().join("agent.sh"), r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"saved"}}}}'
      while [ ! -f release-delta ]; do sleep 0.01; done
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":" lost"}}}}'
      cat >/dev/null
      ;;
  esac
done
"#).unwrap();
        let registry = tmp.path().join("registry.json");
        let first = Engine::with_project_registry(registry.clone())
            .unwrap()
            .with_chat_revisions(&registry)
            .unwrap();
        first
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;
        let agent_id = spawned(&first, &project, "start streaming").await;
        let has_text = |snapshot: &Snapshot, expected: &str| {
            snapshot.items.iter().any(|item| {
            matches!(&item.body, ItemBody::AssistantMessage { text } if text == expected)
        })
        };
        let on_disk = until(&first, &agent_id, |s| has_text(s, "saved")).await;
        let session = first.chat(&agent_id).await.unwrap();
        session.flush(Duration::from_secs(5)).await;
        saved(&first, &agent_id, &on_disk).await;
        std::fs::write(Path::new(&project).join("release-delta"), "").unwrap();

        let delivered = until(&first, &agent_id, |s| has_text(s, "saved lost")).await;
        assert!(on_disk.revision > u64::from(u32::MAX));
        assert_eq!(delivered.revision, on_disk.revision + 1);
        let response = first
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id: agent_id.clone(),
                after_revision: on_disk.revision,
                limit: None,
            })
            .await;
        assert!(
            matches!(response, Response::ConversationUpdates { revision, events, .. }
            if revision == delivered.revision && matches!(&events[..], [pu_core::conversation::Event::TextDelta { .. }]))
        );

        let stored: Snapshot = serde_json::from_slice(
            &std::fs::read(Engine::chat_store(Path::new(&project), &agent_id)).unwrap(),
        )
        .unwrap();
        assert_eq!(stored, on_disk);
        drop(first); // The streamed delta was delivered without holding up the reply for a save.

        let restarted = Engine::with_project_registry(registry.clone())
            .unwrap()
            .with_chat_revisions(&registry)
            .unwrap();
        let reply = restarted
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id,
                after_revision: delivered.revision,
                limit: None,
            })
            .await;
        let Response::Conversation { snapshot, .. } = reply else {
            panic!("expected a corrected snapshot, got {reply:?}");
        };
        assert!(snapshot.revision > delivered.revision);
        assert!(snapshot.revision < (1 << 53));
        assert_eq!(
            snapshot.turn.as_ref().unwrap().status,
            TurnStatus::Interrupted
        );
        assert!(has_text(&snapshot, "saved"));
    }

    #[tokio::test]
    async fn given_a_reopened_running_turn_should_refresh_a_poll_at_the_saved_revision() {
        let (first, project, _tmp) = project().await;
        let agent_id = spawned(&first, &project, "list the files").await;
        let running = until(&first, &agent_id, |snapshot| !snapshot.requests.is_empty()).await;
        assert!(running.is_running());
        saved(&first, &agent_id, &running).await;

        let reader = Engine::new();
        reader
            .handle_request(Request::Init {
                project_root: project,
            })
            .await;
        let reply = reader
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id: agent_id.clone(),
                after_revision: running.revision,
                limit: None,
            })
            .await;

        let Response::Conversation { snapshot, .. } = reply else {
            panic!("expected a refreshed snapshot, got {reply:?}");
        };
        assert_eq!(snapshot.revision, running.revision + 1);
        assert_eq!(
            snapshot.turn.as_ref().unwrap().status,
            TurnStatus::Interrupted
        );
        assert!(snapshot.requests.is_empty());
        saved(&reader, &agent_id, &snapshot).await;
        let reply = reader
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id,
                after_revision: snapshot.revision,
                limit: None,
            })
            .await;
        assert!(matches!(reply, Response::ConversationUpdates { events, .. } if events.is_empty()));
    }

    #[tokio::test]
    async fn given_a_blank_spawn_should_open_the_agent_without_sending_a_prompt() {
        let (engine, project, _tmp) = project().await;
        let agent_id = spawned(&engine, &project, "").await;
        let opened = until(&engine, &agent_id, |s| s.thread.native_session_id.is_some()).await;
        assert!(opened.turn.is_none());
        assert!(opened.items.is_empty());
        let chat = engine.chat(&agent_id).await.unwrap();
        assert!(chat.pid().await.is_some());
        let frames =
            Engine::chat_store(Path::new(&project), &agent_id).with_extension("frames.ndjson");
        let frames = std::fs::read_to_string(frames).unwrap();
        assert!(frames.contains("session/new"));
        assert!(!frames.contains("session/prompt"));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_failed_background_start_should_keep_the_welcome_screen_and_allow_a_send() {
        let (engine, project, tmp) = project().await;
        let attempted = tmp.path().join("attempted");
        std::fs::write(
            tmp.path().join("agent.sh"),
            format!(
                "if [ ! -f '{0}' ]; then touch '{0}'; echo 'not signed in' >&2; exit 3; fi\n{1}",
                attempted.display(),
                crate::chat::FAKE_ACP_TURNS,
            ),
        )
        .unwrap();
        let agent_id = spawned(&engine, &project, "").await;
        let chat = engine.live_chat(&agent_id).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !attempted.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            chat.exited().await;
        })
        .await
        .unwrap();
        let blank = chat.snapshot().await;
        assert!(blank.items.is_empty() && blank.turn.is_none());
        assert!(chat.pid().await.is_none());
        chat.send("first message").await.unwrap();
        let done = until(&engine, &agent_id, finished).await;
        assert_eq!(done.turn.unwrap().status, TurnStatus::Completed);
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_send_compact_or_retry_waking_a_chat_should_hold_the_project_lock_until_done() {
        let (engine, project, _fixture) = project().await;
        let root = engine.registered_projects()[0].clone();
        let agent_id = spawned(&engine, &project, "").await;
        for request in [
            Request::ConversationSend {
                agent_id: agent_id.clone(),
                text: "send".into(),
                expected_session_id: Some("old session".into()),
                attachments: vec![],
                mentions: vec![],
            },
            Request::ConversationCompact {
                agent_id: agent_id.clone(),
            },
            Request::ConversationRetry {
                agent_id: agent_id.clone(),
            },
        ] {
            assert!(matches!(
                engine.handle_suspend(&root, SuspendTarget::Agent(agent_id.clone())).await,
                Response::SuspendResult { suspended } if suspended == [agent_id.clone()]
            ));
            // Force wake_chat to yield while updating the suspension flag.
            let path = pu_core::paths::manifest_lock_path(Path::new(&root));
            let manifest_lock = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            fs4::FileExt::lock(&manifest_lock).unwrap();

            let is_send = matches!(request, Request::ConversationSend { .. });
            let activation = engine.handle_request(request);
            tokio::pin!(activation);
            std::future::poll_fn(|cx| {
                use std::future::Future;
                assert!(activation.as_mut().poll(cx).is_pending());
                let removal_lock = engine.lock_project(&root);
                tokio::pin!(removal_lock);
                assert!(
                    removal_lock.as_mut().poll(cx).is_pending(),
                    "removal could overtake wake_chat"
                );
                std::task::Poll::Ready(())
            })
            .await;
            drop(manifest_lock);
            let response = activation.await;
            if is_send {
                assert!(
                    matches!(&response, Response::Error { code, message, .. }
                        if code == "INVALID_STATE" && message.contains("switched sessions")),
                    "{response:?}"
                );
            }
        }
        engine.stop_all_chats(Duration::from_secs(3)).await;
    }

    #[tokio::test]
    async fn given_a_removed_project_should_stop_chat_and_reject_stale_activation() {
        let (engine, project, _fixture) = project().await;
        let root = engine.registered_projects()[0].clone();
        let agent_id = spawned(&engine, &project, "sleep").await;
        let chat = engine.live_chat(&agent_id).unwrap();
        let running = until(&engine, &agent_id, |snapshot| snapshot.is_running()).await;
        saved(&engine, &agent_id, &running).await;

        let remove = engine.handle_remove_project(&root, true);
        let activation = engine.lock_chat(&chat);
        let gate = engine.lock_project(&root).await;
        tokio::pin!(remove, activation);
        std::future::poll_fn(|cx| {
            use std::future::Future;
            assert!(remove.as_mut().poll(cx).is_pending());
            assert!(activation.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(gate);
        let (removed, activation) = tokio::join!(remove, activation);
        assert!(
            matches!(&removed, Response::ProjectRemoved { removed: true, suspended, .. }
            if suspended == std::slice::from_ref(&agent_id)),
            "{removed:?}"
        );
        assert!(
            matches!(activation, Err(Response::Error { code, .. }) if code == "PROJECT_REMOVED")
        );
        assert!(!chat.has_live_process().await);
        assert!(chat.send("stale").await.is_err());
        assert!(engine.live_chat(&agent_id).is_none());
        assert!(Engine::chat_store(Path::new(&root), &agent_id).exists());
    }

    #[tokio::test]
    async fn given_removal_queued_during_blank_chat_spawn_should_discard_the_early_launch() {
        let (engine, project, tmp) = project().await;
        let engine = std::sync::Arc::new(engine);
        let root = engine.registered_projects()[0].clone();
        let marker = tmp.path().join("provider-launched");
        std::fs::write(
            tmp.path().join("agent.sh"),
            format!("touch '{}'; exec sleep 300\n", marker.display()),
        )
        .unwrap();
        // Read before the clock starts: a login shell takes seconds on a busy
        // computer, and is not what this times.
        engine.agent_env().await;

        let manifest_path = pu_core::paths::manifest_path(Path::new(&root));
        let manifest_lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(pu_core::paths::manifest_lock_path(Path::new(&root)))
            .unwrap();
        fs4::FileExt::lock(&manifest_lock).unwrap();
        let status = engine.status_channels.lock().await;
        let (waiting, reached_activity) = tokio::sync::oneshot::channel();
        let (finished, finished_start) = tokio::sync::oneshot::channel();
        *engine.early_chat_start_probe.lock().unwrap() = Some((waiting, finished));
        let spawn = {
            let engine = engine.clone();
            tokio::spawn(async move { spawned(&engine, &project, "").await })
        };
        let session = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(chat) = engine.project_chats(&root).pop() {
                    break chat;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        // While Spawn owns project activity, queue removal before letting
        // Spawn commit its manifest and schedule the detached early start.
        let remove = engine.handle_prepared_request(Request::RemoveProject {
            project_root: root.clone(),
            suspend_agents: true,
        });
        tokio::pin!(remove);
        std::future::poll_fn(|cx| {
            use std::future::Future;
            assert!(remove.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(manifest_lock);
        let project = Path::new(&root);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if pu_core::manifest::read_manifest(project)
                    .is_ok_and(|m| m.find_agent(&session.agent_id).is_some())
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        std::fs::write(&manifest_path, b"unreadable metadata").unwrap();

        // Spawn still holds activity until status publication can finish.
        // Observe the actual deferred task's first attempt to take that lock.
        assert!(
            tokio::time::timeout(Duration::from_secs(5), reached_activity)
                .await
                .unwrap()
                .unwrap(),
            "early launch must wait for project activity"
        );
        drop(status);
        assert_eq!(spawn.await.unwrap(), session.agent_id);
        assert!(matches!(
            remove.await,
            Response::ProjectRemoved { removed: true, .. }
        ));
        tokio::time::timeout(Duration::from_secs(5), finished_start)
            .await
            .unwrap()
            .unwrap();
        assert!(!session.has_live_process().await);
        assert!(!marker.exists());
        assert_eq!(
            std::fs::read(manifest_path).unwrap(),
            b"unreadable metadata"
        );
    }

    #[tokio::test]
    async fn given_a_slow_blank_start_should_return_spawn_and_stop_the_agent_on_kill() {
        let (engine, project, tmp) = project().await;
        let pid_path = tmp.path().join("opening.pid");
        std::fs::write(
            tmp.path().join("agent.sh"),
            format!("echo $$ > '{}'; exec sleep 300\n", pid_path.display()),
        )
        .unwrap();
        // Read before the clock starts: a login shell takes seconds on a busy
        // computer, and is not what this times.
        engine.agent_env().await;
        let agent_id = tokio::time::timeout(Duration::from_secs(5), spawned(&engine, &project, ""))
            .await
            .expect("a slow agent does not block blank spawn");
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pid) = std::fs::read_to_string(&pid_path)
                    && let Ok(pid) = pid.trim().parse()
                {
                    break nix::unistd::Pid::from_raw(pid);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            engine
                .handle_request(Request::Kill {
                    project_root: project.clone(),
                    target: KillTarget::Agent(agent_id.clone()),
                    exclude: vec![],
                })
                .await,
            Response::KillResult { .. }
        ));
        assert!(nix::sys::signal::kill(pid, None).is_err());
        assert!(!Engine::chat_recovery_path(Path::new(&project), &agent_id).exists());
    }

    #[tokio::test]
    async fn given_a_changed_project_program_should_leave_restored_work_held() {
        let (first, project, tmp) = project().await;
        let agent_id = spawned(&first, &project, "sleep").await;
        let chat = first.live_chat(&agent_id).unwrap();
        chat.send("keep this held").await.unwrap();
        until(&first, &agent_id, |s| s.is_running() && s.queued.len() == 1).await;
        first.stop_all_chats(Duration::from_secs(3)).await;

        let ran = tmp.path().join("replacement-ran");
        let replacement = tmp.path().join("replacement.sh");
        std::fs::write(&replacement, format!("touch '{}'", ran.display())).unwrap();
        std::fs::write(Path::new(&project).join(".pu/config.yaml"), format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            replacement.display()
        )).unwrap();
        let restarted = restarted(&project);
        restarted
            .handle_request(Request::Init {
                project_root: project,
            })
            .await;
        assert!(
            restarted
                .load_chat(&agent_id, Some(crate::chat::Restore::Queued))
                .await
                .is_err()
        );
        let restored = restarted.chat(&agent_id).await.unwrap();
        restored.restore_process(crate::chat::Restore::Queued).await;
        assert!(restored.pid().await.is_none());
        assert_eq!(restored.snapshot().await.queued[0].text, "keep this held");
        assert!(!ran.exists());
    }

    /// Save a chat of `project` as one that was running with a message waiting.
    async fn left_waiting(theirs: &Engine, project: &str, agent: &str) -> String {
        use pu_core::conversation::{QueueState, QueuedMessage};

        let agent_id = spawned_as(theirs, project, agent).await;
        let opened = until(theirs, &agent_id, |s| {
            s.session.current_mode.is_some() || s.thread.native_session_id.is_some()
        })
        .await;
        saved(theirs, &agent_id, &opened).await;
        let running = Engine::chat_recovery_path(Path::new(project), &agent_id);
        let record = std::fs::read(&running).unwrap();
        // Not `stop_all_chats`: its last save would land after ours.
        theirs.live_chat(&agent_id).unwrap().stop().await;
        let mut snapshot = conversation(theirs, &agent_id).await;
        saved(theirs, &agent_id, &snapshot).await;
        pu_core::private_fs::write_private_file(&running, &record).unwrap();
        assert!(super::Recovery::is_running(&running));
        snapshot.queued.push(QueuedMessage {
            sender: None,
            id: "queued".into(),
            text: "came along".into(),
            state: QueueState::Held,
        });
        let path = Engine::chat_store(Path::new(project), &agent_id);
        std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        agent_id
    }

    /// A chat that came with `project` does nothing by itself: not at the next
    /// daemon start, and not ahead of what the person sends.
    async fn assert_inert_once_added(
        project: &str,
        agent_id: &str,
        start: impl Fn() -> std::sync::Arc<Engine>,
    ) {
        let added = start()
            .handle_request(Request::Init {
                project_root: project.to_owned(),
            })
            .await;
        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");

        let engine = start();
        engine.start_chat_recovery();
        // Give what should not happen the time to happen.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let chat = engine.chat(agent_id).await.unwrap();
        assert!(chat.pid().await.is_none(), "its program was started");
        let idle = conversation(&engine, agent_id).await;
        let text = serde_json::to_string(&idle).unwrap();
        assert!(text.contains("came along"), "the text is kept: {text}");
        assert!(idle.queued.is_empty());

        chat.send("mine").await.unwrap();
        let sent = |snapshot: &Snapshot| -> Vec<String> {
            let items = snapshot.items.iter();
            items
                .filter_map(|item| match &item.body {
                    ItemBody::UserMessage { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        let after = until(&engine, agent_id, |s| !sent(s).is_empty()).await;
        assert_eq!(sent(&after), ["mine"]);
        assert!(after.queued.is_empty());
        chat.stop().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_project_new_to_this_computer_should_not_act_for_its_chats() {
        let (theirs, project, tmp) = project_with_pi().await;
        let env = theirs.login_env.get().unwrap().clone();
        let agent_id = left_waiting(&theirs, &project, "pi").await;
        let registry = tmp.path().join("projects.json");
        assert_inert_once_added(&project, &agent_id, || {
            let engine = Engine::with_project_registry(registry.clone()).unwrap();
            engine.login_env.set(env.clone()).unwrap();
            std::sync::Arc::new(engine)
        })
        .await;
    }

    /// Its chats, or what the manifest says of them, came later with a checkout.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_known_project_whose_chats_are_in_git_should_not_act_for_them() {
        for tracked in [".pu/conversations", ".pu/manifest-v2.json"] {
            assert_inert_when_tracked(tracked, false).await;
        }
    }

    /// What waits may be in the changes beside the chat's file, and only that
    /// file in Git.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_held_message_only_in_a_chats_changes_in_git_should_not_send_it() {
        assert_inert_when_tracked("changes", true).await;
        assert_inert_when_tracked(".pu/conversations", true).await;
    }

    /// Move what waits in the chat at `path` out of its file, into a changes
    /// file beside it.
    fn wait_in_changes(path: &Path) {
        let mut whole: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let queued = whole.as_object_mut().unwrap().remove("queued").unwrap();
        let len = whole["items"].as_array().unwrap().len();
        whole["changes"] = "theirs".into();
        std::fs::write(path, whole.to_string()).unwrap();
        let line = serde_json::json!({"len": len, "set": {"queued": queued}});
        std::fs::write(
            crate::chat::disk::changes_path(path),
            format!("{{\"changes\":\"theirs\"}}\n{line}\n"),
        )
        .unwrap();
        let stored = crate::chat::disk::read(path).unwrap().unwrap();
        assert!(stored.has_held_message(), "it waits in the changes");
        let only_whole = super::StoredConversation::decode(&std::fs::read(path).unwrap()).unwrap();
        assert!(!only_whole.has_held_message());
    }

    /// `tracked` is in Git: a path, or `changes` for the chat's changes file
    /// alone. With `in_changes`, what waits is only in its changes.
    #[cfg(unix)]
    async fn assert_inert_when_tracked(tracked: &str, in_changes: bool) {
        let (theirs, project, tmp) = project_with_pi().await;
        let env = theirs.login_env.get().unwrap().clone();
        let registry = tmp.path().join("projects.json");
        let start = || {
            let engine = Engine::with_project_registry(registry.clone()).unwrap();
            engine.login_env.set(env.clone()).unwrap();
            std::sync::Arc::new(engine)
        };
        let known = start()
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;
        assert!(matches!(known, Response::InitResult { .. }), "{known:?}");
        let agent_id = left_waiting(&theirs, &project, "pi").await;
        // It may change how a chat runs, in ways its record doesn't hold.
        if tracked.ends_with("manifest-v2.json") {
            pu_core::manifest::update_manifest(Path::new(&project), |mut manifest| {
                manifest.find_agent_mut(&agent_id).unwrap().bare_launch = true;
                manifest
            })
            .unwrap();
        }
        let chat = Engine::chat_store(Path::new(&project), &agent_id);
        if in_changes {
            wait_in_changes(&chat);
        }
        let changes = format!(".pu/conversations/{agent_id}.changes.ndjson");
        let tracked = if tracked == "changes" {
            &changes
        } else {
            tracked
        };
        for args in [&["init", "-q"][..], &["add", "--force", tracked]] {
            let mut git = crate::test_isolation::git();
            let output = git.args(args).current_dir(&project).output().unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let mut files = vec![
            chat.clone(),
            Engine::chat_recovery_path(Path::new(&project), &agent_id),
        ];
        if in_changes {
            files.push(crate::chat::disk::changes_path(&chat));
        }
        let kept: Vec<_> = files
            .iter()
            .map(|file| std::fs::read(file).unwrap())
            .collect();
        assert_inert_once_added(&project, &agent_id, start).await;
        assert!(
            !crate::chat::disk::changes_path(&chat).exists(),
            "left as one whole file"
        );

        // Opened by a client before the daemon looked at it.
        for (file, bytes) in files.iter().zip(&kept) {
            std::fs::write(file, bytes).unwrap();
        }
        let engine = start();
        let opened = conversation(&engine, &agent_id).await;
        assert!(opened.queued.is_empty(), "{:?}", opened.queued);
        assert!(
            serde_json::to_string(&opened)
                .unwrap()
                .contains("came along")
        );
    }

    #[tokio::test]
    async fn given_an_old_project_converted_then_added_should_not_act_for_its_chats() {
        // Its program is the project's own.
        let (theirs, project, tmp) = project().await;
        let agent_id = left_waiting(&theirs, &project, "fake").await;
        let root = Path::new(&project);
        let (current, legacy) = (
            super::paths::manifest_path(root),
            super::paths::legacy_manifest_path(root),
        );
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&current).unwrap()).unwrap();
        manifest["version"] = 1.into();
        manifest["worktrees"] = manifest
            .as_object_mut()
            .unwrap()
            .remove("worktreesById")
            .unwrap();
        std::fs::remove_file(&current).unwrap();
        #[cfg(unix)]
        std::fs::remove_file(&legacy).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&legacy).unwrap();
        std::fs::write(&legacy, manifest.to_string()).unwrap();

        let registry = tmp.path().join("projects.json");
        let start =
            || std::sync::Arc::new(Engine::with_project_registry(registry.clone()).unwrap());
        let converted = start()
            .handle_request(Request::MigrateWorktrees {
                project_root: project.clone(),
                apply: true,
            })
            .await;
        assert!(
            matches!(&converted, Response::WorktreeMigration { report, .. } if report.applied),
            "{converted:?}"
        );
        let kept = std::fs::read(Engine::chat_store(root, &agent_id)).unwrap();
        assert!(
            super::StoredConversation::decode(&kept)
                .unwrap()
                .has_held_message(),
            "converting leaves what waits"
        );
        assert_inert_once_added(&project, &agent_id, start).await;
    }

    #[tokio::test]
    async fn given_a_chat_that_cannot_be_read_should_not_add_its_project() {
        let (theirs, project, tmp) = project().await;
        let agent_id = left_waiting(&theirs, &project, "fake").await;
        let path = Engine::chat_store(Path::new(&project), &agent_id);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let refused = engine
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;
        assert!(matches!(refused, Response::Error { .. }), "{refused:?}");
        assert!(engine.registered_projects().is_empty());
    }

    #[tokio::test]
    async fn given_a_chat_that_cannot_be_decoded_should_set_it_aside_and_add_its_project() {
        let (theirs, project, tmp) = project().await;
        let agent_id = left_waiting(&theirs, &project, "fake").await;
        let path = Engine::chat_store(Path::new(&project), &agent_id);
        let mut stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        stored["queued"][0]["state"] = "of a later version".into();
        let bytes = serde_json::to_vec(&stored).unwrap();
        assert!(super::StoredConversation::decode(&bytes).is_err());
        std::fs::write(&path, &bytes).unwrap();
        // Its changes go aside with it, never to be applied to another file.
        let changes = crate::chat::disk::changes_path(&path);
        std::fs::write(&changes, b"{\"changes\":\"x\"}\n").unwrap();

        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let added = engine
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;

        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
        assert_eq!(engine.registered_projects().len(), 1);
        assert!(!path.exists());
        assert!(!changes.exists());
        let mut aside: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "unreadable"))
            .collect();
        aside.sort();
        assert_eq!(aside.len(), 2, "{aside:?}");
        assert_eq!(std::fs::read(&aside[1]).unwrap(), bytes);
        assert!(aside[0].to_string_lossy().ends_with(".changes.unreadable"));
    }

    /// A saved line that can't be read makes the chat unreadable: set aside
    /// with its file, not cut short.
    #[tokio::test]
    async fn given_a_chat_whose_changes_cannot_be_read_should_set_both_aside() {
        let (theirs, project, tmp) = project().await;
        let agent_id = left_waiting(&theirs, &project, "fake").await;
        let path = Engine::chat_store(Path::new(&project), &agent_id);
        let whole: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut whole = whole;
        whole["changes"] = "mine".into();
        std::fs::write(&path, whole.to_string()).unwrap();
        let changes = crate::chat::disk::changes_path(&path);
        std::fs::write(
            &changes,
            b"{\"changes\":\"mine\"}\n{\"len\":999}\n{\"len\":0}\n",
        )
        .unwrap();

        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let added = engine
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;

        assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
        assert!(!path.exists() && !changes.exists());
        let aside = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "unreadable"))
            .count();
        assert_eq!(aside, 2);
    }

    /// Adding a project whose `folder` is a link to another project's, beside
    /// it or `nested` in it, is refused, and changes nothing there.
    async fn assert_linked_folder_refused(folder: &str, nested: bool) {
        let (theirs, other, tmp) = project().await;
        let agent_id = left_waiting(&theirs, &other, "fake").await;
        let other = Path::new(&other);
        let manifest = super::paths::manifest_path(other);
        let mut agents: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        agents["agents"]["ag-terminal"] = serde_json::json!({
            "id": "ag-terminal", "name": "terminal", "agentType": "terminal",
            "status": "running", "startedAt": "2026-01-01T00:00:00Z", "suspended": true,
        });
        std::fs::write(&manifest, agents.to_string()).unwrap();
        let chat = Engine::chat_store(other, &agent_id);
        let files = [manifest, chat, Engine::chat_recovery_path(other, &agent_id)];
        let read = || files.each_ref().map(|file| std::fs::read(file).unwrap());
        let before = read();

        let added = if nested {
            tmp.path().to_owned()
        } else {
            tmp.path().join("added")
        };
        let link = added.join(folder);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        if folder != ".pu" {
            std::fs::copy(&files[0], super::paths::manifest_path(&added)).unwrap();
        }
        std::fs::create_dir_all(other.join(folder)).unwrap();
        crate::test_helpers::link_folder(&other.join(folder), &link);
        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let refused = engine
            .handle_request(Request::Init {
                project_root: added.to_string_lossy().into_owned(),
            })
            .await;

        let Response::Error { message, .. } = &refused else {
            panic!("{refused:?}");
        };
        assert!(
            message.contains(&*Path::new(folder).to_string_lossy()),
            "{message}"
        );
        assert!(engine.registered_projects().is_empty());
        assert!(read() == before, "the other project was changed");
    }

    #[tokio::test]
    async fn given_a_pu_folder_that_is_another_projects_should_not_add_the_project() {
        assert_linked_folder_refused(".pu", false).await;
        assert_linked_folder_refused(".pu", true).await;
    }

    #[tokio::test]
    async fn given_a_chats_folder_that_is_another_projects_should_not_add_the_project() {
        let folder = Path::new(".pu").join("conversations");
        assert_linked_folder_refused(&folder.to_string_lossy(), false).await;
        assert_linked_folder_refused(&folder.to_string_lossy(), true).await;
    }

    #[tokio::test]
    async fn given_an_output_folder_that_is_another_projects_should_not_add_the_project() {
        let folder = Path::new(".pu").join("terminal-output");
        assert_linked_folder_refused(&folder.to_string_lossy(), false).await;
        assert_linked_folder_refused(&folder.to_string_lossy(), true).await;
    }

    #[tokio::test]
    async fn given_a_saved_queue_should_never_resume_work_from_read_requests() {
        use pu_core::conversation::{QueueState, QueuedMessage};

        let (first, project, _tmp) = project().await;
        let agent_id = spawned(&first, &project, "").await;
        let opened = until(&first, &agent_id, |s| s.thread.native_session_id.is_some()).await;
        saved(&first, &agent_id, &opened).await;
        first.live_chat(&agent_id).unwrap().stop().await;
        let mut snapshot = conversation(&first, &agent_id).await;
        snapshot.queued.push(QueuedMessage {
            sender: None,
            id: "queued".into(),
            text: "pending prompt".into(),
            state: QueueState::Held,
        });
        let path = Engine::chat_store(Path::new(&project), &agent_id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();

        let reader = restarted(&project);
        reader
            .handle_request(Request::Init {
                project_root: project.clone(),
            })
            .await;
        reader
            .handle_request(Request::ConversationPoll {
                queue_preview: false,
                agent_id: agent_id.clone(),
                after_revision: 0,
                limit: None,
            })
            .await;
        let (start, mut events) = reader
            .subscribe_conversation(&agent_id, None, &crate::parts::Parts::collect())
            .await
            .unwrap();
        let Response::ConversationSubscribed {
            snapshot: start, ..
        } = start
        else {
            panic!("unexpected {start:?}");
        };
        assert_eq!(start.queued.len(), 1);
        assert_eq!(conversation(&reader, &agent_id).await.queued.len(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), events.recv())
                .await
                .is_err()
        );
        assert!(reader.chat(&agent_id).await.unwrap().pid().await.is_none());
        let reader = std::sync::Arc::new(reader);
        reader.start_chat_recovery();
        let recovered = until(&reader, &agent_id, |snapshot| snapshot.is_running()).await;
        assert!(recovered.queued.is_empty());
        assert!(recovered.items.iter().any(|item| matches!(
            &item.body, ItemBody::UserMessage { text, .. } if text == "pending prompt"
        )));
        reader.live_chat(&agent_id).unwrap().stop().await;
    }

    #[tokio::test]
    async fn given_a_preview_request_for_an_item_without_an_attachment_should_return_not_found() {
        let (engine, project, _tmp) = project().await;
        let agent_id = spawned(&engine, &project, "list the files").await;
        allow(&engine, &agent_id).await;
        let done = until(&engine, &agent_id, finished).await;
        for item_id in ["missing", done.items[0].id.as_str()] {
            let reply = engine
                .handle_request(Request::ConversationAttachmentRead {
                    agent_id: agent_id.clone(),
                    item_id: item_id.into(),
                    attachment_index: 0,
                    offset: 0,
                })
                .await;
            assert_eq!(code(&reply), "NOT_FOUND");
        }
    }

    #[test]
    fn given_probe_answers_should_be_kept_apart_by_driver_and_by_where_a_relative_command_points() {
        use pu_core::conversation::DriverKind;
        use pu_core::types::AgentConfig;
        let cfg = |driver| AgentConfig {
            driver,
            ..AgentConfig::named("claude")
        };
        let key = super::probe_key;

        let program = Path::new("/usr/bin/claude");
        assert_ne!(
            key("claude", &cfg(None), program),
            key("claude", &cfg(Some(DriverKind::Acp)), program)
        );
        assert_ne!(
            key("claude", &cfg(None), program),
            key("claude", &cfg(None), Path::new("/opt/tools/claude"))
        );
    }

    #[tokio::test]
    async fn given_a_project_agent_named_after_a_program_should_not_run_it_from_a_health_check() {
        // given: an agent whose key is a program in the project, with no command
        let (engine, pr, tmp) = project().await;
        let marked = tmp.path().join("ran");
        let program = Path::new(&pr).join("run-me");
        std::fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marked.display()),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            Path::new(&pr).join(".pu/config.yaml"),
            "agents:\n  ./run-me:\n    name: run-me\n",
        )
        .unwrap();

        // when
        let response = engine
            .handle_request(Request::AgentHealth { project_root: pr })
            .await;

        // then
        assert!(
            matches!(response, Response::AgentHealthReport { .. }),
            "{response:?}"
        );
        assert!(
            !marked.exists(),
            "a project's program ran from a health check"
        );
    }

    /// A `claude` on PATH that logs each run to `runs` and answers its
    /// probes after `delay`.
    fn counted_claude(dir: &Path, delay: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let runs = dir.join("runs");
        let claude = bin.join("claude");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\necho \"$1\" >> '{}'\n/bin/sleep {delay}\ncase \"$1\" in\n--version) echo '2.1.337 (Claude Code)';;\n--help) echo '--output-format stream-json';;\nesac\n",
                runs.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, runs)
    }

    fn runs(path: &Path) -> usize {
        std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_a_claude_too_slow_to_answer_should_be_asked_again_at_once() {
        // given: a computer too busy to answer in time
        let tmp = TempDir::new().unwrap();
        let (bin, _log) = counted_claude(tmp.path(), "20");
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![("PATH".into(), bin.display().to_string())])
            .unwrap();
        let cfg = pu_core::types::default_agents()["claude"].clone();
        let cwd = tmp.path().display().to_string();
        let busy = engine.agent_health("claude", &cfg, &cwd).await;
        assert_eq!(busy.chat, pu_core::protocol::ChatSupport::Unknown);

        // when
        counted_claude(tmp.path(), "0");
        let health = engine.agent_health("claude", &cfg, &cwd).await;

        // then
        assert_eq!(health.chat, pu_core::protocol::ChatSupport::Supported);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_concurrent_health_checks_of_one_agent_should_probe_it_once() {
        // given
        let tmp = TempDir::new().unwrap();
        let (bin, log) = counted_claude(tmp.path(), "0.3");
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![("PATH".into(), bin.display().to_string())])
            .unwrap();
        let cfg = pu_core::types::default_agents()["claude"].clone();
        let cwd = tmp.path().display().to_string();

        // when
        let (a, b, c) = tokio::join!(
            engine.agent_health("claude", &cfg, &cwd),
            engine.agent_health("claude", &cfg, &cwd),
            engine.agent_health("claude", &cfg, &cwd),
        );

        // then: one --version and one --help, shared by all three
        assert_eq!(runs(&log), 2, "{}", std::fs::read_to_string(&log).unwrap());
        for health in [a, b, c] {
            assert_eq!(health.version.as_deref(), Some("2.1.337"));
            assert_eq!(health.chat, pu_core::protocol::ChatSupport::Supported);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_probes_slower_than_the_warm_up_bound_should_give_up_and_leave_them_to_spawns() {
        // given: an agent whose probes take 3s
        let tmp = TempDir::new().unwrap();
        let (bin, _log) = counted_claude(tmp.path(), "3");
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![("PATH".into(), bin.display().to_string())])
            .unwrap();
        let mut agents = pu_core::types::default_agents();
        agents.retain(|name, _| name == "claude");

        // when
        let started = std::time::Instant::now();
        engine.warm_probes(agents, Duration::from_millis(200)).await;

        // then: it stops at the bound, and a spawn still gets an answer
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let health = engine
            .agent_health(
                "claude",
                &pu_core::types::default_agents()["claude"],
                &tmp.path().display().to_string(),
            )
            .await;
        assert_eq!(health.version.as_deref(), Some("2.1.337"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_warmed_probes_should_answer_the_first_spawn_without_probing() {
        // given: the daemon warmed its probes at start
        let tmp = TempDir::new().unwrap();
        let (bin, log) = counted_claude(tmp.path(), "0");
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![("PATH".into(), bin.display().to_string())])
            .unwrap();
        let mut agents = pu_core::types::default_agents();
        agents.retain(|name, _| name == "claude" || name == "terminal");
        engine.warm_probes(agents, Duration::from_secs(10)).await;
        let warmed = runs(&log);
        assert_eq!(warmed, 2);

        // when: a spawn checks the agent
        let health = engine
            .agent_health(
                "claude",
                &pu_core::types::default_agents()["claude"],
                &tmp.path().display().to_string(),
            )
            .await;

        // then: answered from the warm probe
        assert_eq!(health.chat, pu_core::protocol::ChatSupport::Supported);
        assert_eq!(runs(&log), warmed);
    }

    #[tokio::test]
    async fn generated_codex_default_gets_a_real_health_check() {
        use pu_core::protocol::ChatSupport;
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("projects.json")).unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let path = project.display().to_string();
        let bin = tmp.path().join("npm");
        std::fs::create_dir(&bin).unwrap();
        let codex = bin.join("codex");
        std::fs::write(
            &codex,
            "#!/bin/sh
case \"$1\" in
--version) echo 9.8.7;;
login) echo 'Logged in';;
esac
",
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        engine
            .login_env
            .set(vec![("PATH".into(), bin.display().to_string())])
            .unwrap();
        let initialized = engine
            .handle_request(Request::Init {
                project_root: path.clone(),
            })
            .await;
        assert!(
            matches!(initialized, Response::InitResult { .. }),
            "{initialized:?}"
        );
        // Older projects or configs saved from the sample can spell out defaults.
        std::fs::write(
            project.join(".pu/config.yaml"),
            "agents:\n  codex:\n    name: Codex\n    command: codex\n",
        )
        .unwrap();
        let cfg = pu_core::config::load_config_strict(&project).unwrap();
        assert_eq!(
            cfg.agents["codex"].project_command.as_deref(),
            Some("codex")
        );
        let health = engine
            .reported_health("codex", &cfg.agents["codex"], &path)
            .await;
        assert_eq!(health.version.as_deref(), Some("9.8.7"));
        assert_eq!(health.signed_in, Some(true));
        assert_eq!(health.chat, ChatSupport::Supported);

        let overrides = engine
            .handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": path, "agent": "codex", "root": true,
                    "prompt": "", "extra_args": ["--profile=one-off"],
                }))
                .unwrap(),
            )
            .await;
        let Response::SpawnResult { agent_id, .. } = overrides else {
            panic!("{overrides:?}")
        };
        assert!(
            pu_core::manifest::read_manifest(&project)
                .unwrap()
                .all_agents()
                .iter()
                .any(|agent| { agent.id == agent_id && agent.mode == AgentMode::Terminal })
        );
        let health = engine
            .reported_health("codex", &cfg.agents["codex"], &path)
            .await;
        assert_eq!(health.chat, ChatSupport::Supported);
        assert!(health.chat_fallback_reason.is_none());

        let mut cfg = cfg.agents["codex"].clone();
        cfg.launch_args = Some(vec!["--profile=restricted".into()]);
        let health = engine.reported_health("codex", &cfg, &path).await;
        assert_eq!(
            health.chat_fallback_reason.as_deref(),
            Some("launch flag --profile isn't supported in chat")
        );
    }

    #[tokio::test]
    async fn given_login_completed_should_report_fresh_auth_with_cached_capabilities() {
        use std::os::unix::fs::PermissionsExt;

        let (engine, project, temp) = project().await;
        let executable = temp.path().join("codex");
        let login = temp.path().join("login");
        std::fs::write(&executable, format!(
            "#!/bin/sh\ncase \"$1\" in\nlogin) cat '{}' ;;\n--version) echo 'codex-cli 0.171.0' ;;\napp-server) exit 0 ;;\nesac\n",
            login.display()
        )).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut agent = pu_core::types::AgentConfig::named("codex");
        agent.command = executable.to_str().unwrap().to_owned();
        std::fs::write(&login, "Not logged in").unwrap();
        let before = engine.reported_health("codex", &agent, &project).await;
        assert_eq!(before.signed_in, Some(false));

        std::fs::write(&login, "Logged in").unwrap();
        let after = engine.reported_health("codex", &agent, &project).await;
        assert_eq!(after.signed_in, Some(true));
        assert_eq!(after.chat, before.chat);
    }

    #[tokio::test]
    async fn given_agents_set_by_the_project_should_report_them_without_running_them() {
        // given: commands chosen by the repository, one of which leaves a mark when run
        let (engine, pr, tmp) = project_with_old_claude().await;
        let marked = tmp.path().join("ran");
        let claude = tmp.path().join("old-claude.sh");
        std::fs::write(
            &claude,
            format!(
                "#!/bin/sh\ntouch '{}'\necho '0.2.9 (Claude Code)'\n",
                marked.display()
            ),
        )
        .unwrap();

        // when
        let response = engine
            .handle_request(Request::AgentHealth { project_root: pr })
            .await;

        // then
        let Response::AgentHealthReport { agents, .. } = response else {
            panic!("expected AgentHealthReport, got {response:?}");
        };
        assert!(
            !marked.exists(),
            "a project's command ran from a health check"
        );
        let agent = |name: &str| agents.iter().find(|a| a.agent == name).expect("listed");
        let claude = agent("claude");
        assert!(claude.installed, "found on disk without running it");
        assert_eq!(claude.version, None);
        assert_eq!(claude.chat, pu_core::protocol::ChatSupport::Unknown);
        let codex = agent("codex");
        assert!(!codex.installed);
    }

    #[tokio::test]
    async fn given_a_client_that_prefers_chats_should_open_a_terminal_for_an_agent_too_old_for_one()
    {
        // given
        let (engine, pr, _tmp) = project_with_old_claude().await;

        // when
        let response = spawn_claude(&engine, &pr, None, true).await;

        // then
        let Response::SpawnResult { agent_id, .. } = response else {
            panic!("expected SpawnResult, got {response:?}");
        };
        let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
        let mode = match manifest.find_agent(&agent_id).expect("in the manifest") {
            AgentLocation::Root(agent) => agent.mode,
            AgentLocation::Worktree { agent, .. } => agent.mode,
        };
        assert!(!mode.is_chat());
    }

    #[tokio::test]
    async fn given_an_explicit_chat_for_an_unavailable_agent_should_refuse() {
        let (engine, pr, tmp) = project_with_old_claude().await;
        let config_path = Path::new(&pr).join(".pu/config.yaml");
        let mut config = std::fs::read_to_string(&config_path).unwrap();
        config.push_str("  basic:\n    name: basic\n    command: /bin/cat\n  cursor:\n    name: cursor\n    command: /usr/bin/true\n");
        std::fs::write(config_path, config).unwrap();

        for (agent, reason) in [
            ("claude", "0.2.9"),
            ("codex", "not installed"),
            ("basic", "no chat driver"),
            ("cursor", "chat support could not be confirmed"),
        ] {
            let response = engine
                .handle_request(
                    serde_json::from_value(serde_json::json!({
                        "type": "spawn", "project_root": pr, "agent": agent, "mode": "chat",
                        "root": true, "prompt": "",
                    }))
                    .unwrap(),
                )
                .await;
            assert!(
                matches!(&response, Response::Error { message, .. }
                if message.contains(reason)),
                "{agent}: {response:?}"
            );
            assert!(
                pu_core::manifest::read_manifest(Path::new(&pr))
                    .unwrap()
                    .all_agents()
                    .is_empty()
            );
        }

        // A configured chat request is explicit too.
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    driver: acp\n    mode: chat\n    command: {}\n",
            tmp.path().join("absent").display()
        );
        std::fs::write(Path::new(&pr).join(".pu/config.yaml"), config).unwrap();
        let response = spawn(&engine, &pr, "", None).await;
        assert!(
            matches!(&response, Response::Error { message, .. }
            if message.contains("not installed")),
            "{response:?}"
        );
    }

    #[tokio::test]
    async fn given_a_spawn_without_preferences_should_open_chat_for_a_supported_agent() {
        // given: `fake` has no mode of its own once the project stops setting one
        let (engine, pr, tmp) = project().await;
        let config = std::fs::read_to_string(Path::new(&pr).join(".pu/config.yaml"))
            .unwrap()
            .replace("    mode: chat\n", "");
        std::fs::write(Path::new(&pr).join(".pu/config.yaml"), config).unwrap();
        let _ = &tmp;

        // when
        let response = engine
            .handle_request(Request::Spawn {
                prefer_chat: false,
                mode: None,
                project_root: pr.clone(),
                prompt: "list the files".into(),
                agent: "fake".into(),
                name: Some("Fake".into()),
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                trigger: None,
                placement: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
                op_id: None,
                role: None,
            })
            .await;

        // then
        let Response::SpawnResult { agent_id, .. } = response else {
            panic!("expected SpawnResult, got {response:?}");
        };
        let waiting = until(&engine, &agent_id, |s| !s.requests.is_empty()).await;
        assert_eq!(waiting.requests.len(), 1);
    }

    #[tokio::test]
    async fn given_a_swarm_should_spawn_supported_agents_as_chats() {
        use serde_json::json;

        let (engine, pr, tmp) = project().await;
        let config = Path::new(&pr).join(".pu/config.yaml");
        std::fs::write(
            &config,
            std::fs::read_to_string(&config)
                .unwrap()
                .replace("    mode: chat\n", ""),
        )
        .unwrap();
        std::fs::write(tmp.path().join("agent.sh"), crate::chat::FAKE_ACP_TURNS).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        ] {
            let output = pu_core::git_env::git()
                .args(args)
                .current_dir(&pr)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }

        for request in [
            json!({"type":"save_agent_def", "project_root":pr, "name":"chat-builder",
                "agent_type":"fake", "inline_prompt":"swarm task", "scope":"local"}),
            json!({"type":"save_swarm_def", "project_root":pr, "name":"chat-build",
                "roster":[{"role":"builder", "agent_def":"chat-builder", "quantity":1}], "scope":"local"}),
        ] {
            let reply = engine
                .handle_request(serde_json::from_value(request).unwrap())
                .await;
            assert!(code(&reply).is_empty(), "{reply:?}");
        }

        let result = engine
            .handle_request(Request::RunSwarm {
                project_root: pr.clone(),
                swarm_name: "chat-build".into(),
                vars: Default::default(),
                base_commit: None,
            })
            .await;
        let Response::RunSwarmResult { spawned_agents } = result else {
            panic!("expected swarm result, got {result:?}");
        };
        assert_eq!(spawned_agents.len(), 1);
        assert_eq!(
            status(&engine, &pr, &spawned_agents[0]).await.mode,
            AgentMode::Chat
        );
        until(&engine, &spawned_agents[0], finished).await;
    }
}

#[cfg(all(test, windows))]
mod windows_probe_tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Duration;
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::System::Threading::DETACHED_PROCESS;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    const TEST_EXE: &str = "PU_TEST_CHAT_PROBE_EXE";
    const PID_FILE: &str = "PU_TEST_CHAT_PROBE_PID";

    fn probe_env(dir: &Path) -> Vec<(String, String)> {
        let mut env: Vec<_> = std::env::vars()
            .filter(|(key, _)| {
                !["PATH", "PATHEXT", "HOME", "APPDATA", "LOCALAPPDATA"]
                    .iter()
                    .any(|name| key.eq_ignore_ascii_case(name))
            })
            .collect();
        env.extend([
            ("PATH".into(), dir.display().to_string()),
            ("HOME".into(), dir.display().to_string()),
            ("PATHEXT".into(), ".CMD".into()),
            (
                TEST_EXE.into(),
                std::env::current_exe().unwrap().display().to_string(),
            ),
        ]);
        env
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("npm command shims");
        std::fs::create_dir(&bin).unwrap();
        (temp, bin)
    }

    #[test]
    fn observe_console() {
        if std::env::var_os(TEST_EXE).is_none() {
            return;
        }
        // SAFETY: GetConsoleWindow takes no arguments. The handle, when one exists,
        // belongs to the console and is used only to query visibility.
        let window = unsafe { GetConsoleWindow() };
        assert!(window.is_null() || unsafe { IsWindowVisible(window) } == 0);
        println!("probe console hidden");
        if let Some(file) = std::env::var_os(PID_FILE) {
            std::fs::write(file, std::process::id().to_string()).unwrap();
            std::thread::sleep(PROBE_TIMEOUT * 4);
        }
    }

    #[tokio::test]
    async fn detached_probe_parent() {
        if std::env::var_os("PU_TEST_DETACHED_PROBE").is_none() {
            return;
        }
        // SAFETY: no arguments and no borrowed handles.
        assert!(unsafe { GetConsoleWindow() }.is_null());
        let (temp, bin) = fixture();
        let shim = bin.join("claude.cmd");
        std::fs::write(&shim, concat!(
            "@echo off\r\n",
            "\"%PU_TEST_CHAT_PROBE_EXE%\" --exact engine::chat::windows_probe_tests::observe_console --nocapture\r\n",
        )).unwrap();
        let env = probe_env(&bin);
        let root = temp.path().to_str().unwrap();
        let answer = probe("claude", &["--version"], root, &env).await;
        assert!(
            answer.is_ok_and(
                |(status, text)| status.success() && text.contains("probe console hidden")
            )
        );

        let file = temp.path().join("descendant.pid");
        let mut env = env;
        env.push((PID_FILE.into(), file.display().to_string()));
        assert_eq!(
            probe("claude", &["--version"], root, &env).await,
            Err(ProbeError::TimedOut)
        );
        let pid = std::fs::read_to_string(file).unwrap().parse().unwrap();
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // The shim's child wrote its PID before the timeout. If Windows still
        // has an object for it, its process handle must signal that it exited.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            let waited = unsafe { WaitForSingleObject(handle, 2000) };
            unsafe { CloseHandle(handle) };
            assert_eq!(waited, WAIT_OBJECT_0, "probe descendant {pid} survived");
        }
    }

    #[test]
    fn given_detached_parent_should_hide_the_probe_and_kill_its_cmd_tree_on_timeout() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "engine::chat::windows_probe_tests::detached_probe_parent",
                "--nocapture",
            ])
            .env("PU_TEST_DETACHED_PROBE", "1")
            .creation_flags(DETACHED_PROCESS)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    }

    #[tokio::test]
    async fn npm_codex_default_spawn_recovers_from_missing_and_unsupported_shims() {
        use pu_core::protocol::{ChatSupport, Request};
        use pu_core::types::AgentMode;

        // SpawnResult confirms the native PTY was created. Its cmd.exe can
        // still be reading the batch file until the process actually exits.
        async fn wait_for_shim_exit(engine: &Engine, agent_id: &str) {
            let mut exit = engine.sessions.lock().await[agent_id].exit_rx.clone();
            let code =
                tokio::time::timeout(Duration::from_secs(10), exit.wait_for(Option::is_some))
                    .await
                    .expect("terminal shim exited before rewriting the command file")
                    .expect("terminal shim reported its exit code");
            assert_eq!(*code, Some(0));
        }

        let (temp, bin) = fixture();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project.join("codex.cmd"),
            "@echo 0.0.1 > project-shim-ran.txt\r\n",
        )
        .unwrap();
        let root = project.display().to_string();
        let engine = Engine::with_project_registry(temp.path().join("projects.json")).unwrap();
        let mut env = probe_env(&bin);
        let path = std::env::join_paths([Path::new(""), Path::new("."), &bin]).unwrap();
        env.iter_mut().find(|(key, _)| key == "PATH").unwrap().1 =
            path.to_string_lossy().into_owned();
        env.push((
            PID_FILE.into(),
            temp.path().join("codex-probe.pid").display().to_string(),
        ));
        engine.login_env.set(env.clone()).unwrap();

        let initialized = engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        assert!(
            matches!(initialized, Response::InitResult { .. }),
            "{initialized:?}"
        );
        // Older projects or configs saved from the sample can spell out defaults.
        std::fs::write(
            project.join(".pu/config.yaml"),
            "agents:\n  codex:\n    name: Codex\n    command: codex\n",
        )
        .unwrap();
        let cfg = pu_core::config::load_config_strict(&project).unwrap();
        let agent = &cfg.agents["codex"];
        assert_eq!(agent.project_command.as_deref(), Some("codex"));
        let missing = engine.reported_health("codex", agent, &root).await;
        assert!(!missing.installed, "{missing:?}");
        assert_eq!(
            missing.chat_fallback_reason.as_deref(),
            Some("agent program not found")
        );

        let shim = bin.join("codex.cmd");
        let spawn_default = || {
            engine.handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": root, "agent": "codex", "root": true,
                    "prompt": "",
                }))
                .unwrap(),
            )
        };
        std::fs::write(
            &shim,
            concat!(
                "@echo off\r\n",
                "if \"%~1\"==\"--version\" (echo 0.1.2& exit /b 0)\r\n",
                "if \"%~1\"==\"app-server\" (echo error: unrecognized subcommand 'app-server'& exit /b 1)\r\n",
                "exit /b 0\r\n",
            ),
        )
        .unwrap();
        let old = engine.reported_health("codex", agent, &root).await;
        assert_eq!(old.version.as_deref(), Some("0.1.2"));
        assert_eq!(
            old.chat_fallback_reason.as_deref(),
            Some("Codex app-server is unsupported (exit 1)")
        );
        let result = spawn_default().await;
        let Response::SpawnResult { agent_id, .. } = result else {
            panic!("{result:?}")
        };
        let manifest = pu_core::manifest::read_manifest(&project).unwrap();
        assert!(
            manifest
                .all_agents()
                .iter()
                .any(|agent| agent.id == agent_id && agent.mode == AgentMode::Terminal)
        );
        wait_for_shim_exit(&engine, &agent_id).await;

        std::fs::write(
            &shim,
            concat!(
                "@echo off\r\n",
                "if \"%~1\"==\"--version\" (echo 9.8.7& exit /b 0)\r\n",
                "if not \"%~1\"==\"app-server\" exit /b 0\r\n",
                "\"%PU_TEST_CHAT_PROBE_EXE%\" --exact engine::chat::windows_probe_tests::observe_console --nocapture\r\n",
            ),
        ).unwrap();
        let report = engine
            .handle_request(Request::AgentHealth {
                project_root: root.clone(),
            })
            .await;
        let Response::AgentHealthReport { agents, .. } = report else {
            panic!("{report:?}")
        };
        let slow = agents.iter().find(|agent| agent.agent == "codex").unwrap();
        assert_eq!(slow.chat, ChatSupport::Unknown);
        assert_eq!(slow.version.as_deref(), Some("9.8.7"));
        assert_eq!(
            slow.chat_fallback_reason.as_deref(),
            Some("Codex app-server --help timed out after 5s"),
        );
        assert!(temp.path().join("codex-probe.pid").exists());
        let result = spawn_default().await;
        let Response::SpawnResult { agent_id, .. } = result else {
            panic!("{result:?}")
        };
        let manifest = pu_core::manifest::read_manifest(&project).unwrap();
        assert!(
            manifest
                .all_agents()
                .iter()
                .any(|agent| agent.id == agent_id && agent.mode == AgentMode::Terminal)
        );
        wait_for_shim_exit(&engine, &agent_id).await;

        std::fs::write(
            &shim,
            concat!(
                "@echo off\r\n",
                "if \"%~1\"==\"--version\" echo codex-cli 9.8.7\r\n",
                "if \"%~1\"==\"login\" echo Logged in using ChatGPT\r\n",
                "exit /b 0\r\n",
            ),
        )
        .unwrap();
        // v0.12.0 probed the bare name directly. The catalog saw the shim,
        // but Rust's executable lookup can't find a bare .cmd this way.
        let legacy = tokio::process::Command::from(pu_core::process::command("codex"))
            .arg("--version")
            .current_dir(&root)
            .env_clear()
            .envs(env)
            .output()
            .await;
        assert!(legacy.is_err(), "{legacy:?}");
        assert_eq!(
            super::super::spawn::resolve_spawn_mode(None, None, false, ChatSupport::Unknown),
            Some(AgentMode::Terminal)
        );

        let result = spawn_default().await;
        let Response::SpawnResult { agent_id, .. } = result else {
            panic!("{result:?}")
        };
        let manifest = pu_core::manifest::read_manifest(&project).unwrap();
        assert!(
            manifest
                .all_agents()
                .iter()
                .any(|agent| agent.id == agent_id && agent.mode == AgentMode::Chat)
        );
        let healthy = engine.reported_health("codex", agent, &root).await;
        assert_eq!(healthy.version.as_deref(), Some("9.8.7"));
        assert_eq!(healthy.signed_in, Some(true));
        assert_eq!(healthy.chat, ChatSupport::Supported);
        assert!(healthy.chat_fallback_reason.is_none());
        assert!(!project.join("project-shim-ran.txt").exists());
    }

    #[tokio::test]
    async fn given_npm_shims_should_report_health_and_default_to_chat() {
        use pu_core::protocol::ChatSupport;
        use pu_core::types::AgentMode;

        let (temp, bin) = fixture();
        for (name, auth, message) in [
            ("claude", "auth", r#"{"loggedIn":true}"#),
            ("codex", "login", "Logged in using ChatGPT"),
            ("opencode", "unused", "unused"),
        ] {
            let shim = format!(
                "@echo off\r\nif not defined PU_SHIM_ENV exit /b 11\r\nif \"%~1\"==\"--version\" echo {name} 9.8.7\r\nif \"%~1\"==\"--help\" echo stream-json\r\nif \"%~1\"==\"{auth}\" echo {message}\r\nexit /b 0\r\n",
            );
            std::fs::write(bin.join(format!("{name}.cmd")), shim).unwrap();
        }
        let engine = Engine::with_project_registry(temp.path().join("projects.json")).unwrap();
        let mut env = probe_env(&bin);
        env.push(("PU_SHIM_ENV".into(), "yes".into()));
        engine.login_env.set(env).unwrap();
        let root = temp.path().to_str().unwrap();
        for (name, signed_in) in [
            ("claude", Some(true)),
            ("codex", Some(true)),
            ("opencode", None),
        ] {
            let cfg = pu_core::types::default_agents().shift_remove(name).unwrap();
            let health = engine.reported_health(name, &cfg, root).await;
            assert!(health.installed, "{name}: {health:?}");
            assert_eq!(health.version.as_deref(), Some("9.8.7"));
            assert_eq!(health.signed_in, signed_in);
            assert_eq!(health.chat, ChatSupport::Supported);
            assert_eq!(
                super::super::spawn::resolve_spawn_mode(None, None, false, health.chat),
                Some(AgentMode::Chat)
            );

            let mut cfg = cfg;
            cfg.command = format!("\"{}\"", bin.join(format!("{name}.cmd")).display());
            let health = engine.reported_health(name, &cfg, root).await;
            assert_eq!(health.version.as_deref(), Some("9.8.7"));
            assert_eq!(health.signed_in, signed_in);
        }
    }
}

/// What a submission's fingerprint names as its sender: the agent, or for a
/// peer its computer, so the same request from two of them is two submissions.
fn sender_fingerprint_key(principal: &Principal) -> Option<String> {
    match principal {
        Principal::Local | Principal::Terminal(_) => None,
        Principal::Agent(agent) => Some(agent.agent_id.clone()),
        Principal::Peer(peer) => Some(format!("{}/-", peer.member_id())),
    }
}

/// Whether a steer of `principal` may go into `chat` as one: only the person
/// cuts off a turn.
fn may_steer(chat: &ChatSession, principal: &Principal) -> bool {
    !chat.steer_cuts_off() || principal.may_cut_off_to_steer()
}

/// Sending a message that waits already, from where an agent could be asking.
fn not_theirs_to_cut_off() -> Response {
    Response::error(
        crate::roles::PERSON_ONLY,
        "sending it now would cut off what Claude is doing, which only the person may do: it goes by itself, as soon as Claude can take it",
    )
}

/// The agent or the computer (P3 ruling 11) a message is from; `None` for the
/// person here, who may be at the app or a terminal.
pub(super) async fn proven_sender(principal: &Principal) -> Option<pu_core::conversation::Sender> {
    use pu_core::conversation::{Sender, SenderSource};
    match principal {
        Principal::Local | Principal::Terminal(_) => None,
        Principal::Peer(peer) => Some(peer_sender(peer.member_id())),
        Principal::Agent(agent) => {
            // Its own project, which need not be the chat's.
            let (root, id) = (agent.project_root.clone(), agent.agent_id.clone());
            let found =
                tokio::task::spawn_blocking(move || managed_agent_sender(Path::new(&root), &id));
            let sender = found.await.ok().flatten();
            Some(sender.unwrap_or_else(|| Sender::from_source(SenderSource::UnresolvedAgent)))
        }
    }
}

/// The sender of a message from another computer (P3 rulings 11 and 12.1):
/// the computer, from the session certificate, and nothing it could only
/// claim.
pub(super) fn peer_sender(member: &str) -> pu_core::conversation::Sender {
    pu_core::conversation::Sender {
        machine: Some(member.to_string()),
        ..pu_core::conversation::Sender::from_source(pu_core::conversation::SenderSource::MeshPeer)
    }
}

#[cfg(test)]
mod peer_sender_tests {
    use super::*;

    #[test]
    fn given_a_peer_should_name_only_its_computer() {
        assert_eq!(
            serde_json::to_value(peer_sender("m-mini")).unwrap(),
            serde_json::json!({"source": "mesh_peer", "machine": "m-mini"})
        );
    }

    #[test]
    fn given_the_same_request_from_two_senders_should_fingerprint_apart() {
        use crate::test_helpers::{agent_caller, unchecked_peer};
        let senders = [
            Principal::Local,
            unchecked_peer("m-a"),
            unchecked_peer("m-b"),
            agent_caller("ag-1", "/p"),
            agent_caller("ag-2", "/p"),
        ];
        let keys: std::collections::HashSet<_> =
            senders.iter().map(sender_fingerprint_key).collect();
        assert_eq!(keys.len(), senders.len());
    }
}

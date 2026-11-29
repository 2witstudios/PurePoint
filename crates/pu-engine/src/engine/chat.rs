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

use pu_core::conversation::{Decision, DriverKind, PermissionMode, Snapshot, TurnStatus};
use pu_core::protocol::Response;
use pu_core::signals::{
    AttentionActionability, AttentionKind, ObservationState, OutcomeKind, PendingAttention,
    SIGNAL_SCHEMA_VERSION, SignalActivity, SignalConfidence, SignalEvidence, SignalIdentity,
    SignalObservation, SignalOutcome, SignalSnapshot,
};
use pu_core::types::{AgentConfig, AgentEntry, AgentLocation};
use pu_core::{config, paths};

use super::Engine;
use crate::chat::{ChatError, ChatSession, Launch, Update};

/// Status reports carry a lease; this is how long one stays current.
const SIGNAL_LEASE_MS: i64 = 30_000;

fn chat_error(e: ChatError) -> Response {
    let code = match &e {
        ChatError::Spawn(_) => "SPAWN_FAILED",
        ChatError::NotRunning => "INVALID_STATE",
        ChatError::Driver(pu_core::conversation::DriverError::UnknownRequest(_)) => "NOT_FOUND",
        ChatError::Driver(_) => "INVALID_ARGUMENT",
    };
    Response::Error {
        code: code.into(),
        message: e.to_string(),
    }
}

fn not_chat(agent_id: &str) -> Response {
    Response::Error {
        code: "NOT_A_CHAT".into(),
        message: format!(
            "agent {agent_id} runs in a terminal; use attach, send and read for terminal agents"
        ),
    }
}

/// The reply to a terminal-only request aimed at a chat agent.
pub(super) fn not_a_terminal(agent_id: &str) -> Response {
    Response::Error {
        code: "NOT_A_TERMINAL".into(),
        message: format!(
            "agent {agent_id} is a chat agent and has no terminal; use `pu read` and `pu send`"
        ),
    }
}

impl Engine {
    fn chat_store(project_root: &Path, agent_id: &str) -> PathBuf {
        paths::pu_dir(project_root)
            .join("conversations")
            .join(format!("{agent_id}.json"))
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
        in_worktree: bool,
        extra_args: &[String],
    ) -> Result<Launch, Response> {
        let agent_type = entry.agent_type.as_str();
        let kind = Self::chat_driver(agent_cfg, agent_type)?;
        let (command, mut args) = Self::parse_agent_command(agent_cfg, agent_type)?;
        // An agent's own command needs the args that put it in protocol mode;
        // a command the user wrote for a custom agent already has them.
        if agent_cfg.driver.is_none() || args.is_empty() {
            for arg in DriverKind::default_protocol_args(agent_type) {
                if !args.iter().any(|a| a == arg) {
                    args.push((*arg).to_owned());
                }
            }
        }
        // Claude's structured mode takes the same flags as its terminal UI,
        // so the user's configured launch args (model, permissions) carry over.
        // Codex and ACP servers take different flags and get none of them.
        if kind == DriverKind::Claude {
            let launch_args = Self::spawn_launch_args(agent_type, agent_cfg, entry.bare_launch);
            Self::append_launch_args(&mut args, launch_args);
        }
        args.extend(extra_args.iter().cloned());

        let mut env = self.agent_env().await;
        env.push(("PU_AGENT_ID".into(), entry.id.clone()));
        env.push(("PU_PROJECT_ROOT".into(), project_root.to_owned()));
        crate::build_cache::apply_cargo_target_env(&mut env, in_worktree.then(|| Path::new(cwd)));
        crate::signals::strip_inherited(&mut env);
        Ok(Launch {
            kind,
            command,
            args,
            cwd: cwd.to_owned(),
            env,
            env_remove: vec!["CLAUDECODE".into()],
            permission: PermissionMode::AgentDefault,
            model: None,
            session_id: entry.session_id.clone(),
        })
    }

    fn status_notifier(&self, project_root: &str) -> Arc<dyn Fn() + Send + Sync> {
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

    /// Register a new chat agent's session. Nothing is started until the
    /// first message.
    pub(super) fn open_chat(
        &self,
        project_root: &str,
        agent_id: &str,
        launch: Launch,
        stored: Option<Snapshot>,
    ) -> Arc<ChatSession> {
        // Checked and inserted under one lock: two requests that both find no
        // session must end up sharing one.
        let (session, first) = {
            let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = chats.get(agent_id) {
                return existing.clone();
            }
            let session = ChatSession::new(
                agent_id,
                project_root,
                launch,
                stored,
                Some(Self::chat_store(Path::new(project_root), agent_id)),
                self.status_notifier(project_root),
            );
            chats.insert(agent_id.to_owned(), session.clone());
            (session, !self.chat_heartbeat.swap(true, Ordering::SeqCst))
        };
        if first {
            self.start_chat_heartbeat();
        }
        session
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

    fn live_chat(&self, agent_id: &str) -> Option<Arc<ChatSession>> {
        self.chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned()
    }

    /// Find a chat agent's manifest entry in any registered project.
    async fn find_chat_entry(&self, agent_id: &str) -> Option<(String, AgentEntry, String, bool)> {
        let roots = self.registered_projects();
        let agent_id = agent_id.to_owned();
        tokio::task::spawn_blocking(move || {
            roots.into_iter().find_map(|root| {
                let manifest = pu_core::manifest::read_manifest(Path::new(&root)).ok()?;
                match manifest.find_agent(&agent_id)? {
                    AgentLocation::Root(agent) => {
                        Some((root.clone(), agent.clone(), root.clone(), false))
                    }
                    AgentLocation::Worktree { worktree, agent } => {
                        Some((root.clone(), agent.clone(), worktree.path.clone(), true))
                    }
                }
            })
        })
        .await
        .ok()
        .flatten()
    }

    /// The session for a chat agent, rebuilt from the manifest and the stored
    /// conversation if this daemon has not loaded it yet.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn chat(&self, agent_id: &str) -> Result<Arc<ChatSession>, Response> {
        if let Some(session) = self.live_chat(agent_id) {
            return Ok(session);
        }
        let Some((project_root, entry, cwd, in_worktree)) = self.find_chat_entry(agent_id).await
        else {
            return Err(Self::agent_not_found(agent_id));
        };
        if !entry.mode.is_chat() {
            return Err(not_chat(agent_id));
        }
        let cfg =
            config::load_config_strict(Path::new(&project_root)).map_err(|e| Response::Error {
                code: "CONFIG_ERROR".into(),
                message: format!("failed to load config: {e}"),
            })?;
        let agent_cfg =
            config::resolve_agent(&cfg, &entry.agent_type).ok_or_else(|| Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: format!("unknown agent type: {}", entry.agent_type),
            })?;
        let launch = self
            .chat_launch(&project_root, agent_cfg, &entry, &cwd, in_worktree, &[])
            .await?;
        let store = Self::chat_store(Path::new(&project_root), agent_id);
        let stored = tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(store).ok()?;
            serde_json::from_slice::<Snapshot>(&bytes).ok()
        })
        .await
        .ok()
        .flatten();
        // Another request may have loaded it while this one read the disk.
        if let Some(session) = self.live_chat(agent_id) {
            return Ok(session);
        }
        Ok(self.open_chat(&project_root, agent_id, launch, stored))
    }

    /// Stop chat agents' processes, keeping their conversations.
    pub(super) async fn stop_chats(&self, agent_ids: &[String]) {
        let sessions: Vec<Arc<ChatSession>> = agent_ids
            .iter()
            .filter_map(|id| self.live_chat(id))
            .collect();
        for session in sessions {
            session.stop().await;
        }
    }

    /// Stop and forget chat agents, deleting their stored conversations.
    pub(super) async fn remove_chats(&self, project_root: &str, agent_ids: &[String]) {
        let sessions: Vec<Arc<ChatSession>> = {
            let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
            agent_ids.iter().filter_map(|id| chats.remove(id)).collect()
        };
        for session in sessions {
            // Forgotten first, so nothing the stop saves can outlive the kill.
            session.forget();
            session.stop().await;
        }
        // Also covers an agent this daemon never loaded a session for.
        let stores: Vec<PathBuf> = agent_ids
            .iter()
            .map(|id| Self::chat_store(Path::new(project_root), id))
            .collect();
        tokio::task::spawn_blocking(move || {
            for store in stores {
                let _ = std::fs::remove_file(store);
            }
        })
        .await
        .ok();
    }

    /// Stop every chat agent's process. Used at daemon shutdown.
    pub async fn stop_all_chats(&self) {
        let sessions: Vec<Arc<ChatSession>> = self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let mut stops = tokio::task::JoinSet::new();
        for session in sessions {
            stops.spawn(async move { session.stop().await });
        }
        while stops.join_next().await.is_some() {}
    }

    /// A chat agent's turn state as a signal snapshot, so every client that
    /// shows working, waiting and finished for terminal agents shows the same
    /// for chat agents with no changes. These facts come from the session the
    /// daemon owns, so they are authoritative.
    pub(super) fn chat_signal(&self, agent_id: &str) -> Option<SignalSnapshot> {
        let session = self.live_chat(agent_id)?;
        let summary = session.summary();
        let now = chrono::Utc::now().timestamp_millis();
        let event_id = format!("chat-{}", summary.revision);
        Some(SignalSnapshot {
            schema_version: SIGNAL_SCHEMA_VERSION,
            identity: SignalIdentity {
                agent_id: agent_id.to_owned(),
                worktree_id: None,
                launch_id: "chat".into(),
                generation: 0,
                native_session_id: summary.native_session_id.clone().unwrap_or_default(),
            },
            activity: if summary.running {
                SignalActivity::Working
            } else {
                SignalActivity::Idle
            },
            pending_attention: summary
                .requests
                .iter()
                .map(|(id, question)| PendingAttention {
                    request_id: id.clone(),
                    kind: if *question {
                        AttentionKind::Question
                    } else {
                        AttentionKind::Permission
                    },
                    event_id: event_id.clone(),
                    turn_id: summary.turn_id.clone(),
                    confidence: SignalConfidence::Authoritative,
                    actionability: AttentionActionability::default(),
                })
                .collect(),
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

    pub(super) async fn handle_conversation_get(&self, agent_id: &str) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => Response::Conversation {
                snapshot: Box::new(session.snapshot().await),
            },
            Err(e) => e,
        }
    }

    /// The snapshot and update stream for the IPC server's conversation stream.
    #[allow(clippy::result_large_err)]
    pub async fn subscribe_conversation(
        &self,
        agent_id: &str,
    ) -> Result<(Snapshot, tokio::sync::broadcast::Receiver<Update>), Response> {
        Ok(self.chat(agent_id).await?.subscribe().await)
    }

    pub(super) async fn handle_conversation_send(&self, agent_id: &str, text: &str) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(e) => return e,
        };
        self.wake_chat(&session).await;
        match session.send(text).await {
            Ok(turn_id) => Response::ConversationSent {
                agent_id: agent_id.to_owned(),
                turn_id,
            },
            Err(e) => chat_error(e),
        }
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
            Ok(session) => match session.interrupt().await {
                Ok(()) => Response::Ok,
                Err(e) => chat_error(e),
            },
            Err(e) => e,
        }
    }

    pub(super) async fn handle_conversation_respond(
        &self,
        agent_id: &str,
        request_id: &str,
        decision: &Decision,
    ) -> Response {
        match self.chat(agent_id).await {
            Ok(session) => match session.respond(request_id, decision).await {
                Ok(()) => Response::Ok,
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
                    _ => Runtime::Acp,
                },
                session_id: snapshot.thread.native_session_id.unwrap_or_default(),
                source_kind: SourceKind::Transcript,
                page,
            }),
            Err(e) => Response::Error {
                code: "READ_FAILED".into(),
                message: e.to_string(),
            },
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use pu_core::conversation::{Decision, ItemBody, Snapshot, TurnStatus};
    use pu_core::protocol::{KillTarget, Request, Response, SuspendTarget};
    use pu_core::signals::{AttentionKind, OutcomeKind, SignalActivity};
    use pu_core::types::AgentMode;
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

    async fn spawn(engine: &Engine, pr: &str, prompt: &str, mode: Option<AgentMode>) -> Response {
        engine
            .handle_request(Request::Spawn {
                mode,
                project_root: pr.into(),
                prompt: prompt.into(),
                agent: "fake".into(),
                name: None,
                base: None,
                root: true,
                worktree: None,
                command: None,
                no_auto: false,
                extra_args: vec![],
                plan_mode: false,
                no_trigger: false,
                trigger: None,
                placement: None,
            })
            .await
    }

    async fn spawned(engine: &Engine, pr: &str, prompt: &str) -> String {
        match spawn(engine, pr, prompt, None).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        }
    }

    async fn conversation(engine: &Engine, agent_id: &str) -> Snapshot {
        match engine
            .handle_request(Request::ConversationGet {
                agent_id: agent_id.into(),
            })
            .await
        {
            Response::Conversation { snapshot } => *snapshot,
            other => panic!("expected Conversation, got {other:?}"),
        }
    }

    async fn until(engine: &Engine, agent_id: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let snapshot = conversation(engine, agent_id).await;
                if done(&snapshot) {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("conversation reached the expected state")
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
        assert_eq!(signal.activity, SignalActivity::Working);
        assert_eq!(signal.pending_attention.len(), 1);
        assert_eq!(signal.pending_attention[0].kind, AttentionKind::Permission);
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
            ItemBody::UserMessage { text } if text == "list the files"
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
        until(&engine, &agent_id, finished).await;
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
                agent_id: agent_id.clone(),
                text: "again".into(),
            })
            .await;

        // then
        assert!(
            matches!(response, Response::ConversationSent { .. }),
            "{response:?}"
        );
        assert!(!status(&engine, &pr, &agent_id).await.suspended);
        let s = conversation(&engine, &agent_id).await;
        assert_eq!(s.items.len(), 4, "the earlier turn is still there");
    }

    #[tokio::test]
    async fn given_a_killed_chat_agent_should_forget_its_conversation() {
        // given
        let (engine, pr, tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;
        let store = tmp
            .path()
            .join("project/.pu/conversations")
            .join(format!("{agent_id}.json"));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !store.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("conversation saved");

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
        let response = engine
            .handle_request(Request::ConversationGet {
                agent_id: agent_id.clone(),
            })
            .await;
        assert!(matches!(response, Response::Error { .. }), "{response:?}");
    }

    #[tokio::test]
    async fn given_a_new_daemon_should_reopen_a_chat_agent_from_the_project() {
        // given
        let (engine, pr, tmp) = project().await;
        let agent_id = spawned(&engine, &pr, "list the files").await;
        allow(&engine, &agent_id).await;
        until(&engine, &agent_id, finished).await;
        let store = tmp
            .path()
            .join("project/.pu/conversations")
            .join(format!("{agent_id}.json"));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let saved = std::fs::read(&store)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Snapshot>(&b).ok());
                if saved.as_ref().is_some_and(finished) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("finished conversation saved");
        engine.stop_all_chats().await;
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
    async fn given_an_agent_with_no_chat_driver_should_refuse_to_spawn_as_chat() {
        // given
        let (engine, pr, _tmp) = project().await;

        // when
        let response = engine
            .handle_request(Request::Spawn {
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
                no_trigger: false,
                trigger: None,
                placement: None,
            })
            .await;

        // then
        assert!(
            matches!(&response, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
            "{response:?}"
        );
    }
}

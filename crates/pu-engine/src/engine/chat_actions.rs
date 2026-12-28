//! `conversation_action`: actions and queries on a chat agent's session.
//!
//! An action goes, in order, to:
//! 1. the engine itself for `open_session` (a new chat agent bound to an
//!    existing native session);
//! 2. an [`ActionRoute`] registered for the agent type, for actions the
//!    driver cannot reach (an agent's server API, its on-disk session list);
//! 3. the driver, through [`ChatSession::action`].
//!
//! Every path is bounded by [`ACTION_TIMEOUT`]. An answer that asks for a new
//! agent ([`ActionReply::Spawn`]: fork, open) is carried out here: a chat agent
//! of the same type in the same place, opened from that native session.

use crate::principal::{AgentCaller, Launcher};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use pu_core::conversation::{
    ActionReply, ActionResult, Capabilities, ConversationAction, NativeSession, SessionOrigin,
};
use pu_core::naming;
use pu_core::protocol::Response;
use pu_core::types::Naming;

use super::Engine;
use super::chat::chat_error;
use crate::chat::{ACTION_TIMEOUT, ChatError, ChatSession};

/// How long opening a past session waits to learn its title. Its picker
/// listed the sessions a moment ago, so this is normally instant.
const LIST_FOR_NAME: Duration = Duration::from_secs(3);

/// What a route's answer resolves to.
pub type ActionFuture = Pin<Box<dyn Future<Output = Result<ActionReply, ChatError>> + Send>>;

/// Where a chat agent runs, for a route serving an action on it.
#[derive(Clone)]
pub struct ActionContext {
    pub agent_id: String,
    pub agent_type: String,
    pub project_root: String,
    /// The agent's working directory (its worktree, or the project root).
    pub cwd: String,
    /// The agent's own session ID, once it has one.
    pub native_session_id: Option<String>,
    pub session: Arc<ChatSession>,
}

/// Serves some actions for one agent type outside the driver. Registered with
/// [`Engine::register_action_route`].
pub trait ActionRoute: Send + Sync {
    /// Whether this route serves `action`. The first route that does gets it.
    fn handles(&self, action: &ConversationAction) -> bool;
    /// What this route adds to every chat of its agent type.
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn run(&self, context: ActionContext, action: ConversationAction) -> ActionFuture;
    /// How long the engine waits for this route's reply to `action`, when
    /// not [`ACTION_TIMEOUT`]: a route whose work legitimately takes longer
    /// says so, rather than answering `TIMEOUT` while the work finishes.
    fn timeout(&self, _action: &ConversationAction) -> Option<Duration> {
        None
    }
    /// Called once when a chat of this agent type opens (spawned or
    /// restored), for a route that follows the session itself.
    fn attach(&self, _context: ActionContext) {}
    /// What the route runs beside the chats of `project_root`, for
    /// `agent_health`.
    fn health<'a>(
        &'a self,
        _project_root: &'a str,
    ) -> Pin<Box<dyn Future<Output = Vec<pu_core::protocol::CompanionHealth>> + Send + 'a>> {
        Box::pin(async { Vec::new() })
    }
    /// Stop whatever the route runs (daemon shutdown).
    fn shutdown(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

/// Routes by agent type.
pub(crate) type ActionRoutes = HashMap<String, Vec<Arc<dyn ActionRoute>>>;

impl Engine {
    /// What a review of the agent's folder can target, read from its git
    /// (`conversation_review_sources`), for clients with no git of their own.
    pub(super) async fn handle_conversation_review_sources(&self, agent_id: &str) -> Response {
        let Some((project_root, _, cwd, worktree_id)) = self.find_chat_entry(agent_id).await else {
            return Self::agent_not_found(agent_id);
        };
        let base = match &worktree_id {
            Some(id) => self
                .read_manifest_async(&project_root)
                .await
                .ok()
                .and_then(|manifest| manifest.worktrees.get(id).cloned())
                .and_then(|worktree| worktree.base_branch),
            None => None,
        };
        match crate::git::review_sources(Path::new(&cwd), base.as_deref()).await {
            Ok(sources) => Response::ConversationReviewSources {
                agent_id: agent_id.to_owned(),
                sources,
            },
            Err(e) => Response::Error {
                code: "IO_ERROR".into(),
                message: format!("could not read the agent's git: {e}"),
                detail: None,
            },
        }
    }

    /// Serve actions for every chat of `agent_type` with `route`, ahead of the driver.
    pub fn register_action_route(&self, agent_type: &str, route: Arc<dyn ActionRoute>) {
        self.action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(agent_type.to_owned())
            .or_default()
            .push(route);
    }

    /// Let every route for `agent_type` follow a chat that just opened.
    pub(super) async fn attach_routes(
        &self,
        agent_type: &str,
        project_root: &str,
        cwd: &str,
        session: &Arc<ChatSession>,
    ) {
        let routes = self
            .action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_type)
            .cloned()
            .unwrap_or_default();
        if routes.is_empty() {
            return;
        }
        let context = ActionContext {
            agent_id: session.agent_id.clone(),
            agent_type: agent_type.to_owned(),
            project_root: project_root.to_owned(),
            cwd: cwd.to_owned(),
            native_session_id: session.native_session_id().await,
            session: session.clone(),
        };
        for route in routes {
            route.attach(context.clone());
        }
    }

    /// What every registered route runs beside the project's chats.
    pub(super) async fn route_health(
        &self,
        project_root: &str,
    ) -> Vec<pu_core::protocol::CompanionHealth> {
        let routes: Vec<Arc<dyn ActionRoute>> = self
            .action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
            .cloned()
            .collect();
        let mut all = Vec::new();
        for route in routes {
            all.extend(route.health(project_root).await);
        }
        all
    }

    /// Stop what every registered route runs.
    pub(super) async fn shutdown_routes(&self) {
        let routes: Vec<Arc<dyn ActionRoute>> = self
            .action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
            .cloned()
            .collect();
        for route in routes {
            route.shutdown().await;
        }
    }

    /// What the registered routes add to a chat of `agent_type`.
    pub(super) fn route_capabilities(&self, agent_type: &str) -> Capabilities {
        self.action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_type)
            .map(|routes| {
                routes.iter().fold(Capabilities::default(), |all, route| {
                    all.union(route.capabilities())
                })
            })
            .unwrap_or_default()
    }

    fn action_route(
        &self,
        agent_type: &str,
        action: &ConversationAction,
    ) -> Option<Arc<dyn ActionRoute>> {
        self.action_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_type)?
            .iter()
            .find(|route| route.handles(action))
            .cloned()
    }

    pub(super) async fn handle_conversation_action(
        &self,
        agent_id: &str,
        action: ConversationAction,
        launched_by: Launcher,
    ) -> Response {
        let within = match self.find_chat_entry(agent_id).await {
            Some((_, entry, _, _)) => self
                .action_route(&entry.agent_type, &action)
                .and_then(|route| route.timeout(&action))
                .unwrap_or(ACTION_TIMEOUT),
            None => ACTION_TIMEOUT,
        };
        self.conversation_action_within(agent_id, action, within, launched_by)
            .await
    }

    pub(super) async fn conversation_action_within(
        &self,
        agent_id: &str,
        action: ConversationAction,
        within: Duration,
        launched_by: Launcher,
    ) -> Response {
        let session = match self.chat(agent_id).await {
            Ok(session) => session,
            Err(error) => return error,
        };
        let Some((project_root, entry, cwd, _)) = self.find_chat_entry(agent_id).await else {
            return Self::agent_not_found(agent_id);
        };
        // Approving a plan changes the mode.
        if matches!(action, ConversationAction::ImplementPlan { .. })
            && let Some(refusal) = super::chat::keeps_its_mode(&session)
        {
            return refusal;
        }
        let capabilities = session.snapshot().await.capabilities;
        // Whether an agent lists sessions is known only once it has started;
        // the listing itself starts it and refuses if it cannot.
        if !capabilities.allows(&action) && action != ConversationAction::ListSessions {
            return chat_error(ChatError::Unsupported(action.name()));
        }
        let reply = match &action {
            // The ID becomes the new agent's native session, and so an
            // argument on its command line (`claude --resume <id>`).
            ConversationAction::OpenSession { session_id }
                if !crate::read_source::valid_session_id(session_id) =>
            {
                return Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: format!("not a session ID: {session_id:?}"),
                    detail: None,
                };
            }
            ConversationAction::OpenSession { session_id } => {
                Ok(ActionReply::Spawn(SessionOrigin::Open {
                    session_id: session_id.clone(),
                }))
            }
            _ => match self.action_route(&entry.agent_type, &action) {
                Some(route) => {
                    let name = action.name();
                    let context = ActionContext {
                        agent_id: agent_id.to_owned(),
                        agent_type: entry.agent_type.clone(),
                        project_root: project_root.clone(),
                        cwd: cwd.clone(),
                        native_session_id: session.native_session_id().await,
                        session: session.clone(),
                    };
                    // The route runs to the end in its own task: undo and redo
                    // change the agent's session and then the transcript, and
                    // cutting them off between the two would leave them apart.
                    // Only the reply gives up.
                    let run = tokio::spawn(route.run(context, action));
                    match tokio::time::timeout(within, run).await {
                        Ok(Ok(reply)) => reply,
                        Ok(Err(_)) => Err(ChatError::ActionFailed(format!("{name} stopped"))),
                        Err(_) => Err(ChatError::Timeout(name, within.as_secs())),
                    }
                }
                // The listing `/resume` uses: Claude's from disk, the
                // others' through `Driver::list_sessions`.
                None if action == ConversationAction::ListSessions => {
                    let name = action.name();
                    match tokio::time::timeout(within, session.list_native_sessions()).await {
                        Ok(listed) => {
                            listed.map(|sessions| ActionResult::Sessions { sessions }.into())
                        }
                        Err(_) => Err(ChatError::Timeout(name, within.as_secs())),
                    }
                }
                None => session.action(&action, within).await,
            },
        };
        match reply {
            Ok(ActionReply::Result(result)) => Response::ConversationActionResult {
                agent_id: agent_id.to_owned(),
                result,
            },
            Ok(ActionReply::Spawn(origin)) => {
                match self.spawn_sibling(agent_id, origin, launched_by).await {
                    Ok(spawned) => Response::ConversationActionResult {
                        agent_id: agent_id.to_owned(),
                        result: ActionResult::Spawned { agent_id: spawned },
                    },
                    Err(error) => error,
                }
            }
            Err(error) => chat_error(error),
        }
    }

    /// A new chat agent of `agent_id`'s type, in the same place, opened from
    /// `origin`. It is launched for another computer when the caller is one
    /// (`remote`) or `agent_id` was. Returns its ID.
    #[allow(clippy::result_large_err)]
    pub(super) async fn spawn_sibling(
        &self,
        agent_id: &str,
        origin: SessionOrigin,
        launched_by: Launcher,
    ) -> Result<String, Response> {
        let Some((project_root, entry, cwd, worktree_id)) = self.find_chat_entry(agent_id).await
        else {
            return Err(Self::agent_not_found(agent_id));
        };
        // What it was made from may do, as far as whoever asks may too.
        let own = self
            .roles
            .of(agent_id, entry.role.as_deref(), &entry.started_by)
            .map_err(|refused| *refused)?;
        let cfg = pu_core::config::load_config_strict(Path::new(&project_root)).map_err(|e| {
            Response::Error {
                code: "CONFIG_ERROR".into(),
                message: format!("failed to load config: {e}"),
                detail: None,
            }
        })?;
        let agent_cfg = pu_core::config::resolve_agent(&cfg, &entry.agent_type)
            .cloned()
            .ok_or_else(|| Response::Error {
                code: "INVALID_ARGUMENT".into(),
                message: format!("unknown agent type: {}", entry.agent_type),
                detail: None,
            })?;
        let extra_args = self.read_chat_args(&project_root, agent_id, &entry).await?;
        // Claude takes a session ID chosen up front: the opened session's own,
        // or a new one for a fork.
        let session_id = (entry.agent_type == "claude").then(|| match &origin {
            SessionOrigin::Open { session_id } => session_id.clone(),
            SessionOrigin::Fork { .. } => pu_core::id::session_id(),
        });
        // The new chat asks no less than the one it was made from.
        let current_mode = match self.chat(agent_id).await {
            Ok(chat) => chat.snapshot().await.session.current_mode,
            Err(_) => None,
        };
        let (agent_name, naming) = match &origin {
            // Its parent's placeholder says nothing yet, nor does its own.
            SessionOrigin::Fork { .. } => (
                naming::fork(&entry.name),
                entry.naming.filter(|naming| *naming == Naming::Pending),
            ),
            SessionOrigin::Open { session_id } => {
                match self.session_name(agent_id, session_id).await {
                    Some(name) => (name, None),
                    None => (
                        naming::placeholder(&entry.agent_type),
                        Some(Naming::Pending),
                    ),
                }
            }
        };
        let response = self
            .spawn_chat(super::spawn::ChatSpawn {
                project_root,
                agent_cfg,
                agent_id: pu_core::id::agent_id(),
                agent_name,
                naming,
                agent_type: entry.agent_type.clone(),
                prompt: String::new(),
                cwd,
                worktree_id,
                created_worktree: false,
                base_branch: "HEAD".into(),
                parent_worktree_id: None,
                session_id,
                extra_args,
                plan_mode: false,
                triggers: Vec::new(),
                bare_launch: entry.bare_launch,
                placement: None,
                origin: Some(origin),
                current_mode,
                access: Arc::new(own.within(&launched_by.above())),
                launched_by: Launcher {
                    by: entry.launched_by.and(&launched_by),
                    made_from: Some(Box::new(AgentCaller {
                        agent_id: agent_id.to_owned(),
                        run_id: String::new(),
                        project_root: String::new(),
                        started_by: entry.started_by.clone(),
                        call: None,
                        access: own,
                        by_a_tool: false,
                    })),
                    ..launched_by
                },
            })
            .await;
        match response {
            Response::SpawnResult { agent_id, .. } => Ok(agent_id),
            other => Err(other),
        }
    }

    /// What `agent_id`'s own listing calls one of its past sessions.
    async fn session_name(&self, agent_id: &str, session_id: &str) -> Option<String> {
        let listed = tokio::time::timeout(LIST_FOR_NAME, self.native_sessions(agent_id)).await;
        let sessions = listed.ok()?.ok()?;
        let session = sessions.iter().find(|session| session.id == session_id)?;
        naming::title(&session.label)
    }

    /// The agent's own sessions here, from its route or its driver.
    async fn native_sessions(&self, agent_id: &str) -> Result<Vec<NativeSession>, ChatError> {
        let gone = || ChatError::InvalidState("the agent is gone".into());
        let session = self.chat(agent_id).await.map_err(|_| gone())?;
        let action = ConversationAction::ListSessions;
        let (project_root, entry, cwd, _) =
            self.find_chat_entry(agent_id).await.ok_or_else(gone)?;
        let Some(route) = self.action_route(&entry.agent_type, &action) else {
            return session.list_native_sessions().await;
        };
        let context = ActionContext {
            agent_id: agent_id.to_owned(),
            agent_type: entry.agent_type,
            project_root,
            cwd,
            native_session_id: session.native_session_id().await,
            session,
        };
        match route.run(context, action).await? {
            ActionReply::Result(ActionResult::Sessions { sessions }) => Ok(sessions),
            _ => Err(ChatError::Unsupported("list_sessions")),
        }
    }

    pub(super) fn chat_origin_path(project_root: &Path, agent_id: &str) -> PathBuf {
        Self::chat_args_path(project_root, agent_id).with_extension("origin.json")
    }

    pub(super) async fn save_chat_origin(
        project_root: &Path,
        agent_id: &str,
        origin: &SessionOrigin,
    ) -> std::io::Result<()> {
        let path = Self::chat_origin_path(project_root, agent_id);
        let bytes = serde_json::to_vec(origin).map_err(std::io::Error::other)?;
        tokio::task::spawn_blocking(move || {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            pu_core::private_fs::write_private_file(&path, &bytes)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// How a chat agent was made to open its session, if not fresh.
    pub(super) async fn read_chat_origin(
        project_root: &Path,
        agent_id: &str,
    ) -> Option<SessionOrigin> {
        let bytes = tokio::fs::read(Self::chat_origin_path(project_root, agent_id))
            .await
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pu_core::conversation::{NativeSession, Snapshot};
    use pu_core::protocol::{Request, Response};
    use pu_core::roles::Access;

    use super::*;
    use crate::principal::Principal;

    /// A route that answers `list_sessions` and `stats`, counting its calls.
    struct Sessions {
        calls: Arc<AtomicUsize>,
        hang: bool,
    }

    impl ActionRoute for Sessions {
        fn handles(&self, action: &ConversationAction) -> bool {
            matches!(
                action,
                ConversationAction::ListSessions | ConversationAction::Stats
            )
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list_sessions: true,
                stats: true,
                ..Default::default()
            }
        }
        fn run(&self, context: ActionContext, action: ConversationAction) -> ActionFuture {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let hang = self.hang;
            Box::pin(async move {
                if hang {
                    std::future::pending::<()>().await;
                }
                match action {
                    ConversationAction::ListSessions => Ok(ActionResult::Sessions {
                        sessions: vec![NativeSession {
                            id: "ses_route".into(),
                            cwd: context.cwd,
                            label: "From the route".into(),
                            updated_at_ms: None,
                            created_at_ms: None,
                        }],
                    }
                    .into()),
                    _ => Err(ChatError::ActionFailed("stats are unavailable".into())),
                }
            })
        }
    }

    async fn project() -> (Engine, String, tempfile::TempDir) {
        project_with(crate::chat::FAKE_ACP).await
    }

    async fn project_with(agent: &str) -> (Engine, String, tempfile::TempDir) {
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
        let script = tmp.path().join("agent.sh");
        std::fs::write(&script, agent).unwrap();
        let config = format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        );
        std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
        (engine, pr, tmp)
    }

    async fn spawned(engine: &Engine, pr: &str) -> String {
        match engine
            .handle_request(Request::Spawn {
                prefer_chat: Default::default(),
                mode: None,
                project_root: pr.into(),
                prompt: String::new(),
                agent: "fake".into(),
                // Named, so that no title session starts beside the chat.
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
            .await
        {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        }
    }

    async fn snapshot(engine: &Engine, agent_id: &str) -> Snapshot {
        engine.chat(agent_id).await.unwrap().snapshot().await
    }

    fn code(response: &Response) -> &str {
        match response {
            Response::Error { code, .. } => code,
            _ => "",
        }
    }

    async fn act(engine: &Engine, agent_id: &str, action: ConversationAction) -> Response {
        engine
            .handle_request(Request::ConversationAction {
                agent_id: agent_id.into(),
                action,
            })
            .await
    }

    #[tokio::test]
    async fn given_an_action_the_agent_does_not_offer_should_refuse_it_as_not_supported() {
        // given: the stand-in ACP agent reports no action capabilities
        let (engine, pr, _tmp) = project().await;
        let agent_id = spawned(&engine, &pr).await;

        // when
        let fork = act(
            &engine,
            &agent_id,
            ConversationAction::Fork { at_item_id: None },
        )
        .await;
        let unknown = act(&engine, &agent_id, ConversationAction::Unknown).await;

        // then
        assert_eq!(code(&fork), "NOT_SUPPORTED", "{fork:?}");
        assert_eq!(code(&unknown), "NOT_SUPPORTED", "{unknown:?}");
    }

    #[tokio::test]
    async fn given_a_registered_route_should_serve_its_actions_and_add_its_capabilities() {
        // given
        let (engine, pr, _tmp) = project().await;
        let calls = Arc::new(AtomicUsize::new(0));
        engine.register_action_route(
            "fake",
            Arc::new(Sessions {
                calls: calls.clone(),
                hang: false,
            }),
        );
        let agent_id = spawned(&engine, &pr).await;

        // when
        let listed = act(&engine, &agent_id, ConversationAction::ListSessions).await;
        let stats = act(&engine, &agent_id, ConversationAction::Stats).await;

        // then
        let caps = snapshot(&engine, &agent_id).await.capabilities;
        assert!(caps.list_sessions && caps.stats, "{caps:?}");
        let Response::ConversationActionResult {
            result: ActionResult::Sessions { sessions },
            ..
        } = listed
        else {
            panic!("expected sessions, got {listed:?}");
        };
        assert_eq!(sessions[0].id, "ses_route");
        assert_eq!(code(&stats), "ACTION_FAILED", "{stats:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// A route that never answers, and says how long to wait for it.
    struct Patient(Duration);

    impl ActionRoute for Patient {
        fn handles(&self, action: &ConversationAction) -> bool {
            *action == ConversationAction::Stats
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                stats: true,
                ..Default::default()
            }
        }
        fn timeout(&self, _action: &ConversationAction) -> Option<Duration> {
            Some(self.0)
        }
        fn run(&self, _context: ActionContext, _action: ConversationAction) -> ActionFuture {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn given_a_route_with_its_own_timeout_should_wait_that_long_not_the_default() {
        // given
        let (engine, pr, _tmp) = project().await;
        engine.register_action_route("fake", Arc::new(Patient(Duration::from_millis(200))));
        let agent_id = spawned(&engine, &pr).await;

        // when: the ordinary request path, with no explicit budget
        let started = std::time::Instant::now();
        let response = act(&engine, &agent_id, ConversationAction::Stats).await;

        // then: the route's 200 ms, not the 30 s default
        assert_eq!(code(&response), "TIMEOUT", "{response:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn given_a_route_that_never_answers_should_report_a_timeout_not_hang() {
        // given
        let (engine, pr, _tmp) = project().await;
        engine.register_action_route(
            "fake",
            Arc::new(Sessions {
                calls: Arc::default(),
                hang: true,
            }),
        );
        let agent_id = spawned(&engine, &pr).await;

        // when
        let response = engine
            .conversation_action_within(
                &agent_id,
                ConversationAction::ListSessions,
                Duration::from_millis(50),
                Launcher::default(),
            )
            .await;

        // then
        assert_eq!(code(&response), "TIMEOUT", "{response:?}");
    }

    /// A route that finishes its work after a delay, counting completions.
    struct Slow {
        finished: Arc<AtomicUsize>,
    }

    impl ActionRoute for Slow {
        fn handles(&self, action: &ConversationAction) -> bool {
            matches!(action, ConversationAction::ListSessions)
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list_sessions: true,
                ..Default::default()
            }
        }
        fn run(&self, _context: ActionContext, _action: ConversationAction) -> ActionFuture {
            let finished = self.finished.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                finished.fetch_add(1, Ordering::SeqCst);
                Ok(ActionResult::Ok.into())
            })
        }
    }

    #[tokio::test]
    async fn given_a_route_slower_than_the_timeout_should_still_finish_its_work() {
        // given: a route whose change on the agent's side and transcript
        // update must happen together, or not at all.
        let (engine, pr, _tmp) = project().await;
        let finished = Arc::new(AtomicUsize::new(0));
        engine.register_action_route(
            "fake",
            Arc::new(Slow {
                finished: finished.clone(),
            }),
        );
        let agent_id = spawned(&engine, &pr).await;

        // when: the reply times out first.
        let response = engine
            .conversation_action_within(
                &agent_id,
                ConversationAction::ListSessions,
                Duration::from_millis(20),
                Launcher::default(),
            )
            .await;

        // then: the route is not cut off part way.
        assert_eq!(code(&response), "TIMEOUT", "{response:?}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn given_open_session_should_spawn_a_sibling_bound_to_that_session() {
        // given
        let (engine, pr, _tmp) = project().await;
        engine.register_action_route(
            "fake",
            Arc::new(Sessions {
                calls: Arc::default(),
                hang: false,
            }),
        );
        let agent_id = spawned(&engine, &pr).await;

        // when
        let response = act(
            &engine,
            &agent_id,
            ConversationAction::OpenSession {
                session_id: "ses_fake".into(),
            },
        )
        .await;

        // then: a new chat agent, of the same type, that resumes the session
        let Response::ConversationActionResult {
            result: ActionResult::Spawned { agent_id: sibling },
            ..
        } = response
        else {
            panic!("expected spawned, got {response:?}");
        };
        assert_ne!(sibling, agent_id);
        let origin = Engine::read_chat_origin(Path::new(&pr), &sibling).await;
        assert_eq!(
            origin,
            Some(SessionOrigin::Open {
                session_id: "ses_fake".into()
            })
        );
        let session = engine.chat(&sibling).await.unwrap();
        assert_eq!(
            session.native_session_id().await.as_deref(),
            Some("ses_fake")
        );
    }

    /// The stand-in ACP agent, offering `session/fork`.
    const FORKING_ACP: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}}}' ;;
    *'"session/new"'*|*'"session/load"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_fake"}}' ;;
  esac
done
"#;

    #[tokio::test]
    async fn given_an_action_the_driver_takes_should_hand_it_over_and_act_on_its_answer() {
        // given: an ACP agent that forks whole sessions only
        let (engine, pr, _tmp) = project_with(FORKING_ACP).await;
        let agent_id = spawned(&engine, &pr).await;
        let session = engine.chat(&agent_id).await.unwrap();
        session.start_early().await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let snapshot = session.snapshot().await;
                if snapshot.capabilities.fork && snapshot.thread.native_session_id.is_some() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the agent offered fork");

        // when
        let from_message = act(
            &engine,
            &agent_id,
            ConversationAction::Fork {
                at_item_id: Some("user-1".into()),
            },
        )
        .await;
        let whole = act(
            &engine,
            &agent_id,
            ConversationAction::Fork { at_item_id: None },
        )
        .await;

        // then: the driver's refusal reaches the caller as is...
        assert!(
            matches!(&from_message, Response::Error { code, message, .. }
                if code == "NOT_SUPPORTED" && message.contains("forking from a message")),
            "{from_message:?}"
        );
        // ...and its answer, a copy of the session, becomes a new agent
        let Response::ConversationActionResult {
            result: ActionResult::Spawned { agent_id: sibling },
            ..
        } = whole
        else {
            panic!("expected spawned, got {whole:?}");
        };
        assert_ne!(sibling, agent_id);
        assert_eq!(
            Engine::read_chat_origin(Path::new(&pr), &sibling).await,
            Some(SessionOrigin::Fork {
                session_id: "ses_fake".into(),
                native_at: None,
            })
        );
    }

    #[tokio::test]
    async fn given_open_session_with_an_id_that_is_not_a_session_id_should_refuse_it() {
        // given: the ID becomes the new agent's native session, and so
        // Claude's `--resume <id>` argument.
        let (engine, pr, _tmp) = project().await;
        engine.register_action_route(
            "fake",
            Arc::new(Sessions {
                calls: Arc::default(),
                hang: false,
            }),
        );
        let agent_id = spawned(&engine, &pr).await;

        for session_id in ["--dangerously-skip-permissions", "../../etc", "", "a b"] {
            // when
            let response = act(
                &engine,
                &agent_id,
                ConversationAction::OpenSession {
                    session_id: session_id.into(),
                },
            )
            .await;

            // then: no sibling is spawned
            assert_eq!(
                code(&response),
                "INVALID_ARGUMENT",
                "{session_id:?}: {response:?}"
            );
        }
        let Response::StatusReport { agents, .. } = engine
            .handle_request(Request::Status {
                project_root: pr.clone(),
                agent_id: None,
            })
            .await
        else {
            panic!("expected a status report");
        };
        assert_eq!(agents.len(), 1, "{agents:?}");
    }

    #[tokio::test]
    async fn given_a_spawn_that_fails_after_saving_its_origin_should_leave_no_origin_behind() {
        // given: launch arguments the stand-in ACP agent cannot take in chat
        let (engine, pr, _tmp) = project().await;
        let cfg = pu_core::config::load_config_strict(Path::new(&pr)).unwrap();
        let agent_cfg = pu_core::config::resolve_agent(&cfg, "fake")
            .cloned()
            .unwrap();
        let agent_id = pu_core::id::agent_id();

        // when
        let response = engine
            .spawn_chat(crate::engine::spawn::ChatSpawn {
                project_root: pr.clone(),
                agent_cfg,
                agent_id: agent_id.clone(),
                agent_name: "New Fake".into(),
                naming: None,
                agent_type: "fake".into(),
                prompt: String::new(),
                cwd: pr.clone(),
                worktree_id: None,
                created_worktree: false,
                base_branch: "HEAD".into(),
                parent_worktree_id: None,
                session_id: None,
                extra_args: vec!["--bogus".into()],
                plan_mode: false,
                triggers: Vec::new(),
                bare_launch: false,
                placement: None,
                origin: Some(SessionOrigin::Open {
                    session_id: "ses_fake".into(),
                }),
                current_mode: None,
                launched_by: Launcher::default(),
                access: Default::default(),
            })
            .await;

        // then
        assert_eq!(code(&response), "INVALID_ARGUMENT", "{response:?}");
        assert!(
            !Engine::chat_origin_path(Path::new(&pr), &agent_id).exists(),
            "the failed agent's origin file is left behind"
        );
    }

    fn limited(pr: &str, yaml: &str) -> (Principal, Arc<Access>) {
        let role = pu_core::roles::Role::parse(yaml).unwrap();
        let access =
            Arc::new(role.within(pu_core::roles::Who::role_here("tester"), &Access::full()));
        let Principal::Agent(mut agent) = crate::test_helpers::agent_caller("ag-by", pr) else {
            unreachable!()
        };
        agent.access = Arc::clone(&access);
        (Principal::Agent(agent), access)
    }

    fn spawn_fake(pr: &str) -> Request {
        let spawn = serde_json::json!({
            "type": "spawn", "project_root": pr, "prompt": "", "agent": "fake",
            "name": "Fake", "root": true,
        });
        serde_json::from_value(spawn).unwrap()
    }

    fn role_of(pr: &str, agent_id: &str) -> Option<String> {
        let manifest = pu_core::manifest::read_manifest(Path::new(pr)).unwrap();
        manifest.agents[agent_id].role.clone()
    }

    #[tokio::test]
    async fn given_a_chat_an_agent_starts_should_have_its_role_and_keep_it_when_woken() {
        let (engine, pr, _tmp) = project().await;
        let (by, access) = limited(&pr, "permissions: [read, message, start]");
        // The same, with the one that started it above it.
        let access = Arc::new(access.starts());
        let started = engine.handle_request_as(&by, spawn_fake(&pr)).await;
        let Response::SpawnResult { agent_id, .. } = started else {
            panic!("{started:?}");
        };
        assert_eq!(role_of(&pr, &agent_id).as_deref(), Some("tester"));
        assert_eq!(engine.chat(&agent_id).await.unwrap().access(), access);

        let resume = async || {
            let resume = Request::Resume {
                project_root: pr.clone(),
                agent_id: agent_id.clone(),
                op_id: None,
            };
            engine.handle_request(resume).await
        };
        let suspend = Request::Suspend {
            project_root: pr.clone(),
            target: pu_core::protocol::SuspendTarget::Agent(agent_id.clone()),
        };
        engine.handle_request(suspend).await;
        let resumed = resume().await;
        assert!(!matches!(resumed, Response::Error { .. }), "{resumed:?}");
        assert_eq!(engine.chat(&agent_id).await.unwrap().access(), access);

        // Another daemon, which was never told what it may do: it stays
        // closed rather than getting more.
        engine
            .shutdown(Duration::from_secs(5), Duration::from_secs(1))
            .await;
        let other = Engine::new();
        let init = Request::Init {
            project_root: pr.clone(),
        };
        other.handle_request(init).await;
        let submit = serde_json::json!({
            "type": "conversation_submit", "agent_id": agent_id, "request_id": "r-1",
            "text": "go on",
        });
        let submit = serde_json::from_value(submit).unwrap();
        let refused = other.handle_request(submit).await;
        assert_eq!(code(&refused), crate::roles::ROLE_INVALID, "{refused:?}");
    }

    #[tokio::test]
    async fn given_an_agent_that_opens_a_session_beside_a_chat_should_give_it_no_more_than_both() {
        let (engine, pr, _tmp) = project().await;
        engine.register_action_route(
            "fake",
            Arc::new(Sessions {
                calls: Arc::default(),
                hang: false,
            }),
        );
        let source = spawned(&engine, &pr).await;
        let (by, access) = limited(
            &pr,
            "permissions: [read, message, start, configure, control]",
        );
        let open = Request::ConversationAction {
            agent_id: source.clone(),
            action: ConversationAction::OpenSession {
                session_id: "ses_route".into(),
            },
        };
        let opened = engine.handle_request_as(&by, open).await;
        let Response::ConversationActionResult {
            result: ActionResult::Spawned { agent_id, .. },
            ..
        } = opened
        else {
            panic!("{opened:?}");
        };
        let given = engine.chat(&agent_id).await.unwrap().access();
        assert_eq!(given.permissions, access.permissions);
        assert_eq!(role_of(&pr, &agent_id).as_deref(), Some("tester"));
    }

    /// Only a harness that PurePoint can hold gets a role with lists.
    #[tokio::test]
    async fn given_a_role_with_lists_should_not_start_what_cannot_be_held_to_them() {
        let (engine, pr, _tmp) = project().await;
        for (agent, mode) in [("fake", "chat"), ("claude", "terminal")] {
            let mut spawn = serde_json::to_value(spawn_fake(&pr)).unwrap();
            spawn["agent"] = agent.into();
            spawn["mode"] = mode.into();
            spawn["role"] = pu_core::roles::REVIEWER.into();
            let refused = engine
                .handle_request(serde_json::from_value(spawn).unwrap())
                .await;
            assert_eq!(code(&refused), crate::roles::ROLE_REFUSED, "{refused:?}");
        }
        let manifest = pu_core::manifest::read_manifest(Path::new(&pr)).unwrap();
        assert!(manifest.agents.is_empty(), "{:?}", manifest.agents);
    }

    /// A trigger acts for its chat, so it could do what whoever adds it can't.
    #[tokio::test]
    async fn given_an_agent_should_change_the_triggers_only_of_chats_that_may_no_more_than_it() {
        let (engine, pr, _tmp) = project().await;
        let (by, _) = limited(&pr, "permissions: [read, message, start, automate]");
        let above = spawned(&engine, &pr).await;
        let started = engine.handle_request_as(&by, spawn_fake(&pr)).await;
        let Response::SpawnResult { agent_id: own, .. } = started else {
            panic!("{started:?}");
        };
        let add = |agent_id: &str| -> Request {
            let trigger = serde_json::json!({
                "event": "turn_finished", "repeat": "once",
                "action": {"kind": "send", "message": {"text": "go on"}},
            });
            let add = serde_json::json!({
                "type": "agent_trigger_add", "project_root": pr,
                "agent_id": agent_id, "triggers": [trigger],
            });
            serde_json::from_value(add).unwrap()
        };
        let refused = engine.handle_request_as(&by, add(&above)).await;
        assert_eq!(code(&refused), crate::roles::ROLE_REFUSED, "{refused:?}");
        let allowed = engine.handle_request_as(&by, add(&own)).await;
        assert!(!matches!(allowed, Response::Error { .. }), "{allowed:?}");
    }
}

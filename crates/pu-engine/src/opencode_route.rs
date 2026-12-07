//! The OpenCode chat actions ACP cannot reach (OC-F…OC-L, SES-E), served
//! through the worktree's `opencode serve` sidecar on the same session.
//!
//! - `rewind` (option `undo`) / `redo`: OpenCode's staged revert boundary,
//!   refused while the ACP turn runs (the server cannot see that turn, and a
//!   revert sent mid-turn blocks until it ends).
//! - `rename`, `stats`, `mcp_authenticate`, `mcp_reconnect`,
//!   `saved_permissions`, `revoke_permission`.
//!
//! Server events do not cross processes, so after every ACP turn end and
//! every sidecar action the route re-reads the session (title, usage, MCP
//! status) into `SessionInfo`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use pu_core::conversation::{
    ActionReply, ActionResult, Capabilities, ConversationAction, Event, Item, ItemBody, ItemStatus,
    NoticeLevel, SessionInfoUpdate, Snapshot, TurnStatus, Usage,
};
use pu_core::opencode_server::{
    self as api, McpServer, OAuthAttempt, OAuthMode, OAuthStatus, RedoStep, Request, RevertState,
    SavedPermission, ServerEvent, SessionState, Stats,
};

use crate::chat::{ChatError, ChatSession};
use crate::engine::{ActionContext, ActionFuture, ActionRoute};
use crate::opencode_sidecar::{
    CALL_TIMEOUT, STATS_TIMEOUT, Sidecar, SidecarError, SidecarHealth, SidecarLaunch, Sidecars,
    canonical_dir,
};

/// How often a pending MCP sign-in is polled.
const OAUTH_POLL: Duration = Duration::from_secs(2);
/// When to stop following a sign-in the server never ends.
const OAUTH_GIVE_UP: Duration = Duration::from_secs(15 * 60);

/// The route for the `opencode` agent type.
#[derive(Default)]
pub struct OpencodeRoute {
    sidecars: Arc<Sidecars>,
    state: Arc<RouteState>,
    /// Start the sidecar with this rather than the chat's own program.
    launch: Option<SidecarLaunch>,
}

impl OpencodeRoute {
    /// A route whose sidecars always start with `launch`.
    pub fn with_launch(launch: SidecarLaunch) -> Self {
        Self {
            launch: Some(launch),
            ..Default::default()
        }
    }

    pub fn sidecars(&self) -> &Arc<Sidecars> {
        &self.sidecars
    }
}

fn failed(error: SidecarError) -> ChatError {
    ChatError::ActionFailed(error.to_string())
}

/// `opencode serve` from the same program and environment as the chat's
/// `opencode acp`.
fn launch_of(fixed: Option<&SidecarLaunch>, session: &ChatSession) -> SidecarLaunch {
    if let Some(fixed) = fixed {
        return fixed.clone();
    }
    let launch = session.launch();
    SidecarLaunch {
        command: launch.command.clone(),
        args: Vec::new(),
        env: launch.env.clone(),
        env_remove: launch.env_remove.clone(),
    }
}

/// What the route keeps per agent.
#[derive(Default)]
struct RouteState {
    /// Attached chats.
    agents: StdMutex<HashMap<String, Followed>>,
}

/// One attached chat, for `agent_health`.
#[derive(Debug, Clone, Default)]
struct Followed {
    project_root: String,
    directory: String,
    last_refresh_ms: Option<i64>,
    last_error: Option<String>,
}

impl RouteState {
    fn note_refresh(&self, agent_id: &str, error: Option<String>) {
        if let Some(followed) = self.agents.lock().unwrap().get_mut(agent_id) {
            match error {
                None => {
                    followed.last_refresh_ms = Some(chrono::Utc::now().timestamp_millis());
                    followed.last_error = None;
                }
                Some(error) => followed.last_error = Some(error),
            }
        }
    }
}

/// Everything one action needs.
struct Bound {
    session: Arc<ChatSession>,
    sidecar: Arc<Sidecar>,
    native: String,
    agent_id: String,
    state: Arc<RouteState>,
}

/// Items an undo took out of the transcript, in transcript order, each with
/// the OpenCode message of the prompt that starts its exchange.
pub(crate) type Stash = Vec<(Option<String>, Item)>;

/// Where the chat keeps the stash: saved with the conversation, in the same
/// write as the transcript change, so a redo after a daemon restart (or a
/// closed and reopened chat) still puts the items back.
const STASH_KEY: &str = "opencode.undone";

/// The stash as saved, tied to the OpenCode session it was cut from.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedStash {
    session: String,
    items: Stash,
}

/// The chat's stash for `native`; empty when it holds none, or one from
/// another session.
async fn load_stash(session: &ChatSession, native: &str) -> Stash {
    session
        .host_state(STASH_KEY)
        .await
        .and_then(|value| serde_json::from_value::<SavedStash>(value).ok())
        .filter(|saved| saved.session == native)
        .map(|saved| saved.items)
        .unwrap_or_default()
}

/// The saved form of `items` for `native`; `None` (dropped) when empty.
fn saved_stash(native: &str, items: Stash) -> Option<serde_json::Value> {
    if items.is_empty() {
        return None;
    }
    serde_json::to_value(SavedStash {
        session: native.to_owned(),
        items,
    })
    .ok()
}

/// What an undo at `item_id` takes out: that prompt and everything after it,
/// each tagged with the OpenCode message its exchange belongs to: the one
/// the driver reported (`known`), else the one matched by prompt text.
pub(crate) fn undo_cut(
    items: &[Item],
    item_id: &str,
    native: &[(String, String)],
    known: &HashMap<String, String>,
) -> Stash {
    let Some(start) = items.iter().position(|i| i.id == item_id) else {
        return Vec::new();
    };
    let prompts: Vec<(String, String)> = items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage { text, .. } => Some((item.id.clone(), text.clone())),
            _ => None,
        })
        .collect();
    let mut message = None;
    items[start..]
        .iter()
        .map(|item| {
            if matches!(item.body, ItemBody::UserMessage { .. }) {
                message = known
                    .get(&item.id)
                    .cloned()
                    .or_else(|| api::match_user_message(&prompts, &item.id, native));
            }
            (message.clone(), item.clone())
        })
        .collect()
}

/// What a redo puts back: everything before the exchange of the new
/// boundary, or everything when the boundary is dropped. A boundary the
/// stash does not hold (undone outside PurePoint) restores nothing.
pub(crate) fn redo_take(stash: &mut Stash, step: &RedoStep) -> Vec<Item> {
    let split = match step {
        RedoStep::Clear => stash.len(),
        RedoStep::Stage(next) => stash
            .iter()
            .position(|(m, _)| m.as_deref() == Some(next))
            .unwrap_or_default(),
    };
    stash.drain(..split).map(|(_, item)| item).collect()
}

async fn bind(
    sidecars: &Sidecars,
    fixed: Option<&SidecarLaunch>,
    state: Arc<RouteState>,
    context: &ActionContext,
) -> Result<Bound, ChatError> {
    let native = match &context.native_session_id {
        Some(id) => id.clone(),
        None => context.session.native_session_id().await.ok_or_else(|| {
            ChatError::InvalidState("the OpenCode session has not started yet".into())
        })?,
    };
    let sidecar = sidecars
        .get(Path::new(&context.cwd), &launch_of(fixed, &context.session))
        .await
        .map_err(failed)?;
    Ok(Bound {
        session: context.session.clone(),
        sidecar,
        native,
        agent_id: context.agent_id.clone(),
        state,
    })
}

fn turn_running(snapshot: &Snapshot) -> bool {
    snapshot
        .turn
        .as_ref()
        .is_some_and(|turn| turn.status == TurnStatus::Running)
}

/// The transcript's prompts, in order.
fn transcript_prompts(snapshot: &Snapshot) -> Vec<(String, String)> {
    snapshot
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage { text, .. } => Some((item.id.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

fn notice(text: String, level: NoticeLevel) -> Event {
    let now = chrono::Utc::now().timestamp_millis();
    let mut item = Item::new(
        format!("opencode-server-{}", pu_core::id::session_id()),
        None,
        ItemStatus::Completed,
        ItemBody::Notice { level, text },
    );
    item.started_at_ms = Some(now);
    item.ended_at_ms = Some(now);
    Event::Item { item }
}

/// Re-read what the server knows about the session into `SessionInfo`, and
/// offer undo on every prompt.
async fn refresh(bound: &Bound) {
    let snapshot = bound.session.snapshot().await;
    let mut events = Vec::new();
    let mut update = SessionInfoUpdate {
        rewind_options: Some(vec![api::undo_option()]),
        ..Default::default()
    };
    let mut error = None;
    match bound
        .sidecar
        .call(&Request::session(&bound.native), CALL_TIMEOUT)
        .await
    {
        Ok(body) => {
            if let Some(state) = SessionState::parse(&body) {
                update.title = state.title.clone();
                update.usage = Some(merge_usage(snapshot.session.usage.clone(), &state));
            }
        }
        Err(e) => error = Some(format!("reading the session: {e}")),
    }
    match bound
        .sidecar
        .call(&Request::mcp_list(bound.sidecar.directory()), CALL_TIMEOUT)
        .await
    {
        Ok(body) => {
            update.mcp_servers = Some(api::to_mcp_servers(&McpServer::parse_list(&body)));
        }
        Err(e) => {
            error.get_or_insert(format!("reading MCP servers: {e}"));
        }
    }
    bound.state.note_refresh(&bound.agent_id, error);
    events.push(Event::SessionInfo {
        session: Box::new(update),
    });
    for item in &snapshot.items {
        if let ItemBody::UserMessage {
            text,
            attachments,
            mentions,
            rewind: None,
            review,
        } = &item.body
        {
            let mut marked = item.clone();
            marked.body = ItemBody::UserMessage {
                text: text.clone(),
                attachments: attachments.clone(),
                mentions: mentions.clone(),
                rewind: Some(vec![api::UNDO_OPTION.to_owned()]),
                review: review.clone(),
            };
            events.push(Event::Item { item: marked });
        }
    }
    bound.session.apply_host_events(events).await;
}

/// The server's whole-session totals and cost, keeping the context fields
/// the ACP driver reports.
fn merge_usage(current: Option<Usage>, state: &SessionState) -> Usage {
    let mut usage = current.unwrap_or_default();
    usage.total = Some(pu_core::conversation::TokenCounts {
        input_tokens: state.tokens.input,
        output_tokens: state.tokens.output,
        cache_read_tokens: state.tokens.cache_read,
        cache_write_tokens: state.tokens.cache_write,
        reasoning_tokens: state.tokens.reasoning,
    });
    usage.cost = Some(pu_core::conversation::Cost {
        amount: state.cost,
        currency: "USD".into(),
    });
    usage
}

async fn user_messages(bound: &Bound) -> Result<Vec<(String, String)>, ChatError> {
    let body = bound
        .sidecar
        .call(&Request::messages(&bound.native), CALL_TIMEOUT)
        .await
        .map_err(failed)?;
    Ok(api::user_message_texts(&body))
}

async fn boundary(bound: &Bound) -> Result<Option<String>, ChatError> {
    let body = bound
        .sidecar
        .call(&Request::session(&bound.native), CALL_TIMEOUT)
        .await
        .map_err(failed)?;
    Ok(SessionState::parse(&body).and_then(|s| s.revert.map(|r| r.message_id)))
}

async fn stage(bound: &Bound, message_id: &str) -> Result<RevertState, ChatError> {
    let body = bound
        .sidecar
        .call(
            &Request::revert_stage(&bound.native, message_id, true),
            CALL_TIMEOUT,
        )
        .await
        .map_err(failed)?;
    RevertState::parse_response(&body)
        .ok_or_else(|| ChatError::ActionFailed("OpenCode did not say what it reverted".into()))
}

async fn rewind(bound: &Bound, item_id: &str, option_id: &str) -> Result<ActionReply, ChatError> {
    if option_id != api::UNDO_OPTION {
        return Err(ChatError::InvalidState(format!(
            "OpenCode has no rewind option {option_id:?}"
        )));
    }
    let snapshot = bound.session.snapshot().await;
    if turn_running(&snapshot) {
        return Err(ChatError::InvalidState(
            "wait for the turn to finish before undoing".into(),
        ));
    }
    let native = user_messages(bound).await?;
    // Exact where the driver knows the OpenCode message behind a prompt (its
    // own ID on replay, else the first reply's); prompt text otherwise.
    let mut known = HashMap::new();
    if let Some(start) = snapshot.items.iter().position(|i| i.id == item_id) {
        for item in &snapshot.items[start..] {
            if matches!(item.body, ItemBody::UserMessage { .. })
                && let Some(id) = bound.session.native_item_id(&item.id).await
                && let Some(user) = api::user_message_for(&native, &id)
            {
                known.insert(item.id.clone(), user);
            }
        }
    }
    let message = known
        .get(item_id)
        .cloned()
        .or_else(|| api::match_user_message(&transcript_prompts(&snapshot), item_id, &native))
        .ok_or_else(|| {
            ChatError::InvalidState("OpenCode has no record of that message any more".into())
        })?;
    let revert = stage(bound, &message).await?;
    // Take the undone exchanges out of the transcript, kept for redo. An
    // earlier undo's items come after these.
    let cut = undo_cut(&snapshot.items, item_id, &native, &known);
    let item_ids = cut.iter().map(|(_, item)| item.id.clone()).collect();
    let mut stash = cut;
    stash.extend(load_stash(&bound.session, &bound.native).await);
    bound
        .session
        .apply_host_change(
            vec![
                Event::ItemsRemoved { item_ids },
                notice(api::revert_notice(&revert, true), NoticeLevel::Info),
            ],
            STASH_KEY,
            saved_stash(&bound.native, stash),
        )
        .await;
    refresh(bound).await;
    Ok(ActionResult::Ok.into())
}

async fn redo(bound: &Bound) -> Result<ActionReply, ChatError> {
    if turn_running(&bound.session.snapshot().await) {
        return Err(ChatError::InvalidState(
            "wait for the turn to finish before redoing".into(),
        ));
    }
    let current = boundary(bound).await?;
    let users: Vec<String> = user_messages(bound)
        .await?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let Some(step) = api::redo_step(&users, current.as_deref()) else {
        return Err(ChatError::InvalidState(
            "nothing to redo: there is no undo since the last message".into(),
        ));
    };
    // Redoing in OpenCode without the undone items kept with this chat
    // would bring the messages back there and not in the transcript.
    if load_stash(&bound.session, &bound.native).await.is_empty() {
        return Err(ChatError::InvalidState(
            "cannot redo: this chat has no record of the undone messages".into(),
        ));
    }
    let text = match &step {
        RedoStep::Stage(next) => {
            let revert = stage(bound, next).await?;
            api::revert_notice(&revert, false)
        }
        RedoStep::Clear => {
            bound
                .sidecar
                .call(&Request::revert_clear(&bound.native), CALL_TIMEOUT)
                .await
                .map_err(failed)?;
            "Redone in OpenCode: every undone message and file change is back.".to_owned()
        }
    };
    // Put the redone exchanges back in the transcript.
    let mut stash = load_stash(&bound.session, &bound.native).await;
    let restored = redo_take(&mut stash, &step);
    let mut events: Vec<Event> = restored
        .into_iter()
        .map(|item| Event::Item { item })
        .collect();
    events.push(notice(text, NoticeLevel::Info));
    bound
        .session
        .apply_host_change(events, STASH_KEY, saved_stash(&bound.native, stash))
        .await;
    refresh(bound).await;
    Ok(ActionResult::Ok.into())
}

async fn project_id(bound: &Bound) -> Option<String> {
    let body = bound
        .sidecar
        .call(&Request::session(&bound.native), CALL_TIMEOUT)
        .await
        .ok()?;
    SessionState::parse(&body)?.project_id
}

async fn mcp_server(bound: &Bound, server: &str) -> Result<McpServer, ChatError> {
    let body = bound
        .sidecar
        .call(&Request::mcp_list(bound.sidecar.directory()), CALL_TIMEOUT)
        .await
        .map_err(failed)?;
    McpServer::parse_list(&body)
        .into_iter()
        .find(|s| s.name == server)
        .ok_or_else(|| ChatError::InvalidState(format!("OpenCode has no MCP server {server:?}")))
}

async fn mcp_authenticate(bound: &Bound, server: &str) -> Result<ActionReply, ChatError> {
    let found = mcp_server(bound, server).await?;
    let integration = found
        .integration_id
        .ok_or_else(|| ChatError::InvalidState(format!("{server} does not sign in with OAuth")))?;
    let directory = bound.sidecar.directory().to_owned();
    let integrations = bound
        .sidecar
        .call(&Request::integrations(&directory), CALL_TIMEOUT)
        .await
        .map_err(failed)?;
    let method = api::oauth_method(&integrations, &integration)
        .ok_or_else(|| ChatError::InvalidState(format!("{server} does not sign in with OAuth")))?;
    let body = bound
        .sidecar
        .call(
            &Request::oauth_connect(&directory, &integration, &method),
            CALL_TIMEOUT,
        )
        .await
        .map_err(failed)?;
    let attempt = OAuthAttempt::parse(&body)
        .ok_or_else(|| ChatError::ActionFailed("OpenCode did not start the sign-in".into()))?;
    let mut note = format!("Signing in to {server}: {}", attempt.instructions);
    if attempt.mode == OAuthMode::Auto {
        note.push_str(" The sign-in finishes on this computer's browser.");
    }
    bound
        .session
        .apply_host_events(vec![notice(note, NoticeLevel::Info)])
        .await;
    // Follow the attempt: on success reconnect the server so the session can
    // use it, and say how it ended either way.
    let follow = Bound {
        session: bound.session.clone(),
        sidecar: bound.sidecar.clone(),
        native: bound.native.clone(),
        agent_id: bound.agent_id.clone(),
        state: bound.state.clone(),
    };
    let (server, attempt_id) = (server.to_owned(), attempt.attempt_id.clone());
    tokio::spawn(async move {
        let request = Request::oauth_status(&directory, &integration, &attempt_id);
        let give_up = tokio::time::Instant::now() + OAUTH_GIVE_UP;
        let outcome = loop {
            tokio::time::sleep(OAUTH_POLL).await;
            if tokio::time::Instant::now() >= give_up {
                break OAuthStatus::Expired;
            }
            match follow.sidecar.call_once(&request, CALL_TIMEOUT).await {
                Ok(body) => match OAuthStatus::parse(&body) {
                    Some(OAuthStatus::Pending) | None => continue,
                    Some(status) => break status,
                },
                Err(SidecarError::Exited) => {
                    break OAuthStatus::Failed("the OpenCode server stopped".into());
                }
                Err(_) => continue,
            }
        };
        let (text, level) = match outcome {
            OAuthStatus::Complete => {
                let _ = follow
                    .sidecar
                    .call(
                        &Request::mcp_connect(follow.sidecar.directory(), &server),
                        CALL_TIMEOUT,
                    )
                    .await;
                (format!("Signed in to {server}."), NoticeLevel::Info)
            }
            OAuthStatus::Failed(message) => (
                format!("Signing in to {server} failed: {message}"),
                NoticeLevel::Error,
            ),
            OAuthStatus::Expired | OAuthStatus::Pending => (
                format!("Signing in to {server} expired."),
                NoticeLevel::Warning,
            ),
        };
        follow
            .session
            .apply_host_events(vec![notice(text, level)])
            .await;
        refresh(&follow).await;
    });
    Ok(ActionResult::AuthUrl { url: attempt.url }.into())
}

async fn serve(bound: Bound, action: ConversationAction) -> Result<ActionReply, ChatError> {
    match action {
        ConversationAction::Rewind { item_id, option_id } => {
            rewind(&bound, &item_id, &option_id).await
        }
        ConversationAction::Redo => redo(&bound).await,
        ConversationAction::Rename { title } => {
            let title = title.trim();
            if title.is_empty() {
                return Err(ChatError::InvalidState("a title cannot be empty".into()));
            }
            bound
                .sidecar
                .call(&Request::rename(&bound.native, title), CALL_TIMEOUT)
                .await
                .map_err(failed)?;
            refresh(&bound).await;
            Ok(ActionResult::Ok.into())
        }
        ConversationAction::Stats => {
            let project = project_id(&bound).await;
            let body = bound
                .sidecar
                .call(&Request::stats(project.as_deref()), STATS_TIMEOUT)
                .await
                .map_err(failed)?;
            let stats = Stats::parse(&body)
                .ok_or_else(|| ChatError::ActionFailed("OpenCode sent no statistics".into()))?;
            Ok(ActionResult::Stats {
                stats: api::to_session_stats(&stats),
            }
            .into())
        }
        ConversationAction::McpAuthenticate { server } => mcp_authenticate(&bound, &server).await,
        ConversationAction::McpReconnect { server } => {
            mcp_server(&bound, &server).await?;
            bound
                .sidecar
                .call(
                    &Request::mcp_connect(bound.sidecar.directory(), &server),
                    CALL_TIMEOUT,
                )
                .await
                .map_err(failed)?;
            refresh(&bound).await;
            Ok(ActionResult::Ok.into())
        }
        ConversationAction::SavedPermissions => {
            let project = project_id(&bound).await;
            let body = bound
                .sidecar
                .call(
                    &Request::saved_permissions(project.as_deref()),
                    CALL_TIMEOUT,
                )
                .await
                .map_err(failed)?;
            Ok(ActionResult::SavedPermissions {
                rules: api::to_saved_permissions(&SavedPermission::parse_list(&body)),
            }
            .into())
        }
        ConversationAction::RevokePermission { id } => {
            bound
                .sidecar
                .call(&Request::revoke_permission(&id), CALL_TIMEOUT)
                .await
                .map_err(failed)?;
            Ok(ActionResult::Ok.into())
        }
        other => Err(ChatError::Unsupported(other.name())),
    }
}

impl ActionRoute for OpencodeRoute {
    fn handles(&self, action: &ConversationAction) -> bool {
        matches!(
            action,
            ConversationAction::Rewind { .. }
                | ConversationAction::Redo
                | ConversationAction::Rename { .. }
                | ConversationAction::Stats
                | ConversationAction::McpAuthenticate { .. }
                | ConversationAction::McpReconnect { .. }
                | ConversationAction::SavedPermissions
                | ConversationAction::RevokePermission { .. }
        )
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            rewind: true,
            redo: true,
            rename: true,
            stats: true,
            mcp_actions: true,
            saved_permissions: true,
            ..Default::default()
        }
    }

    fn run(&self, context: ActionContext, action: ConversationAction) -> ActionFuture {
        let sidecars = Arc::clone(&self.sidecars);
        let fixed = self.launch.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let bound = bind(&sidecars, fixed.as_ref(), state, &context).await?;
            serve(bound, action).await
        })
    }

    fn health<'a>(
        &'a self,
        project_root: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Vec<pu_core::protocol::CompanionHealth>> + Send + 'a>,
    > {
        Box::pin(async move {
            let followed: Vec<(String, Followed)> = self
                .state
                .agents
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, f)| f.project_root == project_root)
                .map(|(id, f)| (id.clone(), f.clone()))
                .collect();
            let sidecars = self.sidecars.health().await;
            let mut rows: Vec<_> = followed
                .into_iter()
                .map(|(agent_id, followed)| companion_row(agent_id, followed, &sidecars))
                .collect();
            rows.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            rows
        })
    }

    fn shutdown(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(self.sidecars.shutdown_all())
    }

    /// Hold the worktree's sidecar while the chat lives, and refresh the
    /// session info after every turn end and every server event.
    fn attach(&self, context: ActionContext) {
        {
            let mut agents = self.state.agents.lock().unwrap();
            if agents.contains_key(&context.agent_id) {
                return;
            }
            agents.insert(
                context.agent_id.clone(),
                Followed {
                    project_root: context.project_root.clone(),
                    directory: context.cwd.clone(),
                    ..Default::default()
                },
            );
        }
        let sidecars = Arc::clone(&self.sidecars);
        let state = Arc::clone(&self.state);
        let launch = launch_of(self.launch.as_ref(), &context.session);
        let ActionContext {
            agent_id,
            cwd,
            session,
            ..
        } = context;
        sidecars.retain(Path::new(&cwd));
        // Weak: the follower must not keep a closed chat alive.
        let session = Arc::downgrade(&session);
        tokio::spawn(async move {
            follow(&sidecars, &agent_id, &cwd, launch, &state, session).await;
            // Forget the chat before the sidecar's (up to 5 s) release, so a
            // chat reopened meanwhile is followed and holds the sidecar again.
            state.agents.lock().unwrap().remove(&agent_id);
            sidecars.release(Path::new(&cwd)).await;
        });
    }
}

/// One `agent_health` row: the chat's sidecar as the manager sees it, with
/// the route's last re-read.
fn companion_row(
    agent_id: String,
    followed: Followed,
    sidecars: &[SidecarHealth],
) -> pu_core::protocol::CompanionHealth {
    let directory = canonical_dir(Path::new(&followed.directory))
        .to_string_lossy()
        .into_owned();
    let sidecar = sidecars.iter().find(|s| s.directory == directory);
    let address = sidecar
        .and_then(|s| s.url.as_deref())
        .and_then(|url| reqwest::Url::parse(url).ok());
    pu_core::protocol::CompanionHealth {
        agent_id,
        agent: "opencode".into(),
        kind: "opencode serve".into(),
        directory,
        running: sidecar.is_some_and(|s| s.running),
        pid: sidecar.and_then(|s| s.pid),
        port: address.as_ref().and_then(reqwest::Url::port),
        loopback: address
            .as_ref()
            .and_then(reqwest::Url::host_str)
            .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
            .is_some_and(|host| {
                host == "localhost"
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            }),
        last_refresh_ms: followed.last_refresh_ms,
        // The route's own error is newer than a start failure it recovered from.
        last_error: followed
            .last_error
            .or_else(|| sidecar.and_then(|s| s.last_error.clone())),
    }
}

/// Runs until the chat is gone.
async fn follow(
    sidecars: &Sidecars,
    agent_id: &str,
    cwd: &str,
    launch: SidecarLaunch,
    state: &Arc<RouteState>,
    session: std::sync::Weak<ChatSession>,
) {
    let Some(strong) = session.upgrade() else {
        return;
    };
    let (_, mut updates) = strong.subscribe().await;
    drop(strong);
    let mut events: Option<tokio::sync::mpsc::Receiver<ServerEvent>> = None;
    let mut sidecar: Option<Arc<Sidecar>> = None;
    loop {
        // (Re)bind once the session has an ID and the server is up.
        if sidecar.is_none() {
            let Some(strong) = session.upgrade() else {
                return;
            };
            if strong.native_session_id().await.is_some() {
                match sidecars.get(Path::new(cwd), &launch).await {
                    Ok(started) => {
                        events = Some(started.subscribe());
                        sidecar = Some(started);
                    }
                    Err(e) => tracing::warn!(agent = %agent_id, "opencode serve: {e}"),
                }
            }
        }
        let refresh_now = tokio::select! {
            update = updates.recv() => match update {
                Ok(update) => {
                    // The next prompt makes OpenCode's undo permanent.
                    if matches!(update.event, Event::TurnStarted { .. })
                        && let Some(strong) = session.upgrade()
                    {
                        strong.apply_host_change(Vec::new(), STASH_KEY, None).await;
                    }
                    matches!(update.event, Event::TurnEnded { .. } | Event::Thread { .. })
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
            event = async {
                match events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => match event {
                Some(event) => !matches!(event, ServerEvent::Other(_) | ServerEvent::ExecutionStarted { .. }),
                None => { events = None; sidecar = None; false }
            },
            _ = tokio::time::sleep(Duration::from_secs(30)), if sidecar.is_none() => false,
        };
        if !refresh_now {
            continue;
        }
        let Some(strong) = session.upgrade() else {
            return;
        };
        let (Some(native), Some(running)) = (strong.native_session_id().await, sidecar.clone())
        else {
            continue;
        };
        refresh(&Bound {
            session: strong,
            sidecar: running,
            native,
            agent_id: agent_id.to_owned(),
            state: Arc::clone(state),
        })
        .await;
    }
}

#[cfg(all(test, unix))]
#[path = "opencode_route_tests.rs"]
mod tests;

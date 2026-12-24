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
/// How long an action waits for the worktree's sidecar to come up. Past it
/// the start carries on and the action answers that OpenCode is starting;
/// a cold location can take a minute.
const START_BUDGET: Duration = Duration::from_secs(20);
/// How long the engine waits for an action's reply: the start budget, then
/// up to four server calls (undo: messages, stage, and the re-read's two),
/// with room to spare so the reply never gives up before the work does.
const ACTION_BUDGET: Duration = Duration::from_secs(20 + 4 * 30 + 10);
/// Stats: the start budget, the project lookup, then the stats walk.
const STATS_BUDGET: Duration = Duration::from_secs(20 + 30 + 180 + 10);

/// The route for the `opencode` agent type.
pub struct OpencodeRoute {
    sidecars: Arc<Sidecars>,
    state: Arc<RouteState>,
    /// Start the sidecar with this rather than the chat's own program.
    launch: Option<SidecarLaunch>,
    start_budget: Duration,
}

impl Default for OpencodeRoute {
    fn default() -> Self {
        Self {
            sidecars: Arc::default(),
            state: Arc::default(),
            launch: None,
            start_budget: START_BUDGET,
        }
    }
}

impl OpencodeRoute {
    /// A route whose sidecars always start with `launch`.
    pub fn with_launch(launch: SidecarLaunch) -> Self {
        Self {
            launch: Some(launch),
            ..Default::default()
        }
    }

    /// How long an action waits for a sidecar to start.
    pub fn with_start_budget(mut self, budget: Duration) -> Self {
        self.start_budget = budget;
        self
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
        disclaim: launch.disclaim,
    }
}

/// What the route keeps per agent.
#[derive(Default)]
struct RouteState {
    /// Attached chats.
    agents: StdMutex<HashMap<String, Followed>>,
    /// One action at a time per chat: an undo, a redo and a rename on the
    /// same session must not interleave their server calls.
    actions: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// One attached chat, for `agent_health`.
#[derive(Debug, Clone, Default)]
struct Followed {
    project_root: String,
    directory: String,
    /// Whether the chat's sidecar disclaims macOS responsibility.
    disclaim: bool,
    last_refresh_ms: Option<i64>,
    last_error: Option<String>,
}

impl RouteState {
    fn action_lock(&self, agent_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.actions
                .lock()
                .unwrap()
                .entry(agent_id.to_owned())
                .or_default(),
        )
    }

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

/// The stash as saved, tied to the OpenCode session it was cut from and the
/// last turn before the undo.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedStash {
    session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<String>,
    items: Stash,
}

fn last_turn(snapshot: &Snapshot) -> Option<String> {
    snapshot.turn.as_ref().map(|turn| turn.id.clone())
}

/// Whether a saved stash still stands for session `native` whose latest
/// turn is `turn`. A turn since the undo made it permanent in OpenCode, so
/// the stash is void even if the follower missed that turn's start.
pub(crate) fn stash_holds(saved: &SavedStash, native: &str, turn: Option<&str>) -> bool {
    saved.session == native && saved.turn.as_deref() == turn && !saved.items.is_empty()
}

/// The chat's stash for `native`, when it still stands.
async fn load_stash(session: &ChatSession, native: &str) -> Option<SavedStash> {
    let turn = last_turn(&session.snapshot().await);
    session
        .host_state(STASH_KEY)
        .await
        .and_then(|value| serde_json::from_value::<SavedStash>(value).ok())
        .filter(|saved| stash_holds(saved, native, turn.as_deref()))
}

/// The saved form of `items`; `None` (dropped) when empty.
fn saved_stash(native: &str, turn: Option<String>, items: Stash) -> Option<serde_json::Value> {
    if items.is_empty() {
        return None;
    }
    serde_json::to_value(SavedStash {
        session: native.to_owned(),
        turn,
        items,
    })
    .ok()
}

/// Drop a saved stash that no longer stands (a turn ran since its undo).
async fn drop_void_stash(session: &ChatSession) {
    if session.host_state(STASH_KEY).await.is_none() {
        return;
    }
    let native = session.native_session_id().await.unwrap_or_default();
    if load_stash(session, &native).await.is_none() {
        session.apply_host_change(Vec::new(), STASH_KEY, None).await;
    }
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
    sidecars: &Arc<Sidecars>,
    fixed: Option<&SidecarLaunch>,
    start_budget: Duration,
    state: Arc<RouteState>,
    context: &ActionContext,
) -> Result<Bound, ChatError> {
    let native = match &context.native_session_id {
        Some(id) => id.clone(),
        None => context.session.native_session_id().await.ok_or_else(|| {
            ChatError::InvalidState("the OpenCode session has not started yet".into())
        })?,
    };
    // The start runs on its own: an action that stops waiting leaves it to
    // finish, and the next action finds the sidecar up.
    let start = {
        let sidecars = Arc::clone(sidecars);
        let directory = context.cwd.clone();
        let launch = launch_of(fixed, &context.session);
        tokio::spawn(async move { sidecars.get(Path::new(&directory), &launch).await })
    };
    let sidecar = match tokio::time::timeout(start_budget, start).await {
        Ok(Ok(started)) => started.map_err(failed)?,
        Ok(Err(_)) => {
            return Err(ChatError::ActionFailed(
                "starting OpenCode's server stopped".into(),
            ));
        }
        Err(_) => {
            return Err(ChatError::InvalidState(
                "OpenCode's server is still starting (the first start in a worktree can take a minute); try again shortly".into(),
            ));
        }
    };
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
    let mut session_state = None;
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
                update.usage = Some(Usage::default());
                session_state = Some(state);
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
    // Built from the transcript as it is when applied, under the chat's
    // lock: the server calls above are slow, and an undo meanwhile may have
    // taken prompts out that must not come back.
    bound
        .session
        .apply_host_events_from(move |now| {
            if let (Some(usage), Some(state)) = (update.usage.as_mut(), session_state.as_ref()) {
                *usage = merge_usage(now.session.usage.clone(), state);
            }
            let mut events = vec![Event::SessionInfo {
                session: Box::new(update),
            }];
            events.extend(mark_prompts(now));
            events
        })
        .await;
}

/// Offer undo on every prompt that does not offer it yet.
pub(crate) fn mark_prompts(snapshot: &Snapshot) -> Vec<Event> {
    snapshot
        .items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::UserMessage {
                text,
                attachments,
                mentions,
                rewind: None,
                review,
            } => {
                let mut marked = item.clone();
                marked.body = ItemBody::UserMessage {
                    text: text.clone(),
                    attachments: attachments.clone(),
                    mentions: mentions.clone(),
                    rewind: Some(vec![api::UNDO_OPTION.to_owned()]),
                    review: review.clone(),
                };
                Some(Event::Item { item: marked })
            }
            _ => None,
        })
        .collect()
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

/// Refuse while an ACP turn runs. Checked when an undo or redo starts and
/// again just before it changes OpenCode: a prompt sent while the action
/// waited on the server would otherwise race the revert.
async fn ensure_idle(bound: &Bound, verb: &str) -> Result<Snapshot, ChatError> {
    let snapshot = bound.session.snapshot().await;
    if turn_running(&snapshot) {
        return Err(ChatError::InvalidState(format!(
            "wait for the turn to finish before {verb}"
        )));
    }
    Ok(snapshot)
}

async fn rewind(bound: &Bound, item_id: &str, option_id: &str) -> Result<ActionReply, ChatError> {
    if option_id != api::UNDO_OPTION {
        return Err(ChatError::InvalidState(format!(
            "OpenCode has no rewind option {option_id:?}"
        )));
    }
    let snapshot = ensure_idle(bound, "undoing").await?;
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
    // The transcript as it is now, idle, is what the undo cuts.
    let snapshot = ensure_idle(bound, "undoing").await?;
    if !snapshot.items.iter().any(|i| i.id == item_id) {
        return Err(ChatError::InvalidState(
            "that message is no longer in the conversation".into(),
        ));
    }
    let earlier = load_stash(&bound.session, &bound.native).await;
    let revert = stage(bound, &message).await?;
    // Take the undone exchanges out of the transcript, kept for redo. An
    // earlier undo's items come after these.
    let cut = undo_cut(&snapshot.items, item_id, &native, &known);
    let item_ids = cut.iter().map(|(_, item)| item.id.clone()).collect();
    let mut stash = cut;
    stash.extend(earlier.map(|saved| saved.items).unwrap_or_default());
    bound
        .session
        .apply_host_change(
            vec![
                Event::ItemsRemoved { item_ids },
                notice(api::revert_notice(&revert, true), NoticeLevel::Info),
            ],
            STASH_KEY,
            saved_stash(&bound.native, last_turn(&snapshot), stash),
        )
        .await;
    refresh(bound).await;
    Ok(ActionResult::Ok.into())
}

async fn redo(bound: &Bound) -> Result<ActionReply, ChatError> {
    ensure_idle(bound, "redoing").await?;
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
    let Some(saved) = load_stash(&bound.session, &bound.native).await else {
        return Err(ChatError::InvalidState(
            "cannot redo: this chat has no record of the undone messages".into(),
        ));
    };
    ensure_idle(bound, "redoing").await?;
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
    let SavedStash {
        turn, mut items, ..
    } = saved;
    let restored = redo_take(&mut items, &step);
    let mut events: Vec<Event> = restored
        .into_iter()
        .map(|item| Event::Item { item })
        .collect();
    events.push(notice(text, NoticeLevel::Info));
    bound
        .session
        .apply_host_change(events, STASH_KEY, saved_stash(&bound.native, turn, items))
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
        note.push_str(" The sign-in finishes on this machine's browser.");
    }
    bound
        .session
        .apply_host_events(vec![notice(note, NoticeLevel::Info)])
        .await;
    // Follow the attempt: on success reconnect the server so the session can
    // use it, and say how it ended either way. The chat is held weakly: a
    // sign-in left open must not keep a closed chat alive for 15 minutes.
    let session = Arc::downgrade(&bound.session);
    let sidecar = Arc::clone(&bound.sidecar);
    let (native, agent_id, state) = (
        bound.native.clone(),
        bound.agent_id.clone(),
        Arc::clone(&bound.state),
    );
    let (server, attempt_id) = (server.to_owned(), attempt.attempt_id.clone());
    tokio::spawn(async move {
        let request = Request::oauth_status(&directory, &integration, &attempt_id);
        let give_up = tokio::time::Instant::now() + OAUTH_GIVE_UP;
        let outcome = loop {
            tokio::time::sleep(OAUTH_POLL).await;
            if session.strong_count() == 0 {
                return;
            }
            if tokio::time::Instant::now() >= give_up {
                break OAuthStatus::Expired;
            }
            match sidecar.call_once(&request, CALL_TIMEOUT).await {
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
                let _ = sidecar
                    .call(
                        &Request::mcp_connect(sidecar.directory(), &server),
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
        let Some(session) = session.upgrade() else {
            return;
        };
        session.apply_host_events(vec![notice(text, level)]).await;
        refresh(&Bound {
            session,
            sidecar,
            native,
            agent_id,
            state,
        })
        .await;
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

    fn timeout(&self, action: &ConversationAction) -> Option<Duration> {
        Some(match action {
            ConversationAction::Stats => STATS_BUDGET,
            _ => ACTION_BUDGET,
        })
    }

    fn run(&self, context: ActionContext, action: ConversationAction) -> ActionFuture {
        let sidecars = Arc::clone(&self.sidecars);
        let fixed = self.launch.clone();
        let state = Arc::clone(&self.state);
        let start_budget = self.start_budget;
        Box::pin(async move {
            // One action at a time per chat; each re-checks the turn under it.
            let lock = state.action_lock(&context.agent_id);
            let _held = lock.lock().await;
            let bound = bind(&sidecars, fixed.as_ref(), start_budget, state, &context).await?;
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
        let launch = launch_of(self.launch.as_ref(), &context.session);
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
                    disclaim: launch.disclaim,
                    ..Default::default()
                },
            );
        }
        let sidecars = Arc::clone(&self.sidecars);
        let state = Arc::clone(&self.state);
        let ActionContext {
            agent_id,
            cwd,
            session,
            ..
        } = context;
        sidecars.retain(Path::new(&cwd), launch.disclaim);
        // Weak: the follower must not keep a closed chat alive.
        let session = Arc::downgrade(&session);
        tokio::spawn(async move {
            let disclaim = launch.disclaim;
            follow(&sidecars, &agent_id, &cwd, launch, &state, session).await;
            // Forget the chat before the sidecar's (up to 5 s) release, so a
            // chat reopened meanwhile is followed and holds the sidecar again.
            state.agents.lock().unwrap().remove(&agent_id);
            state.actions.lock().unwrap().remove(&agent_id);
            sidecars.release(Path::new(&cwd), disclaim).await;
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
    let sidecar = sidecars
        .iter()
        .find(|s| s.directory == directory && s.disclaim == followed.disclaim);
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

/// Whether following a chat may start OpenCode's server. A program the project
/// chose is not run because someone looks at a stored chat: it waits until the
/// chat itself runs.
async fn may_start(session: &ChatSession) -> bool {
    !session.launch().project_program || session.has_live_process().await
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
        // (Re)bind once the session has an ID, its program may run and the
        // server is up.
        if sidecar.is_none() {
            let Some(strong) = session.upgrade() else {
                return;
            };
            if strong.native_session_id().await.is_some() && may_start(&strong).await {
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
                // Missed updates may hide a turn's start: drop a stash that
                // no longer stands, and re-read.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(strong) = session.upgrade() {
                        drop_void_stash(&strong).await;
                    }
                    true
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            },
            event = async {
                match events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => match event {
                // Only this chat's session, or the whole location.
                Some(event) => match session.upgrade() {
                    Some(strong) => strong
                        .native_session_id()
                        .await
                        .is_some_and(|native| event.concerns(&native)),
                    None => return,
                },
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

#[cfg(all(test, unix))]
#[path = "opencode_route_live_tests.rs"]
mod live_tests;

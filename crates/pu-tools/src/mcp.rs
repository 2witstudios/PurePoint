//! The MCP server: a [`Toolbox`] for one chat, over its stdin and stdout.
//!
//! `rmcp` speaks the protocol, in the shape of whichever version the client
//! uses. What is decided here is which versions those are, what the server
//! says of itself, and how a call is limited, followed and stopped.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use rmcp::model::{
    CacheScope, CallToolRequestParams, DiscoverResult, ElicitRequestParams, ElicitResult,
    ElicitationAction, Implementation, InputRequest, InputRequests, ListToolsResult, MetaObject,
    PaginatedRequestParams, ProgressNotificationParam, ProtocolVersion, ServerCapabilities,
    ServerConfig, SubscriptionFilter,
};
use rmcp::service::{NotificationContext, RequestContext, SubscriptionContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::Error;
use crate::tools::{
    Call, CallToolResponse, CallToolResult, Caller, InputResponses, Progress, Toolbox, Update,
};

/// The versions served, oldest first. Older ones have no structured results.
const VERSIONS: &[ProtocolVersion] = &[
    ProtocolVersion::V_2025_06_18,
    ProtocolVersion::V_2025_11_25,
    ProtocolVersion::V_2026_07_28,
];

/// How long a client may reuse the list of tools without asking to be told of
/// changes.
const FRESH_FOR: Duration = Duration::from_secs(60);

/// The most calls in [`LIMIT_WITHIN`]. Ordinary work stays far under it; a
/// chat stuck in a loop does not.
const LIMIT: usize = 300;
const LIMIT_WITHIN: Duration = Duration::from_secs(60);

/// How long calls have to finish once the client is gone.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// The most times one call may ask the person something.
const ROUNDS: usize = 20;

fn me() -> Implementation {
    Implementation::new("purepoint", pu_core::VERSION).with_title("PurePoint")
}

/// Name this server in a result's metadata. A client on the newest version
/// may never have asked who it is; older ones learned it when they connected.
fn sign(meta: &mut Option<MetaObject>, context: &RequestContext<RoleServer>) {
    if is_newest(context) {
        let key = "io.modelcontextprotocol/serverInfo".to_owned();
        meta.get_or_insert_default().insert(key, json!(me()));
    }
}

fn is_newest(context: &RequestContext<RoleServer>) -> bool {
    let version = context.protocol_version();
    version.is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
}

/// Serve `tools` to the chat at the other end of `input` and `output`, until
/// it closes them.
pub async fn serve(
    tools: Toolbox,
    caller: Caller,
    instructions: &'static str,
    input: impl AsyncRead + Send + Unpin + 'static,
    output: impl AsyncWrite + Send + Unpin + 'static,
) -> Result<(), Error> {
    let (gone, client_gone) = watch::channel(false);
    let server = Server {
        tools,
        caller,
        instructions,
        client_gone,
        calls: Mutex::default(),
        listed: watch::channel(None).0,
    };
    let input = Input { input, gone };
    let running = match server.serve((input, output)).await {
        Ok(running) => running,
        // It left before it said anything, which is no failure.
        Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
        Err(error) => {
            return Err(Error::Other(format!(
                "the client's opening failed: {error}"
            )));
        }
    };
    running
        .waiting()
        .await
        .map_err(|error| Error::Other(error.to_string()))?;
    Ok(())
}

struct Server {
    tools: Toolbox,
    caller: Caller,
    instructions: &'static str,
    client_gone: watch::Receiver<bool>,
    /// When the latest calls came.
    calls: Mutex<VecDeque<Instant>>,
    /// Which count of changes the client's last list is of.
    listed: watch::Sender<Option<u64>>,
}

impl Server {
    /// Count one more call, unless there have been too many.
    fn admit(&self) -> bool {
        let now = Instant::now();
        let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        while calls
            .front()
            .is_some_and(|at| now.duration_since(*at) >= LIMIT_WITHIN)
        {
            calls.pop_front();
        }
        let admitted = calls.len() < LIMIT;
        if admitted {
            calls.push_back(now);
        }
        admitted
    }

    /// Run `tell` each time the tools are others than the client has listed,
    /// until it can't be told.
    fn follow<Tell, Told>(&self, tell: Tell) -> impl Future<Output = ()> + Send + use<Tell, Told>
    where
        Tell: Fn() -> Told + Send + Sync + 'static,
        Told: Future<Output = bool> + Send,
    {
        let (changes, mut listed) = (self.tools.changes(), self.listed.subscribe());
        async move {
            let Some(mut changes) = changes else {
                return std::future::pending().await;
            };
            let mut told = None;
            loop {
                let now = Some(*changes.borrow_and_update());
                let listed_now = *listed.borrow_and_update();
                if listed_now.is_some() && now != listed_now && now != told {
                    if !tell().await {
                        return;
                    }
                    told = now;
                }
                let more = tokio::select! {
                    more = changes.changed() => more,
                    more = listed.changed() => more,
                };
                if more.is_err() {
                    return std::future::pending().await;
                }
            }
        }
    }

    /// Resolves when the client has been gone for a moment.
    async fn abandoned(&self) {
        let mut gone = self.client_gone.clone();
        // The sender goes with the connection itself.
        let _ = gone.wait_for(|gone| *gone).await;
        tokio::time::sleep(LAST_WORDS).await;
    }
}

impl ServerHandler for Server {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(VERSIONS)
    }

    fn get_info(&self) -> ServerConfig {
        let me = me();
        let can = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .build();
        let config = ServerConfig::new(can).with_server_info(me);
        match self.instructions {
            "" => config,
            text => config.with_instructions(text),
        }
    }

    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        let me = DiscoverResult::from_server_info(VERSIONS.to_vec(), self.get_info());
        Ok(me.with_ttl_ms(FRESH_FOR.as_millis() as u64))
    }

    /// Every tool at once: there are never enough to need pages, so a cursor
    /// can only be one this server didn't give.
    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if request.is_some_and(|request| request.cursor.is_some()) {
            return Err(ErrorData::invalid_params("Unknown cursor", None));
        }
        let count = || self.tools.changes().map(|changes| *changes.borrow());
        let mut before = count();
        let mut tools = self.tools.tools(&self.caller).await;
        // The first list is what makes it look, and so changes it.
        if count() != before {
            before = count();
            tools = self.tools.tools(&self.caller).await;
        }
        self.listed.send_replace(before);
        let mut list = ListToolsResult::with_all_items(tools);
        list.ttl_ms = Some(FRESH_FOR.as_millis() as u64);
        list.cache_scope = Some(CacheScope::Private);
        sign(&mut list.meta, &context);
        Ok(list)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !self.admit() {
            let error = json!({
                "code": "TOO_MANY_CALLS",
                "message": format!("more than {LIMIT} calls in a minute"),
                "next": "Wait a minute. To follow agents, use agent_wait instead of asking again and again.",
            });
            let mut refused = CallToolResult::structured_error(json!({"error": error}));
            sign(&mut refused.meta, &context);
            return Ok(refused.into());
        }
        let (report, mut updates) = mpsc::unbounded_channel::<Update>();
        let token = context.meta.get_progress_token();
        let progress = match &token {
            // One that nobody reads any more is dropped with the call.
            Some(_) => Progress::to(move |update| drop(report.send(update))),
            None => Progress::default(),
        };
        let call = self.answer(
            Call {
                name: request.name.into_owned(),
                arguments: request.arguments.unwrap_or_default(),
                id: call_id(&context),
                caller: self.caller.clone(),
                progress,
                answers: request.input_responses,
                state: request.request_state,
                can_ask: context
                    .client_capabilities()
                    .is_some_and(|client| client.elicitation.is_some()),
            },
            &context,
        );
        // Once for the whole call: progress must not put the end off.
        let abandoned = self.abandoned();
        tokio::pin!(call, abandoned);
        loop {
            tokio::select! {
                // What was reported goes out before the answer.
                biased;
                // Nobody reads the answer to a cancelled request.
                _ = context.ct.cancelled() => return Err(stopped()),
                _ = &mut abandoned => return Err(stopped()),
                Some(update) = updates.recv(), if token.is_some() => {
                    let token = token.clone().expect("checked");
                    let mut note = ProgressNotificationParam::new(token, update.progress);
                    note.total = update.total;
                    note.message = update.message;
                    let _ = context.peer.notify_progress(note).await;
                }
                answer = &mut call => {
                    let mut answer = answer?;
                    if let CallToolResponse::Complete(result) = &mut answer {
                        sign(&mut result.meta, &context);
                    }
                    return Ok(answer);
                }
            }
        }
    }

    /// For clients from before 2026-07-28, which are told unasked.
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let peer = context.peer;
        let follow = self.follow(move || {
            let peer = peer.clone();
            async move { peer.notify_tool_list_changed().await.is_ok() }
        });
        let mut gone = self.client_gone.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = follow => {}
                _ = gone.wait_for(|gone| *gone) => {}
            }
        });
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        let ours = SubscriptionFilter::builder().tools_list_changed().build();
        Some(requested.intersection(&ours))
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let sink = context.sink().clone();
        let follow = self.follow(move || {
            let sink = sink.clone();
            async move { sink.notify_tool_list_changed().await.is_ok() }
        });
        let wanted = context.accepted().tools_list_changed == Some(true);
        tokio::select! {
            () = follow, if wanted => {}
            () = context.cancelled() => {}
            () = self.abandoned() => {}
        }
        Ok(())
    }
}

impl Server {
    /// Run `call`. A client on the newest version asks the person what the
    /// tool wants to know and calls again; for others that is done here.
    async fn answer(
        &self,
        mut call: Call,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        for _ in 0..ROUNDS {
            let answer = self.tools.call(call.clone()).await?;
            let CallToolResponse::InputRequired(asked) = answer else {
                return Ok(answer);
            };
            let asks = asked.input_requests.clone().unwrap_or_default();
            let can = context.client_capabilities().unwrap_or_default();
            let can = can.elicitation.as_ref();
            let can_ask = asks.values().all(|ask| match ask {
                InputRequest::Elicitation(ask) => match ask.params {
                    ElicitRequestParams::UrlElicitationParams { .. } => {
                        can.is_some_and(|can| can.supports_url())
                    }
                    _ => can.is_some_and(|can| can.supports_form()),
                },
                _ => false,
            });
            if can_ask && is_newest(context) {
                return Ok(asked.into());
            }
            call.answers = Some(self.ask(asks, can_ask, context).await);
            call.state = asked.request_state;
        }
        let failed = "it asked the person too many questions for one call";
        Ok(CallToolResult::error(vec![crate::tools::ContentBlock::text(failed)]).into())
    }

    /// Put `asks` to the person, one after another. What this client has no
    /// way to ask is declined.
    async fn ask(
        &self,
        asks: InputRequests,
        can_ask: bool,
        context: &RequestContext<RoleServer>,
    ) -> InputResponses {
        let mut answers = InputResponses::new();
        for (name, ask) in asks {
            let answer = match ask {
                InputRequest::Elicitation(ask) if can_ask => {
                    let answer = context.peer.create_elicitation(ask.params).await;
                    answer.unwrap_or(ElicitResult::new(ElicitationAction::Cancel))
                }
                _ => ElicitResult::new(ElicitationAction::Decline),
            };
            answers.insert(name, json!(answer));
        }
        answers
    }
}

/// The ID Claude's own record of the chat has for this call. No other harness
/// says one.
fn call_id(context: &RequestContext<RoleServer>) -> Option<String> {
    let id = context.meta.get("claudecode/toolUseId")?;
    id.as_str().map(str::to_owned)
}

fn stopped() -> ErrorData {
    ErrorData::internal_error("The call was cancelled", None)
}

/// The client's messages, telling when they end: `rmcp` lets running calls
/// go on for some seconds after that.
struct Input<R> {
    input: R,
    gone: watch::Sender<bool>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Input<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let room = buf.remaining() > 0;
        let read = Pin::new(&mut self.input).poll_read(cx, buf);
        let ended = match &read {
            Poll::Ready(Ok(())) => room && buf.filled().len() == before,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if ended {
            self.gone.send_replace(true);
        }
        read
    }
}

/// PurePoint's tools and the person's own.
pub fn purepoint(source: crate::purepoint::PurePoint) -> Toolbox {
    let own = source.own_tools();
    Toolbox::new(Arc::new(source), Arc::new(own))
}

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
    CacheScope, CallToolRequestParams, DiscoverResult, Implementation, ListToolsResult, MetaObject,
    PaginatedRequestParams, ProgressNotificationParam, ProtocolVersion, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::Error;
use crate::tools::{Call, CallToolResponse, CallToolResult, Caller, Progress, Toolbox, Update};

/// The versions served, oldest first. Older ones have no structured results.
const VERSIONS: &[ProtocolVersion] = &[
    ProtocolVersion::V_2025_06_18,
    ProtocolVersion::V_2025_11_25,
    ProtocolVersion::V_2026_07_28,
];

/// How long a client may reuse the list of tools: roles will change it.
const FRESH_FOR: Duration = Duration::from_secs(60);

/// The most calls in [`LIMIT_WITHIN`]. Ordinary work stays far under it; a
/// chat stuck in a loop does not.
const LIMIT: usize = 300;
const LIMIT_WITHIN: Duration = Duration::from_secs(60);

/// How long calls have to finish once the client is gone.
const LAST_WORDS: Duration = Duration::from_secs(1);

fn me() -> Implementation {
    Implementation::new("purepoint", pu_core::VERSION).with_title("PurePoint")
}

/// Name this server in a result's metadata. A client on the newest version
/// may never have asked who it is; older ones learned it when they connected.
fn sign(meta: &mut Option<MetaObject>, context: &RequestContext<RoleServer>) {
    let version = context.protocol_version();
    if version.is_some_and(|version| version >= ProtocolVersion::V_2026_07_28) {
        let key = "io.modelcontextprotocol/serverInfo".to_owned();
        meta.get_or_insert_default().insert(key, json!(me()));
    }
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
        let config = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(me);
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
        let mut list = ListToolsResult::with_all_items(self.tools.tools(&self.caller).await);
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
        let call = self.tools.call(Call {
            name: request.name.into_owned(),
            arguments: request.arguments.unwrap_or_default(),
            id: call_id(&context),
            caller: self.caller.clone(),
            progress,
            answers: request.input_responses,
            state: request.request_state,
        });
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

/// A toolbox of PurePoint's own tools alone.
pub fn purepoint(source: crate::purepoint::PurePoint) -> Toolbox {
    Toolbox::new(Arc::new(source), Vec::new()).expect("no other source to clash with")
}

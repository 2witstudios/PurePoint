//! One running copy of an MCP server (TOOL-3): started or connected to,
//! spoken to in whichever version it knows, and ended with all it started.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use http::{HeaderName, HeaderValue};
use pu_core::protocol::own_tools::{Secrets, fill};
use pu_core::protocol::{OwnTool, Runs};
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CancelledNotificationParam, ClientCapabilities,
    ClientConfig, ClientRequest, CustomNotification, CustomRequest, ElicitRequestParams,
    ElicitResult, ElicitationAction, ElicitationCapability, Implementation, MetaObject,
    NotificationMetaObject, ProgressNotificationParam, ProgressToken, ProtocolVersion, RequestId,
    RequestMetaObject, RequestParamsMeta as _, ServerResult, SubscriptionFilter,
};
use rmcp::service::{
    ClientInitializeError, ClientLifecycleMode, NotificationContext, Peer, PeerRequestOptions,
    RequestContext, RequestHandle, RunningService, ServiceError, Subscription,
    serve_client_with_lifecycle,
};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::transport::auth::AuthClient;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig, StreamableHttpError,
};
use rmcp::{ClientHandler, ErrorData, RoleClient};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::Instant;

use super::store::{Blank, Lacks, without};
#[cfg(unix)]
use super::thirdhand::Thirdhand;
use super::{MOST_WINDOWS, Tasks, Update, Window, clean};
use crate::callers::Registered;
use crate::chat::{AgentStream, end_with_descendants};

/// The first start of a server may download it.
const START_WITHIN: Duration = Duration::from_secs(120);
const LIST_WITHIN: Duration = Duration::from_secs(30);
/// For a server to agree to tell of changes.
const LISTEN_WITHIN: Duration = Duration::from_secs(10);
/// How long until one that stopped telling is asked again: twice as long
/// each time.
const LISTEN_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 5000 });
const LISTEN_AGAIN_MOST: Duration = Duration::from_secs(5 * 60);
/// The longest message taken from a server.
const LONGEST_LINE: usize = 16 * 1024 * 1024;
/// How long the person has at a window of the tool's own: five minutes while
/// they are at it, and some for what is left to do then.
const AT_THE_WINDOW: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 6 * 60 });

/// The same for `window`, which may stay open longer.
fn at_the_window(window: &Window) -> Duration {
    let its = Duration::from_secs(u64::from(window.seconds) + 60);
    AT_THE_WINDOW.max(its)
}

/// In the `_meta` of a call's progress: its server asks the person in a window
/// of its own, and why not in the chat.
const ASKED_IN_WINDOW: &str = "dev.purepoint/asked-in-window";
/// How much of what a server prints is kept, for when it fails.
const LAST_WORDS: usize = 4 * 1024;
const MOST_PAGES: usize = 50;
/// Of a call's progress: what comes faster than it is passed on is dropped.
const PROGRESS_ROOM: usize = 32;

/// Why a server can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure {
    /// The person has to sign in. With the server's word on where, if it
    /// gave one.
    SignIn(Option<String>),
    Other(String),
}

/// What it takes to start a server.
pub(super) struct Start<'a> {
    pub tool: &'a OwnTool,
    pub secrets: &'a Secrets,
    pub env: Vec<(String, String)>,
    pub home: &'a Path,
    /// It is for a chat whose person can answer on their phone.
    pub signs: bool,
    /// It is thirdhand, which is joined instead of started.
    #[cfg(unix)]
    pub thirdhand: Option<&'a Thirdhand>,
    /// It is known to speak only older versions.
    pub old: bool,
    /// Holds the person's sign-in, if they have one.
    pub auth: Option<AuthClient<reqwest::Client>>,
    /// Told the process ID at once: who it stands for is settled there.
    pub register: &'a (dyn Fn(u32) -> Option<Registered> + Sync),
    pub tasks: &'a Tasks,
}

/// A question of a server's for the person, asked while a call runs.
pub(super) struct Question {
    pub asks: ElicitRequestParams,
    pub answer: oneshot::Sender<ElicitResult>,
}

/// Where what a server says about one call goes.
struct Follower {
    progress: mpsc::Sender<Update>,
    questions: mpsc::Sender<Question>,
}

/// What a connection's handler and its calls share.
#[derive(Default)]
struct Shared {
    calls: tokio::sync::Mutex<HashMap<ProgressToken, Follower>>,
    tools_changed: Notify,
    signs: bool,
    /// What it said of questions for a phone.
    over: super::signed::Over,
    /// Takes what it started with out of what it says.
    blank: Blank,
}

impl Shared {
    fn of(start: &Start<'_>) -> Arc<Self> {
        Arc::new(Self {
            blank: Blank::of(start.secrets),
            signs: start.signs,
            ..Self::default()
        })
    }
}

struct Handler(Arc<Shared>);

impl Handler {
    /// The window that `meta` says is open.
    fn window(&self, meta: &Value) -> Option<Window> {
        let said = &meta[ASKED_IN_WINDOW];
        let why = self.0.blank.line(said["why"].as_str()?, 300);
        Some(Window::new(why, said["seconds"].as_u64()?))
    }
}

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        capabilities.elicitation = Some(
            ElicitationCapability::new()
                .with_form(Default::default())
                .with_url(Default::default()),
        );
        let can = [super::person::MARK, super::person::PLANS].into_iter();
        let can = can.chain(self.0.signs.then_some(super::signed::SIGNS));
        let can = can.map(|name| (name.to_owned(), Default::default()));
        capabilities.extensions = Some(can.collect());
        let me = Implementation::new("purepoint", pu_core::VERSION).with_title("PurePoint");
        ClientConfig::new(capabilities, me)
    }

    async fn on_progress(
        &self,
        said: ProgressNotificationParam,
        context: NotificationContext<RoleClient>,
    ) {
        let calls = self.0.calls.lock().await;
        if let Some(call) = calls.get(&said.progress_token) {
            let _ = call.progress.try_send(Update {
                progress: said.progress,
                total: said.total,
                message: said.message.map(|it| self.0.blank.line(&it, 300)),
                // rmcp takes it out of what is said, and leaves it among the
                // extensions: `context.meta` is empty for a notification.
                window: context
                    .extensions
                    .get::<NotificationMetaObject>()
                    .and_then(|meta| self.window(&json!(meta))),
            });
        }
    }

    /// A server from before 2026-07-28 asks in the middle of a call, and
    /// doesn't say of which.
    async fn create_elicitation(
        &self,
        mut asks: ElicitRequestParams,
        context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        // rmcp takes it out, and with it whom the question is for.
        let meta = asks.meta_mut().get_or_insert_default();
        meta.extend(context.meta.clone());
        let (answer, answered) = oneshot::channel();
        let only = {
            let calls = self.0.calls.lock().await;
            let mut calls = calls.values();
            calls
                .next()
                .filter(|_| calls.next().is_none())
                .map(|call| call.questions.clone())
        };
        let question = Question { asks, answer };
        // Never put to a person who didn't ask for what it is about.
        if only.is_none_or(|call| call.try_send(question).is_err()) {
            return Ok(ElicitResult::new(ElicitationAction::Decline));
        }
        tokio::select! {
            answer = answered => Ok(answer.unwrap_or(ElicitResult::new(ElicitationAction::Cancel))),
            () = context.ct.cancelled() => Ok(ElicitResult::new(ElicitationAction::Cancel)),
        }
    }

    async fn on_custom_notification(
        &self,
        said: CustomNotification,
        _context: NotificationContext<RoleClient>,
    ) {
        if self.0.signs && said.method == super::signed::ENDED_NOW {
            self.0.over.note(said.params.as_ref());
        }
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.0.tools_changed.notify_one();
    }
}

/// The end of what a process printed as errors.
#[derive(Clone, Default)]
pub(super) struct LastWords(Arc<Mutex<Said>>);

#[derive(Clone, Default)]
struct Said {
    bytes: VecDeque<u8>,
    /// Something came before them.
    lacks_start: bool,
    /// Nothing comes after them. Until then, the last may be half of a secret.
    has_ended: bool,
}

impl LastWords {
    pub(super) async fn listen(self, mut from: impl AsyncRead + Unpin) {
        let mut some = [0; 4096];
        while let Ok(read) = from.read(&mut some).await {
            let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if read == 0 {
                last.has_ended = true;
                return;
            }
            last.bytes.extend(&some[..read]);
            let extra = last.bytes.len().saturating_sub(LAST_WORDS);
            last.bytes.drain(..extra);
            last.lacks_start |= extra > 0;
        }
    }

    pub(super) fn text(&self, blank: &Blank) -> String {
        let last = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let lacks = Lacks {
            start: last.lacks_start,
            end: !last.has_ended,
        };
        let bytes = Vec::from(last.bytes);
        // Before anything else is cut: a secret can have more than one line.
        let said = blank.part(&String::from_utf8_lossy(&bytes), lacks);
        // Its first line may lack its beginning. It goes, unless there is no
        // other.
        let rest = said.split_once('\n').map(|(_, rest)| rest);
        let rest = rest.filter(|rest| lacks.start && !rest.trim().is_empty());
        let said = clean::text(rest.unwrap_or(&said), usize::MAX);
        // What went wrong comes last.
        let lines: Vec<_> = said
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let last = lines[lines.len().saturating_sub(6)..].join(" ");
        let last = blank.line(&last, usize::MAX);
        match last.char_indices().rev().nth(599) {
            Some((at, _)) if at > 0 => format!("…{}", &last[at..]),
            _ => last,
        }
    }
}

/// Comes after what was read so far: nobody knows yet what follows it.
#[cfg(test)]
pub(super) struct GoesOn;

#[cfg(test)]
impl AsyncRead for GoesOn {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _context: &mut std::task::Context<'_>,
        _into: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::Error::other("given up")))
    }
}

type Running = RunningService<RoleClient, Handler>;

/// A server that answers.
pub(super) struct Server {
    peer: Peer<RoleClient>,
    shared: Arc<Shared>,
    /// It speaks only versions from before 2026-07-28.
    pub old: bool,
    used: Mutex<Used>,
    stop: Arc<Notify>,
    ended: watch::Receiver<bool>,
    last_words: LastWords,
}

struct Used {
    calls: usize,
    at: Instant,
}

impl Server {
    /// Start or connect to it, and settle on a version.
    pub async fn start(start: Start<'_>) -> Result<Self, Failure> {
        let limit = tokio::time::timeout(START_WITHIN, Self::connect(&start));
        let server = limit.await.unwrap_or_else(|_| {
            Err(Failure::Other(format!(
                "it didn't answer within {} s",
                START_WITHIN.as_secs()
            )))
        });
        match server {
            Ok(server) => Ok(server),
            Err(Failure::Other(why)) => Err(Failure::Other(without(start.secrets, &why))),
            Err(failure) => Err(failure),
        }
    }

    async fn connect(start: &Start<'_>) -> Result<Self, Failure> {
        #[cfg(unix)]
        if let Some(thirdhand) = start.thirdhand {
            return joined(start, thirdhand).await;
        }
        match &start.tool.runs {
            Runs::Server {
                command,
                args,
                folder,
                #[cfg(target_os = "macos")]
                env,
                ..
            } => {
                let process = Process {
                    command: filled(command, start.secrets)?,
                    args: args
                        .iter()
                        .map(|arg| filled(arg, start.secrets))
                        .collect::<Result<_, _>>()?,
                    folder: folder
                        .as_ref()
                        .map(|folder| filled(folder, start.secrets))
                        .transpose()?,
                    #[cfg(target_os = "macos")]
                    secrets: super::takes_a_pipe(&start.tool.runs).then(|| {
                        let its = env.iter().filter_map(|it| start.secrets.get_key_value(it));
                        let its = its.map(|(name, value)| (name.clone(), value.expose().into()));
                        serde_json::Value::Object(its.collect()).to_string()
                    }),
                };
                let first = process.serve(start, start.old).await;
                match first {
                    // Some end at a message they don't know, which is how a
                    // newer version begins.
                    Err(Died { on_first: true, .. }) if !start.old => {
                        process.serve(start, true).await
                    }
                    first => first,
                }
                .map_err(|died| Failure::Other(died.why))
            }
            Runs::Web { url, .. } => web(start, url).await,
            Runs::Program { .. } => Err(Failure::Other("it is a program, not a server".into())),
        }
    }

    fn new(
        running: Running,
        shared: Arc<Shared>,
        last_words: LastWords,
        tasks: &Tasks,
        end: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        let peer = running.peer().clone();
        let version = peer.peer_info().map(|info| info.protocol_version.clone());
        let old = version.is_some_and(|version| version < ProtocolVersion::V_2026_07_28);
        let stop = Arc::new(Notify::new());
        let (gone, ended) = watch::channel(false);
        let stopped = Arc::clone(&stop);
        let closing = tasks.closing.clone();
        tasks.tracker.spawn(async move {
            let cancel = running.cancellation_token();
            let stopped = async {
                tokio::select! {
                    () = stopped.notified() => {}
                    () = closing.cancelled() => {}
                }
            };
            let mut waiting = std::pin::pin!(running.waiting());
            tokio::select! {
                _ = &mut waiting => {}
                () = stopped => {
                    cancel.cancel();
                    // A remote session is ended with a request of its own.
                    let _ = tokio::time::timeout(Duration::from_secs(3), waiting).await;
                }
            }
            end.await;
            gone.send_replace(true);
        });
        Self {
            peer,
            shared,
            old,
            used: Mutex::new(Used {
                calls: 0,
                at: Instant::now(),
            }),
            stop,
            ended,
            last_words,
        }
    }

    /// `text` without the secrets it was given.
    pub fn public(&self, text: &str) -> String {
        self.shared.blank.text(text)
    }

    /// `said` without them.
    pub fn public_value(&self, mut said: Value) -> Value {
        self.shared.blank.value(&mut said);
        said
    }

    /// Whether it was told that the person can answer on their phone.
    pub fn signs(&self) -> bool {
        self.shared.signs
    }

    /// Which of those questions are over.
    pub fn over(&self) -> &super::signed::Over {
        &self.shared.over
    }

    pub fn has_ended(&self) -> bool {
        self.peer.is_transport_closed()
    }

    /// Completes once it has ended.
    pub async fn gone(&self) {
        let _ = self.ended.clone().wait_for(|ended| *ended).await;
    }

    /// End it, with every call it still has.
    pub fn stop(&self) {
        self.stop.notify_one();
    }

    fn used(&self) -> MutexGuard<'_, Used> {
        self.used.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How long it has had nothing to do.
    pub fn idle(&self) -> Duration {
        let used = self.used();
        match used.calls {
            0 => used.at.elapsed(),
            _ => Duration::ZERO,
        }
    }

    pub fn calls(&self) -> usize {
        self.used().calls
    }

    /// Whether it says that it uses the apps here.
    pub fn uses_computer(&self) -> bool {
        let info = self.peer.peer_info();
        let extensions = info.and_then(|info| info.capabilities.extensions.clone());
        extensions.is_some_and(|all| all.contains_key(super::computer::USES))
    }

    /// What the person is told if it is too old for PurePoint.
    pub fn too_old(&self) -> Option<String> {
        let info = self.peer.peer_info().filter(|_| self.uses_computer())?;
        let said = info.server_info.as_ref()?;
        super::computer::too_old(&said.name, &said.version)
    }

    /// Its tools, and how many can't be used.
    pub async fn tools(&self) -> Result<(Vec<Value>, usize), Failure> {
        // It may have none, and only give prompts, say.
        let info = self.peer.peer_info();
        if info.is_some_and(|info| info.capabilities.tools.is_none()) {
            return Ok((Vec::new(), 0));
        }
        let list = self.peer.list_all_tools_with_max_pages(MOST_PAGES);
        match tokio::time::timeout(LIST_WITHIN, list).await {
            Ok(Ok(listed)) => {
                let all = listed.items.into_iter();
                let all = all.filter_map(|tool| self.shared.blank.said(tool));
                let (tools, left_out) = clean::tools(all.collect());
                let tools = tools.into_iter().map(|tool| self.public_value(tool));
                Ok((tools.collect(), left_out))
            }
            Ok(Err(error)) if error.is_authorization_required() => {
                Err(Failure::SignIn(error.auth_challenge().map(str::to_owned)))
            }
            Ok(Err(error)) => Err(Failure::Other(self.say("it didn't list its tools", &error))),
            Err(_) => Err(Failure::Other("it took too long to list its tools".into())),
        }
    }

    /// Tells of changes of its tools from now on, without keeping it running.
    /// What they are has to be asked after this.
    pub async fn changes(&self) -> Changes {
        let says = self.peer.peer_info().is_some_and(|info| {
            let tools = info.capabilities.tools.as_ref();
            tools.is_some_and(|tools| tools.list_changed == Some(true))
        });
        let mut changes = Changes {
            peer: (!self.old && says).then(|| self.peer.clone()),
            listening: None,
            again: LISTEN_AGAIN,
            shared: Arc::clone(&self.shared),
            ended: self.ended.clone(),
        };
        changes.listen().await;
        changes
    }

    /// Call a tool, with `meta` beside what is always there. What this returns is followed with [`Call::next`], and
    /// cancels the call when dropped.
    pub async fn call(
        self: &Arc<Self>,
        params: CallToolRequestParams,
        meta: Option<serde_json::Map<String, Value>>,
        limit: Duration,
    ) -> Result<Call, ServiceError> {
        let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
        let mut options = PeerRequestOptions::no_options();
        options.meta = meta.map(|meta| RequestMetaObject(MetaObject(meta)));
        let (progress, updates) = mpsc::channel(PROGRESS_ROOM);
        let (questions, asked) = mpsc::channel(1);
        // Held until the call is known: its first progress waits for that.
        let mut calls = self.shared.calls.lock().await;
        let handle = self.peer.send_cancellable_request(request, options).await?;
        let follower = Follower {
            progress,
            questions,
        };
        calls.insert(handle.progress_token.clone(), follower);
        drop(calls);
        self.used().calls += 1;
        Ok(Call {
            end: End {
                server: Arc::clone(self),
                token: handle.progress_token.clone(),
                id: handle.id.clone(),
                answered: AtomicBool::new(false),
            },
            handle,
            updates,
            asked,
            left: limit,
            windows: 0,
        })
    }

    /// Ask it something that is no tool, and what it says to that within
    /// `limit`. Cancelled when dropped.
    pub async fn ask(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, String> {
        let request = CustomRequest::new(method, Some(params));
        let request = ClientRequest::CustomRequest(request);
        let options = PeerRequestOptions::no_options();
        let sent = self.peer.send_cancellable_request(request, options).await;
        let mut sent = sent.map_err(|_| "it ended".to_owned())?;
        self.used().calls += 1;
        let end = End {
            server: Arc::clone(self),
            token: sent.progress_token.clone(),
            id: sent.id.clone(),
            answered: AtomicBool::new(false),
        };
        let said = tokio::time::timeout(limit, &mut sent.rx).await;
        let said = said.map_err(|_| "it took too long".to_owned())?;
        end.answered.store(true, Ordering::Relaxed);
        match said {
            Ok(Ok(said)) => Ok(self.public_value(json!(said))),
            Ok(Err(ServiceError::McpError(error))) => {
                Err(self.public(&clean::line(&error.message, 400)))
            }
            _ => Err("it ended".to_owned()),
        }
    }

    /// `what` happened, and why as far as anyone knows.
    fn say(&self, what: &str, error: &ServiceError) -> String {
        let last = self.last_words();
        match last.as_str() {
            "" => self.shared.blank.line(&format!("{what}: {error}"), 800),
            last => format!("{what}: {last}"),
        }
    }

    async fn cancelled(&self, id: RequestId) {
        let why = "nobody waits for it any more".to_owned();
        let told = CancelledNotificationParam::new(Some(id), Some(why));
        let _ = self.peer.notify_cancelled(told).await;
    }

    pub fn last_words(&self) -> String {
        self.last_words.text(&self.shared.blank)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.notify_one();
    }
}

pub(super) struct Changes {
    /// Set when it takes a request to be told.
    peer: Option<Peer<RoleClient>>,
    listening: Option<Subscription>,
    again: Duration,
    shared: Arc<Shared>,
    ended: watch::Receiver<bool>,
}

impl Changes {
    async fn listen(&mut self) {
        let Some(peer) = &self.peer else { return };
        let filter = SubscriptionFilter::builder().tools_list_changed().build();
        let listening = tokio::time::timeout(LISTEN_WITHIN, peer.listen(filter)).await;
        self.listening = listening.ok().and_then(Result::ok);
    }

    /// Completes when its tools changed or may have, or with `false` once it
    /// ended.
    pub async fn next(&mut self) -> bool {
        let mut ended = self.ended.clone();
        let shared = Arc::clone(&self.shared);
        tokio::select! {
            () = self.told() => true,
            () = shared.tools_changed.notified() => true,
            _ = ended.wait_for(|ended| *ended) => false,
        }
    }

    async fn told(&mut self) {
        if self.peer.is_none() {
            return std::future::pending().await;
        }
        if let Some(listening) = &mut self.listening {
            if matches!(listening.next().await, Ok(Some(_))) {
                self.again = LISTEN_AGAIN;
                return;
            }
            self.listening = None;
        }
        // The stream broke off, as one over the web may at any time.
        while self.listening.is_none() {
            tokio::time::sleep(self.again).await;
            self.again = (self.again * 2).min(LISTEN_AGAIN_MOST);
            self.listen().await;
        }
        // Something may have changed in between.
    }
}

/// A call that is under way.
pub(super) struct Call {
    handle: RequestHandle<RoleClient>,
    updates: mpsc::Receiver<Update>,
    asked: mpsc::Receiver<Question>,
    /// How long it may still take. The person's time doesn't count.
    left: Duration,
    /// How many windows it asked in.
    windows: usize,
    end: End,
}

/// What a call came to, or what it needs to go on.
pub(super) enum Next {
    Answered(ServerResult),
    Refused(ErrorData),
    Asks(Question),
    /// The person has to sign in first.
    SignIn,
    /// It took all its time.
    TooSlow,
    /// The server is gone, and may have done it or not.
    Lost,
}

/// Tells the server when nobody waits for the answer any more.
struct End {
    server: Arc<Server>,
    token: ProgressToken,
    id: RequestId,
    answered: AtomicBool,
}

/// A question that a server put in its answer to a request, which so is over,
/// and its window may stand there still. Dropped before the call goes on, it
/// tells the server that nobody answers any more.
pub(super) struct Open {
    server: Arc<Server>,
    id: Option<RequestId>,
}

impl Open {
    /// The call goes on.
    pub fn answered(mut self) {
        self.id = None;
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let server = Arc::clone(&self.server);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { server.cancelled(id).await });
        }
    }
}

impl Drop for End {
    fn drop(&mut self) {
        let (server, token) = (Arc::clone(&self.server), self.token.clone());
        let cancel = (!self.answered.load(Ordering::Relaxed)).then(|| self.id.clone());
        {
            let mut used = server.used();
            used.calls -= 1;
            used.at = Instant::now();
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            server.shared.calls.lock().await.remove(&token);
            if let Some(id) = cancel {
                server.cancelled(id).await;
            }
        });
    }
}

impl Call {
    /// Wait for what comes next, telling `report` how far it is. Its time runs
    /// only from when `starts` completes.
    pub async fn next(
        &mut self,
        report: &mut (dyn FnMut(Update) + Send),
        starts: impl Future<Output = ()>,
    ) -> Next {
        tokio::pin!(starts);
        let mut waits = true;
        let due = tokio::time::sleep(self.left);
        tokio::pin!(due);
        let next = loop {
            tokio::select! {
                biased;
                Some(mut update) = self.updates.recv() => {
                    // Of no other tool the chat says that.
                    let told = self.windows < MOST_WINDOWS && self.end.server.uses_computer();
                    update.window = update.window.filter(|_| told);
                    if let Some(window) = &update.window {
                        self.windows += 1;
                        let answered = Instant::now() + at_the_window(window);
                        let until = answered.max(due.deadline());
                        due.as_mut().reset(until);
                    }
                    report(update);
                }
                answer = &mut self.handle.rx => {
                    self.end.answered.store(true, Ordering::Relaxed);
                    break match answer {
                        Ok(Ok(result)) => Next::Answered(result),
                        Ok(Err(ServiceError::McpError(error))) => Next::Refused(error),
                        Ok(Err(ServiceError::TransportClosed)) | Err(_) => Next::Lost,
                        Ok(Err(error)) if error.is_authorization_required() => Next::SignIn,
                        Ok(Err(error)) => Next::Refused(ErrorData::internal_error(
                            // Cut once no secret is in it.
                            clean::line(&error.to_string(), usize::MAX),
                            None,
                        )),
                    };
                }
                Some(question) = self.asked.recv() => break Next::Asks(question),
                () = &mut starts, if waits => {
                    waits = false;
                    let until = (Instant::now() + self.left).max(due.deadline());
                    due.as_mut().reset(until);
                }
                () = &mut due, if !waits => break Next::TooSlow,
            }
        };
        if waits {
            return next;
        }
        self.left = due.deadline().saturating_duration_since(Instant::now());
        next
    }

    pub fn server(&self) -> &Arc<Server> {
        &self.end.server
    }

    /// The question it was answered with.
    pub fn question(&self) -> Open {
        Open {
            server: Arc::clone(&self.end.server),
            id: Some(self.end.id.clone()),
        }
    }
}

fn filled(text: &str, secrets: &Secrets) -> Result<String, Failure> {
    fill(text, secrets).map_err(|name| Failure::Other(format!("`{name}` has no value")))
}

fn mode(old: bool) -> ClientLifecycleMode {
    match old {
        true => ClientLifecycleMode::Initialize,
        false => ClientLifecycleMode::Auto {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            legacy_version: Some(ProtocolVersion::V_2025_11_25),
        },
    }
}

struct Process {
    command: String,
    args: Vec<String>,
    folder: Option<String>,
    /// What goes into a pipe, for one that takes its secrets there.
    #[cfg(target_os = "macos")]
    secrets: Option<String>,
}

/// A server's process that didn't come to answer.
struct Died {
    why: String,
    /// At the first thing it was told.
    on_first: bool,
}

impl Process {
    async fn serve(&self, start: &Start<'_>, old: bool) -> Result<Server, Died> {
        let died = |why: String| Died {
            why,
            on_first: false,
        };
        let folder = match &self.folder {
            Some(folder) => super::expand(folder, start.home),
            None => start.home.to_owned(),
        };
        let spawn = || {
            super::spawn(
                &self.command,
                &self.args,
                &start.env,
                &folder,
                AgentStream::Piped,
            )
        };
        #[cfg(target_os = "macos")]
        let (started, secretly) = match &self.secrets {
            Some(secrets) => super::app_store::spawn(&self.args, &start.env, &folder)
                .map(|(started, pipe)| (started, Some((pipe, secrets.clone())))),
            None => spawn().map(|started| (started, None)),
        }
        .map_err(died)?;
        #[cfg(not(target_os = "macos"))]
        let started = spawn().map_err(died)?;
        let (mut child, containment) = started;
        let pid = child.id().unwrap_or(0);
        let registered = (start.register)(pid);
        let last_words = LastWords::default();
        let (input, output, errors) = (
            child.stdin.take().expect("piped"),
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let listening = tokio::spawn(last_words.clone().listen(errors));
        let shared = Shared::of(start);
        let transport =
            AsyncRwTransport::new_client(output, input).with_max_line_length(LONGEST_LINE);
        // Ends it wherever this stops, also when the wait for it is given up.
        let ends = Box::pin(async move {
            end_with_descendants(&mut child, pid).await;
            drop((containment, registered));
            listening.abort();
        });
        let end = Ending(Some(ends), start.tasks.clone());
        #[cfg(target_os = "macos")]
        if let Some((pipe, secrets)) = secretly
            && let Err(why) = pipe.give(pid, secrets).await
        {
            // What it had to say may come after it ended.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let last = last_words.text(&shared.blank);
            end.now().await;
            return Err(died(match last.as_str() {
                "" => format!("it was given no secrets: {why}"),
                last => format!("it didn't start: {last}"),
            }));
        }
        let seen = Arc::clone(&shared);
        let served =
            serve_client_with_lifecycle(Handler(Arc::clone(&shared)), transport, mode(old)).await;
        match served {
            Ok(running) => Ok(Server::new(
                running,
                shared,
                last_words,
                start.tasks,
                end.now(),
            )),
            Err(error) => {
                // What it had to say may come after it closed its output.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let why = match last_words.text(&seen.blank).as_str() {
                    "" => seen.blank.line(&format!("it didn't start: {error}"), 800),
                    last => format!("it didn't start: {last}"),
                };
                let on_first = matches!(
                    error,
                    ClientInitializeError::ConnectionClosed(_)
                        | ClientInitializeError::TransportError { .. }
                );
                end.now().await;
                Err(Died { why, on_first })
            }
        }
    }
}

/// The end of a process, run in a task of its own if it is dropped before.
struct Ending(
    Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
    Tasks,
);

impl Ending {
    fn now(mut self) -> impl Future<Output = ()> + Send + 'static {
        let end = self.0.take();
        async move {
            if let Some(end) = end {
                end.await;
            }
        }
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        if let (Some(end), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current()) {
            self.1.tracker.spawn_on(end, &runtime);
        }
    }
}

/// Only to the same place: a redirect elsewhere would take the secrets along.
pub(super) fn http_client() -> Result<reqwest::Client, String> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let same = attempt
            .previous()
            .last()
            .is_some_and(|from| from.origin() == attempt.url().origin());
        // Any other kind turns a message into a GET without it.
        let kept = matches!(attempt.status().as_u16(), 307 | 308);
        match same && kept && attempt.previous().len() < 10 {
            true => attempt.follow(),
            false => attempt.stop(),
        }
    });
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // An answer that ends early otherwise stalls the next request.
        .pool_max_idle_per_host(0)
        .redirect(policy)
        .build()
        .map_err(|error| error.to_string())
}

/// thirdhand, by its socket.
#[cfg(unix)]
async fn joined(start: &Start<'_>, thirdhand: &Thirdhand) -> Result<Server, Failure> {
    let socket = thirdhand.join().await.map_err(Failure::Other)?;
    let (output, input) = socket.into_split();
    let shared = Shared::of(start);
    let transport = AsyncRwTransport::new_client(output, input).with_max_line_length(LONGEST_LINE);
    let handler = Handler(Arc::clone(&shared));
    match serve_client_with_lifecycle(handler, transport, mode(start.old)).await {
        Ok(running) => Ok(Server::new(
            running,
            shared,
            LastWords::default(),
            start.tasks,
            async {},
        )),
        Err(error) => Err(Failure::Other(clean::line(
            &format!("it didn't answer: {error}"),
            800,
        ))),
    }
}

async fn web(start: &Start<'_>, url: &str) -> Result<Server, Failure> {
    let other = |why: String| Failure::Other(why);
    let mut headers = HashMap::new();
    let Runs::Web { headers: names, .. } = &start.tool.runs else {
        return Err(other("it has no address".into()));
    };
    for name in names {
        let value = start
            .secrets
            .get(name)
            .ok_or_else(|| other(format!("`{name}` has no value")))?;
        let name: HeaderName = name
            .parse()
            .map_err(|_| other(format!("`{name}` is no header")))?;
        let mut value = HeaderValue::from_str(value.expose())
            .map_err(|_| other(format!("the value of `{name}` can't be sent")))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    let config = StreamableHttpClientTransportConfig::with_uri(filled(url, start.secrets)?)
        .custom_headers(headers)
        .max_json_response_size(LONGEST_LINE)
        .max_sse_event_size(LONGEST_LINE);
    let client = http_client().map_err(other)?;
    let shared = Shared::of(start);
    let (handler, seen) = (Handler(Arc::clone(&shared)), Arc::clone(&shared));
    let served = match start.auth.clone() {
        Some(client) => {
            let transport = StreamableHttpClientTransport::with_client(client, config);
            serve_client_with_lifecycle(handler, transport, mode(start.old)).await
        }
        None => {
            let transport = StreamableHttpClientTransport::with_client(client, config);
            serve_client_with_lifecycle(handler, transport, mode(start.old)).await
        }
    };
    match served {
        Ok(running) => Ok(Server::new(
            running,
            shared,
            LastWords::default(),
            start.tasks,
            async {},
        )),
        Err(error) if error.is_authorization_required() => {
            Err(Failure::SignIn(error.auth_challenge().map(str::to_owned)))
        }
        Err(error) => {
            let why = format!("it can't be reached: {}", root_cause(&error));
            Err(other(seen.blank.line(&why, 600)))
        }
    }
}

/// The innermost reason, which says most: no such host, connection refused.
/// The library names its own parts around it and doesn't link them.
fn root_cause(error: &ClientInitializeError) -> String {
    let mut last: &(dyn std::error::Error + 'static) = match error {
        ClientInitializeError::TransportError { error, .. } => error.error.as_ref(),
        other => other,
    };
    if let Some(StreamableHttpError::Client(error)) =
        last.downcast_ref::<StreamableHttpError<reqwest::Error>>()
    {
        last = error;
    }
    while let Some(inner) = last.source() {
        last = inner;
    }
    last.to_string()
}

#[cfg(test)]
mod tests {
    use pu_core::protocol::Secret;

    use super::*;

    #[tokio::test]
    async fn given_one_long_line_of_errors_should_show_its_end_and_no_part_of_a_secret() {
        let secrets = [("K".to_owned(), Secret::new("sesame-open"))].into();
        let blank = Blank::of(&secrets);
        let begins_with = "sesame-open";
        for before in 0..14 {
            let begins = format!("{}sesame-open", "1".repeat(before));
            let ends = " it broke at line 5";
            let room = "0".repeat(LAST_WORDS - begins.len() - ends.len());
            for (more, last) in [("", ""), ("sesa", ""), ("", "\n")] {
                let printed = format!("{more}{begins}{room}{ends}{last}");
                let words = LastWords::default();
                words.clone().listen(printed.as_bytes()).await;
                let told = words.text(&blank);
                assert!(told.ends_with("it broke at line 5"), "{told}");
                let told = told.replace("[saved value of K, not shown]", "");
                assert!(!told.contains(['s', 'm', 'p']), "{told}");
            }
        }
        // It goes on, and stopped anywhere.
        for end in 0..=begins_with.len() {
            for before in ["", "it began\n", &"0".repeat(LAST_WORDS)] {
                let words = LastWords::default();
                let printed = format!("{before}key: {}", &begins_with[..end]);
                words.clone().listen(printed.as_bytes().chain(GoesOn)).await;
                let told = words.text(&blank);
                let told = told.replace("[saved value of K, not shown]", "");
                assert!(told.trim_end().ends_with("key:"), "{told}");
            }
        }
        // Where it has lines, the first goes whole.
        let words = LastWords::default();
        let printed = format!("{}\nit broke", "x".repeat(LAST_WORDS));
        words.clone().listen(printed.as_bytes()).await;
        assert_eq!(words.text(&blank), "it broke");
    }

    /// Longer than all that is kept: it may hide its own line, not what went
    /// wrong.
    #[tokio::test]
    async fn given_a_secret_longer_than_what_is_kept_should_still_show_what_went_wrong() {
        let secret = "sesame-open-".repeat(420);
        let blank = Blank::of(&[("K".to_owned(), Secret::new(secret.clone()))].into());
        for at in [0, 1, 1000, secret.len() - 1] {
            let printed = format!("key {}\n{}it broke", &secret[at..], "it tried\n".repeat(20));
            let words = LastWords::default();
            words.clone().listen(printed.as_bytes()).await;
            let told = words.text(&blank);
            assert!(told.ends_with("it tried it broke"), "from {at}: {told}");
            assert!(!told.contains("same"), "from {at}: {told}");
        }
        let words = LastWords::default();
        let printed = "it tried\n".repeat(LAST_WORDS / 4) + "it broke";
        words.clone().listen(printed.as_bytes()).await;
        assert!(words.text(&blank).ends_with("it tried it broke"));
    }

    #[tokio::test]
    async fn given_a_secret_of_several_lines_should_show_no_part_wherever_the_errors_begin() {
        let lines = ["sesame", "open-the-door", "now"];
        let secret = lines.join("\n");
        let blank = Blank::of(&[("K".to_owned(), Secret::new(secret.clone()))].into());
        for at in 0..=secret.len() {
            // Empty lines aren't shown, so all the others are.
            let ends = "it broke";
            let room = "\n".repeat(LAST_WORDS - (secret.len() - at) - ends.len());
            let words = LastWords::default();
            let printed = format!("{secret}{room}{ends}");
            words.clone().listen(printed.as_bytes()).await;
            let told = words.text(&blank);
            assert!(told.ends_with("it broke"), "from {at}: {told}");
            let part = lines.iter().find(|it| told.contains(&it[it.len() - 3..]));
            assert_eq!(part, None, "from {at}: {told}");
        }
    }
}

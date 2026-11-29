//! Hosts agents the daemon drives over a structured protocol instead of a
//! terminal.
//!
//! One [`ChatSession`] per chat agent. It owns the conversation state, starts
//! the agent's process on demand with piped stdio, writes the driver's frames
//! to its stdin and feeds each stdout line back to the driver. The process is
//! disposable: it is stopped when idle and reopened from the agent's own
//! session ID on the next message.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use pu_core::conversation::{
    Conversation, Decision, Driver, DriverError, DriverKind, Effect, Event, ItemBody, ItemStatus,
    NoticeLevel, OpenOptions, PermissionMode, SendIds, Snapshot, Thread, driver,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};

/// How long a process with nothing to do is kept before it is stopped.
const IDLE_STOP: Duration = Duration::from_secs(15 * 60);
const STOP_GRACE: Duration = Duration::from_secs(3);
const STDERR_TAIL_LINES: usize = 20;
/// A single frame larger than this is skipped.
const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(150);
/// How long to keep reading stdout after the agent has exited.
const EXIT_DRAIN: Duration = Duration::from_millis(200);

/// Everything needed to start the agent's process.
#[derive(Debug, Clone)]
pub struct Launch {
    pub kind: DriverKind,
    pub command: String,
    /// Args before the driver's own.
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub permission: PermissionMode,
    pub model: Option<String>,
    /// A session ID chosen at spawn, for agents that accept one.
    pub session_id: Option<String>,
}

/// One change, with the revision the conversation reached by applying it.
#[derive(Debug, Clone)]
pub struct Update {
    pub revision: u64,
    pub event: Event,
}

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("could not start the agent: {0}")]
    Spawn(String),
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error("no turn is running")]
    NotRunning,
}

/// How a process opens the agent's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenPlan {
    /// Reopen the session the conversation already has.
    Resume,
    /// Start a session. `new_id` drops the ID chosen at spawn, because the
    /// agent could not reopen the session that ID named.
    Fresh { new_id: bool },
}

struct Process {
    driver: Box<dyn Driver>,
    /// Frames for the agent's stdin. A writer task owns the pipe, so a
    /// hung agent can never block the session behind a full pipe.
    stdin: mpsc::UnboundedSender<Vec<u8>>,
    pid: u32,
    plan: OpenPlan,
    /// The agent produced conversation content, so its session is real.
    opened: bool,
}

/// How to stop the running process, kept outside the session lock so a stop
/// never waits behind anything else.
struct Control {
    stop: Option<oneshot::Sender<()>>,
    done: watch::Receiver<bool>,
}

struct Inner {
    conversation: Conversation,
    process: Option<Process>,
    generation: u64,
    last_activity: Instant,
    /// Set when the last process could not open the session, so the next
    /// one tries the other way instead of failing the same way forever.
    next_open: Option<OpenPlan>,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

/// The few facts status reports need, readable without awaiting.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub running: bool,
    pub turn_id: Option<String>,
    /// How the last turn ended, when none is running.
    pub outcome: Option<pu_core::conversation::TurnStatus>,
    /// Pending requests: ID and whether each is a question.
    pub requests: Vec<(String, bool)>,
    pub native_session_id: Option<String>,
    pub revision: u64,
}

impl Summary {
    fn of(snapshot: &Snapshot) -> Self {
        let turn = snapshot.turn.as_ref();
        Self {
            running: snapshot.is_running(),
            turn_id: turn.map(|t| t.id.clone()),
            outcome: turn
                .map(|t| t.status)
                .filter(|s| *s != pu_core::conversation::TurnStatus::Running),
            requests: snapshot
                .requests
                .iter()
                .map(|r| {
                    (
                        r.id.clone(),
                        r.kind == pu_core::conversation::RequestKind::Question,
                    )
                })
                .collect(),
            native_session_id: snapshot.thread.native_session_id.clone(),
            revision: snapshot.revision,
        }
    }
}

/// Where a conversation is saved. One writer task takes the newest snapshot,
/// so saves never land out of order, and it alone touches the file.
struct Store {
    latest: watch::Sender<Option<Arc<Snapshot>>>,
    /// The agent was killed: the file is deleted and never written again.
    forgotten: Arc<AtomicBool>,
}

pub struct ChatSession {
    pub agent_id: String,
    pub project_root: String,
    summary: StdMutex<Summary>,
    launch: Launch,
    store: Option<Store>,
    control: StdMutex<Option<Control>>,
    inner: Mutex<Inner>,
    updates: broadcast::Sender<Update>,
    /// Called when the turn state or pending requests change.
    on_change: Notify,
}

impl ChatSession {
    pub fn new(
        agent_id: &str,
        project_root: &str,
        launch: Launch,
        stored: Option<Snapshot>,
        store: Option<PathBuf>,
        on_change: Notify,
    ) -> Arc<Self> {
        let capabilities = driver::open(launch.kind, OpenOptions::default()).capabilities();
        let conversation = match stored {
            Some(snapshot) => Conversation::from_snapshot(snapshot),
            None => Conversation::new(
                agent_id,
                Thread {
                    driver: launch.kind,
                    native_session_id: None,
                    model: launch.model.clone(),
                },
                capabilities,
            ),
        };
        let (updates, _) = broadcast::channel(1024);
        let store = store.map(|path| {
            let (latest, mut rx) = watch::channel(None::<Arc<Snapshot>>);
            let forgotten = Arc::new(AtomicBool::new(false));
            let gone = forgotten.clone();
            tokio::spawn(async move {
                while rx.changed().await.is_ok() {
                    // Let a burst of changes settle into one write.
                    tokio::time::sleep(SAVE_DEBOUNCE).await;
                    let snapshot = rx.borrow_and_update().clone();
                    let path = path.clone();
                    let gone = gone.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if gone.load(Ordering::SeqCst) {
                            let _ = std::fs::remove_file(&path);
                            return;
                        }
                        let Some(snapshot) = snapshot else { return };
                        let Ok(bytes) = serde_json::to_vec(&*snapshot) else {
                            return;
                        };
                        if let Some(dir) = path.parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        if let Err(e) = pu_core::private_fs::write_private_file(&path, &bytes) {
                            tracing::warn!(path = %path.display(), "conversation could not be saved: {e}");
                        }
                        // Forgotten while this write was in flight.
                        if gone.load(Ordering::SeqCst) {
                            let _ = std::fs::remove_file(&path);
                        }
                    })
                    .await;
                }
            });
            Store { latest, forgotten }
        });
        Arc::new(Self {
            agent_id: agent_id.to_owned(),
            project_root: project_root.to_owned(),
            summary: StdMutex::new(Summary::of(conversation.snapshot())),
            launch,
            store,
            control: StdMutex::new(None),
            inner: Mutex::new(Inner {
                conversation,
                process: None,
                generation: 0,
                last_activity: Instant::now(),
                next_open: None,
            }),
            updates,
            on_change,
        })
    }

    /// The protocol family, for status evidence.
    pub fn tool(&self) -> &'static str {
        match self.launch.kind {
            DriverKind::Claude => "claude",
            DriverKind::Codex => "codex",
            DriverKind::Acp => "acp",
        }
    }

    pub fn summary(&self) -> Summary {
        self.summary.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub async fn snapshot(&self) -> Snapshot {
        self.inner.lock().await.conversation.snapshot().clone()
    }

    /// The current state and every change after it, with no gap between.
    pub async fn subscribe(&self) -> (Snapshot, broadcast::Receiver<Update>) {
        let inner = self.inner.lock().await;
        (
            inner.conversation.snapshot().clone(),
            self.updates.subscribe(),
        )
    }

    pub async fn pid(&self) -> Option<u32> {
        self.inner.lock().await.process.as_ref().map(|p| p.pid)
    }

    /// Submit a message, starting the agent's process if it is not running.
    /// Returns the ID of the turn the message will run in.
    pub async fn send(self: &Arc<Self>, text: &str) -> Result<String, ChatError> {
        let mut inner = self.inner.lock().await;
        self.ensure_process(&mut inner).await?;
        let ids = SendIds {
            message_id: format!("user-{}", pu_core::id::session_id()),
            turn_id: format!("turn-{}", pu_core::id::session_id()),
        };
        let turn_id = ids.turn_id.clone();
        let effects = inner
            .process
            .as_mut()
            .expect("ensured above")
            .driver
            .send(ids, text)?;
        self.run(&mut inner, effects);
        Ok(turn_id)
    }

    pub async fn interrupt(&self) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        if !inner.conversation.snapshot().is_running() {
            return Err(ChatError::NotRunning);
        }
        let Some(process) = inner.process.as_mut() else {
            return Err(ChatError::NotRunning);
        };
        let effects = process.driver.interrupt();
        self.run(&mut inner, effects);
        Ok(())
    }

    pub async fn respond(&self, request_id: &str, decision: &Decision) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let Some(process) = inner.process.as_mut() else {
            return Err(DriverError::UnknownRequest(request_id.to_owned()).into());
        };
        let effects = process.driver.respond(request_id, decision)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    /// Stop the agent's process and wait for it to go. The conversation and
    /// its resume key are kept.
    pub async fn stop(&self) {
        let done = {
            let mut control = self.control.lock().unwrap_or_else(|e| e.into_inner());
            let Some(control) = control.as_mut() else {
                return;
            };
            if let Some(stop) = control.stop.take() {
                let _ = stop.send(());
            }
            control.done.clone()
        };
        let mut done = done;
        let _ = tokio::time::timeout(STOP_GRACE * 3, done.wait_for(|d| *d)).await;
    }

    /// The agent was killed: delete its saved conversation for good.
    pub fn forget(&self) {
        if let Some(store) = &self.store {
            store.forgotten.store(true, Ordering::SeqCst);
            // Wake the writer, which deletes the file.
            store.latest.send_modify(|_| {});
        }
    }

    async fn ensure_process(self: &Arc<Self>, inner: &mut Inner) -> Result<(), ChatError> {
        if inner.process.is_some() {
            return Ok(());
        }
        let snapshot = inner.conversation.snapshot();
        let native = snapshot
            .thread
            .native_session_id
            .clone()
            .or(self.launch.session_id.clone());
        // A session exists on the agent's side once the agent has said or
        // done something in it; a turn that failed before that left nothing.
        let agent_spoke = snapshot.items.iter().any(|item| {
            !matches!(
                item.body,
                ItemBody::UserMessage { .. } | ItemBody::Notice { .. }
            )
        });
        let plan = inner
            .next_open
            .take()
            .unwrap_or(if agent_spoke && native.is_some() {
                OpenPlan::Resume
            } else {
                OpenPlan::Fresh { new_id: false }
            });
        let (resume, session_id) = match plan {
            OpenPlan::Resume => (native, None),
            OpenPlan::Fresh { new_id: false } => (None, self.launch.session_id.clone()),
            OpenPlan::Fresh { new_id: true } => (
                None,
                self.launch
                    .session_id
                    .as_ref()
                    .map(|_| pu_core::id::session_id()),
            ),
        };
        let mut driver = driver::open(
            self.launch.kind,
            OpenOptions {
                cwd: self.launch.cwd.clone(),
                session_id,
                resume,
                permission: self.launch.permission,
                model: self.launch.model.clone(),
            },
        );
        let mut args = self.launch.args.clone();
        args.extend(driver.launch_args());

        let mut command = agent_command(&self.launch.command, &args, &self.launch.env);
        command
            .current_dir(&self.launch.cwd)
            .env_clear()
            .envs(self.launch.env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in &self.launch.env_remove {
            command.env_remove(key);
        }
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let mut child = command
            .spawn()
            .map_err(|e| ChatError::Spawn(format!("{}: {e}", self.launch.command)))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let pid = child.id().unwrap_or(0);

        let (stop_tx, stop_rx) = oneshot::channel();
        let (done_tx, done_rx) = watch::channel(false);
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel();
        tokio::spawn(write_stdin(stdin, stdin_rx));
        *self.control.lock().unwrap_or_else(|e| e.into_inner()) = Some(Control {
            stop: Some(stop_tx),
            done: done_rx,
        });
        inner.generation += 1;
        inner.last_activity = Instant::now();
        let generation = inner.generation;
        inner.conversation.set_capabilities(driver.capabilities());
        let effects = driver.start();
        inner.process = Some(Process {
            driver,
            stdin: stdin_tx,
            pid,
            plan,
            opened: false,
        });
        self.run(inner, effects);

        let tail = Arc::new(StdMutex::new(VecDeque::new()));
        tokio::spawn(collect_stderr(stderr, tail.clone()));
        tokio::spawn(self.clone().supervise(
            generation,
            child,
            BufReader::new(stdout),
            stop_rx,
            done_tx,
            tail,
        ));
        Ok(())
    }

    /// Queue frames for the agent, apply events, publish what changed.
    /// Never waits: the caller holds the session lock.
    fn run(&self, inner: &mut Inner, effects: Vec<Effect>) {
        let mut persist = false;
        let mut notify = false;
        for effect in effects {
            match effect {
                Effect::Write(frame) => {
                    let Some(process) = inner.process.as_mut() else {
                        continue;
                    };
                    log_frame(&self.agent_id, "out", &frame);
                    let mut line = frame.to_string().into_bytes();
                    line.push(b'\n');
                    let _ = process.stdin.send(line);
                }
                Effect::Event(event) => {
                    if !inner
                        .conversation
                        .apply(&event, chrono::Utc::now().timestamp_millis())
                    {
                        continue;
                    }
                    match &event {
                        Event::TextDelta { .. } => {}
                        Event::Item { item } => persist |= item.status != ItemStatus::Running,
                        _ => {
                            persist = true;
                            notify = true;
                        }
                    }
                    let _ = self.updates.send(Update {
                        revision: inner.conversation.snapshot().revision,
                        event,
                    });
                }
            }
        }
        inner.last_activity = Instant::now();
        if let Ok(mut summary) = self.summary.lock() {
            *summary = Summary::of(inner.conversation.snapshot());
        }
        if persist
            && let Some(store) = &self.store
            && !store.forgotten.load(Ordering::SeqCst)
        {
            let _ = store
                .latest
                .send(Some(Arc::new(inner.conversation.snapshot().clone())));
        }
        if notify {
            (self.on_change)();
        }
    }

    /// Feed one stdout line to the driver. Returns false when this process
    /// can do nothing more.
    async fn handle_line(&self, generation: u64, line: &[u8], failed_open: &mut bool) -> bool {
        let Ok(frame) = serde_json::from_slice::<serde_json::Value>(line) else {
            return true;
        };
        log_frame(&self.agent_id, "in", &frame);
        let mut inner = self.inner.lock().await;
        if inner.generation != generation {
            return false;
        }
        let Some(process) = inner.process.as_mut() else {
            return false;
        };
        let effects = process.driver.handle(&frame);
        process.opened |= effects.iter().any(|effect| match effect {
            Effect::Event(Event::TextDelta { .. }) => true,
            // A notice is the driver reporting a problem, not the agent working.
            Effect::Event(Event::Item { item }) => !matches!(
                item.body,
                ItemBody::Notice { .. } | ItemBody::UserMessage { .. }
            ),
            _ => false,
        });
        let broken = process.driver.broken();
        self.run(&mut inner, effects);
        if broken {
            // The agent refused to open the session.
            *failed_open = true;
            return false;
        }
        true
    }

    async fn supervise(
        self: Arc<Self>,
        generation: u64,
        mut child: Child,
        mut stdout: BufReader<tokio::process::ChildStdout>,
        mut stop: oneshot::Receiver<()>,
        done: watch::Sender<bool>,
        stderr_tail: Arc<StdMutex<VecDeque<String>>>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        let mut stopped = false;
        let mut failed_open = false;
        let mut exit: Option<Option<i32>> = None;
        let mut line = Vec::new();
        loop {
            tokio::select! {
                read = read_line(&mut stdout, &mut line) => {
                    if !read {
                        break;
                    }
                    if !self.handle_line(generation, &line, &mut failed_open).await {
                        break;
                    }
                }
                // Watched separately from stdout: a descendant that inherited
                // the pipe can hold it open long after the agent is gone.
                status = child.wait() => {
                    exit = Some(status.ok().and_then(|s| s.code()));
                    // Take what the agent wrote before it exited.
                    while let Ok(true) =
                        tokio::time::timeout(EXIT_DRAIN, read_line(&mut stdout, &mut line)).await
                    {
                        if !self.handle_line(generation, &line, &mut failed_open).await {
                            break;
                        }
                    }
                    break;
                }
                _ = &mut stop => {
                    stopped = true;
                    break;
                }
                _ = tick.tick() => {
                    let mut inner = self.inner.lock().await;
                    let idle = inner.generation == generation
                        && inner.process.as_ref().is_some_and(|p| {
                            !p.driver.busy() && p.driver.capabilities().resume
                        })
                        && inner.conversation.snapshot().requests.is_empty()
                        && inner.last_activity.elapsed() >= IDLE_STOP;
                    if idle {
                        // Taken under the same lock that decided, so a message
                        // sent from here on starts a new process instead of
                        // being written to this one as it dies.
                        inner.process = None;
                        drop(inner);
                        terminate(&mut child).await;
                        let _ = done.send(true);
                        return;
                    }
                }
            }
        }
        let code = match exit {
            Some(code) => {
                kill_group(&child);
                code
            }
            None => {
                if stopped || failed_open {
                    terminate(&mut child).await;
                }
                match tokio::time::timeout(STOP_GRACE, child.wait()).await {
                    Ok(status) => status.ok().and_then(|s| s.code()),
                    Err(_) => {
                        terminate(&mut child).await;
                        child.wait().await.ok().and_then(|s| s.code())
                    }
                }
            }
        };

        let mut inner = self.inner.lock().await;
        if inner.generation == generation
            && let Some(mut process) = inner.process.take()
        {
            let was_running = inner.conversation.snapshot().is_running();
            let tail: Vec<String> = stderr_tail
                .lock()
                .map(|t| t.iter().cloned().collect())
                .unwrap_or_default();
            // The session could not be opened this way: try the other way
            // next time, so one bad session ID cannot fail every message.
            let unopened = !stopped && !process.opened && (failed_open || code != Some(0));
            let mut retry_notice = None;
            if unopened {
                // Only the agent saying the ID is taken means the session
                // exists; any other failure (not signed in, a bad flag) would
                // fail a resume too.
                let id_taken = tail.iter().any(|l| l.contains("already in use"));
                inner.next_open = match process.plan {
                    OpenPlan::Resume => {
                        retry_notice = Some(
                            "The earlier session could not be reopened. Your next message starts a new one.",
                        );
                        Some(OpenPlan::Fresh { new_id: true })
                    }
                    OpenPlan::Fresh { new_id: false } if id_taken => Some(OpenPlan::Resume),
                    OpenPlan::Fresh { .. } => None,
                };
            }
            let mut effects = if stopped {
                process.driver.interrupt();
                process.driver.closed(None)
            } else {
                process.driver.closed(code)
            };
            // An unexpected exit usually explains itself on stderr: a missing
            // login, an unknown flag, a version that lacks this mode.
            if !stopped && (was_running || code != Some(0)) && !tail.is_empty() {
                effects.push(Effect::Event(Event::Item {
                    item: pu_core::conversation::Item {
                        id: format!("stderr:{generation}"),
                        turn_id: None,
                        status: ItemStatus::Completed,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Error,
                            text: tail.join("\n"),
                        },
                    },
                }));
            }
            if let Some(text) = retry_notice {
                effects.push(Effect::Event(Event::Item {
                    item: pu_core::conversation::Item {
                        id: format!("reopen:{generation}"),
                        turn_id: None,
                        status: ItemStatus::Completed,
                        body: ItemBody::Notice {
                            level: NoticeLevel::Warning,
                            text: text.into(),
                        },
                    },
                }));
            }
            self.run(&mut inner, effects);
            (self.on_change)();
        }
        drop(inner);
        let _ = done.send(true);
    }
}

/// Owns the agent's stdin. Ends when the session drops its sender or the
/// agent stops reading.
async fn write_stdin(mut stdin: ChildStdin, mut frames: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(frame) = frames.recv().await {
        if stdin.write_all(&frame).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

/// Read one line into `line`, without its newline. False at end of stream.
/// Bytes are taken as they are (a frame need not be valid UTF-8 to be
/// skipped), and a line past the cap is dropped rather than held in memory.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, line: &mut Vec<u8>) -> bool {
    line.clear();
    let mut oversized = false;
    loop {
        let chunk = match reader.fill_buf().await {
            Ok(chunk) if !chunk.is_empty() => chunk,
            _ => return !line.is_empty() && !oversized,
        };
        let (take, found) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (chunk.len(), false),
        };
        if !oversized {
            line.extend_from_slice(&chunk[..take - usize::from(found)]);
            if line.len() > MAX_FRAME_BYTES {
                oversized = true;
                line.clear();
            }
        }
        reader.consume(take);
        if found {
            if oversized {
                // Skip it and read the next line.
                oversized = false;
                continue;
            }
            return true;
        }
    }
}

async fn collect_stderr(
    stderr: tokio::process::ChildStderr,
    tail: Arc<StdMutex<VecDeque<String>>>,
) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    // Keep draining whatever arrives: a full stderr pipe would block the agent.
    while read_line(&mut reader, &mut line).await {
        let text = pu_core::read::clean_text(&String::from_utf8_lossy(&line));
        if text.trim().is_empty() {
            continue;
        }
        if let Ok(mut tail) = tail.lock() {
            if tail.len() == STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(text);
        }
    }
}

/// Signal the agent's process group without waiting, for an agent that has
/// already exited but may have left descendants.
fn kill_group(child: &Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        use nix::sys::signal::{Signal, killpg};
        let _ = killpg(nix::unistd::Pid::from_raw(pid), Signal::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = child;
}

/// Ask the agent's whole process group to exit, then force it.
async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        let _ = killpg(Pid::from_raw(pid), Signal::SIGTERM);
        if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_ok() {
            return;
        }
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
    // Windows has no process group to signal, and most agent CLIs there are
    // a `.cmd` shim over a node process: end the root and its descendants.
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ =
            tokio::task::spawn_blocking(move || crate::pty_manager::stop_process_tree(pid)).await;
    }
    let _ = child.start_kill();
}

#[cfg(unix)]
fn agent_command(command: &str, args: &[String], _env: &[(String, String)]) -> Command {
    let mut cmd = Command::new(command);
    cmd.args(args);
    cmd
}

/// On Windows most agent CLIs are npm `.cmd` shims, which `CreateProcess`
/// cannot start directly.
#[cfg(windows)]
fn agent_command(command: &str, args: &[String], env: &[(String, String)]) -> Command {
    let path = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone());
    let cwd = std::env::current_dir().unwrap_or_default();
    let resolved = which::which_in(command, path, cwd).unwrap_or_else(|_| command.into());
    let shim = resolved
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if shim {
        let mut cmd = Command::new("cmd.exe");
        cmd.arg("/D").arg("/C").arg(resolved).args(args);
        cmd
    } else {
        let mut cmd = Command::new(resolved);
        cmd.args(args);
        cmd
    }
}

/// With `PU_CONVERSATION_LOG_DIR` set, every frame to and from the agent is
/// appended to `<dir>/<agent>.ndjson`. This is how a session on a signed-in
/// machine is captured as a replay fixture; text deltas are included so the
/// capture replays exactly.
fn log_frame(agent_id: &str, direction: &str, frame: &serde_json::Value) {
    let Some(dir) = std::env::var_os("PU_CONVERSATION_LOG_DIR") else {
        return;
    };
    let path = PathBuf::from(dir).join(format!("{agent_id}.ndjson"));
    let line = serde_json::json!({"dir": direction, "frame": frame}).to_string();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(file, "{line}");
    }
}

/// A stand-in ACP agent: a shell script that answers the handshake, asks
/// permission for a command, and replies once it is allowed.
#[cfg(all(test, unix))]
pub(crate) const FAKE_ACP: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/new"'*|*'"session/load"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_fake"}}' ;;
    *'"session/prompt"'*)
      case "$line" in *sleep*) sleep 30 ;; esac
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}}}'
      echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"ses_fake","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]}}' ;;
    *'"perm-1"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"a.txt"}}]}}}'
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_fake","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"all done"}}}}'
      echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pu_core::conversation::{RequestStatus, TurnStatus};

    fn session(dir: &std::path::Path, script: &str) -> Arc<ChatSession> {
        let launch = Launch {
            kind: DriverKind::Acp,
            command: "sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: dir.display().to_string(),
            env: std::env::vars().collect(),
            env_remove: vec![],
            permission: PermissionMode::AgentDefault,
            model: None,
            session_id: None,
        };
        ChatSession::new(
            "ag-test",
            "/project",
            launch,
            None,
            Some(dir.join("conversation.json")),
            Arc::new(|| {}),
        )
    }

    async fn until(
        updates: &mut broadcast::Receiver<Update>,
        mut done: impl FnMut(&Event) -> bool,
    ) {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let update = updates.recv().await.expect("update stream open");
                if done(&update.event) {
                    return;
                }
            }
        })
        .await
        .expect("expected event arrived");
    }

    #[tokio::test]
    async fn given_a_live_agent_should_run_a_turn_through_an_approval_to_completion() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("list the files").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } if request.status == RequestStatus::Pending => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        chat.respond(&request_id, &decision).await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.turn.unwrap().status, TurnStatus::Completed);
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_fake"));
        assert!(matches!(
            &s.items[1].body,
            ItemBody::Command { command, output, .. } if command == "ls" && output == "a.txt"
        ));
        assert!(matches!(
            &s.items[2].body,
            ItemBody::AssistantMessage { text } if text == "all done"
        ));
        assert!(s.requests.is_empty());
    }

    #[tokio::test]
    async fn given_a_finished_turn_should_save_the_conversation_and_reopen_it_from_disk() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        let (_, mut updates) = chat.subscribe().await;
        chat.send("list the files").await.unwrap();
        let mut request_id = String::new();
        until(&mut updates, |e| match e {
            Event::Request { request } => {
                request_id = request.id.clone();
                true
            }
            _ => false,
        })
        .await;
        let decision = Decision {
            option_id: Some("yes".into()),
            ..Decision::default()
        };
        chat.respond(&request_id, &decision).await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        chat.stop().await;

        // when
        let path = dir.path().join("conversation.json");
        let stored: Snapshot = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(bytes) = std::fs::read(&path)
                    && let Ok(snapshot) = serde_json::from_slice::<Snapshot>(&bytes)
                    && !snapshot.is_running()
                    && snapshot.turn.is_some()
                {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("conversation saved");
        let reopened = ChatSession::new(
            "ag-test",
            "/project",
            chat.launch.clone(),
            Some(stored),
            None,
            Arc::new(|| {}),
        );

        // then
        let s = reopened.snapshot().await;
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_fake"));
    }

    #[tokio::test]
    async fn given_a_stop_during_a_turn_should_end_the_turn_as_interrupted_and_allow_another() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), FAKE_ACP);
        chat.send("sleep for a while").await.unwrap();
        assert!(chat.snapshot().await.is_running());

        // when
        chat.stop().await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.turn.unwrap().status, TurnStatus::Interrupted);
        assert_eq!(chat.pid().await, None);
    }

    #[tokio::test]
    async fn given_a_command_that_does_not_exist_should_report_it_and_start_no_turn() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let mut launch = session(dir.path(), "").launch.clone();
        launch.command = "pu-no-such-agent-binary".into();
        let chat = ChatSession::new("ag-test", "/project", launch, None, None, Arc::new(|| {}));

        // when
        let result = chat.send("hello").await;

        // then
        assert!(matches!(result, Err(ChatError::Spawn(_))));
        assert!(chat.snapshot().await.items.is_empty());
    }

    #[tokio::test]
    async fn given_an_agent_that_dies_mid_turn_should_fail_the_turn_with_its_stderr() {
        // given
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*) echo 'not logged in' >&2; exit 3 ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        until(
            &mut updates,
            |e| matches!(e, Event::Item { item } if matches!(item.body, ItemBody::Notice { .. })),
        )
        .await;

        // then
        let s = chat.snapshot().await;
        let turn = s.turn.unwrap();
        assert_eq!(turn.status, TurnStatus::Failed);
        assert!(turn.error.unwrap().contains("code 3"));
        assert!(s.items.iter().any(
            |i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("not logged in"))
        ));
    }
    #[tokio::test]
    async fn given_a_session_the_agent_cannot_reopen_should_start_a_new_one_on_the_next_message() {
        // given: a saved conversation whose session the agent no longer has
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
    *'"session/load"'*) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"no such session"}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"ses_new"}}' ;;
    *'"session/prompt"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_new","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello again"}}}}'
      echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;
        let mut earlier = Conversation::new(
            "ag-test",
            Thread {
                driver: DriverKind::Acp,
                native_session_id: Some("ses_gone".into()),
                model: None,
            },
            Default::default(),
        );
        earlier.apply(
            &Event::Item {
                item: pu_core::conversation::Item {
                    id: "m0".into(),
                    turn_id: None,
                    status: ItemStatus::Completed,
                    body: ItemBody::AssistantMessage {
                        text: "from before".into(),
                    },
                },
            },
            1,
        );
        let chat = ChatSession::new(
            "ag-test",
            "/project",
            session(dir.path(), script).launch.clone(),
            Some(earlier.snapshot().clone()),
            None,
            Arc::new(|| {}),
        );
        let (_, mut updates) = chat.subscribe().await;

        // when: the first message meets the refusal, the second is sent after it
        chat.send("are you there").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while chat.pid().await.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the refused process is stopped");
        chat.send("are you there").await.unwrap();
        until(
            &mut updates,
            |e| matches!(e, Event::TurnEnded { status, .. } if *status == TurnStatus::Completed),
        )
        .await;

        // then
        let s = chat.snapshot().await;
        assert_eq!(s.thread.native_session_id.as_deref(), Some("ses_new"));
        assert!(s.items.iter().any(
            |i| matches!(&i.body, ItemBody::AssistantMessage { text } if text == "hello again")
        ));
        assert!(s.items.iter().any(|i| matches!(
            &i.body,
            ItemBody::Notice { text, .. } if text.contains("could not be reopened")
        )));
    }
    #[tokio::test]
    async fn given_an_agent_that_never_reads_or_answers_should_still_stop_promptly() {
        // given: an agent that ignores its input entirely
        let dir = tempfile::tempdir().unwrap();
        let chat = session(dir.path(), "sleep 60");
        let big = "x".repeat(512 * 1024);
        chat.send(&big).await.unwrap();
        chat.send(&big).await.unwrap();

        // when
        let started = Instant::now();
        chat.stop().await;

        // then
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(chat.pid().await, None);
        assert!(!chat.snapshot().await.is_running());
    }

    #[tokio::test]
    async fn given_output_that_is_not_text_should_skip_it_and_keep_reading() {
        // given: a junk line of invalid UTF-8 before the real frames
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) printf '\377\376 not json\n'; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}' ;;
    *'"session/new"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}' ;;
    *'"session/prompt"'*) echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;
        let chat = session(dir.path(), script);
        let (_, mut updates) = chat.subscribe().await;

        // when
        chat.send("hello").await.unwrap();
        until(&mut updates, |e| matches!(e, Event::TurnEnded { .. })).await;

        // then
        assert_eq!(
            chat.snapshot().await.turn.unwrap().status,
            TurnStatus::Completed
        );
    }
}

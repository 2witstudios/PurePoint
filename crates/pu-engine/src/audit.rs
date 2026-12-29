//! Who did what through this daemon (C26, C3): the writer behind both logs
//! ([`pu_core::audit`]), and what this machine's agents did.
//!
//! An agent's request is one line, written once it is answered:
//! `by=<agent> run=<run> role=<role> from=<who started it, up to the person>
//! via=<cli|tool> tool=<name> call=<the harness's ID> op=<operation>
//! project=<ID> agent=<target> … outcome=<…> ms=<n>`, and `trust=<off|ask|full>`
//! and `used=<rule>:<times>,…` for a tool that uses the apps here. Never its text, paths,
//! arguments or output, but for a question that the person's "Never ask me"
//! answered ([`Answers`]). `via`, `tool` and `call` are the caller's own word;
//! the rest the daemon established.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use pu_core::audit::{AuditLog, field};
use pu_core::protocol::{PersonAnswer, PersonQuestion, Request, Response};
use pu_core::roles::Trust;

use crate::principal::{AgentCaller, IN_A_TERMINAL, Principal};

/// How many lines may wait for the writer; past it a line is counted and
/// dropped, never waited for (A3), and the writer records how many.
const QUEUE: usize = 64 * 1024;

/// The most lines written with one open of the log.
const BATCH: usize = 1024;

/// One log's writer: a thread that takes every queued line and appends them
/// in batches, one open of the log per batch (MESH-ISSUE.46). A blocking task
/// per line held a blocking thread each while it waited for the log, and on
/// Windows, where an open sets two DACLs, they fell behind a busy peer and
/// starved the requests that need a blocking thread, local `status` among
/// them. The thread ends when the engine drops its sender.
#[derive(Debug)]
pub(crate) struct AuditWriter {
    log: AuditLog,
    queue: SyncSender<Item>,
    dropped: Arc<AtomicU64>,
}

/// What a writer's queue carries.
#[derive(Debug)]
enum Item {
    /// A line and its time.
    Line(i64, String),
    /// Answered once every line queued before it is written.
    Flush(SyncSender<()>),
}

impl AuditWriter {
    pub(crate) fn start(log: AuditLog) -> Self {
        let (queue, lines) = sync_channel(QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let (counted, kept) = (dropped.clone(), log.clone());
        let spawned = std::thread::Builder::new()
            .name("audit".into())
            .spawn(move || write_all(&kept, &lines, &counted));
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the audit writer");
        }
        Self {
            log,
            queue,
            dropped,
        }
    }

    pub(crate) fn push(&self, at: i64, line: String) {
        if self.queue.try_send(Item::Line(at, line)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Wait, at most `within`, until every line queued so far is written.
    pub(crate) async fn flush(&self, within: Duration) {
        let (done, written) = sync_channel(1);
        let queue = self.queue.clone();
        let flush = tokio::task::spawn_blocking(move || {
            // Waits for room in a full queue.
            let _ = queue.send(Item::Flush(done));
            let _ = written.recv_timeout(within);
        });
        let _ = tokio::time::timeout(within, flush).await;
    }
}

fn write_all(log: &AuditLog, queue: &Receiver<Item>, dropped: &AtomicU64) {
    while let Ok(first) = queue.recv() {
        let mut batch = Vec::new();
        let mut flushes = Vec::new();
        for item in std::iter::once(first).chain(queue.try_iter().take(BATCH - 1)) {
            match item {
                Item::Line(at, line) => batch.push((at, line)),
                Item::Flush(done) => flushes.push(done),
            }
        }
        let lost = dropped.swap(0, Ordering::Relaxed);
        if lost > 0 {
            batch.push((now(), format!("audit dropped={lost}")));
        }
        log.append(&batch);
        for done in flushes {
            let _ = done.try_send(());
        }
    }
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// How long one run's lines are counted together.
const WINDOW: Duration = Duration::from_secs(60);
/// The most lines one run gets in a [`WINDOW`]. What goes past it is
/// counted by operation and outcome, so a run in a loop can't fill the log.
const LINES: u32 = 300;
/// The longest field a caller chooses.
const LONGEST: usize = 100;

/// The log of what this machine's agents did.
#[derive(Debug, Default)]
pub(crate) struct AgentsAudit {
    writer: OnceLock<AuditWriter>,
    runs: Mutex<HashMap<String, Window>>,
}

/// One run's lines since `opened`.
#[derive(Debug)]
struct Window {
    opened: Instant,
    lines: u32,
    /// Those of calls that use the apps here. They have a share of their
    /// own: nothing else a run does can push them out.
    app_lines: u32,
    /// Those of questions that the person's setting answered: the same.
    answer_lines: u32,
    /// The reads written, each once.
    read: HashSet<String>,
    /// Who, and how often each operation and outcome was left out, and of
    /// the apps here with what.
    who: String,
    left_out: HashMap<(String, String), u32>,
}

impl AgentsAudit {
    pub(crate) fn open(&self, log: AuditLog) {
        let _ = self.writer.set(AuditWriter::start(log));
    }

    fn runs(&self) -> MutexGuard<'_, HashMap<String, Window>> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start the line of `request`, made by `caller`, or by a caller that
    /// could not be told. Dropped before it is answered, it says so.
    pub(crate) fn asked(self: &Arc<Self>, caller: Option<&AgentCaller>, asked: Asked) -> Entry {
        Entry {
            audit: Arc::clone(self),
            run: caller.map_or_else(|| "-".into(), |caller| caller.run_id.clone()),
            who: who(caller),
            via: via(caller),
            call: call(caller),
            asked,
            used: String::new(),
            started: Instant::now(),
            written: false,
        }
    }

    fn write(self: &Arc<Self>, entry: &Entry, outcome: &str, made: Option<&str>) {
        let Some(writer) = self.writer.get() else {
            return;
        };
        let Asked {
            op,
            reads,
            quiet,
            target,
            tool: _,
            apps,
            lets_in,
        } = &entry.asked;
        if *quiet && matches!(outcome, "ok" | "unanswered") {
            return;
        }
        let mut runs = self.runs();
        let window = window(&mut runs, &entry.run, &entry.who, writer);
        let Entry { who, via, call, .. } = entry;
        // Another tool that asks the same is another line, another call isn't.
        let read = reads.then(|| format!("{via} {op} {target} {outcome}"));
        if read.as_ref().is_some_and(|read| window.read.contains(read)) {
            return;
        }
        let lines = match apps {
            Some(_) => &mut window.app_lines,
            None => &mut window.lines,
        };
        if *lines == LINES {
            let named = Some(&**target).filter(|_| *lets_in && outcome == "ok");
            let what = format!("{op}{}", apps.as_deref().or(named).unwrap_or_default());
            self.leave_out(window, what, outcome);
            return;
        }
        *lines += 1;
        window.read.extend(read);
        let mut line = format!("{who}{via}{call} op={op}{target}");
        if let Some(made) = made {
            let _ = write!(line, " made={}", field(made));
        }
        if !entry.used.is_empty() {
            let _ = write!(line, " used={}", field(&entry.used));
        }
        let ms = entry.started.elapsed().as_millis();
        let _ = write!(line, " outcome={} ms={ms}", short(outcome));
        writer.push(now(), line);
    }

    /// Count a line of `what` that `window` has no room for.
    fn leave_out(self: &Arc<Self>, window: &mut Window, what: String, outcome: &str) {
        if window.left_out.is_empty() {
            self.close_later();
        }
        let key = (what, outcome.to_owned());
        *window.left_out.entry(key).or_default() += 1;
    }

    /// Write what was left out once its window is over, also when nothing
    /// follows.
    fn close_later(self: &Arc<Self>) {
        let audit = Arc::clone(self);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                tokio::time::sleep(WINDOW).await;
                audit.close(WINDOW);
            });
        }
    }

    /// Close the windows that have been open for `past`.
    fn close(&self, past: Duration) {
        let Some(writer) = self.writer.get() else {
            return;
        };
        self.runs().retain(|_, window| {
            let open = window.opened.elapsed() < past;
            if !open {
                window.close(writer);
            }
            open
        });
    }

    /// The log itself, once it is kept anywhere.
    pub(crate) fn log(&self) -> Option<AuditLog> {
        self.writer.get().map(|writer| writer.log.clone())
    }

    /// Write everything, waiting at most `within` (shutdown).
    pub(crate) async fn flush(&self, within: Duration) {
        self.close(Duration::ZERO);
        self.written(within).await;
    }

    /// Wait, at most `within`, until every line so far is written.
    pub(crate) async fn written(&self, within: Duration) {
        if let Some(writer) = self.writer.get() {
            writer.flush(within).await;
        }
    }
}

/// The window of `run` that is open now, or a new one of `who`.
fn window<'a>(
    runs: &'a mut HashMap<String, Window>,
    run: &str,
    who: &str,
    writer: &AuditWriter,
) -> &'a mut Window {
    if runs.get(run).is_none_or(|it| it.opened.elapsed() >= WINDOW) {
        // Also of the runs that have ended.
        runs.retain(|_, window| {
            let open = window.opened.elapsed() < WINDOW;
            if !open {
                window.close(writer);
            }
            open
        });
    }
    runs.entry(run.to_owned()).or_insert_with(|| Window {
        opened: Instant::now(),
        lines: 0,
        app_lines: 0,
        answer_lines: 0,
        read: HashSet::new(),
        who: who.to_owned(),
        left_out: HashMap::new(),
    })
}

impl Window {
    fn close(&mut self, writer: &AuditWriter) {
        for ((op, outcome), count) in self.left_out.drain() {
            let who = &self.who;
            let outcome = short(&outcome);
            writer.push(
                now(),
                format!("{who} op={op} outcome={outcome} left_out={count}"),
            );
        }
    }
}

/// `by=… run=… role=… from=…`.
fn who(caller: Option<&AgentCaller>) -> String {
    let Some(caller) = caller else {
        return "by=-".into();
    };
    // A chain that no other machine started ends with the person here.
    let from = caller.started_by.last();
    let person = from.is_none_or(|first| first.starts_with("ag-") || first == IN_A_TERMINAL);
    let above = caller.started_by.iter().map(String::as_str);
    let above: Vec<_> = above.chain(person.then_some("person")).collect();
    format!(
        "by={} run={} role={} from={}",
        field(&caller.agent_id),
        field(&caller.run_id),
        field(&caller.access.role),
        field(&above.join(",")),
    )
}

/// ` via=…`, and the tool if it was one.
fn via(caller: Option<&AgentCaller>) -> String {
    match caller.map(|caller| &caller.call) {
        None => String::new(),
        Some(None) => " via=cli".into(),
        Some(Some(call)) => format!(" via=tool tool={}", short(&call.tool)),
    }
}

/// ` call=…`, the harness's ID of a tool call.
fn call(caller: Option<&AgentCaller>) -> String {
    let call = caller.and_then(|caller| caller.call.as_ref());
    call.map_or_else(String::new, |call| {
        format!(" call={}", short(call.id.as_deref().unwrap_or_default()))
    })
}

/// A field whose text the caller chose.
fn short(text: &str) -> String {
    field(&text.chars().take(LONGEST).collect::<String>())
}

/// What was asked for.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    op: String,
    /// It changes nothing, so the same one is written once a minute.
    reads: bool,
    /// See [`is_followed`]: only a refusal is written.
    quiet: bool,
    /// ` project=… agent=…`, and what else it names.
    target: String,
    /// The entry it calls a tool of.
    tool: Option<String>,
    /// ` on=… trust=…`, for one that uses the apps here: what is still said
    /// of it where it has no line of its own.
    apps: Option<String>,
    /// It let somebody in or approved a role, once it went through: no line
    /// is left out then without saying whom or which.
    lets_in: bool,
}

impl Asked {
    /// `project` is its ID.
    pub(crate) fn new(request: &Request, project: Option<&str>, machine: Option<&str>) -> Self {
        let agent = crate::engine::addressed_agent(request)
            .filter(|id| crate::mesh::ingress::valid_agent_id(id));
        let mut target = format!(
            " project={} agent={}",
            field(project.unwrap_or_default()),
            field(agent.unwrap_or_default()),
        );
        if let Some(named) = named(request) {
            let _ = write!(target, " on={}", short(&named));
        }
        if let Some(machine) = machine {
            let _ = write!(target, " machine={}", short(machine));
        }
        Self {
            op: crate::principal::operation_name(request),
            reads: crate::principal::only_reads(request),
            quiet: is_followed(request),
            target,
            tool: match request {
                Request::OwnToolCall { call } => Some(call.entry.clone()),
                _ => None,
            },
            apps: None,
            lets_in: crate::roles::is_let_do(request),
        }
    }

    /// It is about the apps here, with which the caller has `trust`.
    pub(crate) fn trusted(mut self, trust: Option<Trust>) -> Self {
        if let Some(trust) = trust {
            let _ = write!(self.target, " trust={trust}");
            let tool = short(self.tool.as_deref().unwrap_or_default());
            self.apps = Some(format!(" on={tool} trust={trust}"));
        }
        self
    }

    /// A line that is no request.
    pub(crate) fn unreadable() -> Self {
        Self {
            op: "-".into(),
            reads: false,
            quiet: false,
            target: String::new(),
            tool: None,
            apps: None,
            lets_in: false,
        }
    }
}

/// Whether `request` waits for what is new: chats and apps ask it again and
/// again, and nobody told them to.
pub(crate) fn is_followed(request: &Request) -> bool {
    matches!(
        request,
        Request::OwnToolCatalog { .. }
            | Request::OwnToolList { after: Some(_) }
            | Request::ConversationComputer { after: Some(_), .. }
    )
}

/// Which kind of frame `request` is, inside a stream.
pub(crate) fn kind_of(request: &Request) -> String {
    let action = named(request).unwrap_or_default();
    crate::principal::operation_name(request) + " " + &action
}

/// What a request works on that is no agent, or what it does there.
pub(crate) fn named(request: &Request) -> Option<String> {
    use pu_core::protocol::own_tools::SEPARATOR;
    use pu_core::protocol::{KillTarget, SuspendTarget};
    fn action(op: &impl serde::Serialize) -> Option<String> {
        let op = serde_json::to_value(op).ok()?;
        Some(op["action"].as_str()?.to_owned())
    }
    let name = match request {
        Request::Browser { op, .. } => return action(op),
        Request::Sim { op, .. } => return action(op),
        Request::Workspace { command, .. } => return action(command),
        Request::Kill { target, .. } => match target {
            KillTarget::Agent(_) => None,
            KillTarget::Worktree(id) => Some(id.as_str()),
            KillTarget::All => Some("all"),
            KillTarget::AllWorktrees => Some("all_worktrees"),
        },
        Request::Suspend { target, .. } => match target {
            SuspendTarget::Agent(_) => None,
            SuspendTarget::All => Some("all"),
            SuspendTarget::AllExcept(_) => Some("all_but_one"),
        },
        Request::DeleteWorktree { worktree_id, .. }
        | Request::DeleteWorktreeLocal { worktree_id, .. } => Some(worktree_id.as_str()),
        Request::OwnToolCall { call } => {
            return Some(format!("{}{SEPARATOR}{}", call.entry, call.tool));
        }
        Request::OwnToolSave { tool, .. } => Some(tool.name.as_str()),
        Request::OwnToolSwitch { name, .. }
        | Request::OwnToolRemove { name }
        | Request::OwnToolTry { name }
        | Request::OwnToolFetch { name, .. }
        | Request::OwnToolSignIn { name, .. }
        | Request::OwnToolSignedIn { name, .. }
        | Request::OwnToolSignOut { name }
        | Request::OwnToolPhoneConnect { entry: name, .. }
        | Request::OwnToolPhones { entry: name }
        | Request::RoleApprove { name, .. } => Some(name.as_str()),
        Request::MeshApprove { member, .. }
        | Request::MeshAddAdmin { member, .. }
        | Request::MeshNotMine { member }
        | Request::MeshRevoke { member, .. } => Some(member.as_str()),
        Request::MeshConfirm { members } => members.first().map(String::as_str),
        Request::AgentsSayWhose { mine, not_mine } => {
            mine.iter().chain(not_mine).next().map(String::as_str)
        }
        _ => None,
    };
    name.map(str::to_owned)
}

/// Writes what the person's setting said yes to in their place, with all that
/// they would have been shown. Past [`LINES`] of one run in a [`WINDOW`] they
/// are counted, so one that never stops can't push out what is written.
#[derive(Debug, Clone, Default)]
pub struct Answers(Option<By>);

#[derive(Debug, Clone)]
struct By {
    audit: Arc<AgentsAudit>,
    /// Whose window its lines count in.
    run: String,
    who: String,
}

impl Answers {
    /// Those to questions of tools that `principal` calls.
    pub(crate) fn of(audit: &Arc<AgentsAudit>, principal: &Principal) -> Self {
        let mut by = who(principal.agent());
        let mut run = principal
            .agent()
            .map_or_else(|| "-".to_owned(), |agent| agent.run_id.clone());
        if let Principal::Peer(peer) = principal {
            by = match &peer.within.agent {
                Some(agent) => format!("by={}", field(&agent.agent_id)),
                None => by,
            };
            let _ = write!(by, " peer={}", field(peer.member_id()));
            run.clone_from(&by);
        }
        Self(Some(By {
            audit: Arc::clone(audit),
            run,
            who: by,
        }))
    }

    /// `question` got `answer`, right before its tool hears it.
    pub(crate) fn write(&self, question: &PersonQuestion, answer: PersonAnswer) {
        let outcome = match answer {
            PersonAnswer::Never => "never",
            _ => "allowed",
        };
        let (plan, texts) = (&question.plan, question.texts.len());
        self.wrote(&question.entry, &question.says, plan, texts, outcome);
    }

    /// `tool` asked what `says` says, with the lines of `plan` and as many
    /// `texts` behind them, which are too long to keep.
    pub(crate) fn wrote(
        &self,
        tool: &str,
        says: &str,
        plan: &[String],
        texts: usize,
        outcome: &str,
    ) {
        let Some(By { audit, run, who }) = &self.0 else {
            return;
        };
        let Some(writer) = audit.writer.get() else {
            return;
        };
        let mut runs = audit.runs();
        let window = window(&mut runs, run, who, writer);
        if window.answer_lines == LINES {
            audit.leave_out(window, format!("never_ask on={}", field(tool)), outcome);
            return;
        }
        window.answer_lines += 1;
        let mut line = format!(
            "{who} op=never_ask on={} asked={}",
            field(tool),
            field(says)
        );
        if !plan.is_empty() {
            let _ = write!(line, " plan={}", field(&plan.join("\n")));
        }
        if texts > 0 {
            let _ = write!(line, " texts={texts}");
        }
        let _ = write!(line, " outcome={}", field(outcome));
        writer.push(now(), line);
    }
}

/// The line of one request, until it is answered.
#[derive(Debug)]
pub(crate) struct Entry {
    audit: Arc<AgentsAudit>,
    run: String,
    who: String,
    via: String,
    call: String,
    asked: Asked,
    /// Which rules for the apps here it went by.
    used: String,
    started: Instant,
    written: bool,
}

impl Entry {
    /// It went by the rules `used` for the apps here.
    pub(crate) fn went_by(&mut self, used: String) {
        self.used = used;
    }

    /// It was answered with `line`, or as much of it as was kept.
    pub(crate) fn answered(self, line: &[u8]) {
        match serde_json::from_slice::<Response>(line) {
            Ok(response) => self.answered_with(&response),
            Err(_) => self.answered_with(&beginning_of(line)),
        }
    }

    /// It comes to nothing that the audit keeps.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn not_written(mut self) {
        self.written = true;
    }

    pub(crate) fn answered_with(mut self, response: &Response) {
        let made = match response {
            Response::SpawnResult { agent_id, .. } => Some(agent_id.as_str()),
            Response::CreateWorktreeResult { worktree_id, .. } => Some(worktree_id.as_str()),
            _ => None,
        };
        self.written = true;
        self.audit
            .write(&self, &crate::mesh::ingress::outcome_of(response), made);
    }
}

/// The answer that starts with `line`, which was too long to keep whole: an
/// error by its code, and anything else as [`Response::Ok`].
fn beginning_of(line: &[u8]) -> Response {
    let code = line
        .strip_prefix(br#"{"type":"error","code":""#)
        .and_then(|rest| rest.split(|byte| *byte == b'"').next());
    code.map_or(Response::Ok, |code| {
        Response::error(String::from_utf8_lossy(code), "")
    })
}

impl Drop for Entry {
    fn drop(&mut self) {
        if !self.written {
            self.audit.write(self, "unanswered", None);
        }
    }
}

#[cfg(test)]
mod tests;

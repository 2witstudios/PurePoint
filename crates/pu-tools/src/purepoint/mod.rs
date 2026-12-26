//! PurePoint's own tools: what an agent can do with other agents.
//!
//! Every tool's text is read by a model, so its name, description and schema
//! are part of its behaviour: a change to them has to be reviewed
//! (`tests/tools.json`).

mod list;
mod read;
mod send;
mod spawn;
mod wait;

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use pu_core::conversation::SessionInfo;
use pu_core::mesh::machine_address::{self, IdKind};
use pu_core::protocol::{KillTarget, Permission};
use rmcp::ErrorData;
use rmcp::model::ToolAnnotations;
use rmcp::schemars::{self, JsonSchema};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::locate::{Search, Wanted, locate};
use crate::machines::{Reach, registered_projects};
use crate::ops::agent;
use crate::tools::{
    Answer, Call, CallToolResponse, CallToolResult, Caller, JsonObject, Progress, Source, Tool,
    unknown_tool,
};
use crate::{Error, Here, Route, route};

/// The longest a call takes unless the caller asks for more: Codex stops one
/// after 60 seconds.
const PATIENCE: Duration = Duration::from_secs(45);
/// The most a list says before it goes on in the next page, in bytes.
const LIST_SIZE: usize = 8 * 1024;
/// The most a read says, in bytes.
const READ_SIZE: usize = 20 * 1024;

/// What the daemon says when a role keeps something from its agent.
const ROLE_REFUSED: &str = "ROLE_REFUSED";

/// Makes sure this machine's daemon is running.
pub type StartDaemon = Arc<dyn Fn() -> Answer<'static, Result<(), Error>> + Send + Sync>;

/// PurePoint's operations as a [`Source`]. Clones share one memory of the
/// starts and cursors they gave out.
#[derive(Clone)]
pub struct PurePoint(Arc<Shared>);

struct Shared {
    socket: PathBuf,
    /// Where the chat was started. A call may name another project.
    here: Here,
    start_daemon: StartDaemon,
    starts: spawn::Starts,
    cursors: read::Cursors,
}

impl PurePoint {
    pub fn new(socket: PathBuf, here: Here, start_daemon: StartDaemon) -> Self {
        Self(Arc::new(Shared {
            socket,
            here,
            start_daemon,
            starts: Default::default(),
            cursors: Default::default(),
        }))
    }
}

impl Source for PurePoint {
    fn name(&self) -> &str {
        "purepoint"
    }

    fn tools<'a>(&'a self, caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>> {
        let its = TOOLS.iter().filter(|(needs, _)| caller.may(*needs));
        let its = its.map(|(_, tool)| tool.clone()).collect();
        Box::pin(async { Ok(its) })
    }

    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move {
            let Some((needs, tool)) = TOOLS.iter().find(|(_, tool)| tool.name == call.name) else {
                return Err(unknown_tool(&call.name));
            };
            if !call.caller.may(*needs) {
                // Not listed, so it knows the name from elsewhere.
                let failure = Failure::new(
                    ROLE_REFUSED,
                    format!(
                        "your role doesn't have the permission `{needs}`, which {} takes",
                        call.name
                    ),
                    next(ROLE_REFUSED),
                );
                return Ok(failure.result().into());
            }
            let hints = tool.annotations.as_ref();
            let acts = hints.and_then(|hints| hints.read_only_hint) != Some(true);
            let session = Session {
                shared: self.0.clone(),
                acts,
                caller: call.caller,
                progress: call.progress,
                notes: Arc::default(),
            };
            let answer = match call.name.as_str() {
                "agent_list" => session.run(call.arguments, list::agents).await,
                "agent_read" => session.run(call.arguments, read::read).await,
                "agent_spawn" => session.run(call.arguments, spawn::spawn).await,
                "agent_send" => session.run(call.arguments, send::send).await,
                "agent_wait" => session.run(call.arguments, wait::wait).await,
                "agent_interrupt" => session.run(call.arguments, interrupt).await,
                "agent_end" => session.run(call.arguments, end).await,
                "worktree_list" => session.run(call.arguments, list::worktrees).await,
                unknown => return Err(unknown_tool(unknown)),
            };
            Ok(answer.into())
        })
    }
}

/// What a person or model needs to know before the first call.
pub const INSTRUCTIONS: &str = "PurePoint runs coding agents side by side, each in its own chat and usually its own git worktree. These tools let you work with them.
- Start with agent_list to see the agents in this project.
- To delegate: agent_spawn, then agent_wait on the ID it returns. The agent sees only your prompt, not this chat.
- To talk to an agent: agent_send, then agent_wait on the message ID it returns.
- agent_wait returns what the agent said last. Use agent_read for the rest.
- An ID like `studio:ag-1a2b3c4d` is an agent on another of the person's machines. Pass IDs exactly as you got them.";

/// Each with the permission it takes.
static TOOLS: LazyLock<Vec<(Permission, Tool)>> = LazyLock::new(|| {
    let reads = || ToolAnnotations::new().read_only(true).open_world(false);
    let acts = || {
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .open_world(false)
    };
    vec![
        tool::<list::Agents>(
            Permission::Read,
            "agent_list",
            "List agents",
            "List PurePoint agents, newest first: ID, name, state and worktree. Covers this project on all the person's machines. States: starting, working, idle (waiting for a message), needs_input (waiting for a person), running (a terminal), suspended, ended.",
            reads(),
        ),
        tool::<read::Read>(
            Permission::Read,
            "agent_read",
            "Read agents",
            "Read what agents said, and any question or approval they are waiting on. Returns the latest messages; pass the returned cursor as `since` to get only what is new. To wait for an agent to finish, use agent_wait instead of reading repeatedly.",
            reads(),
        ),
        tool::<spawn::Spawn>(
            Permission::Start,
            "agent_spawn",
            "Start an agent",
            "Start a new agent on a task. It starts at once, in a new git worktree and branch unless you say otherwise, and sees only the prompt: include the goal, the context it needs and what to report back. Uncommitted changes are not in the new worktree. If the result says `starting`, pass its start_id to agent_wait. If a start's outcome is unknown, repeat the call with the same start_id and arguments: that never starts a second agent. Cancelling this call does not stop an agent that has started.",
            acts().idempotent(false),
        ),
        tool::<send::Send>(
            Permission::Message,
            "agent_send",
            "Message an agent",
            "Send an agent a message. Returns a message_id: pass it to agent_wait to get the reply. Sending again delivers it twice, so if the outcome is unknown, check with agent_wait first. Cancelling this call does not take the message back.",
            acts().idempotent(false),
        ),
        tool::<wait::Wait>(
            Permission::Read,
            "agent_wait",
            "Wait for agents",
            "Wait until one of several agents, messages or starts finishes or needs a person, and get what the agent said last. Returns early when one is done, else lists what is still running after the time limit: call again to go on waiting. Cancelling only stops the waiting.",
            reads(),
        ),
        tool::<Interrupt>(
            Permission::Control,
            "agent_interrupt",
            "Stop an agent's turn",
            "Stop what a chat agent is doing now. It keeps its conversation and worktree and can be messaged again.",
            acts().idempotent(true),
        ),
        tool::<End>(
            Permission::Control,
            "agent_end",
            "End an agent",
            "End an agent for good and remove it from PurePoint. Its worktree and branch stay. You can't end yourself. To stop only its current turn, use agent_interrupt.",
            acts().destructive(true).idempotent(true),
        ),
        tool::<list::Worktrees>(
            Permission::Read,
            "worktree_list",
            "List worktrees",
            "List the project's PurePoint worktrees: ID, branch, the branch it was made from, folder, and the agents in it.",
            reads(),
        ),
    ]
});

fn tool<T: JsonSchema + 'static>(
    needs: Permission,
    name: &'static str,
    title: &str,
    description: &'static str,
    hints: ToolAnnotations,
) -> (Permission, Tool) {
    let tool = Tool::new(name, description, schema::<T>())
        .with_title(title)
        .with_annotations(hints);
    (needs, tool)
}

/// `T`'s schema without what says nothing to a model: type names, `null` for
/// an argument that may be left out, Rust's number formats and where the
/// lines of a comment end.
fn schema<T: JsonSchema + 'static>() -> JsonObject {
    fn plain(value: &mut Value) {
        match value {
            Value::Object(object) => {
                object.remove("$schema");
                object.remove("format");
                if object.get("title").is_some_and(Value::is_string) {
                    object.remove("title");
                }
                if object.get("default").is_some_and(Value::is_null) {
                    object.remove("default");
                }
                if let Some(Value::Array(values)) = object.get_mut("enum") {
                    values.retain(|value| !value.is_null());
                }
                if let Some(Value::String(text)) = object.get_mut("description") {
                    *text = text.replace('\n', " ");
                }
                if let Some(Value::Array(types)) = object.get_mut("type") {
                    types.retain(|name| name != "null");
                    if let [one] = types.as_slice() {
                        object["type"] = one.clone();
                    }
                }
                object.values_mut().for_each(plain);
            }
            Value::Array(values) => values.iter_mut().for_each(plain),
            _ => {}
        }
    }
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|settings| {
        settings.inline_subschemas = true;
    });
    let mut schema = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    plain(&mut schema);
    // The type's own doc comment is for people reading this code.
    match schema {
        Value::Object(mut object) => {
            object.remove("description");
            object
        }
        _ => JsonObject::new(),
    }
}

/// Why a call failed, for the caller to correct.
#[derive(Debug, Clone)]
struct Failure {
    code: String,
    message: String,
    /// What to do about it.
    next: String,
    more: Map<String, Value>,
}

impl Failure {
    fn new(code: &str, message: impl Into<String>, next: &str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            next: next.into(),
            more: Map::new(),
        }
    }

    fn with(mut self, field: &str, value: impl Into<Value>) -> Self {
        self.more.insert(field.into(), value.into());
        self
    }

    fn result(&self) -> CallToolResult {
        let mut value = json!({"error": self.json()});
        clean(&mut value);
        CallToolResult::structured_error(value)
    }

    fn json(&self) -> Value {
        let mut error = self.more.clone();
        error.insert("code".into(), json!(self.code));
        error.insert("message".into(), json!(self.message));
        error.insert("next".into(), json!(self.next));
        Value::Object(error)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let code = match &error {
            Error::DaemonError { code, .. } => code.as_str(),
            Error::Refused { code, .. } => code,
            Error::DaemonNotRunning => "DAEMON_NOT_RUNNING",
            Error::RequestTimeout(_) => "TIMEOUT",
            Error::Incompatible(_) => "INCOMPATIBLE",
            Error::DeliveryUnknown { .. } => "DELIVERY_UNKNOWN",
            Error::Io(_) => "CONNECTION_LOST",
            _ => "FAILED",
        };
        let message = match &error {
            Error::DaemonError {
                message, detail, ..
            } => {
                let hint = detail
                    .as_ref()
                    .and_then(|detail| detail.grant_hint.as_ref());
                hint.map_or(message.clone(), |hint| {
                    format!("{message} The person can allow it: {hint}")
                })
            }
            Error::Refused { message, .. } => message.clone(),
            error => error.to_string(),
        };
        Self::new(code, message, next(code))
    }
}

/// What to do about a failure with this code.
fn next(code: &str) -> &'static str {
    use crate::ops::spawn::{BASE_NOT_FOUND, COMMIT_NEEDED, NOT_PUBLISHED};
    match code {
        "DAEMON_NOT_RUNNING" => {
            "PurePoint's daemon stopped answering. Call again in a few seconds. If it still fails, ask the person to open PurePoint."
        }
        "INCOMPATIBLE" | "PEER_VERSION" | "NOT_SUPPORTED" | "PEER_IDENTITY" | "REVOKED"
        | "CERT_EXPIRED" | "NOT_IN_ROSTER" | "NOT_IN_MESH" | "not_granted" => {
            "Only the person can fix this. Tell them what the message says."
        }
        "TIMEOUT" | "CONNECTION_LOST" => {
            "The daemon may be restarting or busy. Check with agent_list before repeating anything that acts."
        }
        "PEER_UNREACHABLE" | "PEER_BUSY" => {
            "That machine is out of reach for now. Its agents go on without it. Try again in a minute."
        }
        "ANSWER_LOST" => {
            "It may have been done. Check with agent_list or agent_read before repeating it."
        }
        ROLE_REFUSED => {
            "Your role keeps you from this, and no other way round it is meant to work. Ask the agent or person who gave you the task to do it."
        }
        "ROLE_NOT_APPROVED" => {
            "Only the person can approve a role. Ask them to, and tell them its name. Until then leave out `role`, or use a built-in one."
        }
        "BUSY" | "WORKTREE_BUSY" => "Call again in a few seconds.",
        "AGENT_NOT_FOUND" => {
            "It may have ended. agent_list shows the agents there are and their IDs; set all_projects to look in every project."
        }
        "MACHINES_UNANSWERED" => {
            "Check the ID with agent_list. For one on a machine that didn't answer, try again later."
        }
        "WORKTREE_NOT_FOUND" => "worktree_list shows the worktrees and their IDs.",
        BASE_NOT_FOUND => {
            "Give `base` as a branch or full commit ID this repository has. If it was pushed lately, run `git fetch` first."
        }
        COMMIT_NEEDED => {
            "Give `base` as a full commit ID, or leave out `project` to start this chat's own project there from a branch you have here."
        }
        NOT_PUBLISHED => {
            "Start the agent on this machine, or ask the person to publish the project to a git host first."
        }
        "AMBIGUOUS_MACHINE" => "Call again with one of these IDs, exactly as shown.",
        "READ_STALE_CURSOR" | "READ_INVALID_CURSOR" => {
            "The chat has started over since that read. Call again without `since` for the latest messages."
        }
        "DELIVERY_NOT_FOUND" => {
            "The agent has no such message. If you were told the message may not have arrived, it didn't: send it again."
        }
        "NOT_A_CHAT" => {
            "This agent runs in a terminal, so it has no turns. agent_send and agent_read work on it."
        }
        machine_address::UNKNOWN_MACHINE => {
            "agent_list with all_projects shows the machines in the IDs."
        }
        pu_core::protocol::OP_UNKNOWN => {
            "The daemon restarted during this start. Look for the agent with agent_list. If it isn't there, start it with a new call and no start_id."
        }
        "OP_CONFLICT" => {
            "This start_id belongs to a start with other arguments. Repeat those exactly, or leave start_id out to start another agent."
        }
        _ => {
            "If the message names something you can change, change it and call again. Otherwise tell the person what it says."
        }
    }
}

type Outcome = Result<Value, Failure>;

/// One call: who makes it, and what it was told along the way.
#[derive(Clone)]
struct Session {
    shared: Arc<Shared>,
    /// The tool called changes something.
    acts: bool,
    caller: Caller,
    progress: Progress,
    notes: Arc<Mutex<Vec<String>>>,
}

/// Where an ID turned out to be.
struct Found {
    route: Route,
    /// The ID there.
    id: String,
    /// The project it was asked to be in.
    project: Option<String>,
}

impl Found {
    /// The ID as every tool gives and takes it.
    fn address(&self) -> String {
        self.route.label(&self.id)
    }

    fn daemon(&self) -> crate::Daemon {
        self.route.daemon().in_project(self.project.clone())
    }
}

impl Session {
    async fn run<T: DeserializeOwned, Run: Future<Output = Outcome>>(
        self,
        arguments: JsonObject,
        work: impl FnOnce(Self, T) -> Run,
    ) -> CallToolResult {
        let notes = self.notes.clone();
        let outcome = match serde_json::from_value(Value::Object(arguments)) {
            Ok(arguments) => match self.ready().await {
                Ok(()) => work(self, arguments).await,
                Err(failure) => Err(failure),
            },
            Err(error) => Err(Failure::new(
                "INVALID_ARGUMENT",
                error.to_string(),
                "Correct the arguments and call again.",
            )),
        };
        let notes = std::mem::take(&mut *notes.lock().unwrap_or_else(|e| e.into_inner()));
        match outcome {
            Ok(mut value) => {
                if !notes.is_empty() {
                    value["notes"] = json!(notes);
                }
                clean(&mut value);
                CallToolResult::structured(value)
            }
            Err(failure) => failure.result(),
        }
    }

    async fn ready(&self) -> Result<(), Failure> {
        self.start_daemon().await?;
        if self.acts {
            self.may_act().await
        } else {
            Ok(())
        }
    }

    /// Codex's sandbox keeps the agent's commands away from the daemon, and
    /// this server runs outside it. So a sandboxed chat only looks here. It
    /// is asked each time: the person can change the sandbox at any turn.
    async fn may_act(&self) -> Result<(), Failure> {
        let Some(agent) = self.agent() else {
            return Ok(());
        };
        let daemon = Route::here(&self.shared.socket).daemon();
        let chat = match read::snapshot(&daemon, agent, 1).await {
            Ok(chat) => chat,
            // Another daemon's agent, as when PurePoint's own tests run in one.
            Err(Error::DaemonError { code, .. }) if code == "AGENT_NOT_FOUND" => None,
            Err(error) => return Err(error.into()),
        };
        match chat.is_some_and(|chat| is_sandboxed(&chat.session)) {
            true => Err(Failure::new(
                "SANDBOXED",
                "this chat's sandbox keeps it from starting, messaging or ending agents with these tools",
                "Run the same thing with the `pu` command in your shell and ask for it to be approved, or ask the person to set this chat's sandbox to full access.",
            )),
            false => Ok(()),
        }
    }

    async fn start_daemon(&self) -> Result<(), Failure> {
        (self.shared.start_daemon)().await.map_err(|error| {
            let incompatible = matches!(error, Error::Incompatible(_));
            let mut failure = Failure::from(error);
            if !incompatible {
                failure.next = "PurePoint isn't running and couldn't be started. Tell the person what the message says, and call again once they have opened PurePoint.".into();
            }
            failure
        })
    }

    /// Keep something the caller should know that is not the result.
    fn note(&self, note: &str) {
        let mut notes = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        notes.push(note.strip_prefix("note: ").unwrap_or(note).to_owned());
    }

    /// The agent calling, when it is one of this machine's.
    fn agent(&self) -> Option<&str> {
        self.caller.agent.as_deref()
    }

    /// Whether `route` and `id` are the caller itself.
    fn is_caller(&self, found: &Found) -> bool {
        !found.route.is_remote() && self.agent() == Some(&found.id)
    }

    /// Find an agent or worktree by the ID it was listed with. One that
    /// `acts` is refused when two machines have it.
    async fn find(
        &self,
        id: &str,
        kind: IdKind,
        project: Option<&str>,
        acts: bool,
    ) -> Result<Found, Failure> {
        let socket = &self.shared.socket;
        let (bare, reach) = match machine_address::parse(id) {
            Some(address) => {
                let target = route::resolve(socket, address.machine).await?;
                (address.id, Reach::One(Route::new(socket, target)))
            }
            None => (id, Reach::Every),
        };
        let (prefix, what) = match kind {
            IdKind::Agent => ("ag-", "agent"),
            IdKind::Worktree => ("wt-", "worktree"),
        };
        if !bare.starts_with(prefix) {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                format!("{id:?} is not the ID of an {what}: those look like {prefix}1a2b3c4d")
                    .replace("an worktree", "a worktree"),
                &format!("{what}_list shows the IDs."),
            ));
        }
        let wanted = Wanted {
            id: bare,
            kind,
            acts,
            any_project: false,
        };
        let search = Search {
            socket,
            reach: &reach,
            project,
        };
        let located = locate(&search, &wanted, &|note| self.note(note)).await?;
        // Without a project, a worktree is always looked up.
        if matches!(kind, IdKind::Worktree) && project.is_none() && !located.found {
            return Err(Failure::new(
                "WORKTREE_NOT_FOUND",
                format!("there is no worktree {id}"),
                "worktree_list shows the worktrees and their IDs.",
            ));
        }
        Ok(Found {
            route: located.route,
            id: bare.to_owned(),
            project: located.project.or(project.map(str::to_owned)),
        })
    }

    async fn find_agent(
        &self,
        id: &str,
        project: Option<&str>,
        acts: bool,
    ) -> Result<Found, Failure> {
        self.find(id, IdKind::Agent, project, acts).await
    }

    /// The project this chat works in: its session's, else its folder's when
    /// PurePoint has it.
    async fn project(&self) -> Result<String, Failure> {
        let here = self.shared.here.clone();
        let only_a_folder = here.is_only_a_folder();
        let root = tokio::task::spawn_blocking(move || here.project())
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        if let (Ok(root), false) = (&root, only_a_folder) {
            return Ok(root.clone());
        }
        let known = registered_projects(&Route::here(&self.shared.socket).daemon()).await?;
        let root = match root {
            Ok(root) if crate::machines::is_served(&known, &root) => return Ok(root),
            Ok(root) => root,
            // Not even a repository.
            Err(_) => self.shared.here.cwd.display().to_string(),
        };
        let known: Vec<_> = known.into_iter().map(|project| project.root).collect();
        Err(Failure::new(
            "NO_PROJECT",
            format!("{root} is not one of PurePoint's projects, so say which project you mean"),
            "Call again with `project` set to one of these.",
        )
        .with("projects", known))
    }
}

/// Only Codex has a sandbox to report. One it doesn't name counts as one.
fn is_sandboxed(session: &SessionInfo) -> bool {
    let mut settings = session.settings.iter();
    settings.any(|setting| {
        setting.id == "sandbox"
            && (setting.current.as_deref() != Some("danger-full-access")
                // Read-only, whatever the setting says.
                || session.current_mode.as_deref() == Some("plan"))
    })
}

/// Take terminal control codes out of every text.
fn clean(value: &mut Value) {
    match value {
        Value::String(text) => {
            if text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                *text = pu_core::read::clean_text(text);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(clean),
        Value::Object(object) => object.values_mut().for_each(clean),
        _ => {}
    }
}

/// The start of `text`, and how much of it is missing.
fn clip(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(most);
    format!("{} … [{} more bytes]", &text[..end], text.len() - end)
}

/// Stop a chat agent's turn.
#[derive(serde::Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Interrupt {
    /// Agent ID.
    agent: String,
}

async fn interrupt(session: Session, Interrupt { agent }: Interrupt) -> Outcome {
    let found = session.find_agent(&agent, None, true).await?;
    if session.is_caller(&found) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "that agent is you",
            "To stop, end your turn.",
        ));
    }
    agent::interrupt(&found.daemon(), &found.id).await?;
    Ok(json!({"id": found.address(), "state": "interrupted"}))
}

/// End an agent.
#[derive(serde::Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct End {
    /// Agent ID.
    agent: String,
}

async fn end(session: Session, End { agent }: End) -> Outcome {
    let found = session.find_agent(&agent, None, true).await?;
    if session.is_caller(&found) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "that agent is you, and an agent can't end itself",
            "When your work is done, say so and end your turn.",
        ));
    }
    let target = KillTarget::Agent(found.id.clone());
    agent::end(&found.daemon(), "", target, None).await?;
    Ok(json!({"id": found.address(), "state": "ended"}))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

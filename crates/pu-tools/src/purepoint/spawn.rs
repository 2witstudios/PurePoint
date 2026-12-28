//! `agent_spawn`, and the starts it remembers for `agent_wait` and repeats.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use pu_core::mesh::machine_address::IdKind;
use pu_core::protocol::{Request, Response};
use pu_core::template::{self, Template};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Failure, Outcome, PATIENCE, Session, lock};
use crate::client::{accepted, same_call};
use crate::ops::agent::unexpected;
use crate::ops::spawn::{self, Agent, Place, Placed};
use crate::{Error, Here, Route, route};

/// Start an agent.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    /// Short name for the agent and its branch, such as `fix-login`.
    name: String,
    /// The task. Needed unless `template` is given.
    prompt: Option<String>,
    /// Name of one of the project's saved prompts, to use instead of `prompt`.
    template: Option<String>,
    /// Values for the template's variables.
    #[serde(default)]
    #[schemars(extend("default" = null))]
    variables: BTreeMap<String, String>,
    /// Which coding agent, such as `claude`, `codex` or `opencode`. Default:
    /// the project's.
    agent: Option<String>,
    /// What it may do, by a role's name, such as `reviewer`: reads and
    /// comments only. Default: the same as you.
    role: Option<String>,
    /// Start it in plan mode: it changes nothing until its plan is approved.
    #[serde(default)]
    plan_first: bool,
    /// Where it works. `new` (default): a new worktree, under yours if you
    /// are in one. `top_level`: a new worktree under none. `main_checkout`:
    /// no worktree. Or a worktree ID, to join that one.
    worktree: Option<String>,
    /// ID of the worktree to put the new one under.
    parent_worktree: Option<String>,
    /// Branch or full commit ID a new worktree starts from.
    base: Option<String>,
    /// Full path of another project. With `machine`, its path there.
    project: Option<String>,
    /// Another of the person's machines to run on.
    machine: Option<String>,
    /// Only to repeat an earlier start: the ID it returned.
    start_id: Option<String>,
}

/// Starts kept.
const KEPT: usize = 500;

/// The starts this server made, oldest first.
#[derive(Default)]
pub struct Starts(Mutex<Vec<Arc<Start>>>);

impl Starts {
    pub fn get(&self, id: &str) -> Option<Arc<Start>> {
        lock(&self.0).iter().find(|start| start.id == id).cloned()
    }
}

/// One start, carried out in the background so that no call has to last as
/// long as it does.
pub struct Start {
    pub id: String,
    args: Spawn,
    phase: watch::Sender<Phase>,
    known: Mutex<Known>,
}

/// What a start has found out so far.
#[derive(Default)]
struct Known {
    /// Set once the launch may have been sent. A repeat sends the same one.
    placed: Option<(Route, Placed, Agent)>,
    notes: Vec<String>,
}

#[derive(Debug, Clone)]
enum Phase {
    Starting,
    /// The daemon answered: this is how it stays.
    Settled(Outcome),
    /// Nothing was launched, or nobody knows: a repeat tries again.
    Unsettled(Failure),
}

impl Start {
    /// The start's outcome, once there is one.
    pub async fn outcome(&self) -> Outcome {
        let mut phase = self.phase.subscribe();
        let settled = phase
            .wait_for(|phase| !matches!(phase, Phase::Starting))
            .await
            .map(|phase| phase.clone());
        match settled {
            Ok(Phase::Settled(outcome)) => outcome.map(|value| self.with_notes(value)),
            Ok(Phase::Unsettled(failure)) => Err(failure),
            Ok(Phase::Starting) | Err(_) => unreachable!("the start holds its own phase"),
        }
    }

    fn note(&self, note: &str) {
        let note = note.strip_prefix("note: ").unwrap_or(note);
        lock(&self.known).notes.push(note.to_owned());
    }

    fn with_notes(&self, mut value: Value) -> Value {
        let notes = &lock(&self.known).notes;
        if !notes.is_empty() {
            value["notes"] = json!(notes);
        }
        value
    }

    /// The commit the new worktree starts at, when it has one of its own.
    fn commit(&self) -> Option<String> {
        let known = lock(&self.known);
        let (_, placed, _) = known.placed.as_ref()?;
        placed.commit.clone()
    }

    /// Whether `args` ask for this same start. After an unknown outcome the
    /// commit it was pinned to stands for the base it had.
    fn is(&self, args: &Spawn) -> bool {
        let mut args = args.clone();
        args.start_id = None;
        if args.base.is_some() && args.base == self.commit() {
            args.base = self.args.base.clone();
        }
        args == self.args
    }
}

fn invalid(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

pub async fn spawn(session: Session, args: Spawn) -> Outcome {
    check(&args)?;
    let start = begin(&session, args)?;
    let said = match tokio::time::timeout(PATIENCE, start.outcome()).await {
        Ok(outcome) => return outcome,
        Err(_) => json!({
            "state": "starting",
            "start_id": start.id,
            "next": "It goes on starting without this call. Pass start_id to agent_wait.",
        }),
    };
    let mut said = start.with_notes(said);
    if let Some(commit) = start.commit() {
        said["commit"] = json!(commit);
    }
    Ok(said)
}

/// Join the start `args` name, or begin a new one.
fn begin(session: &Session, mut args: Spawn) -> Result<Arc<Start>, Failure> {
    let mut starts = lock(&session.shared.starts.0);
    let id = args.start_id.take();
    let known = id
        .as_ref()
        .and_then(|id| starts.iter().find(|start| &start.id == id));
    if let Some(start) = known {
        if !start.is(&args) {
            let code = "OP_CONFLICT".into();
            let message = format!("{} was a start with other arguments", start.id);
            let detail = None;
            return Err(Error::DaemonError {
                code,
                message,
                detail,
            }
            .into());
        }
        let again = start.phase.send_if_modified(|phase| {
            let again = matches!(phase, Phase::Unsettled(_));
            if again {
                *phase = Phase::Starting;
            }
            again
        });
        if again {
            tokio::spawn(same_call(carry_out(session.clone(), start.clone())));
        }
        return Ok(start.clone());
    }
    let start = Arc::new(Start {
        id: id.unwrap_or_else(pu_core::id::start_id),
        args,
        phase: watch::Sender::new(Phase::Starting),
        known: Mutex::default(),
    });
    if starts.len() >= KEPT {
        let over = |start: &Arc<Start>| !matches!(*start.phase.borrow(), Phase::Starting);
        if let Some(oldest) = starts.iter().position(over) {
            starts.remove(oldest);
        }
    }
    starts.push(start.clone());
    tokio::spawn(same_call(carry_out(session.clone(), start.clone())));
    Ok(start)
}

/// Refuse what can never start, before anything is looked up.
fn check(args: &Spawn) -> Result<(), Failure> {
    let has_prompt = args
        .prompt
        .as_ref()
        .is_some_and(|text| !text.trim().is_empty());
    if has_prompt == args.template.is_some() {
        return Err(invalid(
            "a start needs either `prompt` or `template`",
            "Give one of them.",
        ));
    }
    if args.name.trim().is_empty() {
        return Err(invalid("`name` is empty", "Give the agent a short name."));
    }
    if args.template.is_none() && !args.variables.is_empty() {
        return Err(invalid(
            "`variables` are for a `template`",
            "Leave them out, or name the template.",
        ));
    }
    let worktree = args.worktree.as_deref().unwrap_or("new");
    let new = matches!(worktree, "new" | "top_level");
    if !new && args.base.is_some() {
        return Err(invalid(
            "`base` is for a new worktree, and this start makes none",
            "Leave out `base`, or leave out `worktree` for a new one.",
        ));
    }
    if args.parent_worktree.is_some() && (worktree != "new" || args.base.is_some()) {
        return Err(invalid(
            "a worktree under `parent_worktree` is new and starts from its parent's commit",
            "Leave out `worktree` and `base`, or leave out `parent_worktree`.",
        ));
    }
    let own = |id: &String| {
        let rest = id.strip_prefix("st-").unwrap_or_default();
        !rest.is_empty() && rest.len() <= 40 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    if args.start_id.as_ref().is_some_and(|id| !own(id)) {
        return Err(invalid(
            "`start_id` is not one agent_spawn returned",
            "Leave it out to start a new agent.",
        ));
    }
    Ok(())
}

async fn carry_out(session: Session, start: Arc<Start>) {
    // A bug in here must not leave callers waiting for ever.
    let work = tokio::spawn(same_call(run(session, start.clone())));
    let phase = work.await.unwrap_or_else(|error| {
        tracing::error!(%error, "a start failed");
        unknown(&start, "PurePoint's MCP server failed during the start")
    });
    start.phase.send_replace(phase);
}

async fn run(session: Session, start: Arc<Start>) -> Phase {
    let ready = lock(&start.known).placed.clone();
    let (route, placed, agent) = match ready {
        Some(ready) => ready,
        None => match prepare(&session, &start).await {
            Ok(ready) => {
                lock(&start.known).placed = Some(ready.clone());
                ready
            }
            // Nothing was launched.
            Err(failure) => return Phase::Unsettled(failure),
        },
    };
    session.progress.step("starting the agent");
    let gone = |launched: &spawn::Launched| {
        launched.unsettled().is_some() || matches!(launched.answer, Err(Error::DaemonNotRunning))
    };
    let mut launched = spawn::launch(&route, &placed, agent.clone()).await;
    if gone(&launched) {
        // The daemon may have been replaced. Its receipt says what became of
        // the first launch.
        if let Err(failure) = session.start_daemon().await {
            return unknown(&start, &failure.message);
        }
        launched = spawn::launch(&route, &placed, agent).await;
    }
    let is_gone = gone(&launched);
    match launched.answer {
        answer if is_gone => {
            let why = match answer {
                Ok(Response::Error { message, .. }) => message,
                Ok(_) => String::new(),
                Err(error) => error.to_string(),
            };
            unknown(&start, &why)
        }
        Ok(answer) => {
            // Turned away before the start was read: a repeat may get in.
            let busy = matches!(&answer, Response::Error { code, .. } if code == "BUSY");
            match result(&start, &route, &placed, answer) {
                Err(failure) if busy => Phase::Unsettled(failure),
                outcome => Phase::Settled(outcome),
            }
        }
        Err(error) => Phase::Settled(Err(error.into())),
    }
}

fn unknown(start: &Start, why: &str) -> Phase {
    let mut failure = Failure::new(
        "START_UNKNOWN",
        format!("the agent may or may not have started: {why}"),
        "Call agent_spawn again with the same arguments and this start_id: that never starts a second agent. If a `commit` is given here, pass it as `base`.",
    )
    .with("start_id", start.id.clone());
    if let Some(commit) = start.commit() {
        failure = failure.with("commit", commit);
    }
    Phase::Unsettled(failure)
}

fn result(start: &Start, route: &Route, placed: &Placed, answer: Response) -> Outcome {
    let answer = accepted(answer)
        .map_err(|error| Failure::from(error).with("start_id", start.id.clone()))?;
    let Response::SpawnResult {
        worktree_id,
        agent_id,
        missing_env,
        env_files_not_copied,
        ..
    } = answer
    else {
        return Err(unexpected("a start", &answer).into());
    };
    if !missing_env.is_empty() {
        start.note(&format!(
            "the project needs values this machine doesn't have for: {}",
            missing_env.join(", ")
        ));
    }
    if !env_files_not_copied.is_empty() {
        start.note(&format!(
            "not copied to the new worktree: {}",
            env_files_not_copied.join(", ")
        ));
    }
    let mut value = json!({
        "id": route.label(&agent_id),
        "state": "started",
        "start_id": start.id,
    });
    if let Some(worktree) = worktree_id {
        value["worktree"] = json!(route.label(&worktree));
    }
    if let Some(commit) = &placed.commit {
        value["commit"] = json!(commit);
        if let Some(base) = &placed.base {
            value["base"] = json!(base);
        }
    }
    Ok(value)
}

/// Decide what to launch and where.
async fn prepare(session: &Session, start: &Start) -> Result<(Route, Placed, Agent), Failure> {
    let args = &start.args;
    let to = destination(session, args).await?;
    let saved = match &args.template {
        Some(name) => Some(saved_prompt(session, &to, name, &args.variables).await?),
        None => None,
    };
    let progress = &session.progress;
    let notes = |note: &str| {
        start.note(note);
        progress.step(note.strip_prefix("note: ").unwrap_or(note));
    };
    let cloning = |update: &Response| {
        if let Response::CloneProgress { percent, .. } = update {
            progress.step(match percent {
                Some(percent) => format!("cloning the project: {percent}%"),
                None => "cloning the project".into(),
            });
        }
    };
    let mut placed = spawn::place(&to.route, &to.here, to.place, &notes, &cloning).await?;
    spawn::pin(&to.route, &mut placed).await?;
    let (prompt, saved_agent, command) = match saved {
        Some((prompt, agent, command)) => (prompt, agent, command),
        None => (args.prompt.clone().unwrap_or_default(), None, None),
    };
    let agent = Agent {
        prompt,
        agent: args.agent.clone().or(saved_agent).unwrap_or_default(),
        name: Some(args.name.clone()),
        command,
        op_id: Some(start.id.clone()),
        role: args.role.clone(),
        plan_mode: args.plan_first,
        ..Default::default()
    };
    Ok((to.route, placed, agent))
}

/// Which machine, project and worktree a start is for.
struct Destination {
    route: Route,
    here: Here,
    place: Place,
}

async fn destination(session: &Session, args: &Spawn) -> Result<Destination, Failure> {
    let socket = &session.shared.socket;
    let mut here = session.shared.here.clone();
    let mut place = Place {
        base: args.base.clone(),
        ..Default::default()
    };
    // A worktree's ID says which machine and project.
    let mut named = args.parent_worktree.as_deref();
    match args.worktree.as_deref() {
        None | Some("new") => {}
        Some("top_level") => place.top_level = true,
        Some("main_checkout") => place.root = true,
        Some(id) => named = Some(id),
    }
    let asked = match &args.machine {
        Some(name) => Some(Route::new(socket, route::resolve(socket, name).await?)),
        None => None,
    };
    if let Some(id) = named {
        let labelled = match &asked {
            Some(route) if !id.contains(':') => route.label(id),
            _ => id.to_owned(),
        };
        let project = args.project.as_deref();
        let found = session
            .find(&labelled, IdKind::Worktree, project, true)
            .await?;
        if asked.is_some_and(|asked| asked.label("") != found.route.label("")) {
            return Err(invalid(
                format!("{id} is not on the machine you named"),
                "Leave out `machine`: the ID says it.",
            ));
        }
        if args.parent_worktree.is_some() {
            place.parent_worktree = Some(found.id);
        } else {
            place.worktree = Some(found.id);
        }
        here.named = Some(match found.project {
            Some(project) => project,
            None => session.project().await?,
        });
        return Ok(Destination {
            route: found.route,
            here,
            place,
        });
    }
    let route = asked.unwrap_or_else(|| Route::here(socket));
    match &args.project {
        Some(project) => here.named = Some(project.clone()),
        None => {
            // Refuses a folder that is no project of PurePoint's.
            session.project().await?;
            place.at = route.is_remote();
        }
    }
    Ok(Destination { route, here, place })
}

/// A template's prompt, agent and command with its variables filled in. One
/// of a project given by its path on another machine is read there.
async fn saved_prompt(
    session: &Session,
    to: &Destination,
    name: &str,
    variables: &BTreeMap<String, String>,
) -> Result<(String, Option<String>, Option<String>), Failure> {
    let (daemon, project_root) = if to.place.at {
        let here = Route::here(&session.shared.socket);
        (here.daemon(), session.project().await?)
    } else {
        let root = match &to.here.named {
            Some(root) => root.clone(),
            None => session.project().await?,
        };
        (to.route.daemon(), root)
    };
    let request = Request::GetTemplate {
        project_root,
        name: name.to_owned(),
        scope: None,
    };
    let answer = daemon.ask(&request).await?;
    let Response::TemplateDetail {
        name,
        description,
        agent,
        body,
        source,
        command,
        variables: needed,
    } = answer
    else {
        return Err(unexpected("a template", &answer).into());
    };
    let missing: Vec<_> = needed
        .iter()
        .filter(|name| !variables.contains_key(*name))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(invalid(
            format!(
                "the template {name} needs a value for: {}",
                missing.join(", ")
            ),
            "Give each one in `variables`.",
        ));
    }
    let template = Template {
        name,
        description,
        agent,
        body,
        source,
        command,
    };
    let values: HashMap<_, _> = variables.clone().into_iter().collect();
    let prompt = template::render(&template, &values);
    let command = template::render_command(&template, &values);
    let agent = Some(template.agent).filter(|agent| !agent.is_empty());
    Ok((prompt, agent, command))
}

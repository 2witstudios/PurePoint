//! Every machine a command covers, asked at once: this one first, then the
//! others in the mesh. All commands that look at or search the whole mesh go
//! through here.
//!
//! - The roster is the list: a machine that can't be reached, is too old or
//!   refuses is named in the answer ([`Unanswered`]), never left out.
//! - Other machines share one deadline, so a slow one never holds the answer
//!   up beyond it. Requests still running then are hung up, which cancels
//!   them there. This machine is read directly and keeps its usual limits.
//! - `--machine` leaves just the machine it names. A computer in no mesh is
//!   the only machine there is, and reads nothing about a mesh.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::mesh::reach::State;
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::MeshSummary;
use pu_core::protocol::{InventoryKind, InventoryReport, Request, Response};
use pu_core::worktree_layout::same_dir;
use serde_json::{Map, Value, json};

use super::machine_view::{self, MachineProject};
use crate::address;
use crate::client::{self, Daemon};
use crate::error::CliError;

/// How long a view waits for the other machines, unless `--timeout` says.
pub const VIEW_WAIT: Duration = Duration::from_secs(1);
/// Machines asked at once.
const AT_ONCE: usize = 8;

/// One machine, and how to reach its daemon.
#[derive(Debug, Clone)]
pub struct Machine {
    /// `None` when this machine is in no mesh.
    pub member_id: Option<String>,
    /// Its name in the mesh, or `local` when this machine is in none: either
    /// works with `--machine`.
    pub name: String,
    pub local: bool,
    pub daemon: Daemon,
}

impl Machine {
    pub fn json(&self) -> Value {
        json!({"member_id": self.member_id, "name": self.name, "local": self.local})
    }

    /// This machine, with every answer due within `wait` if it is another one.
    pub fn within(&self, wait: Duration) -> Self {
        let mut machine = self.clone();
        if !self.local {
            machine.daemon = self.daemon.within(wait);
        }
        machine
    }
}

/// A machine that could not be asked, and why.
#[derive(Debug, Clone)]
pub struct Unanswered {
    pub machine: Machine,
    pub state: State,
    pub code: String,
    pub message: String,
}

impl Unanswered {
    pub fn new(machine: Machine, error: &CliError) -> Self {
        let (code, message) = match error {
            CliError::DaemonError { code, message, .. } => (code.clone(), message.clone()),
            other => ("ERROR".into(), other.to_string()),
        };
        let state = if code == client::TIMEOUT {
            State::Timeout
        } else {
            State::of_code(&code)
        };
        Self {
            machine,
            state,
            code,
            message,
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "machine": self.machine.json(),
            "state": self.state.as_str(),
            "error": {"code": self.code, "message": self.message},
        })
    }

    /// Why, for a person: `mini didn't answer in 1 s`.
    pub fn line(&self) -> String {
        let name = &self.machine.name;
        match self.state {
            State::Timeout => format!("{name} {}", self.message),
            // Not a failure: the policy that added this machine is on its way.
            State::NotListed => format!(
                "{name} doesn't know this machine yet. It will once it gets the mesh policy that added this machine."
            ),
            State::Version if self.code == "PARSE_ERROR" => {
                format!("{name} needs a newer PurePoint to work with this machine")
            }
            _ => format!("{name}: {}: {}", self.code, self.message),
        }
    }
}

pub fn unanswered_json(unanswered: &[Unanswered]) -> Value {
    unanswered.iter().map(Unanswered::json).collect()
}

/// The machines that didn't answer, after a view's text.
pub fn print_unanswered(unanswered: &[Unanswered]) {
    if !unanswered.is_empty() {
        println!("\nNot shown, because they couldn't be asked:");
    }
    for machine in unanswered {
        println!("  {}", machine.line());
    }
}

/// The machines a command covers.
pub struct Covered {
    /// This machine first, unless `--machine` names another.
    pub machines: Vec<Machine>,
    /// This machine's mesh, unless the command is for another machine alone.
    pub mesh: Option<MeshSummary>,
}

impl Covered {
    /// Whether text has to name the machines.
    pub fn several(&self) -> bool {
        self.machines.len() > 1
    }
}

/// The machines this invocation covers: every one, or the one it names.
pub async fn covered(socket: &Path) -> Result<Covered, CliError> {
    if let Some((member_id, name)) = address::routed_member() {
        return Ok(Covered {
            machines: vec![Machine {
                member_id: Some(member_id.into()),
                name: name.into(),
                local: false,
                daemon: Daemon::selected(socket),
            }],
            mesh: None,
        });
    }
    let mut all = everywhere(socket).await?;
    if address::names_this_machine() {
        all.machines.truncate(1);
    }
    Ok(all)
}

/// Every machine in the mesh, this one first, whatever the invocation names.
pub async fn everywhere(socket: &Path) -> Result<Covered, CliError> {
    let mesh = if address::has_membership(socket) {
        address::local_mesh(socket).await?
    } else {
        None
    };
    let Some((mesh, roster)) = mesh else {
        return Ok(Covered {
            machines: vec![Machine {
                member_id: None,
                name: address::LOCAL.into(),
                local: true,
                daemon: Daemon::new(socket, None),
            }],
            mesh: None,
        });
    };
    let me = Machine {
        name: roster
            .iter()
            .find(|entry| entry.id == mesh.member_id)
            .map_or(address::LOCAL.into(), |entry| entry.name.clone()),
        member_id: Some(mesh.member_id.clone()),
        local: true,
        daemon: Daemon::new(socket, None),
    };
    let others = roster
        .into_iter()
        .filter(|entry| entry.kind == MemberKind::Computer && entry.id != mesh.member_id)
        .map(|entry| Machine {
            daemon: Daemon::new(socket, Some(entry.id.clone())),
            member_id: Some(entry.id),
            name: entry.name,
            local: false,
        });
    Ok(Covered {
        machines: std::iter::once(me).chain(others).collect(),
        mesh: Some(mesh),
    })
}

/// Run `ask` for every machine at once and return each answer as it comes.
/// `ask` gets the machine with its deadline set.
pub fn ask_each<T, F, Fut>(
    machines: &[Machine],
    wait: Duration,
    ask: F,
) -> tokio::task::JoinSet<(usize, Result<T, CliError>)>
where
    T: Send + 'static,
    F: Fn(Machine) -> Fut,
    Fut: Future<Output = Result<T, CliError>> + Send + 'static,
{
    let permits = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut answers = tokio::task::JoinSet::new();
    for (index, machine) in machines.iter().enumerate() {
        let permits = permits.clone();
        // A machine asked alone gets the time its requests usually have.
        let machine = if machines.len() > 1 {
            machine.within(wait)
        } else {
            machine.clone()
        };
        let answer = ask(machine);
        answers.spawn(async move {
            // Past the deadline every request ends at once, so the machines
            // still waiting here end soon after it.
            let _permit = permits.acquire_owned().await;
            (index, answer.await)
        });
    }
    answers
}

/// What the machines answered, in their order, and those that didn't. This
/// machine, or the only one asked, has to answer.
pub async fn ask_all<T, F, Fut>(
    machines: &[Machine],
    wait: Duration,
    ask: F,
) -> Result<(Vec<(Machine, T)>, Vec<Unanswered>), CliError>
where
    T: Send + 'static,
    F: Fn(Machine) -> Fut,
    Fut: Future<Output = Result<T, CliError>> + Send + 'static,
{
    let mut answers: Vec<Option<Result<T, CliError>>> = machines.iter().map(|_| None).collect();
    let mut asked = ask_each(machines, wait, ask);
    while let Some(done) = asked.join_next().await {
        if let Ok((index, answer)) = done {
            answers[index] = Some(answer);
        }
    }
    let (mut answered, mut unanswered) = (Vec::new(), Vec::new());
    for (machine, answer) in machines.iter().zip(answers) {
        // `None`: the task died.
        let answer = answer.unwrap_or_else(|| Err(CliError::Other("the call failed".into())));
        match answer {
            Ok(answer) => answered.push((machine.clone(), answer)),
            Err(error) if machine.local || machines.len() == 1 => return Err(error),
            Err(error) => unanswered.push(Unanswered::new(machine.clone(), &error)),
        }
    }
    Ok((answered, unanswered))
}

/// A machine's inventory.
pub async fn inventory(
    daemon: &Daemon,
    project_root: Option<String>,
    kind: InventoryKind,
    state: Option<pu_core::protocol::AgentQueryState>,
) -> Result<InventoryReport, CliError> {
    let request = Request::Inventory {
        project_root,
        kind,
        state,
    };
    match daemon.ask(&request).await? {
        Response::Inventory(report) => Ok(report),
        _ => Err(CliError::Other("daemon returned no inventory".into())),
    }
}

/// The projects a view covers.
#[derive(Debug, Clone)]
pub enum Pick {
    All,
    /// `--project` here, and the same repository on the other machines.
    Joined {
        root: String,
        key: String,
    },
    /// `--project`, on one machine.
    Only(String),
    /// `--project` names a root this machine doesn't have: whichever machine
    /// has it says which repository it is, so all are read, then narrowed
    /// with [`Pick::narrow`].
    Elsewhere(String),
}

impl Pick {
    pub fn takes(&self, machine: &Machine, project: &MachineProject) -> bool {
        match self {
            Self::All | Self::Elsewhere(_) => true,
            Self::Only(root) => same_dir(&project.root, root),
            Self::Joined { root, .. } if machine.local => same_dir(&project.root, root),
            Self::Joined { key, .. } => project.remote_key.as_ref() == Some(key),
        }
    }

    /// With [`Pick::Elsewhere`], which of `projects` are the one it names:
    /// the root itself, and its repository's other checkouts.
    pub fn narrow<'a>(
        &self,
        projects: impl Iterator<Item = &'a MachineProject>,
    ) -> Box<dyn Fn(&MachineProject) -> bool> {
        let named = match self {
            Self::Elsewhere(root) => {
                let keys: Vec<String> = projects
                    .filter(|project| project.root == *root)
                    .filter_map(|project| project.remote_key.clone())
                    .collect();
                Some((root.clone(), keys))
            }
            _ => None,
        };
        Box::new(move |project| {
            named.as_ref().is_none_or(|(root, keys)| {
                project.root == *root
                    || project
                        .remote_key
                        .as_ref()
                        .is_some_and(|key| keys.contains(key))
            })
        })
    }
}

/// What `--project` picks. A project no other machine can have leaves this
/// machine alone in `covered`.
pub async fn pick(covered: &mut Covered) -> Result<Pick, CliError> {
    let Some(root) = super::explicit_project() else {
        return Ok(Pick::All);
    };
    if !covered.several() {
        return Ok(Pick::Only(root));
    }
    let here = machine_view::registered_projects(&covered.machines[0].daemon).await?;
    match here
        .into_iter()
        .find(|project| same_dir(&project.root, &root))
    {
        Some(MachineProject {
            remote_key: Some(key),
            ..
        }) => Ok(Pick::Joined { root, key }),
        Some(_) => {
            covered.machines.truncate(1);
            Ok(Pick::Only(root))
        }
        None => Ok(Pick::Elsewhere(root)),
    }
}

/// `--project` named a root no machine that answered has. A folder here is
/// still asked for, as its daemon says best what is wrong with it.
pub fn not_a_project(root: &str, unanswered: &[Unanswered]) -> CliError {
    let mut message = format!("no machine has a project at {root}");
    if !unanswered.is_empty() {
        message = format!("no machine that answered has a project at {root}");
        for machine in unanswered {
            message.push_str(&format!("\n  {}", machine.line()));
        }
    }
    CliError::Other(message)
}

/// One machine's copy of a project, and its answer.
#[derive(Debug)]
pub struct Checkout {
    pub machine: Machine,
    pub project: MachineProject,
    pub answer: Result<Response, CliError>,
}

/// What a view asks each project.
#[derive(Clone)]
pub struct Question<F> {
    pub request: F,
    /// The answer of a project with no agents or worktrees, which another
    /// machine isn't asked for.
    pub nothing: Response,
}

/// Ask each project of `machine` that `pick` takes.
pub async fn checkouts<F: Fn(&str) -> Request>(
    machine: &Machine,
    projects: Vec<MachineProject>,
    pick: &Pick,
    question: &Question<F>,
) -> Vec<Checkout> {
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|project| pick.takes(machine, project))
        .collect();
    let to_ask: Vec<_> = projects
        .iter()
        .filter(|project| project.available && (machine.local || !project.empty))
        .cloned()
        .collect();
    let mut answers: std::collections::HashMap<_, _> =
        machine_view::fan_out(&machine.daemon, &to_ask, &question.request)
            .await
            .into_iter()
            .collect();
    let answer = |project: &MachineProject| match answers.remove(&project.root) {
        Some(answer) => answer,
        None if project.available => Ok(question.nothing.clone()),
        None => Err(CliError::Other(
            project
                .error
                .clone()
                .unwrap_or_else(|| "project unavailable".into()),
        )),
    };
    let answers: Vec<_> = projects.iter().map(answer).collect();
    projects
        .into_iter()
        .zip(answers)
        .map(|(project, answer)| Checkout {
            machine: machine.clone(),
            project,
            answer,
        })
        .collect()
}

/// Every project's answer, from every machine.
pub struct View {
    pub checkouts: Vec<Checkout>,
    pub unanswered: Vec<Unanswered>,
    pub several: bool,
}

/// Ask every covered project `question`.
pub async fn view<F>(
    socket: &Path,
    timeout: Option<u64>,
    question: Question<F>,
) -> Result<View, CliError>
where
    F: Fn(&str) -> Request + Clone + Send + Sync + 'static,
{
    let mut covered = covered(socket).await?;
    let pick = pick(&mut covered).await?;
    if let Pick::Only(root) = &pick {
        return only(&covered.machines[0], root, &question).await;
    }
    let (answered, unanswered) = ask_all(&covered.machines, wait(timeout), |machine| {
        let (pick, question) = (pick.clone(), question.clone());
        async move {
            let projects = machine_view::registered_projects(&machine.daemon).await?;
            Ok(checkouts(&machine, projects, &pick, &question).await)
        }
    })
    .await?;
    let mut checkouts: Vec<_> = answered.into_iter().flat_map(|(_, found)| found).collect();
    let wanted = pick.narrow(checkouts.iter().map(|checkout| &checkout.project));
    checkouts.retain(|checkout| wanted(&checkout.project));
    if let Pick::Elsewhere(root) = &pick
        && checkouts.is_empty()
    {
        if Path::new(root).is_dir() {
            return only(&covered.machines[0], root, &question).await;
        }
        return Err(not_a_project(root, &unanswered));
    }
    Ok(View {
        checkouts,
        unanswered,
        several: covered.several(),
    })
}

/// One project on one machine, registered or not.
pub async fn only<F: Fn(&str) -> Request>(
    machine: &Machine,
    root: &str,
    question: &Question<F>,
) -> Result<View, CliError> {
    let answer = machine.daemon.ask(&(question.request)(root)).await?;
    Ok(View {
        checkouts: vec![Checkout {
            machine: machine.clone(),
            project: MachineProject::unlisted(root),
            answer: Ok(answer),
        }],
        unanswered: Vec::new(),
        several: false,
    })
}

pub fn wait(timeout: Option<u64>) -> Duration {
    timeout.map_or(VIEW_WAIT, Duration::from_secs)
}

impl View {
    pub fn projects(&self) -> Vec<Project<'_>> {
        join(self.checkouts.iter(), self.several)
    }

    /// The rows of a view narrowed with `--project`, as one project's.
    /// Fails when no machine could read it.
    pub fn one_project(&mut self) -> Result<Map<String, Value>, CliError> {
        let rows = rows_of(self.checkouts.iter());
        match rows {
            Some(rows) => Ok(rows),
            None => Err(self
                .checkouts
                .drain(..)
                .find_map(|checkout| checkout.answer.err())
                .unwrap_or_else(|| CliError::Other("no project".into()))),
        }
    }

    /// The fields each JSON view of one project adds to its rows.
    pub fn add_json(&self, value: &mut Value) {
        if value.get("remote_key").is_none() {
            value["remote_key"] = json!(
                self.checkouts
                    .iter()
                    .find_map(|checkout| checkout.project.remote_key.as_ref())
            );
        }
        value["checkouts"] = self.checkouts.iter().map(Checkout::json).collect();
        value["unanswered"] = unanswered_json(&self.unanswered);
    }

    /// Print every project under its name, each machine's part with `body`.
    pub fn print(
        &self,
        body: impl Fn(&Response) -> Result<bool, CliError>,
        nothing: &str,
        more: impl Fn(&Checkout),
    ) -> Result<(), CliError> {
        use owo_colors::OwoColorize as _;
        for project in self.projects() {
            let first = project.checkouts[0];
            let one = project.checkouts.len() == 1;
            println!();
            if !self.several {
                println!("{} {}", first.name().bold(), first.project.root.dimmed());
            } else if one {
                println!(
                    "{} {} on {}",
                    first.name().bold(),
                    first.project.root.dimmed(),
                    first.machine.name.bold()
                );
            } else {
                println!("{}", first.name().bold());
            }
            for checkout in &project.checkouts {
                if !one {
                    println!(
                        "on {} {}",
                        checkout.machine.name.bold(),
                        checkout.project.root.dimmed()
                    );
                }
                match &checkout.answer {
                    Ok(answer) => {
                        if !body(answer)? {
                            println!("{}", nothing.dimmed());
                        }
                    }
                    Err(error) => println!("{} {error}", "unavailable:".red().bold()),
                }
                more(checkout);
            }
        }
        Ok(())
    }
}

impl Checkout {
    fn name(&self) -> &str {
        &self.project.name
    }

    fn json(&self) -> Value {
        json!({
            "machine": self.machine.json(),
            "project_root": self.project.root,
            "available": self.answer.is_ok(),
            "error": self.answer.as_ref().err().map(ToString::to_string),
        })
    }
}

/// One project: every machine's copy of a repository.
pub struct Project<'a> {
    pub checkouts: Vec<&'a Checkout>,
}

/// Checkouts of one repository are one project; one with no remote stays by
/// itself. Alone, a machine's own checkouts are listed as it lists them.
pub fn join<'a>(checkouts: impl Iterator<Item = &'a Checkout>, several: bool) -> Vec<Project<'a>> {
    let mut projects: Vec<Project<'a>> = Vec::new();
    for checkout in checkouts {
        let key = checkout.project.remote_key.as_ref().filter(|_| several);
        let joined = key.and_then(|key| {
            projects
                .iter_mut()
                .find(|project| project.checkouts[0].project.remote_key.as_ref() == Some(key))
        });
        match joined {
            Some(project) => project.checkouts.push(checkout),
            None => projects.push(Project {
                checkouts: vec![checkout],
            }),
        }
    }
    projects
}

impl Project<'_> {
    /// What every JSON view says of a project. `project_root` and `name` are
    /// this machine's when it has the project.
    pub fn json(&self) -> Value {
        let first = self.checkouts[0];
        let mut value = json!({
            "project_root": first.project.root,
            "name": first.project.name,
            "remote_key": first.project.remote_key,
            "checkouts": self.checkouts.iter().map(|checkout| checkout.json()).collect::<Value>(),
        });
        let errors: Vec<_> = self
            .checkouts
            .iter()
            .filter_map(|checkout| {
                let error = checkout.answer.as_ref().err()?;
                Some(if self.checkouts.len() == 1 {
                    error.to_string()
                } else {
                    format!("{}: {error}", checkout.machine.name)
                })
            })
            .collect();
        if !errors.is_empty() {
            value["error"] = json!(errors.join("; "));
        }
        value
    }

    /// Every machine's rows together; `None` when none could be read.
    pub fn rows(&self) -> Option<Map<String, Value>> {
        rows_of(self.checkouts.iter().copied())
    }
}

/// The answers' lists put together, each row naming its machine and root.
fn rows_of<'a>(checkouts: impl Iterator<Item = &'a Checkout>) -> Option<Map<String, Value>> {
    let mut all: Option<Map<String, Value>> = None;
    for checkout in checkouts {
        let Some(Value::Object(answer)) = checkout
            .answer
            .as_ref()
            .ok()
            .and_then(|answer| serde_json::to_value(answer).ok())
        else {
            continue;
        };
        let all = all.get_or_insert_default();
        for (field, value) in answer {
            let Value::Array(mut rows) = value else {
                all.entry(field).or_insert(value);
                continue;
            };
            for row in &mut rows {
                tag(row, &checkout.machine, Some(&checkout.project.root));
                // A worktree's own agents, by ID or in a list.
                match row.get_mut("agents") {
                    Some(Value::Object(agents)) => agents.values_mut().for_each(|agent| {
                        tag(agent, &checkout.machine, Some(&checkout.project.root))
                    }),
                    Some(Value::Array(agents)) => agents.iter_mut().for_each(|agent| {
                        tag(agent, &checkout.machine, Some(&checkout.project.root))
                    }),
                    _ => {}
                }
            }
            match all.entry(field).or_insert_with(|| json!([])) {
                Value::Array(list) => list.append(&mut rows),
                other => *other = Value::Array(rows),
            }
        }
    }
    all
}

/// Name a row's machine and, unless it says so itself, its project's root.
pub fn tag(row: &mut Value, machine: &Machine, root: Option<&str>) {
    let Some(row) = row.as_object_mut() else {
        return;
    };
    row.insert("machine".into(), machine.json());
    if let Some(root) = root {
        row.entry("project_root").or_insert_with(|| json!(root));
    }
}

#[cfg(test)]
#[path = "machines_tests.rs"]
pub mod tests;

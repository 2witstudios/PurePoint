//! Every machine a call covers, asked at once: this one first, then the
//! others in the mesh. All that look at or search the whole mesh go through
//! here.
//!
//! - The roster is the list: a machine that can't be reached, is too old or
//!   refuses is named in the answer ([`Unanswered`]), never left out.
//! - Other machines share one deadline, so a slow one never holds the answer
//!   up beyond it. Requests still running then are hung up, which cancels
//!   them there. This machine is read directly and keeps its usual limits.
//! - A computer in no mesh is the only machine there is, and reads nothing
//!   about a mesh.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pu_core::canon::canonicalize;
use pu_core::mesh::machine_address::LOCAL;
use pu_core::mesh::reach::State;
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::MeshSummary;
use pu_core::protocol::{InventoryKind, InventoryReport, ProjectInventoryEntry, Request, Response};
use pu_core::worktree_layout::same_dir;
use serde_json::{Value, json};

use crate::client::{self, Daemon};
use crate::{Error, Route, route};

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

    /// Its name for a terminal: it is another machine's word.
    pub fn shown(&self) -> String {
        pu_core::mesh::store::printable(&self.name)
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
    pub fn new(machine: Machine, error: &Error) -> Self {
        let (code, message) = match error {
            Error::DaemonError { code, message, .. } => (code.clone(), message.clone()),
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
        let name = &self.machine.shown();
        let message = pu_core::mesh::store::printable(&self.message);
        match self.state {
            State::Timeout => format!("{name} {message}"),
            // Not a failure: the policy that added this machine is on its way.
            State::NotListed => format!(
                "{name} doesn't know this machine yet. It will once it gets the mesh policy that added this machine."
            ),
            State::Version if self.code == "PARSE_ERROR" => {
                format!("{name} needs a newer PurePoint to work with this machine")
            }
            _ => format!("{name}: {}: {message}", self.code),
        }
    }
}

/// The machines a command covers.
pub struct Covered {
    /// This machine first, unless `--machine` names another.
    pub machines: Vec<Machine>,
    /// This machine's mesh, unless the command is for another machine alone.
    pub mesh: Option<MeshSummary>,
    /// The member ID of the mesh's hub, when `mesh` is known.
    pub hub: Option<String>,
}

impl Covered {
    /// Whether text has to name the machines.
    pub fn several(&self) -> bool {
        self.machines.len() > 1
    }
}

/// Which machines a call is for.
#[derive(Debug, Clone)]
pub enum Reach {
    Every,
    /// The one it named, which may be this one.
    One(Route),
}

/// The machines a call covers.
pub async fn covered(socket: &Path, reach: &Reach) -> Result<Covered, Error> {
    if let Reach::One(route) = reach
        && let Some((member_id, name)) = route.remote()
    {
        return Ok(Covered {
            machines: vec![Machine {
                member_id: Some(member_id.into()),
                name: name.into(),
                local: false,
                daemon: route.daemon(),
            }],
            mesh: None,
            hub: None,
        });
    }
    let mut all = everywhere(socket).await?;
    if matches!(reach, Reach::One(_)) {
        all.machines.truncate(1);
    }
    Ok(all)
}

/// Every machine in the mesh, this one first, whatever the call names.
pub async fn everywhere(socket: &Path) -> Result<Covered, Error> {
    let mesh = if route::has_membership(socket) {
        route::local_mesh(socket).await?
    } else {
        None
    };
    let Some((mesh, policy)) = mesh else {
        return Ok(Covered {
            machines: vec![Machine {
                member_id: None,
                name: LOCAL.into(),
                local: true,
                daemon: Daemon::new(socket, None),
            }],
            mesh: None,
            hub: None,
        });
    };
    let me = Machine {
        name: policy
            .members
            .iter()
            .find(|entry| entry.id == mesh.member_id)
            .map_or(LOCAL.into(), |entry| entry.name.clone()),
        member_id: Some(mesh.member_id.clone()),
        local: true,
        daemon: Daemon::new(socket, None),
    };
    let others = policy
        .members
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
        hub: policy.hub,
    })
}

/// Run `ask` for every machine at once and return each answer as it comes.
/// `ask` gets the machine with its deadline set.
pub fn ask_each<T, F, Fut>(
    machines: &[Machine],
    wait: Duration,
    ask: F,
) -> tokio::task::JoinSet<(usize, Result<T, Error>)>
where
    T: Send + 'static,
    F: Fn(Machine) -> Fut,
    Fut: Future<Output = Result<T, Error>> + Send + 'static,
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
        answers.spawn(crate::client::same_call(async move {
            // Past the deadline every request ends at once, so the machines
            // still waiting here end soon after it.
            let _permit = permits.acquire_owned().await;
            (index, answer.await)
        }));
    }
    answers
}

/// What the machines answered, in their order, and those that didn't. This
/// machine, or the only one asked, has to answer.
pub async fn ask_all<T, F, Fut>(
    machines: &[Machine],
    wait: Duration,
    ask: F,
) -> Result<(Vec<(Machine, T)>, Vec<Unanswered>), Error>
where
    T: Send + 'static,
    F: Fn(Machine) -> Fut,
    Fut: Future<Output = Result<T, Error>> + Send + 'static,
{
    let mut answers: Vec<Option<Result<T, Error>>> = machines.iter().map(|_| None).collect();
    let mut asked = ask_each(machines, wait, ask);
    while let Some(done) = asked.join_next().await {
        if let Ok((index, answer)) = done {
            answers[index] = Some(answer);
        }
    }
    let (mut answered, mut unanswered) = (Vec::new(), Vec::new());
    for (machine, answer) in machines.iter().zip(answers) {
        // `None`: the task died.
        let answer = answer.unwrap_or_else(|| Err(Error::Other("the call failed".into())));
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
) -> Result<InventoryReport, Error> {
    let request = Request::Inventory {
        project_root,
        kind,
        state,
    };
    match daemon.ask(&request).await? {
        Response::Inventory(report) => Ok(report),
        _ => Err(Error::Other("daemon returned no inventory".into())),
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
    ) -> Box<dyn Fn(&MachineProject) -> bool + Send> {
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

/// What naming a project picks. A project no other machine can have leaves this
/// machine alone in `covered`.
pub async fn pick(covered: &mut Covered, project: Option<String>) -> Result<Pick, Error> {
    let Some(root) = project else {
        return Ok(Pick::All);
    };
    if !covered.several() {
        return Ok(Pick::Only(root));
    }
    let here = registered_projects(&covered.machines[0].daemon).await?;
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
pub fn not_a_project(root: &str, unanswered: &[Unanswered]) -> Error {
    let mut message = format!("no machine has a project at {root}");
    if !unanswered.is_empty() {
        message = format!("no machine that answered has a project at {root}");
        for machine in unanswered {
            message.push_str(&format!("\n  {}", machine.line()));
        }
    }
    Error::Other(message)
}

pub fn wait(timeout: Option<u64>) -> Duration {
    timeout.map_or(VIEW_WAIT, Duration::from_secs)
}

/// One registered project as its daemon reports it.
#[derive(Debug, Clone)]
pub struct MachineProject {
    pub root: String,
    pub name: String,
    pub available: bool,
    pub error: Option<String>,
    /// Its repository: what joins checkouts on several machines.
    pub remote_key: Option<String>,
    /// It has no agents and no worktrees.
    pub empty: bool,
}

impl MachineProject {
    /// A root its daemon was asked about without the registry.
    pub fn unlisted(root: &str) -> Self {
        Self {
            root: root.into(),
            name: Path::new(root)
                .file_name()
                .map_or(root.into(), |name| name.to_string_lossy().into_owned()),
            available: true,
            error: None,
            remote_key: None,
            empty: false,
        }
    }
}

impl From<ProjectInventoryEntry> for MachineProject {
    fn from(entry: ProjectInventoryEntry) -> Self {
        Self {
            root: entry.project_root,
            name: entry.name,
            available: entry.available,
            error: entry.error,
            remote_key: entry.identity.remote_key,
            empty: entry.counts.agents == 0 && entry.counts.worktrees == 0,
        }
    }
}

/// The projects a daemon serves, in registry order.
pub async fn registered_projects(daemon: &Daemon) -> Result<Vec<MachineProject>, Error> {
    let report = inventory(daemon, None, InventoryKind::Projects, None).await?;
    Ok(report.projects.into_iter().map(Into::into).collect())
}

/// True when `root` is, or sits under, a registered project.
pub fn is_served(projects: &[MachineProject], root: &str) -> bool {
    let canonical = canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
    projects.iter().any(|p| {
        canonicalize(&p.root)
            .map(|project| canonical == project || canonical.starts_with(&project))
            .unwrap_or(false)
    })
}

/// Folder-inherent calls resolve their project from the current directory.
/// When that directory is not one the daemon serves, report the real options
/// — the registered projects — instead of letting a manifest error surface.
pub async fn ensure_registered(daemon: &Daemon, root: &str) -> Result<(), Error> {
    let projects = registered_projects(daemon).await?;
    if projects.is_empty() {
        return Err(Error::Other(format!(
            "{root} is not registered with this daemon — add it with `pu init` or `pu projects add`"
        )));
    }
    if is_served(&projects, root) {
        return Ok(());
    }
    let mut message = format!("{root} is not a project this daemon serves. Registered projects:");
    for project in &projects {
        message.push_str(&format!("\n  {}", project.root));
    }
    message.push_str(
        "\n\ncd into a project or pass --project <root>; `pu status` shows the machine view from anywhere",
    );
    Err(Error::Other(message))
}

#[cfg(test)]
#[path = "machines_tests.rs"]
mod tests;

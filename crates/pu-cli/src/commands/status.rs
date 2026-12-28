use owo_colors::OwoColorize;
use pu_core::protocol::{
    AgentInventoryEntry, AgentStatusReport, InventoryKind, MeshDeviceAccess, ProjectGitIdentity,
    Request, Response, UnboundMachineSocket,
};
use pu_core::signals::{SignalActivity, SignalSnapshot};
use pu_core::types::AgentStatus;

use crate::client;
use crate::commands::machine_rows::{self, Row};
use crate::commands::machine_view::{self, MachineProject};
use crate::commands::machines::{self, Checkout, Machine, Pick, Question, View};
use crate::commands::{agent_project_root, project_root_string};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

pub async fn run(
    socket: &Path,
    agent: Option<String>,
    timeout: Option<u64>,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    if let Some(agent) = agent {
        let project_root = agent_project_root();
        let resp = client::send_request(
            socket,
            &Request::Status {
                project_root,
                agent_id: Some(agent),
            },
        )
        .await?;
        let resp = output::check_response(resp, json)?;
        output::print_response(&resp, json)?;
        return Ok(());
    }
    // An explicit --project (or --home) keeps the single-project view, with
    // the machine and mesh identity beside it; plain status answers for every
    // project, from any directory.
    if crate::commands::explicit_project().is_some() {
        single_project(socket, timeout, json).await?;
    } else {
        board(socket, timeout, json).await?;
    }
    if !json {
        crate::commands::whose::hint(socket).await;
    }
    Ok(())
}

/// A project's agents and worktrees.
pub fn question() -> Question<fn(&str) -> Request> {
    Question {
        request: |root| Request::Status {
            project_root: root.to_owned(),
            agent_id: None,
        },
        nothing: Response::StatusReport {
            worktrees: Vec::new(),
            agents: Vec::new(),
        },
    }
}

/// Print a project's agents and worktrees; `false` when it has none.
fn print_report(answer: &Response) -> Result<bool, CliError> {
    if matches!(answer, Response::StatusReport { worktrees, agents }
        if worktrees.is_empty() && agents.is_empty())
    {
        return Ok(false);
    }
    output::print_response(answer, false)?;
    Ok(true)
}

async fn single_project(socket: &Path, timeout: Option<u64>, json: bool) -> Result<(), CliError> {
    let project_root = project_root_string()?;
    let mut view = machines::view(socket, timeout, question())
        .await
        .map_err(|error| output::refused(error, json))?;
    let rows = view.one_project()?;
    // The machine this project is on (C9). The local enrolment record adds its
    // key store, but never to a remote daemon's ID.
    let pu_dir = if crate::address::is_remote() {
        None
    } else {
        socket.parent()
    };
    let identity = crate::machine_identity::query(socket, pu_dir)
        .await
        .unwrap_or_default();
    if json {
        // The project's git identity (C1) and the machine's identity (C9),
        // beside `worktrees` and `agents`.
        let project = project_identity(socket, &project_root).await;
        let mut value = status_json(rows.into(), project.as_ref())?;
        view.add_json(&mut value);
        if let Some(object) = value.as_object_mut() {
            identity.add_json_fields(object);
            // MESH-ROOT: this machine's mesh, when it is in one (an older
            // daemon answers PARSE_ERROR and adds nothing).
            if let Some(mesh) = mesh_status(socket).await {
                object.insert("mesh".into(), mesh);
            }
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    if view.several {
        view.print(print_report, "no agents", |_| {})?;
        machines::print_unanswered(&view.unanswered);
    } else if let Some(Ok(report)) = view.checkouts.first().map(|checkout| &checkout.answer) {
        output::print_response(report, false)?;
    }
    if let Some(line) = identity.describe() {
        println!("Machine {line}");
    }
    Ok(())
}

/// What one machine shows on the board.
struct MachineBoard {
    row: Row,
    checkouts: Vec<Checkout>,
    /// Agents the per-project reports cannot show: standalone shells come
    /// from the global inventory, machine Home agents from a Home-scoped
    /// query (global inventory excludes them by design).
    standalone: Vec<AgentInventoryEntry>,
    /// Why Home could not be read, instead of passing it as empty.
    standalone_error: Option<String>,
    /// Live sessions of unavailable projects, kept beside those projects'
    /// errors.
    by_unavailable_root: HashMap<String, Vec<AgentInventoryEntry>>,
}

/// Read one machine's board. `load`: its load too, which is only as good as
/// the wait allows and never holds the rest up.
async fn machine_board(
    machine: Machine,
    load: bool,
    wait: Duration,
) -> Result<MachineBoard, CliError> {
    let started = Instant::now();
    let daemon = &machine.daemon;
    let stats = async {
        if !load {
            return None;
        }
        match daemon.within(wait).ask(&Request::MachineStats).await {
            Ok(Response::MachineStats(stats)) => Some(stats),
            _ => None,
        }
    };
    let board = async {
        let (health, report) = tokio::join!(
            daemon.ask(&Request::Health),
            machines::inventory(daemon, None, InventoryKind::Agents, None)
        );
        let report = report?;
        let projects: Vec<MachineProject> =
            report.projects.iter().cloned().map(Into::into).collect();
        let extras = machine_view::inventory_extras(&projects, report.agents.clone());
        let home = async {
            match &health {
                Ok(health) => machine_view::home_agents(daemon, health).await,
                Err(error) => Err(CliError::Other(error.to_string())),
            }
        };
        let question = question();
        let (home, checkouts) = tokio::join!(
            home,
            machines::checkouts(&machine, projects, &Pick::All, &question)
        );
        Ok::<_, CliError>((
            health.ok(),
            report,
            extras,
            home,
            checkouts,
            started.elapsed(),
        ))
    };
    let (stats, board) = tokio::join!(stats, board);
    let (health, report, extras, home, checkouts, took) = board?;
    let mut standalone = extras.standalone;
    let standalone_error = match home {
        Ok(mut agents) => {
            standalone.append(&mut agents);
            None
        }
        Err(error) => Some(error.to_string()),
    };
    Ok(MachineBoard {
        row: Row {
            health,
            report: Some(report),
            stats,
            ms: took.as_millis() as u64,
            ..Row::new(machine)
        },
        checkouts,
        standalone,
        standalone_error,
        by_unavailable_root: extras.by_unavailable_root,
    })
}

async fn board(socket: &Path, timeout: Option<u64>, json: bool) -> Result<(), CliError> {
    let covered = machines::covered(socket).await?;
    let several = covered.several();
    let wait = machines::wait(timeout);
    // One machine's text has no load to show, so it doesn't wait for it.
    let load = json || several;
    let (answered, unanswered) = machines::ask_all(&covered.machines, wait, |machine| {
        machine_board(machine, load, wait)
    })
    .await?;

    let mut rows = Vec::new();
    let mut checkouts = Vec::new();
    let mut standalone = Vec::new();
    let mut standalone_errors = Vec::new();
    let mut live: HashMap<(String, String), Vec<AgentInventoryEntry>> = HashMap::new();
    for (machine, board) in answered {
        rows.push(board.row);
        checkouts.extend(board.checkouts);
        standalone.extend(
            board
                .standalone
                .into_iter()
                .map(|agent| (machine.clone(), agent)),
        );
        if let Some(error) = board.standalone_error {
            standalone_errors.push(if several {
                format!("{}: {error}", machine.shown())
            } else {
                error
            });
        }
        for (root, agents) in board.by_unavailable_root {
            live.insert((machine.name.clone(), root), agents);
        }
    }
    rows.extend(unanswered.iter().map(Row::unanswered));
    // In roster order, like every list of machines.
    let place = |row: &Row| {
        covered
            .machines
            .iter()
            .position(|machine| machine.member_id == row.machine.member_id)
    };
    rows.sort_by_key(place);
    let standalone_error = (!standalone_errors.is_empty()).then(|| standalone_errors.join("; "));
    if rows.first().is_some_and(|row| row.machine.local)
        && let Ok(here) = crate::commands::local_project_root_string()
    {
        machine_rows::find_checkouts(&mut rows, Path::new(&here));
    }
    let facts = match covered.mesh {
        Some(_) => add_routes(socket, &mut rows).await,
        None => MeshFacts::default(),
    };
    let view = View {
        checkouts,
        unanswered,
        several,
    };
    let live_of = |checkout: &Checkout| {
        live.get(&(checkout.machine.name.clone(), checkout.project.root.clone()))
    };

    if json {
        let mut list = Vec::new();
        for project in view.projects() {
            let mut entry = project.json();
            entry["available"] = project
                .checkouts
                .iter()
                .any(|checkout| checkout.project.available)
                .into();
            if let Some(mut rows) = project.rows() {
                entry["worktrees"] = rows.remove("worktrees").unwrap_or_default();
                entry["agents"] = rows.remove("agents").unwrap_or_default();
            }
            let mut live_agents = Vec::new();
            for checkout in &project.checkouts {
                for agent in live_of(checkout).into_iter().flatten() {
                    live_agents.push(tagged(agent, &checkout.machine)?);
                }
            }
            if !live_agents.is_empty() {
                entry["live_agents"] = live_agents.into();
            }
            list.push(entry);
        }
        let standalone = standalone
            .iter()
            .map(|(machine, agent)| tagged(agent, machine))
            .collect::<Result<Vec<_>, _>>()?;
        let mut value = serde_json::json!({
            "type": "machine_status",
            "mesh_id": covered.mesh.as_ref().map(|mesh| &mesh.mesh_id),
            "policy_version": covered.mesh.as_ref().map(|mesh| mesh.policy_version),
            "machines": rows.iter().map(machine_rows::row_json).collect::<Vec<_>>(),
            "projects": list,
            "standalone": standalone,
            "standalone_error": standalone_error,
            "unanswered": machines::unanswered_json(&view.unanswered),
        });
        if !facts.unbound.is_empty() {
            value["unbound_machine_sockets"] = serde_json::to_value(&facts.unbound)?;
        }
        if let Some(devices) = &facts.devices {
            value["devices"] = serde_json::to_value(devices)?;
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    if several {
        let name = covered.mesh.as_ref().map_or("", |mesh| mesh.name.as_str());
        println!("{}", machine_rows::table(name, &rows));
        facts.print(&rows);
    }
    let projects = view.projects().len();
    if projects == 0 && standalone.is_empty() && standalone_error.is_none() {
        println!("No registered projects — add one with `pu projects add` or `pu init`");
        machines::print_unanswered(&view.unanswered);
        return Ok(());
    }
    let mut totals = Totals::default();
    for answer in view.checkouts.iter().filter_map(|c| c.answer.as_ref().ok()) {
        totals.record_answer(answer);
    }
    let live_agents = live.values().flatten();
    for agent in standalone.iter().map(|(_, agent)| agent).chain(live_agents) {
        totals.record_inventory(agent);
    }
    println!("{}", totals.header(projects).bold());
    view.print(print_report, "no agents", |checkout| {
        if let Some(agents) = live_of(checkout) {
            print_inventory(agents.iter().map(|agent| (agent, None)));
        }
    })?;

    if let Some(error) = &standalone_error {
        println!(
            "\n{} {}",
            "Home & standalone:".dimmed(),
            format!("unavailable ({error})").yellow()
        );
    }
    if !standalone.is_empty() {
        println!(
            "\n{} {}",
            "Home & standalone".bold(),
            "(no project)".dimmed()
        );
        print_inventory(
            standalone
                .iter()
                .map(|(machine, agent)| (agent, several.then_some(machine.name.as_str()))),
        );
    }
    machines::print_unanswered(&view.unanswered);
    Ok(())
}

fn tagged(agent: &AgentInventoryEntry, machine: &Machine) -> Result<serde_json::Value, CliError> {
    let mut row = serde_json::to_value(agent)?;
    machines::tag(&mut row, machine, None);
    Ok(row)
}

/// Agents known only from the inventory, with their machine when it matters.
fn print_inventory<'a>(agents: impl Iterator<Item = (&'a AgentInventoryEntry, Option<&'a str>)>) {
    println!(
        "{:<14} {:<16} {}",
        "ID".bold(),
        "NAME".bold(),
        "STATUS".bold()
    );
    for (agent, machine) in agents {
        println!(
            "{:<14} {:<16} {}{}",
            agent.id.dimmed(),
            agent.name,
            inventory_state_colored(agent.state, agent.exit_code),
            machine.map_or(String::new(), |name| format!(
                " on {}",
                pu_core::mesh::store::printable(name)
            )),
        );
    }
}

/// What this machine's daemon says of its own part in the mesh.
#[derive(Default)]
struct MeshFacts {
    /// The virtual sockets it could not bind (C41).
    unbound: Vec<UnboundMachineSocket>,
    devices: Option<MeshDeviceAccess>,
}

/// Add the route of this machine's session to each machine (C38), as it is
/// once they have been asked.
async fn add_routes(socket: &Path, rows: &mut [Row]) -> MeshFacts {
    let Ok(Response::MeshResult {
        sessions: Some(sessions),
        unbound_machine_sockets,
        devices,
        ..
    }) = client::send_local_request(socket, &Request::MeshStatus).await
    else {
        return MeshFacts::default();
    };
    for row in rows.iter_mut().filter(|row| !row.machine.local) {
        // The newest outbound session: an upgraded route (C38).
        row.route = sessions
            .iter()
            .rev()
            .find(|session| {
                Some(&session.member_id) == row.machine.member_id.as_ref()
                    && session.direction == "outbound"
            })
            .and_then(|session| session.route.clone());
    }
    MeshFacts {
        unbound: unbound_machine_sockets.unwrap_or_default(),
        devices,
    }
}

impl MeshFacts {
    fn print(&self, rows: &[Row]) {
        for socket in &self.unbound {
            let name = rows
                .iter()
                .find(|row| row.machine.member_id.as_ref() == Some(&socket.member_id))
                .map_or_else(|| socket.member_id.clone(), |row| row.machine.shown());
            println!(
                "{name}'s virtual socket could not be bound (retrying): {}\n",
                socket.error
            );
        }
        // Say why phones and tablets can't connect here.
        if let Some(MeshDeviceAccess {
            offered: false,
            reason,
            ..
        }) = &self.devices
        {
            println!(
                "Phones and tablets can't connect to this machine: {}\n",
                reason.as_deref().unwrap_or("the mesh port isn't open")
            );
        }
    }
}

/// The board's only place the coarse inventory state appears, for sessions
/// that belong to no project: Home agents and standalone shells.
fn inventory_state_colored(
    state: pu_core::protocol::AgentQueryState,
    exit_code: Option<i32>,
) -> String {
    use owo_colors::OwoColorize as _;
    match state {
        pu_core::protocol::AgentQueryState::Running => "running".green().to_string(),
        pu_core::protocol::AgentQueryState::Suspended => "suspended".yellow().to_string(),
        pu_core::protocol::AgentQueryState::Broken => output::ended_colored(exit_code),
        pu_core::protocol::AgentQueryState::Unknown => "unknown".dimmed().to_string(),
    }
}

/// Machine-wide agent counts, matching the per-agent table's labels.
#[derive(Default)]
struct Totals {
    agents: usize,
    running: usize,
    working: usize,
    waiting: usize,
    suspended: usize,
    /// Ended: exit 0, another code, and no code (see `output::ended_label`).
    done: usize,
    failed: usize,
    broken: usize,
}

impl Totals {
    /// Count every agent of a project: root plus each worktree's roster.
    /// Worktree entries carry the same live signal root agents do, so
    /// pending attention counts identically.
    fn record_answer(&mut self, answer: &Response) {
        let Response::StatusReport { worktrees, agents } = answer else {
            return;
        };
        for agent in agents {
            self.record_report(agent);
        }
        for agent in worktrees.iter().flat_map(|w| w.agents.values()) {
            self.record_entry(agent);
        }
    }

    fn record_report(&mut self, agent: &AgentStatusReport) {
        self.record(
            agent.status,
            agent.exit_code,
            agent.suspended,
            agent.signal.as_deref(),
        );
    }

    /// Unowned agents (Home, standalone shells) report the coarse inventory
    /// state instead of a live status; unknown counts toward nothing.
    fn record_inventory(&mut self, agent: &AgentInventoryEntry) {
        use pu_core::protocol::AgentQueryState;
        self.agents += 1;
        match agent.state {
            AgentQueryState::Running => self.running += 1,
            AgentQueryState::Suspended => self.suspended += 1,
            AgentQueryState::Broken => self.ended(agent.exit_code),
            AgentQueryState::Unknown => {}
        }
    }

    fn record_entry(&mut self, agent: &pu_core::types::AgentEntry) {
        self.record(
            agent.status,
            agent.exit_code,
            agent.suspended,
            agent.signal.as_ref(),
        );
    }

    fn ended(&mut self, exit_code: Option<i32>) {
        match exit_code {
            Some(0) => self.done += 1,
            Some(_) => self.failed += 1,
            None => self.broken += 1,
        }
    }

    fn record(
        &mut self,
        status: AgentStatus,
        exit_code: Option<i32>,
        suspended: bool,
        signal: Option<&SignalSnapshot>,
    ) {
        self.agents += 1;
        if suspended {
            self.suspended += 1;
            return;
        }
        match status {
            AgentStatus::Broken => self.ended(exit_code),
            AgentStatus::Running => {
                self.running += 1;
                match signal {
                    Some(signal) if !signal.pending_attention.is_empty() => self.waiting += 1,
                    Some(SignalSnapshot {
                        activity: SignalActivity::Working,
                        ..
                    }) => self.working += 1,
                    _ => {}
                }
            }
        }
    }

    fn header(&self, projects: usize) -> String {
        let mut header = format!(
            "{projects} projects · {} agents · {} running",
            self.agents, self.running
        );
        let mut live = Vec::new();
        if self.working > 0 {
            live.push(format!("{} working", self.working));
        }
        if self.waiting > 0 {
            live.push(format!("{} waiting on you", self.waiting));
        }
        let idle = self.running - self.working - self.waiting;
        if idle > 0 {
            live.push(format!("{idle} idle"));
        }
        if !live.is_empty() {
            header.push_str(&format!(" ({})", live.join(", ")));
        }
        if self.suspended > 0 {
            header.push_str(&format!(" · {} suspended", self.suspended));
        }
        for (count, label) in [
            (self.done, "done"),
            (self.failed, "failed"),
            (self.broken, "broken"),
        ] {
            if count > 0 {
                header.push_str(&format!(" · {count} {label}"));
            }
        }
        header
    }
}

/// The project's git identity from the daemon's inventory. `None` when it
/// cannot be read; status still prints.
async fn project_identity(socket: &Path, project_root: &str) -> Option<ProjectGitIdentity> {
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: Some(project_root.to_owned()),
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await
    .ok()?;
    match response {
        Response::Inventory(report) => report.projects.into_iter().next().map(|p| p.identity),
        _ => None,
    }
}

/// A status report as JSON with the project's git identity fields
/// (`project_id`, `remote_key`, …) beside `worktrees` and `agents`.
fn status_json(
    mut value: serde_json::Value,
    identity: Option<&ProjectGitIdentity>,
) -> Result<serde_json::Value, CliError> {
    if let (Some(object), Some(identity)) = (value.as_object_mut(), identity)
        && let serde_json::Value::Object(fields) = serde_json::to_value(identity)?
    {
        object.extend(fields);
    }
    Ok(value)
}

/// `{ mesh_id, admin, policy_version, cert_expires_at }`, if this machine is
/// in a mesh.
async fn mesh_status(socket: &Path) -> Option<serde_json::Value> {
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client::send_request(socket, &Request::MeshStatus),
    )
    .await
    .ok()?
    .ok()?;
    let pu_core::protocol::Response::MeshResult {
        mesh: Some(mesh), ..
    } = reply
    else {
        return None;
    };
    Some(serde_json::json!({
        "mesh_id": mesh.mesh_id,
        "admin": mesh.admin,
        "policy_version": mesh.policy_version,
        "cert_expires_at": mesh.cert_expires_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_identity_should_add_its_fields_to_the_status_json() {
        let report = serde_json::to_value(question().nothing).unwrap();
        let identity = ProjectGitIdentity {
            project_id: Some("p-abcdefghijklmnop".into()),
            remote_key: Some("github.com/o/r".into()),
            current_branch: Some("main".into()),
            ..Default::default()
        };
        let json = status_json(report.clone(), Some(&identity)).unwrap();
        assert_eq!(json["type"], "status_report");
        assert_eq!(json["project_id"], "p-abcdefghijklmnop");
        assert_eq!(json["remote_key"], "github.com/o/r");
        assert_eq!(json["current_branch"], "main");
        assert!(json.get("head").is_none());
        assert!(json["worktrees"].is_array());

        let plain = status_json(report, None).unwrap();
        assert!(plain.get("project_id").is_none());
    }

    /// The board's header counted a command that exited 0 as
    /// broken. Ended agents are counted by how they ended.
    #[test]
    fn given_ended_agents_should_count_them_as_done_failed_or_broken() {
        let mut totals = Totals::default();
        for code in [Some(0), Some(0), Some(2), None] {
            totals.record(AgentStatus::Broken, code, false, None);
        }
        let header = totals.header(1);
        assert!(
            header.ends_with(" · 2 done · 1 failed · 1 broken"),
            "{header}"
        );
        let colored = inventory_state_colored(pu_core::protocol::AgentQueryState::Broken, Some(0));
        assert!(colored.contains("done"), "{colored}");
    }
}

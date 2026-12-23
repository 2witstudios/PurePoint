//! `pu status --mesh` (C31, MESH-ADDR, Rev 2.6): every machine in the
//! mesh roster at once, this one first.
//!
//! - The roster is the list, not discovery: a machine that can't be
//!   reached is still a row.
//! - Each other machine gets `Health`, `Inventory { agents }` and
//!   `MachineStats` through the local daemon (three `MeshPeerCall`s, which
//!   share its one session to that machine). At most [`DIALS`] machines
//!   are called at once.
//! - Stats never decide a row's state: a machine whose daemon doesn't know
//!   `MachineStats` (an older one answers `PARSE_ERROR`) shows "—" and no
//!   `stats` in JSON (MESH-LOAD.4).
//! - Each machine has its own deadline (3 s, `--timeout` 1–30). A
//!   machine past it is `timeout` and its calls are dropped, which closes
//!   their channels and cancels them there; it never delays the others.
//! - This machine is read locally, never through the edge.
//! - Remote states are data: the exit status is 0 when this machine
//!   answered.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pu_core::mesh::policy::RosterEntry;
use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{InventoryKind, MachineStats, Request, Response};
use serde_json::{Value, json};

use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;

/// Machines called at once (ruling 4).
pub const DIALS: usize = 8;
/// Per-machine deadline (ruling 4).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

pub use pu_core::mesh::reach::State;

/// Whether a machine has the project the command was run in (MESH-RUN.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checkout {
    /// Not run in a project other machines could have, or the machine
    /// couldn't say.
    Unknown,
    /// `pu spawn --at` would clone it there first.
    Missing,
    /// Cloned, at this path there.
    At(String),
}

/// One machine's row.
#[derive(Debug, Clone)]
pub struct Row {
    pub member_id: String,
    pub name: String,
    pub local: bool,
    pub state: State,
    pub health: Option<Response>,
    pub agents: Option<Response>,
    /// Its load (MESH-LOAD.4); `None` when it didn't say.
    pub stats: Option<MachineStats>,
    pub error: Option<(String, String)>,
    pub ms: u128,
    /// How this machine's session to it runs: `direct` or `hub` (C38).
    pub route: Option<String>,
    pub checkout: Checkout,
}

impl Row {
    fn new(entry: &RosterEntry, local: bool) -> Self {
        Self {
            member_id: entry.id.clone(),
            name: entry.name.clone(),
            local,
            state: State::Error,
            health: None,
            agents: None,
            stats: None,
            error: None,
            ms: 0,
            route: None,
            checkout: Checkout::Unknown,
        }
    }

    fn fail(mut self, code: &str, message: &str) -> Self {
        self.state = State::of_code(code);
        self.error = Some((code.to_string(), message.to_string()));
        self
    }
}

fn requests() -> (Request, Request, Request) {
    (
        Request::Health,
        Request::Inventory {
            project_root: None,
            kind: InventoryKind::Agents,
            state: None,
        },
        Request::MachineStats,
    )
}

/// A machine's stats, if it answered with them; any refusal or failure
/// (an older daemon's `PARSE_ERROR`) is unknown, never the row's state.
fn stats_of(answer: Result<Response, CliError>) -> Option<MachineStats> {
    match answer {
        Ok(Response::MachineStats(stats)) => Some(stats),
        _ => None,
    }
}

/// Fill `row` from a machine's two answers. A refusal or failure of
/// either sets the state, but a good health answer is kept, so the row
/// still shows the machine's protocol (review nit).
fn settle(
    mut row: Row,
    health: Result<Response, CliError>,
    agents: Result<Response, CliError>,
) -> Row {
    let failure = |answer: &Result<Response, CliError>| match answer {
        Ok(Response::Error {
            code,
            message,
            detail: _,
        })
        | Err(CliError::DaemonError { code, message, .. }) => Some((code.clone(), message.clone())),
        Err(error) => Some(("ERROR".to_string(), error.to_string())),
        Ok(_) => None,
    };
    let failed = failure(&health).or_else(|| failure(&agents));
    if let Ok(health @ Response::HealthReport { .. }) = health {
        row.health = Some(health);
    }
    if let Some((code, message)) = failed {
        return row.fail(&code, &message);
    }
    row.state = if row.local {
        State::SelfLocal
    } else {
        State::Ok
    };
    row.agents = agents.ok();
    row
}

/// A row for a machine that got no answer in time.
fn timed_out(entry: &RosterEntry, deadline: Duration, ms: u128) -> Row {
    let mut row = Row::new(entry, false);
    row.state = State::Timeout;
    row.error = Some((
        "TIMEOUT".into(),
        format!("no answer within {} s", deadline.as_secs_f32()),
    ));
    row.ms = ms;
    row
}

/// Call one other machine, answering by `until`. `call` is the transport
/// (the local daemon's relay in use; a stand-in in tests).
async fn call_one<F, Fut>(
    entry: RosterEntry,
    until: tokio::time::Instant,
    deadline: Duration,
    call: F,
) -> Row
where
    F: Fn(String, Request) -> Fut,
    Fut: std::future::Future<Output = Result<Response, CliError>>,
{
    let started = Instant::now();
    let (health, agents, stats) = requests();
    let both = async {
        tokio::join!(
            call(entry.id.clone(), health),
            call(entry.id.clone(), agents)
        )
    };
    // Stats run beside them under the same deadline but never decide the
    // row: stats that miss it are unknown ("—"), and a machine whose health
    // and agents answered stays `ok` (review on #669).
    let stats = async {
        tokio::time::timeout_at(until, call(entry.id.clone(), stats))
            .await
            .ok()
    };
    // Dropping the calls at the deadline hangs up their connections, which
    // cancels them at the target.
    let (both, stats) = tokio::join!(tokio::time::timeout_at(until, both), stats);
    let mut row = match both {
        Ok((health, agents)) => {
            let mut row = settle(Row::new(&entry, false), health, agents);
            row.stats = stats.and_then(stats_of);
            row
        }
        Err(_) => timed_out(&entry, deadline, 0),
    };
    row.ms = started.elapsed().as_millis();
    row
}

/// Every other roster machine, called in parallel, [`DIALS`] at a time, in
/// roster order, all within one overall `deadline` (ruling 12.6): a
/// machine still waiting for a slot when it passes is `timeout`, so the
/// wall time doesn't grow with the number of machines. The roster is the
/// list: a call that fails outright is an `error` row, never a missing one.
pub async fn fan_out<F, Fut>(others: Vec<RosterEntry>, deadline: Duration, call: F) -> Vec<Row>
where
    F: Fn(String, Request) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Response, CliError>> + Send + 'static,
{
    let until = tokio::time::Instant::now() + deadline;
    let permits = Arc::new(tokio::sync::Semaphore::new(DIALS));
    let tasks: Vec<_> = others
        .iter()
        .cloned()
        .map(|entry| {
            let (permits, call) = (permits.clone(), call.clone());
            tokio::spawn(async move {
                let started = Instant::now();
                match tokio::time::timeout_at(until, permits.acquire_owned()).await {
                    Ok(_permit) => call_one(entry, until, deadline, call).await,
                    Err(_) => timed_out(&entry, deadline, started.elapsed().as_millis()),
                }
            })
        })
        .collect();
    let mut rows = Vec::with_capacity(tasks.len());
    for (entry, task) in others.iter().zip(tasks) {
        rows.push(match task.await {
            Ok(row) => row,
            Err(error) => {
                Row::new(entry, false).fail("ERROR", &format!("the call failed: {error}"))
            }
        });
    }
    rows
}

pub async fn run(socket: &Path, timeout: Option<u64>, json: bool) -> Result<(), CliError> {
    let deadline = match timeout {
        None => DEFAULT_TIMEOUT,
        Some(secs @ 1..=30) => Duration::from_secs(secs),
        Some(secs) => {
            return Err(CliError::Other(format!(
                "--timeout {secs} is out of range: use 1 to 30 seconds"
            )));
        }
    };
    daemon_ctrl::ensure_daemon(socket).await?;
    let mesh = match client::send_local_request(socket, &Request::MeshStatus).await? {
        Response::MeshResult {
            mesh: Some(mesh),
            policy: Some(policy),
            ..
        } => Some((mesh, policy)),
        _ => None,
    };
    let Some((mesh, policy)) = mesh else {
        return not_in_mesh(socket, json, deadline).await;
    };
    let me = policy
        .members
        .iter()
        .find(|entry| entry.id == mesh.member_id)
        .cloned()
        .unwrap_or_else(|| RosterEntry {
            id: mesh.member_id.clone(),
            kind: MemberKind::Computer,
            name: "this machine".into(),
            cert_serial: String::new(),
            admin: mesh.admin,
            cert_not_after: None,
        });
    let others: Vec<RosterEntry> = policy
        .members
        .iter()
        .filter(|entry| entry.kind == MemberKind::Computer && entry.id != mesh.member_id)
        .cloned()
        .collect();
    let local = local_row(socket, &me, deadline);
    let socket_owned = socket.to_path_buf();
    let remote = fan_out(others, deadline, move |member, request| {
        let socket = socket_owned.clone();
        async move { client::call_member(&socket, &member, &request).await }
    });
    let (local, remote) = tokio::join!(local, remote);
    let mut rows: Vec<Row> = std::iter::once(local).chain(remote).collect();
    if let Ok(cwd) = crate::commands::local_project_root_string() {
        find_checkouts(&mut rows, Path::new(&cwd));
    }
    // The route of this machine's session to each (C38), and the
    // virtual sockets this daemon could not bind (C41).
    let mut unbound = Vec::new();
    let mut devices = None;
    if let Ok(Response::MeshResult {
        sessions: Some(sessions),
        unbound_machine_sockets,
        devices: access,
        ..
    }) = client::send_local_request(socket, &Request::MeshStatus).await
    {
        unbound = unbound_machine_sockets.unwrap_or_default();
        devices = access;
        for row in rows.iter_mut().filter(|row| !row.local) {
            // The newest outbound session: an upgraded route (C38).
            row.route = sessions
                .iter()
                .rev()
                .find(|s| s.member_id == row.member_id && s.direction == "outbound")
                .and_then(|s| s.route.clone());
        }
    }
    if json {
        let mut value = json!({
            "mesh_id": mesh.mesh_id,
            "policy_version": mesh.policy_version,
            "computers": rows.iter().map(row_json).collect::<Vec<_>>(),
        });
        if !unbound.is_empty() {
            value["unbound_machine_sockets"] = serde_json::to_value(&unbound)?;
        }
        if let Some(devices) = &devices {
            value["devices"] = serde_json::to_value(devices)?;
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        print!("{}", table(&mesh.name, &rows));
        for socket in &unbound {
            let name = rows
                .iter()
                .find(|row| row.member_id == socket.member_id)
                .map_or(socket.member_id.as_str(), |row| row.name.as_str());
            println!(
                "{name}'s virtual socket could not be bound (retrying): {}",
                socket.error
            );
        }
        // Say why phones and tablets can't connect here.
        if let Some(pu_core::protocol::MeshDeviceAccess {
            offered: false,
            reason,
            ..
        }) = &devices
        {
            println!(
                "Phones and tablets can't connect to this machine: {}",
                reason.as_deref().unwrap_or("the mesh port isn't open")
            );
        }
    }
    match rows.first() {
        Some(row) if row.state == State::SelfLocal => Ok(()),
        Some(row) => Err(CliError::Other(format!(
            "this machine did not answer: {}",
            row.error
                .as_ref()
                .map_or("", |(_, message)| message.as_str())
        ))),
        None => Ok(()),
    }
}

/// This machine's row. Its stats get `deadline`, like every other
/// machine's, so slow local stats never hold up the command: late, they
/// are unknown ("—").
async fn local_row(socket: &Path, me: &RosterEntry, deadline: Duration) -> Row {
    let started = Instant::now();
    let (health, agents, stats) = requests();
    let stats = async {
        tokio::time::timeout(deadline, client::send_local_request(socket, &stats))
            .await
            .ok()
    };
    let (health, agents, stats) = tokio::join!(
        client::send_local_request(socket, &health),
        client::send_local_request(socket, &agents),
        stats
    );
    let mut row = settle(Row::new(me, true), health, agents);
    row.stats = stats.and_then(stats_of);
    row.ms = started.elapsed().as_millis();
    row
}

/// Not in a mesh: say so, then show this machine alone (exit 0).
async fn not_in_mesh(socket: &Path, json: bool, deadline: Duration) -> Result<(), CliError> {
    let me = RosterEntry {
        id: String::new(),
        kind: MemberKind::Computer,
        name: "this machine".into(),
        cert_serial: String::new(),
        admin: false,
        cert_not_after: None,
    };
    let row = local_row(socket, &me, deadline).await;
    if json {
        let value = json!({
            "mesh_id": null,
            "error": {"code": "NOT_IN_MESH", "message": "this machine is not in a mesh"},
            "computers": [row_json(&row)],
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!(
            "NOT_IN_MESH: this machine is not in a mesh (see `pu mesh create` or `pu mesh join`)"
        );
        print!("{}", table("", &[row]));
    }
    Ok(())
}

fn agents_of(row: &Row) -> &[pu_core::protocol::AgentInventoryEntry] {
    match &row.agents {
        Some(Response::Inventory(report)) => &report.agents,
        _ => &[],
    }
}

fn inventory_of(row: &Row) -> Option<&pu_core::protocol::InventoryReport> {
    match &row.agents {
        Some(Response::Inventory(report)) => Some(report),
        _ => None,
    }
}

/// Which machines have the project that holds `here`, by its git identity.
/// The first row is this machine.
fn find_checkouts(rows: &mut [Row], here: &Path) {
    use pu_core::canon::CanonicalPath as _;
    let here = here.canonical().unwrap_or_else(|_| here.to_path_buf());
    let project = rows
        .first()
        .and_then(inventory_of)
        .and_then(|report| {
            report
                .projects
                .iter()
                .filter(|project| here.starts_with(&project.project_root))
                .max_by_key(|project| project.project_root.len())
        })
        // With no remote it is only here, and can't be cloned elsewhere.
        .filter(|project| project.identity.remote_url.is_some())
        .and_then(|project| project.identity.project_id.clone());
    let Some(project) = project else { return };
    for row in rows {
        let Some(report) = inventory_of(row) else {
            continue;
        };
        let found = report
            .projects
            .iter()
            .find(|p| p.identity.project_id.as_deref() == Some(project.as_str()));
        row.checkout = match found {
            Some(found) => Checkout::At(found.project_root.clone()),
            // A project it couldn't read or identify might be this one.
            None if report.complete
                && report
                    .projects
                    .iter()
                    .all(|p| p.identity.project_id.is_some()) =>
            {
                Checkout::Missing
            }
            None => Checkout::Unknown,
        };
    }
}

fn protocol_of(row: &Row) -> Option<u32> {
    match &row.health {
        Some(Response::HealthReport {
            protocol_version, ..
        }) => Some(*protocol_version),
        _ => None,
    }
}

pub fn row_json(row: &Row) -> Value {
    let mut value = json!({
        "machine": {"member_id": row.member_id, "name": row.name, "local": row.local},
        "state": row.state.as_str(),
        "ms": row.ms as u64,
    });
    let object = value.as_object_mut().expect("an object");
    if let Some(health) = &row.health {
        object.insert(
            "health".into(),
            serde_json::to_value(health).unwrap_or(Value::Null),
        );
    }
    if row.agents.is_some() {
        object.insert(
            "agents".into(),
            serde_json::to_value(agents_of(row)).unwrap_or(Value::Null),
        );
    }
    if let Some(stats) = &row.stats {
        object.insert(
            "stats".into(),
            serde_json::to_value(stats).unwrap_or(Value::Null),
        );
    }
    match &row.checkout {
        Checkout::Unknown => {}
        Checkout::Missing => {
            object.insert("project_root".into(), Value::Null);
        }
        Checkout::At(root) => {
            object.insert("project_root".into(), json!(root));
        }
    }
    if let Some((code, message)) = &row.error {
        object.insert("error".into(), json!({"code": code, "message": message}));
    }
    if let Some(route) = &row.route {
        object.insert("route".into(), json!(route));
    }
    value
}

/// The text table, then each machine's agents as addresses (C30).
pub fn table(mesh_name: &str, rows: &[Row]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if !mesh_name.is_empty() {
        let _ = writeln!(out, "mesh {mesh_name}");
    }
    let width = rows
        .iter()
        .map(|row| row.name.len())
        .max()
        .unwrap_or(8)
        .max(8);
    let loads: Vec<String> = rows
        .iter()
        .map(|row| row.stats.as_ref().map_or("—".into(), load_summary))
        .collect();
    let load_width = loads
        .iter()
        .map(|load| load.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    // Only in a project that other machines could have.
    let in_project = rows.iter().any(|row| row.checkout != Checkout::Unknown);
    let project_column = |text: &str| {
        if in_project {
            format!("{text:<10}  ")
        } else {
            String::new()
        }
    };
    let _ = writeln!(
        out,
        "{:<width$}  {:<12} {:<7}  {:>6}  {:>8}  {}{:<load_width$}  MEMBER",
        "MACHINE",
        "STATE",
        "OS",
        "AGENTS",
        "PROTOCOL",
        project_column("PROJECT"),
        "LOAD"
    );
    for (row, load) in rows.iter().zip(&loads) {
        let agents = if row.agents.is_some() {
            agents_of(row).len().to_string()
        } else {
            "-".into()
        };
        let protocol = protocol_of(row).map_or("-".into(), |v| v.to_string());
        // `{:<}` pads by chars, so "—" lines up with the summaries.
        let _ = writeln!(
            out,
            "{:<width$}  {:<12} {:<7}  {:>6}  {:>8}  {}{:<load_width$}  {}",
            row.name,
            row.state.as_str(),
            row.stats
                .as_ref()
                .and_then(|stats| stats.os.as_deref())
                .unwrap_or("-"),
            agents,
            protocol,
            project_column(match row.checkout {
                Checkout::At(_) => "cloned",
                Checkout::Missing => "not cloned",
                Checkout::Unknown => "-",
            }),
            load,
            if row.member_id.is_empty() {
                "-".to_string()
            } else {
                match &row.route {
                    Some(route) => format!("{}  {route}", row.member_id),
                    None => row.member_id.clone(),
                }
            },
        );
    }
    for row in rows {
        match &row.error {
            // Not a failure: the policy that added this machine is on its way.
            Some(_) if row.state == State::NotListed => {
                let _ = writeln!(
                    out,
                    "{} doesn't know this machine yet. It will once it gets the mesh policy that added this machine.",
                    row.name
                );
            }
            Some((code, message)) => {
                let _ = writeln!(out, "{}: {code}: {message}", row.name);
            }
            None => {}
        }
    }
    for row in rows.iter().filter(|row| !agents_of(row).is_empty()) {
        let _ = writeln!(out, "\n{}", row.name);
        for agent in agents_of(row) {
            // This machine's agents are plain IDs; others' are addresses.
            let id = if row.local {
                agent.id.clone()
            } else {
                format!("{}:{}", row.name, agent.id)
            };
            let state = serde_json::to_value(agent.state)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let _ = writeln!(out, "  {id}  {}  {state}", agent.name);
        }
    }
    out
}

/// One machine's load at a glance: `load 2.1/10 · mem 61% · 212 GB free
/// · 3 agents`, then `on battery` and `building` when they hold.
pub fn load_summary(stats: &MachineStats) -> String {
    let memory = if stats.mem_total_bytes == 0 {
        "mem ?".to_string()
    } else {
        format!(
            "mem {:.0}%",
            stats.mem_used_bytes as f64 * 100.0 / stats.mem_total_bytes as f64
        )
    };
    let free = stats.disk_free_bytes as f64 / 1e9;
    let disk = if stats.disk_total_bytes == 0 {
        "disk ?".to_string()
    } else if free >= 10.0 {
        format!("{free:.0} GB free")
    } else {
        format!("{free:.1} GB free")
    };
    let agents = match stats.agents_running {
        1 => "1 agent".to_string(),
        n => format!("{n} agents"),
    };
    let mut parts = vec![
        format!("load {:.1}/{}", stats.load_1m, stats.cpu_count),
        memory,
        disk,
        agents,
    ];
    if stats.on_battery == Some(true) {
        parts.push("on battery".into());
    }
    if stats.heavy_builds_running > 0 {
        parts.push("building".into());
    }
    parts.join(" · ")
}

#[cfg(test)]
#[path = "mesh_status_tests.rs"]
mod tests;

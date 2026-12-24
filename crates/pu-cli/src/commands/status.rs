use owo_colors::OwoColorize;
use pu_core::protocol::{
    AgentInventoryEntry, AgentStatusReport, InventoryKind, ProjectGitIdentity, Request, Response,
};
use pu_core::signals::{SignalActivity, SignalSnapshot};
use pu_core::types::{AgentStatus, WorktreeEntry};

use crate::client;
use crate::commands::{agent_project_root, machine_view, project_root_string};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use std::collections::HashMap;
use std::path::Path;

pub async fn run(socket: &Path, agent: Option<String>, json: bool) -> Result<(), CliError> {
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
    // the machine and mesh identity beside it; plain status answers for the
    // whole machine, from any directory.
    if crate::commands::explicit_project().is_some() {
        return single_project(socket, json).await;
    }
    machine_board(socket, json).await
}

async fn single_project(socket: &Path, json: bool) -> Result<(), CliError> {
    let project_root = project_root_string()?;
    let resp = client::send_request(
        socket,
        &Request::Status {
            project_root: project_root.clone(),
            agent_id: None,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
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
        let project = match resp {
            Response::StatusReport { .. } => project_identity(socket, &project_root).await,
            _ => None,
        };
        let mut value = status_json(&resp, project.as_ref())?;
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
    output::print_response(&resp, json)?;
    if let Some(line) = identity.describe() {
        println!("Machine {line}");
    }
    Ok(())
}

/// One section of the machine board, in registry order.
enum Section {
    Agents {
        worktrees: Vec<WorktreeEntry>,
        agents: Vec<AgentStatusReport>,
    },
    Empty,
    Unavailable(String),
}

impl Section {
    /// Add every agent in the section — root plus each worktree's roster —
    /// to the machine totals. Worktree entries carry the same live signal
    /// root agents do, so pending attention counts identically.
    fn tally(&self, totals: &mut Totals) {
        if let Section::Agents { worktrees, agents } = self {
            for agent in agents {
                totals.record_report(agent);
            }
            for worktree in worktrees {
                for agent in worktree.agents.values() {
                    totals.record_entry(agent);
                }
            }
        }
    }
}

async fn machine_board(socket: &Path, json: bool) -> Result<(), CliError> {
    let projects = machine_view::registered_projects(socket).await?;
    // Agents the per-project reports cannot show: standalone shells come
    // from the global inventory, machine Home agents from a Home-scoped
    // query (global inventory excludes them by design), and live sessions
    // of unavailable projects are kept beside those projects' errors. A
    // failed lookup keeps the section marked unavailable instead of
    // passing as empty.
    let mut standalone = Vec::new();
    let mut by_unavailable_root: HashMap<String, Vec<AgentInventoryEntry>> = HashMap::new();
    let mut standalone_error: Option<String> = None;
    match machine_view::inventory_extras(socket, &projects).await {
        Ok(mut extras) => {
            standalone.append(&mut extras.standalone);
            by_unavailable_root = extras.by_unavailable_root;
        }
        Err(error) => standalone_error = Some(error.to_string()),
    }
    match machine_view::home_agents(socket).await {
        Ok(Some(mut agents)) => standalone.append(&mut agents),
        Ok(None) => {}
        Err(error) => {
            standalone_error.get_or_insert_with(|| error.to_string());
        }
    }
    if projects.is_empty() && standalone.is_empty() && standalone_error.is_none() {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "type": "machine_status",
                    "projects": [],
                }))?
            );
        } else {
            println!("No registered projects — add one with `pu projects add` or `pu init`");
        }
        return Ok(());
    }

    let fetchable: Vec<machine_view::MachineProject> =
        projects.iter().filter(|p| p.available).cloned().collect();
    let results = machine_view::fan_out(socket, &fetchable, |root| Request::Status {
        project_root: root.to_owned(),
        agent_id: None,
    })
    .await;
    let reports: HashMap<String, Result<Response, CliError>> = results.into_iter().collect();

    let mut sections = Vec::new();
    for project in &projects {
        let section = if !project.available {
            Section::Unavailable(
                project
                    .error
                    .clone()
                    .unwrap_or_else(|| "project unavailable".into()),
            )
        } else {
            match reports.get(&project.root) {
                Some(Ok(Response::StatusReport { worktrees, agents })) => {
                    if worktrees.is_empty() && agents.is_empty() {
                        Section::Empty
                    } else {
                        Section::Agents {
                            worktrees: worktrees.clone(),
                            agents: agents.clone(),
                        }
                    }
                }
                Some(Err(error)) => Section::Unavailable(error.to_string()),
                Some(other) => Section::Unavailable(format!("unexpected daemon reply: {other:?}")),
                None => Section::Unavailable("no daemon reply".into()),
            }
        };
        sections.push((project, section));
    }

    if json {
        let mut list = Vec::new();
        for (project, section) in &sections {
            let mut entry = serde_json::json!({
                "project_root": project.root,
                "name": project.name,
                "available": project.available,
            });
            match section {
                Section::Agents { worktrees, agents } => {
                    entry["worktrees"] = serde_json::to_value(worktrees)?;
                    entry["agents"] = serde_json::to_value(agents)?;
                }
                Section::Empty => {
                    entry["worktrees"] = serde_json::Value::Array(Vec::new());
                    entry["agents"] = serde_json::Value::Array(Vec::new());
                }
                Section::Unavailable(error) => {
                    entry["error"] = serde_json::Value::String(error.clone());
                }
            }
            if let Some(live) = by_unavailable_root.get(&project.root) {
                entry["live_agents"] = serde_json::to_value(live)?;
            }
            list.push(entry);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "type": "machine_status",
                "projects": list,
                "standalone": serde_json::to_value(&standalone)?,
                "standalone_error": standalone_error,
            }))?
        );
        return Ok(());
    }

    let mut totals = Totals::default();
    for (_, section) in &sections {
        section.tally(&mut totals);
    }
    for agent in &standalone {
        totals.record_inventory(agent);
    }
    for agents in by_unavailable_root.values() {
        for agent in agents {
            totals.record_inventory(agent);
        }
    }
    println!("{}", totals.header(projects.len()).bold());

    for (project, section) in &sections {
        println!("\n{} {}", project.name.bold(), project.root.dimmed());
        match section {
            Section::Agents { worktrees, agents } => {
                output::print_response(
                    &Response::StatusReport {
                        worktrees: worktrees.clone(),
                        agents: agents.clone(),
                    },
                    false,
                )?;
            }
            Section::Empty => println!("{}", "no agents".dimmed()),
            Section::Unavailable(error) => {
                println!("{} {error}", "unavailable:".red().bold());
                if let Some(live) = by_unavailable_root.get(&project.root) {
                    println!(
                        "{:<14} {:<16} {}",
                        "ID".bold(),
                        "NAME".bold(),
                        "STATUS".bold()
                    );
                    for agent in live {
                        println!(
                            "{:<14} {:<16} {}",
                            agent.id.dimmed(),
                            agent.name,
                            inventory_state_colored(agent.state, agent.exit_code),
                        );
                    }
                }
            }
        }
    }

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
        println!(
            "{:<14} {:<16} {}",
            "ID".bold(),
            "NAME".bold(),
            "STATUS".bold()
        );
        for agent in &standalone {
            println!(
                "{:<14} {:<16} {}",
                agent.id.dimmed(),
                agent.name,
                inventory_state_colored(agent.state, agent.exit_code),
            );
        }
    }
    Ok(())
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
    response: &Response,
    identity: Option<&ProjectGitIdentity>,
) -> Result<serde_json::Value, CliError> {
    let mut value = serde_json::to_value(response)?;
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
        let response = Response::StatusReport {
            worktrees: vec![],
            agents: vec![],
        };
        let identity = ProjectGitIdentity {
            project_id: Some("p-abcdefghijklmnop".into()),
            remote_key: Some("github.com/o/r".into()),
            current_branch: Some("main".into()),
            ..Default::default()
        };
        let json = status_json(&response, Some(&identity)).unwrap();
        assert_eq!(json["type"], "status_report");
        assert_eq!(json["project_id"], "p-abcdefghijklmnop");
        assert_eq!(json["remote_key"], "github.com/o/r");
        assert_eq!(json["current_branch"], "main");
        assert!(json.get("head").is_none());
        assert!(json["worktrees"].is_array());

        let plain = status_json(&response, None).unwrap();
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

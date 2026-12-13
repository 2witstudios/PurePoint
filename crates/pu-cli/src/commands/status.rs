use owo_colors::OwoColorize;
use pu_core::protocol::{AgentInventoryEntry, AgentStatusReport, Request, Response};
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
        return single_agent(socket, agent, json).await;
    }
    // An explicit --project (or --home) keeps the single-project view; plain
    // status answers for the whole machine, from any directory.
    if crate::commands::explicit_project().is_some() {
        return single_project(socket, json).await;
    }
    machine_board(socket, json).await
}

async fn single_agent(socket: &Path, agent: String, json: bool) -> Result<(), CliError> {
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
    Ok(())
}

async fn single_project(socket: &Path, json: bool) -> Result<(), CliError> {
    let project_root = project_root_string()?;
    let resp = client::send_request(
        socket,
        &Request::Status {
            project_root,
            agent_id: None,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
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
    /// to the machine totals. Worktree entries carry manifest agents (no live
    /// signal), matching what the per-project table prints for them.
    fn tally(&self, totals: &mut Totals) {
        if let Section::Agents { worktrees, agents } = self {
            for agent in agents {
                totals.record_report(agent);
            }
            for worktree in worktrees {
                for agent in worktree.agents.values() {
                    totals.record_entry(agent.status, agent.suspended);
                }
            }
        }
    }
}

async fn machine_board(socket: &Path, json: bool) -> Result<(), CliError> {
    let projects = machine_view::registered_projects(socket).await?;
    // Agents with no project ownership (machine Home agents, standalone
    // shells) get their own section when any exist. A failure to list them
    // only costs the section, never the board.
    let standalone = machine_view::unowned_agents(socket)
        .await
        .unwrap_or_default();
    if projects.is_empty() && standalone.is_empty() {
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
            list.push(entry);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "type": "machine_status",
                "projects": list,
                "standalone": serde_json::to_value(&standalone)?,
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
            }
        }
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
                inventory_state_colored(agent.state),
            );
        }
    }
    Ok(())
}

/// The board's only place the coarse inventory state appears, for sessions
/// that belong to no project: Home agents and standalone shells.
fn inventory_state_colored(state: pu_core::protocol::AgentQueryState) -> String {
    use owo_colors::OwoColorize as _;
    match state {
        pu_core::protocol::AgentQueryState::Running => "running".green().to_string(),
        pu_core::protocol::AgentQueryState::Suspended => "suspended".yellow().to_string(),
        pu_core::protocol::AgentQueryState::Broken => "broken".red().to_string(),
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
    broken: usize,
}

impl Totals {
    fn record_report(&mut self, agent: &AgentStatusReport) {
        self.record(agent.status, agent.suspended, agent.signal.as_deref());
    }

    /// Unowned agents (Home, standalone shells) report the coarse inventory
    /// state instead of a live status; unknown counts toward nothing.
    fn record_inventory(&mut self, agent: &AgentInventoryEntry) {
        use pu_core::protocol::AgentQueryState;
        self.agents += 1;
        match agent.state {
            AgentQueryState::Running => self.running += 1,
            AgentQueryState::Suspended => self.suspended += 1,
            AgentQueryState::Broken => self.broken += 1,
            AgentQueryState::Unknown => {}
        }
    }

    fn record_entry(&mut self, status: AgentStatus, suspended: bool) {
        self.record(status, suspended, None);
    }

    fn record(&mut self, status: AgentStatus, suspended: bool, signal: Option<&SignalSnapshot>) {
        self.agents += 1;
        if suspended {
            self.suspended += 1;
            return;
        }
        match status {
            AgentStatus::Broken => self.broken += 1,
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
        if self.broken > 0 {
            header.push_str(&format!(" · {} broken", self.broken));
        }
        header
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::protocol::AgentStatusReport;

    fn agent(status: AgentStatus, suspended: bool) -> AgentStatusReport {
        AgentStatusReport {
            mode: Default::default(),
            signal: None,
            id: "ag-1".into(),
            name: "agent".into(),
            agent_type: "claude".into(),
            status,
            pid: Some(1234),
            exit_code: None,
            idle_seconds: None,
            worktree_id: None,
            started_at: chrono::Utc::now(),
            session_id: None,
            prompt: None,
            suspended,
            trigger_seq_index: None,
            trigger_state: None,
            trigger_unsupported: false,
            trigger_total: None,
            placement: None,
        }
    }

    #[test]
    fn given_only_idle_running_agents_header_should_say_so() {
        let mut totals = Totals::default();
        totals.record_report(&agent(AgentStatus::Running, false));
        totals.record_report(&agent(AgentStatus::Running, false));
        assert_eq!(
            totals.header(3),
            "3 projects · 2 agents · 2 running (2 idle)"
        );
    }

    #[test]
    fn given_suspended_and_broken_agents_header_should_split_them() {
        let mut totals = Totals::default();
        totals.record_report(&agent(AgentStatus::Running, true));
        totals.record_report(&agent(AgentStatus::Running, false));
        totals.record_report(&agent(AgentStatus::Broken, false));
        assert_eq!(
            totals.header(1),
            "1 projects · 3 agents · 1 running (1 idle) · 1 suspended · 1 broken"
        );
    }

    #[test]
    fn given_worktree_manifest_agents_tally_should_count_them_without_signals() {
        let mut totals = Totals::default();
        totals.record_entry(AgentStatus::Running, false);
        totals.record_entry(AgentStatus::Running, true);
        assert_eq!(totals.agents, 2);
        assert_eq!(totals.running, 1);
        assert_eq!(totals.suspended, 1);
        assert_eq!(totals.working + totals.waiting, 0);
    }
}

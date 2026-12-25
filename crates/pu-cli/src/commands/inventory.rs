use std::collections::HashSet;
use std::path::Path;

use pu_core::protocol::{
    AgentQueryState, InventoryCounts, InventoryKind, InventoryReport, Response,
};
use serde_json::{Value, json};

use super::machine_view::MachineProject;
use super::machines::{self, Machine, Pick, Unanswered};
use crate::output::system;
use crate::{InventoryAction, daemon_ctrl, error::CliError, output};

pub async fn run_list(
    socket: &Path,
    kind: InventoryKind,
    action: InventoryAction,
) -> Result<(), CliError> {
    let InventoryAction::List {
        state,
        timeout,
        json,
    } = action;
    if state.is_some() && kind != InventoryKind::Agents {
        return Err(CliError::Other(
            "--state is only supported by agents list".into(),
        ));
    }
    let state = state.map(|s| match s.as_str() {
        "running" => AgentQueryState::Running,
        "suspended" => AgentQueryState::Suspended,
        "broken" => AgentQueryState::Broken,
        _ => AgentQueryState::Unknown,
    });
    run(socket, kind, state, timeout, json).await
}

/// List every machine's projects, agents or worktrees. The inventory covers
/// every project by default, even inside a builder's worktree.
pub async fn run(
    socket: &Path,
    kind: InventoryKind,
    state: Option<AgentQueryState>,
    timeout: Option<u64>,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let list = gather(socket, kind, state, timeout)
        .await
        .map_err(|error| output::refused(error, json))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&list.json()?)?);
        return Ok(());
    }
    list.print()
}

struct List {
    reports: Vec<(Machine, InventoryReport)>,
    unanswered: Vec<Unanswered>,
    several: bool,
}

async fn gather(
    socket: &Path,
    kind: InventoryKind,
    state: Option<AgentQueryState>,
    timeout: Option<u64>,
) -> Result<List, CliError> {
    let mut covered = machines::covered(socket).await?;
    let pick = machines::pick(&mut covered).await?;
    let ask = |machine: Machine| {
        // A root means something only on the machine it is on; there, the
        // daemon narrows, which also covers a folder it doesn't list.
        let root = match &pick {
            Pick::Only(root) => Some(root.clone()),
            Pick::Joined { root, .. } if machine.local => Some(root.clone()),
            _ => None,
        };
        let pick = pick.clone();
        async move {
            let mut report =
                machines::inventory(&machine.daemon, root.clone(), kind, state).await?;
            if matches!(pick, Pick::Joined { .. }) && root.is_none() {
                narrow(&mut report, |project| pick.takes(&machine, project));
            }
            Ok(report)
        }
    };
    let (mut reports, unanswered) =
        machines::ask_all(&covered.machines, machines::wait(timeout), ask).await?;
    if let Pick::Elsewhere(root) = &pick {
        let projects: Vec<MachineProject> = reports
            .iter()
            .flat_map(|(_, report)| report.projects.iter().cloned().map(Into::into))
            .collect();
        let wanted = pick.narrow(projects.iter());
        for (_, report) in &mut reports {
            narrow(report, &wanted);
        }
        if reports.iter().all(|(_, report)| report.projects.is_empty()) {
            if !Path::new(root).is_dir() {
                return Err(machines::not_a_project(root, &unanswered));
            }
            let me = &covered.machines[0];
            let report = machines::inventory(&me.daemon, Some(root.clone()), kind, state).await?;
            return Ok(List {
                reports: vec![(me.clone(), report)],
                unanswered: Vec::new(),
                several: false,
            });
        }
    }
    Ok(List {
        reports,
        unanswered,
        several: covered.several(),
    })
}

/// Keep only the projects `wanted` takes, with their rows and counts.
fn narrow(report: &mut InventoryReport, wanted: impl Fn(&MachineProject) -> bool) {
    report
        .projects
        .retain(|project| wanted(&project.clone().into()));
    let roots: HashSet<&str> = report
        .projects
        .iter()
        .map(|project| project.project_root.as_str())
        .collect();
    let within = |root: Option<&str>| root.is_some_and(|root| roots.contains(root));
    report
        .agents
        .retain(|agent| within(agent.project_root.as_deref()));
    report
        .worktrees
        .retain(|worktree| within(Some(&worktree.project_root)));
    report.summary = report
        .projects
        .iter()
        .fold(InventoryCounts::default(), |sum, project| {
            add(sum, &project.counts)
        });
}

fn add(mut sum: InventoryCounts, more: &InventoryCounts) -> InventoryCounts {
    sum.projects += more.projects;
    sum.worktrees += more.worktrees;
    sum.agents += more.agents;
    sum.running += more.running;
    sum.suspended += more.suspended;
    sum.broken += more.broken;
    sum.unknown += more.unknown;
    sum.running_ai_agents += more.running_ai_agents;
    sum.running_terminals += more.running_terminals;
    sum
}

impl List {
    /// Every machine's counts. A repository on two machines is one project.
    fn summary(&self) -> InventoryCounts {
        let mut sum = self
            .reports
            .iter()
            .fold(InventoryCounts::default(), |sum, (_, report)| {
                add(sum, &report.summary)
            });
        let mut keys = HashSet::new();
        sum.projects = self
            .reports
            .iter()
            .flat_map(|(_, report)| &report.projects)
            .filter(|project| match &project.identity.remote_key {
                Some(key) if self.several => keys.insert(key),
                _ => true,
            })
            .count();
        sum
    }

    fn json(&self) -> Result<Value, CliError> {
        // One report whose lists hold every machine's rows.
        let mut value = json!({
            "type": "inventory",
            "observed_at": self.reports.first().map(|(_, report)| report.observed_at),
            "project_root": super::explicit_project(),
            "complete": self.unanswered.is_empty()
                && self.reports.iter().all(|(_, report)| report.complete),
            "summary": self.summary(),
        });
        for list in ["projects", "agents", "worktrees"] {
            let mut rows = Vec::new();
            for (machine, report) in &self.reports {
                let list = match list {
                    "projects" => serde_json::to_value(&report.projects),
                    "agents" => serde_json::to_value(&report.agents),
                    _ => serde_json::to_value(&report.worktrees),
                }?;
                for mut row in list.as_array().cloned().unwrap_or_default() {
                    machines::tag(&mut row, machine, None);
                    rows.push(row);
                }
            }
            value[list] = rows.into();
        }
        value["unanswered"] = machines::unanswered_json(&self.unanswered);
        Ok(value)
    }

    fn print(self) -> Result<(), CliError> {
        if !self.several {
            for (_, report) in self.reports {
                output::print_response(&Response::Inventory(report), false)?;
            }
            return Ok(());
        }
        println!("{}", system::counts_line(&self.summary()));
        for (machine, report) in &self.reports {
            let projects = report.projects.iter().map(system::project_line);
            let agents = report.agents.iter().map(system::agent_line);
            let worktrees = report.worktrees.iter().map(system::worktree_line);
            for line in projects.chain(agents).chain(worktrees) {
                println!("{line}  on {}", machine.name);
            }
            if !report.complete {
                eprintln!(
                    "{}'s inventory is incomplete; totals cover readable projects only",
                    machine.name
                );
            }
        }
        machines::print_unanswered(&self.unanswered);
        Ok(())
    }
}

//! Projects, agents and worktrees on every machine a call covers.

use std::collections::HashSet;
use std::path::Path;

use pu_core::protocol::{AgentQueryState, InventoryCounts, InventoryKind, InventoryReport};

use crate::Error;
use crate::machines::{
    Machine, MachineProject, Pick, Reach, Unanswered, ask_all, covered, inventory, not_a_project,
    pick, wait,
};

/// What the machines a call covers have.
pub struct List {
    pub reports: Vec<(Machine, InventoryReport)>,
    pub unanswered: Vec<Unanswered>,
    pub several: bool,
}

/// List projects, agents or worktrees on every machine `reach` covers, in
/// `project` only when one is given.
pub async fn list(
    socket: &Path,
    reach: &Reach,
    project: Option<String>,
    kind: InventoryKind,
    state: Option<AgentQueryState>,
    timeout: Option<u64>,
) -> Result<List, Error> {
    let mut covered = covered(socket, reach).await?;
    let pick = pick(&mut covered, project).await?;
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
            let mut report = inventory(&machine.daemon, root.clone(), kind, state).await?;
            if matches!(pick, Pick::Joined { .. }) && root.is_none() {
                narrow(&mut report, |project| pick.takes(&machine, project));
            }
            Ok(report)
        }
    };
    let (mut reports, unanswered) = ask_all(&covered.machines, wait(timeout), ask).await?;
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
                return Err(not_a_project(root, &unanswered));
            }
            let me = &covered.machines[0];
            let report = inventory(&me.daemon, Some(root.clone()), kind, state).await?;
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
    pub fn summary(&self) -> InventoryCounts {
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
}

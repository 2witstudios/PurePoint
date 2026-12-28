use std::path::Path;

use pu_core::protocol::{AgentQueryState, InventoryKind, Response};
use pu_tools::ops::list::{List, list};
use serde_json::{Value, json};

use super::machines;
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
    let list = list(
        socket,
        &crate::address::reach(socket),
        super::explicit_project(),
        kind,
        state,
        timeout,
    )
    .await
    .map_err(|error| output::refused(error, json))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&rows(&list)?)?);
        return Ok(());
    }
    print(list)
}

fn rows(list: &List) -> Result<Value, CliError> {
    // One report whose lists hold every machine's rows.
    let mut value = json!({
        "type": "inventory",
        "observed_at": list.reports.first().map(|(_, report)| report.observed_at),
        "project_root": super::explicit_project(),
        "complete": list.unanswered.is_empty()
            && list.reports.iter().all(|(_, report)| report.complete),
        "summary": list.summary(),
    });
    for name in ["projects", "agents", "worktrees"] {
        let mut rows = Vec::new();
        for (machine, report) in &list.reports {
            let found = match name {
                "projects" => serde_json::to_value(&report.projects),
                "agents" => serde_json::to_value(&report.agents),
                _ => serde_json::to_value(&report.worktrees),
            }?;
            for mut row in found.as_array().cloned().unwrap_or_default() {
                machines::tag(&mut row, machine, None);
                rows.push(row);
            }
        }
        value[name] = rows.into();
    }
    value["unanswered"] = machines::unanswered_json(&list.unanswered);
    Ok(value)
}

fn print(list: List) -> Result<(), CliError> {
    if !list.several {
        for (_, report) in list.reports {
            output::print_response(&Response::Inventory(report), false)?;
        }
        return Ok(());
    }
    println!("{}", system::counts_line(&list.summary()));
    for (machine, report) in &list.reports {
        let projects = report.projects.iter().map(system::project_line);
        let agents = report.agents.iter().map(system::agent_line);
        let worktrees = report.worktrees.iter().map(system::worktree_line);
        for line in projects.chain(agents).chain(worktrees) {
            println!("{line}  on {}", machine.shown());
        }
        if !report.complete {
            eprintln!(
                "{}'s inventory is incomplete; totals cover readable projects only",
                machine.shown()
            );
        }
    }
    machines::print_unanswered(&list.unanswered);
    Ok(())
}

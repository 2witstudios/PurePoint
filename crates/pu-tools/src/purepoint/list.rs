//! `agent_list` and `worktree_list`.

use std::collections::BTreeMap;

use pu_core::protocol::{
    AgentInventoryEntry, AgentQueryState, InventoryKind, WorktreeInventoryEntry,
};
use pu_core::signals::{ObservationState, SignalActivity};
use pu_core::types::{AgentMode, WorktreeStatus};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Failure, LIST_SIZE, Outcome, Session};
use crate::machines::{Machine, Reach};
use crate::ops::list::{List, list};
use crate::{Route, route};

/// List agents.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Agents {
    /// Full path of another project. With `machine`, its path there.
    project: Option<String>,
    /// List every project's agents.
    #[serde(default)]
    all_projects: bool,
    /// Only this machine's agents. `local` is this one.
    machine: Option<String>,
    /// Only agents in this state.
    state: Option<State>,
    /// `next_cursor` of the page before.
    cursor: Option<String>,
}

/// List worktrees.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Worktrees {
    /// Full path of another project. With `machine`, its path there.
    project: Option<String>,
    /// Only this machine's worktrees. `local` is this one.
    machine: Option<String>,
    /// `next_cursor` of the page before.
    cursor: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Working,
    Idle,
    NeedsInput,
    Running,
    Suspended,
    Ended,
}

fn state_of(agent: &AgentInventoryEntry) -> State {
    match agent.state {
        AgentQueryState::Suspended => return State::Suspended,
        AgentQueryState::Broken => return State::Ended,
        AgentQueryState::Running | AgentQueryState::Unknown => {}
    }
    let chat = agent.mode.is_chat();
    // A chat with no signal has had no message yet. A terminal's says
    // something only while it is watched.
    let signal = agent
        .signal
        .as_ref()
        .filter(|signal| chat || signal.observation.state == ObservationState::Current);
    let Some(signal) = signal else {
        return if chat { State::Idle } else { State::Running };
    };
    if !signal.pending_attention.is_empty() {
        return State::NeedsInput;
    }
    match signal.activity {
        SignalActivity::Working => State::Working,
        SignalActivity::Idle => State::Idle,
        _ if chat => State::Starting,
        _ => State::Running,
    }
}

pub async fn agents(session: Session, args: Agents) -> Outcome {
    if args.all_projects && args.project.is_some() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "`project` and `all_projects` can't be used together",
            "Leave one out.",
        ));
    }
    let found = session
        .inventory(
            InventoryKind::Agents,
            args.project,
            args.all_projects,
            args.machine,
        )
        .await?;
    let mut counts: BTreeMap<State, usize> = BTreeMap::new();
    let mut rows = Vec::new();
    for (machine, report) in &found.reports {
        for agent in &report.agents {
            let state = state_of(agent);
            *counts.entry(state).or_default() += 1;
            if args.state.is_none_or(|wanted| wanted == state) {
                let row = agent_row(&session, machine, agent, state, args.all_projects);
                let newest_first = i64::MAX - agent.started_at.timestamp_millis();
                let key = format!("{newest_first}/{}", address(machine, &agent.id));
                rows.push((key, row));
            }
        }
    }
    let mut value = page("agents", rows, args.cursor);
    if args.state.is_none() && value.get("next_cursor").is_some() {
        value["counts"] = json!(counts);
    }
    Ok(also(value, &found))
}

fn agent_row(
    session: &Session,
    machine: &Machine,
    agent: &AgentInventoryEntry,
    state: State,
    all_projects: bool,
) -> Value {
    let mut row = json!({
        "id": address(machine, &agent.id),
        "name": agent.name,
        "agent": agent.agent_type,
        "state": state,
        "started": agent.started_at.format("%Y-%m-%dT%H:%MZ").to_string(),
    });
    if let Some(worktree) = &agent.worktree_id {
        row["worktree"] = json!(address(machine, worktree));
    }
    if all_projects {
        row["project"] = json!(agent.project_root);
    }
    if agent.mode == AgentMode::Terminal {
        row["terminal"] = json!(true);
    }
    if let (State::Ended, Some(code)) = (state, agent.exit_code) {
        row["exit_code"] = json!(code);
    }
    if machine.local && session.agent() == Some(&agent.id) {
        row["you"] = json!(true);
    }
    row
}

pub async fn worktrees(session: Session, args: Worktrees) -> Outcome {
    let found = session
        .inventory(InventoryKind::Worktrees, args.project, false, args.machine)
        .await?;
    let mut rows = Vec::new();
    for (machine, report) in &found.reports {
        for worktree in &report.worktrees {
            let row = worktree_row(machine, worktree);
            rows.push((address(machine, &worktree.id), row));
        }
    }
    Ok(also(page("worktrees", rows, args.cursor), &found))
}

fn worktree_row(machine: &Machine, worktree: &WorktreeInventoryEntry) -> Value {
    let label = |id: &String| address(machine, id);
    let mut row = json!({
        "id": label(&worktree.id),
        "name": worktree.name,
        "branch": worktree.branch,
        "path": worktree.path,
        "agents": worktree.agent_ids.iter().map(label).collect::<Vec<_>>(),
    });
    if let Some(base) = &worktree.base_branch {
        row["base"] = json!(base.strip_prefix("refs/heads/").unwrap_or(base));
    }
    if let Some(parent) = &worktree.parent_worktree_id {
        row["parent"] = json!(label(parent));
    }
    if worktree.status != WorktreeStatus::Active {
        row["status"] = json!(worktree.status);
    }
    row
}

fn address(machine: &Machine, id: &str) -> String {
    if machine.local {
        id.to_owned()
    } else {
        format!("{}:{id}", machine.name)
    }
}

/// The rows after `cursor`, in the order of their keys, as many as fit. A key
/// stays with its row, so a page is right even when rows came or went.
pub(super) fn page(name: &str, mut rows: Vec<(String, Value)>, cursor: Option<String>) -> Value {
    rows.sort_by(|(a, _), (b, _)| a.cmp(b));
    let total = rows.len();
    if let Some(after) = &cursor {
        rows.retain(|(key, _)| key > after);
    }
    let left = rows.len();
    let (mut size, mut shown, mut last) = (0, Vec::new(), None);
    for (key, row) in rows {
        size += row.to_string().len() + 1;
        if size > LIST_SIZE && !shown.is_empty() {
            break;
        }
        shown.push(row);
        last = Some(key);
    }
    let more = shown.len() < left;
    let mut value = json!({name: shown});
    if more {
        value["total"] = json!(total);
        value["next_cursor"] = json!(last);
    }
    value
}

/// Name the machines that could not be asked.
fn also(mut value: Value, list: &List) -> Value {
    let mut missing: Vec<String> = list.unanswered.iter().map(|one| one.line()).collect();
    for (machine, report) in &list.reports {
        if !report.complete {
            missing.push(format!("{} couldn't read all its projects", machine.name));
        }
    }
    if !missing.is_empty() {
        value["not_shown"] = json!(missing);
    }
    value
}

impl Session {
    /// What every machine has of a project, or the one machine that was
    /// named. A project on another machine is this one's repository there,
    /// unless its path there is given.
    async fn inventory(
        &self,
        kind: InventoryKind,
        project: Option<String>,
        all_projects: bool,
        machine: Option<String>,
    ) -> Result<List, Failure> {
        let socket = &self.shared.socket;
        let target = match &machine {
            Some(name) => Some(route::resolve(socket, name).await?),
            None => None,
        };
        let only = target.map(|target| Route::new(socket, target));
        let named = project.is_some();
        let project = match project {
            Some(project) => Some(project),
            None if all_projects => None,
            None => Some(self.project().await?),
        };
        let reach = match &only {
            Some(route) if named || all_projects || !route.is_remote() => Reach::One(route.clone()),
            _ => Reach::Every,
        };
        let mut list = list(socket, &reach, project, kind, None, None).await?;
        if let Some((member_id, _)) = only.as_ref().and_then(Route::remote) {
            let is_it = |machine: &Machine| machine.member_id.as_deref() == Some(member_id);
            list.reports.retain(|(machine, _)| is_it(machine));
            list.unanswered.retain(|one| is_it(&one.machine));
            if list.reports.is_empty() && list.unanswered.is_empty() {
                return Err(Failure::new(
                    "NOT_ON_MACHINE",
                    "this project isn't known to be on that machine",
                    "Call again with `project` set to its path there, or with `all_projects` where the tool takes it.",
                ));
            }
        }
        Ok(list)
    }
}

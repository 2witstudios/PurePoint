//! `pu workspace`, `pu pane`, `pu tab`: see and arrange the PurePoint app's workspace.
//!
//! Every command goes to the app showing the project, which applies it and answers with
//! what happened and the workspace afterwards. Commands act on the calling agent's own
//! workspace (`PU_AGENT_ID`) unless `--workspace` names another.

use std::fmt::Write as _;
use std::path::Path;

use clap::{Args, Subcommand, ValueEnum};
use pu_core::protocol::{
    FocusDirection, PaneSide, PaneSnapshot, Request, Response, TabContent, TabSnapshot,
    WorkspaceAnswer, WorkspaceCommand, WorkspaceOutcome, WorkspaceSnapshot, WorkspaceSummary,
};

use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;

/// Options every workspace command takes.
#[derive(Args, Debug, Clone, Default, PartialEq)]
pub struct Target {
    /// Workspace to act on (an id from `pu workspace --all`; default: your own)
    #[arg(long, global = true)]
    pub workspace: Option<String>,
    /// Output as JSON
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum PaneAction {
    /// Split a pane (default: the one showing your chat); the new pane is empty
    Split {
        /// Pane to split, e.g. p2
        #[arg(value_parser = pane_ref)]
        pane: Option<u32>,
        /// Put the new pane below instead of to the right
        #[arg(long)]
        below: bool,
    },
    /// Close a pane and every tab in it
    Close {
        #[arg(value_parser = pane_ref)]
        pane: u32,
    },
    /// Move the person's keyboard focus to a pane, or to the neighbour in a direction
    #[command(group(clap::ArgGroup::new("target").required(true).args(["pane", "direction"])))]
    Focus {
        #[arg(value_parser = pane_ref)]
        pane: Option<u32>,
        #[arg(long, value_enum)]
        direction: Option<Direction>,
    },
}

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum TabAction {
    /// Open a tab showing an agent (empty without --agent)
    Open {
        /// Pane to open it in (default: the one showing your chat)
        #[arg(long = "in", value_parser = pane_ref, conflicts_with = "new_pane")]
        pane: Option<u32>,
        /// Open it in a new pane split off that pane
        #[arg(long, value_enum)]
        new_pane: Option<Side>,
        /// Agent to show
        #[arg(long)]
        agent: Option<String>,
    },
    /// Make a tab the one its pane shows
    Select {
        #[arg(value_parser = tab_ref)]
        tab: u32,
    },
    /// Move a tab to another pane, or into a new pane beside its own
    #[command(group(clap::ArgGroup::new("dest").required(true).args(["to", "new_pane"])))]
    Move {
        #[arg(value_parser = tab_ref)]
        tab: u32,
        /// Destination pane, e.g. p1
        #[arg(long, value_parser = pane_ref)]
        to: Option<u32>,
        /// 1-based position in the destination pane (default: last)
        #[arg(long, requires = "to", value_parser = clap::value_parser!(u32).range(1..))]
        index: Option<u32>,
        /// Move it into a new pane split off its own
        #[arg(long, value_enum)]
        new_pane: Option<Side>,
    },
    /// Close a tab (an agent it shows keeps running)
    Close {
        #[arg(value_parser = tab_ref)]
        tab: u32,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Below,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl From<Side> for PaneSide {
    fn from(side: Side) -> Self {
        match side {
            Side::Right => PaneSide::Right,
            Side::Below => PaneSide::Below,
        }
    }
}

impl From<Direction> for FocusDirection {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Left => FocusDirection::Left,
            Direction::Right => FocusDirection::Right,
            Direction::Up => FocusDirection::Up,
            Direction::Down => FocusDirection::Down,
        }
    }
}

fn parse_ref(prefix: char, kind: &str, value: &str) -> Result<u32, String> {
    value
        .strip_prefix(prefix)
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| format!("expected a {kind} like {prefix}2 (from `pu workspace`)"))
}

fn pane_ref(value: &str) -> Result<u32, String> {
    parse_ref('p', "pane", value)
}

fn tab_ref(value: &str) -> Result<u32, String> {
    parse_ref('t', "tab", value)
}

pub fn pane_command(action: PaneAction) -> WorkspaceCommand {
    match action {
        PaneAction::Split { pane, below } => WorkspaceCommand::SplitPane {
            pane,
            side: if below {
                PaneSide::Below
            } else {
                PaneSide::Right
            },
        },
        PaneAction::Close { pane } => WorkspaceCommand::ClosePane { pane },
        PaneAction::Focus { pane, direction } => WorkspaceCommand::FocusPane {
            pane,
            direction: direction.map(Into::into),
        },
    }
}

pub fn tab_command(action: TabAction) -> WorkspaceCommand {
    match action {
        TabAction::Open {
            pane,
            new_pane,
            agent,
        } => WorkspaceCommand::OpenTab {
            pane,
            new_pane: new_pane.map(Into::into),
            agent_id: agent,
        },
        TabAction::Select { tab } => WorkspaceCommand::SelectTab { tab },
        TabAction::Move {
            tab,
            to,
            index,
            new_pane,
        } => WorkspaceCommand::MoveTab {
            tab,
            to_pane: to,
            index,
            new_pane: new_pane.map(Into::into),
        },
        TabAction::Close { tab } => WorkspaceCommand::CloseTab { tab },
    }
}

/// The agent running this command, if any.
pub fn caller() -> Option<String> {
    std::env::var("PU_AGENT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
}

/// Send `command` to the app and print its answer. A refusal or a missing pane/tab
/// exits non-zero with the app's message.
pub async fn run(socket: &Path, target: Target, command: WorkspaceCommand) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    daemon_ctrl::ensure_protocol(
        socket,
        daemon_ctrl::WORKSPACE_PROTOCOL,
        "workspace commands",
    )
    .await?;
    let project_root = crate::commands::project_root_string()?;
    if crate::commands::machine_view::root_is_cwd_fallback() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let answer = send(socket, project_root, target.workspace, command).await?;
    print_answer(&answer, target.json)
}

pub async fn send(
    socket: &Path,
    project_root: String,
    workspace: Option<String>,
    command: WorkspaceCommand,
) -> Result<WorkspaceAnswer, CliError> {
    let resp = client::send_request(
        socket,
        &Request::Workspace {
            project_root,
            caller: caller(),
            workspace,
            command,
        },
    )
    .await?;
    match output::check_response(resp, false)? {
        Response::WorkspaceResult { answer } => Ok(answer),
        other => Err(CliError::Other(format!(
            "unexpected reply to a workspace command: {other:?}"
        ))),
    }
}

pub fn print_answer(answer: &WorkspaceAnswer, json: bool) -> Result<(), CliError> {
    if json {
        println!("{}", serde_json::to_string_pretty(answer)?);
    } else {
        print!("{}", render_answer(answer, now_ms()));
    }
    match answer.outcome {
        WorkspaceOutcome::Applied | WorkspaceOutcome::Unchanged => Ok(()),
        WorkspaceOutcome::Refused | WorkspaceOutcome::NotFound => Err(CliError::Reported),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The answer as an agent reads it: the app's message, then the workspace outline.
pub fn render_answer(answer: &WorkspaceAnswer, now_ms: i64) -> String {
    let mut out = String::new();
    if !answer.message.is_empty() {
        let _ = writeln!(out, "{}", answer.message);
    }
    if let Some(snapshot) = &answer.snapshot {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&render_snapshot(snapshot, now_ms));
    }
    if !answer.others.is_empty() {
        out.push_str("\nOther workspaces:\n");
        for summary in &answer.others {
            out.push_str(&render_summary(summary));
        }
    }
    out
}

pub fn render_snapshot(snapshot: &WorkspaceSnapshot, now_ms: i64) -> String {
    let mut out = format!("Workspace \"{}\" ({})", snapshot.name, snapshot.id);
    match (&snapshot.person_in, snapshot.on_screen) {
        (_, true) => out.push_str(" is on screen.\n"),
        (Some(other), false) => {
            let _ = writeln!(out, " is not on screen; the person is in \"{other}\".");
        }
        (None, false) => out.push_str(" is not on screen.\n"),
    }
    for pane in &snapshot.panes {
        out.push_str(&render_pane(pane, now_ms));
    }
    out
}

fn render_pane(pane: &PaneSnapshot, now_ms: i64) -> String {
    let mut out = format!("p{}  {}", pane.id, region(pane));
    if pane.focused {
        out.push_str(", focused");
    }
    out.push('\n');
    for tab in &pane.tabs {
        out.push_str(&render_tab(tab, now_ms));
    }
    out
}

/// Where a pane sits, e.g. "right half", "top-left, 50% × 50%", "whole workspace".
fn region(pane: &PaneSnapshot) -> String {
    let full = |extent: f64| extent >= 0.99;
    let start = |at: f64| at <= 0.01;
    let end = |at: f64, extent: f64| at + extent >= 0.99;
    let horizontal = (!full(pane.width)).then(|| {
        if start(pane.x) {
            "left"
        } else if end(pane.x, pane.width) {
            "right"
        } else {
            "middle"
        }
    });
    let vertical = (!full(pane.height)).then(|| {
        if start(pane.y) {
            "top"
        } else if end(pane.y, pane.height) {
            "bottom"
        } else {
            "middle"
        }
    });
    let percent = |f: f64| (f * 100.0).round() as u32;
    match (vertical, horizontal) {
        (None, None) => "whole workspace".into(),
        (None, Some(h)) if (pane.width - 0.5).abs() < 0.01 => format!("{h} half"),
        (Some(v), None) if (pane.height - 0.5).abs() < 0.01 => format!("{v} half"),
        (None, Some(h)) => format!("{h}, {}% wide", percent(pane.width)),
        (Some(v), None) => format!("{v}, {}% tall", percent(pane.height)),
        (Some(v), Some(h)) => format!(
            "{v}-{h}, {}% × {}%",
            percent(pane.width),
            percent(pane.height)
        ),
    }
}

fn render_tab(tab: &TabSnapshot, now_ms: i64) -> String {
    let marker = if tab.shown { "▸" } else { " " };
    let kind = match tab.content {
        TabContent::Agent => "agent",
        TabContent::Page => "page",
        TabContent::File => "file",
        TabContent::Simulator => "simulator",
        TabContent::Empty => "empty",
    };
    let mut out = format!("  {marker} t{}  {kind}  {}", tab.id, tab.title);
    let detail = tab
        .agent_id
        .as_deref()
        .or(tab.url.as_deref())
        .or(tab.path.as_deref())
        .or(tab.sim_id.as_deref());
    if let Some(detail) = detail.filter(|d| *d != tab.title) {
        let _ = write!(out, "  {detail}");
    }
    if let Some(opener) = &tab.opened_by {
        let _ = write!(out, "  (opened by {opener}");
        if let Some(at) = tab.opened_at_ms {
            let _ = write!(out, ", {}", ago(now_ms - at));
        }
        out.push(')');
    }
    out.push('\n');
    out
}

fn ago(elapsed_ms: i64) -> String {
    let seconds = elapsed_ms.max(0) / 1000;
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

fn render_summary(summary: &WorkspaceSummary) -> String {
    let plural = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    format!(
        "  {}  \"{}\"  {}, {}{}\n",
        summary.id,
        summary.name,
        plural(summary.panes, "pane", "panes"),
        plural(summary.tabs, "tab", "tabs"),
        if summary.on_screen {
            "  (on screen)"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: u32, x: f64, width: f64, tabs: Vec<TabSnapshot>) -> PaneSnapshot {
        PaneSnapshot {
            id,
            x,
            y: 0.0,
            width,
            height: 1.0,
            focused: id == 1,
            tabs,
        }
    }

    fn tab(id: u32, shown: bool, content: TabContent, title: &str) -> TabSnapshot {
        TabSnapshot {
            id,
            shown,
            content,
            title: title.into(),
            agent_id: None,
            url: None,
            path: None,
            sim_id: None,
            opened_by: None,
            opened_at_ms: None,
        }
    }

    #[test]
    fn given_an_answer_should_print_the_message_then_an_outline_with_refs() {
        let mut chat = tab(1, true, TabContent::Agent, "Kyrie Curry");
        chat.agent_id = Some("ag-a".into());
        let mut page = tab(3, true, TabContent::Page, "Question card");
        page.url = Some("file:///q.html".into());
        page.opened_by = Some("ag-a".into());
        page.opened_at_ms = Some(1_000);
        let answer = WorkspaceAnswer {
            outcome: WorkspaceOutcome::Applied,
            message: "Opened the page as t3 in a new pane p2 to the right of your chat.".into(),
            snapshot: Some(WorkspaceSnapshot {
                id: "ws-ag-a".into(),
                name: "question-interface".into(),
                on_screen: false,
                person_in: Some("perf-ops".into()),
                panes: vec![pane(1, 0.0, 0.5, vec![chat]), pane(2, 0.5, 0.5, vec![page])],
            }),
            others: vec![WorkspaceSummary {
                id: "ws-ag-b".into(),
                name: "perf-ops".into(),
                on_screen: true,
                panes: 1,
                tabs: 2,
            }],
        };
        assert_eq!(
            render_answer(&answer, 4 * 60_000 + 1_000),
            "Opened the page as t3 in a new pane p2 to the right of your chat.\n\
             \n\
             Workspace \"question-interface\" (ws-ag-a) is not on screen; the person is in \"perf-ops\".\n\
             p1  left half, focused\n\
             \x20 ▸ t1  agent  Kyrie Curry  ag-a\n\
             p2  right half\n\
             \x20 ▸ t3  page  Question card  file:///q.html  (opened by ag-a, 4m ago)\n\
             \n\
             Other workspaces:\n\
             \x20 ws-ag-b  \"perf-ops\"  1 pane, 2 tabs  (on screen)\n"
        );
    }

    #[test]
    fn given_pane_regions_should_name_where_they_sit() {
        let mut p = pane(1, 0.0, 1.0, vec![]);
        assert_eq!(region(&p), "whole workspace");
        p.width = 0.3;
        assert_eq!(region(&p), "left, 30% wide");
        p.x = 0.7;
        p.y = 0.5;
        p.height = 0.5;
        assert_eq!(region(&p), "bottom-right, 30% × 50%");
    }

    #[test]
    fn given_refs_should_require_their_prefix() {
        assert_eq!(pane_ref("p2"), Ok(2));
        assert_eq!(tab_ref("t14"), Ok(14));
        assert!(pane_ref("2").is_err());
        assert!(pane_ref("t2").is_err());
        assert!(tab_ref("tx").is_err());
    }

    #[test]
    fn given_cli_actions_should_map_to_workspace_commands() {
        assert_eq!(
            pane_command(PaneAction::Split {
                pane: None,
                below: true
            }),
            WorkspaceCommand::SplitPane {
                pane: None,
                side: PaneSide::Below
            }
        );
        assert_eq!(
            tab_command(TabAction::Move {
                tab: 4,
                to: None,
                index: None,
                new_pane: Some(Side::Right)
            }),
            WorkspaceCommand::MoveTab {
                tab: 4,
                to_pane: None,
                index: None,
                new_pane: Some(PaneSide::Right)
            }
        );
        assert_eq!(
            pane_command(PaneAction::Focus {
                pane: None,
                direction: Some(Direction::Left)
            }),
            WorkspaceCommand::FocusPane {
                pane: None,
                direction: Some(FocusDirection::Left)
            }
        );
    }
}

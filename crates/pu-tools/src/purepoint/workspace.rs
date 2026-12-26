//! `workspace_view`, `workspace_arrange` and `page_show`: the person's screen.

use pu_core::protocol::{
    BrowserOp, FocusDirection, PaneSide, PaneSnapshot, Request, Response, TabContent, TabSnapshot,
    WorkspaceAnswer, WorkspaceCommand, WorkspaceOutcome,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome, Session, clip};
use crate::Route;
use crate::ops::agent::unexpected;
use crate::ops::browser::page_address;
use crate::ops::workspace::region;

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

impl Session {
    /// What the app did with `command`, and the workspace after it. It is
    /// this machine's app: nobody rearranges another machine's screen.
    pub(super) async fn arrange(
        &self,
        workspace: Option<String>,
        command: WorkspaceCommand,
    ) -> Result<WorkspaceAnswer, Failure> {
        let request = Request::Workspace {
            project_root: self.project().await?,
            caller: self.agent().map(str::to_owned),
            workspace,
            command,
        };
        let daemon = Route::here(&self.shared.socket).daemon();
        let answer = match daemon.ask(&request).await? {
            Response::WorkspaceResult { answer } => answer,
            other => return Err(unexpected("a workspace command", &other).into()),
        };
        let (code, next) = match answer.outcome {
            WorkspaceOutcome::Applied | WorkspaceOutcome::Unchanged => return Ok(answer),
            WorkspaceOutcome::Refused => (
                "WORKSPACE_REFUSED",
                "Do what the message suggests, or work with the panes there are.",
            ),
            WorkspaceOutcome::NotFound => (
                "NOT_IN_WORKSPACE",
                "workspace_view shows the panes and tabs, and their IDs.",
            ),
        };
        let mut failure = Failure::new(code, &answer.message, next);
        if let Some(workspace) = shown(&answer) {
            failure = failure.with("workspace", workspace);
        }
        Err(failure)
    }
}

fn shown(answer: &WorkspaceAnswer) -> Option<Value> {
    let it = answer.snapshot.as_ref()?;
    let mut value = json!({
        "id": it.id,
        "name": it.name,
        "on_screen": it.on_screen,
        "panes": it.panes.iter().map(pane).collect::<Vec<_>>(),
    });
    if let Some(elsewhere) = &it.person_in {
        value["person_is_in"] = json!(elsewhere);
    }
    Some(value)
}

fn pane(pane: &PaneSnapshot) -> Value {
    let mut value = json!({
        "pane": format!("p{}", pane.id),
        "where": region(pane),
        "tabs": pane.tabs.iter().map(tab).collect::<Vec<_>>(),
    });
    if pane.focused {
        value["focused"] = json!(true);
    }
    value
}

fn tab(tab: &TabSnapshot) -> Value {
    let mut value = json!({
        "tab": format!("t{}", tab.id),
        "shows": match tab.content {
            TabContent::Agent => "agent",
            TabContent::Page => "page",
            TabContent::File => "file",
            TabContent::Simulator => "simulator",
            TabContent::Empty => "nothing",
        },
        "title": tab.title,
    });
    for (name, of) in [
        ("agent", &tab.agent_id),
        ("url", &tab.url.as_ref().map(|url| clip(url, 500))),
        ("path", &tab.path),
        ("sim", &tab.sim_id),
        ("opened_by", &tab.opened_by),
    ] {
        if let Some(of) = of {
            value[name] = json!(of);
        }
    }
    if tab.shown {
        value["in_front"] = json!(true);
    }
    value
}

/// See the workspace.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct View {
    /// Another workspace's ID. Default: the one with your chat.
    workspace: Option<String>,
    /// Also list the project's other workspaces.
    #[serde(default)]
    all: bool,
}

pub async fn view(session: Session, args: View) -> Outcome {
    let command = WorkspaceCommand::Snapshot { all: args.all };
    let answer = session.arrange(args.workspace, command).await?;
    let mut value = json!({"workspace": shown(&answer)});
    if args.all {
        let others = answer.others.iter().map(|other| {
            json!({
                "id": other.id, "name": other.name, "on_screen": other.on_screen,
                "panes": other.panes, "tabs": other.tabs,
            })
        });
        value["others"] = others.collect();
    }
    Ok(value)
}

/// Arrange panes and tabs.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Arrange {
    action: Action,
    /// The pane acted on, as p2: to split, close, focus, open a tab in, or
    /// move a tab to. Default for a split or a new tab: the one with your chat.
    pane: Option<String>,
    /// The tab acted on, as t3.
    tab: Option<String>,
    /// For `split_pane`, and for `open_tab` and `move_tab` into a new pane:
    /// the side the new pane goes on.
    side: Option<Side>,
    /// For `open_tab`: the agent it shows.
    agent: Option<String>,
    /// For `focus_pane` without `pane`: the neighbour in this direction.
    direction: Option<Direction>,
    /// For `move_tab`: its place among the pane's tabs, from 1.
    #[schemars(range(min = 1))]
    index: Option<u32>,
    /// Another workspace's ID. Default: the one with your chat.
    workspace: Option<String>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    SplitPane,
    ClosePane,
    FocusPane,
    OpenTab,
    SelectTab,
    MoveTab,
    CloseTab,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Right,
    Below,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

pub async fn arrange(session: Session, args: Arrange) -> Outcome {
    let workspace = args.workspace.clone();
    let command = command(args)?;
    let answer = session.arrange(workspace, command).await?;
    Ok(json!({
        "state": match answer.outcome {
            WorkspaceOutcome::Unchanged => "unchanged",
            _ => "done",
        },
        "message": answer.message,
        "workspace": shown(&answer),
    }))
}

fn command(args: Arrange) -> Result<WorkspaceCommand, Failure> {
    let id = |given: &Option<String>, prefix: char, what: &str| match given {
        None => Ok(None),
        Some(text) => match text.strip_prefix(prefix).map(str::parse) {
            Some(Ok(id)) => Ok(Some(id)),
            _ => Err(wrong(
                format!("{text:?} is not a {what}: those look like {prefix}2"),
                "workspace_view shows the IDs.",
            )),
        },
    };
    let needed = |id: Option<u32>, what: &str| {
        let why = || {
            wrong(
                format!("this action takes `{what}`"),
                "Add it and call again.",
            )
        };
        id.ok_or_else(why)
    };
    let (pane, tab) = (id(&args.pane, 'p', "pane")?, id(&args.tab, 't', "tab")?);
    let side = args.side.map(|side| match side {
        Side::Right => PaneSide::Right,
        Side::Below => PaneSide::Below,
    });
    Ok(match args.action {
        Action::SplitPane => WorkspaceCommand::SplitPane {
            pane,
            side: side.unwrap_or_default(),
        },
        Action::ClosePane => WorkspaceCommand::ClosePane {
            pane: needed(pane, "pane")?,
        },
        Action::FocusPane => {
            if pane.is_some() == args.direction.is_some() {
                return Err(wrong(
                    "this action takes `pane` or `direction`",
                    "Give one of them.",
                ));
            }
            WorkspaceCommand::FocusPane {
                pane,
                direction: args.direction.map(|direction| match direction {
                    Direction::Left => FocusDirection::Left,
                    Direction::Right => FocusDirection::Right,
                    Direction::Up => FocusDirection::Up,
                    Direction::Down => FocusDirection::Down,
                }),
            }
        }
        Action::OpenTab => WorkspaceCommand::OpenTab {
            pane,
            new_pane: side,
            agent_id: args.agent,
        },
        Action::SelectTab => WorkspaceCommand::SelectTab {
            tab: needed(tab, "tab")?,
        },
        Action::MoveTab => {
            if pane.is_some() == side.is_some() {
                return Err(wrong(
                    "this action takes `pane`, or `side` for a new pane",
                    "Give one of them.",
                ));
            }
            WorkspaceCommand::MoveTab {
                tab: needed(tab, "tab")?,
                to_pane: pane,
                index: args.index,
                new_pane: side,
            }
        }
        Action::CloseTab => WorkspaceCommand::CloseTab {
            tab: needed(tab, "tab")?,
        },
    })
}

/// Show a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Show {
    /// Address, or the path of a file on this machine.
    url: Option<String>,
    /// Or a page that is open already, by its tab ID from browser_open.
    tab: Option<String>,
}

pub async fn show(session: Session, args: Show) -> Outcome {
    let page = match (args.url, args.tab) {
        (Some(url), None) => {
            let place = session.place(None).await?;
            let request = Request::Browser {
                project_root: place.project.clone(),
                op: BrowserOp::Open {
                    url: Some(page_address(&url, Some(&session.shared.here.cwd))),
                    opener: session.agent().map(str::to_owned),
                },
            };
            match place.daemon().ask(&request).await? {
                Response::BrowserTab { tab, .. } => tab.tab_id,
                other => return Err(unexpected("opening a page", &other).into()),
            }
        }
        (None, Some(tab)) => {
            if session.at(&tab).await?.0.route.is_remote() {
                return Err(wrong(
                    "that page is in another machine's browser, and only this one's can be shown",
                    "Give its `url` instead, if this machine can open it.",
                ));
            }
            tab
        }
        _ => return Err(wrong("one page can be shown", "Give `url` or `tab`.")),
    };
    let command = WorkspaceCommand::ShowPage {
        browser_tab: page.clone(),
    };
    let answer = session.arrange(None, command).await;
    let answer = answer.map_err(|failure| failure.with("open_but_not_shown", &*page))?;
    Ok(json!({"tab": page, "state": "shown", "message": answer.message}))
}

//! `tool_list` and `tool_change`: the tools the person added for every agent
//! (TOOL-8).

use std::collections::BTreeSet;
use std::path::Path;

use pu_core::protocol::own_tools::{SEPARATOR, key};
use pu_core::protocol::{FoundTool, OwnToolInfo, OwnToolState, Request, Response, Secrets};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::list::page;
use super::{Failure, Outcome, READ_SIZE, Session, clip};
use crate::machines::{Machine, Reach};
use crate::ops::agent::unexpected;
use crate::ops::own::{self, Is, Setup};
use crate::own::Offer;
use crate::{Daemon, Error, Route, route};

/// The most said of one tool in a list, in characters.
const ABOUT: usize = 160;

/// List the person's tools.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Only this one, in full.
    name: Option<String>,
    /// `next_cursor` of the page before.
    cursor: Option<String>,
}

pub async fn list(session: Session, args: List) -> Outcome {
    let offers = session.shared.own.offers().await;
    let (tools, unanswered) = own::list(&session.shared.socket, &Reach::Every).await?;
    let mut value = match &args.name {
        Some(name) => {
            let named: Vec<_> = tools
                .iter()
                .filter(|(_, info)| key(&info.tool.name) == key(name))
                .map(|(machine, info)| in_full(machine, info, &offers))
                .collect();
            if named.is_empty() {
                let mut failure = no_such(name);
                if !unanswered.is_empty() {
                    let silent = unanswered.iter().map(|one| one.line());
                    failure = failure.with("not_shown", silent.collect::<Vec<_>>());
                }
                return Err(failure);
            }
            json!({"tools": named})
        }
        None => {
            let rows = tools.iter().map(|(machine, info)| {
                let first = if machine.local { "" } else { &machine.name };
                (
                    format!("{first}\n{}", info.tool.name),
                    row(machine, info, &offers),
                )
            });
            page("tools", rows.collect(), args.cursor)
        }
    };
    if !unanswered.is_empty() {
        value["not_shown"] = unanswered.iter().map(|one| one.line()).collect();
    }
    Ok(value)
}

fn no_such(name: &str) -> Failure {
    Failure::new(
        "TOOL_NOT_FOUND",
        format!("there is no tool called {name}"),
        "tool_list without `name` shows all there are.",
    )
}

fn row(machine: &Machine, info: &OwnToolInfo, offers: &[Offer]) -> Value {
    let tool = &info.tool;
    let mut row = json!({
        "name": tool.name,
        "is": Is::of(&tool.runs).name(),
        "state": info.state,
    });
    if !machine.local {
        row["machine"] = json!(machine.name);
    }
    if tool.guide.is_some() {
        row["has_guide"] = json!(true);
    }
    if let Some(needs) = own::needs(info) {
        let off = info.computer == Some(pu_core::roles::Trust::Off);
        row["needs"] = match off {
            true => json!(needs),
            false => json!(format!(
                "{needs}, in PurePoint under Agents & skills › Tools"
            )),
        };
    }
    if let Some(trust) = info.computer {
        row["computer"] = json!(trust);
    }
    if let Some(problem) = &info.problem {
        row["problem"] = json!(problem);
    }
    let its: Vec<_> = offers
        .iter()
        .filter(|offer| {
            offer.machine.member_id == machine.member_id && key(&offer.entry) == key(&tool.name)
        })
        .collect();
    match its.first() {
        Some(first) => {
            // They all begin alike, and the harness lists them itself.
            let called = &first.tool.name;
            let before = called.split_once(SEPARATOR).map_or("", |(it, _)| it);
            row["called"] = json!(format!("{before}{SEPARATOR}*"));
            row["tools"] = json!(its.len());
        }
        None if matches!(info.state, OwnToolState::Ready | OwnToolState::Running) => {
            row["not_here"] =
                json!("you have it from elsewhere, or your role or sandbox leaves it out");
        }
        None => {}
    }
    row
}

fn in_full(machine: &Machine, info: &OwnToolInfo, offers: &[Offer]) -> Value {
    let mut row = row(machine, info, offers);
    row["runs"] = json!(info.tool.runs);
    for (name, value) in [
        ("time_limit", json!(info.tool.time_limit)),
        ("guide", {
            let guide = info.tool.guide.as_deref();
            json!(guide.map(|guide| clip(guide, READ_SIZE)))
        }),
        (
            "added_by",
            json!(info.added_by.as_ref().map(|by| &by.agent_id)),
        ),
    ] {
        if !value.is_null() {
            row[name] = value;
        }
    }
    for (name, is) in [("per_chat", info.tool.per_chat), ("bound", info.tool.bound)] {
        if is {
            row[name] = json!(true);
        }
    }
    if let Some(offered) = &info.offers {
        let one = |it: &pu_core::protocol::Offered| match clip(&it.about, ABOUT) {
            about if about.is_empty() => it.name.clone(),
            about => format!("{}: {about}", it.name),
        };
        row["tools"] = offered.iter().map(one).collect();
    }
    row
}

/// Change the person's tools.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// The tool's name, such as `linear`. All but `find` take it.
    name: Option<String>,
    /// Name of the machine it runs on. Default: the one that has it, or for a
    /// new one the best. `find` and `import` look on yours.
    machine: Option<String>,
    /// For add: what it is.
    is: Option<Is>,
    /// The program to start, for `server` and `program`.
    command: Option<String>,
    /// Its arguments. `${NAME}` stands for a secret, here and in `url`.
    args: Option<Vec<String>>,
    /// Address of a `web` server.
    url: Option<String>,
    /// Names of its environment variables, or for `web` its headers. The
    /// person gives their values.
    secrets: Option<BTreeSet<String>>,
    /// Markdown that tells agents how to use it well. Empty for none.
    guide: Option<String>,
    /// Seconds one call may take. Default: 300.
    time_limit: Option<u32>,
    /// One for each chat, for a server that remembers what a chat did.
    per_chat: Option<bool>,
    /// It works with its machine's own apps or devices.
    bound: Option<bool>,
    /// For change: a new name.
    new_name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Add,
    /// Only what you give changes.
    Change,
    /// Start it again and see whether it works.
    Try,
    On,
    Off,
    /// Its secrets and sign-in go too.
    Remove,
    /// List the MCP servers that Claude Code, Codex and OpenCode have.
    Find,
    /// Add one of those, with its secrets.
    Import,
    /// Open the sign-in of a `web` server in the person's browser.
    SignIn,
    SignOut,
}

pub async fn change(session: Session, args: Change) -> Outcome {
    let socket = &session.shared.socket;
    let reach = match &args.machine {
        Some(name) => Reach::One(Route::new(socket, route::resolve(socket, name).await?)),
        None => Reach::Every,
    };
    let setup = Setup {
        is: args.is,
        command: args.command,
        args: args.args,
        url: args.url,
        secrets: args.secrets,
        guide: args.guide,
        time_limit: args.time_limit,
        per_chat: args.per_chat,
        bound: args.bound,
        new_name: args.new_name,
    };
    let wants = matches!(args.action, Action::Add | Action::Change);
    if setup.is_empty() == wants {
        return Err(Error::Refused {
            code: "INVALID_ARGUMENT",
            message: match wants {
                true => "say what the tool is to be".into(),
                false => "only `add` and `change` take what a tool is to be".into(),
            },
            command_hint: "",
        }
        .into());
    }
    if args.action == Action::Find {
        return find(&own_machine(socket, args.machine.as_deref()).await?).await;
    }
    let name = args.name.ok_or_else(|| {
        let next = "tool_list shows the tools there are.";
        Failure::new("INVALID_ARGUMENT", "this action takes `name`", next)
    })?;
    if args.action == Action::Import {
        let daemon = own_machine(socket, args.machine.as_deref()).await?;
        return import(&session, &daemon, name).await;
    }
    if args.action == Action::Add {
        let tool = setup.create(name)?;
        let note = |note: &str| session.note(note);
        let (machine, info) = own::add(socket, &reach, tool, Secrets::new(), &note).await?;
        let info = tried(&machine, info).await?;
        return Ok(said(&session, &machine, &info).await);
    }
    let (machine, info) = own::find(socket, &reach, &name).await?;
    let name = info.tool.name.clone();
    if args.action == Action::SignIn {
        return sign_in(&machine, name).await;
    }
    let called = name.clone();
    let runs = info.tool.runs.clone();
    let request = match args.action {
        Action::Try => Request::OwnToolTry { name },
        Action::On => Request::OwnToolSwitch { name, on: true },
        Action::Off => Request::OwnToolSwitch { name, on: false },
        Action::Remove => Request::OwnToolRemove { name },
        Action::SignOut => Request::OwnToolSignOut { name },
        Action::Find | Action::Import | Action::SignIn => unreachable!("answered above"),
        Action::Add | Action::Change => Request::OwnToolSave {
            tool: setup.change(info.tool)?,
            secrets: Secrets::new(),
            change: Some(name),
        },
    };
    match machine.daemon.ask(&request).await? {
        // It only shows that it needs a sign-in once it is used.
        _ if args.action == Action::SignOut => Ok(json!({"name": called, "state": "signed_out"})),
        Response::Ok => Ok(json!({"name": called, "state": "removed"})),
        answer => {
            let mut info = own::info(answer)?;
            if info.tool.runs != runs {
                info = tried(&machine, info).await?;
            }
            Ok(said(&session, &machine, &info).await)
        }
    }
}

async fn own_machine(socket: &Path, machine: Option<&str>) -> Result<Daemon, Error> {
    let route = match machine {
        Some(name) => Route::new(socket, route::resolve(socket, name).await?),
        None => Route::here(socket),
    };
    Ok(route.daemon())
}

async fn find(daemon: &Daemon) -> Outcome {
    let found = own::harnesses_have(daemon).await?;
    let row = |one: &FoundTool| {
        let is = Is::of(&one.tool.runs).name();
        let mut row = json!({"name": one.tool.name, "is": is, "from": one.from});
        if let Some(name) = &one.already {
            row["already"] = json!(name);
        }
        if let Some(problem) = &one.problem {
            row["problem"] = json!(problem);
        }
        row
    };
    Ok(json!({"found": found.iter().map(row).collect::<Vec<_>>()}))
}

async fn import(session: &Session, daemon: &Daemon, name: String) -> Outcome {
    let names = vec![name.clone()];
    let request = Request::OwnToolsBringIn { names };
    match daemon.ask(&request).await? {
        Response::OwnTools { .. } => {}
        other => return Err(unexpected("the person's tools", &other).into()),
    }
    session.note("it is also still in that harness, for its own chats outside PurePoint");
    Ok(json!({"name": name, "state": "added", "next": "tool_list shows whether it works."}))
}

/// The person takes longer than a call may, so it is waited for beside it.
async fn sign_in(machine: &Machine, name: String) -> Outcome {
    let sign_in = own::SignIn::begin(machine.daemon.clone(), name.clone()).await?;
    let url = sign_in.url.clone();
    let (sign_in, opened) = tokio::task::spawn_blocking(move || {
        let opened = sign_in.show();
        (sign_in, opened)
    })
    .await
    .map_err(|error| Error::Other(error.to_string()))?;
    tokio::spawn(crate::client::same_call(async move {
        if let Err(error) = sign_in.done().await {
            tracing::warn!("a sign-in didn't end: {error}");
        }
    }));
    Ok(json!({
        "name": name,
        "state": "waiting_for_the_person",
        "opened": opened,
        "url": url,
        "next": "Ask the person to sign in, in their browser on this machine, within 15 minutes. tool_list shows when it works. Never sign in for them.",
    }))
}

/// Something new runs for it: start that, so the answer says whether it works.
async fn tried(machine: &Machine, info: OwnToolInfo) -> Result<OwnToolInfo, Error> {
    if info.tool.off || own::needs(&info).is_some() {
        return Ok(info);
    }
    let name = info.tool.name;
    own::info(machine.daemon.ask(&Request::OwnToolTry { name }).await?)
}

/// What to tell of a change that was made. The chat's list of tools follows
/// by itself.
async fn said(session: &Session, machine: &Machine, info: &OwnToolInfo) -> Value {
    let offers = session.shared.own.offers().await;
    let mut row = row(machine, info, &offers);
    if let Some(fields) = row.as_object_mut() {
        fields.remove("not_here");
        // The chat may still have what it was before.
        fields.remove("tools");
        match &info.offers {
            Some(offered) => fields.insert("tools".into(), json!(offered.len())),
            None => fields.remove("called"),
        };
    }
    row
}

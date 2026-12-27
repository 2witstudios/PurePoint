//! Everything done to an agent that isn't a message: pausing it, its keys,
//! what it asks, how it is set up, copies of it and going back.

use std::time::Duration;

use pu_core::conversation::{
    ActionResult, ConversationAction, Decision, ItemBody, RequestKind, RewindOption,
    RuntimeRequest, SessionInfo, SessionSetting, SettingKind, Snapshot,
};
use pu_core::protocol::{Request, Response, SuspendTarget};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::read::{snapshot, waiting_on};
use super::{Failure, Found, Outcome, Session, clip};
use crate::ops::agent::{named, unexpected};
use crate::ops::send::translate_keys;

/// Messages shown to choose one from.
const CHOICES: usize = 30;
/// The most shown of one of them.
const CHOICE: usize = 200;

/// Suspend or resume an agent.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct One {
    /// Agent ID.
    agent: String,
}

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

pub async fn suspend(session: Session, One { agent }: One) -> Outcome {
    let (found, project_root) = session.find_in_project(&agent, true).await?;
    if session.is_caller(&found) {
        return Err(wrong(
            "that agent is you",
            "To wait for something, end your turn.",
        ));
    }
    let request = Request::Suspend {
        project_root,
        target: SuspendTarget::Agent(found.id.clone()),
    };
    match found.daemon().ask(&request).await? {
        Response::SuspendResult { suspended } if suspended.contains(&found.id) => {
            Ok(json!({"id": found.address(), "state": "suspended"}))
        }
        Response::SuspendResult { .. } => Ok(json!({
            "id": found.address(),
            "state": "was_not_running",
            "next": "It has ended, or was suspended before. agent_list shows which.",
        })),
        other => Err(unexpected("suspending", &other).into()),
    }
}

pub async fn resume(session: Session, One { agent }: One) -> Outcome {
    let (found, project_root) = session.find_in_project(&agent, true).await?;
    let request = Request::Resume {
        project_root,
        agent_id: found.id.clone(),
        // Another machine answers a repeat of it from its receipt.
        op_id: found
            .route
            .is_remote()
            .then(|| format!("o-{}", pu_core::id::session_id())),
    };
    found.daemon().ask(&request).await?;
    Ok(json!({"id": found.address(), "state": "resumed"}))
}

/// Type into a terminal.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// ID of an agent that runs in a terminal.
    agent: String,
    /// Typed first, without Enter.
    text: Option<String>,
    /// Then these keys, separated by spaces: Enter, Tab, Escape, or Ctrl with
    /// a letter as C-c.
    keys: Option<String>,
}

pub async fn keys(session: Session, args: Keys) -> Outcome {
    let mut data = args.text.unwrap_or_default().into_bytes();
    if let Some(keys) = &args.keys {
        let keys = translate_keys(keys)
            .map_err(|error| wrong(error.to_string(), "Correct `keys` and call again."))?;
        data.extend(keys);
    }
    if data.is_empty() {
        return Err(wrong("there is nothing to type", "Give `text` or `keys`."));
    }
    let found = session.find_agent(&args.agent, None, true).await?;
    if session.is_caller(&found) {
        return Err(wrong("that agent is you", "agent_list shows the others."));
    }
    // A chat has no keyboard: what is typed would go nowhere.
    if snapshot(&found.daemon(), &found.id, 1).await?.is_some() {
        return Err(wrong(
            format!("{} is a chat, not a terminal", found.address()),
            "agent_send gives it a message, and agent_interrupt stops its turn.",
        ));
    }
    let request = Request::Input {
        agent_id: found.id.clone(),
        data,
        submit: false,
        cancel_on_disconnect: false,
    };
    found.daemon().ask(&request).await?;
    Ok(json!({
        "agent": found.address(),
        "state": "typed_into_terminal",
        "next": "agent_read shows what came of it.",
    }))
}

/// Answer what an agent asks.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Respond {
    /// Agent ID.
    agent: String,
    /// The `request` in `waiting_on`. May be left out when there is one.
    request: Option<String>,
    /// For an approval: one of its `options`, exactly as written there.
    option: Option<String>,
    /// For questions: the answers to each, in order. Each is a list of the
    /// chosen labels, or your own words.
    answers: Option<Vec<Vec<String>>>,
    /// Why, told to the agent. Say it when you deny something.
    reason: Option<String>,
}

pub async fn respond(session: Session, args: Respond) -> Outcome {
    let found = session.find_agent(&args.agent, None, true).await?;
    if session.is_caller(&found) {
        return Err(wrong(
            "that agent is you, and nobody answers their own requests",
            "The person or another agent has to.",
        ));
    }
    let chat = chat(&found, 1).await?;
    let request = open_request(&found, &chat.requests, args.request.as_deref())?;
    // The daemon refuses it too, which is what keeps the answer the person's:
    // this one is asked all the same, so that the refusal is in the audit.
    let mut decision = decide(request, args.option.as_deref(), args.answers)
        .map_err(|failure| failure.with("waiting_on", waiting_on(std::slice::from_ref(request))))?;
    decision.text = args.reason;
    let answer = Request::ConversationRespond {
        agent_id: found.id.clone(),
        request_id: request.id.clone(),
        decision,
    };
    found.daemon().ask(&answer).await?;
    Ok(json!({"id": found.address(), "request": request.id, "state": "answered"}))
}

fn open_request<'a>(
    found: &Found,
    requests: &'a [RuntimeRequest],
    id: Option<&str>,
) -> Result<&'a RuntimeRequest, Failure> {
    let failed = |message| {
        let failure = Failure::new(
            "NO_SUCH_REQUEST",
            message,
            "It may have been answered already. `waiting_on` in agent_read shows what is open.",
        );
        match requests {
            [] => failure,
            some => failure.with("waiting_on", waiting_on(some)),
        }
    };
    let address = found.address();
    match (id, requests) {
        (_, []) => Err(failed(format!("{address} isn't waiting for an answer"))),
        (Some(id), all) => all
            .iter()
            .find(|request| request.id == id)
            .ok_or_else(|| failed(format!("{address} has no open request {id}"))),
        (None, [one]) => Ok(one),
        (None, _) => Err(wrong(
            format!("{address} waits for several answers"),
            "Call again with `request` set to one of these.",
        )
        .with("waiting_on", waiting_on(requests))),
    }
}

fn decide(
    request: &RuntimeRequest,
    option: Option<&str>,
    answers: Option<Vec<Vec<String>>>,
) -> Result<Decision, Failure> {
    let mut decision = Decision::default();
    if request.kind != RequestKind::Question {
        let Some(option) = option else {
            return Err(wrong(
                "this is an approval, so it takes an `option`",
                "Call again with one of its `options`.",
            ));
        };
        let mut options = request.options.iter();
        let chosen = options.find(|one| one.id == option || one.label == option);
        let chosen = chosen.ok_or_else(|| {
            wrong(
                format!("it has no option {option:?}"),
                "Call again with one of its `options`, exactly as written.",
            )
        })?;
        decision.option_id = Some(chosen.id.clone());
        return Ok(decision);
    }
    let asked = &request.questions;
    let answers = answers.unwrap_or_default();
    if answers.len() != asked.len() {
        return Err(wrong(
            format!(
                "it asks {} question(s), and `answers` has {}",
                asked.len(),
                answers.len()
            ),
            "Give one list of answers for each question, in their order.",
        ));
    }
    for (question, chosen) in asked.iter().zip(answers) {
        let offered = |label: &String| question.options.iter().any(|one| &one.label == label);
        let unknown = chosen.iter().find(|label| !offered(label));
        let problem = match (chosen.len(), unknown) {
            (0, _) => Some("has no answer".to_owned()),
            (2.., _) if !question.multi_select => Some("takes one answer".to_owned()),
            (_, Some(label)) if !question.allow_custom && !question.options.is_empty() => {
                Some(format!("doesn't offer {label:?}"))
            }
            _ => None,
        };
        if let Some(problem) = problem {
            return Err(wrong(
                format!("the question {:?} {problem}", question.question),
                "Use the labels it offers, exactly as written.",
            ));
        }
        decision.answers.insert(question.id.clone(), chosen);
    }
    Ok(decision)
}

/// See or change how a chat is set up.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Configure {
    /// Agent ID. Alone, it shows how the chat is set up and what it can be
    /// set to.
    agent: String,
    model: Option<String>,
    /// How it works and what it asks approval for.
    mode: Option<String>,
    /// How much it thinks.
    effort: Option<String>,
    /// One of its other `settings`.
    setting: Option<Setting>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Setting {
    id: String,
    value: String,
}

pub async fn configure(session: Session, args: Configure) -> Outcome {
    let found = session.find_agent(&args.agent, None, true).await?;
    let its = chat(&found, 1).await?.session;
    let agent_id = || found.id.clone();
    if session.is_caller(&found) && (args.mode.is_some() || args.setting.is_some()) {
        return Err(wrong(
            "you can't change what you are asked approval for",
            "Ask the person to change it. Your `model` and `effort` you may change.",
        ));
    }
    // All are checked before any is made.
    let mut changes = Vec::new();
    if let Some(model) = &args.model {
        let offered = its.models.iter().map(|one| (&*one.id, &*one.label));
        changes.push(Request::ConversationSetModel {
            agent_id: agent_id(),
            model: choice("model", model, offered.collect())?,
        });
    }
    if let Some(mode) = &args.mode {
        let offered = its.modes.iter().map(|one| (&*one.id, &*one.label));
        changes.push(Request::ConversationSetMode {
            agent_id: agent_id(),
            mode: choice("mode", mode, offered.collect())?,
        });
    }
    if let Some(effort) = &args.effort {
        let offered = its.efforts.iter().map(|one| (&*one.id, &*one.label));
        changes.push(Request::ConversationSetEffort {
            agent_id: agent_id(),
            effort: choice("effort", effort, offered.collect())?,
        });
    }
    if let Some(Setting { id, value }) = &args.setting {
        let offered = its.settings.iter().map(|one| (&*one.id, &*one.label));
        let id = choice("setting", id, offered.collect())?;
        let setting = its.settings.iter().find(|one| one.id == id);
        let choices = setting.map(|one| &one.choices[..]).unwrap_or_default();
        let offered = choices.iter().map(|one| (&*one.id, &*one.label));
        changes.push(Request::ConversationSetSetting {
            agent_id: agent_id(),
            value: choice("value", value, offered.collect())?,
            setting_id: id,
        });
    }
    if changes.is_empty() {
        let mut value = offered(&its);
        value["id"] = json!(found.address());
        return Ok(value);
    }
    for (changed, change) in changes.iter().enumerate() {
        if let Err(error) = found.daemon().ask(change).await {
            let failure = Failure::from(error);
            return Err(match changed {
                0 => failure,
                _ => failure.with("changed_before_this", changed),
            });
        }
    }
    // The agent says what it uses a moment later, and some only then.
    let asked = wanted(&changes);
    let mut value = json!({});
    for wait in [0, 100, 200, 400, 800] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        // They are made, so a chat that can't be read now is no failure.
        let Ok(chat) = chat(&found, 1).await else {
            continue;
        };
        value = current(&chat.session);
        if pending(&value, &asked).is_empty() {
            break;
        }
    }
    let pending = pending(&value, &asked);
    if !pending.is_empty() {
        value["from_the_next_message"] = Value::Object(pending);
    }
    value["id"] = json!(found.address());
    Ok(value)
}

/// What `changes` set, in the words of [`current`].
fn wanted(changes: &[Request]) -> Vec<(String, String)> {
    let one = |change: &Request| match change {
        Request::ConversationSetModel { model, .. } => Some(("/model".into(), model.clone())),
        Request::ConversationSetMode { mode, .. } => Some(("/mode".into(), mode.clone())),
        Request::ConversationSetEffort { effort, .. } => Some(("/effort".into(), effort.clone())),
        Request::ConversationSetSetting {
            setting_id, value, ..
        } => Some((format!("/settings/{setting_id}"), value.clone())),
        _ => None,
    };
    changes.iter().filter_map(one).collect()
}

/// Which of `asked` the agent doesn't use yet.
fn pending(now: &Value, asked: &[(String, String)]) -> serde_json::Map<String, Value> {
    let not_yet = asked
        .iter()
        .filter(|(place, value)| now.pointer(place).and_then(Value::as_str) != Some(value));
    let name = |place: &str| place.rsplit('/').next().unwrap_or(place).to_owned();
    not_yet
        .map(|(place, value)| (name(place), json!(value)))
        .collect()
}

/// The ID of `asked`, which may be a label. An agent that says nothing about
/// what there is to choose gets it as it was written.
fn choice(what: &str, asked: &str, offered: Vec<(&str, &str)>) -> Result<String, Failure> {
    if offered.is_empty() {
        return Ok(asked.to_owned());
    }
    match named(asked, &offered) {
        Some(id) => Ok(id.to_owned()),
        None => Err(wrong(
            format!("this agent has no {what} {asked:?}"),
            "Call again with one of these.",
        )
        .with(
            "offered",
            offered.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        )),
    }
}

/// How the chat is set up.
fn current(its: &SessionInfo) -> Value {
    let settings = its.settings.iter().filter_map(|setting| {
        let value = setting.current.as_ref()?;
        Some((setting.id.clone(), json!(value)))
    });
    let mut value = json!({"settings": settings.collect::<serde_json::Map<_, _>>()});
    for (name, now) in [
        ("model", &its.current_model),
        ("mode", &its.current_mode),
        ("effort", &its.current_effort),
    ] {
        if let Some(now) = now {
            value[name] = json!(now);
        }
    }
    value
}

/// And what it can be set to.
fn offered(its: &SessionInfo) -> Value {
    let one = |id: &str, label: &str, about: Option<&String>| {
        let mut one = json!({"id": id});
        if !label.eq_ignore_ascii_case(id) {
            one["name"] = json!(label);
        }
        if let Some(about) = about {
            one["about"] = json!(clip(about, CHOICE));
        }
        one
    };
    let setting = |setting: &SessionSetting| {
        let mut row = one(&setting.id, &setting.label, setting.description.as_ref());
        let choices: Vec<_> = setting.choices.iter().map(|choice| &*choice.id).collect();
        row["values"] = match setting.kind {
            SettingKind::Toggle => json!(["true", "false"]),
            SettingKind::Choice => json!(choices),
        };
        row
    };
    let mut value = current(its);
    let models = its.models.iter();
    let modes = its.modes.iter();
    let efforts = its.efforts.iter();
    value["offered"] = json!({
        "models": models.map(|m| one(&m.id, &m.label, None)).collect::<Vec<_>>(),
        "modes": modes.map(|m| one(&m.id, &m.label, m.description.as_ref())).collect::<Vec<_>>(),
        "efforts": efforts.map(|e| &e.id).collect::<Vec<_>>(),
        "settings": its.settings.iter().map(setting).collect::<Vec<_>>(),
    });
    value
}

/// Copy a chat.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Fork {
    /// Agent ID.
    agent: String,
    /// Copy only up to this message, by its ID from agent_rewind.
    at: Option<String>,
    /// Instead, open one of the earlier sessions in the agent's folder.
    session: Option<String>,
    /// Only list those sessions, and copy nothing.
    #[serde(default)]
    list_sessions: bool,
}

pub async fn fork(session: Session, args: Fork) -> Outcome {
    let action = match (args.at, args.session, args.list_sessions) {
        (None, None, true) => ConversationAction::ListSessions,
        (None, Some(session_id), false) => ConversationAction::OpenSession { session_id },
        (at_item_id, None, false) => ConversationAction::Fork { at_item_id },
        _ => {
            return Err(wrong(
                "`at`, `session` and `list_sessions` can't be used together",
                "Use one.",
            ));
        }
    };
    let found = session.find_agent(&args.agent, None, true).await?;
    match act(&found, action).await? {
        ActionResult::Spawned { agent_id } => Ok(json!({
            "id": found.route.label(&agent_id),
            "from": found.address(),
            "state": "idle",
            "next": "It waits for a message: agent_send.",
        })),
        ActionResult::Sessions { sessions } => {
            let left_out = sessions.len().saturating_sub(CHOICES);
            let mut value = json!({"sessions": sessions[..sessions.len() - left_out]});
            if left_out > 0 {
                value["left_out"] = json!(left_out);
            }
            Ok(value)
        }
        other => Err(odd(&other)),
    }
}

/// Go back in a chat.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Rewind {
    /// Agent ID. Alone, it lists the messages to go back to and `ways`, and
    /// changes nothing.
    agent: String,
    /// Go back to before this message.
    to: Option<String>,
    /// One of `ways`. The default changes the chat and leaves files alone.
    way: Option<String>,
    /// Undo the last time it went back.
    #[serde(default)]
    redo: bool,
}

pub async fn rewind(session: Session, args: Rewind) -> Outcome {
    let found = session.find_agent(&args.agent, None, true).await?;
    let done = json!({"id": found.address(), "state": "rewound"});
    if args.redo {
        if args.to.is_some() || args.way.is_some() {
            return Err(wrong("`redo` goes alone", "Leave out `to` and `way`."));
        }
        act(&found, ConversationAction::Redo).await?;
        return Ok(json!({"id": found.address(), "state": "redone"}));
    }
    let chat = chat(&found, super::read::RECORDS).await?;
    let ways = &chat.session.rewind_options;
    let Some(item_id) = args.to else {
        return Ok(json!({
            "id": found.address(),
            "messages": messages(&chat),
            "ways": ways,
            "default_way": ways.iter().find(|way| only_the_chat(way)).map(|way| &way.id),
        }));
    };
    if session.is_caller(&found) {
        return Err(wrong(
            "that agent is you, and your own turn can't go back while it runs",
            "agent_fork copies your chat up to a message instead.",
        ));
    }
    let takes = chat.items.iter().find_map(|item| match &item.body {
        ItemBody::UserMessage { rewind, .. } if item.id == item_id => {
            Some(rewind.clone().unwrap_or_default())
        }
        _ => None,
    });
    let Some(takes) = takes else {
        return Err(wrong(
            format!("{} has no message {item_id}", found.address()),
            "Call again without `to` for its messages.",
        ));
    };
    let ways: Vec<_> = ways.iter().filter(|way| takes.contains(&way.id)).collect();
    if ways.is_empty() {
        return Err(wrong(
            "the agent can't go back to that message",
            "Choose one that has `ways`.",
        ));
    }
    let option_id = match args.way {
        Some(way) => {
            let offered = ways.iter().map(|one| (&*one.id, &*one.label));
            choice("way", &way, offered.collect())?
        }
        None => match ways.iter().find(|way| only_the_chat(way)) {
            Some(way) => way.id.clone(),
            None => {
                return Err(wrong(
                    "this agent can't go back and leave its files alone",
                    "Call again with one of these `ways`.",
                )
                .with("ways", json!(ways)));
            }
        },
    };
    act(&found, ConversationAction::Rewind { item_id, option_id }).await?;
    Ok(done)
}

fn only_the_chat(way: &RewindOption) -> bool {
    way.rewinds_conversation && !way.restores_files
}

/// What was said to the agent, latest last, to choose from.
fn messages(chat: &Snapshot) -> Vec<Value> {
    let said = chat.items.iter().filter_map(|item| match &item.body {
        ItemBody::UserMessage { text, rewind, .. } if item.parent_item_id.is_none() => {
            let mut row = json!({"id": item.id, "text": clip(text, CHOICE)});
            if let Some(ways) = rewind.as_ref().filter(|ways| !ways.is_empty()) {
                row["ways"] = json!(ways);
            }
            Some(row)
        }
        _ => None,
    });
    let said: Vec<_> = said.collect();
    said[said.len().saturating_sub(CHOICES)..].to_vec()
}

/// A chat's state and its latest items. A terminal has none.
async fn chat(found: &Found, items: usize) -> Result<Snapshot, Failure> {
    let chat = snapshot(&found.daemon(), &found.id, items).await?;
    chat.ok_or_else(|| {
        Failure::new(
            "NOT_A_CHAT",
            format!("{} runs in a terminal", found.address()),
            super::next("NOT_A_CHAT"),
        )
    })
}

async fn act(found: &Found, action: ConversationAction) -> Result<ActionResult, Failure> {
    let request = Request::ConversationAction {
        agent_id: found.id.clone(),
        action,
    };
    match found.daemon().ask(&request).await? {
        Response::ConversationActionResult { result, .. } => Ok(result),
        other => Err(unexpected("a chat's action", &other).into()),
    }
}

fn odd(result: &ActionResult) -> Failure {
    crate::Error::Other(format!("unexpected result: {result:?}")).into()
}

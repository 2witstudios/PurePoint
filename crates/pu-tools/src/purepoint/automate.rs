//! `trigger_*` and `swarm_run`: what runs without being asked each time.

use std::collections::HashMap;

use pu_core::protocol::{AgentTriggers, Request, Response, TriggerReport, TriggerSwitch};
use pu_core::types::{
    MessageDraft, Trigger, TriggerAction, TriggerDraft, TriggerEvent, TriggerRepeat,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Found, Outcome, PATIENCE, Session, clip};
use crate::Error;
use crate::ops::agent::unexpected;
use crate::ops::spawn::remote_start;

/// The most shown of a trigger's message or command.
const TEXT: usize = 500;

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

impl Session {
    /// The agent named, or the one calling.
    async fn chat_of(&self, agent: Option<&str>, acts: bool) -> Result<(Found, String), Failure> {
        match agent.or(self.agent()) {
            Some(agent) => self.find_in_project(agent, acts).await,
            None => Err(wrong(
                "this chat isn't one of PurePoint's agents, so say which agent you mean",
                "agent_list shows the agents.",
            )),
        }
    }
}

async fn asked(found: &Found, request: Request) -> Result<AgentTriggers, Failure> {
    match found.daemon().ask(&request).await? {
        Response::AgentTriggers(list) => Ok(list),
        other => Err(unexpected("an agent's triggers", &other).into()),
    }
}

fn shown(found: &Found, list: &AgentTriggers) -> Value {
    let mut value = json!({
        "agent": found.address(),
        "triggers": list.triggers.iter().map(row).collect::<Vec<_>>(),
    });
    if let Some(pull_request) = &list.pull_request {
        value["pull_request"] = json!(pull_request);
    }
    if list.offer_pr_events {
        value["next"] =
            json!("It has a pull request that nothing follows yet: `follow_pull_request` does.");
    }
    value
}

fn row(trigger: &Trigger) -> Value {
    let now = chrono::Utc::now().timestamp_millis();
    let mut row = spec(&json!(trigger.spec));
    row["id"] = json!(trigger.id);
    row["state"] = match (&trigger.paused, trigger.enabled) {
        (_, false) => json!("off"),
        (Some(_), true) => json!("paused"),
        (None, true) => json!("on"),
    };
    if let Some(status) = trigger.status(now) {
        row["status"] = json!(status);
    }
    row
}

/// A trigger's settings, in the words of `trigger_change`.
fn spec(spec: &Value) -> Value {
    let mut row = json!({"on": spec["event"], "repeat": spec["repeat"]});
    let action = &spec["action"];
    let mut put = |name: &str, message: &Value| {
        if let Some(prompt) = message["prompt"].as_str() {
            row["prompt"] = json!(prompt);
        }
        if let Some(text) = message["text"].as_str() {
            row[name] = json!(clip(text, TEXT));
        }
    };
    put("send", &action["message"]);
    put("send_on_failure", &action["on_fail"]);
    if let Some(command) = action["command"].as_str() {
        row["run"] = json!(clip(command, TEXT));
    }
    if spec["limit"].is_number() {
        row["limit"] = spec["limit"].clone();
    }
    row
}

/// List triggers.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Agent ID. Default: you.
    agent: Option<String>,
    /// Instead, list the project's presets: triggers saved under a name.
    #[serde(default)]
    presets: bool,
}

pub async fn list(session: Session, args: List) -> Outcome {
    if args.presets {
        let request = Request::ListTriggerPresets {
            project_root: session.project().await?,
        };
        let daemon = session.place(None).await?.daemon();
        return match daemon.ask(&request).await? {
            Response::TriggerPresets { presets } => {
                let row = |preset: &pu_core::protocol::TriggerPreset| {
                    let triggers = preset.triggers.iter().map(|one| spec(&json!(one)));
                    let mut row = json!({
                        "name": preset.name,
                        "triggers": triggers.collect::<Vec<_>>(),
                    });
                    if !preset.description.is_empty() {
                        row["about"] = json!(preset.description);
                    }
                    if let Some(error) = &preset.error {
                        row["error"] = json!(error);
                    }
                    row
                };
                Ok(json!({"presets": presets.iter().map(row).collect::<Vec<_>>()}))
            }
            other => Err(unexpected("the presets", &other).into()),
        };
    }
    let (found, project_root) = session.chat_of(args.agent.as_deref(), false).await?;
    Ok(shown(&found, &triggers(&found, &project_root).await?))
}

// One trigger as it is asked for.
#[derive(Default, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// As in trigger_change, like all of these.
    pub on: Option<On>,
    pub send: Option<String>,
    pub run: Option<String>,
    pub send_on_failure: Option<String>,
    pub repeat: Option<Repeat>,
    pub limit: Option<u32>,
    pub timeout_seconds: Option<u64>,
}

/// Change an agent's triggers.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// Agent ID. Default: you.
    agent: Option<String>,
    /// For `pause`, `resume` and `remove`: a trigger's ID from trigger_list.
    trigger: Option<String>,
    /// For `add`: add this preset's triggers.
    preset: Option<String>,
    /// For `add`: when it fires. All but `turn_finished` are about the
    /// agent's pull request.
    on: Option<On>,
    /// For `add`: send the agent this.
    send: Option<String>,
    /// Or run this command in its worktree. If it fails, its output is sent.
    run: Option<String>,
    /// With `run`: said before the output when it fails.
    send_on_failure: Option<String>,
    /// For `add`. `once` (default). `every` time. `until_passes`: after each
    /// turn, `run` until it succeeds. `until_done`: after each turn, `send`
    /// until the agent says with trigger_report that it is done.
    repeat: Option<Repeat>,
    /// The most rounds of an `until_` one. Default 3 for `until_passes`, 20
    /// for `until_done`.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u32>,
    /// With `run`: the longest it may take.
    timeout_seconds: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Add,
    Pause,
    Resume,
    Remove,
    /// Tell the agent when checks fail, someone reviews or comments, or it
    /// conflicts.
    FollowPullRequest,
    /// Don't offer that again.
    DismissPullRequest,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum On {
    TurnFinished,
    ChecksFailed,
    ChecksPassed,
    Review,
    Conflict,
    Closed,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    Once,
    Every,
    UntilPasses,
    UntilDone,
}

pub async fn change(session: Session, mut args: Change) -> Outcome {
    // What is wrong with it is said before anything is looked up.
    let draft = match (args.action, &args.preset) {
        (Action::Add, None) => Some(draft(Wanted {
            on: args.on,
            send: args.send.take(),
            run: args.run.take(),
            send_on_failure: args.send_on_failure.take(),
            repeat: args.repeat,
            limit: args.limit,
            timeout_seconds: args.timeout_seconds,
        })?),
        _ => None,
    };
    let trigger = || {
        let missing = || wrong("this action takes `trigger`", "trigger_list shows the IDs.");
        args.trigger.clone().ok_or_else(missing)
    };
    let (found, project_root) = session.chat_of(args.agent.as_deref(), true).await?;
    let agent_id = found.id.clone();
    let before = match args.action {
        Action::Add => ids(&triggers(&found, &project_root).await?),
        _ => Vec::new(),
    };
    let request = match args.action {
        Action::Add => match (args.preset, draft) {
            (Some(name), _) => Request::AgentTriggerAddPreset {
                project_root,
                agent_id,
                name,
            },
            (None, draft) => Request::AgentTriggerAdd {
                project_root,
                agent_id,
                triggers: draft.into_iter().collect(),
            },
        },
        Action::Pause => Request::AgentTriggerSet {
            project_root,
            agent_id,
            trigger_id: trigger()?,
            state: TriggerSwitch::Off,
        },
        Action::Resume => {
            let trigger_id = trigger()?;
            // One that paused itself goes on; one switched off starts anew.
            let paused = triggers(&found, &project_root).await?.triggers;
            let mut paused = paused.iter().filter(|one| one.paused.is_some());
            let paused = paused.any(|one| one.id == trigger_id);
            Request::AgentTriggerSet {
                project_root,
                agent_id,
                trigger_id,
                state: if paused {
                    TriggerSwitch::Resume
                } else {
                    TriggerSwitch::On
                },
            }
        }
        Action::Remove => Request::AgentTriggerRemove {
            project_root,
            agent_id,
            trigger_id: trigger()?,
        },
        Action::FollowPullRequest => Request::AgentPrSubscribe {
            project_root,
            agent_id,
        },
        Action::DismissPullRequest => Request::AgentPrOfferDismiss {
            project_root,
            agent_id,
        },
    };
    let adds = matches!(args.action, Action::Add);
    let list = asked(&found, request).await?;
    let mut value = shown(&found, &list);
    if adds {
        let mut now = ids(&list);
        now.retain(|id| !before.contains(id));
        value["added"] = json!(now);
    }
    Ok(value)
}

fn ids(list: &AgentTriggers) -> Vec<String> {
    list.triggers.iter().map(|one| one.id.clone()).collect()
}

async fn triggers(found: &Found, project_root: &str) -> Result<AgentTriggers, Failure> {
    let request = Request::AgentTriggersGet {
        project_root: project_root.to_owned(),
        agent_id: found.id.clone(),
    };
    asked(found, request).await
}

pub(super) fn draft(args: Wanted) -> Result<TriggerDraft, Failure> {
    let text = |text: &String| MessageDraft::Text {
        text: text.clone(),
        prompt: None,
    };
    let event = match args.on {
        Some(On::TurnFinished) => TriggerEvent::TurnFinished,
        Some(On::ChecksFailed) => TriggerEvent::ChecksFailed,
        Some(On::ChecksPassed) => TriggerEvent::ChecksPassed,
        Some(On::Review) => TriggerEvent::Review,
        Some(On::Conflict) => TriggerEvent::Conflict,
        Some(On::Closed) => TriggerEvent::Closed,
        None => {
            return Err(wrong(
                "a new trigger needs `on` or `preset`",
                "Say when it fires.",
            ));
        }
    };
    let action = match (&args.send, &args.run) {
        (Some(send), None) if args.send_on_failure.is_none() && args.timeout_seconds.is_none() => {
            TriggerAction::Send {
                message: text(send),
            }
        }
        (None, Some(command)) => TriggerAction::Run {
            command: command.clone(),
            expect_exit: None,
            timeout_secs: args.timeout_seconds,
            on_fail: args.send_on_failure.as_ref().map(text),
        },
        _ => {
            return Err(wrong(
                "a trigger sends or runs one thing",
                "Give `send`, or `run` with or without `send_on_failure` and `timeout_seconds`.",
            ));
        }
    };
    Ok(TriggerDraft {
        event,
        action,
        repeat: match args.repeat.unwrap_or(Repeat::Once) {
            Repeat::Once => TriggerRepeat::Once,
            Repeat::Every => TriggerRepeat::Every,
            Repeat::UntilPasses => TriggerRepeat::UntilPasses,
            Repeat::UntilDone => TriggerRepeat::UntilDone,
        },
        limit: args.limit,
    })
}

/// Say how far an `until_done` trigger's work is.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Report {
    state: Reported,
    /// For `stuck`: what you need, for the person.
    reason: Option<String>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Reported {
    /// All of it is finished: the rounds end.
    Done,
    /// You can't go on without the person: the rounds pause.
    Stuck,
}

pub async fn report(session: Session, args: Report) -> Outcome {
    let report = match args.state {
        Reported::Done => TriggerReport::Done,
        Reported::Stuck if args.reason.is_none() => {
            return Err(wrong("`stuck` takes a `reason`", "Say what you need."));
        }
        Reported::Stuck => TriggerReport::Stuck,
    };
    let (found, project_root) = session.chat_of(None, true).await?;
    let request = Request::AgentTriggerReport {
        project_root,
        agent_id: found.id.clone(),
        trigger_id: None,
        report,
        reason: args.reason,
    };
    Ok(shown(&found, &asked(&found, request).await?))
}

/// Start a swarm.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Swarm {
    /// Its name, from definition_list.
    name: String,
    /// Values for the variables in its prompts.
    #[serde(default)]
    vars: HashMap<String, String>,
    /// Name of the machine to run it on. Default: the one you are on.
    machine: Option<String>,
}

pub async fn swarm(session: Session, args: Swarm) -> Outcome {
    let place = session.place(args.machine.as_deref()).await?;
    // Worktrees made for another machine start at an exact commit.
    let base_commit = if place.route.is_remote() {
        Some(remote_start(&place.route, &place.project, None).await?.1)
    } else {
        None
    };
    let request = Request::RunSwarm {
        project_root: place.project.clone(),
        swarm_name: args.name,
        vars: args.vars,
        base_commit,
    };
    let daemon = place.daemon();
    // On its own: half a swarm is of no use to anybody.
    let running = crate::client::same_call(async move { daemon.ask(&request).await });
    let answer = match tokio::time::timeout(PATIENCE, tokio::spawn(running)).await {
        Ok(Ok(answer)) => answer?,
        Ok(Err(error)) => return Err(Error::Other(error.to_string()).into()),
        Err(_) => {
            return Ok(json!({
                "state": "starting",
                "next": "It goes on without this call, so don't run it again. agent_list shows its agents as they start.",
            }));
        }
    };
    let label = |ids: Vec<String>| ids.iter().map(|id| place.label(id)).collect::<Vec<_>>();
    match answer {
        Response::RunSwarmResult { spawned_agents } => Ok(json!({
            "state": "started",
            "agents": label(spawned_agents),
            "next": "agent_wait waits for them.",
        })),
        Response::RunSwarmPartial {
            spawned_agents,
            error_code,
            error_message,
        } => Err(Failure::new(
            &error_code,
            error_message,
            "Those in `started` are running, the rest never started. Don't run it again: end those, or start what is missing with agent_spawn.",
        )
        .with("started", label(spawned_agents))),
        other => Err(unexpected("running a swarm", &other).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(value: Value) -> Result<TriggerDraft, Failure> {
        draft(serde_json::from_value(value).unwrap())
    }

    #[test]
    fn given_a_trigger_should_be_what_was_asked_for_or_say_what_is_missing() {
        let checks = change(json!({
            "on": "turn_finished", "run": "cargo test",
            "send_on_failure": "Fix this", "repeat": "until_passes", "limit": 5,
        }));
        let checks = checks.unwrap();
        assert_eq!(checks.command(), Some("cargo test"));
        assert_eq!(checks.repeat, TriggerRepeat::UntilPasses);
        let shown = spec(&json!(checks));
        assert_eq!(shown["run"], "cargo test");
        assert_eq!(shown["send_on_failure"], "Fix this");
        assert_eq!(shown["limit"], 5);

        for unclear in [
            json!({"send": "hi"}),
            json!({"on": "review"}),
            json!({"on": "review", "send": "hi", "run": "ls"}),
            json!({"on": "review", "send": "hi", "timeout_seconds": 5}),
        ] {
            assert_eq!(change(unclear).unwrap_err().code, "INVALID_ARGUMENT");
        }
    }
}

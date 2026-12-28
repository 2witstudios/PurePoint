//! `agent_wait`.

use std::time::Duration;

use pu_core::conversation::Snapshot;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::read::{last_words, waiting_on};
use super::{Failure, Found, Outcome, PATIENCE, Session, clip};
use crate::Error;
use crate::ops::wait::{self, Command, End, State};

/// Things to wait for in one call.
const MOST: usize = 20;
/// The most of an agent's last message that is returned, in bytes.
const SAID: usize = 4 * 1024;
/// How long others have to finish once one has.
const GRACE: Duration = Duration::from_millis(200);
/// How long the daemon may be gone, as in a restart.
const RECONNECT_FOR: Duration = Duration::from_secs(10);
const PROGRESS_EVERY: Duration = Duration::from_secs(10);

/// Wait for agents, messages and starts.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// Agent IDs, message_ids and start_ids, up to 20. An agent's ID waits
    /// for its current turn, a message_id for the reply to that message.
    #[schemars(length(min = 1, max = 20))]
    ids: Vec<String>,
    /// The longest to wait. Default 45. More only if your client lets a tool
    /// call run that long. 0 only checks.
    #[schemars(range(max = 3600))]
    seconds: Option<u32>,
}

pub async fn wait(session: Session, args: Wait) -> Outcome {
    let mut ids: Vec<String> = Vec::new();
    for id in args.ids {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() || ids.len() > MOST {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!("`ids` takes 1 to {MOST} IDs"),
            "agent_list shows the agents.",
        ));
    }
    let patience = match args.seconds {
        // Long enough to look.
        Some(0) => Duration::from_secs(1),
        Some(seconds) => Duration::from_secs(seconds.min(3600).into()),
        None => PATIENCE,
    };
    let mut deadline = Instant::now() + patience;

    let mut asked = tokio::task::JoinSet::new();
    for (index, id) in ids.iter().cloned().enumerate() {
        let session = session.clone();
        asked.spawn(crate::client::same_call(async move {
            (index, one(&session, &id).await)
        }));
    }
    let mut answers: Vec<Option<Outcome>> = ids.iter().map(|_| None).collect();
    let mut tick = tokio::time::interval_at(Instant::now() + PROGRESS_EVERY, PROGRESS_EVERY);
    loop {
        tokio::select! {
            done = asked.join_next() => match done {
                None => break,
                Some(Ok((index, answer))) => {
                    answers[index] = Some(answer);
                    deadline = deadline.min(Instant::now() + GRACE);
                }
                Some(Err(error)) => return Err(Error::Other(error.to_string()).into()),
            },
            _ = tokio::time::sleep_until(deadline) => break,
            _ = tick.tick() => session.progress.step(format!("waiting for {}", asked.len())),
        }
    }

    if let [Some(Err(failure))] = answers.as_slice() {
        return Err(failure.clone());
    }
    let (mut finished, mut running) = (Vec::new(), Vec::new());
    for (id, answer) in ids.into_iter().zip(answers) {
        match answer {
            Some(Ok(mut value)) => {
                // A start's own `id` is the agent's.
                if value.get("start_id").is_none() {
                    value["id"] = json!(id);
                }
                finished.push(value);
            }
            Some(Err(failure)) => finished.push(json!({"id": id, "error": failure.json()})),
            None => running.push(id),
        }
    }
    Ok(json!({"finished": finished, "still_running": running}))
}

/// Wait until what `id` names is done or needs a person.
async fn one(session: &Session, id: &str) -> Outcome {
    if id.starts_with("st-") {
        return match session.shared.starts.get(id) {
            Some(start) => start.outcome().await,
            None => Err(Failure::new(
                "UNKNOWN_START",
                format!("this server doesn't know {id}: it may have restarted since"),
                "Call agent_spawn again with the same arguments and this start_id, and the `commit` as `base` if one was returned. That never starts a second agent.",
            )),
        };
    }
    let (agent, message) = match id.split_once('/') {
        Some((agent, message)) => (agent, Some(message)),
        None => (id, None),
    };
    let found = session.find_agent(agent, None, false).await?;
    if session.is_caller(&found) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!("{id} is you, and your own turn can't end while you wait for it"),
            "Leave it out.",
        ));
    }
    match message {
        Some(message) => reply(session, &found, message).await,
        None => turn(session, &found).await,
    }
}

async fn reply(session: &Session, found: &Found, message: &str) -> Outcome {
    let daemon = found.daemon();
    let done = wait::message(&daemon, &found.id, Some(message), None, None).await?;
    if done.state == State::HandedOff {
        // Its own inbox has it and names no turn: the reply is in this one.
        return turn(session, found).await;
    }
    let mut value = json!({"state": done.state.as_str()});
    if done.state == State::Uncertain {
        value["next"] = json!(super::send::UNCERTAIN);
    }
    if !done.requests.is_empty() {
        value["waiting_on"] = waiting_on(&done.requests);
    }
    if let Some(delivery) = done.delivery {
        let turn_id = delivery.accepted_turn_id.unwrap_or(delivery.turn_id);
        if let Some(said) = found.last_words(Some(&turn_id), SAID).await {
            value["said"] = json!(said);
        }
        if let Some(error) = delivery.error {
            value["error"] = json!(clip(&error, SAID));
        }
    }
    Ok(value)
}

/// Wait for the agent's turn to end, through a restart of its daemon.
async fn turn(session: &Session, found: &Found) -> Outcome {
    let daemon = found.daemon();
    let mut seen = false;
    let mut lost: Option<Instant> = None;
    loop {
        let error = match wait::turn(&daemon, &found.id, None).await {
            // The stream closed: a restart, or the agent was ended.
            Ok((State::Running, _)) => {
                seen = true;
                lost = None;
                None
            }
            Ok((state, chat)) => return Ok(ended(state, &chat)),
            Err(Error::DaemonError { code, .. }) if code == "NOT_A_CHAT" => {
                return command(found).await;
            }
            Err(Error::DaemonError { code, .. }) if seen && code == "AGENT_NOT_FOUND" => {
                return Ok(json!({"state": "ended"}));
            }
            Err(error) if error.is_out_of_reach() => Some(error),
            Err(error) => return Err(error.into()),
        };
        let since = *lost.get_or_insert_with(Instant::now);
        if let Some(error) = error
            && since.elapsed() >= RECONNECT_FOR
        {
            return Err(error.into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        // If it can't start, the next try says so.
        let _ = session.start_daemon().await;
    }
}

fn ended(state: State, chat: &Snapshot) -> Value {
    let mut value = json!({"state": state.as_str()});
    if !chat.requests.is_empty() {
        value["waiting_on"] = waiting_on(&chat.requests);
    }
    let turn = chat.turn.as_ref();
    if let Some(said) = last_words(chat, turn.map(|turn| turn.id.as_str()), SAID) {
        value["said"] = json!(said);
    }
    if let Some(error) = turn.and_then(|turn| turn.error.as_ref()) {
        value["error"] = json!(clip(error, SAID));
    }
    value
}

/// Wait for the command a terminal was started with.
async fn command(found: &Found) -> Outcome {
    let project = found.project.as_deref().unwrap_or_default();
    let done = wait::command(&found.daemon(), project, &found.id, None).await?;
    match done {
        Command::Ended(End::Exited(code)) => Ok(json!({
            "state": if code == 0 { "completed" } else { "failed" },
            "exit_code": code,
        })),
        Command::Ended(End::Stopped) => Ok(json!({"state": "ended"})),
        Command::Ended(End::Uncertain) => Ok(json!({"state": "uncertain"})),
        Command::Timeout | Command::None => Err(Failure::new(
            "NOTHING_TO_WAIT_FOR",
            "this agent is a plain terminal: it has no turn or command that ends",
            "Use agent_read to see what is on it.",
        )),
    }
}

//! Wait for a chat's turn, one message, or the command a terminal was started
//! with. Each follows by asking again or by the chat's own stream, so
//! stopping early only stops the waiting.

use std::time::Duration;

use pu_core::conversation::{Delivery, DeliveryState, RuntimeRequest, Snapshot, TurnStatus};
use pu_core::protocol::{AgentStatusReport, Request, Response};

use super::chat::Stream;
use super::send::{missing_receipt_route, unsupported_receipts};
use crate::client::accepted;
use crate::error::IN_DOUBT;
use crate::{Daemon, Error};

const POLL_EVERY: Duration = Duration::from_millis(250);
/// How long the daemon may be out of reach (a restart, a dropped link)
/// before the wait gives up.
const RECONNECT_FOR: Duration = Duration::from_secs(10);

/// How a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Completed,
    /// The message is in the agent's own inbox; it doesn't say which turn
    /// answers it.
    HandedOff,
    Failed,
    Interrupted,
    /// The message was taken back before the agent got it.
    Withdrawn,
    /// It needs a person: a question or an approval.
    NeedsInput,
    Uncertain,
    /// The chat has not run a turn yet.
    Idle,
    /// The daemon stopped answering before the turn ended.
    Running,
    Timeout,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::HandedOff => "handed_off",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Withdrawn => "withdrawn",
            Self::NeedsInput => "needs_input",
            Self::Uncertain => "uncertain",
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Timeout => "timeout",
        }
    }
}

/// Run `settled` for `limit` at most: `None` when time ran out.
async fn at_most<T>(
    limit: Option<Duration>,
    settled: impl Future<Output = Result<T, Error>>,
) -> Result<Option<T>, Error> {
    match limit {
        Some(limit) => match tokio::time::timeout(limit, settled).await {
            Ok(done) => done.map(Some),
            Err(_) => Ok(None),
        },
        None => settled.await.map(Some),
    }
}

/// Wait until the chat's turn ends or it needs a person.
pub async fn turn(
    daemon: &Daemon,
    agent_id: &str,
    limit: Option<Duration>,
) -> Result<(State, Snapshot), Error> {
    let mut stream = Stream::open(daemon, agent_id).await?;
    let settled = async {
        loop {
            let snapshot = stream.snapshot();
            if !snapshot.requests.is_empty() {
                return Ok::<_, Error>(());
            }
            if !snapshot.is_running() {
                // A queued message starts its turn right after the last one
                // ends; give that a moment before calling the agent free.
                match tokio::time::timeout(Duration::from_millis(250), stream.next()).await {
                    Ok(Ok(Some(_))) => continue,
                    Ok(Ok(None)) | Err(_) => return Ok(()),
                    Ok(Err(e)) => return Err(e),
                }
            }
            if stream.next().await?.is_none() {
                return Ok(());
            }
        }
    };
    let timed_out = at_most(limit, settled).await?.is_none();
    let snapshot = stream.snapshot().clone();
    let state = if timed_out {
        State::Timeout
    } else if !snapshot.requests.is_empty() {
        State::NeedsInput
    } else {
        match snapshot.turn.as_ref().map(|turn| turn.status) {
            Some(TurnStatus::Failed) => State::Failed,
            Some(TurnStatus::Interrupted) => State::Interrupted,
            Some(TurnStatus::Completed) => State::Completed,
            Some(TurnStatus::Running) => State::Running,
            None => State::Idle,
        }
    };
    Ok((state, snapshot))
}

/// The end of one message's wait.
#[derive(Debug)]
pub struct Message {
    pub state: State,
    pub delivery: Option<Delivery>,
    pub requests: Vec<RuntimeRequest>,
}

/// Follow one message, by its request or turn ID. It asks again and again, so
/// the same wait works through relays and outlives a dropped connection.
pub async fn message(
    daemon: &Daemon,
    agent_id: &str,
    request_id: Option<&str>,
    turn_id: Option<&str>,
    limit: Option<Duration>,
) -> Result<Message, Error> {
    let request = Request::ConversationDelivery {
        agent_id: agent_id.to_owned(),
        request_id: request_id.map(str::to_owned),
        turn_id: turn_id.map(str::to_owned),
    };
    let mut last: Option<Delivery> = None;
    let settled = async {
        let mut disconnected = None;
        loop {
            match daemon.send(&request).await {
                Ok(Response::ConversationReceipt {
                    delivery, requests, ..
                }) => {
                    disconnected = None;
                    let pending = delivery.pending();
                    last = Some(*delivery);
                    if !pending || !requests.is_empty() {
                        return Ok(requests);
                    }
                }
                Ok(Response::Error {
                    code,
                    message,
                    detail,
                }) if IN_DOUBT.contains(&code.as_str()) => {
                    let error = Error::DaemonError {
                        code,
                        message,
                        detail,
                    };
                    gave_up(&mut disconnected, error)?;
                }
                Ok(response) => {
                    let response = if missing_receipt_route(&response, "conversation_delivery") {
                        unsupported_receipts()
                    } else {
                        response
                    };
                    accepted(response)?;
                    return Err(Error::Other("unexpected chat delivery reply".into()));
                }
                Err(error) => gave_up(&mut disconnected, error)?,
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    };
    let requests = at_most(limit, settled).await?;
    let state = match (&requests, &last) {
        (None, _) => State::Timeout,
        (Some(requests), _) if !requests.is_empty() => State::NeedsInput,
        (_, Some(delivery)) => match (delivery.state, delivery.native_inbox_accepted) {
            (DeliveryState::Accepted, true) => State::HandedOff,
            (DeliveryState::Completed, _) => State::Completed,
            (DeliveryState::Failed, _) => State::Failed,
            (DeliveryState::Interrupted, _) => State::Interrupted,
            (DeliveryState::Withdrawn, _) => State::Withdrawn,
            (DeliveryState::Uncertain, _) => State::Uncertain,
            _ => State::Timeout,
        },
        _ => State::Timeout,
    };
    Ok(Message {
        state,
        delivery: last,
        requests: requests.unwrap_or_default(),
    })
}

/// `error`, once the daemon has been out of reach for too long.
fn gave_up(since: &mut Option<tokio::time::Instant>, error: Error) -> Result<(), Error> {
    let since = since.get_or_insert_with(tokio::time::Instant::now);
    if since.elapsed() >= RECONNECT_FOR {
        return Err(error);
    }
    Ok(())
}

/// How a terminal's command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Exited(i32),
    /// Killed or suspended before it finished.
    Stopped,
    /// Ended without anyone recording how, as when its daemon crashed.
    Uncertain,
}

/// `None` while the command is still running.
fn end_of(report: &AgentStatusReport) -> Option<End> {
    if report.suspended {
        Some(End::Stopped)
    } else if let Some(code) = report.exit_code {
        Some(End::Exited(code))
    } else if report.status.is_alive() {
        None
    } else {
        Some(End::Uncertain)
    }
}

/// The end of a terminal's wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Ended(End),
    Timeout,
    /// It was started with no command: a shell has no end to wait for.
    None,
}

/// Follow a terminal by asking for its status, so the wait works through
/// relays and outlives a dropped connection. `project` narrows the lookup;
/// empty looks in every project.
pub async fn command(
    daemon: &Daemon,
    project: &str,
    agent_id: &str,
    limit: Option<Duration>,
) -> Result<Command, Error> {
    let request = Request::Status {
        project_root: project.into(),
        agent_id: Some(agent_id.to_owned()),
    };
    let settled = async {
        let mut seen = false;
        let mut disconnected = None;
        loop {
            let answer = match daemon.send(&request).await {
                // Its machine is out of reach, as far as this one can tell.
                Ok(Response::Error {
                    code,
                    message,
                    detail,
                }) if IN_DOUBT.contains(&code.as_str()) => Err(Error::DaemonError {
                    code,
                    message,
                    detail,
                }),
                answer => answer,
            };
            match answer {
                Ok(Response::AgentStatus(report)) => {
                    disconnected = None;
                    if report.command.is_none() {
                        // Suspended, then resumed as a plain shell.
                        return Ok(if seen {
                            Command::Ended(End::Stopped)
                        } else {
                            Command::None
                        });
                    }
                    seen = true;
                    if let Some(end) = end_of(&report) {
                        return Ok(Command::Ended(end));
                    }
                }
                // Killed: a removed agent leaves no record behind.
                Ok(Response::Error { code, .. }) if seen && code == "AGENT_NOT_FOUND" => {
                    return Ok(Command::Ended(End::Stopped));
                }
                Ok(response) => {
                    accepted(response)?;
                    return Err(Error::Other("unexpected status reply".into()));
                }
                Err(error) => gave_up(&mut disconnected, error)?,
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    };
    Ok(at_most(limit, settled).await?.unwrap_or(Command::Timeout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(status: &str, exit_code: Option<i32>, suspended: bool) -> AgentStatusReport {
        serde_json::from_value(serde_json::json!({
            "id": "ag-one", "name": "build", "agent_type": "terminal", "status": status,
            "pid": 1, "exit_code": exit_code, "idle_seconds": null, "worktree_id": null,
            "started_at": "2026-12-23T00:00:00Z", "suspended": suspended, "command": "make",
        }))
        .unwrap()
    }

    #[test]
    fn given_a_terminal_status_should_tell_how_its_command_ended() {
        let ended = |status, code, suspended| end_of(&report(status, code, suspended));
        assert_eq!(ended("running", None, false), None);
        assert_eq!(ended("broken", Some(0), false), Some(End::Exited(0)));
        assert_eq!(ended("broken", Some(3), false), Some(End::Exited(3)));
        assert_eq!(ended("running", None, true), Some(End::Stopped));
        assert_eq!(ended("broken", None, false), Some(End::Uncertain));
    }
}

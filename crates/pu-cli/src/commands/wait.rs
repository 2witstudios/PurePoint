//! `pu wait`: a chat's turn, one message, or the command a terminal was
//! started with. Each returns the process exit code.

use std::path::Path;
use std::time::Duration;

use pu_tools::ops::wait::{self, Command, End, State};
use serde_json::json;

use crate::error::CliError;
use crate::output::conversation::{format_delivery, format_request, turn_line};
use crate::{client, daemon_ctrl, output};

/// Exit codes, so a script can branch on how the turn ended.
const EXIT_FAILED: i32 = 1;
const EXIT_INTERRUPTED: i32 = 2;
const EXIT_NEEDS_INPUT: i32 = 3;
const EXIT_UNCERTAIN: i32 = 4;
const EXIT_TIMEOUT: i32 = 124;

fn exit_code(state: State) -> i32 {
    match state {
        State::Completed | State::HandedOff | State::Idle => 0,
        State::Failed => EXIT_FAILED,
        State::Interrupted | State::Withdrawn => EXIT_INTERRUPTED,
        State::NeedsInput => EXIT_NEEDS_INPUT,
        State::Uncertain => EXIT_UNCERTAIN,
        State::Running | State::Timeout => EXIT_TIMEOUT,
    }
}

/// Block until the agent's turn or command ends, or a chat needs a person.
pub async fn run(
    socket: &Path,
    agent_id: &str,
    timeout: Option<u64>,
    json: bool,
) -> Result<i32, CliError> {
    let started = tokio::time::Instant::now();
    let limit = timeout.map(Duration::from_secs);
    daemon_ctrl::ensure_daemon(socket).await?;
    match wait::turn(&client::selected(socket), agent_id, limit).await {
        Err(refusal) if refused_as_terminal(&refusal) => {
            let left = limit.map(|limit| limit.saturating_sub(started.elapsed()));
            wait_command(socket, agent_id, left, json, refusal).await
        }
        Err(error) => Err(error),
        Ok((state, snapshot)) => {
            if json {
                output::print_json(json!({
                    "agent_id": agent_id,
                    "state": state.as_str(),
                    "turn": snapshot.turn,
                    "requests": snapshot.requests,
                }));
            } else if state == State::Timeout {
                println!("Timed out; the agent is still working.");
            } else {
                for request in &snapshot.requests {
                    println!("{}", format_request(agent_id, request));
                }
                if snapshot.requests.is_empty() {
                    println!("{}", turn_line(&snapshot));
                }
            }
            Ok(exit_code(state))
        }
    }
}

/// Block until one message is answered.
pub async fn delivery(
    socket: &Path,
    agent_id: &str,
    request_id: Option<String>,
    turn_id: Option<String>,
    timeout: Option<u64>,
    json: bool,
) -> Result<i32, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let done = wait::message(
        &client::in_project(socket),
        agent_id,
        request_id.as_deref(),
        turn_id.as_deref(),
        timeout.map(Duration::from_secs),
    )
    .await
    .map_err(|error| output::refused(error, json))?;
    let state = done.state.as_str();
    if json {
        output::print_json(json!({
            "agent_id": agent_id, "state": state, "delivery": done.delivery,
            "requests": done.requests, "request_id": request_id, "turn_id": turn_id,
        }));
    } else {
        println!("{state}");
        if let Some(delivery) = done.delivery.as_ref() {
            println!("Last receipt: {}", format_delivery(agent_id, delivery));
        }
        for request in &done.requests {
            println!("{}", format_request(agent_id, request));
        }
    }
    Ok(exit_code(done.state))
}

fn refused_as_terminal(error: &CliError) -> bool {
    matches!(error, CliError::DaemonError { code, .. } if code == "NOT_A_CHAT")
}

/// `code` as this process's own exit status. Unix keeps only the low byte, so
/// a Windows machine's failure code could otherwise read as success here.
fn own_exit_code(code: i32) -> i32 {
    if cfg!(unix) && code != 0 && code & 0xff == 0 {
        EXIT_FAILED
    } else {
        code
    }
}

/// `refusal` is the daemon's answer for a terminal with no command.
async fn wait_command(
    socket: &Path,
    agent_id: &str,
    limit: Option<Duration>,
    json: bool,
    refusal: CliError,
) -> Result<i32, CliError> {
    let project = super::agent_project_root();
    let end = wait::command(&client::selected(socket), &project, agent_id, limit)
        .await
        .map_err(|error| output::refused(error, json))?;
    let (state, code, text) = match end {
        Command::None => return Err(refusal),
        Command::Ended(End::Exited(code)) => (
            "exited",
            own_exit_code(code),
            format!("The command exited with code {code}."),
        ),
        Command::Ended(End::Stopped) => (
            "stopped",
            EXIT_INTERRUPTED,
            "The terminal was stopped before its command finished.".into(),
        ),
        Command::Ended(End::Uncertain) => (
            "uncertain",
            EXIT_UNCERTAIN,
            "The command ended, but its exit code is unknown.".into(),
        ),
        Command::Timeout => (
            "timeout",
            EXIT_TIMEOUT,
            "Timed out; the command is still running.".into(),
        ),
    };
    if json {
        let exit_code = match end {
            Command::Ended(End::Exited(code)) => Some(code),
            _ => None,
        };
        output::print_json(json!({"agent_id": agent_id, "state": state, "exit_code": exit_code}));
    } else {
        println!("{text}");
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_failure_code_should_never_exit_as_success() {
        assert_eq!(own_exit_code(0), 0);
        assert_eq!(own_exit_code(101), 101);
        // What the caller sees: all of the code on Windows, its low byte on Unix.
        let seen = own_exit_code(0xC000_0100_u32 as i32);
        assert_ne!(if cfg!(unix) { seen & 0xff } else { seen }, 0);
    }
}

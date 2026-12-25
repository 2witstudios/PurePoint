//! `pu wait`: a chat's turn, or the command a terminal was started with.

use std::path::Path;
use std::time::Duration;

use pu_core::protocol::{AgentStatusReport, Request, Response};

use super::conversation::{self, EXIT_INTERRUPTED, EXIT_TIMEOUT, EXIT_UNCERTAIN};
use crate::error::CliError;
use crate::{client, output};

const POLL_EVERY: Duration = Duration::from_millis(250);
/// How long the daemon may be out of reach (a restart, a dropped link)
/// before the wait gives up.
const RECONNECT_FOR: Duration = Duration::from_secs(10);

/// Block until the agent's turn or command ends, or a chat needs a person.
/// Returns the process exit code.
pub async fn run(
    socket: &Path,
    agent_id: &str,
    timeout: Option<u64>,
    json: bool,
) -> Result<i32, CliError> {
    let started = tokio::time::Instant::now();
    match conversation::wait(socket, agent_id, timeout, json).await {
        Err(refusal) if refused_as_terminal(&refusal) => {
            let left = timeout
                .map(|seconds| Duration::from_secs(seconds).saturating_sub(started.elapsed()));
            wait_command(socket, agent_id, left, json, refusal).await
        }
        outcome => outcome,
    }
}

fn refused_as_terminal(error: &CliError) -> bool {
    matches!(error, CliError::DaemonError { code, .. } if code == "NOT_A_CHAT")
}

/// How a terminal's command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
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

/// `code` as this process's own exit status. Unix keeps only the low byte, so
/// a Windows machine's failure code could otherwise read as success here.
fn own_exit_code(code: i32) -> i32 {
    if cfg!(unix) && code != 0 && code & 0xff == 0 {
        conversation::EXIT_FAILED
    } else {
        code
    }
}

/// Follow a terminal by asking for its status, so the wait works through
/// relays and outlives a dropped connection. `refusal` is the daemon's answer
/// for a terminal with no command: a shell has no end to wait for.
async fn wait_command(
    socket: &Path,
    agent_id: &str,
    timeout: Option<Duration>,
    json: bool,
    refusal: CliError,
) -> Result<i32, CliError> {
    let request = Request::Status {
        project_root: super::agent_project_root(),
        agent_id: Some(agent_id.to_owned()),
    };
    let settled = async {
        let mut seen = false;
        let mut disconnected = None;
        loop {
            let answer = match client::send_request(socket, &request).await {
                // Its machine is out of reach, as far as this one can tell.
                Ok(Response::Error { code, message, .. })
                    if super::spawn::IN_DOUBT.contains(&code.as_str()) =>
                {
                    Err(CliError::Other(format!("{code}: {message}")))
                }
                answer => answer,
            };
            match answer {
                Ok(Response::AgentStatus(report)) => {
                    disconnected = None;
                    if report.command.is_none() {
                        // Suspended, then resumed as a plain shell.
                        return if seen { Ok(End::Stopped) } else { Err(refusal) };
                    }
                    seen = true;
                    if let Some(end) = end_of(&report) {
                        return Ok(end);
                    }
                }
                // Killed: a removed agent leaves no record behind.
                Ok(Response::Error { code, .. }) if seen && code == "AGENT_NOT_FOUND" => {
                    return Ok(End::Stopped);
                }
                Ok(response) => {
                    output::check_response(response, json)?;
                    return Err(CliError::Other("unexpected status reply".into()));
                }
                Err(error) => {
                    if disconnected
                        .get_or_insert_with(tokio::time::Instant::now)
                        .elapsed()
                        >= RECONNECT_FOR
                    {
                        return Err(error);
                    }
                }
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    };
    let end = match timeout {
        Some(left) => match tokio::time::timeout(left, settled).await {
            Ok(end) => Some(end?),
            Err(_) => None,
        },
        None => Some(settled.await?),
    };
    let (state, code, text) = match end {
        Some(End::Exited(code)) => (
            "exited",
            own_exit_code(code),
            format!("The command exited with code {code}."),
        ),
        Some(End::Stopped) => (
            "stopped",
            EXIT_INTERRUPTED,
            "The terminal was stopped before its command finished.".into(),
        ),
        Some(End::Uncertain) => (
            "uncertain",
            EXIT_UNCERTAIN,
            "The command ended, but its exit code is unknown.".into(),
        ),
        None => (
            "timeout",
            EXIT_TIMEOUT,
            "Timed out; the command is still running.".into(),
        ),
    };
    if json {
        let exit_code = match end {
            Some(End::Exited(code)) => Some(code),
            _ => None,
        };
        crate::output::print_json(
            serde_json::json!({"agent_id": agent_id, "state": state, "exit_code": exit_code}),
        );
    } else {
        println!("{text}");
    }
    Ok(code)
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

    #[test]
    fn given_a_failure_code_should_never_exit_as_success() {
        assert_eq!(own_exit_code(0), 0);
        assert_eq!(own_exit_code(101), 101);
        // What the caller sees: all of the code on Windows, its low byte on Unix.
        let seen = own_exit_code(0xC000_0100_u32 as i32);
        assert_ne!(if cfg!(unix) { seen & 0xff } else { seen }, 0);
    }
}

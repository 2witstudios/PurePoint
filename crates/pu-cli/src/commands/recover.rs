use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use std::path::Path;

/// `pu recover <agent> [--mark-interrupted]`: settle the agent's `unknown`
/// runs (C12). An older daemon does not know the request.
pub async fn run(
    socket: &Path,
    agent_id: &str,
    mark_interrupted: bool,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let request = Request::RecoverRun {
        agent_id: agent_id.to_string(),
        mark_interrupted,
    };
    let resp = too_old(client::send_request(socket, &request).await?);
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

/// An older daemon cannot parse `recover_run`: say so instead of showing the
/// parse error.
fn too_old(resp: Response) -> Response {
    match resp {
        Response::Error {
            code,
            message,
            detail: _,
        } if code == "PARSE_ERROR" && message.contains("recover_run") => Response::Error {
            code: "DAEMON_TOO_OLD".into(),
            message: "the daemon is too old to recover runs; restart it with this \
                          version of pu (`pu daemon stop`, then `pu daemon start`)"
                .into(),
            detail: None,
        },
        other => other,
    }
}

/// The lines `pu recover` prints for each run.
pub(crate) fn format_result(agent_id: &str, runs: &[pu_core::protocol::RecoveredRun]) -> String {
    if runs.is_empty() {
        return format!("{agent_id} has no unknown runs\n");
    }
    let mut out = String::new();
    for run in runs {
        out += &format!("{}  {}  sweep {}", run.run_id, run.lifecycle, run.sweep);
        if let Some(detail) = &run.detail {
            out += &format!(": {detail}");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::protocol::RecoveredRun;

    #[test]
    fn given_an_older_daemons_parse_error_should_say_the_daemon_is_too_old() {
        let old = Response::Error {
            code: "PARSE_ERROR".into(),
            message: "unknown variant `recover_run`, expected one of `health`".into(),
            detail: None,
        };
        let Response::Error {
            code,
            message,
            detail: _,
        } = too_old(old)
        else {
            panic!()
        };
        assert_eq!(code, "DAEMON_TOO_OLD");
        assert!(message.contains("too old"));
        let other = Response::Error {
            code: "STATE_ERROR".into(),
            message: "x".into(),
            detail: None,
        };
        assert!(matches!(too_old(other), Response::Error { code, .. } if code == "STATE_ERROR"));
    }

    #[test]
    fn given_recovered_runs_should_list_each_with_its_sweep() {
        let runs = vec![
            RecoveredRun {
                run_id: "r-1".into(),
                sweep: "confirmed".into(),
                detail: None,
                lifecycle: "interrupted".into(),
            },
            RecoveredRun {
                run_id: "r-2".into(),
                sweep: "uncertain".into(),
                detail: Some("1 of its processes are still running".into()),
                lifecycle: "unknown".into(),
            },
        ];
        assert_eq!(
            format_result("ag-1", &runs),
            "r-1  interrupted  sweep confirmed\n\
             r-2  unknown  sweep uncertain: 1 of its processes are still running\n"
        );
        assert_eq!(format_result("ag-1", &[]), "ag-1 has no unknown runs\n");
    }
}

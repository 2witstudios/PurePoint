use std::path::Path;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};

use crate::client;
use crate::commands::{self, machine_view};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response, ScheduleTriggerPayload};

fn render_schedule_rows(entries: &[serde_json::Value]) {
    if let Ok(schedules) = serde_json::from_value::<Vec<pu_core::protocol::ScheduleInfo>>(
        serde_json::Value::Array(entries.to_vec()),
    ) {
        let _ = output::print_response(&Response::ScheduleList { schedules }, false);
    }
}

pub async fn run_list(socket: &Path, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    if commands::explicit_project().is_none() {
        return machine_view::print_machine_definitions(
            socket,
            "schedules",
            |root| Request::ListSchedules {
                project_root: root.to_owned(),
            },
            |response| match response {
                Response::ScheduleList { schedules } => serde_json::to_value(schedules).ok(),
                _ => None,
            },
            "scope",
            render_schedule_rows,
            "no schedules",
            json,
        )
        .await;
    }
    let project_root = commands::project_root_string()?;
    let resp = client::send_request(socket, &Request::ListSchedules { project_root }).await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_create(
    socket: &Path,
    name: &str,
    recurrence: &str,
    start_at: &str,
    trigger_type: &str,
    trigger_name: Option<&str>,
    trigger_prompt: Option<&str>,
    agent: &str,
    vars: Vec<String>,
    scope: &str,
    root: bool,
    agent_name: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };

    // Validate: --name is required when not --root, and mutually exclusive with --root
    if !root && agent_name.is_none() {
        return Err(CliError::Other(
            "--name is required when not using --root".into(),
        ));
    }
    if root && agent_name.is_some() {
        return Err(CliError::Other(
            "--root and --name are mutually exclusive".into(),
        ));
    }

    let start_at_dt = parse_datetime(start_at)?;

    let trigger = match trigger_type {
        "agent-def" => {
            let n = trigger_name
                .ok_or_else(|| CliError::Other("--trigger-name required for agent-def".into()))?;
            ScheduleTriggerPayload::AgentDef {
                name: n.to_string(),
            }
        }
        "swarm-def" => {
            let n = trigger_name
                .ok_or_else(|| CliError::Other("--trigger-name required for swarm-def".into()))?;
            let var_map = commands::parse_vars(&vars)?;
            ScheduleTriggerPayload::SwarmDef {
                name: n.to_string(),
                vars: var_map,
            }
        }
        "inline-prompt" => {
            let p = trigger_prompt.ok_or_else(|| {
                CliError::Other("--trigger-prompt required for inline-prompt".into())
            })?;
            ScheduleTriggerPayload::InlinePrompt {
                prompt: p.to_string(),
                agent: agent.to_string(),
            }
        }
        other => return Err(CliError::Other(format!("unknown trigger type: {other}"))),
    };

    let resp = client::send_request(
        socket,
        &Request::SaveSchedule {
            project_root,
            name: name.to_string(),
            enabled: true,
            recurrence: recurrence.to_string(),
            start_at: start_at_dt,
            trigger,
            target: String::new(),
            scope: scope.to_string(),
            root,
            agent_name,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_show(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    let resp = client::send_request(
        socket,
        &Request::GetSchedule {
            project_root,
            name: name.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_delete(
    socket: &Path,
    name: &str,
    scope: &str,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::DeleteSchedule {
            project_root,
            name: name.to_string(),
            scope: scope.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_enable(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    // Enable and disable write a local-scope override into the resolved
    // project, so a cwd that no daemon serves must not pick one silently.
    if machine_view::root_is_cwd_fallback() {
        machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let resp = client::send_request(
        socket,
        &Request::EnableSchedule {
            project_root,
            name: name.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_disable(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    // Enable and disable write a local-scope override into the resolved
    // project, so a cwd that no daemon serves must not pick one silently.
    if machine_view::root_is_cwd_fallback() {
        machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let resp = client::send_request(
        socket,
        &Request::DisableSchedule {
            project_root,
            name: name.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

fn parse_datetime(s: &str) -> Result<DateTime<Utc>, CliError> {
    // Try RFC 3339 first (e.g. "2025-06-15T03:00:00Z")
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    // Try naive datetime (e.g. "2025-06-15T08:00:00") — treated as local time
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
        return Local
            .from_local_datetime(&naive)
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .ok_or_else(|| CliError::Other(format!("invalid local time: {s}")));
    }
    // Try date only (e.g. "2025-06-15") — treated as midnight local time
    if let Ok(naive) = NaiveDateTime::parse_from_str(&format!("{s}T00:00:00"), "%Y-%m-%dT%H:%M:%S")
    {
        return Local
            .from_local_datetime(&naive)
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .ok_or_else(|| CliError::Other(format!("invalid local time: {s}")));
    }
    Err(CliError::Other(format!(
        "invalid datetime: {s} (expected RFC 3339 or YYYY-MM-DDTHH:MM:SS)"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};

    #[test]
    fn given_rfc3339_should_parse() {
        let dt = parse_datetime("2025-06-15T03:00:00Z").unwrap();
        assert_eq!(dt.year(), 2025);
        assert_eq!(dt.month(), 6);
        assert_eq!(dt.hour(), 3); // UTC as specified
    }

    #[test]
    fn given_naive_datetime_should_parse_as_local_time() {
        let dt = parse_datetime("2025-06-15T03:00:00").unwrap();
        let local: DateTime<Local> = dt.with_timezone(&Local);
        assert_eq!(local.hour(), 3); // interpreted as local, not UTC
    }

    #[test]
    fn given_date_only_should_parse_as_local_midnight() {
        let dt = parse_datetime("2025-06-15").unwrap();
        let local: DateTime<Local> = dt.with_timezone(&Local);
        assert_eq!(local.day(), 15);
        assert_eq!(local.hour(), 0); // midnight local
    }

    #[test]
    fn given_invalid_should_return_error() {
        assert!(parse_datetime("not-a-date").is_err());
    }
}

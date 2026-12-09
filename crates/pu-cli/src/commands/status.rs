use crate::client;
use crate::commands::project_root_string;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{InventoryKind, ProjectGitIdentity, Request, Response};
use std::path::Path;

pub async fn run(socket: &Path, agent: Option<String>, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    let project_root = if agent.is_some() {
        crate::commands::agent_project_root()
    } else {
        project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::Status {
            project_root: project_root.clone(),
            agent_id: agent,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    if json && matches!(resp, Response::StatusReport { .. }) {
        let identity = project_identity(socket, &project_root).await;
        println!(
            "{}",
            serde_json::to_string_pretty(&status_json(&resp, identity.as_ref())?)?
        );
        return Ok(());
    }
    output::print_response(&resp, json)?;
    Ok(())
}

/// The project's git identity from the daemon's inventory. `None` when it
/// cannot be read; status still prints.
async fn project_identity(socket: &Path, project_root: &str) -> Option<ProjectGitIdentity> {
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: Some(project_root.to_owned()),
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await
    .ok()?;
    match response {
        Response::Inventory(report) => report.projects.into_iter().next().map(|p| p.identity),
        _ => None,
    }
}

/// A status report as JSON with the project's git identity fields
/// (`project_id`, `remote_key`, …) beside `worktrees` and `agents`.
fn status_json(
    response: &Response,
    identity: Option<&ProjectGitIdentity>,
) -> Result<serde_json::Value, CliError> {
    let mut value = serde_json::to_value(response)?;
    if let (Some(object), Some(identity)) = (value.as_object_mut(), identity) {
        if let serde_json::Value::Object(fields) = serde_json::to_value(identity)? {
            object.extend(fields);
        }
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_identity_should_add_its_fields_to_the_status_json() {
        let response = Response::StatusReport {
            worktrees: vec![],
            agents: vec![],
        };
        let identity = ProjectGitIdentity {
            project_id: Some("p-abcdefghijklmnop".into()),
            remote_key: Some("github.com/o/r".into()),
            current_branch: Some("main".into()),
            ..Default::default()
        };
        let json = status_json(&response, Some(&identity)).unwrap();
        assert_eq!(json["type"], "status_report");
        assert_eq!(json["project_id"], "p-abcdefghijklmnop");
        assert_eq!(json["remote_key"], "github.com/o/r");
        assert_eq!(json["current_branch"], "main");
        assert!(json.get("head").is_none());
        assert!(json["worktrees"].is_array());

        let plain = status_json(&response, None).unwrap();
        assert!(plain.get("project_id").is_none());
    }
}

use crate::client;
use crate::commands::project_root_string;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{InventoryKind, ProjectGitIdentity, Request, Response};
use std::path::Path;

pub async fn run(socket: &Path, agent: Option<String>, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    let whole_project = agent.is_none();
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
    if !whole_project {
        output::print_response(&resp, json)?;
        return Ok(());
    }
    // The machine this project is on (C9). The local enrolment record adds its
    // key store, but never to a remote daemon's ID.
    let pu_dir = if crate::machine_target::is_remote() {
        None
    } else {
        socket.parent()
    };
    let identity = crate::machine_identity::query(socket, pu_dir)
        .await
        .unwrap_or_default();
    if json {
        // The project's git identity (C1) and the machine's identity (C9),
        // beside `worktrees` and `agents`.
        let project = match resp {
            Response::StatusReport { .. } => project_identity(socket, &project_root).await,
            _ => None,
        };
        let mut value = status_json(&resp, project.as_ref())?;
        if let Some(object) = value.as_object_mut() {
            identity.add_json_fields(object);
            // MESH-ROOT: this computer's mesh, when it is in one (an older
            // daemon answers PARSE_ERROR and adds nothing).
            if let Some(mesh) = mesh_status(socket).await {
                object.insert("mesh".into(), mesh);
            }
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    output::print_response(&resp, json)?;
    if let Some(line) = identity.describe() {
        println!("Machine {line}");
    }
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
    if let (Some(object), Some(identity)) = (value.as_object_mut(), identity)
        && let serde_json::Value::Object(fields) = serde_json::to_value(identity)?
    {
        object.extend(fields);
    }
    Ok(value)
}

/// `{ mesh_id, admin, policy_version, cert_expires_at }`, if this computer is
/// in a mesh.
async fn mesh_status(socket: &Path) -> Option<serde_json::Value> {
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client::send_request(socket, &Request::MeshStatus),
    )
    .await
    .ok()?
    .ok()?;
    let pu_core::protocol::Response::MeshResult {
        mesh: Some(mesh), ..
    } = reply
    else {
        return None;
    };
    Some(serde_json::json!({
        "mesh_id": mesh.mesh_id,
        "admin": mesh.admin,
        "policy_version": mesh.policy_version,
        "cert_expires_at": mesh.cert_expires_at,
    }))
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

use crate::client;
use crate::commands::project_root_string;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::Request;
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
            project_root,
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
        let mut value = serde_json::to_value(&resp)?;
        if let Some(object) = value.as_object_mut() {
            identity.add_json_fields(object);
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

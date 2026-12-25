use crate::client;
use crate::commands::elsewhere::{self, What};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, SuspendTarget};
use std::path::Path;

/// Suspend one or all agents ("bench" them).
///
/// A managed caller is excluded from bulk suspension.
pub async fn run_bench(
    socket: &Path,
    agent: Option<String>,
    all: bool,
    json: bool,
) -> Result<(), CliError> {
    // This agent's ID means nothing on another machine, where IDs can repeat.
    let self_agent_id = std::env::var("PU_AGENT_ID")
        .ok()
        .filter(|_| !crate::address::is_remote());

    let target = if all {
        self_agent_id.map_or(SuspendTarget::All, SuspendTarget::AllExcept)
    } else if let Some(id) = agent {
        // Self-protection: refuse to bench own agent
        if let Some(ref self_id) = self_agent_id
            && &id == self_id
        {
            return Err(CliError::Other("cannot bench self".into()));
        }
        SuspendTarget::Agent(id)
    } else {
        return Err(CliError::Other(
            "bench target required — use <AGENT_ID> or --all".into(),
        ));
    };

    daemon_ctrl::ensure_daemon(socket).await?;

    let project_root = if matches!(target, SuspendTarget::Agent(_)) {
        crate::commands::agent_project_root()
    } else {
        crate::commands::project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::Suspend {
            project_root: project_root.clone(),
            target,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    if all {
        return elsewhere::print_with(socket, &resp, &project_root, What::Running, json).await;
    }
    output::print_response(&resp, json)
}

/// Resume a previously benched agent, putting it back in play.
pub async fn run_play(socket: &Path, agent_id: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    let project_root = crate::commands::agent_project_root();
    let resp = client::send_request(
        socket,
        &Request::Resume {
            project_root,
            agent_id: agent_id.to_string(),
            // Through the mesh a resume names its operation (MESH-BRIDGE),
            // so a repeat answers from the target's receipt.
            op_id: client::mesh_member().map(|_| format!("o-{}", pu_core::id::session_id())),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

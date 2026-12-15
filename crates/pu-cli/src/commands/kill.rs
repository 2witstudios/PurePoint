use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{KillTarget, Request};
use std::path::Path;

pub async fn run(
    socket: &Path,
    agent: Option<String>,
    worktree: Option<String>,
    all: bool,
    include_root: bool,
    json: bool,
) -> Result<(), CliError> {
    // This agent's ID means nothing on another computer, where IDs can
    // repeat: no self-check and no exclude for a remote kill (review nit).
    let self_agent_id = std::env::var("PU_AGENT_ID")
        .ok()
        .filter(|_| crate::address::routed_member().is_none());

    let target = if all {
        if include_root {
            KillTarget::All
        } else {
            KillTarget::AllWorktrees
        }
    } else if let Some(a) = agent {
        // Self-protection: refuse to kill own agent
        if let Some(ref self_id) = self_agent_id
            && &a == self_id
        {
            return Err(CliError::Other("cannot kill self".into()));
        }
        KillTarget::Agent(a)
    } else if let Some(wt) = worktree {
        KillTarget::Worktree(wt)
    } else {
        return Err(CliError::Other(
            "kill target required — use --agent, --worktree, or --all".into(),
        ));
    };

    // Auto-exclude self from bulk kills
    let exclude = match self_agent_id {
        Some(id) if !matches!(target, KillTarget::Agent(_)) => vec![id],
        _ => vec![],
    };

    daemon_ctrl::ensure_daemon(socket).await?;

    let project_root = match &target {
        KillTarget::Agent(_) => crate::commands::agent_project_root(),
        // On another computer a local path means nothing: the worktree's
        // own project, read there first (ruling 12.8).
        KillTarget::Worktree(id)
            if crate::address::routed_member().is_some()
                && crate::commands::explicit_project().is_none() =>
        {
            remote_worktree_project(socket, id).await?
        }
        _ => crate::commands::project_root_string()?,
    };
    let resp = client::send_request(
        socket,
        &Request::Kill {
            project_root,
            target,
            exclude,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

/// The project of worktree `id` on the computer this call is routed to,
/// from its worktree inventory (a default read).
async fn remote_worktree_project(socket: &Path, id: &str) -> Result<String, CliError> {
    use pu_core::protocol::{InventoryKind, Response};
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: None,
            kind: InventoryKind::Worktrees,
            state: None,
        },
    )
    .await?;
    let Response::Inventory(report) = output::check_response(response, false)? else {
        return Err(CliError::Other(
            "unexpected answer to the worktree inventory".into(),
        ));
    };
    report
        .worktrees
        .into_iter()
        .find(|worktree| worktree.id == id)
        .map(|worktree| worktree.project_root)
        .ok_or_else(|| CliError::DaemonError {
            code: "WORKTREE_NOT_FOUND".into(),
            message: format!(
                "no worktree {id} on {}",
                crate::address::routed_member().map_or("that computer", |(_, name)| name)
            ),
            detail: None,
        })
}

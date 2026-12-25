//! `<machine>:<id>` addresses in the CLI (C28, C30): the grammar and the
//! resolution order are `pu_core::mesh::machine_address`, shared with every
//! client (MESH-ISSUE.31); this is the CLI's side of it: the route this
//! invocation took, its labels, and where the mesh is read from.

pub use pu_core::mesh::machine_address::{
    IdKind, LOCAL, MeshView, Target, check_machine_flag, parse, resolve,
};
use pu_core::mesh::policy::RosterEntry;
use pu_core::mesh::store::MeshSummary;

/// The refusal for a command that does not take an address.
pub fn not_addressable(command: &str) -> String {
    format!("`pu {command}` does not take a machine address")
}

/// The machine this invocation's address resolved to, for labels (C30).
static ROUTED: std::sync::OnceLock<Target> = std::sync::OnceLock::new();

pub fn set_routed(target: Target) {
    let _ = ROUTED.set(target);
}

/// The mesh machine this invocation addresses, if any: `(member_id, name)`.
pub fn routed_member() -> Option<(&'static str, &'static str)> {
    match ROUTED.get()? {
        Target::Mesh { member_id, name } => Some((member_id, name)),
        Target::Local => None,
    }
}

/// Whether this invocation names this machine alone (`--machine local`).
pub fn names_this_machine() -> bool {
    matches!(ROUTED.get(), Some(Target::Local))
}

/// Whether this invocation runs on another machine, where this machine's
/// paths, files and folder mean nothing.
pub fn is_remote() -> bool {
    routed_member().is_some()
}

/// The route a label is made for: `(member_id, name)` of a mesh machine.
type Route<'a> = Option<(&'a str, &'a str)>;

/// `id` as a remote call prints it, `<name>:<id>`, so it can be pasted back
/// as an address (C30); unchanged when the call ran here.
pub fn label(id: &str) -> String {
    label_for(routed_member(), id)
}

fn label_for(route: Route<'_>, id: &str) -> String {
    match route {
        Some((_, name)) => format!("{name}:{id}"),
        None => id.to_string(),
    }
}

/// The header before a remote call's text output (C30).
pub fn header() -> Option<String> {
    routed_member().map(|(member_id, name)| format!("on {name} ({member_id})"))
}

/// Add the `machine` object to a remote call's top-level JSON object
/// (C30). It comes from the route, never from the target's answer, so a
/// target can't label itself as another machine: any `machine` key the
/// target sent is replaced.
pub fn add_machine(value: &mut serde_json::Value) {
    add_machine_for(routed_member(), value);
}

fn add_machine_for(route: Route<'_>, value: &mut serde_json::Value) {
    if let (Some((member_id, name)), Some(object)) = (route, value.as_object_mut()) {
        object.insert(
            "machine".into(),
            serde_json::json!({ "member_id": member_id, "name": name, "local": false }),
        );
    }
}

/// A remote answer with its agent and worktree IDs labelled for text
/// output (C30); `None` when nothing changes.
pub fn label_text(response: &pu_core::protocol::Response) -> Option<pu_core::protocol::Response> {
    label_text_for(routed_member(), response)
}

fn label_text_for(
    route: Route<'_>,
    response: &pu_core::protocol::Response,
) -> Option<pu_core::protocol::Response> {
    use pu_core::protocol::Response;
    route?;
    let label = |id: &str| label_for(route, id);
    let mut response = response.clone();
    match &mut response {
        Response::AgentStatus(report) => report.id = label(&report.id),
        Response::KillResult {
            killed, skipped, ..
        } => {
            for id in killed.iter_mut().chain(skipped.iter_mut()) {
                *id = label(id);
            }
        }
        Response::LogsResult { agent_id, .. } => *agent_id = label(agent_id),
        Response::ReadResult(report) => report.agent_id = label(&report.agent_id),
        Response::SpawnResult {
            agent_id,
            worktree_id,
            ..
        } => {
            *agent_id = label(agent_id);
            if let Some(id) = worktree_id {
                *id = label(id);
            }
        }
        Response::ResumeResult { agent_id, .. } => *agent_id = label(agent_id),
        _ => return None,
    }
    Some(response)
}

/// Whether the daemon behind `socket` keeps a mesh membership: its mesh
/// folder has `root.pem`, the marker a create or join moves into place
/// last. Read from disk so an address outside a mesh never starts the local daemon.
pub fn has_membership(socket: &std::path::Path) -> bool {
    socket.parent().is_some_and(|pu_dir| {
        pu_core::mesh::store::mesh_dir(pu_dir)
            .join("root.pem")
            .exists()
    })
}

/// The mesh as the local daemon reports it (`MeshStatus`): its summary, with
/// this machine's member ID, and the roster, or `None` when it is in no mesh. Only that
/// answer means "no mesh" (ruling 12.4): any other failure is an error, so
/// a hiccup never reads as "no machine is called that".
pub async fn local_mesh(
    socket: &std::path::Path,
) -> Result<Option<(MeshSummary, Vec<RosterEntry>)>, crate::error::CliError> {
    use crate::error::CliError;
    use pu_core::protocol::{Request, Response};
    match crate::client::send_local_request(socket, &Request::MeshStatus).await? {
        Response::MeshResult { mesh: None, .. } => Ok(None),
        Response::MeshResult {
            mesh: Some(mesh),
            policy: Some(policy),
            ..
        } => Ok(Some((mesh, policy.members))),
        Response::Error {
            code,
            message,
            detail,
        } => Err(CliError::DaemonError {
            code,
            message,
            detail,
        }),
        other => Err(CliError::Other(format!(
            "this machine's daemon did not say which mesh it is in: {other:?}"
        ))),
    }
}

#[cfg(test)]
#[path = "address_tests.rs"]
mod tests;

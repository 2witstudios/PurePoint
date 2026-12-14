//! `<machine>:<id>` addresses (C28, MESH-ADDR, Rev 2.6).
//!
//! - **Grammar.** An argument is an address only when it splits at its
//!   first `:` into a non-empty machine and an agent (`ag-…`) or worktree
//!   (`wt-…`) ID. Anything else, a path or a `C:\…` drive letter included,
//!   is not an address and is used as it is.
//! - **Resolution**, in order:
//!   1. this computer: `local` (reserved, never a roster name), or its own
//!      member ID or roster name;
//!   2. a computer in the mesh roster, by member ID or roster name (exact,
//!      no case folding);
//!   3. an SSH machine registered under that name (`pu machine list`),
//!      which then behaves exactly like `--machine <name>`;
//!   4. otherwise `UNKNOWN_MACHINE`, naming where it looked.
//!
//!   A name that is both a roster computer and an SSH machine goes to the
//!   mesh (ruling 2); the caller says so once on stderr ([`Target::note`]).

use pu_core::machines::Machine;
use pu_core::mesh::policy::RosterEntry;
use pu_core::mesh::root::MemberKind;

/// The machine name that always means this computer.
pub use pu_core::mesh::join::RESERVED_MEMBER_NAME as LOCAL;

/// The error code for a machine that resolves nowhere.
pub const UNKNOWN_MACHINE: &str = "UNKNOWN_MACHINE";

/// What an address's ID names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    Agent,
    Worktree,
}

/// A parsed `<machine>:<id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address<'a> {
    pub machine: &'a str,
    pub id: &'a str,
    pub kind: IdKind,
}

/// `arg` as an address, or `None` when it is not one.
pub fn parse(arg: &str) -> Option<Address<'_>> {
    let (machine, id) = arg.split_once(':')?;
    if machine.is_empty() || machine.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (kind, rest) = if let Some(rest) = id.strip_prefix("ag-") {
        (IdKind::Agent, rest)
    } else if let Some(rest) = id.strip_prefix("wt-") {
        (IdKind::Worktree, rest)
    } else {
        return None;
    };
    let id_chars = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if rest.is_empty() || !rest.chars().all(id_chars) {
        return None;
    }
    Some(Address { machine, id, kind })
}

/// This computer's place in the mesh, as `MeshStatus` reports it.
#[derive(Debug, Clone, Copy)]
pub struct MeshView<'a> {
    /// This computer's member ID.
    pub me: &'a str,
    pub roster: &'a [RosterEntry],
}

/// Where an address can lead: the mesh, when this computer is in one, and
/// the registered SSH machines.
#[derive(Debug, Clone, Copy)]
pub struct Places<'a> {
    pub mesh: Option<MeshView<'a>>,
    pub ssh: &'a [Machine],
}

/// The computer an address resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// This computer: the request runs on the local daemon, with no session.
    Local,
    /// A roster computer, reached through the local daemon's router.
    Mesh {
        member_id: String,
        name: String,
        /// An SSH machine has the same name; the mesh won.
        shadows_ssh: bool,
    },
    /// A registered SSH machine: the same as `--machine <name>`.
    Ssh { name: String },
}

impl Target {
    /// The one stderr line a mesh-over-SSH tie gets.
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Mesh {
                member_id,
                name,
                shadows_ssh: true,
            } => Some(format!(
                "note: {name} is both a mesh computer ({member_id}) and an SSH machine; using the mesh \
                 (use --machine {name} for SSH)"
            )),
            _ => None,
        }
    }
}

/// Why an address resolved nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub code: &'static str,
    pub message: String,
}

/// Resolve `machine` (C28's order).
pub fn resolve(machine: &str, places: Places<'_>) -> Result<Target, Unresolved> {
    if machine == LOCAL {
        return Ok(Target::Local);
    }
    let ssh = places.ssh.iter().any(|m| m.name == machine);
    if let Some(mesh) = places.mesh {
        let computers = || {
            mesh.roster
                .iter()
                .filter(|entry| entry.kind == MemberKind::Computer)
        };
        let by_id = computers().find(|entry| entry.id == machine);
        let by_name: Vec<_> = computers().filter(|entry| entry.name == machine).collect();
        let entry = match (by_id, by_name.as_slice()) {
            (Some(entry), _) => Some(entry),
            (None, [entry]) => Some(*entry),
            (None, []) => None,
            (None, _) => {
                return Err(Unresolved {
                    code: UNKNOWN_MACHINE,
                    message: format!(
                        "{machine} names more than one computer in the mesh roster; use its member ID ({})",
                        by_name
                            .iter()
                            .map(|e| e.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        };
        if let Some(entry) = entry {
            if entry.id == mesh.me {
                return Ok(Target::Local);
            }
            return Ok(Target::Mesh {
                member_id: entry.id.clone(),
                name: entry.name.clone(),
                shadows_ssh: ssh,
            });
        }
    }
    if ssh {
        return Ok(Target::Ssh {
            name: machine.to_string(),
        });
    }
    Err(Unresolved {
        code: UNKNOWN_MACHINE,
        message: unknown_message(machine, places),
    })
}

fn unknown_message(machine: &str, places: Places<'_>) -> String {
    let list = |names: Vec<&str>| {
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        }
    };
    let mesh = match places.mesh {
        Some(mesh) => format!(
            "the mesh roster ({})",
            list(
                mesh.roster
                    .iter()
                    .filter(|e| e.kind == MemberKind::Computer)
                    .map(|e| e.name.as_str())
                    .collect()
            )
        ),
        None => "no mesh (this computer is not in one)".to_string(),
    };
    let ssh = list(places.ssh.iter().map(|m| m.name.as_str()).collect());
    format!(
        "no computer is called {machine:?}: looked in {mesh} and the SSH machines ({ssh}); `{LOCAL}` means this computer"
    )
}

/// `--machine <flag>` beside an address is allowed only when both name the
/// same computer. `--machine` is always SSH, so the address then means that
/// SSH machine too.
pub fn check_machine_flag(flag: &str, address: &Address<'_>) -> Result<(), String> {
    if flag == address.machine {
        Ok(())
    } else {
        Err(format!(
            "--machine {flag} and the address {}:{} name different computers; use one of them",
            address.machine, address.id
        ))
    }
}

/// The refusal for a command that does not take an address.
pub fn not_addressable(command: &str) -> String {
    format!("`pu {command}` does not take a machine address")
}

/// The computer this invocation's address resolved to, for labels (C30).
static ROUTED: std::sync::OnceLock<Target> = std::sync::OnceLock::new();

pub fn set_routed(target: Target) {
    let _ = ROUTED.set(target);
}

/// The mesh computer this invocation addresses, if any: `(member_id, name)`.
pub fn routed_member() -> Option<(&'static str, &'static str)> {
    match ROUTED.get()? {
        Target::Mesh {
            member_id, name, ..
        } => Some((member_id, name)),
        _ => None,
    }
}

/// The route a label is made for: `(member_id, name)` of a mesh computer.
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
/// target can't label itself as another computer: any `machine` key the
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
        _ => return None,
    }
    Some(response)
}

/// Whether the daemon behind `socket` keeps a mesh membership: its mesh
/// folder has `root.pem`, the marker a create or join moves into place
/// last. Read from disk so an SSH address never starts the local daemon.
pub fn has_membership(socket: &std::path::Path) -> bool {
    socket.parent().is_some_and(|pu_dir| {
        pu_core::mesh::store::mesh_dir(pu_dir)
            .join("root.pem")
            .exists()
    })
}

/// The mesh as the local daemon reports it (`MeshStatus`): this computer's
/// member ID and the roster, or `None` when it is in no mesh. Only that
/// answer means "no mesh" (ruling 12.4): any other failure is an error, so
/// a mesh name never falls back to SSH because the daemon hiccupped.
pub async fn local_mesh(
    socket: &std::path::Path,
) -> Result<Option<(String, Vec<RosterEntry>)>, crate::error::CliError> {
    use crate::error::CliError;
    use pu_core::protocol::{Request, Response};
    match crate::client::send_local_request(socket, &Request::MeshStatus).await? {
        Response::MeshResult { mesh: None, .. } => Ok(None),
        Response::MeshResult {
            mesh: Some(mesh),
            policy: Some(policy),
            ..
        } => Ok(Some((mesh.member_id, policy.members))),
        Response::Error { code, message } => Err(CliError::DaemonError { code, message }),
        other => Err(CliError::Other(format!(
            "this computer's daemon did not say which mesh it is in: {other:?}"
        ))),
    }
}

#[cfg(test)]
#[path = "address_tests.rs"]
mod tests;

//! `<machine>:<id>` addresses (C28, MESH-ADDR, Rev 2.6): the grammar and
//! the resolution order, in one place for the CLI and every client
//! (MESH-ISSUE.31). The cases live in
//! `docs/reference/fixtures/machine-address/addresses.json`, which the
//! client suites load too.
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
//!   3. an SSH machine registered under that name, in any case (`pu
//!      machine list`)
//!      (MESH-SSH, D-H5, R14): one marked trusted is reached by its raw
//!      forward; one enrolled into the mesh is the roster computer it was
//!      enrolled as; any other is `NOT_ENROLLED`, saying how to enrol it;
//!   4. otherwise `UNKNOWN_MACHINE`, naming where it looked.
//!
//!   A name that is both a roster computer and an SSH machine goes to the
//!   mesh (ruling 2); when the SSH machine is another computer, the caller
//!   says so once on stderr ([`Target::note`]).
//!
//! `--machine <name>` resolves the same way.

use crate::machines::Machine;
use crate::mesh::policy::RosterEntry;
use crate::mesh::root::MemberKind;

/// The machine name that always means this computer.
pub use crate::mesh::join::RESERVED_MEMBER_NAME as LOCAL;

/// The error code for a machine that resolves nowhere.
pub const UNKNOWN_MACHINE: &str = "UNKNOWN_MACHINE";

/// The error code for an SSH machine that is neither in the mesh nor
/// trusted (MESH-SSH).
pub const NOT_ENROLLED: &str = "NOT_ENROLLED";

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
        /// An SSH machine that is another computer has the same name; the
        /// mesh won.
        shadows_ssh: bool,
    },
    /// A registered SSH machine marked trusted: its raw forward.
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
                "note: {name} is both a mesh computer ({member_id}) and an SSH machine that is \
                 another computer; using the mesh computer"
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
    // SSH machine names match as the registry keeps them: case-insensitive.
    let ssh = places
        .ssh
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(machine));
    if let Some(mesh) = places.mesh {
        let by_id = computers(mesh).find(|entry| entry.id == machine);
        let by_name: Vec<_> = computers(mesh)
            .filter(|entry| entry.name == machine)
            .collect();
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
            // The same computer under both names is one computer (R14).
            let shadows_ssh = ssh.is_some_and(|m| m.member_id.as_deref() != Some(&entry.id));
            return Ok(member(mesh, entry, shadows_ssh));
        }
    }
    match ssh {
        Some(machine) => ssh_target(machine, places.mesh),
        None => Err(Unresolved {
            code: UNKNOWN_MACHINE,
            message: unknown_message(machine, places),
        }),
    }
}

fn computers<'a>(mesh: MeshView<'a>) -> impl Iterator<Item = &'a RosterEntry> {
    mesh.roster
        .iter()
        .filter(|entry| entry.kind == MemberKind::Computer)
}

fn member(mesh: MeshView<'_>, entry: &RosterEntry, shadows_ssh: bool) -> Target {
    if entry.id == mesh.me {
        return Target::Local;
    }
    Target::Mesh {
        member_id: entry.id.clone(),
        name: entry.name.clone(),
        shadows_ssh,
    }
}

/// An SSH machine (MESH-SSH): trusted, its raw forward; enrolled, the
/// roster computer it is; otherwise not reachable until it is one of them.
fn ssh_target(machine: &Machine, mesh: Option<MeshView<'_>>) -> Result<Target, Unresolved> {
    let name = &machine.name;
    if machine.trusted {
        return Ok(Target::Ssh { name: name.clone() });
    }
    let choices = format!(
        "enrol it with `pu mesh join --ssh {name}` (its requests then run under the mesh policy), \
         or turn on trusted SSH with `pu machine trust {name}` (a raw forward with full authority)"
    );
    let Some(member_id) = &machine.member_id else {
        return Err(Unresolved {
            code: NOT_ENROLLED,
            message: format!("SSH machine {name} is not in the mesh: {choices}"),
        });
    };
    if let Some(mesh) = mesh
        && let Some(entry) = computers(mesh).find(|entry| &entry.id == member_id)
    {
        return Ok(member(mesh, entry, false));
    }
    Err(Unresolved {
        code: NOT_ENROLLED,
        message: format!(
            "SSH machine {name} was enrolled as {member_id}, which is not in this computer's mesh roster: {choices}"
        ),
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
/// same computer; the flag resolves as the address does.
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

#[cfg(test)]
#[path = "machine_address_tests.rs"]
mod tests;

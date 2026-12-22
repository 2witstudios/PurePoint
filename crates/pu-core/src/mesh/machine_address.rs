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
//!   3. otherwise `UNKNOWN_MACHINE`, naming where it looked.
//!
//! `--machine <name>` resolves the same way.

use crate::mesh::policy::RosterEntry;
use crate::mesh::root::MemberKind;

/// The machine name that always means this computer.
pub use crate::mesh::join::RESERVED_MEMBER_NAME as LOCAL;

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

/// The computer an address resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// This computer: the request runs on the local daemon, with no session.
    Local,
    /// A roster computer, reached through the local daemon's router.
    Mesh { member_id: String, name: String },
}

/// Why an address resolved nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub code: &'static str,
    pub message: String,
}

/// Resolve `machine` (C28's order) in `mesh`, `None` when this computer is
/// in none.
pub fn resolve(machine: &str, mesh: Option<MeshView<'_>>) -> Result<Target, Unresolved> {
    if machine == LOCAL {
        return Ok(Target::Local);
    }
    if let Some(mesh) = mesh {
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
                        "{machine} names more than one machine in the mesh roster; use its member ID ({})",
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
            });
        }
    }
    Err(Unresolved {
        code: UNKNOWN_MACHINE,
        message: unknown_message(machine, mesh),
    })
}

fn computers<'a>(mesh: MeshView<'a>) -> impl Iterator<Item = &'a RosterEntry> {
    mesh.roster
        .iter()
        .filter(|entry| entry.kind == MemberKind::Computer)
}

fn unknown_message(machine: &str, mesh: Option<MeshView<'_>>) -> String {
    let looked = match mesh {
        Some(mesh) => format!(
            "the mesh roster ({})",
            computers(mesh)
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => "no mesh (this machine is not in one)".to_string(),
    };
    format!("no machine is called {machine:?}: looked in {looked}; `{LOCAL}` means this machine")
}

/// `--machine <flag>` beside an address is allowed only when both name the
/// same computer; the flag resolves as the address does.
pub fn check_machine_flag(flag: &str, address: &Address<'_>) -> Result<(), String> {
    if flag == address.machine {
        Ok(())
    } else {
        Err(format!(
            "--machine {flag} and the address {}:{} name different machines; use one of them",
            address.machine, address.id
        ))
    }
}

#[cfg(test)]
#[path = "machine_address_tests.rs"]
mod tests;

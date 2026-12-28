//! Whom an agent let into the mesh for a person who chose never to be asked
//! (HAND-5.12). What is let in stays after they are asked again, so it is
//! kept here until it is out, and Machines & devices shows it.

use std::sync::{Mutex, PoisonError};

use pu_core::mesh::policy::Policy;
use pu_core::mesh::root::MeshError;
use pu_core::mesh::store::ByAgent;
use pu_core::private_fs::write_private_file;
use pu_core::protocol::{LetIn, LetInAs};
use serde::{Deserialize, Serialize};

use super::Engine;
use super::mesh::Refusal;
use crate::principal::Principal;

/// In the mesh's folder. It stays there when this computer leaves: whom an
/// agent let in may still be in when it comes back.
const FILE: &str = "let-in.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Note {
    /// The mesh they are in.
    mesh: String,
    #[serde(flatten)]
    let_in: LetIn,
}

impl Note {
    fn is_of(&self, mesh: &str, member: &str, how: LetInAs) -> bool {
        self.mesh == mesh && self.let_in.member == member && self.let_in.how == how
    }

    fn holds(&self, policy: &Policy) -> bool {
        is_in(policy, &self.let_in.member, self.let_in.how)
    }
}

fn is_in(policy: &Policy, member: &str, how: LetInAs) -> bool {
    let entry = policy.member(member);
    entry.is_some_and(|entry| entry.admin || how != LetInAs::Admin)
}

/// One change of the file at a time.
#[derive(Debug, Default)]
pub(super) struct Notes(Mutex<()>);

#[cfg(test)]
#[path = "let_in_tests.rs"]
mod tests;

/// The agent that asks as `principal`, if one does.
pub(super) fn by_agent(principal: &Principal) -> Option<ByAgent> {
    let agent = principal.agent()?;
    Some(ByAgent {
        agent: agent.agent_id.clone(),
        agent_name: super::agent_name(&agent.agent_id, &agent.project_root),
    })
}

impl Engine {
    /// `sign` what lets `member` in, `by` an agent or else the person. The
    /// caller holds the edit lock. That an agent did it is written before.
    pub(super) fn letting_in<T>(
        &self,
        by: Option<&ByAgent>,
        member: &str,
        how: LetInAs,
        sign: impl FnOnce() -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        // The person may have turned it off since it was asked for.
        if by.is_some() && !self.own_tools().never_asks() {
            return Err(Box::new(crate::roles::not_theirs_to_let_in()));
        }
        let policy = || self.mesh_store_if_any()?.policy().ok().flatten();
        let Some(mesh) = policy().map(|policy| policy.mesh_id) else {
            return match by {
                None => sign(),
                // It couldn't be noted for any mesh.
                Some(_) => Err(super::mesh_devices::mesh_refusal(
                    "this machine has no mesh policy that it can read, so an agent lets nobody in",
                )),
            };
        };
        self.noted(by, &mesh, member, how, sign, || {
            policy().is_some_and(|policy| is_in(&policy, member, how))
        })
        .inspect(|_| {
            // Not one that is in already and becomes an admin: an agent may
            // have let it in.
            if by.is_none()
                && how == LetInAs::Member
                && let Some(policy) = policy()
            {
                self.let_in_by_the_person(&policy, member);
            }
        })
        .map_err(|error| match error {
            Unsigned::Refused(refusal) => refusal,
            Unsigned::NotNoted(error) => {
                tracing::error!(%error, "could not note whom an agent lets in");
                Box::new(pu_core::protocol::Response::error("IO_ERROR", NOT_NOTED))
            }
        })
    }

    /// `join` the mesh `mesh` as `me`, which `by` an agent or else the person
    /// was asked for.
    pub(super) fn joining_by<T>(
        &self,
        by: Option<&ByAgent>,
        mesh: &str,
        me: &str,
        join: impl FnOnce() -> Result<T, MeshError>,
    ) -> Result<T, MeshError> {
        let is_in = || {
            let store = self.mesh_store_if_any();
            store.is_some_and(|store| matches!(store.pinned_root(), Ok(Some(_))))
        };
        self.noted(by, mesh, me, LetInAs::Here, join, is_in)
            .map_err(|error| match error {
                Unsigned::Refused(error) => error,
                Unsigned::NotNoted(error) => {
                    tracing::error!(%error, "could not note that an agent joined");
                    MeshError::Key(NOT_NOTED.into())
                }
            })
    }

    fn noted<T, E>(
        &self,
        by: Option<&ByAgent>,
        mesh: &str,
        member: &str,
        how: LetInAs,
        sign: impl FnOnce() -> Result<T, E>,
        is_in: impl Fn() -> bool,
    ) -> Result<T, Unsigned<E>> {
        let forget = |notes: &mut Vec<Note>| notes.retain(|note| !note.is_of(mesh, member, how));
        let Some(by) = by else {
            let signed = sign().map_err(Unsigned::Refused)?;
            // Now they are in by the person.
            if let Err(error) = self.change_notes(forget) {
                tracing::warn!(%error, "could not note that the person let somebody in");
            }
            return Ok(signed);
        };
        let was_in = is_in();
        let mut before = Vec::new();
        self.change_notes(|notes| {
            before.clone_from(notes);
            forget(notes);
            notes.push(Note {
                mesh: mesh.to_owned(),
                let_in: LetIn {
                    member: member.to_owned(),
                    how,
                    agent: by.agent.clone(),
                    agent_name: by.agent_name.clone(),
                    at: chrono::Utc::now().timestamp(),
                },
            });
        })
        .map_err(Unsigned::NotNoted)?;
        sign().map_err(|refused| {
            // A failure can come after it was signed: then the note stays.
            if (was_in || !is_in())
                && let Err(error) = self.change_notes(|notes| *notes = before)
            {
                tracing::warn!(%error, "could not take a note back");
            }
            Unsigned::Refused(refused)
        })
    }

    /// Whom agents of this computer let in, of those that are in.
    pub(super) fn whom_agents_let_in(&self) -> Vec<LetIn> {
        let mut shown = Vec::new();
        // While somebody is let in, their note is there before they are: no
        // note is dropped then, nor by a policy read before.
        let edit = self.mesh_edits.try_lock();
        let store = self.mesh_store_if_any();
        let Some(policy) = store.and_then(|store| store.policy().ok().flatten()) else {
            return shown;
        };
        let read = self.change_notes(|notes| {
            let holds = |note: &Note| note.mesh == policy.mesh_id && note.holds(&policy);
            shown.extend(
                notes
                    .iter()
                    .filter(|note| holds(note))
                    .map(|note| note.let_in.clone()),
            );
            if edit.is_ok() {
                notes.retain(|note| note.mesh != policy.mesh_id || holds(note));
            }
        });
        if let Err(error) = read {
            tracing::error!(%error, "could not read whom agents let in");
        }
        shown
    }

    /// Which members of `policy` are in, or an admin, by an agent of this
    /// computer.
    pub(super) fn members_by_agents(&self, policy: &Policy) -> std::io::Result<Vec<String>> {
        let mut by_agents = Vec::new();
        self.change_notes(|notes| {
            let theirs = notes
                .iter()
                .filter(|it| it.mesh == policy.mesh_id && it.holds(policy));
            by_agents.extend(theirs.map(|note| note.let_in.member.clone()));
        })?;
        Ok(by_agents)
    }

    fn change_notes(&self, change: impl FnOnce(&mut Vec<Note>)) -> std::io::Result<()> {
        let Some(store) = self.mesh_store_if_any() else {
            return Ok(());
        };
        let file = store.dir().join(FILE);
        let _one = self
            .let_in_notes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before: Vec<Note> = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut notes = before.clone();
        change(&mut notes);
        if notes == before {
            return Ok(());
        }
        write_private_file(&file, &serde_json::to_vec_pretty(&notes)?)
    }
}

const NOT_NOTED: &str = "nobody was let in: PurePoint couldn't write down that an agent did it, and the person has to be able to see that";

enum Unsigned<E> {
    Refused(E),
    NotNoted(std::io::Error),
}

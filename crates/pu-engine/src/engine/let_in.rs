//! Whom an agent let into the mesh for a person who chose never to be asked
//! (HAND-5.12). What is let in stays after they are asked again, so it is
//! kept here until it is out, and Machines & devices shows it.

use std::sync::{Mutex, PoisonError};

use pu_core::mesh::policy::Policy;
use pu_core::private_fs::write_private_file;
use pu_core::protocol::{LetIn, LetInAs, Request, Response};
use serde::{Deserialize, Serialize};

use super::Engine;
use crate::principal::{AgentCaller, Principal};

/// In the mesh's own folder, so it goes where the mesh goes.
const FILE: &str = "let-in.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Note {
    #[serde(flatten)]
    let_in: LetIn,
    /// It went through. Until then nobody may be in yet.
    #[serde(default)]
    done: bool,
}

/// One change of the file at a time.
#[derive(Debug, Default)]
pub(super) struct Notes(Mutex<()>);

#[cfg(test)]
#[path = "let_in_tests.rs"]
mod tests;

impl Engine {
    /// Carry out `request`, which lets somebody into the mesh, takes this
    /// computer into one, or out of it.
    pub(super) async fn let_in(&self, principal: &Principal, request: Request) -> Response {
        let lets_in = self.whom(&request);
        let agent = principal.agent();
        if let Some(agent) = agent
            && !lets_in.is_empty()
            && let Err(error) = self.note(agent, &lets_in)
        {
            tracing::error!(%error, "could not note whom an agent lets in");
            return Response::error(
                "IO_ERROR",
                "nobody was let in: PurePoint couldn't write down that an agent did it, and the person has to be able to see that",
            );
        }
        let leaves = matches!(
            request,
            Request::MeshLeave { .. } | Request::MeshCreate { .. }
        );
        let response = match request {
            Request::MeshJoin { code } => self.mesh_join(code).await,
            request @ Request::MeshAddAdmin { .. } => {
                self.handle_mesh_role(principal, request).await
            }
            request @ Request::MeshApprove { .. } => {
                self.handle_mesh_devices(principal, request).await
            }
            request => self.handle_mesh(request).await,
        };
        let failed = matches!(response, Response::Error { .. });
        let kept = self.change_notes(|notes| match (agent, failed) {
            _ if leaves => {
                if !failed {
                    notes.clear();
                }
            }
            (Some(_), false) => {
                for note in notes.iter_mut().filter(|note| is_of(note, &lets_in)) {
                    note.done = true;
                }
            }
            // It never went in: what an earlier one did stays.
            (Some(_), true) => notes.retain(|note| note.done || !is_of(note, &lets_in)),
            // Now they are in by the person.
            (None, false) => notes.retain(|note| !is_of(note, &lets_in)),
            (None, true) => {}
        });
        if let Err(error) = kept {
            tracing::warn!(%error, "could not note whom an agent let in");
        }
        response
    }

    /// Whom `request` lets in, and as what.
    fn whom(&self, request: &Request) -> Vec<(String, LetInAs)> {
        match request {
            // Its ID can be another by the time it is in.
            Request::MeshJoin { .. } => vec![(String::new(), LetInAs::Here)],
            Request::MeshApprove { member, admin, .. } => {
                let mut lets_in = vec![(member.clone(), LetInAs::Member)];
                lets_in.extend(admin.then(|| (member.clone(), LetInAs::Admin)));
                lets_in
            }
            Request::MeshAddAdmin { member, .. } => {
                let policy = self.mesh_policy();
                let entry = policy.and_then(|policy| {
                    let entry = policy.resolve_member(member, "name").ok()?;
                    // Nothing changes for one that is an admin.
                    (!entry.admin).then(|| entry.id.clone())
                });
                entry.map(|id| (id, LetInAs::Admin)).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    fn note(&self, agent: &AgentCaller, lets_in: &[(String, LetInAs)]) -> std::io::Result<()> {
        let name = super::push::agent_name(&agent.agent_id, &agent.project_root);
        let at = chrono::Utc::now().timestamp();
        self.change_notes(|notes| {
            for (member, how) in lets_in {
                let it = (member.clone(), *how);
                if notes
                    .iter()
                    .any(|note| is_of(note, std::slice::from_ref(&it)))
                {
                    continue;
                }
                notes.push(Note {
                    let_in: LetIn {
                        member: it.0,
                        how: it.1,
                        agent: agent.agent_id.clone(),
                        agent_name: name.clone(),
                        at,
                    },
                    done: false,
                });
            }
        })
    }

    /// Whom agents let in, of those that are in by `policy`, for the member
    /// `me`. Whoever is out again is forgotten.
    pub(super) fn whom_agents_let_in(&self, policy: Option<&Policy>, me: &str) -> Vec<LetIn> {
        let is_in = |note: &Note| {
            let id = match note.let_in.how {
                LetInAs::Here => me,
                _ => &note.let_in.member,
            };
            let entry = policy.and_then(|policy| policy.member(id));
            entry.is_some_and(|entry| entry.admin || note.let_in.how != LetInAs::Admin)
        };
        let mut shown = Vec::new();
        let kept = self.change_notes(|notes| {
            // This computer can wait for an admin before it is in.
            notes.retain(|note| !note.done || note.let_in.how == LetInAs::Here || is_in(note));
            shown.extend(notes.iter().filter(|note| is_in(note)).map(|note| {
                let mut let_in = note.let_in.clone();
                if let_in.how == LetInAs::Here {
                    me.clone_into(&mut let_in.member);
                }
                let_in
            }));
        });
        if let Err(error) = kept {
            tracing::warn!(%error, "could not read whom agents let in");
        }
        shown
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

fn is_of(note: &Note, lets_in: &[(String, LetInAs)]) -> bool {
    lets_in
        .iter()
        .any(|(member, how)| *member == note.let_in.member && *how == note.let_in.how)
}

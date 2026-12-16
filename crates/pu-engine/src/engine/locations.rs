//! Where a project's new worktrees can go (MESH-PLACE): this computer and
//! each computer in the mesh, for the location picker and `pu projects
//! location`. Locations are keyed `local` or by member ID, never by a
//! computer being a long-lived machine of the owner's (§3.8): a location is
//! anywhere a daemon in the mesh can run worktrees.
//!
//! The default location is kept per project ID on this computer
//! (`<state dir>/locations.json`) until a hub keeps it (MESH-PROJ.6).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{
    InventoryKind, LOCAL_LOCATION, LocationOption, ProjectLocationsReport, Request, Response,
};

use super::Engine;
use crate::engine_state::codes;

/// How many computers are asked at once (C31 ruling 4).
const MAX_PROBES: usize = 8;

/// How long each computer gets to list its projects: the C31 default.
const ASK_DEADLINE: Duration = Duration::from_secs(3);

/// The C31 state a failed call to a computer shows as.
fn state_of(code: &str) -> &'static str {
    match code {
        codes::PEER_UNREACHABLE => "unreachable",
        crate::principal::NOT_GRANTED => "not_granted",
        codes::REVOKED => "revoked",
        codes::PEER_IDENTITY => "identity",
        codes::PEER_VERSION | "PARSE_ERROR" => "version",
        codes::CERT_EXPIRED => "expired",
        _ => "error",
    }
}

impl Engine {
    fn locations_path(&self) -> Option<PathBuf> {
        self.engine_state()
            .map(|state| state.path().with_file_name("locations.json"))
    }

    fn read_default_locations(&self) -> BTreeMap<String, String> {
        self.locations_path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write_default_location(&self, project_id: &str, key: &str) -> Result<(), Box<Response>> {
        let Some(path) = self.locations_path() else {
            return Err(Box::new(Self::inventory_error(
                "STATE_ERROR",
                "this daemon keeps no state to remember a location in".into(),
            )));
        };
        // One read-modify-write at a time, so two choices made at once
        // both land.
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writing = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut all = self.read_default_locations();
        if key == LOCAL_LOCATION {
            all.remove(project_id);
        } else {
            all.insert(project_id.to_owned(), key.to_owned());
        }
        let bytes = serde_json::to_vec_pretty(&all).unwrap_or_default();
        pu_core::private_fs::write_private_file(&path, &bytes).map_err(|error| {
            Box::new(Self::inventory_error(
                "STATE_ERROR",
                format!("could not save the location: {error}"),
            ))
        })
    }

    /// `local`, or the member ID `location` names (an ID or roster name)
    /// when it is another computer in the roster.
    fn location_key(&self, location: &str) -> Result<String, Box<Response>> {
        if location == LOCAL_LOCATION {
            return Ok(LOCAL_LOCATION.into());
        }
        let member = self.resolve_member(location)?;
        let me = self
            .mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id);
        if me.as_deref() == Some(member.as_str()) {
            return Ok(LOCAL_LOCATION.into());
        }
        let computer = self
            .mesh_policy()
            .and_then(|policy| {
                policy
                    .member(&member)
                    .map(|entry| entry.kind == MemberKind::Computer)
            })
            .unwrap_or(false);
        if !computer {
            return Err(Box::new(Self::inventory_error(
                "INVALID_ARGUMENT",
                format!("{location} is a device, not a computer: it runs no worktrees"),
            )));
        }
        Ok(member)
    }

    /// `ProjectLocations` (MESH-PLACE).
    pub(super) async fn handle_project_locations(
        &self,
        project_root: &str,
        set_default: Option<String>,
    ) -> Response {
        let project_id = self.git_identity(project_root).await.project_id;
        if let Some(location) = set_default {
            let Some(id) = project_id.as_deref() else {
                return Self::inventory_error(
                    "INVALID_ARGUMENT",
                    "this project has no ID (no git remote), so it has only this computer".into(),
                );
            };
            let key = match self.location_key(&location) {
                Ok(key) => key,
                Err(error) => return *error,
            };
            if let Err(error) = self.write_default_location(id, &key) {
                return *error;
            }
        }
        let mut locations = vec![LocationOption {
            key: LOCAL_LOCATION.into(),
            name: LOCAL_LOCATION.into(),
            state: "self".into(),
            checkout: Some(project_root.to_owned()),
            can_spawn: true,
            tcc_protected: pu_core::protocol::tcc_protected_here(project_root),
        }];
        if let Some(id) = project_id.as_deref() {
            locations.extend(self.mesh_locations(id).await);
        }
        // A remembered computer that has left the roster is no default.
        let default_location = project_id
            .as_deref()
            .and_then(|id| self.read_default_locations().remove(id))
            .filter(|key| locations.iter().any(|option| &option.key == key))
            .unwrap_or_else(|| LOCAL_LOCATION.into());
        Response::ProjectLocations(ProjectLocationsReport {
            project_root: project_root.to_owned(),
            project_id,
            default_location,
            locations,
        })
    }

    /// Every other computer in the roster, asked in parallel for its
    /// checkout of `project_id` (each within [`ASK_DEADLINE`]).
    async fn mesh_locations(&self, project_id: &str) -> Vec<LocationOption> {
        let (Some(policy), Ok(identity), Some(engine)) =
            (self.mesh_policy(), self.mesh_identity(), self.mesh_arc())
        else {
            return Vec::new();
        };
        let me = identity.me.member_id;
        let computers: Vec<_> = policy
            .members
            .iter()
            .filter(|entry| entry.kind == MemberKind::Computer && entry.id != me)
            .filter(|entry| !policy.is_revoked(&entry.id, &entry.cert_serial))
            .map(|entry| {
                let can_spawn = self.may_spawn_at(&entry.id, project_id);
                (entry.id.clone(), entry.name.clone(), can_spawn)
            })
            .collect();
        let project_id = project_id.to_owned();
        let asks: Vec<_> = computers
            .into_iter()
            .enumerate()
            .map(|(order, (id, name, can_spawn))| {
                let engine = engine.clone();
                let project_id = project_id.clone();
                async move {
                    let ask = Request::Inventory {
                        project_root: None,
                        kind: InventoryKind::Projects,
                        state: None,
                    };
                    let answer = tokio::time::timeout(
                        ASK_DEADLINE,
                        crate::mesh::enroll::call(&engine, &id, &ask),
                    )
                    .await;
                    let (state, checkout) = match answer {
                        Err(_) => ("timeout", None),
                        Ok(Err(error)) => (state_of(&error.code), None),
                        Ok(Ok(Response::Inventory(report))) => (
                            "ok",
                            report
                                .projects
                                .into_iter()
                                .find(|project| {
                                    project.identity.project_id.as_deref()
                                        == Some(project_id.as_str())
                                })
                                .map(|project| (project.project_root, project.tcc_protected)),
                        ),
                        Ok(Ok(Response::Error { code, .. })) => (state_of(&code), None),
                        Ok(Ok(_)) => ("error", None),
                    };
                    let option = LocationOption {
                        key: id,
                        name,
                        state: state.into(),
                        // That computer knows its OS and home folder.
                        tcc_protected: checkout.as_ref().is_some_and(|(_, tcc)| *tcc),
                        checkout: checkout.map(|(root, _)| root),
                        can_spawn,
                    };
                    (order, option)
                }
            })
            .collect();
        // At most 8 computers asked at once (C31 ruling 4), each answer
        // taken as it comes, then listed in roster order.
        let mut answers: Vec<(usize, LocationOption)> = futures_util::stream::iter(asks)
            .buffer_unordered(MAX_PROBES)
            .collect()
            .await;
        answers.sort_by_key(|(order, _)| *order);
        answers.into_iter().map(|(_, option)| option).collect()
    }

    /// Whether the signed policy grants this computer `spawn` on `member`
    /// for `project_id` (a hint, C43: the target decides).
    fn may_spawn_at(&self, member: &str, project_id: &str) -> bool {
        match self.mesh_effective_grants(member) {
            Response::MeshEffectiveGrantsResult { all, ops, .. } => {
                all || ops.iter().any(|op| {
                    op.op == "spawn"
                        && op
                            .projects
                            .as_ref()
                            .is_none_or(|projects| projects.iter().any(|p| p == project_id))
                })
            }
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "locations_tests.rs"]
mod tests;

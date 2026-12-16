//! Where a project's new worktrees can go (MESH-PLACE): this computer and
//! each computer in the mesh, for the location picker and `pu projects
//! location`. Locations are keyed `local` or by member ID, never by a
//! computer being a long-lived machine of the owner's (§3.8): a location is
//! anywhere a daemon in the mesh can run worktrees.
//!
//! The default is the project's `last_location` in the hub-kept project
//! settings (MESH-PROJ.6): this computer's member ID is `local` here, and
//! a location that is no longer one of the project's is no default.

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

/// The picker's key for the stored `last_location`: this computer's member
/// ID is `local`; a computer that has left the roster, or a location only
/// some other client knows (an SSH computer), is no default here.
fn default_location(
    stored: Option<String>,
    me: Option<&str>,
    locations: &[LocationOption],
) -> String {
    let Some(stored) = stored else {
        return LOCAL_LOCATION.into();
    };
    if me.is_some_and(|me| me.eq_ignore_ascii_case(&stored)) {
        return LOCAL_LOCATION.into();
    }
    locations
        .iter()
        .find(|option| option.key.eq_ignore_ascii_case(&stored))
        .map_or_else(|| LOCAL_LOCATION.into(), |option| option.key.clone())
}

impl Engine {
    /// `ProjectLocations` (MESH-PLACE).
    pub(super) async fn handle_project_locations(&self, project_root: &str) -> Response {
        let project_id = self.git_identity(project_root).await.project_id;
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
        let stored = project_id.as_deref().and_then(|id| {
            self.project_settings()
                .projects
                .get(id)
                .and_then(|entry| entry.last_location.clone())
        });
        let me = self
            .mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id);
        let default_location = default_location(stored, me.as_deref(), &locations);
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

//! Hub-side project settings (MESH-PROJ.6, D-H8, D-H13).
//!
//! Decisions (hub-project-tree lane, greenfield per the owner, 2026-12-15):
//! - One document per mesh (`pu_core::protocol::ProjectSettings`): the
//!   project order and each project's last location. The hub keeps it when
//!   the signed policy names one; every other computer caches the hub's in
//!   `~/.pu/project-settings.json` and serves it to its clients over
//!   `SubscribeMesh`. Outside a mesh, or in a mesh with no hub, each
//!   computer keeps its own.
//! - A client's change goes to its own daemon (`ProjectSettingsUpdate`),
//!   which forwards it to the hub (`MeshProjectSettingsUpdate`) and caches
//!   the answer. A hub that can't be reached refuses the change: nothing is
//!   kept locally to merge later.
//! - The hub pushes every change to each roster computer
//!   (`MeshProjectSettingsPush`); a computer also reads the hub's document
//!   (`MeshProjectSettingsGet`) when its mesh state changes and on the
//!   5-minute upkeep, so one that was away catches up.
//! - No migration: a computer that starts following a hub takes the hub's
//!   document as it is (`ProjectSettings::takes`).
//! - Repository-tracked configuration (`.pu/` schedules, templates, agents)
//!   stays in the repository (plan §3.8).

use std::path::PathBuf;
use std::sync::Arc;

use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{ProjectSettings, ProjectSettingsChange, Request, Response};

use super::Engine;
use crate::mesh::enroll;
use crate::principal::Principal;

const FILE: &str = "project-settings.json";

fn refused(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

impl Engine {
    fn project_settings_path(&self) -> Option<PathBuf> {
        Some(self.mesh_store_if_any()?.dir().parent()?.join(FILE))
    }

    /// The document this computer serves, read from disk the first time.
    /// An unreadable file is an empty document.
    pub(crate) fn project_settings(&self) -> ProjectSettings {
        let mut held = self
            .project_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(settings) = held.as_ref() {
            return settings.clone();
        }
        let settings = self
            .project_settings_path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        *held = Some(settings);
        held.clone().unwrap_or_default()
    }

    /// Keep `next` and tell `SubscribeMesh` (the monitor tells only a
    /// change). A write that fails keeps it in memory, served until the
    /// daemon restarts.
    fn project_settings_keep(&self, next: ProjectSettings) {
        {
            let mut held = self
                .project_settings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if held.as_ref() != Some(&next) {
                if let Some(path) = self.project_settings_path()
                    && let Ok(bytes) = serde_json::to_vec_pretty(&next)
                    && let Err(error) = pu_core::private_fs::write_private_file(&path, &bytes)
                {
                    tracing::warn!("could not save the project settings: {error}");
                }
                *held = Some(next.clone());
            }
        }
        self.mesh_monitor.set_project_settings(&next);
    }

    /// A cache that missed a push.
    #[cfg(test)]
    pub(crate) fn set_project_settings_for_test(&self, settings: ProjectSettings) {
        *self
            .project_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(settings);
    }

    /// Tell `SubscribeMesh` the document now (a subscription's snapshot).
    pub(crate) fn project_settings_told(&self) {
        let settings = self.project_settings();
        self.mesh_monitor.set_project_settings(&settings);
    }

    /// This computer's member ID in the mesh, if it is in one.
    fn project_settings_me(&self) -> Option<String> {
        self.mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id)
    }

    /// The hub that keeps the document, when it is another computer.
    fn project_settings_hub(&self) -> Option<String> {
        let hub = self.mesh_policy()?.hub.clone()?;
        (Some(&hub) != self.project_settings_me().as_ref()).then_some(hub)
    }

    /// Apply `change` here, as the computer that keeps the document.
    /// A change the document refuses answers its reason.
    fn project_settings_apply(
        &self,
        change: &ProjectSettingsChange,
    ) -> Result<ProjectSettings, String> {
        let me = self.project_settings_me();
        let next = self.project_settings().applied(change, me.as_deref())?;
        let changed = next.version != self.project_settings().version;
        self.project_settings_keep(next.clone());
        if changed
            && self.is_mesh_hub()
            && let Some(engine) = self.mesh_arc()
        {
            engine.project_settings_push(&next);
        }
        Ok(next)
    }

    /// On the hub: hand the document to every other roster computer.
    fn project_settings_push(self: &Arc<Self>, settings: &ProjectSettings) {
        let (Some(policy), Some(me)) = (self.mesh_policy(), self.project_settings_me()) else {
            return;
        };
        let revoked: std::collections::BTreeSet<_> = policy
            .revoked
            .iter()
            .filter_map(|entry| entry.id.as_deref())
            .collect();
        for member in policy.members.iter().filter(|member| {
            member.kind == MemberKind::Computer
                && member.id != me
                && !revoked.contains(member.id.as_str())
        }) {
            let engine = self.clone();
            let member = member.id.clone();
            let request = Request::MeshProjectSettingsPush {
                settings: settings.clone(),
            };
            tokio::spawn(async move {
                // One that can't be reached reads it on its next upkeep.
                let _ = enroll::call(&engine, &member, &request).await;
            });
        }
    }

    /// Take `incoming` from `hub` into the cache, if it is newer.
    fn project_settings_take(&self, incoming: ProjectSettings, hub: &str) -> bool {
        if !self.project_settings().takes(&incoming, hub) {
            return false;
        }
        self.project_settings_keep(incoming);
        true
    }

    /// Read the hub's document into the cache, when the hub is another
    /// computer (after a mesh change, and on the upkeep).
    pub(crate) async fn project_settings_sync(self: &Arc<Self>) {
        let Some(hub) = self.project_settings_hub() else {
            return;
        };
        if let Ok(Response::ProjectSettingsResult { settings }) =
            enroll::call(self, &hub, &Request::MeshProjectSettingsGet).await
        {
            self.project_settings_take(settings, &hub);
        }
    }

    pub(crate) async fn handle_project_settings(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        let caller = match principal {
            Principal::Peer(peer) if peer.cert.kind == MemberKind::Computer => {
                Some(peer.member_id().to_owned())
            }
            Principal::Peer(_) => {
                return refused("INVALID_ARGUMENT", "asked by a computer only");
            }
            _ => None,
        };
        let answer = |settings| Response::ProjectSettingsResult { settings };
        match request {
            Request::ProjectSettingsUpdate { change } => {
                if let Err(message) = change.check() {
                    return refused("INVALID_ARGUMENT", message);
                }
                let Some(hub) = self.project_settings_hub() else {
                    return self
                        .project_settings_apply(&change)
                        .map_or_else(|message| refused("INVALID_ARGUMENT", message), answer);
                };
                let Some(engine) = self.mesh_arc() else {
                    return refused("MESH", "the mesh is not started");
                };
                let forwarded = Request::MeshProjectSettingsUpdate { change };
                match enroll::call(&engine, &hub, &forwarded).await {
                    Ok(Response::ProjectSettingsResult { settings }) => {
                        self.project_settings_take(settings, &hub);
                        answer(self.project_settings())
                    }
                    Ok(error @ Response::Error { .. }) => error,
                    Ok(_) => refused("INTERNAL", "the hub answered something else"),
                    Err(error) => error.into_response(),
                }
            }
            Request::MeshProjectSettingsGet | Request::MeshProjectSettingsUpdate { .. }
                if caller.is_none() =>
            {
                refused("INVALID_ARGUMENT", "asked by a computer only")
            }
            Request::MeshProjectSettingsGet => {
                if !self.is_mesh_hub() {
                    return refused("MESH", "this computer is not the hub");
                }
                answer(self.project_settings())
            }
            Request::MeshProjectSettingsUpdate { change } => {
                if !self.is_mesh_hub() {
                    return refused("MESH", "this computer is not the hub");
                }
                self.project_settings_apply(&change)
                    .map_or_else(|message| refused("INVALID_ARGUMENT", message), answer)
            }
            Request::MeshProjectSettingsPush { settings } => {
                let Some(caller) = caller else {
                    return refused("INVALID_ARGUMENT", "pushed by the hub only");
                };
                if self.mesh_policy().and_then(|policy| policy.hub.clone()) != Some(caller.clone())
                {
                    return refused("INVALID_ARGUMENT", "pushed by the hub only");
                }
                self.project_settings_take(settings, &caller);
                Response::Ok
            }
            _ => refused("INTERNAL", "not a project settings request"),
        }
    }
}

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
//! - One lock orders every change (P5b review #8, #9): reading the held
//!   document, applying or taking a change, saving it and telling
//!   `SubscribeMesh` happen under `Engine::project_settings`, so two
//!   changes at once get consecutive versions and the monitor never hears
//!   an older document after a newer one. A push that arrives after a newer
//!   one is refused by `takes`.
//! - A hub serves the document as its own (P5b review #10): one that was
//!   just named, or took over from another hub, adopts what it holds
//!   (`ProjectSettings::adopted`) before it serves or pushes it, so the
//!   computers that follow it take it.
//! - Repository-tracked configuration (`.pu/` templates, agents, triggers, swarms)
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

    /// Run `f` on the held document under its lock, reading it from disk the
    /// first time (an unreadable file is an empty document).
    fn project_settings_held<R>(&self, f: impl FnOnce(&mut ProjectSettings) -> R) -> R {
        let mut held = self
            .project_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let settings = held.get_or_insert_with(|| {
            self.project_settings_path()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        f(settings)
    }

    /// The document this computer serves.
    pub(crate) fn project_settings(&self) -> ProjectSettings {
        self.project_settings_held(|settings| settings.clone())
    }

    /// Keep `next` in `held` (the caller holds its lock) and tell
    /// `SubscribeMesh` (the monitor tells only a change). A write that fails
    /// keeps it in memory, served until the daemon restarts.
    fn project_settings_keep(&self, held: &mut ProjectSettings, next: ProjectSettings) {
        if *held != next {
            if let Some(path) = self.project_settings_path()
                && let Ok(bytes) = serde_json::to_vec_pretty(&next)
                && let Err(error) = pu_core::private_fs::write_private_file(&path, &bytes)
            {
                tracing::warn!("could not save the project settings: {error}");
            }
            *held = next;
        }
        self.mesh_monitor.set_project_settings(held);
    }

    /// A cache that missed a push.
    #[cfg(test)]
    pub(crate) fn set_project_settings_for_test(&self, settings: ProjectSettings) {
        *self
            .project_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(settings);
    }

    /// Tell `SubscribeMesh` the document now (a subscription's snapshot),
    /// under its lock so a change kept meanwhile is never overwritten.
    pub(crate) fn project_settings_told(&self) {
        self.project_settings_held(|settings| self.mesh_monitor.set_project_settings(settings));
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
        let (next, changed) = self.project_settings_held(|held| {
            let next = held.applied(change, me.as_deref())?;
            let changed = next.version != held.version;
            self.project_settings_keep(held, next.clone());
            Ok::<_, String>((next, changed))
        })?;
        if changed && self.is_mesh_hub() {
            self.project_settings_push(&next);
        }
        Ok(next)
    }

    /// On the hub: the document as this computer's own, adopting (and
    /// pushing) what it holds when another source kept it last.
    fn project_settings_as_hub(&self) -> ProjectSettings {
        let Some(me) = self.project_settings_me() else {
            return self.project_settings();
        };
        let (settings, adopted) = self.project_settings_held(|held| match held.adopted(&me) {
            Some(next) => {
                self.project_settings_keep(held, next.clone());
                (next, true)
            }
            None => (held.clone(), false),
        });
        if adopted {
            self.project_settings_push(&settings);
        }
        settings
    }

    /// On the hub: hand the document to every other roster computer.
    fn project_settings_push(&self, settings: &ProjectSettings) {
        let (Some(engine), Some(policy), Some(me)) = (
            self.mesh_arc(),
            self.mesh_policy(),
            self.project_settings_me(),
        ) else {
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
            let engine = engine.clone();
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
        self.project_settings_held(|held| {
            if !held.takes(&incoming, hub) {
                return false;
            }
            self.project_settings_keep(held, incoming);
            true
        })
    }

    /// Read the hub's document into the cache, when the hub is another
    /// computer; on the hub, adopt (and push) the one it holds (after a mesh
    /// change, and on the upkeep).
    pub(crate) async fn project_settings_sync(self: &Arc<Self>) {
        if self.is_mesh_hub() {
            self.project_settings_as_hub();
            return;
        }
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
                answer(self.project_settings_as_hub())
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

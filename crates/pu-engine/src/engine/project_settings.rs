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
//! - The hub takes a change from a member that holds `projects` there (an
//!   admin holds everything). A hub from before that takes one from an
//!   admin only; the client is told it needs an update (`PEER_VERSION`).
//! - A phone or tablet keeps no copy and gets no push: with `projects` it
//!   reads the hub's document and sends the hub the order. An order replaces
//!   the whole one, so it reads first. Last locations stay the computers'.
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
use pu_core::protocol::{ErrorDetail, ProjectSettings, ProjectSettingsChange, Request, Response};

use super::Engine;
use crate::engine_state::codes::PEER_VERSION;
use crate::mesh::enroll;
use crate::principal::{NOT_GRANTED, Principal};

const FILE: &str = "project-settings.json";

fn refused(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

/// The hub's refusal of a change, as a client here reads it: it names the
/// hub, whatever the hub said, and offers no hint of its own.
fn refused_by_hub(error: Response, hub: String) -> Response {
    let Response::Error {
        code,
        message,
        detail,
    } = error
    else {
        return error;
    };
    let detail = detail.map(|detail| *detail).unwrap_or_default();
    // A hub that takes a change with `projects` names that. One that names
    // the request itself takes it from an admin only: no grant helps.
    let old_hub =
        code == NOT_GRANTED && detail.op.as_deref() == Some("mesh_project_settings_update");
    let detail = ErrorDetail {
        member_id: Some(hub),
        grant_hint: None,
        ..detail
    };
    let error = if old_hub {
        refused(PEER_VERSION, "the hub needs a newer PurePoint")
    } else {
        refused(&code, message)
    };
    error.with_detail(detail)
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
        let caller = principal.peer_member_id();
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
                let error = match enroll::call(&engine, &hub, &forwarded).await {
                    Ok(Response::ProjectSettingsResult { settings }) => {
                        self.project_settings_take(settings, &hub);
                        return answer(self.project_settings());
                    }
                    Ok(error @ Response::Error { .. }) => error,
                    Ok(_) => return refused("INTERNAL", "the hub answered something else"),
                    Err(error) => error.into_response(),
                };
                refused_by_hub(error, hub)
            }
            Request::MeshProjectSettingsGet | Request::MeshProjectSettingsUpdate { .. }
                if caller.is_none() =>
            {
                refused("INVALID_ARGUMENT", "asked by a mesh member only")
            }
            Request::MeshProjectSettingsUpdate {
                change: ProjectSettingsChange::LastLocation { .. },
            } if principal.device_member_id().is_some() => refused(
                "INVALID_ARGUMENT",
                "a phone or tablet changes the project order only",
            ),
            Request::MeshProjectSettingsGet => {
                if !self.is_mesh_hub() {
                    return refused("MESH", "this machine is not the hub");
                }
                answer(self.project_settings_as_hub())
            }
            Request::MeshProjectSettingsUpdate { change } => {
                if !self.is_mesh_hub() {
                    return refused("MESH", "this machine is not the hub");
                }
                self.project_settings_apply(&change)
                    .map_or_else(|message| refused("INVALID_ARGUMENT", message), answer)
            }
            Request::MeshProjectSettingsPush { settings } => {
                let Some(caller) = caller else {
                    return refused("INVALID_ARGUMENT", "pushed by the hub only");
                };
                if self
                    .mesh_policy()
                    .and_then(|policy| policy.hub.clone())
                    .as_deref()
                    != Some(caller)
                {
                    return refused("INVALID_ARGUMENT", "pushed by the hub only");
                }
                self.project_settings_take(settings, caller);
                Response::Ok
            }
            _ => refused("INTERNAL", "not a project settings request"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a client is told when the hub refuses: an updated hub says what
    /// is missing; one from before `projects` allowed this names the
    /// request, and no grant would help there, only an update.
    #[test]
    fn given_the_hubs_refusal_should_name_the_hub_and_whether_it_is_too_old() {
        let from_hub = |code: &str, op: Option<&str>| {
            let detail = op.map(|op| ErrorDetail {
                op: Some(op.into()),
                member_id: Some("m-other".into()),
                grant_hint: Some("run this".into()),
                ..ErrorDetail::default()
            });
            let error = Response::Error {
                code: code.into(),
                message: "internal words".into(),
                detail: detail.map(Box::new),
            };
            let Response::Error { code, detail, .. } = refused_by_hub(error, "m-hub".into()) else {
                panic!()
            };
            let detail = detail.unwrap();
            assert_eq!(detail.member_id.as_deref(), Some("m-hub"));
            assert_eq!(detail.grant_hint, None);
            (code, detail.op)
        };
        assert_eq!(
            from_hub(NOT_GRANTED, Some("projects")),
            (NOT_GRANTED.into(), Some("projects".into()))
        );
        let (code, _) = from_hub(NOT_GRANTED, Some("mesh_project_settings_update"));
        assert_eq!(code, PEER_VERSION);
        assert_eq!(
            from_hub("PEER_UNREACHABLE", None),
            ("PEER_UNREACHABLE".into(), None)
        );
    }
}

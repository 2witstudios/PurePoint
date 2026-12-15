//! Device sign-in's requests (C46; Rev 2.8.5 ruling 23): the local admin
//! requests behind Devices and `pu mesh device`, and the requests between
//! computers that carry a join to an admin and its decision back.

use std::sync::Arc;

use pu_core::mesh::join::JoinBundle;
use pu_core::mesh::policy::{ALL_COMPUTERS, Grant, presets};
use pu_core::mesh::root::{MeshError, verify_member};
use pu_core::mesh::store::{PendingOutcome, spki_of};
use pu_core::protocol::{PendingDevice, Request, Response};

use super::Engine;
use super::mesh::{Refusal, mesh_error, policy_result};
use crate::engine_state::codes::OP_CONFLICT;
use crate::mesh::enroll;
use crate::principal::Principal;

fn now() -> i64 {
    crate::mesh::unix_now()
}

fn refusal(code: &str, message: impl Into<String>) -> Refusal {
    Box::new(Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    })
}

fn mesh_refusal(message: impl Into<String>) -> Refusal {
    refusal("MESH", message)
}

impl Engine {
    pub(crate) fn mesh_enrolment(&self) -> &enroll::Enrolment {
        &self.mesh_enrolment
    }

    /// Whether this computer is an admin in the policy in force.
    pub(crate) fn mesh_is_admin(&self) -> bool {
        let (Some(policy), Ok(identity)) = (self.mesh_policy(), self.mesh_identity()) else {
            return false;
        };
        policy
            .member(&identity.me.member_id)
            .is_some_and(|entry| entry.admin)
    }

    fn mesh_arc(&self) -> Option<Arc<Engine>> {
        self.mesh_self.get().and_then(std::sync::Weak::upgrade)
    }

    /// A join another computer holds, told to this one (ruling 23): kept
    /// only on an admin, and never for one this computer holds itself.
    pub(crate) fn join_announced(
        &self,
        member_id: &str,
        name: &str,
        at: i64,
        expires_at: i64,
        via: &str,
    ) -> bool {
        let mine = self
            .mesh_identity()
            .is_ok_and(|identity| identity.me.member_id == via);
        if mine || !self.mesh_is_admin() || !member_id.starts_with("d-") || expires_at <= now() {
            return false;
        }
        self.mesh_enrolment
            .announce(member_id, name, at, expires_at, via)
    }

    /// Tell every admin of the joins held here (a link came up, or the
    /// periodic re-announcement).
    pub(crate) fn announce_held_joins(self: &Arc<Self>) {
        if self.mesh_is_admin() {
            return;
        }
        let Some(store) = self.mesh_store_if_any() else {
            return;
        };
        for entry in store.pending_open(now()).unwrap_or_default() {
            enroll::announce(self, &entry);
        }
    }

    pub(super) async fn handle_mesh_devices(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        match self.mesh_devices(principal, request).await {
            Ok(response) => response,
            Err(refusal) => *refusal,
        }
    }

    async fn mesh_devices(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Result<Response, Refusal> {
        let store = self
            .mesh_store_if_any()
            .ok_or_else(|| mesh_refusal("this daemon has no mesh state home"))?
            .clone();
        match request {
            Request::MeshDeviceInvite => self.device_invite(),
            Request::MeshDevicePending => Ok(Response::MeshDevicePendingResult {
                pending: self.pending_devices(&store)?,
            }),
            Request::MeshDeviceApprove {
                member,
                preset,
                ops,
                to,
            } => self.device_approve(&store, &member, preset, ops, to).await,
            Request::MeshDeviceRefuse { member } => {
                self.device_refuse(&store, &member).await?;
                Ok(Response::MeshDevicePendingResult {
                    pending: self.pending_devices(&store)?,
                })
            }
            Request::MeshJoinAnnounce {
                member_id,
                name,
                at,
                expires_at,
            } => {
                let via = principal
                    .peer_member_id()
                    .ok_or_else(|| refusal("INVALID_ARGUMENT", "announced by a computer only"))?;
                if !self.mesh_is_admin() {
                    return Err(mesh_refusal("this computer is not a mesh admin"));
                }
                if !self.join_announced(&member_id, &name, at, expires_at, via) {
                    return Err(refusal(
                        crate::engine_state::codes::PEER_BUSY,
                        "too many joins announced from this computer",
                    ));
                }
                Ok(Response::Ok)
            }
            Request::MeshJoinClaim { member } => {
                let admin = principal.peer_member_id().ok_or_else(|| {
                    refusal("INVALID_ARGUMENT", "claimed by an admin computer only")
                })?;
                let entry = store
                    .pending_get(&member, now())
                    .map_err(|e| Box::new(mesh_error(e)))?
                    .filter(|entry| entry.is_open())
                    .ok_or_else(|| mesh_refusal(format!("no join of {member} is pending here")))?;
                if !self.mesh_enrolment.claim(&member, admin) {
                    return Err(refusal(OP_CONFLICT, "another admin is deciding this join"));
                }
                let request = entry.request().map_err(|e| Box::new(mesh_error(e)))?;
                Ok(Response::MeshJoinClaimResult { request })
            }
            Request::MeshJoinDeliver { member, bundle } => {
                let admin = principal
                    .peer_member_id()
                    .ok_or_else(|| {
                        refusal("INVALID_ARGUMENT", "delivered by an admin computer only")
                    })?
                    .to_string();
                self.join_delivered(&store, &member, &admin, bundle)?;
                Ok(Response::Ok)
            }
            _ => Err(refusal("INVALID_ARGUMENT", "not a device request")),
        }
    }

    /// `MeshDeviceInvite`: a fresh single-use token, the one live invite.
    fn device_invite(&self) -> Result<Response, Refusal> {
        let identity = self.mesh_identity()?;
        let policy = self
            .mesh_policy()
            .ok_or_else(|| mesh_refusal("this computer has no mesh policy"))?;
        let me = &identity.me.member_id;
        let name = policy
            .member(me)
            .map(|entry| entry.name.clone())
            .ok_or_else(|| mesh_refusal("this computer is not in its own roster"))?;
        let mut endpoints: Vec<String> = self
            .mesh_listening_addresses()
            .into_iter()
            .filter(|address| pu_core::mesh::store::peer_address(address).is_ok())
            .collect();
        endpoints.sort();
        endpoints.dedup();
        let token = pu_core::mesh::invite::new_token();
        let expires_at = now() + pu_core::mesh::invite::TTL_SECONDS;
        let invite = pu_core::mesh::invite::Invite {
            kind: pu_core::mesh::invite::TYPE.into(),
            version: pu_core::mesh::invite::VERSION,
            mesh_id: identity.trust.mesh_id.clone(),
            root_sha256: pu_core::mesh::invite::root_sha256(&identity.trust.root_der),
            computer: me.clone(),
            name,
            endpoints,
            hub: policy.hub_addresses.clone(),
            token: token.clone(),
            expires_at,
        };
        invite
            .check(now())
            .map_err(|refused| mesh_refusal(format!("no invite: {refused}")))?;
        self.mesh_enrolment.set_invite(&token, expires_at);
        self.mesh_audit(format!(
            "session=- event=device_invite peer=- address=- alpn=- outcome=ok expires_at={expires_at}"
        ));
        Ok(Response::MeshDeviceInviteResult {
            payload: invite.encode(),
            expires_at,
        })
    }

    fn pending_devices(
        &self,
        store: &pu_core::mesh::store::MeshStore,
    ) -> Result<Vec<PendingDevice>, Refusal> {
        let now = now();
        let mut pending: Vec<PendingDevice> = store
            .pending_open(now)
            .map_err(|e| Box::new(mesh_error(e)))?
            .iter()
            .map(enroll::listed)
            .collect();
        for announced in self.mesh_enrolment.announced(now) {
            if !pending.iter().any(|p| p.member_id == announced.member_id) {
                pending.push(announced);
            }
        }
        pending.sort_by(|a, b| a.at.cmp(&b.at).then(a.member_id.cmp(&b.member_id)));
        Ok(pending)
    }

    /// The grants a preset or named ops make for `member` on `to`.
    fn device_grants(
        member: &str,
        preset: Option<String>,
        ops: Option<Vec<String>>,
        to: Option<String>,
    ) -> Result<Vec<Grant>, Refusal> {
        let ops = match (preset, ops) {
            (Some(_), Some(_)) => {
                return Err(refusal("INVALID_ARGUMENT", "a preset or ops, not both"));
            }
            (None, Some(ops)) if ops.is_empty() => {
                return Err(refusal("INVALID_ARGUMENT", "name at least one op"));
            }
            (None, Some(ops)) => ops,
            (preset, None) => {
                let preset = preset.unwrap_or_else(|| "view".into());
                presets::ops(&preset).ok_or_else(|| {
                    refusal(
                        "INVALID_ARGUMENT",
                        format!("{preset:?} is not a preset: view, control or manage"),
                    )
                })?
            }
        };
        Ok(vec![Grant {
            from: member.to_string(),
            to: to.unwrap_or_else(|| ALL_COMPUTERS.into()),
            ops,
            projects: None,
            expires_at: None,
        }])
    }

    /// `MeshDeviceApprove` on an admin: sign the device in with its grants,
    /// here or for the computer holding the join (ruling 23).
    async fn device_approve(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        member: &str,
        preset: Option<String>,
        ops: Option<Vec<String>>,
        to: Option<String>,
    ) -> Result<Response, Refusal> {
        let grants = Self::device_grants(member, preset, ops, to)?;
        let now = now();
        // Held here: decide it in place.
        if let Some(entry) = store
            .pending_get(member, now)
            .map_err(|e| Box::new(mesh_error(e)))?
            .filter(|entry| entry.is_open())
        {
            let request = entry.request().map_err(|e| Box::new(mesh_error(e)))?;
            let (bundle, _) = {
                let _edit = self.mesh_edits.lock().await;
                store
                    .approve_device(&request, grants, now)
                    .map_err(|e| Box::new(mesh_error(e)))?
            };
            self.invalidate_mesh_edge();
            let envelope = bundle.policy_envelope.clone();
            store
                .pending_decide(member, PendingOutcome::Approved { bundle }, now)
                .map_err(|e| Box::new(mesh_error(e)))?;
            self.mesh_enrolment.decided();
            self.device_audit("device_approve", member);
            return policy_result(envelope, Vec::new());
        }
        // Held elsewhere: claim it, check it, sign it, deliver it.
        let holder = self
            .mesh_enrolment
            .holder(member, now)
            .ok_or_else(|| mesh_refusal(format!("no join of {member} is pending")))?;
        let engine = self
            .mesh_arc()
            .ok_or_else(|| mesh_refusal("the mesh edge is not running"))?;
        let claimed = enroll::call(
            &engine,
            &holder,
            &Request::MeshJoinClaim {
                member: member.to_string(),
            },
        )
        .await
        .map_err(|error| Box::new(error.into_response()))?;
        let request = match claimed {
            Response::MeshJoinClaimResult { request } => request,
            Response::Error { .. } => return Err(Box::new(claimed)),
            _ => return Err(mesh_refusal(format!("{holder} did not hand over the join"))),
        };
        // The holder's word is not trusted: the request names this member
        // and its proof is checked again here, when it is signed.
        if request.request.member_id != member {
            return Err(mesh_refusal(format!("{holder} handed over another join")));
        }
        let (bundle, _) = {
            let _edit = self.mesh_edits.lock().await;
            store
                .approve_device(&request, grants, now)
                .map_err(|e| Box::new(mesh_error(e)))?
        };
        self.invalidate_mesh_edge();
        let envelope = bundle.policy_envelope.clone();
        let delivered = enroll::call(
            &engine,
            &holder,
            &Request::MeshJoinDeliver {
                member: member.to_string(),
                bundle: Some(bundle),
            },
        )
        .await
        .map_err(|error| Box::new(error.into_response()))?;
        if let Response::Error { .. } = delivered {
            return Err(Box::new(delivered));
        }
        self.mesh_enrolment.forget(member);
        self.device_audit("device_approve", member);
        policy_result(envelope, Vec::new())
    }

    /// `MeshDeviceRefuse` on an admin.
    async fn device_refuse(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        member: &str,
    ) -> Result<(), Refusal> {
        let now = now();
        if store
            .pending_decide(member, PendingOutcome::Refused, now)
            .map_err(|e| Box::new(mesh_error(e)))?
        {
            self.mesh_enrolment.decided();
            self.device_audit("device_refuse", member);
            return Ok(());
        }
        let holder = self
            .mesh_enrolment
            .holder(member, now)
            .ok_or_else(|| mesh_refusal(format!("no join of {member} is pending")))?;
        let engine = self
            .mesh_arc()
            .ok_or_else(|| mesh_refusal("the mesh edge is not running"))?;
        let delivered = enroll::call(
            &engine,
            &holder,
            &Request::MeshJoinDeliver {
                member: member.to_string(),
                bundle: None,
            },
        )
        .await
        .map_err(|error| Box::new(error.into_response()))?;
        if let Response::Error { .. } = delivered {
            return Err(Box::new(delivered));
        }
        self.mesh_enrolment.forget(member);
        self.device_audit("device_refuse", member);
        Ok(())
    }

    /// `MeshJoinDeliver` on the holder: an admin's decision, checked
    /// against this computer's pin and the request it holds.
    fn join_delivered(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        member: &str,
        admin: &str,
        bundle: Option<JoinBundle>,
    ) -> Result<(), Refusal> {
        let now = now();
        let entry = store
            .pending_get(member, now)
            .map_err(|e| Box::new(mesh_error(e)))?
            .filter(|entry| entry.is_open())
            .ok_or_else(|| refusal(OP_CONFLICT, format!("no open join of {member} here")))?;
        if !self.mesh_enrolment.may_decide(member, admin) {
            return Err(refusal(OP_CONFLICT, "another admin is deciding this join"));
        }
        let outcome = match bundle {
            None => PendingOutcome::Refused,
            Some(bundle) => {
                self.check_bundle(store, &entry, &bundle, now)
                    .map_err(|e| Box::new(mesh_error(e)))?;
                PendingOutcome::Approved { bundle }
            }
        };
        if !store
            .pending_decide(member, outcome, now)
            .map_err(|e| Box::new(mesh_error(e)))?
        {
            return Err(refusal(OP_CONFLICT, "the join was decided already"));
        }
        self.mesh_enrolment.release(member);
        self.mesh_enrolment.decided();
        Ok(())
    }

    /// An approval for `entry` holds together: the root is the pinned one,
    /// the certificate chains to it for this member and the key it asked
    /// for, and the policy (applied here when newer) lists it.
    fn check_bundle(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        entry: &pu_core::mesh::store::PendingJoin,
        bundle: &JoinBundle,
        now: i64,
    ) -> Result<(), MeshError> {
        let pinned = store
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this computer is not in a mesh".into()))?;
        let root = pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.root_cert_pem)?;
        if root != pinned {
            return Err(MeshError::Certificate(
                "the approval names another root".into(),
            ));
        }
        let mesh_id = pu_core::mesh::root::mesh_id_of_root(&pinned)?;
        let cert = pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem)?;
        let named = verify_member(&pinned, &cert, &mesh_id, now)?;
        let (request, spki) = entry.request()?.verify_key()?;
        if named.member_id != request.member_id || spki_of(&cert)? != spki {
            return Err(MeshError::Certificate(
                "the approval's certificate is for another key".into(),
            ));
        }
        // Not applied when it is here already (the hub's push may have won
        // the race); the roster check below decides either way.
        let applied = store.apply(&bundle.policy_envelope).is_ok();
        let policy = store
            .policy()?
            .ok_or_else(|| MeshError::Policy("this computer has no mesh policy".into()))?;
        let listed = policy
            .member(&named.member_id)
            .is_some_and(|m| m.cert_serial == named.serial);
        if !listed {
            return Err(MeshError::Policy(
                "the approval's policy does not list the device".into(),
            ));
        }
        if applied {
            self.invalidate_mesh_edge();
        }
        Ok(())
    }

    fn device_audit(&self, op: &str, member: &str) {
        let me = self
            .mesh_identity()
            .map(|identity| identity.me.member_id)
            .unwrap_or_default();
        self.mesh_audit(format!(
            "session=- event={op} peer={} address=- alpn=- outcome=ok admin={}",
            crate::mesh::ingress::field(member),
            crate::mesh::ingress::field(&me)
        ));
    }
}

#[cfg(test)]
#[path = "mesh_devices_tests.rs"]
mod tests;

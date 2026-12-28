//! Device sign-in's requests (C46; Rev 2.8.5 ruling 23): the local admin
//! requests behind Devices and `pu mesh invite`, and the requests between
//! computers that carry a join to an admin and its decision back.

use std::sync::Arc;

use pu_core::mesh::join::JoinBundle;
use pu_core::mesh::policy::{ALL_COMPUTERS, Envelope, Grant, presets};
use pu_core::mesh::root::{MemberKind, MeshError, verify_member};
use pu_core::mesh::store::{ByAgent, PendingOutcome, spki_of};
use pu_core::protocol::{LetInAs, PendingMember, PendingReturn, Request, Response};

use super::Engine;
use super::let_in::by_agent;
use super::mesh::{Refusal, mesh_error, policy_result};
use crate::engine_state::codes::OP_CONFLICT;
use crate::mesh::enroll;
use crate::principal::Principal;

fn now() -> i64 {
    crate::mesh::unix_now()
}

pub(super) fn refusal(code: &str, message: impl Into<String>) -> Refusal {
    Box::new(Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    })
}

pub(super) fn mesh_refusal(message: impl Into<String>) -> Refusal {
    refusal("MESH", message)
}

/// What a `MeshJoinDeliver` call came to.
#[derive(Debug)]
enum Delivery {
    Done,
    /// Refused, or certainly never sent: the approval is taken back.
    Failed(Box<Response>),
    /// Sent with no answer: it may have arrived, so it stays.
    Unconfirmed(crate::mesh::peer::PeerError),
}

fn delivery(result: Result<Response, (crate::mesh::peer::PeerError, bool)>) -> Delivery {
    match result {
        Ok(error @ Response::Error { .. }) => Delivery::Failed(Box::new(error)),
        Ok(_) => Delivery::Done,
        Err((error, false)) => Delivery::Failed(Box::new(error.into_response())),
        Err((error, true)) => Delivery::Unconfirmed(error),
    }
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

    pub(super) fn mesh_arc(&self) -> Option<Arc<Engine>> {
        self.mesh_self.get().and_then(std::sync::Weak::upgrade)
    }

    /// A join another computer holds, told to this one (ruling 23): kept
    /// only on an admin, only from another computer in the roster (a hub
    /// relays the holder's word, which is checked here, #578 review 2), for
    /// a well-formed member ID and roster name, and never for one this
    /// computer holds itself.
    pub(crate) fn join_announced(
        &self,
        member_id: &str,
        name: &str,
        at: i64,
        expires_at: i64,
        via: &str,
        needs_update: bool,
    ) -> bool {
        let (Some(policy), Ok(identity)) = (self.mesh_policy(), self.mesh_identity()) else {
            return false;
        };
        let me = &identity.me.member_id;
        let admin = policy.member(me).is_some_and(|entry| entry.admin);
        let holder = via != me
            && policy
                .member(via)
                .is_some_and(|entry| entry.kind == MemberKind::Computer);
        let joiner = pu_core::mesh::store::is_member_id(member_id)
            && pu_core::mesh::join::check_member_name(name).is_ok();
        if !admin || !holder || !joiner || expires_at <= now() {
            return false;
        }
        let computers = policy
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::Computer)
            .count();
        let kept = self.mesh_enrolment.announce(
            member_id,
            name,
            at,
            expires_at,
            via,
            policy
                .member(member_id)
                .map(|entry| entry.cert_serial.as_str()),
            needs_update,
            enroll::ANNOUNCED_PER_HOLDER * computers,
        );
        // Relayed by the hub too, not only through `MeshJoinAnnounce`.
        self.mesh_pending_changed();
        kept
    }

    /// The calling computer, when it is an admin in the policy in force:
    /// deciding joins is an admin's, whatever the grants say (Rev 2.8.6
    /// ruling 29).
    pub(super) fn calling_admin(&self, principal: &Principal) -> Result<String, Refusal> {
        let caller = principal
            .peer_member_id()
            .ok_or_else(|| refusal("INVALID_ARGUMENT", "decided by an admin machine only"))?;
        let admin = self
            .mesh_policy()
            .and_then(|policy| policy.member(caller).map(|entry| entry.admin))
            .unwrap_or(false);
        if !admin {
            return Err(refusal(
                crate::principal::NOT_GRANTED,
                "only a mesh admin decides a join",
            ));
        }
        Ok(caller.to_string())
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
        let answer = self.mesh_devices(principal, request).await;
        // An announce, claim, delivery or decision may change the list,
        // refused or not (a refusal may follow a withdrawal): ruling 31.
        self.mesh_pending_changed();
        match answer {
            Ok(response) => response,
            Err(refusal) => self.with_admins(*refusal),
        }
    }

    /// Tell `SubscribeMesh` the pending device joins after anything that
    /// may have changed them (Rev 2.8.6 ruling 31): subscribers hear the
    /// whole list when it differs from the last one told. Outside a mesh,
    /// or with no mesh home, the list is empty.
    pub(crate) fn mesh_pending_changed(&self) {
        let pending = self
            .mesh_store_if_any()
            .and_then(|store| self.pending_joins(store).ok())
            .unwrap_or_default();
        self.mesh_monitor.set_pending(pending);
    }

    /// When the next pending join expires, held or announced, for the
    /// upkeep to tell subscribers at that moment (ruling 31).
    pub(crate) fn mesh_pending_next_expiry(&self) -> Option<i64> {
        let now = now();
        let held = self
            .mesh_store_if_any()
            .and_then(|store| store.pending_open(now).ok())
            .unwrap_or_default();
        held.iter()
            .map(|entry| entry.expires_at)
            .chain(
                self.mesh_enrolment
                    .announced(now)
                    .iter()
                    .map(|entry| entry.expires_at),
            )
            .min()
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
            Request::MeshInvite { r#for } => self.invite(r#for),
            Request::MeshPending => Ok(Response::MeshPendingResult {
                pending: self.pending_joins(&store)?,
            }),
            Request::MeshApprove {
                member,
                preset,
                ops,
                to,
                admin,
                anyway,
            } => {
                let grants = Self::joiner_grants(&member, preset, ops, to)?;
                let check = self.check_joining_admin(&member, admin, anyway).await?;
                let by = by_agent(principal);
                let by = by.as_ref();
                let (envelope, key) = self
                    .join_approve(&store, &member, grants, admin, by)
                    .await?;
                match check {
                    None => policy_result(envelope, Vec::new()),
                    Some(check) => {
                        self.joined_as_admin(envelope, &check, &member, &key, by)
                            .await
                    }
                }
            }
            Request::MeshRefuse { member } => {
                self.join_refuse(&store, &member).await?;
                Ok(Response::MeshPendingResult {
                    pending: self.pending_joins(&store)?,
                })
            }
            Request::MeshJoinAnnounce {
                member_id,
                name,
                at,
                expires_at,
                needs_update,
            } => {
                // A computer, never a device (before C45 a device has no
                // session to announce from anyway).
                let via = match principal {
                    Principal::Peer(peer) if peer.cert.kind == MemberKind::Computer => {
                        peer.member_id()
                    }
                    _ => return Err(refusal("INVALID_ARGUMENT", "announced by a machine only")),
                };
                if !self.mesh_is_admin() {
                    return Err(mesh_refusal("this machine is not a mesh admin"));
                }
                if !self.join_announced(&member_id, &name, at, expires_at, via, needs_update) {
                    return Err(refusal(
                        crate::engine_state::codes::PEER_BUSY,
                        "too many joins announced from this machine",
                    ));
                }
                Ok(Response::Ok)
            }
            Request::MeshJoinClaim { member } => {
                let admin = self.calling_admin(principal)?;
                let admin = admin.as_str();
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
                let admin = self.calling_admin(principal)?;
                self.join_delivered(&store, &member, &admin, bundle).await?;
                Ok(Response::Ok)
            }
            _ => Err(refusal("INVALID_ARGUMENT", "not a device request")),
        }
    }

    /// `MeshInvite`: a fresh single-use token, the one live invite of its
    /// kind.
    fn invite(&self, kind: MemberKind) -> Result<Response, Refusal> {
        use pu_core::mesh::{invite, join_code};
        let identity = self.mesh_identity()?;
        let policy = self
            .mesh_policy()
            .ok_or_else(|| mesh_refusal("this machine has no mesh policy"))?;
        let me = &identity.me.member_id;
        let name = policy
            .member(me)
            .map(|entry| entry.name.clone())
            .ok_or_else(|| mesh_refusal("this machine is not in its own roster"))?;
        let mut endpoints: Vec<String> = self
            .mesh_listening_addresses()
            .into_iter()
            .filter(|address| pu_core::mesh::store::peer_address(address).is_ok())
            .collect();
        endpoints.sort();
        endpoints.dedup();
        let hub = policy.hub_addresses.clone();
        if endpoints.is_empty() && hub.is_empty() {
            return Err(mesh_refusal(
                "no invite: this machine listens on no private address and the mesh has no hub, so nothing could reach it",
            ));
        }
        let token = invite::new_token();
        let (payload, expires_at) = match kind {
            MemberKind::Device => {
                let invite = invite::Invite {
                    kind: invite::TYPE.into(),
                    version: invite::VERSION,
                    mesh_id: identity.trust.mesh_id.clone(),
                    root_sha256: invite::root_sha256(&identity.trust.root_der),
                    computer: me.clone(),
                    name,
                    endpoints,
                    hub,
                    token: token.clone(),
                    expires_at: now() + invite::TTL_SECONDS,
                };
                invite
                    .check(now())
                    .map_err(|refused| mesh_refusal(format!("no invite: {refused}")))?;
                (invite.encode(), invite.expires_at)
            }
            MemberKind::Computer => {
                endpoints.truncate(join_code::MAX_ADDRESSES);
                let code = join_code::JoinCode {
                    root_sha256: crate::mesh::enroll::sha256(&identity.trust.root_der),
                    token: token.clone(),
                    expires_at: now() + join_code::TTL_SECONDS,
                    computer: me.clone(),
                    endpoints,
                    hub: hub.into_iter().take(join_code::MAX_ADDRESSES).collect(),
                };
                let text = code.encode().ok_or_else(|| {
                    mesh_refusal("no invite: an address of this machine or the hub is malformed")
                })?;
                (text, code.expires_at)
            }
        };
        self.mesh_enrolment.set_invite(kind, &token, expires_at);
        self.mesh_audit(format!(
            "session=- event=invite peer=- address=- alpn=- outcome=ok for={} expires_at={expires_at}",
            kind.as_str()
        ));
        Ok(Response::MeshInviteResult {
            payload,
            expires_at,
        })
    }

    fn pending_joins(
        &self,
        store: &pu_core::mesh::store::MeshStore,
    ) -> Result<Vec<PendingMember>, Refusal> {
        let now = now();
        let mut pending: Vec<PendingMember> = store
            .pending_open(now)
            .map_err(|e| Box::new(mesh_error(e)))?
            .iter()
            .map(enroll::listed)
            .collect();
        for announced in self.mesh_enrolment.announced(now) {
            // Decided meanwhile by another admin (#578 code review 8).
            if self.decided_in_policy(&announced.member_id) {
                self.mesh_enrolment.forget(&announced.member_id);
                continue;
            }
            if !pending.iter().any(|p| p.member_id == announced.member_id) {
                pending.push(announced);
            }
        }
        // An approval gives a returning machine back what it was (V8).
        if let Some(policy) = self.mesh_policy() {
            for member in &mut pending {
                member.returning = policy.member(&member.member_id).map(|entry| {
                    if entry.admin {
                        PendingReturn::Admin
                    } else {
                        PendingReturn::Member
                    }
                });
            }
        }
        pending.sort_by(|a, b| a.at.cmp(&b.at).then(a.member_id.cmp(&b.member_id)));
        Ok(pending)
    }

    /// The grants a preset or named ops make for `member` on `to`. None for a
    /// machine: the mesh's own grant covers every machine, so a narrower one
    /// beside it would limit nothing, and is refused (V5.1).
    fn joiner_grants(
        member: &str,
        preset: Option<String>,
        ops: Option<Vec<String>>,
        to: Option<String>,
    ) -> Result<Vec<Grant>, Refusal> {
        if member.starts_with("m-") {
            if preset.is_some() || ops.is_some() || to.is_some() {
                return Err(refusal(
                    "INVALID_ARGUMENT",
                    "every machine in the mesh may use every other, so a preset, ops or a target can't limit this one: approve it without them, or refuse it",
                ));
            }
            return Ok(Vec::new());
        }
        let ops = match (preset, ops) {
            (Some(_), Some(_)) => {
                return Err(refusal("INVALID_ARGUMENT", "a preset or ops, not both"));
            }
            (None, Some(ops)) if ops.is_empty() => {
                return Err(refusal("INVALID_ARGUMENT", "name at least one op"));
            }
            (None, Some(ops)) => ops,
            (preset, None) => {
                // A phone or tablet you approve can use your computers (MESH-FOUNDATION).
                let preset = preset.unwrap_or_else(|| "manage".into());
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

    /// `MeshApprove` on an admin: sign the joining member in with its grants,
    /// here or for the computer holding the join (ruling 23). Answers the
    /// policy and the member's key. `admin`: it is to be one next.
    async fn join_approve(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        member: &str,
        grants: Vec<Grant>,
        admin: bool,
        by: Option<&ByAgent>,
    ) -> Result<(Envelope, Vec<u8>), Refusal> {
        // Before another machine is asked for the join: an admin still
        // waiting for the root key would only hold it up.
        store
            .check_may_approve()
            .map_err(|e| Box::new(mesh_error(e)))?;
        // Nor may a name that no machine has hold it up.
        let grants = grants_by_id(store, grants).map_err(|e| Box::new(mesh_error(e)))?;
        let _deciding = self.deciding(member)?;
        let now = now();
        // Held here: decide it in place.
        if let Some(entry) = store
            .pending_get(member, now)
            .map_err(|e| Box::new(mesh_error(e)))?
            .filter(|entry| entry.is_open())
        {
            let request = entry.request().map_err(|e| Box::new(mesh_error(e)))?;
            let key = self.check_joiner(&request, admin)?;
            let (bundle, _) = {
                let _edit = self.mesh_edits.lock().await;
                // Still open under the edit lock: a decision made meanwhile
                // must not be signed over (#578 code review 2).
                let open = store
                    .pending_get(member, now)
                    .map_err(|e| Box::new(mesh_error(e)))?
                    .is_some_and(|entry| entry.is_open());
                if !open {
                    return Err(refusal(OP_CONFLICT, "the join was decided already"));
                }
                self.letting_in(by, member, LetInAs::Member, || {
                    store
                        .approve_member(&request, grants, now)
                        .map_err(|e| Box::new(mesh_error(e)))
                })?
            };
            self.invalidate_mesh_edge();
            let envelope = bundle.policy_envelope.clone();
            if !store
                .pending_decide(
                    member,
                    PendingOutcome::Approved {
                        bundle: Box::new(bundle),
                    },
                    now,
                )
                .map_err(|e| Box::new(mesh_error(e)))?
            {
                return Err(refusal(OP_CONFLICT, "the join was decided already"));
            }
            self.mesh_enrolment.decided();
            self.join_audit("join_approve", member);
            return Ok((envelope, key));
        }
        // Held elsewhere: claim it, check it, sign it, deliver it.
        let holder = self.holder_of(member, now)?;
        let engine = self
            .mesh_arc()
            .ok_or_else(|| mesh_refusal("the mesh edge is not running"))?;
        let claimed_at = std::time::Instant::now();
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
            Response::Error { ref code, .. } => {
                // The holder no longer holds it (another admin's decision, or
                // it ran out): off this list too. One still open there is
                // announced again.
                if code != OP_CONFLICT {
                    self.mesh_enrolment.forget(member);
                }
                return Err(Box::new(claimed));
            }
            _ => return Err(mesh_refusal(format!("{holder} did not hand over the join"))),
        };
        // The holder's word is not trusted: the request names this member
        // and its proof is checked again here, when it is signed.
        if request.request.member_id != member {
            return Err(mesh_refusal(format!("{holder} handed over another join")));
        }
        let key = self.check_joiner(&request, admin)?;
        let (before, bundle, entry) = {
            let _edit = self.mesh_edits.lock().await;
            // Sign only while the lease outlasts the delivery: a lease that
            // ran out may be another admin's by now, and two signed
            // versions from one base would fork the policy (#578 review 7).
            if !enroll::may_sign(claimed_at) {
                return Err(refusal(
                    OP_CONFLICT,
                    "the claim on this join ran out before it was signed: approve it again",
                ));
            }
            let before = store.policy().map_err(|e| Box::new(mesh_error(e)))?;
            let (bundle, entry) = self.letting_in(by, member, LetInAs::Member, || {
                store
                    .approve_member(&request, grants, now)
                    .map_err(|e| Box::new(mesh_error(e)))
            })?;
            (before, bundle, entry)
        };
        self.invalidate_mesh_edge();
        let envelope = bundle.policy_envelope.clone();
        let delivered = enroll::call_sent(
            &engine,
            &holder,
            &Request::MeshJoinDeliver {
                member: member.to_string(),
                bundle: Some(bundle),
            },
        )
        .await;
        // Not delivered: take the approval back, so the roster lists no
        // device that holds no certificate (#578 code review 3). A request
        // that left but got no answer may have arrived: it stays, and the
        // holder's word decides.
        let failed = match delivery(delivered) {
            Delivery::Done => None,
            Delivery::Failed(response) => Some(*response),
            Delivery::Unconfirmed(error) => {
                return Err(refusal(
                    &error.code,
                    format!(
                        "the approval was signed but {holder} did not confirm it: \
                         `pu mesh pending` shows whether it is still waiting"
                    ),
                ));
            }
        };
        if let Some(failed) = failed {
            let _edit = self.mesh_edits.lock().await;
            let withdrawn = before
                .ok_or_else(|| MeshError::Policy("this machine has no mesh policy".into()))
                .and_then(|before| {
                    store.withdraw_member(
                        member,
                        &entry.cert_serial,
                        &before,
                        crate::mesh::unix_now(),
                    )
                });
            match withdrawn {
                Ok(_) => self.invalidate_mesh_edge(),
                Err(error) => {
                    tracing::warn!(%error, member, "could not withdraw an undelivered approval");
                }
            }
            return Err(Box::new(failed));
        }
        self.mesh_enrolment.forget(member);
        self.join_audit("join_approve", member);
        Ok((envelope, key))
    }

    /// One decision of `member` at a time on this admin.
    fn deciding(&self, member: &str) -> Result<enroll::Deciding, Refusal> {
        self.mesh_enrolment
            .deciding(member)
            .ok_or_else(|| refusal(OP_CONFLICT, "this join is being decided already"))
    }

    /// The computer holding `member`'s announced join, unless the policy in
    /// force has decided it meanwhile (#578 code review 8).
    fn holder_of(&self, member: &str, now: i64) -> Result<String, Refusal> {
        if self.decided_in_policy(member) {
            self.mesh_enrolment.forget(member);
            return Err(mesh_refusal(format!("{member} was decided already")));
        }
        self.mesh_enrolment
            .holder(member, now)
            .ok_or_else(|| mesh_refusal(format!("no join of {member} is pending")))
    }

    /// Whether the policy in force decided `member`'s announced join: it
    /// lists the member with a certificate it didn't have when the join was
    /// announced (a machine coming back is listed before too), or revoked it.
    fn decided_in_policy(&self, member: &str) -> bool {
        let before = self.mesh_enrolment.announced_serial(member);
        self.mesh_policy().is_some_and(|policy| {
            policy
                .member(member)
                .is_some_and(|entry| before.as_deref() != Some(entry.cert_serial.as_str()))
                || policy
                    .revoked
                    .iter()
                    .any(|r| r.id.as_deref() == Some(member))
        })
    }

    /// `MeshRefuse` on an admin.
    async fn join_refuse(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        member: &str,
    ) -> Result<(), Refusal> {
        let _deciding = self.deciding(member)?;
        let now = now();
        if store
            .pending_decide(member, PendingOutcome::Refused, now)
            .map_err(|e| Box::new(mesh_error(e)))?
        {
            self.mesh_enrolment.decided();
            self.join_audit("join_refuse", member);
            return Ok(());
        }
        let holder = self.holder_of(member, now)?;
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
        self.join_audit("join_refuse", member);
        Ok(())
    }

    /// `MeshJoinDeliver` on the holder: an admin's decision, checked
    /// against this computer's pin and the request it holds.
    async fn join_delivered(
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
                self.check_bundle(store, &entry, &bundle, now).await?;
                PendingOutcome::Approved {
                    bundle: Box::new(bundle),
                }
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
    /// for, and the policy, applied here as any policy is (so a revocation
    /// it carries is acted on, #578 code review 7), lists it.
    async fn check_bundle(
        &self,
        store: &pu_core::mesh::store::MeshStore,
        entry: &pu_core::mesh::store::PendingJoin,
        bundle: &JoinBundle,
        now: i64,
    ) -> Result<(), Refusal> {
        let named =
            Self::bundle_member(store, entry, bundle, now).map_err(|e| Box::new(mesh_error(e)))?;
        // Not newer when it is here already (the hub's push may have won
        // the race); the roster check below decides either way.
        if let Err(refusal) = self.apply_mesh_policy(&bundle.policy_envelope).await {
            tracing::debug!(?refusal, "an approval's policy was not applied");
        }
        let listed = store
            .policy()
            .ok()
            .flatten()
            .and_then(|policy| {
                policy
                    .member(&named.member_id)
                    .map(|m| m.cert_serial == named.serial)
            })
            .unwrap_or(false);
        if !listed {
            return Err(mesh_refusal(
                "the approval's policy does not list the member",
            ));
        }
        Ok(())
    }

    /// The approval's certificate, when it chains to the pinned root for
    /// the member and key `entry` holds.
    fn bundle_member(
        store: &pu_core::mesh::store::MeshStore,
        entry: &pu_core::mesh::store::PendingJoin,
        bundle: &JoinBundle,
        now: i64,
    ) -> Result<pu_core::mesh::root::MemberCert, MeshError> {
        let pinned = store
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this machine is not in a mesh".into()))?;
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
        Ok(named)
    }

    pub(super) fn join_audit(&self, op: &str, member: &str) {
        self.join_audit_by(op, member, None);
    }

    /// [`Self::join_audit`], where the phone `by` said it.
    pub(super) fn join_audit_by(&self, op: &str, member: &str, by: Option<&str>) {
        let by = by.map(|by| format!(" by={}", pu_core::audit::field(by)));
        let me = self
            .mesh_identity()
            .map(|identity| identity.me.member_id)
            .unwrap_or_default();
        self.mesh_audit(format!(
            "session=- event={op} peer={} address=- alpn=- outcome=ok admin={}{}",
            pu_core::audit::field(member),
            pu_core::audit::field(&me),
            by.unwrap_or_default()
        ));
    }
}

/// `grants` with the machine that each reaches named by its ID.
fn grants_by_id(
    store: &pu_core::mesh::store::MeshStore,
    mut grants: Vec<Grant>,
) -> Result<Vec<Grant>, MeshError> {
    if let Some(policy) = store.policy()? {
        for grant in &mut grants {
            grant.to = policy.resolve_end(&grant.to)?;
        }
    }
    Ok(grants)
}

#[cfg(test)]
#[path = "mesh_devices_tests.rs"]
mod tests;

//! The mesh root, membership and signed policy on this daemon (MESH-ROOT,
//! C17–C20). State lives in `~/.pu/mesh/` (`pu_core::mesh::store`); every
//! request here is on the local admin surface.
//!
//! Revocation (C20): applying a policy with new revocations, at once, closes
//! the member's sessions (a hook for MESH-EDGE), takes control of every agent
//! it controls to controller `none` (a C13 takeover: the epoch advances),
//! fails its accepted, unstarted operations with `REVOKED`, and refuses every
//! later request from it with `REVOKED`. Its agents keep running. A
//! revocation that names only a certificate serial is matched to the member
//! holding that serial in the roster. At startup the same steps run again for
//! every revocation in force, so a daemon that stopped between writing a
//! policy and fencing its members finishes the job.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, RwLock};

use pu_core::mesh::policy::{Envelope, Policy, Revoked};
use pu_core::mesh::root::{MemberCert, MeshError};
use pu_core::mesh::store::{MeshStore, WithRecoveryKey};
use pu_core::protocol::{ErrorDetail, Request, Response};

use super::Engine;
use crate::engine_state::codes::{self, RECOVERY_KEY_BEHIND, REVOKED};
use crate::principal::{Grants, Principal, ResolvedProject, peer_key};

/// A refusal: the error reply, boxed (a `Response` is large).
pub(crate) type Refusal = Box<Response>;

/// Principal keys (`peer:<member>`) whose certificates are revoked.
pub(crate) type Revocations = Arc<RwLock<HashSet<String>>>;

pub(crate) fn is_revoked(revocations: &Revocations, principal: &str) -> bool {
    revocations
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(principal)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub(super) fn mesh_error_box(error: MeshError) -> Refusal {
    Box::new(mesh_error(error))
}

/// A refusal that names the member it is about.
fn about_member(code: &str, message: String, member: String) -> Box<Response> {
    let error = Response::Error {
        code: code.into(),
        message,
        detail: None,
    };
    Box::new(error.with_detail(ErrorDetail {
        member_id: Some(member),
        ..Default::default()
    }))
}

pub(super) fn mesh_error(error: MeshError) -> Response {
    let code = match &error {
        MeshError::RecoveryKeyNeeded(_) => codes::RECOVERY_KEY_NEEDED,
        MeshError::FoundingAdminNeeded(_) => codes::FOUNDING_ADMIN_NEEDED,
        MeshError::AdminLimit(_) => codes::ADMIN_LIMIT,
        MeshError::NoRootKey(_) => codes::NO_ROOT_KEY,
        MeshError::TooLarge(_) => codes::POLICY_TOO_LARGE,
        MeshError::Recovery(_) => codes::RECOVERY_KEY_INVALID,
        MeshError::RecoveryOtherMesh => codes::RECOVERY_KEY_OTHER_MESH,
        MeshError::ConfirmAdmins(..) => codes::CONFIRM_ADMINS,
        _ => "MESH",
    };
    let refused = Response::Error {
        code: code.into(),
        message: error.to_string(),
        detail: None,
    };
    match error {
        MeshError::ConfirmAdmins(admins, _) => refused.with_detail(ErrorDetail {
            admins: Some(admins),
            ..Default::default()
        }),
        _ => refused,
    }
}

/// This computer's name for the roster: `PU_COMPUTER_NAME` when set (two
/// computers with the same host name), else the host name.
pub(crate) fn computer_name() -> String {
    if let Ok(name) = std::env::var("PU_COMPUTER_NAME")
        && !name.trim().is_empty()
    {
        return name.trim().to_string();
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]);
            let name = name.trim_end_matches(".local");
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "computer".into())
}

/// Whether the mesh this machine is in removed it: the policy it holds
/// revokes its member ID or certificate.
fn removed(store: &MeshStore, key: &dyn pu_core::identity::MachineIdentity) -> bool {
    let Ok(Some(policy)) = store.policy() else {
        return false;
    };
    let me = key.machine_id();
    let serial = store
        .member_cert()
        .ok()
        .flatten()
        .and_then(|cert| pu_core::mesh::root::serial_of(&cert).ok())
        .unwrap_or_default();
    policy.is_revoked(&me, &serial)
}

/// Whether `grants` still give `member` `push_register`: by the roster's
/// certificate for it, in time, and no local deny ([`Engine::push_grant`]).
fn push_grant_by(grants: &Grants, member: &str) -> crate::push::OwnerGrant {
    use crate::push::OwnerGrant;
    use pu_core::mesh::policy::{Decision, OP_PUSH_REGISTER, ProjectScope, authorize};
    let Some(entry) = grants.policy.member(member) else {
        return OwnerGrant::Withdrawn;
    };
    let expires_at = entry.cert_not_after.unwrap_or(i64::MAX);
    if grants.now >= expires_at {
        return OwnerGrant::Withdrawn;
    }
    match authorize(
        &grants.policy,
        &grants.local,
        &entry.as_cert(&grants.policy.mesh_id, expires_at),
        &grants.me,
        OP_PUSH_REGISTER,
        ProjectScope::None,
        grants.now,
    ) {
        Decision::Allowed => OwnerGrant::Granted,
        Decision::Revoked | Decision::NotGranted => OwnerGrant::Withdrawn,
    }
}

impl Engine {
    /// Where this daemon keeps its mesh state; loads the revocations already
    /// in force. Called once, at startup; [`Self::replay_mesh_revocations`]
    /// finishes their side effects once the engine state is open.
    pub fn init_mesh(&self, pu_dir: &Path) {
        // The machine key signs this computer's policies when it is an
        // admin (MESH-ISSUE.23).
        let store = match self.machine_identity() {
            Some(Ok(key)) => MeshStore::new(pu_dir).with_key(key),
            _ => MeshStore::new(pu_dir),
        };
        // Once per start, never per write (MESH-ISSUE.46).
        if let Err(error) = store.secure_dir() {
            tracing::warn!(%error, "the mesh directory cannot be made private");
        }
        if let Err(error) = store.hear_rivals_again() {
            tracing::warn!(%error, "a mesh policy conflict can't be asked about again");
        }
        match store.policy() {
            Ok(Some(policy)) => {
                self.refuse_members(&revoked_members(&policy.revoked, Some(&policy), None))
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "the mesh policy does not verify"),
        }
        self.mesh_wake.open(pu_core::mesh::store::mesh_dir(pu_dir));
        let _ = self.mesh.set(store);
    }

    /// Sign past releases' preset grants as today's presets, when this computer is
    /// an admin and holds any. Only [`crate::mesh::spread::run`] calls it,
    /// once this computer has caught up with the others or waited long
    /// enough: signing from an older policy makes a conflict with whatever
    /// it missed. False when it failed, to be tried again.
    pub(crate) async fn upgrade_preset_grants(&self) -> bool {
        let Some(store) = self.mesh.get() else {
            return true;
        };
        let _edit = self.mesh_edits.lock().await;
        match store.upgrade_preset_grants(now()) {
            Ok(Some(_)) => {
                self.invalidate_mesh_edge();
                tracing::info!(policy = %self.mesh_policy_rank(), "signed past releases' preset grants as today's presets");
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "past releases' preset grants cannot be signed again");
                return false;
            }
        }
        true
    }

    /// Run the idempotent parts of every revocation in force again (fence
    /// accepted operations, take the member's agents): a daemon that
    /// stopped after writing a revoking policy and before fencing finishes
    /// here, before it admits a request.
    pub async fn replay_mesh_revocations(&self) {
        let Some(Ok(Some(policy))) = self.mesh.get().map(MeshStore::policy) else {
            return;
        };
        for id in revoked_members(&policy.revoked, Some(&policy), None) {
            self.revoke_member(&id).await;
        }
        self.prune_mesh_push();
    }

    /// Drop the push registrations of every mesh member the roster in force
    /// doesn't list (a revocation takes the member off it), and all of them
    /// once this computer is in no mesh (C45: a revoked phone stops getting
    /// previews). An unreadable policy keeps them until it reads again.
    pub(crate) fn prune_mesh_push(&self) {
        let policy = match self.mesh.get().map(MeshStore::policy) {
            None | Some(Ok(None)) => None,
            Some(Ok(Some(policy))) => Some(policy),
            Some(Err(_)) => return,
        };
        let dropped = self.push.retain_members(|member| {
            policy
                .as_ref()
                .is_some_and(|policy| policy.members.iter().any(|entry| entry.id == member))
        });
        if dropped > 0 {
            tracing::info!(
                dropped,
                "dropped push devices of members no longer in the mesh"
            );
        }
    }

    /// Whether `member`, which registered a push device here, has the
    /// `push_register` grant now (C2.3), by the signed policy in force and
    /// this computer's local denies, as its own request would be decided.
    pub(super) fn push_grant(&self, member: &str) -> crate::push::OwnerGrant {
        use crate::push::OwnerGrant;
        // In no mesh, no member has a grant (as `prune_mesh_push`).
        if matches!(
            self.mesh.get().map(MeshStore::policy),
            None | Some(Ok(None))
        ) {
            return OwnerGrant::Withdrawn;
        }
        let Some(grants) = self.peer_grants() else {
            return OwnerGrant::Unknown;
        };
        if is_revoked(&self.revocations, &peer_key(member)) {
            return OwnerGrant::Withdrawn;
        }
        push_grant_by(&grants, member)
    }

    /// Whether `request` is `peer` removing its own push registration, which
    /// needs no grant (C2.3): one it made, or, for a device, its own push ID
    /// even when nothing is registered under it any more (a send without the
    /// grant drops it, and the device still has to hear that it is gone).
    fn removes_own_push(&self, peer: &crate::principal::PeerContext, request: &Request) -> bool {
        let Request::PushUnregister { device_id } = request else {
            return false;
        };
        let member = peer.member_id();
        self.push.registered_by(device_id, member)
            || (peer.cert.kind == pu_core::mesh::root::MemberKind::Device
                && *device_id == crate::principal::device_push_id(member))
    }

    pub(super) fn refuse_members(&self, members: &[String]) {
        self.revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(members.iter().map(|id| peer_key(id)));
    }

    /// Let in again whoever the policy in force lists and no longer revokes:
    /// an added admin's removals end with its role when a founding one that
    /// never heard of them ends that (A13).
    fn admit_members_again(&self, policy: &Policy) {
        self.revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|refused| {
                !policy.members.iter().any(|member| {
                    peer_key(&member.id) == *refused
                        && !policy.is_revoked(&member.id, &member.cert_serial)
                })
            });
    }

    fn mesh_store(&self) -> Result<&MeshStore, Refusal> {
        self.mesh.get().ok_or_else(|| {
            Box::new(Response::Error {
                code: "MESH".into(),
                message: "this daemon has no mesh state home".into(),
                detail: None,
            })
        })
    }

    /// A peer whose certificate is revoked gets `REVOKED` for everything.
    pub(crate) fn refuse_revoked(&self, principal: &Principal) -> Result<(), Refusal> {
        match principal {
            Principal::Peer(_) if is_revoked(&self.revocations, &principal.key()) => {
                Err(Box::new(Response::Error {
                    code: REVOKED.into(),
                    message: "this member's mesh certificate is revoked".into(),
                    detail: None,
                }))
            }
            _ => Ok(()),
        }
    }

    /// Whether `principal` is revoked, checked again on every frame a
    /// stream reads after it opened: a stream holds no reference to the
    /// engine's request path, so this is its fence.
    pub(crate) fn revocation_fence(
        &self,
        principal: &Principal,
    ) -> impl Fn() -> bool + Send + Sync + 'static {
        self.revocation_fence_for(principal.key())
    }

    /// [`Self::revocation_fence`] of the principal whose [`Principal::key`]
    /// is `key`. `local` is never revoked.
    pub(super) fn revocation_fence_for(
        &self,
        key: String,
    ) -> impl Fn() -> bool + Send + Sync + 'static {
        let revocations = self.revocations.clone();
        move || is_revoked(&revocations, &key)
    }

    /// One line in the mesh audit log, off the request path (A3): queued
    /// for the daemon's one audit writer, never a blocking task per line
    /// (MESH-ISSUE.46).
    pub(crate) fn mesh_audit(&self, line: String) {
        let Some(store) = self.mesh.get() else {
            return;
        };
        self.mesh_audit_writer
            .get_or_init(|| AuditWriter::start(store.clone()))
            .push(now(), line);
    }

    /// Wait, at most `within`, until every audit line queued so far is
    /// written (shutdown).
    pub(crate) async fn flush_mesh_audit(&self, within: std::time::Duration) {
        let Some(writer) = self.mesh_audit_writer.get() else {
            return;
        };
        let (done, written) = std::sync::mpsc::sync_channel(1);
        if writer.queue.try_send(AuditItem::Flush(done)).is_err() {
            return;
        }
        let _ = tokio::task::spawn_blocking(move || written.recv_timeout(within)).await;
    }

    /// The version of the policy in force (tests; the audit names its rank).
    #[cfg(test)]
    pub(crate) fn mesh_policy_version(&self) -> Option<u64> {
        self.mesh_policy().map(|policy| policy.version)
    }

    /// Before a recovery-key change (a new admin epoch), hold the newest
    /// policy the hub has: an epoch made from a stale copy would win over,
    /// and drop, everything signed since (MESH-ISSUE.23). With a link up,
    /// ask the hub and wait a few seconds; still behind, refuse, unless the
    /// hub is the machine being `removed`: it has no say in that. Without a
    /// link (no hub, or it is down: the case recovery is for) go ahead.
    async fn catch_up_with_hub(&self, removed: Option<&str>) -> Result<(), Box<Response>> {
        let Some((hub, name)) = self.hub_still_ahead().await else {
            return Ok(());
        };
        if removed == Some(hub.as_str()) {
            return Ok(());
        }
        let message = format!(
            "{name} has newer changes to the mesh that haven't reached this machine: \
             try again. If {name} is lost or won't come back, turn it off and use \
             the key without it: changes this machine hasn't received, such as \
             removing a machine, are then lost."
        );
        Err(about_member(RECOVERY_KEY_BEHIND, message, hub))
    }

    /// The same before this machine makes another an admin, which takes no
    /// key: nothing to do but try again.
    pub(super) async fn catch_up_to_add_admin(&self) -> Result<(), Box<Response>> {
        let Some((hub, name)) = self.hub_still_ahead().await else {
            return Ok(());
        };
        let message = format!(
            "{name} has newer changes to the mesh that haven't reached this machine yet. Try again."
        );
        Err(about_member(codes::HUB_AHEAD, message, hub))
    }

    /// The hub and its name, when it holds a newer policy that doesn't arrive
    /// in time. One noted here as a conflict has arrived: it never replaces
    /// the one in force.
    async fn hub_still_ahead(&self) -> Option<(String, String)> {
        let ahead = || {
            let (hub, theirs) = self.mesh_link().hub_policy()?;
            let newer = self.mesh_policy_rank() < theirs.rank;
            (newer && !self.is_noted_conflict(&theirs.digest)).then_some(hub)
        };
        ahead()?;
        let _ = self.mesh_link().send(crate::mesh::link::Control::PolicyGet);
        let deadline = tokio::time::Instant::now() + CATCH_UP;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            ahead()?;
        }
        let hub = ahead()?;
        let policy = self.mesh_policy();
        let member = policy.as_ref().and_then(|policy| policy.member(&hub));
        let name = member.map_or_else(|| hub.clone(), |member| member.name.clone());
        Some((hub, name))
    }

    /// Before a recovery-key change: refuse when this machine was removed
    /// from the mesh and never heard it. Every machine that answers then
    /// turns it away, so its new admin set would reach none of them. One
    /// that lets it in hands the change on, and with no answer there is
    /// nothing to go by: both go ahead. Nothing to ask with a hub link up.
    /// The machine being `removed` has no say: it isn't asked, and a link to
    /// it settles nothing.
    async fn refuse_if_removed(&self, removed: Option<&str>) -> Result<(), Box<Response>> {
        let (Some(engine), Some(policy)) = (self.mesh_arc(), self.mesh_policy()) else {
            return Ok(());
        };
        if let Some((hub, _)) = self.mesh_link().hub_policy()
            && removed != Some(hub.as_str())
        {
            return Ok(());
        }
        let me = self.member_key()?.machine_id();
        let mut answers: futures_util::stream::FuturesUnordered<_> = policy
            .members
            .iter()
            .filter(|m| m.kind == pu_core::mesh::root::MemberKind::Computer && m.id != me)
            .filter(|m| removed != Some(m.id.as_str()))
            .map(|member| {
                let engine = engine.clone();
                async move {
                    let answer =
                        crate::mesh::enroll::call(&engine, &member.id, &Request::Health).await;
                    let code = match answer {
                        Ok(Response::Error { code, .. }) => Some(code),
                        Ok(_) => None,
                        Err(error) => Some(error.code),
                    };
                    (member, code)
                }
            })
            .collect();
        let deadline = tokio::time::Instant::now() + CATCH_UP;
        let mut removed_by = None;
        while let Ok(Some((member, code))) =
            tokio::time::timeout_at(deadline, futures_util::StreamExt::next(&mut answers)).await
        {
            match code.as_deref() {
                None => return Ok(()),
                Some(REVOKED) => removed_by = Some(member.id.clone()),
                Some(_) => {}
            }
        }
        let Some(member) = removed_by else {
            return Ok(());
        };
        let message = "this machine was removed from the mesh".into();
        Err(about_member(REVOKED, message, member))
    }

    /// Where the policy in force stands in the order policies supersede
    /// each other (MESH-ISSUE.23): what every exchange of policies compares.
    /// The zero rank when there is none.
    pub(crate) fn mesh_policy_rank(&self) -> pu_core::mesh::policy::Rank {
        self.mesh_policy()
            .map(|policy| policy.rank())
            .unwrap_or_default()
    }

    /// Where the signed policy stands, and which one it is (V9).
    pub(crate) fn mesh_standing(&self) -> pu_core::mesh::policy::Standing {
        self.mesh_edge_state()
            .map(|state| state.identity.policy)
            .unwrap_or_default()
    }

    /// Which policy each machine is known to hold (V9).
    pub(crate) fn mesh_spread(&self) -> &crate::mesh::spread::Spread {
        &self.mesh_spread
    }

    /// Whether the policy with `digest` is a conflicting one already noted
    /// here (V9).
    pub(crate) fn is_noted_conflict(&self, digest: &str) -> bool {
        self.mesh
            .get()
            .and_then(|store| store.conflict().ok().flatten())
            .is_some_and(|known| known.lists(digest))
    }

    /// The policy conflict `pu mesh status` and the apps show (V9).
    fn mesh_policy_conflict(&self) -> Option<pu_core::protocol::MeshPolicyConflict> {
        let conflict = self.mesh.get()?.conflict().ok()??;
        // Only what a machine that is no admin here signed: nothing to do.
        if conflict.digests.is_empty() && !conflict.recovery {
            return None;
        }
        let policy = self.mesh_policy()?;
        let signer = policy
            .member(&conflict.signer)
            .map_or(conflict.signer.as_str(), |member| member.name.as_str());
        let admins = self.mesh.get()?.rival_admins().ok().unwrap_or_default();
        let removed: Vec<&str> = admins
            .iter()
            .filter(|admin| admin.removed_there.is_some())
            .map(|admin| {
                let here = policy.member(&admin.member_id).map(|m| m.name.as_str());
                here.or(admin.rival_name.as_deref())
                    .unwrap_or(admin.member_id.as_str())
            })
            .collect();
        let mut removals = if !removed.is_empty() {
            format!(
                "The other side removed {}: that takes effect only when the recovery key settles this.",
                removed.join(", ")
            )
        } else if conflict.recovery {
            "The recovery key settles who is an admin.".to_string()
        } else {
            "The machines either one removed are refused here.".to_string()
        };
        let others = self.mesh.get()?.removed_elsewhere().unwrap_or_default();
        for name in &others {
            removals += &format!(" {}", pu_core::mesh::store::stays_here(name));
        }
        let what = format!(
            "{signer} signed a mesh policy (version {}) that conflicts with the one in force here (version {}): two admins changed the mesh at the same time. {removals}",
            conflict.rank.version, policy.version
        );
        let fix = if conflict.recovery {
            "Run `pu mesh recover` on one admin machine to settle it.".to_string()
        } else {
            let admin = policy.members.iter().find(|member| member.admin);
            let (id, name) = admin.map_or(("<machine>", "<its name>"), |admin| {
                (admin.id.as_str(), admin.name.as_str())
            });
            format!(
                "On one admin machine, make the change that is missing again. If nothing is missing, sign again with `pu mesh rename {id} {name:?}`."
            )
        };
        Some(pu_core::protocol::MeshPolicyConflict {
            signer: conflict.signer,
            version: conflict.rank.version,
            recovery: conflict.recovery,
            // Names in it can be the other side's.
            message: pu_core::mesh::store::printable(&format!("{what} {fix}")),
            admins: (!admins.is_empty()).then_some(admins),
        })
    }

    /// Start the mesh listener if this computer is in a mesh (daemon start;
    /// create and join start it too, leave stops it).
    pub fn start_mesh_edge(self: &Arc<Self>) {
        let _ = self.mesh_self.set(Arc::downgrade(self));
        self.watch_kept_update();
        self.refresh_mesh_edge();
        self.start_mesh_link();
        crate::mesh::join::resume(self);
    }

    /// This machine's own join, while it waits (V8).
    pub(crate) fn mesh_join_wait(&self) -> &crate::mesh::join::JoinWait {
        &self.mesh_join_wait
    }

    /// Tell `SubscribeMesh` where this machine's own join stands (V8).
    pub(crate) fn mesh_joining_changed(&self) {
        let joining = self
            .mesh_store_if_any()
            .and_then(|store| store.joining().ok().flatten())
            .map(|joining| Box::new(joining.report()));
        self.mesh_monitor.set_joining(joining);
    }

    /// `MeshJoin` (V8): the join once another machine holds it, or why not.
    pub(super) async fn mesh_join(&self, code: String) -> Response {
        let Some(engine) = self.mesh_arc() else {
            return Response::error("MESH", "the mesh edge is not running");
        };
        match crate::mesh::join::start(engine, code).await {
            Ok(joining) => Response::MeshJoinResult { joining },
            Err(failure) => failure.into(),
        }
    }

    /// The machine key to join a mesh with. A machine still in a mesh is
    /// refused, unless that mesh removed it: it then leaves, and gets a new
    /// key, since the removed one is barred for good (V8).
    pub(crate) async fn identity_to_join(
        &self,
    ) -> Result<Arc<dyn pu_core::identity::MachineIdentity>, crate::mesh::join::Failure> {
        use crate::mesh::join::Failure;
        let failed = |error: MeshError| Failure {
            code: "MESH",
            message: error.to_string(),
        };
        let store = self.mesh_store().map_err(|refusal| Failure {
            code: "MESH",
            message: format!("{refusal:?}"),
        })?;
        let key = self.member_key();
        if let Some(root) = store.pinned_root().map_err(failed)? {
            if !key.as_ref().is_ok_and(|key| removed(store, key.as_ref())) {
                let mesh = pu_core::mesh::root::mesh_id_of_root(&root).map_err(failed)?;
                return Err(Failure {
                    code: "ALREADY_IN_MESH",
                    message: format!(
                        "this machine is already in mesh {mesh}: run `pu mesh leave` first"
                    ),
                });
            }
            if let Response::Error { message, .. } = self
                .handle_mesh(Request::MeshLeave { forget_root: false })
                .await
            {
                return Err(Failure {
                    code: "MESH",
                    message,
                });
            }
            tracing::info!("this machine was removed from its mesh: it left it to join again");
            return self.renew_machine_identity(None).await;
        }
        match key {
            Ok(key) => Ok(key),
            Err(_) if self.machine_identity_lost() => self.renew_machine_identity(None).await,
            Err(refusal) => Err(Failure {
                code: "MESH",
                message: match *refusal {
                    Response::Error { message, .. } => message,
                    other => format!("{other:?}"),
                },
            }),
        }
    }

    /// An admin approved this machine's own join: pin the root the code
    /// named and take the membership. `false` when the join was cancelled
    /// meanwhile.
    pub(crate) async fn join_approved(
        &self,
        joining: &pu_core::mesh::store::Joining,
        bundle: &pu_core::mesh::join::JoinBundle,
    ) -> Result<bool, MeshError> {
        {
            let _edit = self.mesh_edits.lock().await;
            let store = self
                .mesh_store_if_any()
                .ok_or_else(|| MeshError::Key("this daemon has no mesh state home".into()))?;
            if store
                .joining()?
                .is_none_or(|now| now.hint != joining.hint || !now.is_waiting())
            {
                return Ok(false);
            }
            let root = pu_core::mesh::root::from_pem("CERTIFICATE", &bundle.root_cert_pem)?;
            if pu_core::mesh::invite::root_sha256(&root) != joining.root_sha256 {
                return Err(MeshError::Certificate(
                    "it names another mesh than the code".into(),
                ));
            }
            let (_, spki) = joining.request.verify_key()?;
            store.join(
                bundle,
                &spki,
                Some((&joining.via, &joining.endpoints)),
                now(),
            )?;
            if let Ok(Some(policy)) = store.policy() {
                self.refuse_members(&revoked_members(&policy.revoked, Some(&policy), None));
            }
            self.refresh_mesh_edge();
        }
        self.mesh_spread.retry_now();
        self.mesh_joining_changed();
        Ok(true)
    }

    fn refresh_mesh_edge(&self) {
        self.invalidate_mesh_edge();
        let Some(engine) = self.mesh_self.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let mut listener = self
            .mesh_listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if listener.is_some() {
            return;
        }
        let Ok(identity) = self.mesh_identity() else {
            return;
        };
        let discovery = self.start_mesh_discovery(&identity);
        match crate::mesh::edge::ListenConfig::configured() {
            Ok(Some(config)) => {
                *listener = Some(crate::mesh::edge::Listener::start(
                    engine,
                    config,
                    discovery.map(|discovery| crate::mesh::edge::Advertising {
                        discovery,
                        member_id: identity.me.member_id.clone(),
                        mesh_hash: crate::mesh::discovery::mesh_hash(&identity.trust.mesh_id),
                    }),
                ));
            }
            Ok(None) => tracing::info!("the mesh listener is off (PU_MESH_LISTEN=off)"),
            Err(error) => tracing::error!(%error, "the mesh listener cannot start"),
        }
    }

    /// Browse for this mesh's members (C23), unless `PU_MESH_DISCOVERY=off`
    /// or the system responder is unavailable (explicit peers still work).
    fn start_mesh_discovery(
        &self,
        identity: &crate::mesh::Identity,
    ) -> Option<Arc<crate::mesh::discovery::Discovery>> {
        let mut slot = self
            .mesh_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(discovery) = slot.as_ref() {
            return Some(discovery.clone());
        }
        if std::env::var("PU_MESH_DISCOVERY").is_ok_and(|value| value == "off") {
            tracing::info!("mesh discovery is off (PU_MESH_DISCOVERY=off)");
            return None;
        }
        let hash = crate::mesh::discovery::mesh_hash(&identity.trust.mesh_id);
        // Only members of the roster in force are kept (review #6).
        let store = self.mesh.get()?.clone();
        let admit: crate::mesh::discovery::Admit = Arc::new(move |member_id: &str| {
            store
                .policy()
                .ok()
                .flatten()
                .is_some_and(|policy| policy.member(member_id).is_some())
        });
        match crate::mesh::discovery::Discovery::start(hash, admit) {
            Ok(discovery) => {
                let discovery = Arc::new(discovery);
                *slot = Some(discovery.clone());
                Some(discovery)
            }
            Err(error) => {
                tracing::warn!(%error, "mesh discovery cannot start; explicit peers still work");
                None
            }
        }
    }

    /// Stop listening and close every session (`pu mesh leave`).
    fn stop_mesh_edge(&self) {
        self.invalidate_mesh_edge();
        self.mesh_listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.mesh_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.mesh_sessions
            .close_all(crate::engine_state::codes::NOT_IN_MESH);
        self.mesh_routes.close_all();
        self.mesh_hub_links.close_all();
        self.mesh_splices.close_all();
    }

    fn mesh_session_list(&self) -> Vec<pu_core::protocol::MeshSession> {
        self.mesh_sessions
            .list()
            .into_iter()
            .map(|info| pu_core::protocol::MeshSession {
                member_id: info.member_id,
                direction: match info.direction {
                    crate::mesh::sessions::Direction::Inbound => "inbound".into(),
                    crate::mesh::sessions::Direction::Outbound => "outbound".into(),
                },
                address: info.address,
                opened_at: info.opened_at,
                route: Some(info.route.to_string()),
            })
            .collect()
    }

    fn mesh_listening(&self) -> Vec<String> {
        self.mesh_listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|listener| {
                listener
                    .listening()
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The member ID `member` names in the roster in force (an ID, or a
    /// name one member alone has).
    pub(crate) fn resolve_member(&self, member: &str) -> Result<String, Refusal> {
        let policy = self
            .mesh_store()?
            .policy()
            .map_err(mesh_error_box)?
            .ok_or_else(|| {
                Box::new(Response::Error {
                    code: crate::engine_state::codes::NOT_IN_MESH.into(),
                    message: "this machine is not in a mesh".into(),
                    detail: None,
                })
            })?;
        policy
            .resolve_member(member, "name")
            .map(|entry| entry.id.clone())
            .map_err(mesh_error_box)
    }

    /// Where `member_id` may be reached (C23, C38): explicit peers, DNS-SD,
    /// then the addresses the hub reports for it (LANP-checked here, and
    /// never the observed one, ruling 6) as direct candidates; and the
    /// hub's own addresses, for a spliced session, when the policy names a
    /// hub other than this computer (the hub itself is reached directly at
    /// its addresses).
    pub(crate) async fn mesh_candidates(&self, member_id: &str) -> crate::mesh::route::Candidates {
        #[cfg(test)]
        self.mesh_resolutions
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut direct = self.mesh_direct_candidates(member_id).await;
        let reported: Vec<String> = if self.is_mesh_hub() {
            self.mesh_hub_links.presence()
        } else {
            self.mesh_link.presence()
        }
        .into_iter()
        .filter(|entry| entry.member_id == member_id)
        .flat_map(|entry| entry.addresses)
        .collect();
        // Read once, not on every call (MESH-ISSUE.40).
        let mesh_port = *self.mesh_port.get_or_init(|| {
            pu_core::config::load_global_agent_settings()
                .ok()
                .and_then(|settings| settings.mesh_port)
                .unwrap_or(crate::mesh::edge::DEFAULT_PORT)
        });
        for address in crate::mesh::link::dialable(&reported, mesh_port) {
            if !direct.contains(&address) {
                direct.push(address);
            }
        }
        let mut hub = Vec::new();
        // The hub reaches a linked member through its own front door: the
        // splice asks the member to dial back, like any client's (C34).
        if self.is_mesh_hub() && self.mesh_hub_links.is_linked(member_id) {
            hub = self
                .mesh_listening()
                .iter()
                .filter_map(|address| address.parse().ok())
                .collect();
            return crate::mesh::route::Candidates { direct, hub };
        }
        let me = self
            .mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id);
        if let Some(policy) = self.mesh_policy()
            && let Some(hub_id) = &policy.hub
            && Some(hub_id) != me.as_ref()
        {
            let mut resolved = Vec::new();
            for address in &policy.hub_addresses {
                // At most 2 s per name (ruling f).
                if let Ok(Ok(found)) = tokio::time::timeout(
                    crate::mesh::link::LOOKUP_DEADLINE,
                    tokio::net::lookup_host(address.as_str()),
                )
                .await
                {
                    resolved.extend(found.filter(|a| !a.ip().is_unspecified()));
                }
            }
            if hub_id == member_id {
                // The hub answers its own name at its front door.
                for address in resolved {
                    if !direct.contains(&address) {
                        direct.push(address);
                    }
                }
            } else {
                hub = resolved;
            }
        }
        crate::mesh::route::Candidates { direct, hub }
    }

    /// The addresses to dial `member_id` at (C23): the kept ones first, each
    /// resolved and held to the address rule, then those DNS-SD found for
    /// this mesh.
    async fn mesh_direct_candidates(&self, member_id: &str) -> Vec<std::net::SocketAddr> {
        let hints = self
            .mesh
            .get()
            .and_then(|store| store.peers().ok())
            .unwrap_or_default();
        let mut candidates = Vec::new();
        for address in hints
            .into_iter()
            .filter(|hint| hint.member_id == member_id)
            .flat_map(|hint| hint.addresses)
        {
            let lookup = tokio::time::timeout(
                crate::mesh::link::LOOKUP_DEADLINE,
                tokio::net::lookup_host(address.as_str()),
            )
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("no DNS answer within 2 s")));
            match lookup {
                Ok(resolved) => {
                    candidates.extend(resolved.filter(|resolved| {
                        pu_core::mesh::address::ip_class(resolved.ip()).is_some()
                    }))
                }
                Err(error) => {
                    tracing::debug!(%address, %error, "a mesh peer address does not resolve")
                }
            }
        }
        let discovered = self
            .mesh_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|discovery| discovery.candidates(member_id))
            .unwrap_or_default();
        for address in discovered {
            if !candidates.contains(&address) {
                candidates.push(address);
            }
        }
        candidates.dedup();
        candidates
    }

    /// The session to `member` (an ID or roster name), dialled over its
    /// kept addresses if none is open (C22, C23).
    pub(crate) async fn mesh_route(
        self: &Arc<Self>,
        member: &str,
    ) -> Result<Arc<crate::mesh::route::Route>, crate::mesh::peer::PeerError> {
        let member_id = self
            .resolve_member(member)
            .map_err(|refusal| match *refusal {
                Response::Error {
                    code,
                    message,
                    detail: _,
                } => crate::mesh::peer::PeerError::new(&code, message),
                other => crate::mesh::peer::PeerError::new("MESH", format!("{other:?}")),
            })?;
        // A live session needs no candidates, so no DNS (ruling f,
        // MESH-ISSUE.40): a direct one always, a hub one until its next
        // try at a direct route is due.
        if let Some(route) = self
            .mesh_routes
            .open_settled(&member_id, Default::default())
            && self.admit_peer(&route.session.peer).is_ok()
        {
            return Ok(route);
        }
        let candidates = self.mesh_candidates(&member_id).await;
        if candidates.is_empty() {
            return Err(crate::mesh::peer::PeerError::new(
                crate::engine_state::codes::PEER_UNREACHABLE,
                format!(
                    "no address is known for {member_id}: it is not seen on this network; add one with `pu mesh peer add`"
                ),
            ));
        }
        self.mesh_routes
            .route(self, &member_id, candidates, Default::default())
            .await
    }

    /// The outbound mesh sessions (C22).
    pub(crate) fn mesh_routes(&self) -> &crate::mesh::route::Routes {
        &self.mesh_routes
    }

    /// Use `key` as this computer's machine key (tests).
    #[cfg(test)]
    pub(crate) fn set_machine_identity_for_test(
        &self,
        key: Arc<dyn pu_core::identity::MachineIdentity>,
    ) {
        self.set_machine_identity(Ok(key));
    }

    /// The memory everything held for the mesh's members is charged to.
    pub(crate) fn mesh_budget(&self) -> &pu_transport::budget::Budget {
        &self.mesh_budget
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_mesh_budget(&mut self, budget: pu_transport::budget::Budget) {
        self.mesh_budget = budget;
    }

    /// The live mesh sessions (C22).
    pub(crate) fn mesh_sessions(&self) -> &Arc<crate::mesh::sessions::Sessions> {
        &self.mesh_sessions
    }

    /// Whether phones and tablets can connect here: on the mesh listener
    /// (`pu-device/3` is always offered on it) or through the hub, which this
    /// computer dials back for them (C34). Or why they can't.
    pub(crate) fn mesh_device_access(&self) -> pu_core::protocol::MeshDeviceAccess {
        let offered =
            !self.mesh_listening().is_empty() || self.mesh_link.dial_back_target().is_some();
        pu_core::protocol::MeshDeviceAccess {
            offered,
            reason: (!offered).then(|| "the mesh port isn't open".to_string()),
            sessions: u32::try_from(self.mesh_device_sessions.count()).unwrap_or(u32::MAX),
        }
    }

    /// The live device sessions (C45).
    pub(crate) fn mesh_device_sessions(&self) -> &Arc<crate::mesh::device::DeviceSessions> {
        &self.mesh_device_sessions
    }

    /// The mesh monitor (tests).
    #[cfg(test)]
    pub(crate) fn mesh_monitor_for_test(&self) -> &Arc<crate::mesh::monitor::Monitor> {
        &self.mesh_monitor
    }

    /// Subscribe to every roster computer's state (C44, `SubscribeMesh`).
    pub(crate) fn subscribe_mesh(self: &Arc<Self>) -> crate::mesh::monitor::Subscription {
        // The snapshot's pending list is read now, not trusted from the
        // last change (ruling 31).
        self.mesh_pending_changed();
        // And its own join (V8).
        self.mesh_joining_changed();
        // And the project settings it serves (MESH-PROJ.6).
        self.project_settings_told();
        // And the admins (plan A24).
        self.mesh_admins_changed();
        self.mesh_monitor.subscribe(self)
    }

    /// Who the hub reports online now, from this computer's link or, on
    /// the hub, its own links (C36); empty without either.
    pub(crate) fn mesh_presence_now(&self) -> Vec<pu_core::protocol::PresenceEntry> {
        if self.is_mesh_hub() {
            self.mesh_hub_links.presence()
        } else {
            self.mesh_link.presence()
        }
    }

    /// The member's `address:port` on a direct session with it: this
    /// computer's outbound one, else one the member dialled in on (C44,
    /// MESH-ISSUE.54). A session through the hub has no address of the
    /// member's.
    pub(crate) fn mesh_member_address(&self, member_id: &str) -> Option<String> {
        use crate::mesh::sessions::{Direction, RouteKind};
        let sessions: Vec<_> = self
            .mesh_sessions
            .list()
            .into_iter()
            .filter(|session| session.member_id == member_id && session.route == RouteKind::Direct)
            .collect();
        [Direction::Outbound, Direction::Inbound]
            .into_iter()
            .find_map(|direction| {
                sessions
                    .iter()
                    .find(|session| session.direction == direction)
            })
            .map(|session| session.address.clone())
    }

    /// The mesh store, when the daemon has one (it may hold no mesh).
    pub(crate) fn mesh_store_if_any(&self) -> Option<&MeshStore> {
        self.mesh.get()
    }

    /// This computer's member ID when it is an admin (in the admin set),
    /// else `None`: only an admin's refusals carry a grant hint (C43
    /// ruling 7).
    pub(crate) fn mesh_admin_member_id(&self) -> Option<String> {
        if !self.mesh_is_admin() {
            return None;
        }
        self.mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id)
    }

    /// What this computer may call on `member` by the signed policy in
    /// force (C43): a hint, never a decision.
    pub(crate) fn mesh_effective_grants(&self, member: &str) -> Response {
        let state = match self.mesh_edge_state() {
            Ok(state) => state,
            Err(refusal) => return *refusal,
        };
        let policy = &state.policy;
        let target = match policy.resolve_member(member, "name") {
            Ok(entry) => entry.id.clone(),
            Err(error) => return mesh_error(error),
        };
        // This computer's own certificate, as a session presents it: one
        // the policy does not list (newer than it) gets what `authorize`
        // gives it, the default reads.
        let now = now();
        let from = match self.mesh.get().map(|store| store.own_member(now)) {
            Some(Ok(Some(cert))) => cert,
            Some(Err(error)) => return mesh_error(error),
            _ => {
                return Response::error(
                    crate::engine_state::codes::NOT_IN_MESH,
                    "this machine is not in a mesh",
                );
            }
        };
        match pu_core::mesh::policy::effective_grants(policy, &from, &target, now) {
            None => Response::MeshEffectiveGrantsResult {
                member_id: target,
                all: true,
                ops: Vec::new(),
            },
            Some(ops) => Response::MeshEffectiveGrantsResult {
                member_id: target,
                all: false,
                ops,
            },
        }
    }

    /// What this computer presents and trusts in a mesh session:
    /// `NOT_IN_MESH` without a membership.
    pub(crate) fn mesh_identity(&self) -> Result<crate::mesh::Identity, Refusal> {
        self.mesh_edge().map(|(identity, _)| identity)
    }

    /// The session identity and the TLS server configuration, kept until
    /// the mesh state changes ([`Self::invalidate_mesh_edge`]) or the
    /// certificate expires, so an accept reads and verifies nothing
    /// (review #3).
    pub(crate) fn mesh_edge(
        &self,
    ) -> Result<(crate::mesh::Identity, Arc<rustls::ServerConfig>), Refusal> {
        self.mesh_edge_state()
            .map(|state| (state.identity, state.server))
    }

    /// What the edge presents: [`Self::mesh_edge`], `pu-enroll/1`'s
    /// configuration (C46) and `pu-device/3`'s (C45).
    pub(crate) fn mesh_edge_state(&self) -> Result<crate::mesh::EdgeState, Refusal> {
        let mut cache = self
            .mesh_edge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(state) = cache.as_ref()
            && now() < state.expires_at
        {
            return Ok(state.clone());
        }
        let (identity, expires_at, policy) = self.load_mesh_identity()?;
        let server = crate::mesh::edge::server_config(
            &identity.trust,
            &identity.me,
            crate::mesh::edge::system_clock(),
        )
        .map(Arc::new)
        .map_err(|error| {
            Box::new(Response::Error {
                code: "MESH".into(),
                message: format!("the mesh TLS configuration failed: {error}"),
                detail: None,
            })
        })?;
        let enrol = crate::mesh::edge::enrol_config(
            &identity.trust,
            &identity.me,
            crate::mesh::edge::system_clock(),
        )
        .map(Arc::new)
        .map_err(|error| {
            Box::new(Response::Error {
                code: "MESH".into(),
                message: format!("the mesh enrolment TLS configuration failed: {error}"),
                detail: None,
            })
        })?;
        let device = crate::mesh::edge::device_config(
            &identity.trust,
            &identity.me,
            crate::mesh::edge::system_clock(),
        )
        .map(Arc::new)
        .map_err(|error| {
            Box::new(Response::Error {
                code: "MESH".into(),
                message: format!("the mesh device TLS configuration failed: {error}"),
                detail: None,
            })
        })?;
        let state = crate::mesh::EdgeState {
            identity,
            server,
            enrol,
            device,
            expires_at,
            policy,
        };
        *cache = Some(state.clone());
        Ok(state)
    }

    /// Forget the cached session identity: the mesh state changed.
    pub(crate) fn invalidate_mesh_edge(&self) {
        *self
            .mesh_edge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.mesh_changed.send_modify(|generation| *generation += 1);
    }

    /// Told of every change of the mesh state (C35, C36).
    pub(crate) fn mesh_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.mesh_changed.subscribe()
    }

    /// The verified policy in force, if any.
    pub(crate) fn mesh_policy(&self) -> Option<Arc<Policy>> {
        self.mesh_edge_state().ok().map(|state| state.policy)
    }

    /// The signed envelope of the policy in force, to hand on (C36).
    pub(crate) fn mesh_envelope(&self) -> Option<Envelope> {
        self.mesh.get()?.envelope().ok()?
    }

    /// Whether the policy in force names this computer the hub (C33).
    pub(crate) fn is_mesh_hub(&self) -> bool {
        // From the cached edge state: no disk read (ruling d).
        self.mesh_edge_state().is_ok_and(|state| {
            state.policy.hub.as_deref() == Some(state.identity.me.member_id.as_str())
        })
    }

    /// The hub asked this computer to connect back for a splice (C34):
    /// admit it under this edge's C25 caps by the client's address (ruling
    /// 7), connect to the hub, prove the link with the preamble, then
    /// answer the client's handshake as a server.
    pub(crate) fn dial_back(self: &Arc<Self>, splice: String, source: String) {
        // A hub repeating a splice gets nothing (C39 case 9).
        if !self.mesh_link.first_dial_back(&splice) {
            tracing::warn!(%splice, "the hub asked twice for one splice; ignored");
            return;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            use crate::engine_state::codes::{PEER_BUSY, PEER_UNREACHABLE};
            use crate::mesh::link::Control;
            let refuse = |code: &str| {
                let _ = engine.mesh_link.send(Control::DialBackRefused {
                    splice: splice.clone(),
                    code: code.to_string(),
                });
            };
            // Every failure tells the hub, so it frees the slot and closes
            // the client at once (P4 gate).
            let Ok(source) = source.parse::<std::net::SocketAddr>() else {
                refuse(PEER_UNREACHABLE);
                return;
            };
            let accepting = self_accepting(&engine);
            let handshake = match accepting.admit_dial_back(source) {
                Ok(handshake) => handshake,
                Err(why) => {
                    engine.mesh_audit(format!(
                        "session=- event=refuse peer=- address={source} alpn=- outcome=error:PEER_BUSY:{why}"
                    ));
                    refuse(PEER_BUSY);
                    return;
                }
            };
            let (Some((hub, address, key)), Ok(identity)) =
                (engine.mesh_link.dial_back_target(), engine.mesh_identity())
            else {
                refuse(PEER_UNREACHABLE);
                return;
            };
            let connect = tokio::time::timeout(
                crate::mesh::edge::FRONT_DOOR_DEADLINE,
                tokio::net::TcpStream::connect(address),
            )
            .await;
            let Ok(Ok(mut tcp)) = connect else {
                refuse(PEER_UNREACHABLE);
                return;
            };
            let line = crate::mesh::hub::splice::preamble(
                &key,
                &splice,
                &identity.me.member_id,
                &identity.trust.mesh_id,
            );
            use tokio::io::AsyncWriteExt as _;
            if tcp.write_all(line.as_bytes()).await.is_err() {
                refuse(PEER_UNREACHABLE);
                return;
            }
            crate::mesh::edge::serve_spliced(tcp, source, hub, accepting, handshake).await;
        });
    }

    /// A target refused a dial-back under its C25 caps (ruling 7): its
    /// client is closed with nothing sent.
    pub(crate) fn splice_refused(&self, splice: &str, code: &str) {
        tracing::debug!(%splice, %code, "a dial-back was refused");
        self.mesh_splices.refused(splice);
    }

    /// The splices waiting for a dial-back, and the live ones (C34).
    pub(crate) fn mesh_splices(&self) -> &crate::mesh::hub::Splices {
        &self.mesh_splices
    }

    /// Keep `listener` as this daemon's mesh listener (tests start their
    /// own on loopback).
    /// What `start_mesh_edge` records at daemon start, without its
    /// listener: work this computer starts on its own (the hub's project
    /// settings push) reaches the engine.
    #[cfg(test)]
    pub(crate) fn set_mesh_self_for_test(self: &Arc<Self>) {
        let _ = self.mesh_self.set(Arc::downgrade(self));
    }

    #[cfg(test)]
    pub(crate) fn set_mesh_listener_for_test(&self, listener: crate::mesh::edge::Listener) {
        *self
            .mesh_listener
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(listener);
    }

    /// This member's link to the hub (C35).
    pub(crate) fn mesh_link(&self) -> &crate::mesh::link::LinkState {
        &self.mesh_link
    }

    /// The hub's links (C35).
    pub(crate) fn mesh_hub_links(&self) -> &crate::mesh::link::HubLinks {
        &self.mesh_hub_links
    }

    /// The edge addresses this computer is bound to, `ip:port`.
    pub(crate) fn mesh_listening_addresses(&self) -> Vec<String> {
        self.mesh_listening()
    }

    /// The virtual machine sockets that could not be bound (C41).
    pub(crate) fn unbound_machine_sockets(&self) -> Vec<pu_core::protocol::UnboundMachineSocket> {
        self.unbound_machine_sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_unbound_machine_sockets(
        &self,
        unbound: Vec<pu_core::protocol::UnboundMachineSocket>,
    ) {
        *self
            .unbound_machine_sockets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = unbound;
    }

    fn mesh_hub_status(&self) -> Option<pu_core::protocol::MeshHubStatus> {
        let hub = self.mesh_policy()?.hub.clone()?;
        let is_hub = self.is_mesh_hub();
        let linked = self
            .mesh_link
            .linked()
            .filter(|(linked_hub, _)| *linked_hub == hub);
        Some(pu_core::protocol::MeshHubStatus {
            member_id: hub,
            is_hub,
            linked: linked.is_some(),
            since: linked.map(|(_, since)| since),
        })
    }

    /// Start the member's link and the hub's handover watch, once (C35).
    fn start_mesh_link(self: &Arc<Self>) {
        if self.mesh_link_task.set(()).is_err() {
            return;
        }
        if let Ok(settings) = pu_core::config::load_global_agent_settings() {
            self.mesh_splices
                .set_limits(crate::mesh::hub::splice::SpliceLimits::from_settings(
                    &settings.mesh_hub_limits,
                ));
        }
        tokio::spawn(crate::mesh::link::run(Arc::downgrade(self)));
        tokio::spawn(crate::mesh::spread::run(Arc::downgrade(self)));
        tokio::spawn(crate::mesh::enroll::upkeep(Arc::downgrade(self)));
        tokio::spawn(super::mirror::upkeep(Arc::downgrade(self)));
        tokio::spawn(super::mesh_role::run(Arc::downgrade(self)));
        // A hub that stops being the hub hands its links the new policy,
        // then closes them (ruling 11).
        let engine = Arc::downgrade(self);
        let mut changed = self.mesh_changes();
        tokio::spawn(async move {
            while changed.changed().await.is_ok() {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                if !engine.is_mesh_hub() && !engine.mesh_hub_links.presence().is_empty() {
                    tokio::time::sleep(crate::mesh::link::HANDOVER_GRACE).await;
                    if !engine.is_mesh_hub() {
                        engine.mesh_hub_links.close_all();
                        engine.mesh_splices.close_all();
                    }
                }
            }
        });
    }

    fn load_mesh_identity(&self) -> Result<(crate::mesh::Identity, i64, Arc<Policy>), Refusal> {
        let store = self.mesh_store()?;
        let not_in_mesh = || {
            Box::new(Response::Error {
                code: crate::engine_state::codes::NOT_IN_MESH.into(),
                message: "this machine is not in a mesh".into(),
                detail: None,
            })
        };
        let (Some(root_der), Some(cert_der), Some(policy)) = (
            store.pinned_root().map_err(mesh_error_box)?,
            store.member_cert().map_err(mesh_error_box)?,
            store.policy().map_err(mesh_error_box)?,
        ) else {
            return Err(not_in_mesh());
        };
        let me = store
            .own_member(now())
            .map_err(mesh_error_box)?
            .ok_or_else(not_in_mesh)?;
        // The signed policy's own rank and digest: revocations carried
        // beside it are this machine's alone.
        let signed = store
            .envelope()
            .map_err(mesh_error_box)?
            .ok_or_else(not_in_mesh)?;
        let standing = signed.standing().map_err(mesh_error_box)?;
        Ok((
            crate::mesh::Identity {
                trust: crate::mesh::verify::Trust {
                    root_der,
                    mesh_id: policy.mesh_id.clone(),
                },
                me: crate::mesh::edge::Credentials {
                    cert_der,
                    member_id: me.member_id,
                    key: self.member_key()?,
                },
                policy: standing,
            },
            me.expires_at,
            Arc::new(policy),
        ))
    }

    /// Whether a peer whose certificate verified may hold a session (C22
    /// step 4): only a member the roster in force lists with this
    /// certificate, never a revoked member or certificate. A certificate
    /// alone admits no one (MESH-ISSUE.23: a removed admin may still hold
    /// the root key that issues them). Unreadable mesh state refuses.
    pub(crate) fn admit_peer(&self, cert: &MemberCert) -> Result<(), Refusal> {
        let principal = Principal::Peer(crate::principal::PeerContext::new(cert.clone()));
        self.refuse_revoked(&principal)?;
        let policy = self
            .mesh_store()?
            .policy()
            .map_err(mesh_error_box)?
            .ok_or_else(|| {
                Box::new(Response::Error {
                    code: crate::engine_state::codes::NOT_IN_MESH.into(),
                    message: "this machine is not in a mesh".into(),
                    detail: None,
                })
            })?;
        if policy.mesh_id != cert.mesh_id {
            return Err(Box::new(Response::Error {
                code: crate::engine_state::codes::PEER_IDENTITY.into(),
                message: "this member certificate belongs to another mesh".into(),
                detail: None,
            }));
        }
        if policy.is_revoked(&cert.member_id, &cert.serial) {
            return Err(Box::new(Response::Error {
                code: REVOKED.into(),
                message: "this mesh certificate is revoked".into(),
                detail: None,
            }));
        }
        if !policy.lists(&cert.member_id, &cert.serial) {
            return Err(Box::new(Response::Error {
                code: crate::engine_state::codes::PEER_IDENTITY.into(),
                message: format!("{} is not in this machine's roster", cert.member_id),
                detail: None,
            }));
        }
        Ok(())
    }

    /// The synchronous half of a revocation: refuse `member_id` from now
    /// on, then close its sessions (both ways) with `REVOKED`.
    pub(crate) fn revoke_now(&self, member_id: &str) {
        self.mark_revoked(member_id);
        let closed = self.mesh_sessions.close_member(member_id, REVOKED);
        if closed > 0 {
            tracing::info!(member_id, closed, "closed a revoked member's mesh sessions");
        }
    }

    /// Refuse `member_id` from now on (the first step of a revocation).
    pub(crate) fn mark_revoked(&self, member_id: &str) {
        self.revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(peer_key(member_id));
    }

    /// Revoke `member_id` here as an applied policy would (tests).
    #[cfg(test)]
    pub(crate) async fn revoke_for_test(&self, member_id: &str) {
        self.revoke_member(member_id).await;
    }

    /// Whether `principal` may call `request` now: `REVOKED` first (C20),
    /// then, for a peer, the signed policy in force, read fresh for this
    /// request with this computer's member ID and the request's project
    /// (MESH-ISSUE.24). Unreadable mesh state refuses a peer (fail closed).
    /// C45 (Rev 2.8.5 ruling 25): whether `principal` may call `op` on
    /// `project_id` by the signed policy in force. `Ok`, or `not_granted`
    /// (`REVOKED`, `CERT_EXPIRED`) with C43's detail. A local client may
    /// call anything.
    /// What the device `principal` may do here (C2.1, `DeviceGrants`), each
    /// part a [`Self::check_grant`]: terminals by `attach` and `input` on
    /// some project and on none, management by `create_worktree`, Home by
    /// `machine_home`, push by `push_register`, updating this machine by
    /// `daemon_update`. A revoked device, an expired
    /// certificate or an unreadable policy answers that refusal instead.
    pub(crate) fn device_grants_report(&self, principal: &Principal) -> Response {
        use pu_core::protocol::{ConversationAccess, DeviceAccess, DeviceGrantsReport};
        if principal.device_member_id().is_none() {
            return Response::error(
                crate::principal::NOT_GRANTED,
                "DeviceGrants is answered for a device only",
            );
        }
        if let Err(refusal) = self.refuse_revoked(principal) {
            return *refusal;
        }
        if self.peer_grants().is_none() {
            return crate::principal::Denied::PolicyUnavailable.into_response();
        }
        let granted = |op: &str, any_project: bool| {
            matches!(
                self.check_grant(principal, op, None, any_project),
                Response::Ok
            )
        };
        let access = |any_project: bool| match (
            granted("attach", any_project),
            granted("input", any_project),
        ) {
            (true, true) => DeviceAccess::Control,
            (true, false) => DeviceAccess::View,
            (false, _) => DeviceAccess::Off,
        };
        let terminals = access(true);
        Response::DeviceGrants(DeviceGrantsReport {
            terminals,
            machine_terminals: access(false),
            conversations: match terminals {
                DeviceAccess::Off => ConversationAccess::Off,
                DeviceAccess::View => ConversationAccess::Read,
                DeviceAccess::Control => ConversationAccess::Act,
            },
            workspace_management: granted("create_worktree", true),
            machine_home: granted(pu_core::mesh::policy::OP_MACHINE_HOME, false),
            push: granted(pu_core::mesh::policy::OP_PUSH_REGISTER, false),
            update: granted(pu_core::mesh::policy::OP_DAEMON_UPDATE, false),
        })
    }

    pub(crate) fn check_grant(
        &self,
        principal: &Principal,
        op: &str,
        project_id: Option<&str>,
        any_project: bool,
    ) -> Response {
        use pu_core::mesh::policy::{Decision, ProjectScope};
        let Principal::Peer(peer) = principal else {
            return Response::Ok;
        };
        let me = || self.mesh_identity().ok().map(|id| id.me.member_id);
        let detail =
            |me: Option<String>, whose: Option<&str>, project: Option<String>| ErrorDetail {
                op: Some(op.to_string()),
                member_id: me,
                project_id: project,
                whose: whose.map(str::to_string),
                grantable: (!crate::principal::is_grantable(op)).then_some(false),
                ..ErrorDetail::default()
            };
        if let Err(refusal) = self.refuse_revoked(principal) {
            return refusal.with_detail(detail(me(), None, None));
        }
        let Some(grants) = self.peer_grants() else {
            return crate::principal::Denied::PolicyUnavailable
                .into_response()
                .with_detail(detail(me(), None, None));
        };
        let cert = &peer.cert;
        let denied = if cert.mesh_id != grants.policy.mesh_id {
            Some(crate::principal::Denied::NotGranted)
        } else if grants.now >= cert.expires_at {
            Some(crate::principal::Denied::CertExpired)
        } else {
            let decide = |scope| {
                pu_core::mesh::policy::authorize(
                    &grants.policy,
                    &grants.local,
                    cert,
                    &grants.me,
                    op,
                    scope,
                    grants.now,
                )
            };
            let first = decide(project_id.map_or(ProjectScope::None, ProjectScope::Id));
            // Any project: no project, or one a grant in force names.
            let decision = if any_project && first != Decision::Allowed {
                grants
                    .policy
                    .grants
                    .iter()
                    .filter_map(|grant| grant.projects.as_ref())
                    .flatten()
                    .map(|project| decide(ProjectScope::Id(project)))
                    .find(|decision| *decision == Decision::Allowed)
                    .unwrap_or(first)
            } else {
                first
            };
            match decision {
                Decision::Allowed => None,
                Decision::Revoked => Some(crate::principal::Denied::Revoked),
                Decision::NotGranted => Some(crate::principal::Denied::NotGranted),
            }
        };
        let Some(denied) = denied else {
            return Response::Ok;
        };
        // The project only when the caller may see it (C43, review #4).
        let project = project_id
            .filter(|id| {
                pu_core::mesh::policy::may_name_project(
                    &grants.policy,
                    &grants.local,
                    cert,
                    &grants.me,
                    id,
                    grants.now,
                )
            })
            .map(str::to_string);
        let whose = (denied == crate::principal::Denied::CertExpired).then_some("self");
        denied
            .into_response()
            .with_detail(detail(Some(grants.me.clone()), whose, project))
    }

    pub(crate) async fn authorize_request(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Refusal> {
        let Principal::Peer(peer) = principal else {
            let none = pu_core::mesh::policy::ProjectScope::None;
            return principal
                .authorize(request, None, none)
                .map_err(|denied| Box::new(denied.into_response()));
        };
        // What a refusal names (C43): the operation, this computer, and the
        // project when the channel resolved one and the caller may see it
        // (review #4: it holds a grant there and no local deny names it).
        let detail_on = |project: Option<&ResolvedProject>,
                         grants: Option<&Grants>,
                         me: Option<String>,
                         whose: Option<&str>,
                         refused: Option<(String, bool)>| {
            let project_id = match (project, grants) {
                (Some(ResolvedProject::Id(id)), Some(grants))
                    if pu_core::mesh::policy::may_name_project(
                        &grants.policy,
                        &grants.local,
                        &peer.cert,
                        &grants.me,
                        id,
                        grants.now,
                    ) =>
                {
                    Some(id.clone())
                }
                _ => None,
            };
            let (op, grantable) = match refused {
                Some((op, grantable)) => (op, (!grantable).then_some(false)),
                None => (crate::principal::operation_name(request), None),
            };
            ErrorDetail {
                op: Some(op),
                member_id: me,
                project_id,
                whose: whose.map(str::to_string),
                grantable,
                ..ErrorDetail::default()
            }
        };
        let detail = |grants: Option<&Grants>, me, whose: Option<&str>, refused| {
            detail_on(peer.project.as_ref(), grants, me, whose, refused)
        };
        if let Err(refusal) = self.refuse_revoked(principal) {
            let me = self.mesh_identity().ok().map(|id| id.me.member_id);
            return Err(Box::new(refusal.with_detail(detail(None, me, None, None))));
        }
        if self.removes_own_push(peer, request) {
            // A computer relaying it for the device still needs its own grant.
            let Some(relay) = &peer.relay else {
                return Ok(());
            };
            let relay = Principal::Peer(crate::principal::PeerContext::new((**relay).clone()));
            return Box::pin(self.authorize_request(&relay, request)).await;
        }
        let grants = self.peer_grants();
        // The project matters only to a grant or deny that names projects;
        // a peer channel has resolved it already (MESH-ISSUE.29).
        let project = match (&grants, &peer.project) {
            (Some(grants), _) if !grants.scoped_by_project() => ResolvedProject::None,
            (_, Some(resolved)) => resolved.clone(),
            (Some(_), None) => self.project_of(request).await,
            (None, _) => ResolvedProject::None,
        };
        // Agent skills are judged by where they are, not by the request's name.
        if let Some(needs) = self.skill_needs(request, &project).await {
            return principal
                .authorize_needs(request, &needs, grants.as_ref(), project.scope())
                .map_err(|(denied, need, grantable)| {
                    let expired = denied == crate::principal::Denied::CertExpired;
                    Box::new(denied.into_response().with_detail(detail_on(
                        Some(&need.project),
                        grants.as_ref(),
                        grants.as_ref().map(|grants| grants.me.clone()),
                        expired.then_some("self"),
                        Some((need.grant.to_string(), grantable)),
                    )))
                });
        }
        let authorized = principal
            .authorize(request, grants.as_ref(), project.scope())
            .map_err(|denied| {
                let me = grants.as_ref().map(|grants| grants.me.clone());
                // An expired certificate here is the caller's own: `self`
                // to the client that reads it (ruling 8).
                let whose = (denied == crate::principal::Denied::CertExpired).then_some("self");
                // Only a missing grant gets a hint (ruling 12).
                let refused = (denied != crate::principal::Denied::Revoked
                    && denied != crate::principal::Denied::CertExpired)
                    .then(|| principal.refusal(request, grants.as_ref(), project.scope()));
                Box::new(denied.into_response().with_detail(detail(
                    grants.as_ref(),
                    me,
                    whose,
                    refused,
                )))
            });
        authorized?;
        // Rev 2.8.2 ruling 9: `projects` registers a project only beside one
        // registered here; anywhere else needs `machine_home`, and `$HOME`'s
        // dot-directories (and `$HOME` itself) are never a peer's to add.
        let root = match request {
            Request::Init { project_root }
            | Request::AddProject { project_root, .. }
            | Request::ReopenProject { project_root } => project_root.clone(),
            _ => return Ok(()),
        };
        let (projects, home) = (self.registered_projects(), self.home.clone());
        let placement = tokio::task::spawn_blocking(move || {
            super::fs_ops::peer_placement(&root, &projects, home.as_deref())
        })
        .await
        .unwrap_or(super::fs_ops::PeerPlacement::Never);
        let home_op = Request::OpenMachineHome;
        let (op, grantable, message) = match placement {
            super::fs_ops::PeerPlacement::BesideAProject => return Ok(()),
            super::fs_ops::PeerPlacement::Elsewhere
                if principal
                    .authorize(
                        &home_op,
                        grants.as_ref(),
                        pu_core::mesh::policy::ProjectScope::None,
                    )
                    .is_ok() =>
            {
                return Ok(());
            }
            super::fs_ops::PeerPlacement::Elsewhere => (
                crate::principal::operation_name(&home_op),
                true,
                "a project outside the folders of this machine's projects needs the \
                 machine_home grant",
            ),
            super::fs_ops::PeerPlacement::Never => (
                crate::principal::operation_name(request),
                false,
                "a peer cannot register the home folder, a folder above it, or one of \
                 its hidden folders as a project",
            ),
        };
        let refusal = Response::Error {
            code: crate::principal::NOT_GRANTED.into(),
            message: message.into(),
            detail: None,
        };
        let me = grants.as_ref().map(|grants| grants.me.clone());
        Err(Box::new(refusal.with_detail(detail(
            grants.as_ref(),
            me,
            None,
            Some((op, grantable)),
        ))))
    }

    /// The signed policy, local denies and this computer's member ID, or
    /// `None` when any of them cannot be read or verified.
    fn peer_grants(&self) -> Option<Grants> {
        let store = self.mesh.get()?;
        let now = now();
        let read = || -> Result<Option<Grants>, MeshError> {
            let (Some(policy), Some(me)) = (store.policy()?, store.own_member(now)?) else {
                return Ok(None);
            };
            Ok(Some(Grants {
                policy,
                local: store.local()?,
                me: me.member_id,
                now,
            }))
        };
        read().unwrap_or_else(|error| {
            tracing::warn!(%error, "the mesh policy cannot be read: refusing peers");
            None
        })
    }

    /// The project `request` is about (review #1): the registered project
    /// its root names; for a request addressed to an agent, the agent's
    /// project (its live session, else the inventory); for a file or git
    /// request, the registered project containing its path (MACH-007's
    /// confinement). One that names a project this computer cannot identify
    /// is [`ResolvedProject::Unknown`].
    pub(crate) async fn project_of(&self, request: &Request) -> ResolvedProject {
        #[cfg(test)]
        self.project_resolutions
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // The hub's mirror is named by project ID: there is no root to
        // resolve, and the mirror holds that project and no other.
        if let Request::MirrorFetch { project_id, .. } | Request::MirrorPush { project_id, .. } =
            request
        {
            return match pu_core::git_identity::is_project_id(project_id) {
                true => ResolvedProject::Id(project_id.clone()),
                false => ResolvedProject::Unknown,
            };
        }
        let non_empty_root = request.project_root().filter(|root| !root.is_empty());
        if let Some(agent) = addressed_agent(request) {
            let owned_root = if let Some(chat) = self.live_chat(agent) {
                Some(chat.project_root.clone())
            } else {
                self.resolve_agent(agent, None)
                    .await
                    .ok()
                    .and_then(|(root, _)| root)
            };
            let owned = match owned_root {
                Some(root) => self.project_at(&root).await,
                None => ResolvedProject::Unknown,
            };
            // When the caller also supplies a project_root (e.g. Read or Kill
            // targeting a chat agent), both must resolve to the same project:
            // a spoofed allowed root cannot authorize access to a denied agent.
            return match non_empty_root {
                Some(root) => match (owned, self.project_at(root).await) {
                    (ResolvedProject::Id(a), ResolvedProject::Id(b)) if a == b => {
                        ResolvedProject::Id(a)
                    }
                    _ => ResolvedProject::Unknown,
                },
                None => owned,
            };
        }
        if let Some(root) = non_empty_root {
            return self.project_at(root).await;
        }
        if let Some(root) = self.skills_project(request).await {
            return self.project_at(&root).await;
        }
        if let Some(path) = addressed_path(request) {
            let follow_leaf = !matches!(request, Request::FsDelete { .. });
            let (path, projects, home) = (
                path.to_string(),
                self.registered_projects(),
                self.home.clone(),
            );
            let root = tokio::task::spawn_blocking(move || {
                super::fs_ops::containing_project(&path, &projects, home.as_deref(), follow_leaf)
            })
            .await
            .ok()
            .flatten();
            return match root {
                Some(root) => self.identified(&root).await,
                // The person's skills are no project's.
                None if self.in_persons_skills(request).await => ResolvedProject::None,
                None => ResolvedProject::Unknown,
            };
        }
        match request {
            // An empty root an agent ID did not stand for, or an inventory
            // of every project: no one project, so not one a deny spares.
            _ if request.project_root().is_some() => ResolvedProject::Unknown,
            Request::Inventory {
                project_root: Some(root),
                ..
            } => self.project_at(root).await,
            Request::Inventory { .. } => ResolvedProject::Unknown,
            _ => ResolvedProject::None,
        }
    }

    /// The project at `root` as a request sent it (canonicalized first).
    pub(super) async fn project_at(&self, root: &str) -> ResolvedProject {
        let path = std::path::PathBuf::from(root);
        let canonical = tokio::task::spawn_blocking(move || {
            pu_core::canon::CanonicalPath::canonical(path.as_path()).ok()
        })
        .await
        .ok()
        .flatten()
        .map(|path| path.to_string_lossy().into_owned());
        match canonical {
            Some(root) => self.identified(&root).await,
            None => ResolvedProject::Unknown,
        }
    }

    /// The project ID of `root` when it is a registered project (the
    /// identity cache holds registered roots only; one not read yet is read
    /// now).
    async fn identified(&self, root: &str) -> ResolvedProject {
        let identity = match self.cached_git_identity(root) {
            Some(identity) => identity,
            None if self.registered_projects().iter().any(|r| r == root) => {
                self.git_identity(root).await
            }
            None => return ResolvedProject::Unknown,
        };
        match identity.project_id {
            Some(id) => ResolvedProject::Id(id),
            None => ResolvedProject::Unknown,
        }
    }

    fn member_key(&self) -> Result<Arc<dyn pu_core::identity::MachineIdentity>, Refusal> {
        match self.machine_identity() {
            Some(Ok(key)) => Ok(key),
            Some(Err(error)) => Err(Box::new(Response::Error {
                code: "MESH".into(),
                message: format!("no machine identity: {error}"),
                detail: None,
            })),
            None => Err(Box::new(Response::Error {
                code: "MESH".into(),
                message: "no machine identity".into(),
                detail: None,
            })),
        }
    }

    pub(super) async fn handle_mesh(&self, request: Request) -> Response {
        // A read changes nothing: it must not look like a mesh change, which
        // resets the link's backoff and sets every link announcing (P4 gate).
        let read_only = matches!(
            request,
            Request::MeshStatus
                | Request::MeshPresence
                | Request::MeshPeers
                | Request::MeshPolicyGet
        );
        let response = match self.mesh_request(request).await {
            Ok(response) => response,
            Err(refusal) => self.with_admins(*refusal),
        };
        // A create, join, sign, grant, revoke, leave or apply may have
        // changed what a session presents, and who may still get pushes.
        if !read_only {
            self.invalidate_mesh_edge();
            self.prune_mesh_push();
        }
        response
    }

    /// Drop this machine's own join, waiting or ended (V8).
    fn joining_dropped(&self) {
        self.mesh_join_wait.stop();
        self.mesh_joining_changed();
    }

    async fn mesh_request(&self, request: Request) -> Result<Response, Refusal> {
        let store = self.mesh_store()?.clone();
        if let Request::MeshRecover { recovery_key, .. }
        | Request::MeshRevoke {
            recovery_key: Some(recovery_key),
            ..
        } = &request
        {
            store.check_recovery_key(recovery_key).map_err(mesh_error)?;
            // Before the lock below, which applying the hub's policy takes.
            // Resolved again after it, as names may have changed. One that
            // names no member is refused below.
            let removed = || match &request {
                Request::MeshRevoke { member, .. } => {
                    let policy = self.mesh_policy()?;
                    let entry = policy.resolve_member(member, "revoke").ok()?;
                    Some(entry.id.clone())
                }
                _ => None,
            };
            self.catch_up_with_hub(removed().as_deref()).await?;
            self.refuse_if_removed(removed().as_deref()).await?;
        }
        // Every mesh request but a status or a join request changes the
        // state: one at a time (A2).
        let _edit = match request {
            Request::MeshStatus
            | Request::MeshPresence
            | Request::MeshPolicyGet
            | Request::MeshPeers => None,
            _ => Some(self.mesh_edits.lock().await),
        };
        let now = now();
        let summary = |store: &MeshStore, key: &dyn pu_core::identity::MachineIdentity| {
            store.summary(key.public_key_spki()).map_err(mesh_error)
        };
        Ok(match request {
            Request::MeshCreate { name } => {
                self.member_key()?;
                let (mesh, recovery_key) = store
                    .create(&computer_name(), name.as_deref(), now)
                    .map_err(mesh_error)?;
                self.joining_dropped();
                self.refresh_mesh_edge();
                Response::MeshResult {
                    mesh: Some(mesh),
                    recovery_key: Some(recovery_key),
                    policy: store.policy().map_err(mesh_error)?.map(Box::new),
                    sessions: None,
                    listening: None,
                    hub: None,
                    unbound_machine_sockets: None,
                    devices: None,
                    joining: None,
                    policy_conflict: None,
                    admins: None,
                }
            }
            Request::MeshStatus => {
                let (mesh, joining) = store
                    .membership_or_joining(|| match self.member_key() {
                        Ok(key) => store.summary(key.public_key_spki()),
                        Err(_) => Ok(None),
                    })
                    .map_err(mesh_error)?;
                let policy = store.policy().map_err(mesh_error)?;
                Response::MeshResult {
                    mesh,
                    recovery_key: None,
                    admins: policy.as_ref().map(pu_core::mesh::store::MeshAdmin::all),
                    policy: policy.map(Box::new),
                    sessions: Some(self.mesh_session_list()),
                    listening: Some(self.mesh_listening()),
                    hub: self.mesh_hub_status(),
                    unbound_machine_sockets: Some(self.unbound_machine_sockets())
                        .filter(|unbound| !unbound.is_empty()),
                    devices: Some(self.mesh_device_access()),
                    joining: joining.map(|joining| Box::new(joining.report())),
                    policy_conflict: self.mesh_policy_conflict(),
                }
            }
            Request::MeshPresence => {
                let policy = store.policy().map_err(mesh_error)?;
                let hub = policy.and_then(|policy| policy.hub).ok_or_else(|| {
                    Box::new(Response::Error {
                        code: crate::engine_state::codes::HUB_UNREACHABLE.into(),
                        message: "the mesh policy names no hub".into(),
                        detail: None,
                    })
                })?;
                let members = if self.is_mesh_hub() {
                    self.mesh_hub_links.presence()
                } else if self.mesh_link.linked().is_some() {
                    self.mesh_link.presence()
                } else {
                    return Err(Box::new(Response::Error {
                        code: crate::engine_state::codes::HUB_UNREACHABLE.into(),
                        message: format!("this machine has no link to the hub {hub}"),
                        detail: None,
                    }));
                };
                Response::MeshPresenceResult { hub, members }
            }
            Request::MeshHubSet { member, addresses } => {
                let addresses = if addresses.is_empty() && member.is_some() {
                    configured_hub_addresses()
                } else {
                    addresses
                };
                // The hub before the change, from the edge cache.
                let was_hub = self.is_mesh_hub();
                let old_hub = self.mesh_policy().and_then(|policy| policy.hub.clone());
                let envelope = store
                    .set_hub(member.as_deref(), addresses, now)
                    .map_err(mesh_error)?;
                tracing::info!(hub = ?member, "signed a new hub");
                // The change reaches members through the current hub (rulings
                // 11 and a): the hub itself hands it to its links; a member
                // sends it up its link now (and again, flushed, as the link
                // ends for the move). With no link, it spreads over the
                // machines' own sessions (V9).
                if old_hub.is_some() && !was_hub {
                    let _ = self.mesh_link.send(crate::mesh::link::Control::Policy {
                        envelope: envelope.clone(),
                    });
                }
                policy_result(envelope, Vec::new())?
            }
            Request::MeshLeave { forget_root } => {
                store.leave(forget_root, now).map_err(mesh_error)?;
                self.joining_dropped();
                self.stop_mesh_edge();
                self.mesh_pending_changed();
                self.revocations
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                Response::MeshResult {
                    mesh: None,
                    recovery_key: None,
                    policy: None,
                    sessions: None,
                    listening: None,
                    hub: None,
                    unbound_machine_sockets: None,
                    devices: None,
                    joining: None,
                    policy_conflict: None,
                    admins: None,
                }
            }
            Request::MeshRename { member, name } => {
                let envelope = store.rename(&member, &name, now).map_err(mesh_error)?;
                tracing::info!(%member, %name, "renamed a mesh member");
                policy_result(envelope, Vec::new())?
            }
            Request::MeshGrant { grant } => {
                policy_result(store.grant(grant, now).map_err(mesh_error)?, Vec::new())?
            }
            Request::MeshUngrant {
                from,
                to,
                ops,
                projects,
                exact: Some(exact),
            } => {
                if exact.from != from || exact.to != to || ops.is_some() || projects.is_some() {
                    return Err(Box::new(Response::Error {
                        code: "INVALID_ARGUMENT".into(),
                        message:
                            "exact names the whole grant: its from and to, and no ops or projects"
                                .into(),
                        detail: None,
                    }));
                }
                let envelope = store
                    .ungrant_exact(&exact, now)
                    .map_err(mesh_error)?
                    .ok_or_else(|| Response::Error {
                        code: crate::engine_state::codes::MESH_GRANT_NOT_FOUND.into(),
                        message: "that grant is not in the policy".into(),
                        detail: None,
                    })?;
                policy_result(envelope, Vec::new())?
            }
            Request::MeshUngrant {
                from,
                to,
                ops,
                projects,
                exact: None,
            } => {
                let envelope = store
                    .ungrant(&from, &to, ops.as_deref(), projects.as_deref(), now)
                    .map_err(mesh_error)?;
                policy_result(envelope, Vec::new())?
            }
            Request::MeshRevoke {
                member,
                reason,
                recovery_key,
                keep,
                drop,
            } => {
                let with_key = recovery_key.as_deref().map(|paper_key| WithRecoveryKey {
                    paper_key,
                    keep: &keep,
                    drop: &drop,
                });
                let before = store.policy().map_err(mesh_error)?;
                let (envelope, revoked) = store
                    .revoke(
                        &member,
                        reason.as_deref().unwrap_or("revoked"),
                        with_key.as_ref(),
                        now,
                    )
                    .map_err(mesh_error)?;
                let mut ids: Vec<String> = revoked.id.iter().cloned().collect();
                for id in self.taken_out(&store, before.as_ref()) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                for id in &ids {
                    self.revoke_member(id).await;
                }
                if let Some(policy) = store.policy().map_err(mesh_error)? {
                    self.admit_members_again(&policy);
                }
                policy_result(envelope, ids)?
            }
            Request::MeshStopAdmin { member } => {
                self.mesh_admin_stops
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let envelope = store.stop_admin(&member, now).map_err(mesh_error)?;
                policy_result(envelope, Vec::new())?
            }
            Request::MeshRecover {
                recovery_key,
                keep,
                drop,
            } => {
                let key = self.member_key()?;
                let with_key = WithRecoveryKey {
                    paper_key: &recovery_key,
                    keep: &keep,
                    drop: &drop,
                };
                let before = store.policy().map_err(mesh_error)?;
                store.recover(&with_key, now).map_err(mesh_error)?;
                for id in self.taken_out(&store, before.as_ref()) {
                    self.revoke_member(&id).await;
                }
                if let Some(policy) = store.policy().map_err(mesh_error)? {
                    self.admit_members_again(&policy);
                }
                Response::MeshResult {
                    mesh: summary(&store, key.as_ref())?,
                    recovery_key: None,
                    policy: store.policy().map_err(mesh_error)?.map(Box::new),
                    sessions: None,
                    listening: None,
                    hub: None,
                    unbound_machine_sockets: None,
                    devices: None,
                    joining: None,
                    policy_conflict: None,
                    admins: None,
                }
            }
            // The CLI reads the mesh store only through these, so it never
            // reads a file the daemon is changing (MESH-ISSUE.24).
            Request::MeshPolicyGet => {
                let envelope = {
                    let _lock = store.lock().map_err(mesh_error)?;
                    store.envelope().map_err(mesh_error)?
                };
                let envelope = envelope.ok_or_else(|| {
                    Box::new(mesh_error(MeshError::Policy(
                        "this machine has no mesh policy".into(),
                    )))
                })?;
                policy_result(envelope, Vec::new())?
            }
            Request::MeshPeerAdd { member, address } => {
                let member_id = self.resolve_member(&member)?;
                let peers = store.add_peer(&member_id, &address).map_err(mesh_error)?;
                self.mesh_spread.retry_now();
                Response::MeshPeersResult { peers }
            }
            Request::MeshPeerRemove { member } => {
                // A member no longer in the roster can still be forgotten by
                // ID; a name several members hold names no one and is
                // refused (code review nit).
                let ambiguous = store.policy().ok().flatten().is_some_and(|policy| {
                    policy.member(&member).is_none()
                        && policy.members.iter().filter(|m| m.name == member).count() > 1
                });
                let member_id = match self.resolve_member(&member) {
                    Ok(member_id) => member_id,
                    Err(refusal) if ambiguous => return Err(refusal),
                    Err(_) => member,
                };
                let peers = store.remove_peer(&member_id).map_err(mesh_error)?;
                Response::MeshPeersResult { peers }
            }
            Request::MeshPeers => Response::MeshPeersResult {
                peers: store.peers().map_err(mesh_error)?,
            },
            other => {
                return Err(Box::new(Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: format!("not a mesh request: {other:?}"),
                    detail: None,
                }));
            }
        })
    }

    /// Apply a signed policy from an admin (newer than the cached one, and
    /// keeping its revocations); every new revocation takes effect before
    /// this returns.
    pub async fn apply_mesh_policy(&self, envelope: &Envelope) -> Result<Response, Refusal> {
        let _edit = self.mesh_edits.lock().await;
        self.apply_policy_locked(envelope).await
    }

    async fn apply_policy_locked(&self, envelope: &Envelope) -> Result<Response, Refusal> {
        let store = self.mesh_store()?;
        // The roster before: a serial-only revocation names a member the new
        // policy may have dropped.
        let before = store.policy().ok().flatten();
        let applied = store.apply(envelope).map_err(mesh_error)?;
        self.invalidate_mesh_edge();
        // A join the new policy lists or revokes leaves the list (ruling 31).
        self.mesh_pending_changed();
        let after = store.policy().ok().flatten();
        let ids = revoked_members(&applied.newly_revoked, after.as_ref(), before.as_ref());
        for id in &ids {
            self.revoke_member(id).await;
        }
        if let Some(policy) = &after {
            self.admit_members_again(policy);
        }
        // A member the new roster drops loses its push devices too.
        self.prune_mesh_push();
        policy_result(envelope.clone(), ids)
    }

    /// Take a policy another machine sent (V9), with the checks every
    /// policy gets. One that conflicts with the policy in force is noted,
    /// and what it revokes is refused here from now on.
    pub(crate) async fn learn_mesh_policy(
        &self,
        envelope: &Envelope,
    ) -> crate::mesh::spread::Learned {
        use crate::mesh::spread::Learned;
        let _edit = self.mesh_edits.lock().await;
        let refusal = match self.apply_policy_locked(envelope).await {
            Ok(_) => return Learned::Applied,
            Err(refusal) => refusal,
        };
        let Ok(store) = self.mesh_store() else {
            return Learned::Nothing;
        };
        let before = store.policy().ok().flatten();
        match store.note_conflict(envelope) {
            Ok(Some(revoked)) => {
                if self.mesh_policy_conflict().is_some() {
                    tracing::warn!(signer = %envelope.signer, "another admin's mesh policy conflicts with this one: sign again on one admin machine");
                }
                self.invalidate_mesh_edge();
                let after = store.policy().ok().flatten();
                for id in revoked_members(&revoked, after.as_ref(), before.as_ref()) {
                    self.revoke_member(&id).await;
                }
                if let Some(policy) = &after {
                    self.admit_members_again(policy);
                }
                self.mesh_pending_changed();
                self.prune_mesh_push();
                Learned::Conflict
            }
            Ok(None) => {
                tracing::debug!(?refusal, "refused a mesh policy from another machine");
                Learned::Nothing
            }
            Err(error) => {
                tracing::debug!(%error, "refused a mesh policy from another machine");
                Learned::Nothing
            }
        }
    }

    /// The members `before` the change just signed that it removed: the
    /// recovery key takes out who the other side of a conflict did, too.
    fn taken_out(&self, store: &MeshStore, before: Option<&Policy>) -> Vec<String> {
        let (Some(before), Ok(Some(now))) = (before, store.policy()) else {
            return Vec::new();
        };
        let gone = before.members.iter().filter(|member| {
            now.member(&member.id).is_none() && now.is_revoked(&member.id, &member.cert_serial)
        });
        gone.map(|member| member.id.clone()).collect()
    }

    /// C20, for one member: refuse it from now on, close its sessions, fence
    /// its accepted operations, and take its agents to controller `none`.
    async fn revoke_member(&self, member_id: &str) {
        let principal = peer_key(member_id);
        self.revoke_now(member_id);
        // Its link, and every splice to or from it, end too (C36).
        self.mesh_hub_links.close_member(member_id);
        self.mesh_splices.close_member(member_id);
        let Some(state) = self.engine_state() else {
            return;
        };
        match state
            .fail_accepted_operations(
                &principal,
                serde_json::json!({ "outcome": "not_delivered", "code": REVOKED }),
            )
            .await
        {
            Ok(fenced) if !fenced.is_empty() => {
                tracing::info!(
                    member_id,
                    fenced = fenced.len(),
                    "fenced a revoked member's operations"
                );
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(member_id, %error, "could not fence a revoked member's operations")
            }
        }
        let agents = state
            .agents_controlled_by("host", member_id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(member_id, %error, "could not list a revoked member's agents");
                Vec::new()
            });
        for agent_id in agents {
            let taken = match self.take_control(&agent_id, "none", None).await {
                // No live session (a replay at startup, or an agent that
                // ended): the durable controller still moves to none.
                Err(super::control::ControlError::NotFound(_)) => state
                    .take_control(&agent_id, "none", None)
                    .await
                    .map(drop)
                    .map_err(|error| format!("{error}")),
                other => other.map(drop).map_err(|error| format!("{error:?}")),
            };
            if let Err(error) = taken {
                tracing::warn!(
                    member_id,
                    agent_id,
                    error,
                    "could not take a revoked member's agent"
                );
            }
        }
        tracing::info!(member_id, "mesh member revoked");
    }
}

/// The member IDs `revoked` names: its ID, or else the member holding its
/// certificate serial in the policy in force `now` or the one `before` it
/// (P1 gate N2). A serial neither knows names no member here; matching a
/// peer's own certificate serial per request comes with MESH-ISSUE.24.
fn revoked_members(
    revoked: &[Revoked],
    now: Option<&Policy>,
    before: Option<&Policy>,
) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for entry in revoked {
        let id = entry.id.clone().or_else(|| {
            let serial = entry.cert_serial.as_deref()?;
            let rosters = before.into_iter().chain(now);
            rosters
                .flat_map(|policy| &policy.members)
                .find(|member| member.cert_serial == serial)
                .map(|member| member.id.clone())
        });
        match id {
            // A founding admin now is never revoked; one that was is, with
            // the recovery key.
            Some(id) if now.is_some_and(|policy| policy.is_founding(&id)) => {}
            Some(id) if !ids.contains(&id) => ids.push(id),
            Some(_) => {}
            None => tracing::warn!(
                serial = entry.cert_serial.as_deref().unwrap_or_default(),
                "a revocation names a certificate no roster here holds"
            ),
        }
    }
    ids
}

pub(super) fn policy_result(envelope: Envelope, revoked: Vec<String>) -> Result<Response, Refusal> {
    let version = envelope
        .policy
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    Ok(Response::MeshPolicyResult {
        envelope,
        version,
        revoked,
        admin_error: None,
    })
}

#[cfg(test)]
#[path = "mesh_tests.rs"]
mod tests;

/// The agent a request is about, when no project root names its project:
/// one with no root, or one whose empty root the agent ID stands for (as
/// `prepare_request` resolves it).
fn addressed_agent(request: &Request) -> Option<&str> {
    use pu_core::protocol::{KillTarget, SuspendTarget};
    match request {
        Request::Read { agent_id, .. }
        | Request::Status {
            agent_id: Some(agent_id),
            ..
        }
        | Request::Resume { agent_id, .. }
        | Request::Rename { agent_id, .. }
        | Request::AgentTriggersGet { agent_id, .. }
        | Request::AgentTriggerAdd { agent_id, .. }
        | Request::AgentTriggerAddPreset { agent_id, .. }
        | Request::AgentTriggerUpdate { agent_id, .. }
        | Request::AgentTriggerSet { agent_id, .. }
        | Request::AgentTriggerRemove { agent_id, .. }
        | Request::AgentTriggerReport { agent_id, .. }
        | Request::AgentPrOfferDismiss { agent_id, .. }
        | Request::AgentPrSubscribe { agent_id, .. }
        | Request::Kill {
            target: KillTarget::Agent(agent_id),
            ..
        }
        | Request::Suspend {
            target: SuspendTarget::Agent(agent_id),
            ..
        } => Some(agent_id),
        Request::ResolveAgent { agent_id, .. }
        | Request::Logs { agent_id, .. }
        | Request::Attach { agent_id, .. }
        | Request::Input { agent_id, .. }
        | Request::Resize { agent_id, .. }
        | Request::ConversationGet { agent_id, .. }
        | Request::ConversationPoll { agent_id, .. }
        | Request::ConversationSubscribe { agent_id, .. }
        | Request::ConversationSend { agent_id, .. }
        | Request::ConversationSubmit { agent_id, .. }
        | Request::ConversationSubmitSteered { agent_id, .. }
        | Request::ConversationDelivery { agent_id, .. }
        | Request::ConversationAttachmentRead { agent_id, .. }
        | Request::ConversationSetModel { agent_id, .. }
        | Request::ConversationSetMode { agent_id, .. }
        | Request::ConversationSetEffort { agent_id, .. }
        | Request::ConversationSetSetting { agent_id, .. }
        | Request::ConversationAction { agent_id, .. }
        | Request::ConversationReviewSources { agent_id, .. }
        | Request::ConversationSteer { agent_id, .. }
        | Request::ConversationSteerTracked { agent_id, .. }
        | Request::ConversationUnqueue { agent_id, .. }
        | Request::ConversationCompact { agent_id, .. }
        | Request::ConversationRetry { agent_id, .. }
        | Request::ConversationInterrupt { agent_id, .. }
        | Request::ConversationRespond { agent_id, .. } => Some(agent_id),
        _ => None,
    }
}

/// The path a file or git request is about (confined by MACH-007).
pub(super) fn addressed_path(request: &Request) -> Option<&str> {
    match request {
        Request::FsList { path, .. }
        | Request::FsStat { path, .. }
        | Request::FsRead { path, .. }
        | Request::FsWrite { path, .. }
        | Request::FsDelete { path, .. } => Some(path),
        Request::SubscribeFs { root, .. } => Some(root),
        Request::GitExec { cwd, .. } => Some(cwd),
        _ => None,
    }
}

/// The hub addresses this computer's daemon config names (`hubAddresses`,
/// or `PU_MESH_HUB_ADDRESSES`, comma-separated), for `pu mesh hub on`.
pub(crate) fn configured_hub_addresses() -> Vec<String> {
    if let Ok(text) = std::env::var("PU_MESH_HUB_ADDRESSES") {
        return text
            .split(',')
            .map(str::trim)
            .filter(|address| !address.is_empty())
            .map(str::to_string)
            .collect();
    }
    pu_core::config::load_global_agent_settings()
        .map(|config| config.hub_addresses)
        .unwrap_or_default()
}

/// This daemon's listener admission state, for a dial-back (ruling 7);
/// with no listener (`PU_MESH_LISTEN=off`), one of its own with the
/// configured C25 limits.
fn self_accepting(engine: &Arc<Engine>) -> Arc<crate::mesh::edge::Accepting> {
    if let Some(listener) = engine
        .mesh_listener
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        return listener.accepting();
    }
    engine
        .mesh_dial_back
        .get_or_init(|| {
            let limits = pu_core::config::load_global_agent_settings()
                .map(|settings| crate::mesh::edge::Limits::from_settings(&settings.mesh_limits))
                .unwrap_or_default();
            crate::mesh::edge::Accepting::new(engine.clone(), limits)
        })
        .clone()
}

/// How long a recovery-key change waits for the hub's newer policy.
const CATCH_UP: std::time::Duration = std::time::Duration::from_secs(5);

/// How many audit lines may wait for the writer; past it a line is counted
/// and dropped, never waited for (A3), and the writer records how many.
const AUDIT_QUEUE: usize = 64 * 1024;

/// The most lines written with one open of the log.
const AUDIT_BATCH: usize = 1024;

/// The daemon's one mesh audit writer: a thread that takes every queued
/// line and appends them in batches, one open of the log per batch
/// (MESH-ISSUE.46). A blocking task per line held a blocking thread each
/// while it waited for the log, and on Windows, where an open sets two
/// DACLs, they fell behind a busy peer and starved the requests that need
/// a blocking thread, local `status` among them. The thread ends when the
/// engine drops its sender.
pub(crate) struct AuditWriter {
    queue: std::sync::mpsc::SyncSender<AuditItem>,
    dropped: Arc<std::sync::atomic::AtomicU64>,
}

impl AuditWriter {
    fn start(store: MeshStore) -> Self {
        let (queue, lines) = std::sync::mpsc::sync_channel(AUDIT_QUEUE);
        let dropped = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = dropped.clone();
        let spawned = std::thread::Builder::new()
            .name("mesh-audit".into())
            .spawn(move || audit_writer(&store, &lines, &counted));
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the mesh audit writer");
        }
        Self { queue, dropped }
    }

    fn push(&self, now: i64, line: String) {
        if self.queue.try_send(AuditItem::Line(now, line)).is_err() {
            self.dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// What the audit writer's queue carries.
pub(crate) enum AuditItem {
    /// A line and its time.
    Line(i64, String),
    /// Answered once every line queued before it is written.
    Flush(std::sync::mpsc::SyncSender<()>),
}

fn audit_writer(
    store: &MeshStore,
    queue: &std::sync::mpsc::Receiver<AuditItem>,
    dropped: &std::sync::atomic::AtomicU64,
) {
    while let Ok(first) = queue.recv() {
        let mut batch = Vec::new();
        let mut flushes = Vec::new();
        for item in std::iter::once(first).chain(queue.try_iter().take(AUDIT_BATCH - 1)) {
            match item {
                AuditItem::Line(now, line) => batch.push((now, line)),
                AuditItem::Flush(done) => flushes.push(done),
            }
        }
        let lost = dropped.swap(0, std::sync::atomic::Ordering::Relaxed);
        if lost > 0 {
            batch.push((now(), format!("audit dropped={lost}")));
        }
        store.audit_lines(&batch);
        for done in flushes {
            let _ = done.try_send(());
        }
    }
}

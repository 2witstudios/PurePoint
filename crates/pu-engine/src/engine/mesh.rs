//! The mesh root, membership and signed policy on this daemon (MESH-ROOT,
//! C17–C20). State lives in `~/.pu/mesh/` (`pu_core::mesh::store`); every
//! request here is on the local admin surface.
//!
//! Revocation (C20): applying a policy with new revocations, at once, closes
//! the member's sessions (a hook for MESH-EDGE), takes control of every agent
//! it controls to controller `none` (a C13 takeover: the epoch advances),
//! fails its accepted, unstarted operations with `REVOKED`, and refuses every
//! later request from it with `REVOKED`. Its agents keep running.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, RwLock};

use base64::Engine as _;
use pu_core::mesh::policy::Envelope;
use pu_core::mesh::root::MeshError;
use pu_core::mesh::store::MeshStore;
use pu_core::protocol::{Request, Response};

use super::Engine;
use crate::engine_state::codes::REVOKED;
use crate::principal::{Principal, peer_key};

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

fn mesh_error(error: MeshError) -> Response {
    Response::Error {
        code: "MESH".into(),
        message: error.to_string(),
    }
}

/// This computer's name for the roster.
fn computer_name() -> String {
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

impl Engine {
    /// Where this daemon keeps its mesh state; loads the revocations already
    /// in force. Called once, at startup.
    pub fn init_mesh(&self, pu_dir: &Path) {
        let store = MeshStore::new(pu_dir);
        match store.policy() {
            Ok(Some(policy)) => {
                let mut revoked = self
                    .revocations
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                revoked.extend(
                    policy
                        .revoked
                        .iter()
                        .filter_map(|r| r.id.as_deref().map(peer_key)),
                );
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "the mesh policy does not verify"),
        }
        let _ = self.mesh.set(store);
    }

    fn mesh_store(&self) -> Result<&MeshStore, Refusal> {
        self.mesh.get().ok_or_else(|| {
            Box::new(Response::Error {
                code: "MESH".into(),
                message: "this daemon has no mesh state home".into(),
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
                }))
            }
            _ => Ok(()),
        }
    }

    fn member_key(&self) -> Result<Arc<dyn pu_core::identity::MachineIdentity>, Refusal> {
        match self.machine_identity() {
            Some(Ok(key)) => Ok(key.clone()),
            Some(Err(error)) => Err(Box::new(Response::Error {
                code: "MESH".into(),
                message: format!("no machine identity: {error}"),
            })),
            None => Err(Box::new(Response::Error {
                code: "MESH".into(),
                message: "no machine identity".into(),
            })),
        }
    }

    pub(super) async fn handle_mesh(&self, request: Request) -> Response {
        match self.mesh_request(request).await {
            Ok(response) => response,
            Err(refusal) => *refusal,
        }
    }

    async fn mesh_request(&self, request: Request) -> Result<Response, Refusal> {
        let store = self.mesh_store()?.clone();
        let now = now();
        let summary = |store: &MeshStore, key: &dyn pu_core::identity::MachineIdentity| {
            store.summary(key.public_key_spki()).map_err(mesh_error)
        };
        Ok(match request {
            Request::MeshCreate { name } => {
                let key = self.member_key()?;
                let (mesh, recovery_key) = store
                    .create(
                        key.public_key_spki(),
                        &computer_name(),
                        name.as_deref(),
                        now,
                    )
                    .map_err(mesh_error)?;
                Response::MeshResult {
                    mesh: Some(mesh),
                    recovery_key: Some(recovery_key),
                    policy: store.policy().map_err(mesh_error)?,
                }
            }
            Request::MeshStatus => {
                let mesh = match self.member_key() {
                    Ok(key) => summary(&store, key.as_ref())?,
                    Err(_) => None,
                };
                Response::MeshResult {
                    mesh,
                    recovery_key: None,
                    policy: store.policy().map_err(mesh_error)?,
                }
            }
            Request::MeshSign { request } => {
                let (bundle, entry) = store.sign_join(&request, now).map_err(mesh_error)?;
                tracing::info!(member_id = %entry.id, name = %entry.name, "signed a mesh member");
                Response::MeshSigned {
                    bundle,
                    member_id: entry.id,
                    name: entry.name,
                }
            }
            Request::MeshJoin { bundle: None } => {
                let key = self.member_key()?;
                let request = pu_core::mesh::join::MeshJoinRequest::new(
                    pu_core::mesh::root::MemberKind::Computer,
                    &computer_name(),
                    key.public_key_spki(),
                    now,
                )
                .map_err(mesh_error)?
                .sign(|bytes| key.sign(bytes))
                .map_err(mesh_error)?;
                Response::MeshJoinRequestResult { request }
            }
            Request::MeshJoin {
                bundle: Some(bundle),
            } => {
                let key = self.member_key()?;
                let mesh = store
                    .join(&bundle, key.public_key_spki(), now)
                    .map_err(mesh_error)?;
                self.init_revocations(&store);
                Response::MeshResult {
                    mesh: Some(mesh),
                    recovery_key: None,
                    policy: store.policy().map_err(mesh_error)?,
                }
            }
            Request::MeshLeave { forget_root } => {
                store.leave(forget_root, now).map_err(mesh_error)?;
                self.revocations
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                Response::MeshResult {
                    mesh: None,
                    recovery_key: None,
                    policy: None,
                }
            }
            Request::MeshPolicyApply { envelope } => self.apply_mesh_policy(&envelope).await?,
            Request::MeshGrant { grant, admin } => {
                let mut envelope = None;
                if let Some(grant) = grant {
                    envelope = Some(store.grant(grant, now).map_err(mesh_error)?);
                }
                if let Some(member) = admin {
                    envelope = Some(store.mark_admin(&member, now).map_err(mesh_error)?);
                }
                let envelope = envelope.ok_or_else(|| Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: "a grant or an admin is required".into(),
                })?;
                policy_result(envelope, Vec::new())?
            }
            Request::MeshRevoke { member, reason } => {
                let (envelope, revoked) = store
                    .revoke(&member, reason.as_deref().unwrap_or("revoked"), now)
                    .map_err(mesh_error)?;
                let ids: Vec<String> = revoked.id.iter().cloned().collect();
                for id in &ids {
                    self.revoke_member(id).await;
                }
                policy_result(envelope, ids)?
            }
            Request::MeshAdminImport { root_key_b64 } => {
                let pkcs8 = base64::engine::general_purpose::STANDARD
                    .decode(root_key_b64.trim())
                    .map_err(|e| Response::Error {
                        code: "INVALID_ARGUMENT".into(),
                        message: format!("not base64: {e}"),
                    })?;
                store.import_root(&pkcs8, now).map_err(mesh_error)?;
                let key = self.member_key()?;
                Response::MeshResult {
                    mesh: summary(&store, key.as_ref())?,
                    recovery_key: None,
                    policy: store.policy().map_err(mesh_error)?,
                }
            }
            Request::MeshRecover { recovery_key } => {
                let key = self.member_key()?;
                store
                    .recover(&recovery_key, key.public_key_spki(), now)
                    .map_err(mesh_error)?;
                Response::MeshResult {
                    mesh: summary(&store, key.as_ref())?,
                    recovery_key: None,
                    policy: store.policy().map_err(mesh_error)?,
                }
            }
            other => {
                return Err(Box::new(Response::Error {
                    code: "INVALID_ARGUMENT".into(),
                    message: format!("not a mesh request: {other:?}"),
                }));
            }
        })
    }

    fn init_revocations(&self, store: &MeshStore) {
        if let Ok(Some(policy)) = store.policy() {
            self.revocations
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(
                    policy
                        .revoked
                        .iter()
                        .filter_map(|r| r.id.as_deref().map(peer_key)),
                );
        }
    }

    /// Apply a signed policy from an admin (newer than the cached one);
    /// every new revocation takes effect before this returns.
    pub async fn apply_mesh_policy(&self, envelope: &Envelope) -> Result<Response, Refusal> {
        let applied = self.mesh_store()?.apply(envelope).map_err(mesh_error)?;
        let ids: Vec<String> = applied
            .newly_revoked
            .iter()
            .filter_map(|revoked| revoked.id.clone())
            .collect();
        for id in &ids {
            self.revoke_member(id).await;
        }
        policy_result(envelope.clone(), ids)
    }

    /// C20, for one member: refuse it from now on, close its sessions, fence
    /// its accepted operations, and take its agents to controller `none`.
    async fn revoke_member(&self, member_id: &str) {
        let principal = peer_key(member_id);
        self.revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(principal.clone());
        close_member_sessions(member_id);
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
            if let Err(error) = self.take_control(&agent_id, "none", None).await {
                tracing::warn!(
                    member_id,
                    agent_id,
                    ?error,
                    "could not take a revoked member's agent"
                );
            }
        }
        tracing::info!(member_id, "mesh member revoked");
    }
}

/// Close a revoked member's sessions. No mesh sessions exist before
/// MESH-EDGE; this is where it closes them.
fn close_member_sessions(member_id: &str) {
    tracing::debug!(member_id, "no mesh sessions to close");
}

fn policy_result(envelope: Envelope, revoked: Vec<String>) -> Result<Response, Refusal> {
    let version = envelope
        .policy
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    Ok(Response::MeshPolicyResult {
        envelope,
        version,
        revoked,
    })
}

#[cfg(test)]
#[path = "mesh_tests.rs"]
mod tests;

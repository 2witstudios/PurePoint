//! Making another machine an admin (plan A7, A8, A20–A25).
//!
//! - Only a founding admin adds one, and only once every other computer said
//!   that it reads added admins: an older one would refuse the policy and
//!   silently miss every later change, removals included.
//! - An admin added this way needs the root key before it can approve joins.
//!   Its daemon asks another admin's for it over the machines' own session.
//!   It never travels any other way, and a machine that is no admin any more
//!   deletes its copy.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use pu_core::mesh::join::SignedJoinRequest;
use pu_core::mesh::policy::{Envelope, Policy};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::{ByAgent, MeshAdmin, MeshStore};
use pu_core::protocol::{ErrorDetail, LetInAs, MeshAdminError, MeshAdmins, Request, Response};

use super::Engine;
use super::let_in::by_agent;
use super::mesh::{Refusal, mesh_error_box, policy_result};
use super::mesh_devices::{mesh_refusal, refusal};
use crate::engine_state::codes;
use crate::mesh::{enroll, monitor, unix_now};
use crate::principal::Principal;

/// How long the machines have to say whether they read added admins, all of
/// them asked at once (plan A8).
const CHECK: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(10)
};
/// The least time between two tries for the root key.
const SPACING: Duration = Duration::from_secs(1);

/// What the other computers answered.
pub(super) struct Check {
    asked: BTreeSet<String>,
    needs_update: Vec<String>,
    unreachable: Vec<String>,
    /// The key each one that answered proved to hold.
    keys: BTreeMap<String, Vec<u8>>,
    /// `Engine::mesh_admin_stops` when the machine was asked for.
    stops: u64,
}

/// The computers in force in `policy` but `me`, in roster order.
fn others<'a>(policy: &'a Policy, me: &'a str) -> impl Iterator<Item = &'a str> {
    policy
        .members
        .iter()
        .filter(move |m| m.kind == MemberKind::Computer && m.id != me)
        .filter(|m| !policy.is_revoked(&m.id, &m.cert_serial))
        .map(|m| m.id.as_str())
}

/// The names of `ids`, to show.
fn names(policy: &Policy, ids: &[String]) -> String {
    let name = |id: &String| match policy.member(id) {
        Some(member) => member.name.clone(),
        None => id.clone(),
    };
    ids.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// `ids`, or nothing when there are none.
fn some(ids: &[String]) -> Option<Vec<String>> {
    (!ids.is_empty()).then(|| ids.to_vec())
}

impl Check {
    /// Refuse when a machine is too old, or when one didn't answer and the
    /// person didn't choose to go ahead `anyway`.
    fn passed(&self, policy: &Policy, anyway: bool) -> Result<(), Refusal> {
        let detail = ErrorDetail {
            needs_update: some(&self.needs_update),
            unreachable: some(&self.unreachable),
            ..ErrorDetail::default()
        };
        let refused =
            |code, message| Err(Box::new(refusal(code, message).with_detail(detail.clone())));
        if !self.needs_update.is_empty() {
            return refused(
                codes::MACHINES_NEED_UPDATE,
                format!(
                    "Update PurePoint on {} first.",
                    names(policy, &self.needs_update)
                ),
            );
        }
        if !self.unreachable.is_empty() && !anyway {
            return refused(
                codes::MACHINES_UNREACHABLE,
                format!(
                    "{} can't be reached. A machine whose PurePoint is out of date misses later changes, including removals, until you update it.",
                    names(policy, &self.unreachable)
                ),
            );
        }
        Ok(())
    }
}

impl Engine {
    pub(super) async fn handle_mesh_role(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        let answer = match request {
            Request::MeshAddAdmin { member, anyway } => {
                let by = by_agent(principal);
                self.add_admin(&member, anyway, by.as_ref()).await
            }
            Request::MeshAdminCheck => {
                self.check_admins(None)
                    .await
                    .map(|check| Response::MeshAdminCheckResult {
                        needs_update: check.needs_update,
                        unreachable: check.unreachable,
                    })
            }
            Request::MeshRootKeyGet => self.give_root_key(principal),
            _ => Err(refusal("INVALID_ARGUMENT", "not about the admins")),
        };
        answer.unwrap_or_else(|refusal| self.with_admins(*refusal))
    }

    fn role_store(&self) -> Result<&MeshStore, Refusal> {
        self.mesh_store_if_any()
            .ok_or_else(|| mesh_refusal("this daemon has no mesh state home"))
    }

    fn policy_or_refuse(&self) -> Result<Arc<Policy>, Refusal> {
        self.mesh_policy()
            .ok_or_else(|| mesh_refusal("this machine has no mesh policy"))
    }

    /// Ask every other computer, `but` one, whether it reads added admins:
    /// all at once, over a session it answers on now.
    async fn check_admins(&self, but: Option<&str>) -> Result<Check, Refusal> {
        let engine = self
            .mesh_arc()
            .ok_or_else(|| mesh_refusal("the mesh edge is not running"))?;
        let policy = self.policy_or_refuse()?;
        let me = self.mesh_identity()?.me.member_id;
        let asked: BTreeSet<String> = others(&policy, &me)
            .filter(|id| Some(*id) != but)
            .map(str::to_string)
            .collect();
        let answers = asked.iter().map(|id| {
            let engine = &engine;
            async move {
                (
                    id.clone(),
                    tokio::time::timeout(CHECK, monitor::ask_health(engine, id)).await,
                )
            }
        });
        let mut check = Check {
            asked: asked.clone(),
            needs_update: Vec::new(),
            unreachable: Vec::new(),
            keys: BTreeMap::new(),
            stops: self.admin_stops(),
        };
        for (id, answer) in futures_util::future::join_all(answers).await {
            match answer {
                // Any line is an answer; none is a session that broke.
                Ok(Ok((route, line))) if !line.is_empty() => {
                    if route.session.agreed.reads_added_admins() {
                        check.keys.insert(id, route.session.peer.spki.clone());
                    } else {
                        check.needs_update.push(id);
                    }
                }
                // Only what the machine itself said counts.
                Ok(Err(error)) if error.code == codes::PEER_VERSION && !error.unproven => {
                    check.needs_update.push(id);
                }
                _ => check.unreachable.push(id),
            }
        }
        Ok(check)
    }

    fn admin_stops(&self) -> u64 {
        self.mesh_admin_stops
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `MeshAddAdmin` (plan A20).
    async fn add_admin(
        &self,
        member: &str,
        anyway: bool,
        by: Option<&ByAgent>,
    ) -> Result<Response, Refusal> {
        let store = self.role_store()?.clone();
        let stops = self.admin_stops();
        self.catch_up_to_add_admin().await?;
        let policy = self.policy_or_refuse()?;
        let entry = policy
            .resolve_member(member, "name")
            .map_err(mesh_error_box)?
            .clone();
        if entry.kind != MemberKind::Computer {
            return Err(only_computers());
        }
        if entry.admin {
            let envelope = self
                .mesh_envelope()
                .ok_or_else(|| mesh_refusal("this machine has no mesh policy"))?;
            return policy_result(envelope, Vec::new());
        }
        store.check_may_add_admin().map_err(mesh_error_box)?;
        let mut check = self.check_admins(None).await?;
        check.stops = stops;
        check.passed(&policy, anyway)?;
        // Its key comes from its own session: the roster names only its ID.
        let Some(key) = check.keys.get(&entry.id) else {
            return Err(Box::new(
                refusal(
                    codes::MACHINES_UNREACHABLE,
                    format!("{} has to be on and connected first.", entry.name),
                )
                .with_detail(ErrorDetail {
                    unreachable: Some(vec![entry.id.clone()]),
                    ..ErrorDetail::default()
                }),
            ));
        };
        let envelope = self.sign_admin(&store, &check, &entry.id, key, by).await?;
        policy_result(envelope, Vec::new())
    }

    /// The next policy with `member`, whose key is `key`, an admin too. Every
    /// other computer in it was asked: one that joined meanwhile might be too
    /// old.
    async fn sign_admin(
        &self,
        store: &MeshStore,
        check: &Check,
        member: &str,
        key: &[u8],
        by: Option<&ByAgent>,
    ) -> Result<Envelope, Refusal> {
        let me = self.mesh_identity()?.me.member_id;
        let envelope = {
            let _edit = self.mesh_edits.lock().await;
            let policy = store
                .policy()
                .map_err(mesh_error_box)?
                .ok_or_else(|| mesh_refusal("this machine has no mesh policy"))?;
            if self.admin_stops() != check.stops {
                return Err(refusal(
                    codes::OP_CONFLICT,
                    "A machine was stopped from being an admin meanwhile. Try again.",
                ));
            }
            let joined: Vec<String> = others(&policy, &me)
                .filter(|id| *id != member && !check.asked.contains(*id))
                .map(str::to_string)
                .collect();
            if !joined.is_empty() {
                let names = names(&policy, &joined);
                return Err(refusal(
                    codes::OP_CONFLICT,
                    format!("{names} joined the mesh meanwhile. Try again."),
                ));
            }
            self.letting_in(by, member, LetInAs::Admin, || {
                store.add_admin(key, unix_now()).map_err(mesh_error_box)
            })?
        };
        self.invalidate_mesh_edge();
        self.join_audit("admin_add", member);
        Ok(envelope)
    }

    /// Before a join is approved with `admin`: that this machine can make the
    /// joiner an admin, and every other computer can read that.
    pub(super) async fn check_joining_admin(
        &self,
        member: &str,
        admin: bool,
        anyway: bool,
    ) -> Result<Option<Check>, Refusal> {
        if !admin {
            return Ok(None);
        }
        if !member.starts_with("m-") {
            return Err(only_computers());
        }
        let store = self.role_store()?;
        let stops = self.admin_stops();
        self.catch_up_to_add_admin().await?;
        store.check_may_add_admin().map_err(mesh_error_box)?;
        let mut check = self.check_admins(Some(member)).await?;
        check.stops = stops;
        check.passed(&*self.policy_or_refuse()?, anyway)?;
        Ok(Some(check))
    }

    /// The key of the member asking to join, unless its PurePoint is too old
    /// for this mesh (plan A8), or to become an `admin`.
    pub(super) fn check_joiner(
        &self,
        request: &SignedJoinRequest,
        admin: bool,
    ) -> Result<Vec<u8>, Refusal> {
        let (joiner, key) = request.verify_key().map_err(mesh_error_box)?;
        let added = self
            .mesh_policy()
            .is_some_and(|policy| policy.names_added_admins());
        if (admin || added) && !request.reads_added_admins() {
            return Err(refusal(
                codes::JOINER_NEEDS_UPDATE,
                format!(
                    "{} didn't say that its PurePoint is new enough for this. If it is out of date, update it. Then use a new code.",
                    joiner.name
                ),
            ));
        }
        Ok(key)
    }

    /// The second signature of an approval with `admin` (plan A10). The join
    /// stands whatever becomes of it.
    pub(super) async fn joined_as_admin(
        &self,
        joined: Envelope,
        check: &Check,
        member: &str,
        key: &[u8],
        by: Option<&ByAgent>,
    ) -> Result<Response, Refusal> {
        let store = self.role_store()?.clone();
        let refused = match self.sign_admin(&store, check, member, key, by).await {
            Ok(envelope) => return policy_result(envelope, Vec::new()),
            Err(refused) => refused,
        };
        let mut answer = policy_result(joined, Vec::new())?;
        if let (
            Response::MeshPolicyResult { admin_error, .. },
            Response::Error {
                code,
                message,
                detail,
            },
        ) = (&mut answer, self.with_admins(*refused))
        {
            *admin_error = Some(MeshAdminError {
                code,
                message,
                detail,
            });
        }
        Ok(answer)
    }

    /// `response` with the admins it is about, when it is a refusal only one
    /// of them can help with (plan A27).
    pub(super) fn with_admins(&self, response: Response) -> Response {
        let Response::Error { code, detail, .. } = &response else {
            return response;
        };
        let founding = code == codes::FOUNDING_ADMIN_NEEDED || code == codes::POLICY_TOO_LARGE;
        if !founding && code != codes::NO_ROOT_KEY {
            return response;
        }
        let (Some(policy), Ok(identity)) = (self.mesh_policy(), self.mesh_identity()) else {
            return response;
        };
        let mut admins = MeshAdmin::all(&policy);
        admins.retain(|admin| {
            if founding {
                admin.founding
            } else {
                admin.member_id != identity.me.member_id
            }
        });
        let detail = ErrorDetail {
            admins: Some(admins),
            ..detail.as_deref().cloned().unwrap_or_default()
        };
        response.with_detail(detail)
    }

    /// Tell `SubscribeMesh` who is an admin now, and what this computer can
    /// do as one (plan A24).
    pub(crate) fn mesh_admins_changed(&self) {
        let known = self.confirmed_here();
        let now = match (self.mesh_policy(), self.mesh_identity()) {
            (Some(policy), Ok(identity)) => MeshAdmins {
                admins: MeshAdmin::all(&policy),
                founding: policy.is_founding(&identity.me.member_id),
                root_key: self.mesh_store_if_any().is_some_and(MeshStore::holds_root),
                added_admins: policy.names_added_admins(),
                tried: self.tried_to_answer(&known),
                ask_whose: self.asks_whose(&known),
                known,
            },
            _ => MeshAdmins::default(),
        };
        self.mesh_monitor.set_admins(now);
    }

    /// `MeshRootKeyGet`, from another admin's daemon alone (plan A7): the
    /// caller was checked against the policy in force
    /// (`Principal::authorize`), and is again here.
    fn give_root_key(&self, principal: &Principal) -> Result<Response, Refusal> {
        let caller = self.calling_admin(principal)?;
        let key = self.role_store()?.root_key().map_err(mesh_error_box)?;
        self.join_audit("root_key_give", &caller);
        Ok(Response::MeshRootKeyResult { key })
    }

    /// The other admins to ask for the root key, when this computer is one
    /// and has none.
    fn root_key_askable(&self) -> Vec<String> {
        let (Some(policy), Ok(identity)) = (self.mesh_policy(), self.mesh_identity()) else {
            return Vec::new();
        };
        let has = self.mesh_store_if_any().is_none_or(MeshStore::holds_root);
        if has || !self.mesh_is_admin() {
            return Vec::new();
        }
        others(&policy, &identity.me.member_id)
            .filter(|id| policy.member(id).is_some_and(|entry| entry.admin))
            .map(str::to_string)
            .collect()
    }

    /// Get the root key from the first of `admins` that gives it. Whether
    /// this computer has it now.
    async fn fetch_root_key(self: &Arc<Self>, admins: &[String]) -> bool {
        for admin in admins {
            let refused = match enroll::call(self, admin, &Request::MeshRootKeyGet).await {
                Ok(Response::MeshRootKeyResult { key }) => {
                    let Some(store) = self.mesh_store_if_any() else {
                        return false;
                    };
                    match store.keep_root_key(&key, unix_now()) {
                        Ok(()) => return true,
                        Err(error) => error.to_string(),
                    }
                }
                Ok(Response::Error { code, .. }) => code,
                Ok(_) => "another answer".into(),
                Err(error) => error.to_string(),
            };
            tracing::debug!(admin, refused, "no root key from this admin yet");
        }
        false
    }
}

fn only_computers() -> Refusal {
    refusal(
        "INVALID_ARGUMENT",
        "only a computer can be an admin, not a phone or tablet",
    )
}

/// For the engine's life: tell subscribers of every change of the admins,
/// fetch the root key while this computer is an admin without it (again as
/// machines come within reach), and delete it once it is none.
pub(crate) async fn run(engine: Weak<Engine>) {
    let mut attempt = 0u32;
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let mut changes = strong.mesh_changes();
        changes.borrow_and_update();
        let mut inbound = strong.mesh_sessions().inbound_changes();
        inbound.borrow_and_update();
        if let Some(store) = strong.mesh_store_if_any()
            && let Err(error) = store.drop_root_key(unix_now())
        {
            tracing::warn!(%error, "couldn't delete the root key of a machine that is no admin");
        }
        strong.mesh_admins_changed();
        let askable = strong.root_key_askable();
        let wait = if askable.is_empty() || strong.fetch_root_key(&askable).await {
            attempt = 0;
            None
        } else {
            let wait = crate::mesh::spread::backoff(attempt);
            attempt = attempt.saturating_add(1);
            Some(wait)
        };
        strong.mesh_admins_changed();
        drop(strong);
        let sooner = tokio::select! {
            woken = crate::mesh::link::wait_to_retry(&mut changes, wait) => woken,
            opened = inbound.changed(), if wait.is_some() => opened.is_ok(),
        };
        if sooner {
            attempt = 0;
        }
        if wait.is_some() {
            tokio::time::sleep(SPACING).await;
        }
    }
}

#[cfg(test)]
#[path = "mesh_role_tests.rs"]
mod tests;

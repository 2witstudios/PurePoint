//! Which phones and computers may answer for the person on this one
//! (HAND-5.12). A mesh member can be in by an agent, or by somebody at another
//! computer. So what only the person can say counts from one only once they
//! let it in here, or confirmed it here.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::sync::{Mutex, PoisonError};

use pu_core::mesh::policy::Policy;
use pu_core::private_fs::write_private_file;
use pu_core::protocol::Response;
use serde::{Deserialize, Serialize};

use super::Engine;
use super::mesh::Refusal;
use super::mesh_devices::{mesh_refusal, refusal};
use crate::principal::Principal;

/// What a phone or computer gets that isn't confirmed here.
pub(crate) const NOT_CONFIRMED: &str = "NOT_CONFIRMED";

/// In the mesh's folder. It stays there when this computer leaves, which an
/// agent may ask for: that neither empties it nor starts it again.
const FILE: &str = "confirmed.json";
/// Where one that can't be read goes when the next is written.
const DAMAGED: &str = "confirmed.damaged.json";
/// Beside it, once the person was asked which of the mesh are theirs: the
/// meshes, one in a line.
const ASKED: &str = "confirmed.asked";

/// What the person said of a member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Confirmed {
    mesh: String,
    /// Made from the member's key.
    member: String,
    /// Of its certificate: a member that left and is let in again gets another.
    serial: String,
    /// Unix seconds.
    at: i64,
    /// They said that it isn't theirs: it may not answer, and isn't offered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    not_mine: bool,
}

impl Confirmed {
    fn holds(&self, policy: &Policy) -> bool {
        let entry = policy.member(&self.member);
        self.mesh == policy.mesh_id && entry.is_some_and(|it| it.cert_serial == self.serial)
    }
}

#[derive(Debug, Default)]
pub(super) struct Confirming {
    /// One change of the file at a time.
    file: Mutex<()>,
    /// Who wanted to answer for the person since this daemon started, and
    /// wasn't confirmed.
    tried: Mutex<BTreeSet<String>>,
}

#[cfg(test)]
#[path = "confirmed_tests.rs"]
mod tests;

impl Engine {
    /// The members that may answer for the person here. Without a list that
    /// can be read, none may.
    pub(super) fn confirmed_here(&self) -> Vec<String> {
        self.said_of(true)
    }

    /// Of whom the person said that they are theirs, or that they aren't.
    fn said_of(&self, mine: bool) -> Vec<String> {
        let Some(policy) = self.mesh_policy() else {
            return Vec::new();
        };
        let all = self.read_confirmed().unwrap_or_else(|error| {
            tracing::error!(%error, "could not read who may answer for the person");
            Vec::new()
        });
        let all = all.into_iter();
        let all = all.filter(|it| it.not_mine != mine && it.holds(&policy));
        all.map(|it| it.member).collect()
    }

    /// Of those who tried to answer, who still isn't confirmed.
    pub(super) fn tried_to_answer(&self, confirmed: &[String]) -> Vec<String> {
        let policy = self.mesh_policy();
        let is_in = |id: &String| policy.as_ref().is_some_and(|it| it.member(id).is_some());
        let not_mine = self.said_of(false);
        let tried = self.confirming.tried.lock();
        let tried = tried.unwrap_or_else(PoisonError::into_inner);
        let open = |id: &&String| is_in(id) && !confirmed.contains(id) && !not_mine.contains(id);
        tried.iter().filter(open).cloned().collect()
    }

    /// Whom `principal` comes from that isn't confirmed here: the phone or the
    /// computer itself, and the computer that passes on what a phone says.
    fn unconfirmed(&self, principal: &Principal) -> Vec<String> {
        let Principal::Peer(peer) = principal else {
            return Vec::new();
        };
        let relay = peer.relay.iter().map(|relay| relay.member_id.as_str());
        self.not_confirmed(std::iter::once(peer.member_id()).chain(relay))
    }

    /// Those of `members` that aren't confirmed here.
    pub(super) fn not_confirmed<'a>(&self, members: impl Iterator<Item = &'a str>) -> Vec<String> {
        let mut members = members.peekable();
        if members.peek().is_none() {
            return Vec::new();
        }
        let confirmed = self.confirmed_here();
        members
            .filter(|id| !confirmed.iter().any(|it| it == id))
            .map(str::to_owned)
            .collect()
    }

    /// What has to be done before `principal` may answer for the person here,
    /// if anything has.
    pub(crate) fn confirm_first(&self, principal: &Principal) -> Option<String> {
        self.says_confirm(&self.unconfirmed(principal))
    }

    pub(super) fn says_confirm(&self, unconfirmed: &[String]) -> Option<String> {
        if unconfirmed.is_empty() {
            return None;
        }
        let names: Vec<_> = unconfirmed
            .iter()
            .map(|id| self.machine_name(Some(id)))
            .collect();
        Some(format!(
            "Confirm {} on {} first: Settings › Machines & devices, or `pu mesh confirm {}` in a terminal there.",
            names.join(" and "),
            self.machine_name(None),
            unconfirmed.join(" "),
        ))
    }

    /// `principal` wants to say what only the person can.
    pub(crate) fn may_answer_for_the_person(&self, principal: &Principal) -> Result<(), Refusal> {
        let unconfirmed = self.unconfirmed(principal);
        match self.says_confirm(&unconfirmed) {
            None => Ok(()),
            Some(says) => {
                self.tried(unconfirmed);
                Err(refusal(NOT_CONFIRMED, says))
            }
        }
    }

    /// [`Self::confirm_first`], for a phone or a computer that shows a chat
    /// here: the person may want to answer from it.
    pub(crate) fn confirm_to_answer(&self, principal: &Principal) -> Option<String> {
        let unconfirmed = self.unconfirmed(principal);
        let says = self.says_confirm(&unconfirmed)?;
        self.tried(unconfirmed);
        Some(says)
    }

    /// `members` are offered for confirming, where the person is.
    pub(super) fn tried(&self, members: Vec<String>) {
        let is_new = {
            let tried = self.confirming.tried.lock();
            let mut tried = tried.unwrap_or_else(PoisonError::into_inner);
            let before = tried.len();
            tried.extend(members);
            tried.len() != before
        };
        if is_new {
            self.mesh_admins_changed();
        }
    }

    /// `MeshConfirm`: from now on `members` may answer for the person here.
    /// Whoever calls this made sure that the person asks.
    pub(super) async fn mesh_confirm(&self, members: Vec<String>) -> Response {
        let confirmed = self.confirm(members).await;
        self.said_whose(confirmed).await
    }

    /// `MeshNotMine`: `member` may not answer for the person here, nor is it
    /// offered to them. Whoever calls this made sure that the person asks.
    pub(super) async fn mesh_not_mine(&self, member: String) -> Response {
        let said = async {
            let _edit = self.mesh_edits.lock().await;
            let policy = self.policy_with(std::iter::once(&member))?;
            self.write_confirmed(&policy, &BTreeSet::from([member.clone()]), false)
                .map_err(|error| {
                    tracing::error!(%error, "could not write who may not answer for the person");
                    refusal(
                        "IO_ERROR",
                        format!("nothing was changed: PurePoint couldn't write it down: {error}"),
                    )
                })?;
            self.join_audit("not_mine", &member);
            Ok(())
        };
        self.said_whose(said.await).await
    }

    /// `MeshAskedWhose`: the person isn't asked again here.
    pub(super) async fn mesh_asked_whose(&self) -> Response {
        let noted = async {
            let _edit = self.mesh_edits.lock().await;
            let policy = self.policy_with(std::iter::empty())?;
            let Some(store) = self.mesh_store_if_any() else {
                return Ok(());
            };
            let mut asked = self.asked_whose_in();
            if !asked.contains(&policy.mesh_id) {
                asked.push(policy.mesh_id);
            }
            let asked = asked.join("\n");
            write_private_file(&store.dir().join(ASKED), asked.as_bytes()).map_err(|error| {
                refusal(
                    "IO_ERROR",
                    format!("you may be asked again: PurePoint couldn't write it down: {error}"),
                )
            })
        };
        self.said_whose(noted.await).await
    }

    /// The meshes in which the person was asked which are theirs.
    fn asked_whose_in(&self) -> Vec<String> {
        let read = self
            .mesh_store_if_any()
            .and_then(|store| std::fs::read_to_string(store.dir().join(ASKED)).ok());
        let read = read.unwrap_or_default();
        read.lines().map(str::to_owned).collect()
    }

    /// Whether the person is to be asked by itself, once, which phones and
    /// computers are theirs: they said nothing of any yet.
    pub(super) fn asks_whose(&self, confirmed: &[String]) -> bool {
        let Some(policy) = self.mesh_policy() else {
            return false;
        };
        let me = self.own_member_id();
        let not_mine = self.said_of(false);
        let open = |id: &String| me.as_ref() != Some(id) && !not_mine.contains(id);
        confirmed.is_empty()
            && policy.members.iter().any(|it| open(&it.id))
            && !self.asked_whose_in().contains(&policy.mesh_id)
    }

    /// The mesh as `MeshStatus` says it, after the person said something of
    /// who is theirs; or why that wasn't taken.
    async fn said_whose(&self, said: Result<(), Refusal>) -> Response {
        match said {
            Ok(()) => {
                self.mesh_admins_changed();
                // What a phone says of a chat here may have changed.
                self.own_tools().tell();
                self.handle_mesh(pu_core::protocol::Request::MeshStatus)
                    .await
            }
            Err(refused) => *refused,
        }
    }

    /// The mesh's policy, if all of `members` are others in it. By their IDs
    /// alone: anybody can have a name.
    fn policy_with<'a>(
        &self,
        mut members: impl Iterator<Item = &'a String>,
    ) -> Result<Policy, Refusal> {
        let policy = self
            .mesh_policy()
            .ok_or_else(|| mesh_refusal("this machine is in no mesh"))?;
        let me = self.own_member_id();
        match members.find(|id| policy.member(id).is_none() || me.as_ref() == Some(id)) {
            None => Ok(policy),
            Some(id) => Err(refusal(
                "MESH_MEMBER_NOT_FOUND",
                format!("no other phone or computer of this mesh has the ID {id}"),
            )),
        }
    }

    async fn confirm(&self, members: Vec<String>) -> Result<(), Refusal> {
        let _edit = self.mesh_edits.lock().await;
        let members: BTreeSet<String> = members.into_iter().collect();
        let policy = self.policy_with(members.iter())?;
        if members.is_empty() {
            return Err(refusal("INVALID_ARGUMENT", "it names nobody to confirm"));
        }
        if members.len() > 1 {
            let by_agents = self.members_by_agents(&policy).map_err(|error| {
                tracing::error!(%error, "could not read whom agents let in");
                refusal(
                    "CONFIRM_SINGLY",
                    "PurePoint can't read whom agents let in on this machine, so confirm each phone and computer singly",
                )
            })?;
            if let Some(id) = members.iter().find(|id| by_agents.contains(id)) {
                return Err(refusal(
                    "CONFIRM_SINGLY",
                    format!(
                        "an agent let {} in, so confirm that one singly",
                        self.machine_name(Some(id))
                    ),
                ));
            }
        }
        self.write_confirmed(&policy, &members, true)
            .map_err(|error| {
                tracing::error!(%error, "could not write who may answer for the person");
                refusal(
                    "IO_ERROR",
                    format!("nobody was confirmed: PurePoint couldn't write it down: {error}"),
                )
            })?;
        for member in &members {
            self.join_audit("confirm", member);
        }
        Ok(())
    }

    /// The person let `member` in at this computer, which says the same.
    pub(super) fn let_in_by_the_person(&self, policy: &Policy, member: &str) {
        let members = BTreeSet::from([member.to_owned()]);
        if let Err(error) = self.write_confirmed(policy, &members, true) {
            tracing::warn!(%error, "could not note who may answer for the person");
        }
    }

    fn read_confirmed(&self) -> std::io::Result<Vec<Confirmed>> {
        let Some(store) = self.mesh_store_if_any() else {
            return Ok(Vec::new());
        };
        match std::fs::read(store.dir().join(FILE)) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// That `members` too are the person's, or aren't. Nothing of a list that
    /// can't be read is taken over.
    fn write_confirmed(
        &self,
        policy: &Policy,
        members: &BTreeSet<String>,
        mine: bool,
    ) -> std::io::Result<()> {
        let Some(store) = self.mesh_store_if_any() else {
            return Ok(());
        };
        let _one = self
            .confirming
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let file = store.dir().join(FILE);
        let mut all = match self.read_confirmed() {
            Ok(all) => all,
            Err(error) => {
                tracing::warn!(%error, "who may answer for the person can't be read: a new list begins");
                std::fs::rename(&file, store.dir().join(DAMAGED))?;
                Vec::new()
            }
        };
        all.retain(|it| {
            // Another mesh's stay: this computer may join it again.
            it.mesh != policy.mesh_id || (it.holds(policy) && !members.contains(&it.member))
        });
        let at = chrono::Utc::now().timestamp();
        all.extend(members.iter().filter_map(|id| {
            Some(Confirmed {
                mesh: policy.mesh_id.clone(),
                member: id.clone(),
                serial: policy.member(id)?.cert_serial.clone(),
                at,
                not_mine: !mine,
            })
        }));
        write_private_file(&file, &serde_json::to_vec_pretty(&all)?)
    }
}

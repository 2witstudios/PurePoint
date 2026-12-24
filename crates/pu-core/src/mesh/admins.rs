//! Admins that another admin made (MESH-ISSUE.23, plan "Make a machine an
//! admin from another admin").
//!
//! The recovery key signs the **founding** admins ([`AdminSet`]). Inside one
//! epoch a founding admin may make a machine an admin, with an entry in the
//! signed policy: an [`Addition`]. An **added** admin does everything an
//! admin does except that. Any admin may undo an addition, with a
//! [`Withdrawal`], or revoke the machine. The admin that made an entry signs
//! it, and an added one names the addition it holds its role by (`via`). So
//! each entry proves itself, whoever hands it on and whatever policy it is in.
//!
//! - An addition counts while it isn't withdrawn and its machine isn't
//!   revoked ([`Pool::counting`]). An addition of the same machine later is
//!   another one: nothing made under the first comes back with it.
//! - A founding admin is one for the whole epoch, by the key the recovery key
//!   signed: no entry and no roster changes that ([`Policy::is_founding`]).
//! - A founding admin's removals always count. One by an added admin counts
//!   where that admin is one, and stops counting only when a **founding**
//!   admin ends that role ([`Founders::merge`]).
//! - Two admins' word for one removal is two proofs, both kept until a
//!   founding admin gives its own.
//! - Whoever signs a policy signs again, as its own, each removal in it whose
//!   maker is no admin any more, and a founding admin every one
//!   ([`Founders::settle`]). So after a founding admin signs, nothing in the
//!   policy depends on an added one's standing (A13).
//! - What a machine holds that its policy doesn't list is kept in the
//!   envelope beside it ([`Entries`], unsigned as a whole) and handed on with
//!   it, until a signature folds it in.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::jcs;
use super::policy::{
    AdminKey, AdminSet, Envelope, MAX_VERSION_STEP, Policy, Revoked, SignedAdminSet, policy_error,
    verify_es256,
};
use super::root::{MemberKind, MeshError, hex, member_id_from_spki};
use crate::identity::MachineIdentity;

/// The most additions one epoch takes, those undone since included unless a
/// founding admin revoked the machine. Only making another admin is refused
/// at it: nothing that ends a role or removes a machine ever is.
pub const MAX_ADMINS_ADDED: usize = 64;

/// What a machine or device says it can do when it reads a policy that
/// names added admins: a session's hello and a join request list it. One
/// from before v0.19 refuses such a policy, and misses what follows it.
pub const FEATURE: &str = "admins_added";

/// The most entries of each kind kept beside a policy: all of them and the
/// largest policy fit one message.
const MAX_ADDED_BESIDE: usize = 128;
const MAX_WITHDRAWN_BESIDE: usize = 192;
const MAX_REVOKED_BESIDE: usize = 512;

/// The most revocations of one added admin in a policy, and as many beside
/// it: what one makes takes none of another's room.
const MAX_EACH: usize = 128;

/// How many revocations a signer may have made when it still gives its word
/// for another's: a founding admin, and an added one. The rest of its room is
/// for its own ([`Founders::settle`]).
const FOUNDING_VOUCHES: usize = 256;
const ADDED_VOUCHES: usize = MAX_EACH / 2;

/// The longest reason and ID in a signed revocation, in bytes, the reason as
/// JSON.
const MAX_REASON: usize = 256;
const MAX_ID: usize = 64;

/// The most bytes a policy with added admins may have, by an added admin and
/// by a founding one, which always has room for what it has to end. With what
/// is kept beside it an envelope stays below the 1 MiB of one message.
const MAX_ADDED_POLICY: usize = 256 * 1024;
const MAX_FOUNDING_POLICY: usize = 512 * 1024;

/// How high a founding admin may set the version past a machine that is
/// further behind than [`MAX_VERSION_STEP`], in a mesh with added admins: an
/// added one that ran the count up can't then put the founding one's next
/// policy out of reach. Past it only single steps count, so nobody can run
/// the count to its end in one signature.
const FOUNDING_REACH: u64 = 1 << 40;

/// One admin made by a founding one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Addition {
    pub admin: AdminKey,
    /// The founding admin that added it.
    pub by: String,
    /// 16 random bytes in hex: adding a machine again is another addition.
    pub nonce: String,
    /// Base64 of `by`'s ASN.1 DER ECDSA signature.
    pub sig: String,
}

/// An addition undone: the machine stays in the mesh, and is no admin by it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Withdrawal {
    pub addition: Addition,
    pub by: String,
    /// The hash of the addition that makes `by` an admin; none for a
    /// founding admin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub via: Option<String>,
    pub sig: String,
}

/// Signed entries about a mesh's admins and members: a policy's, or those
/// held beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Entries {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub admins_added: Vec<Addition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub admins_withdrawn: Vec<Withdrawal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub revoked: Vec<Revoked>,
}

impl Entries {
    pub fn is_empty(&self) -> bool {
        self.admins_added.is_empty() && self.admins_withdrawn.is_empty() && self.revoked.is_empty()
    }

    fn of(policy: &Policy) -> Self {
        Self {
            admins_added: policy.admins_added.clone(),
            admins_withdrawn: policy.admins_withdrawn.clone(),
            revoked: policy.revoked.clone(),
        }
    }

    /// The same with no signatures, which differ each time one is made.
    pub(super) fn unsigned(&self) -> Self {
        let mut bare = self.clone();
        let withdrawn = bare.admins_withdrawn.iter_mut();
        for addition in withdrawn.map(|w| (&mut w.sig, &mut w.addition.sig)) {
            addition.0.clear();
            addition.1.clear();
        }
        bare.admins_added.iter_mut().for_each(|a| a.sig.clear());
        bare.revoked.iter_mut().for_each(|r| r.sig = None);
        bare
    }

    /// Every addition named, the withdrawn ones too.
    fn additions(&self) -> impl Iterator<Item = &Addition> {
        let withdrawn = self.admins_withdrawn.iter().map(|w| &w.addition);
        self.admins_added.iter().chain(withdrawn)
    }
}

/// Who made an entry: the machine, and the addition it is an admin by.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Maker {
    id: String,
    via: Option<String>,
}

/// What ends an admin's role: additions withdrawn, and machines revoked.
#[derive(Debug, Clone, Default)]
struct Ended {
    withdrawn: BTreeSet<String>,
    revoked: BTreeSet<String>,
}

/// Additions a founding admin signed, by hash.
#[derive(Debug, Default)]
struct Pool(BTreeMap<String, Addition>);

impl Pool {
    /// The additions that count with `ended`.
    fn counting(&self, ended: &Ended) -> BTreeSet<String> {
        let counts = |(hash, addition): &(&String, &Addition)| {
            !ended.withdrawn.contains(*hash) && !ended.revoked.contains(&addition.admin.id)
        };
        let counting = self.0.iter().filter(counts);
        counting.map(|(hash, _)| hash.clone()).collect()
    }

    fn admins<'a>(&'a self, counting: &'a BTreeSet<String>) -> impl Iterator<Item = &'a str> {
        counting
            .iter()
            .filter_map(|hash| self.0.get(hash))
            .map(|addition| addition.admin.id.as_str())
    }
}

/// The removals taken so far: one proof by each admin that vouches for one,
/// or a founding admin's alone.
#[derive(Debug, Default)]
struct Removals {
    withdrawn: Vec<(String, Withdrawal)>,
    revoked: Vec<Revoked>,
    /// Those carried here ([`carried_past`]): they end roles, and prove
    /// nothing to others, so they stand in for nobody's proof.
    carried: Vec<Revoked>,
}

impl Removals {
    fn withdraw(&mut self, hash: String, entry: Withdrawal) {
        let mut known = self.withdrawn.iter().filter(|(known, _)| *known == hash);
        if known.any(|(_, w)| w.via.is_none() || (&w.by, &w.via) == (&entry.by, &entry.via)) {
            return;
        }
        if entry.via.is_none() {
            self.withdrawn.retain(|(known, _)| *known != hash);
        }
        self.withdrawn.push((hash, entry));
    }

    fn revoke(&mut self, entry: Revoked) {
        let one = |known: &Revoked| entry.id.is_some() && known.id == entry.id;
        if self.revoked.iter().any(|known| {
            known.same(&entry) && (&known.by, &known.via) == (&entry.by, &entry.via)
                || entry.via.is_some() && known.via.is_none() && one(known)
        }) {
            return;
        }
        if entry.via.is_none() {
            self.revoked
                .retain(|known| known.via.is_none() || !one(known));
        }
        self.revoked.push(entry);
    }

    fn ended(&self) -> Ended {
        Ended {
            withdrawn: self
                .withdrawn
                .iter()
                .map(|(hash, _)| hash.clone())
                .collect(),
            revoked: self.everyone().filter_map(|r| r.id.clone()).collect(),
        }
    }

    /// Every revocation in force, the carried ones too.
    fn everyone(&self) -> impl Iterator<Item = &Revoked> {
        self.revoked.iter().chain(&self.carried)
    }

    /// The machines a founding admin revoked: for good, in this epoch.
    fn gone(&self) -> BTreeSet<String> {
        let founding = self.revoked.iter().filter(|r| r.via.is_none());
        founding.filter_map(|r| r.id.clone()).collect()
    }

    fn entries(&self) -> Entries {
        Entries {
            admins_added: Vec::new(),
            admins_withdrawn: self.withdrawn.iter().map(|(_, w)| w.clone()).collect(),
            revoked: self.everyone().cloned().collect(),
        }
    }
}

/// Whether `list` revokes the same as `entry`, whoever vouches for it. One
/// that names a machine and no certificate is of the machine for good, so it
/// covers every other of that machine, signed or not.
pub fn lists_revocation(list: &[Revoked], entry: &Revoked) -> bool {
    list.iter().any(|listed| {
        listed.same(entry)
            || (listed.id.is_some() && listed.cert_serial.is_none() && listed.id == entry.id)
    })
}

/// Whether `entry` revokes one of `policy`'s admins, or of its `founding`
/// ones alone.
pub(super) fn names_an_admin(policy: &Policy, entry: &Revoked, founding: bool) -> bool {
    let admins = policy.members.iter().filter(|m| m.admin);
    let mut admins = admins.filter(|m| !founding || policy.is_founding(&m.id));
    admins.any(|admin| {
        entry.id.as_deref() == Some(admin.id.as_str())
            || entry.cert_serial.as_deref() == Some(admin.cert_serial.as_str())
    })
}

/// The revocations a machine carries once it takes `policy`: in a new admin
/// set those in force `before` that it lacks, except one naming an admin of
/// it, which the recovery key outranks; within a set those already `carried`.
pub(super) fn carried_past(before: &Policy, carried: &[Revoked], policy: &Policy) -> Vec<Revoked> {
    let new_set = policy.admin_epoch > before.admin_epoch;
    let from = if new_set { &before.revoked } else { carried };
    from.iter()
        .filter(|entry| !lists_revocation(&policy.revoked, entry))
        .filter(|entry| !new_set || !names_an_admin(policy, entry, false))
        .map(Revoked::unsigned)
        .collect()
}

/// The founding admins of one epoch, whose hash every entry is signed under.
#[derive(Debug, Clone)]
pub struct Founders {
    set: AdminSet,
    hash: String,
}

impl Founders {
    /// From a set already verified against the root.
    pub fn of(signed: &SignedAdminSet) -> Result<Self, MeshError> {
        Ok(Self {
            set: signed.unverified()?,
            hash: sha256(&signed.set)?,
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }

    /// Whether both are the same signed set.
    pub fn same(&self, other: &Self) -> bool {
        self.hash == other.hash
    }

    fn addition_body(&self, addition: &Addition) -> Value {
        json!({
            "type": "pu-admin-add/1",
            "mesh_id": self.set.mesh_id,
            "set": self.hash,
            "admin": { "id": addition.admin.id, "spki": addition.admin.spki },
            "by": addition.by,
            "nonce": addition.nonce,
        })
    }

    fn withdrawal_body(&self, addition: &str, maker: &Maker) -> Value {
        let mut body = json!({
            "type": "pu-admin-withdraw/1",
            "mesh_id": self.set.mesh_id,
            "set": self.hash,
            "addition": addition,
            "by": maker.id,
        });
        name_via(&mut body, maker.via.as_ref());
        body
    }

    fn revocation_body(&self, entry: &Revoked, maker: &Maker) -> Value {
        let mut body = json!({
            "type": "pu-revoke/1",
            "mesh_id": self.set.mesh_id,
            "set": self.hash,
            "id": entry.id,
            "cert_serial": entry.cert_serial,
            "at": entry.at,
            "reason": entry.reason,
            "by": maker.id,
        });
        name_via(&mut body, maker.via.as_ref());
        body
    }

    fn hash_of(&self, addition: &Addition) -> Result<String, MeshError> {
        sha256(&self.addition_body(addition))
    }

    /// The key of the admin that `id` is by `via` (a founding one by none).
    fn key(&self, pool: &Pool, id: &str, via: Option<&String>) -> Option<Vec<u8>> {
        match via {
            None => self.set.admins.iter().find(|admin| admin.id == id),
            Some(via) => pool
                .0
                .get(via)
                .map(|parent| &parent.admin)
                .filter(|admin| admin.id == id),
        }
        .and_then(AdminKey::spki_der)
    }

    /// The additions among `additions` a founding admin signed.
    fn pool<'a>(&self, additions: impl Iterator<Item = &'a Addition>) -> Pool {
        let mut pool = Pool::default();
        for addition in additions {
            let nonce = addition.nonce.as_bytes();
            if nonce.len() != 32
                || !nonce.iter().all(u8::is_ascii_hexdigit)
                || addition.admin.spki_der().is_none()
                || self.contains(&addition.admin.id)
            {
                continue;
            }
            let body = self.addition_body(addition);
            let (Ok(hash), Some(key)) = (sha256(&body), self.key(&pool, &addition.by, None)) else {
                continue;
            };
            if !pool.0.contains_key(&hash) && verify_es256(&key, &body, &addition.sig).is_ok() {
                pool.0.insert(hash, addition.clone());
            }
        }
        pool
    }

    /// Who made a withdrawal, if its signature is theirs and a founding admin
    /// made the addition.
    fn withdrew(&self, pool: &Pool, hash: &str, entry: &Withdrawal) -> Option<Maker> {
        if !pool.0.contains_key(hash) {
            return None;
        }
        let maker = Maker {
            id: entry.by.clone(),
            via: entry.via.clone(),
        };
        let key = self.key(pool, &maker.id, maker.via.as_ref())?;
        verify_es256(&key, &self.withdrawal_body(hash, &maker), &entry.sig).ok()?;
        Some(maker)
    }

    /// Who made a revocation, if its signature is theirs. A signed one is of
    /// a machine, by its ID alone, never a founding admin. Only a founding
    /// admin signs one of a certificate, which a mesh may have from before.
    fn revoked_by(&self, pool: &Pool, entry: &Revoked) -> Option<Maker> {
        let named = match (&entry.id, &entry.cert_serial) {
            (Some(id), None) => !self.contains(id),
            (None, Some(_)) => entry.via.is_none(),
            _ => false,
        };
        let id = entry.id.as_ref().or(entry.cert_serial.as_ref());
        if !named || id.is_some_and(|id| id.len() > MAX_ID) || json_len(&entry.reason) > MAX_REASON
        {
            return None;
        }
        let maker = Maker {
            id: entry.by.clone()?,
            via: entry.via.clone(),
        };
        let key = self.key(pool, &maker.id, maker.via.as_ref())?;
        let sig = entry.sig.as_deref()?;
        verify_es256(&key, &self.revocation_body(entry, &maker), sig).ok()?;
        Some(maker)
    }

    /// Whether `maker`'s entries hold in a policy with `ended`: it is an
    /// admin still, or it ended that role itself (the last policy it signs).
    fn stands(&self, pool: &Pool, entries: &Entries, ended: &Ended, maker: &Maker) -> bool {
        let Some(via) = &maker.via else {
            return self.contains(&maker.id);
        };
        let mut ended = ended.clone();
        if self.ended_itself(entries, via) {
            ended.withdrawn.remove(via);
        }
        pool.counting(&ended).contains(via)
    }

    /// Whether the admin by `via` withdrew that addition itself.
    fn ended_itself(&self, entries: &Entries, via: &String) -> bool {
        entries.admins_withdrawn.iter().any(|entry| {
            entry.via.as_ref() == Some(via)
                && self.hash_of(&entry.addition).ok().as_ref() == Some(via)
        })
    }

    /// Whether `id` may sign a policy with these entries: a founding admin,
    /// or one of the additions naming it [stands](Self::stands).
    fn may_sign(&self, pool: &Pool, entries: &Entries, id: &str) -> bool {
        self.maker(pool, entries, id).is_some()
    }

    /// `id` as a maker of entries: a founding admin, or one by an addition
    /// that [stands](Self::stands).
    fn maker(&self, pool: &Pool, entries: &Entries, id: &str) -> Option<Maker> {
        let by = |via: Option<String>| Maker {
            id: id.to_string(),
            via,
        };
        if self.contains(id) {
            return Some(by(None));
        }
        let ended = self.ended(entries);
        let mine = pool.0.iter().filter(|(_, a)| a.admin.id == id);
        mine.map(|(hash, _)| by(Some(hash.clone())))
            .find(|maker| self.stands(pool, entries, &ended, maker))
    }

    /// Whether `id` is an admin with `entries`, its own withdrawal counted.
    fn now_admin(&self, pool: &Pool, entries: &Entries, id: &str) -> bool {
        let counting = pool.counting(&self.ended(entries));
        self.contains(id) || pool.admins(&counting).any(|admin| admin == id)
    }

    fn ended(&self, entries: &Entries) -> Ended {
        Ended {
            withdrawn: entries
                .admins_withdrawn
                .iter()
                .filter_map(|entry| self.hash_of(&entry.addition).ok())
                .collect(),
            revoked: entries
                .revoked
                .iter()
                .filter_map(|r| r.id.clone())
                .collect(),
        }
    }

    /// The key `signer` signs `policy` with, if its entries give it one.
    pub(super) fn signer_key(&self, policy: &Policy, signer: &str) -> Result<Vec<u8>, MeshError> {
        let added = policy.admins_added.iter();
        let withdrawn = policy.admins_withdrawn.iter().map(|w| &w.addition);
        self.set
            .admins
            .iter()
            .chain(added.chain(withdrawn).map(|addition| &addition.admin))
            .find(|admin| admin.id == signer)
            .and_then(AdminKey::spki_der)
            .ok_or_else(|| MeshError::Policy(format!("{signer} is not an admin")))
    }

    /// The admins of `policy`, founding and added, if its entries are well
    /// formed (A2) and `signer` may sign it.
    pub(super) fn check(
        &self,
        policy: &Policy,
        signer: &str,
    ) -> Result<BTreeSet<String>, MeshError> {
        let refuse = |why: &str| Err(MeshError::Policy(why.to_string()));
        let mut admins: BTreeSet<String> = self.set.admins.iter().map(|a| a.id.clone()).collect();
        let entries = Entries::of(policy);
        if !policy.names_added_admins() {
            // Founding admins only: the signature on the policy is enough.
            if policy
                .revoked
                .iter()
                .any(|r| r.by.is_some() || r.via.is_some() || r.sig.is_some())
            {
                return refuse("the policy names who revoked a member, and no added admin");
            }
            if !admins.contains(signer) {
                return Err(MeshError::Policy(format!("{signer} is not an admin")));
            }
            return Ok(admins);
        }
        let pool = self.pool(entries.additions());
        let ended = self.ended(&entries);
        let counting = pool.counting(&ended);
        let mut listed = BTreeSet::new();
        for addition in &entries.admins_added {
            let hash = self.hash_of(addition)?;
            if !counting.contains(&hash) || !listed.insert(hash) {
                return refuse("the policy adds an admin nobody may add");
            }
        }
        let vouched = |maker: Option<Maker>| {
            maker.is_some_and(|maker| self.stands(&pool, &entries, &ended, &maker))
        };
        let mut proofs = BTreeSet::new();
        for entry in &entries.admins_withdrawn {
            let hash = self.hash_of(&entry.addition)?;
            if !vouched(self.withdrew(&pool, &hash, entry)) {
                return refuse("the policy stops an admin on nobody's word");
            }
            if !proofs.insert((hash, &entry.by, &entry.via)) {
                return refuse("the policy withdraws one admin twice");
            }
        }
        if policy.revoked.iter().any(|r| self.names_a_founder(r)) {
            return refuse(FOUNDER_REVOKED);
        }
        for entry in &entries.revoked {
            if !vouched(self.revoked_by(&pool, entry)) {
                return refuse("the policy revokes a member on nobody's word");
            }
        }
        if !self.may_sign(&pool, &entries, signer) {
            return Err(MeshError::Policy(format!("{signer} is not an admin")));
        }
        admins.extend(pool.admins(&counting).map(str::to_string));
        Ok(admins)
    }

    pub(super) fn names_a_founder(&self, entry: &Revoked) -> bool {
        entry.id.as_deref().is_some_and(|id| self.contains(id))
    }

    /// What a machine holds after it hears `incoming` (A3, A5), the makers'
    /// additions with it.
    ///
    /// Founding admins' removals count first, from both sides. A removal an
    /// added admin made stays if it was held, unless one of those ended its
    /// maker's role; a new one counts only if its maker is an admin here,
    /// with everything held. So two added admins that remove each other can
    /// leave machines apart, until a founding admin signs (A13). What is
    /// `carried` here ends roles from the start.
    fn merge(&self, held: &Entries, incoming: &Entries, carried: &[Revoked]) -> (Pool, Removals) {
        let pool = self.pool(held.additions().chain(incoming.additions()));
        let mut taken = Removals {
            carried: carried.iter().map(Revoked::unsigned).collect(),
            ..Removals::default()
        };
        self.collect(&pool, &mut taken, held, |maker| maker.via.is_none());
        self.collect(&pool, &mut taken, incoming, |maker| maker.via.is_none());
        let founding = pool.counting(&taken.ended());
        self.collect(&pool, &mut taken, held, |maker| {
            maker.via.as_ref().is_some_and(|via| founding.contains(via))
        });
        let here = pool.counting(&taken.ended());
        self.collect(&pool, &mut taken, incoming, |maker| {
            maker.via.as_ref().is_some_and(|via| here.contains(via))
        });
        (pool, taken)
    }

    /// Take each removal in `entries` whose maker `counts`.
    fn collect(
        &self,
        pool: &Pool,
        taken: &mut Removals,
        entries: &Entries,
        counts: impl Fn(&Maker) -> bool,
    ) {
        for entry in &entries.admins_withdrawn {
            let Ok(hash) = self.hash_of(&entry.addition) else {
                continue;
            };
            if self
                .withdrew(pool, &hash, entry)
                .is_some_and(|m| counts(&m))
            {
                taken.withdraw(hash, entry.clone());
            }
        }
        for entry in &entries.revoked {
            // One without a name is a founding admin's, whose signature on
            // the policy it came in was checked there.
            let by_policy = entry.by.is_none() && !self.names_a_founder(entry);
            if by_policy || self.revoked_by(pool, entry).is_some_and(|m| counts(&m)) {
                taken.revoke(entry.clone());
            }
        }
    }

    /// What of `pool` and `taken` `policy` doesn't say: what is held beside
    /// it, in one order everywhere, founding admins' entries first. A
    /// withdrawal of a machine a founding admin revoked and an addition of
    /// one the roster doesn't list are dropped, as whoever signs next drops
    /// them.
    fn beyond(&self, pool: &Pool, taken: &Removals, policy: &Policy) -> Entries {
        let base = Entries::of(policy);
        let said = |hash: &String, entry: &Withdrawal| {
            base.admins_withdrawn.iter().any(|w| {
                self.hash_of(&w.addition).ok().as_ref() == Some(hash)
                    && (w.via.is_none() || (&w.by, &w.via) == (&entry.by, &entry.via))
            })
        };
        let gone = taken.gone();
        let mut withdrawn: Vec<&(String, Withdrawal)> = taken
            .withdrawn
            .iter()
            .filter(|(hash, w)| !gone.contains(&w.addition.admin.id) && !said(hash, w))
            .collect();
        withdrawn.sort_by_key(|(hash, w)| (w.via.clone(), hash.clone(), w.by.clone()));
        let mut withdrawn = by_turns(withdrawn, |(_, w)| w.via.clone());
        withdrawn.truncate(MAX_WITHDRAWN_BESIDE);
        let mut revoked: Vec<&Revoked> = taken
            .revoked
            .iter()
            // One without a signature proves nothing beside a policy.
            .filter(|entry| entry.by.is_some())
            .filter(|entry| {
                !base.revoked.iter().any(|known| {
                    known.same(entry) && (&known.by, &known.via) == (&entry.by, &entry.via)
                        || known.via.is_none()
                            && lists_revocation(std::slice::from_ref(known), entry)
                })
            })
            .collect();
        revoked.sort_by_key(|r| {
            let id = (r.id.clone(), r.cert_serial.clone());
            (r.via.clone(), id, r.at, r.reason.clone(), r.by.clone())
        });
        let mut each: BTreeMap<&String, usize> = BTreeMap::new();
        revoked.retain(|entry| {
            entry.via.as_ref().is_none_or(|via| {
                let count = each.entry(via).or_default();
                *count += 1;
                *count <= MAX_EACH
            })
        });
        let mut revoked = by_turns(revoked, |r| r.via.clone());
        revoked.truncate(MAX_REVOKED_BESIDE);
        // The additions that count, those the removals here are made by, and
        // those only an added admin's removal ended: whoever signs that
        // removal again has to know it ended a role ([`Self::settle`]).
        let ended = taken.ended();
        let mut wanted = pool.counting(&ended);
        wanted.retain(|hash| on_roster(policy, &pool.0[hash].admin.id));
        let removed = |id: &String| {
            let mut revoked = taken.revoked.iter().filter_map(|r| r.id.as_ref());
            revoked.any(|known| known == id) && !gone.contains(id)
        };
        let removed = pool.0.iter().filter(|(_, a)| removed(&a.admin.id));
        wanted.extend(removed.map(|(hash, _)| hash.clone()));
        let makers = withdrawn.iter().filter_map(|(_, entry)| entry.via.clone());
        wanted.extend(makers.chain(revoked.iter().filter_map(|entry| entry.via.clone())));
        let added = pool.0.iter().filter(|(hash, addition)| {
            wanted.contains(*hash)
                && !ended.withdrawn.contains(*hash)
                && !base.admins_added.contains(addition)
        });
        Entries {
            admins_added: added
                .map(|(_, a)| a.clone())
                .take(MAX_ADDED_BESIDE)
                .collect(),
            admins_withdrawn: withdrawn.into_iter().map(|(_, w)| w.clone()).collect(),
            revoked: revoked.into_iter().cloned().collect(),
        }
    }

    /// `policy` with `beside` in force too: every entry, the additions that
    /// count, and the roster's admin flags as they follow.
    pub(super) fn in_force(&self, policy: &mut Policy, beside: &Entries) {
        if beside.is_empty() {
            return;
        }
        let (pool, taken) = self.merge(&held(policy, beside), &Entries::default(), &[]);
        let counting = pool.counting(&taken.ended());
        // The policy's own first, as it lists them.
        let base = std::mem::take(&mut policy.revoked);
        let (own, others): (Vec<_>, Vec<_>) =
            taken.revoked.into_iter().partition(|r| base.contains(r));
        policy.revoked = own.into_iter().chain(others).collect();
        policy.admins_added = listed(&pool, &counting, policy);
        policy.admins_withdrawn = taken.withdrawn.into_iter().map(|(_, w)| w).collect();
        self.mark(policy);
    }

    /// End the role of every added admin `policy` revokes: a carried
    /// revocation is in force with no signature of its own.
    pub(super) fn end_revoked(&self, policy: &mut Policy) {
        let revoked = &policy.revoked;
        let gone = |id: &String| revoked.iter().any(|r| r.id.as_ref() == Some(id));
        policy.admins_added.retain(|a| !gone(&a.admin.id));
        self.mark(policy);
    }

    /// Mark the founding admins and those `admins_added` names, all of which
    /// count, as the roster's.
    fn mark(&self, policy: &mut Policy) {
        let added = policy.admins_added.iter().map(|a| a.admin.id.clone());
        let added: BTreeSet<String> = added.collect();
        for member in &mut policy.members {
            member.admin = self.set.contains(&member.id) || added.contains(&member.id);
        }
    }

    /// Make `policy` ready for `key` to sign: only additions that count, no
    /// withdrawal of a machine a founding admin revoked, and every removal
    /// vouched for by an admin whose word holds: `key`'s own for one whose
    /// maker's doesn't, and for every added admin's when `key` is a founding
    /// one's.
    ///
    /// `key` vouches for others' revocations, each maker's in turn, only
    /// until it has made [`FOUNDING_VOUCHES`] or [`ADDED_VOUCHES`], so nobody
    /// can take the room it needs for its own. The rest are what to hold
    /// beside the policy instead ([`Self::left_out`]): they stay in force for
    /// as long as their maker's word does. One that ended the role of an
    /// admin `policy` or `known`, what this machine held before, names is
    /// always vouched for.
    pub(super) fn settle(
        &self,
        policy: &mut Policy,
        known: &Entries,
        key: &dyn MachineIdentity,
    ) -> Result<Entries, MeshError> {
        let entries = Entries::of(policy);
        let pool = self.pool(entries.additions());
        let ended = self.ended(&entries);
        let me = self
            .maker(&pool, &entries, &member_of(key))
            .ok_or_else(not_an_admin)?;
        policy.admins_added = listed(&pool, &pool.counting(&ended), policy);
        let gone: BTreeSet<String> = entries
            .revoked
            .iter()
            .filter(|entry| {
                me.via.is_none()
                    || self
                        .revoked_by(&pool, entry)
                        .is_some_and(|maker| maker.via.is_none())
            })
            .filter_map(|entry| entry.id.clone())
            .collect();
        let holds = |maker: Option<Maker>| {
            maker.is_some_and(|maker| match (&maker.via, &me.via) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(_), Some(_)) => self.stands(&pool, &entries, &ended, &maker),
            })
        };
        let mut settled = Removals::default();
        let mut others = Vec::new();
        for mut entry in std::mem::take(&mut policy.admins_withdrawn) {
            let hash = self.hash_of(&entry.addition)?;
            if !pool.0.contains_key(&hash) || gone.contains(&entry.addition.admin.id) {
                continue;
            }
            if !holds(self.withdrew(&pool, &hash, &entry)) {
                entry.sig = sign(key, &self.withdrawal_body(&hash, &me))?;
                entry.by = me.id.clone();
                entry.via = me.via.clone();
            }
            settled.withdraw(hash, entry);
        }
        policy.admins_withdrawn = settled.entries().admins_withdrawn;
        let named = policy.names_added_admins();
        self.mark(policy);
        for mut entry in std::mem::take(&mut policy.revoked) {
            // A certificate an admin has is no other machine's to lose.
            let admins = policy.members.iter().filter(|member| member.admin);
            let serial = entry.cert_serial.clone();
            if admins
                .clone()
                .any(|m| serial.as_ref() == Some(&m.cert_serial))
                || (named && entry.id.is_some())
            {
                entry.cert_serial = None;
            }
            if self.names_a_founder(&entry) || (entry.id.is_none() && entry.cert_serial.is_none()) {
                continue;
            }
            if !holds(self.revoked_by(&pool, &entry)) {
                if entry.via.is_some() {
                    others.push(entry);
                    continue;
                }
                if entry.id.is_none() && me.via.is_some() {
                    continue;
                }
                if named {
                    self.vouch(&mut entry, &me, key)?;
                }
            }
            settled.revoke(entry);
        }
        let most = match me.via {
            None => FOUNDING_VOUCHES,
            Some(_) => ADDED_VOUCHES,
        };
        let is_mine = |r: &Revoked| !named || (r.by.as_ref() == Some(&me.id) && r.via == me.via);
        let mut made = settled.revoked.iter().filter(|r| is_mine(r)).count();
        let mut left = Vec::new();
        // One that ended an admin's role always stays, so the role does not
        // come back: there are no more than additions.
        let everyone = self.pool(entries.additions().chain(known.additions()));
        let ends_a_role = |r: &Revoked| {
            let mut admins = everyone.0.values().map(|addition| &addition.admin.id);
            admins.any(|id| r.id.as_ref() == Some(id))
        };
        for mut entry in by_turns(others, |r| r.via.clone()) {
            let known = |r: &Revoked| (r.via.is_none() || is_mine(r)) && r.id == entry.id;
            if settled.revoked.iter().any(known) {
                continue;
            }
            if made >= most && !ends_a_role(&entry) {
                left.push(entry);
                continue;
            }
            if named {
                self.vouch(&mut entry, &me, key)?;
            }
            settled.revoke(entry);
            made += 1;
        }
        policy.revoked = settled.revoked;
        if !named {
            // The signature on the policy is enough.
            for entry in &mut policy.revoked {
                *entry = entry.unsigned();
            }
        }
        Ok(Entries {
            // Their makers' roles, which this policy may end, and those a
            // removal here ended.
            admins_added: everyone.0.into_values().collect(),
            revoked: left,
            ..Entries::default()
        })
    }

    /// `entry` on the word of `me`, whose key is `key`.
    fn vouch(
        &self,
        entry: &mut Revoked,
        me: &Maker,
        key: &dyn MachineIdentity,
    ) -> Result<(), MeshError> {
        while json_len(&entry.reason) > MAX_REASON {
            entry.reason.pop();
        }
        entry.sig = Some(sign(key, &self.revocation_body(entry, me))?);
        entry.by = Some(me.id.clone());
        entry.via = me.via.clone();
        Ok(())
    }

    /// What to hold beside `policy`, just settled: of what it `left` out, all
    /// whose maker's word still holds.
    pub(super) fn left_out(&self, policy: &Policy, left: Entries) -> Entries {
        let (pool, taken) = self.merge(&held(policy, &left), &Entries::default(), &[]);
        self.beyond(&pool, &taken, policy)
    }

    /// What to hold beside `policy`, which stays as it is with `beside`, to
    /// have the removals in `next` in force too: `next` is settled, and too
    /// large to sign. None when one `signer` made isn't in force even so.
    pub(super) fn hold(
        &self,
        policy: &Policy,
        beside: &Entries,
        next: &Policy,
        signer: &str,
    ) -> Option<Entries> {
        let (pool, taken) = self.merge(&held(policy, beside), &Entries::of(next), &[]);
        let beside = self.beyond(&pool, &taken, policy);
        let now = held(policy, &beside);
        let made = |by: &str| by == signer;
        let all = next.revoked.iter().all(|entry| {
            !entry.by.as_deref().is_some_and(made) || lists_revocation(&now.revoked, entry)
        }) && next.admins_withdrawn.iter().all(|entry| {
            let ended = |known: &Withdrawal| known.addition == entry.addition;
            !made(&entry.by) || now.admins_withdrawn.iter().any(ended)
        });
        all.then_some(beside)
    }

    /// Whether `signer` may ask others to hold a policy of these bytes, in a
    /// mesh with added admins.
    pub(super) fn fits(&self, policy: &Policy, raw: &Value, signer: &str) -> Result<(), MeshError> {
        if !policy.names_added_admins() {
            return Ok(());
        }
        let most = if self.contains(signer) {
            MAX_FOUNDING_POLICY
        } else {
            MAX_ADDED_POLICY
        };
        if raw.to_string().len() > most {
            return Err(MeshError::TooLarge(format!(
                "the policy is larger than {} KiB: a founding admin has to sign the next one",
                most / 1024
            )));
        }
        let mut each: BTreeMap<&String, usize> = BTreeMap::new();
        for via in policy.revoked.iter().filter_map(|r| r.via.as_ref()) {
            *each.entry(via).or_default() += 1;
        }
        if each.values().any(|count| *count > MAX_EACH) {
            return Err(MeshError::TooLarge(format!(
                "one admin removed more than {MAX_EACH} machines: a founding admin has to sign the next policy"
            )));
        }
        Ok(())
    }

    /// Make the machine with `spki` an admin of `policy`, on `key`'s word.
    pub(super) fn add(
        &self,
        policy: &mut Policy,
        spki: &[u8],
        key: &dyn MachineIdentity,
    ) -> Result<(), MeshError> {
        self.may_add(policy, &member_of(key))?;
        let mut addition = Addition {
            admin: AdminKey::of(spki),
            by: member_of(key),
            nonce: hex(&rand::random::<[u8; 16]>()),
            sig: String::new(),
        };
        addition.sig = sign(key, &self.addition_body(&addition))?;
        policy.admins_added.push(addition);
        Ok(())
    }

    /// Whether `member` can add an admin to `policy`, or why not.
    pub(super) fn may_add(&self, policy: &Policy, member: &str) -> Result<(), MeshError> {
        if !self.contains(member) {
            return Err(MeshError::FoundingAdminNeeded(
                "Only an admin that made the mesh, or became one with the recovery key, can make another machine an admin.".into(),
            ));
        }
        let hashes = Entries::of(policy);
        let hashes: BTreeSet<String> = hashes
            .additions()
            .filter_map(|addition| self.hash_of(addition).ok())
            .collect();
        if hashes.len() >= MAX_ADMINS_ADDED {
            return Err(MeshError::AdminLimit(format!(
                "This mesh has made {MAX_ADMINS_ADDED} admins, counting those stopped since. Remove one of those machines from the mesh first."
            )));
        }
        Ok(())
    }

    /// Withdraw every addition of `member` in `policy`, on `key`'s word. A
    /// machine that withdraws itself does so under the very addition.
    pub(super) fn withdraw(
        &self,
        policy: &mut Policy,
        member: &str,
        key: &dyn MachineIdentity,
    ) -> Result<(), MeshError> {
        let entries = Entries::of(policy);
        let pool = self.pool(entries.additions());
        let maker = self
            .maker(&pool, &entries, &member_of(key))
            .ok_or_else(not_an_admin)?;
        let added = std::mem::take(&mut policy.admins_added);
        let (gone, left): (Vec<_>, Vec<_>) = added.into_iter().partition(|a| a.admin.id == member);
        policy.admins_added = left;
        for addition in gone {
            let hash = self.hash_of(&addition)?;
            let mut maker = maker.clone();
            if maker.id == member {
                maker.via = Some(hash.clone());
            }
            policy.admins_withdrawn.push(Withdrawal {
                sig: sign(key, &self.withdrawal_body(&hash, &maker))?,
                addition,
                by: maker.id,
                via: maker.via,
            });
        }
        Ok(())
    }

    /// Whether `signer` may sign `policy`.
    pub(super) fn check_signer(&self, policy: &Policy, signer: &str) -> Result<(), MeshError> {
        let entries = Entries::of(policy);
        let pool = self.pool(entries.additions());
        self.maker(&pool, &entries, signer)
            .map(drop)
            .ok_or_else(not_an_admin)
    }
}

/// Whether `policy`'s roster lists the machine `id`.
fn on_roster(policy: &Policy, id: &str) -> bool {
    policy
        .member(id)
        .is_some_and(|member| member.kind == MemberKind::Computer)
}

/// The additions in `counting` of machines `policy`'s roster lists.
fn listed(pool: &Pool, counting: &BTreeSet<String>, policy: &Policy) -> Vec<Addition> {
    counting
        .iter()
        .map(|hash| &pool.0[hash])
        .filter(|addition| on_roster(policy, &addition.admin.id))
        .cloned()
        .collect()
}

/// Why a policy that revokes a founding admin is refused.
pub(super) const FOUNDER_REVOKED: &str =
    "the policy revokes an admin: removing one takes the recovery key";

fn not_an_admin() -> MeshError {
    MeshError::Key(
        "this machine is not a mesh admin: one that made the mesh can make it one".into(),
    )
}

/// The entries in force with a policy and what is held beside it. Beside it,
/// one without a maker proves nothing.
pub(super) fn held(policy: &Policy, beside: &Entries) -> Entries {
    let mut all = Entries::of(policy);
    let added = beside.admins_added.iter().take(MAX_ADDED_BESIDE);
    all.admins_added.extend(added.cloned());
    let withdrawn = beside.admins_withdrawn.iter().take(MAX_WITHDRAWN_BESIDE);
    all.admins_withdrawn.extend(withdrawn.cloned());
    let named = beside.revoked.iter().filter(|entry| entry.by.is_some());
    all.revoked.extend(named.take(MAX_REVOKED_BESIDE).cloned());
    all
}

/// The envelope a machine holds after it takes `incoming` over the `held`
/// one, or why it doesn't (A3–A5): the policy verified, and what the held
/// one knew that it doesn't kept beside it.
///
/// A newer epoch, which the recovery key signed, starts at most at
/// [`MAX_VERSION_STEP`] and keeps nothing (the store carries the revocations
/// it drops, delta review N1). Within an epoch the founding admins are the
/// same, the version rises, by at most that step, and the signer is an admin
/// with everything known here. Only when the policy itself ends the role of
/// the held one's signer does the version not matter: an admin being removed
/// can't keep its removal out by counting up. The revocations `carried` here
/// end their machines' roles too ([`Founders::end_revoked`]).
pub(super) fn take(
    root: &[u8],
    mesh_id: &str,
    held_envelope: &Envelope,
    carried: &[Revoked],
    incoming: &Envelope,
) -> Result<(Envelope, Policy), MeshError> {
    let refuse = |why: String| Err(MeshError::Policy(why));
    let policy = incoming.verify(root, mesh_id)?;
    let cached = held_envelope.verify(root, mesh_id)?;
    let founders = Founders::of(&incoming.admins)?;
    founders.fits(&policy, &incoming.policy, &incoming.signer)?;
    let theirs = held(&policy, &incoming.beside);
    let keep = |(pool, taken): &(Pool, Removals)| {
        let mut envelope = incoming.clone();
        envelope.beside = founders.beyond(pool, taken, &policy);
        envelope
    };
    if policy.admin_epoch < cached.admin_epoch {
        return refuse(format!(
            "admin set {} is older than {}: rollback refused",
            policy.admin_epoch, cached.admin_epoch
        ));
    }
    if policy.admin_epoch > cached.admin_epoch {
        if policy.version > MAX_VERSION_STEP {
            return refuse(format!(
                "admin set {} starts at version {}: a new set starts at 1",
                policy.admin_epoch, policy.version
            ));
        }
        let merged = founders.merge(&theirs, &Entries::default(), &[]);
        return Ok((keep(&merged), policy));
    }
    // One epoch, one founding set: two recovery-key changes made from the
    // same stale copy can't replace each other by version.
    if !founders.same(&Founders::of(&held_envelope.admins)?) {
        return refuse(format!(
            "admin set {} differs from the one this machine holds: pull the newest policy first",
            policy.admin_epoch
        ));
    }
    let ours = held(&cached, &held_envelope.beside);
    let merged = founders.merge(&ours, &theirs, carried);
    let (pool, known) = (&merged.0, merged.1.entries());
    // The policy in which a machine ends its own role is the last it signs.
    let left_before = ours.admins_withdrawn.iter().any(|entry| {
        entry.by == incoming.signer
            && entry.addition.admin.id == incoming.signer
            && !founders.now_admin(pool, &known, &incoming.signer)
    });
    if left_before || !founders.may_sign(pool, &known, &incoming.signer) {
        return refuse(format!("{} is no admin any more", incoming.signer));
    }
    // By the policy's own word: proof beside an older one is no reason to go
    // back to it.
    let everyone = founders.pool(ours.additions().chain(theirs.additions()));
    let author_gone = !founders.may_sign(&everyone, &Entries::of(&policy), &held_envelope.signer);
    if !author_gone {
        if policy.version <= cached.version {
            return refuse(format!(
                "version {} is not newer than {}: rollback refused",
                policy.version, cached.version
            ));
        }
        // Signed ones are kept beside the policy; one that isn't proves
        // nothing there, so the policy has to list it.
        let unproven = |r: &&Revoked| r.by.is_none();
        if !cached
            .revoked
            .iter()
            .filter(unproven)
            .all(|r| lists_revocation(&policy.revoked, r))
        {
            return refuse("this policy drops a revocation: pull the newest policy first".into());
        }
    }
    let reached = founders.contains(&incoming.signer)
        && policy.names_added_admins()
        && policy.version <= FOUNDING_REACH;
    if policy.version.saturating_sub(cached.version) > MAX_VERSION_STEP && !reached {
        return refuse(format!(
            "version {} jumps too far past {}",
            policy.version, cached.version
        ));
    }
    Ok((keep(&merged), policy))
}

/// The `held` envelope with what `incoming`'s entries add to it, its policy
/// unchanged, and whether `incoming`'s signer is an admin with all of it.
/// Both verified, and of one founding set; `carried` as in [`take`].
pub(super) fn hear(
    held_envelope: &Envelope,
    carried: &[Revoked],
    cached: &Policy,
    incoming: &Envelope,
    policy: &Policy,
) -> Result<(Envelope, bool), MeshError> {
    let founders = Founders::of(&held_envelope.admins)?;
    founders.fits(policy, &incoming.policy, &incoming.signer)?;
    let ours = held(cached, &held_envelope.beside);
    // One without a maker is the policy's own: it proves nothing here.
    let mut theirs = held(policy, &incoming.beside);
    theirs.revoked.retain(|entry| entry.by.is_some());
    let (pool, taken) = founders.merge(&ours, &theirs, carried);
    let mut envelope = held_envelope.clone();
    envelope.beside = founders.beyond(&pool, &taken, cached);
    let admin = founders.now_admin(&pool, &taken.entries(), &incoming.signer);
    Ok((envelope, admin))
}

fn member_of(key: &dyn MachineIdentity) -> String {
    member_id_from_spki(MemberKind::Computer, key.public_key_spki())
}

fn name_via(body: &mut Value, via: Option<&String>) {
    if let Some(via) = via {
        body["via"] = json!(via);
    }
}

/// The bytes of `text` as JSON, without its quotes.
fn json_len(text: &str) -> usize {
    Value::from(text).to_string().len() - 2
}

/// `entries`, each maker's first, then each one's second, and so on: a limit
/// on the whole leaves every maker its share. A founding admin's come first.
fn by_turns<T>(entries: Vec<T>, via: impl Fn(&T) -> Option<String>) -> Vec<T> {
    let mut each: BTreeMap<String, usize> = BTreeMap::new();
    let mut turns: Vec<(usize, T)> = entries
        .into_iter()
        .map(|entry| {
            let turn = via(&entry).map_or(0, |via| {
                let turn = each.entry(via).or_default();
                *turn += 1;
                *turn
            });
            (turn, entry)
        })
        .collect();
    turns.sort_by_key(|(turn, _)| *turn);
    turns.into_iter().map(|(_, entry)| entry).collect()
}

fn sha256(value: &Value) -> Result<String, MeshError> {
    use sha2::Digest as _;
    let bytes = jcs::canonicalize(value).map_err(policy_error)?;
    Ok(hex(&sha2::Sha256::digest(&bytes)))
}

/// `key`'s signature over `value`'s canonical bytes, base64 ASN.1 DER.
pub(super) fn sign(key: &dyn MachineIdentity, value: &Value) -> Result<String, MeshError> {
    let bytes = jcs::canonicalize(value).map_err(policy_error)?;
    let sig = key
        .sign(&bytes)
        .map_err(|e| MeshError::Key(e.to_string()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(sig))
}

#[cfg(test)]
#[path = "admins_tests.rs"]
mod tests;

//! Admins that another admin made (MESH-ISSUE.23, plan "Make a machine an
//! admin from another admin").
//!
//! The recovery key signs the **founding** admins ([`AdminSet`]). Inside one
//! epoch any admin may add an admin, and undo that again, with an entry in
//! the signed policy: an [`Addition`], a [`Withdrawal`], or a revocation of
//! the machine. Each entry is signed by the admin that made it and names the
//! addition that admin holds its role by (`via`; none for a founding one).
//! So each proves itself, whoever hands it on and whatever policy it is in.
//!
//! - An addition counts while the one it hangs from does, it isn't withdrawn
//!   and its machine isn't revoked ([`Pool::counting`]). An addition of the
//!   same machine later is another one: nothing that hung from the first, or
//!   was made under it, comes back with it.
//! - A founding admin can't be removed inside an epoch, so its removals
//!   always count. One by an added admin counts where that admin is one, and
//!   stops counting only when a **founding** admin ends that role
//!   ([`Founders::merge`]). That keeps the entries a machine holds from ever
//!   going round in a circle.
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

/// The most additions, and the most withdrawals, one policy lists. A machine
/// revoked for good takes its own off the lists.
pub const MAX_ADMIN_ENTRIES: usize = 64;

/// The most revocations kept beside a policy.
const MAX_REVOKED_BESIDE: usize = 1024;

/// How high a founding admin may set the version past a machine that is
/// further behind than [`MAX_VERSION_STEP`], in a mesh with added admins: an
/// added one that ran the count up can't then put the founding one's next
/// policy out of reach. Past it only single steps count, so nobody can run
/// the count to its end in one signature.
const FOUNDING_REACH: u64 = 1 << 40;

/// One admin made by another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Addition {
    pub admin: AdminKey,
    /// The admin that added it.
    pub by: String,
    /// The hash of the addition that makes `by` an admin; none for a
    /// founding admin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub via: Option<String>,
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

/// Additions whose signatures verify up to a founding admin, by hash.
#[derive(Debug, Default)]
struct Pool(BTreeMap<String, Addition>);

impl Pool {
    /// The additions that count with `ended`: each hangs from a founding
    /// admin or from another that counts.
    fn counting(&self, ended: &Ended) -> BTreeSet<String> {
        let mut counting = BTreeSet::new();
        loop {
            let before = counting.len();
            for (hash, addition) in &self.0 {
                if !ended.withdrawn.contains(hash)
                    && !ended.revoked.contains(&addition.admin.id)
                    && addition
                        .via
                        .as_ref()
                        .is_none_or(|via| counting.contains(via))
                {
                    counting.insert(hash.clone());
                }
            }
            if counting.len() == before {
                return counting;
            }
        }
    }

    fn admins<'a>(&'a self, counting: &'a BTreeSet<String>) -> impl Iterator<Item = &'a str> {
        counting
            .iter()
            .filter_map(|hash| self.0.get(hash))
            .map(|addition| addition.admin.id.as_str())
    }
}

/// The removals taken so far, one for each thing removed: a founding
/// admin's word over an added one's.
#[derive(Debug, Default)]
struct Removals {
    withdrawn: BTreeMap<String, Withdrawal>,
    revoked: Vec<Revoked>,
}

impl Removals {
    fn ended(&self) -> Ended {
        Ended {
            withdrawn: self.withdrawn.keys().cloned().collect(),
            revoked: self.revoked.iter().filter_map(|r| r.id.clone()).collect(),
        }
    }

    fn entries(&self) -> Entries {
        Entries {
            admins_added: Vec::new(),
            admins_withdrawn: self.withdrawn.values().cloned().collect(),
            revoked: self.revoked.clone(),
        }
    }
}

/// Whether `list` revokes the same as `entry`, whoever vouches for it.
pub fn lists_revocation(list: &[Revoked], entry: &Revoked) -> bool {
    list.iter().any(|listed| listed.same(entry))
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
        let mut body = json!({
            "type": "pu-admin-add/1",
            "mesh_id": self.set.mesh_id,
            "set": self.hash,
            "admin": { "id": addition.admin.id, "spki": addition.admin.spki },
            "by": addition.by,
            "nonce": addition.nonce,
        });
        name_via(&mut body, addition.via.as_ref());
        body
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

    /// The additions among `additions` signed all the way up from a founding
    /// admin.
    fn pool<'a>(&self, additions: impl Iterator<Item = &'a Addition>) -> Pool {
        let mut left: Vec<(String, &Addition)> = additions
            .filter(|a| a.nonce.len() == 32 && a.nonce.bytes().all(|b| b.is_ascii_hexdigit()))
            .filter(|a| a.admin.spki_der().is_some() && !self.contains(&a.admin.id))
            .filter_map(|a| Some((self.hash_of(a).ok()?, a)))
            .collect();
        let mut pool = Pool::default();
        loop {
            let before = left.len();
            left.retain(|(hash, addition)| {
                if pool.0.contains_key(hash) {
                    return false;
                }
                // Its maker isn't known (yet): perhaps the next round.
                let Some(key) = self.key(&pool, &addition.by, addition.via.as_ref()) else {
                    return true;
                };
                if verify_es256(&key, &self.addition_body(addition), &addition.sig).is_ok() {
                    pool.0.insert(hash.clone(), (*addition).clone());
                }
                false
            });
            if left.len() == before {
                return pool;
            }
        }
    }

    /// Who made a withdrawal, if its signature is theirs.
    fn withdrew(&self, pool: &Pool, hash: &str, entry: &Withdrawal) -> Option<Maker> {
        let maker = Maker {
            id: entry.by.clone(),
            via: entry.via.clone(),
        };
        let key = self.key(pool, &maker.id, maker.via.as_ref())?;
        verify_es256(&key, &self.withdrawal_body(hash, &maker), &entry.sig).ok()?;
        Some(maker)
    }

    /// Who made a revocation, if its signature is theirs. None may name a
    /// founding admin.
    fn revoked_by(&self, pool: &Pool, entry: &Revoked) -> Option<Maker> {
        if entry.id.as_deref().is_some_and(|id| self.contains(id)) {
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
        if entries.admins_added.len() > MAX_ADMIN_ENTRIES
            || entries.admins_withdrawn.len() > MAX_ADMIN_ENTRIES
        {
            return refuse("the policy lists too many added admins");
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
        // Each is counted under its own list: a withdrawn one never does.
        if ended.withdrawn.len() != entries.admins_withdrawn.len() {
            return refuse("the policy withdraws one admin twice");
        }
        let vouched = |maker: Option<Maker>| {
            maker.is_some_and(|maker| self.stands(&pool, &entries, &ended, &maker))
        };
        for entry in &entries.admins_withdrawn {
            if !vouched(self.withdrew(&pool, &self.hash_of(&entry.addition)?, entry)) {
                return refuse("the policy stops an admin on nobody's word");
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
    /// leave machines apart, until a founding admin signs (A13).
    fn merge(&self, held: &Entries, incoming: &Entries) -> (Pool, Removals) {
        let pool = self.pool(held.additions().chain(incoming.additions()));
        let mut taken = Removals::default();
        self.collect(&pool, &mut taken, held, |maker| maker.via.is_none());
        self.collect(&pool, &mut taken, incoming, |maker| maker.via.is_none());
        let founding = pool.counting(&taken.ended());
        self.collect(&pool, &mut taken, held, |maker| {
            maker.via.as_ref().is_none_or(|via| founding.contains(via))
        });
        let here = pool.counting(&taken.ended());
        self.collect(&pool, &mut taken, incoming, |maker| {
            maker.via.as_ref().is_none_or(|via| here.contains(via))
        });
        // Whatever a founding admin ended is of no more use to anyone.
        let mut pool = pool;
        pool.0.retain(|hash, _| founding.contains(hash));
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
                .is_none_or(|m| !counts(&m))
            {
                continue;
            }
            match taken.withdrawn.get(&hash) {
                Some(known) if (&known.via, &known.by) <= (&entry.via, &entry.by) => {}
                _ => {
                    taken.withdrawn.insert(hash, entry.clone());
                }
            }
        }
        for entry in &entries.revoked {
            // One without a name is a founding admin's, whose signature on
            // the policy it came in was checked there.
            let by_policy = entry.by.is_none() && !self.names_a_founder(entry);
            if !by_policy
                && self
                    .revoked_by(pool, entry)
                    .is_none_or(|maker| !counts(&maker))
            {
                continue;
            }
            match taken.revoked.iter_mut().find(|known| known.same(entry)) {
                Some(known) if (&known.via, &known.by) <= (&entry.via, &entry.by) => {}
                Some(known) => *known = entry.clone(),
                None => taken.revoked.push(entry.clone()),
            }
        }
    }

    /// What of `pool` and `taken` `policy` doesn't say: what is held beside
    /// it, in one order everywhere. A withdrawal that isn't
    /// [needed](Self::needed) and an addition of a machine the roster
    /// doesn't list are dropped, as whoever signs next drops them.
    fn beyond(&self, pool: &Pool, taken: &Removals, policy: &Policy) -> Entries {
        let base = &Entries::of(policy);
        let said = self.ended(base);
        let ended = taken.ended();
        let counting = pool.counting(&ended);
        let listed: BTreeSet<String> = base
            .admins_added
            .iter()
            .filter_map(|addition| self.hash_of(addition).ok())
            .collect();
        let mut withdrawn: Vec<(&String, &Withdrawal)> = taken
            .withdrawn
            .iter()
            .filter(|(hash, entry)| {
                !said.withdrawn.contains(*hash) && Self::needed(&entry.addition, &counting, &ended)
            })
            .collect();
        let mut revoked: Vec<&Revoked> = taken
            .revoked
            .iter()
            // One without a signature proves nothing beside a policy.
            .filter(|entry| entry.by.is_some() && !lists_revocation(&base.revoked, entry))
            .collect();
        withdrawn.sort_by_key(|(hash, entry)| (entry.via.is_some(), (*hash).clone()));
        withdrawn.truncate(MAX_ADMIN_ENTRIES);
        revoked.sort_by_key(|r| {
            let id = (r.id.clone(), r.cert_serial.clone());
            (r.via.is_some(), id, r.at, r.reason.clone())
        });
        revoked.truncate(MAX_REVOKED_BESIDE);
        // The additions that count, and those the removals here are made by.
        let mut wanted = counting;
        wanted.retain(|hash| on_roster(policy, &pool.0[hash].admin.id));
        let makers = withdrawn.iter().filter_map(|(_, entry)| entry.via.as_ref());
        let makers = makers.chain(revoked.iter().filter_map(|entry| entry.via.as_ref()));
        for maker in makers {
            let mut next = Some(maker);
            while let Some(hash) = next {
                wanted.insert(hash.clone());
                next = pool.0.get(hash).and_then(|addition| addition.via.as_ref());
            }
        }
        let mut added: Vec<(&String, &Addition)> = pool
            .0
            .iter()
            .filter(|(hash, _)| wanted.contains(*hash) && !listed.contains(*hash))
            .filter(|(hash, _)| !taken.withdrawn.contains_key(*hash))
            .collect();
        added.sort_by_key(|(hash, addition)| (addition.via.is_some(), (*hash).clone()));
        added.truncate(MAX_ADMIN_ENTRIES);
        Entries {
            admins_added: added.into_iter().map(|(_, a)| a.clone()).collect(),
            admins_withdrawn: withdrawn.into_iter().map(|(_, w)| w.clone()).collect(),
            revoked: revoked.into_iter().cloned().collect(),
        }
    }

    /// Whether a withdrawal of `addition` still does anything: its machine
    /// isn't revoked for good, and what it hung from counts. So an admin
    /// can't fill the list with withdrawals that outlast its own removal.
    fn needed(addition: &Addition, counting: &BTreeSet<String>, ended: &Ended) -> bool {
        !ended.revoked.contains(&addition.admin.id)
            && addition
                .via
                .as_ref()
                .is_none_or(|via| counting.contains(via))
    }

    /// `policy` with `beside` in force too: every entry, the additions that
    /// count, and the roster's admin flags as they follow.
    pub(super) fn in_force(&self, policy: &mut Policy, beside: &Entries) {
        if beside.is_empty() {
            return;
        }
        let (pool, taken) = self.merge(&held(policy, beside), &Entries::default());
        let counting = pool.counting(&taken.ended());
        let base = std::mem::take(&mut policy.revoked);
        policy.revoked = base
            .into_iter()
            .filter(|entry| lists_revocation(&taken.revoked, entry))
            .collect();
        for entry in taken.revoked {
            if !lists_revocation(&policy.revoked, &entry) {
                policy.revoked.push(entry);
            }
        }
        policy.admins_added = listed(&pool, &counting, policy);
        policy.admins_withdrawn = taken.withdrawn.into_values().collect();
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
    /// withdrawal of a machine revoked for good, and every removal vouched
    /// for by an admin whose word holds: `key`'s own for one whose maker's
    /// doesn't, and for every added admin's when `key` is a founding one's.
    pub(super) fn settle(
        &self,
        policy: &mut Policy,
        key: &dyn MachineIdentity,
    ) -> Result<(), MeshError> {
        let entries = Entries::of(policy);
        let pool = self.pool(entries.additions());
        let ended = self.ended(&entries);
        let counting = pool.counting(&ended);
        policy.admins_added = listed(&pool, &counting, policy);
        policy
            .admins_withdrawn
            .retain(|entry| Self::needed(&entry.addition, &counting, &ended));
        if policy.names_added_admins() {
            let me = self
                .maker(&pool, &entries, &member_of(key))
                .ok_or_else(not_an_admin)?;
            let holds = |maker: Option<Maker>| {
                maker.is_some_and(|maker| match (&maker.via, &me.via) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(_), Some(_)) => self.stands(&pool, &entries, &ended, &maker),
                })
            };
            for entry in &mut policy.admins_withdrawn {
                let hash = self.hash_of(&entry.addition)?;
                if !holds(self.withdrew(&pool, &hash, entry)) {
                    entry.sig = sign(key, &self.withdrawal_body(&hash, &me))?;
                    entry.by = me.id.clone();
                    entry.via = me.via.clone();
                }
            }
            for entry in &mut policy.revoked {
                if !holds(self.revoked_by(&pool, entry)) {
                    entry.sig = Some(sign(key, &self.revocation_body(entry, &me))?);
                    entry.by = Some(me.id.clone());
                    entry.via = me.via.clone();
                }
            }
        } else {
            for entry in &mut policy.revoked {
                (entry.by, entry.via, entry.sig) = (None, None, None);
            }
        }
        self.mark(policy);
        if policy.admins_added.len() > MAX_ADMIN_ENTRIES {
            return Err(MeshError::Policy(format!(
                "a mesh has at most {MAX_ADMIN_ENTRIES} added admins: stop one being an admin first"
            )));
        }
        if policy.admins_withdrawn.len() > MAX_ADMIN_ENTRIES {
            return Err(MeshError::Policy(format!(
                "the mesh already remembers {MAX_ADMIN_ENTRIES} machines that stopped being admins: remove the machine from the mesh instead"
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
        let maker = self.own_maker(policy, key)?;
        let mut addition = Addition {
            admin: AdminKey::of(spki),
            by: maker.id,
            via: maker.via,
            nonce: hex(&rand::random::<[u8; 16]>()),
            sig: String::new(),
        };
        addition.sig = sign(key, &self.addition_body(&addition))?;
        policy.admins_added.push(addition);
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
        let maker = self.own_maker(policy, key)?;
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

    fn own_maker(&self, policy: &Policy, key: &dyn MachineIdentity) -> Result<Maker, MeshError> {
        let entries = Entries::of(policy);
        let pool = self.pool(entries.additions());
        self.maker(&pool, &entries, &member_of(key))
            .ok_or_else(not_an_admin)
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
        "this machine is not a mesh admin: an admin with the recovery key can make it one".into(),
    )
}

/// The entries in force with a policy and what is held beside it. Beside it,
/// one without a maker proves nothing.
fn held(policy: &Policy, beside: &Entries) -> Entries {
    let mut all = Entries::of(policy);
    let few = |len: usize| len <= MAX_ADMIN_ENTRIES;
    if few(beside.admins_added.len())
        && few(beside.admins_withdrawn.len())
        && beside.revoked.len() <= MAX_REVOKED_BESIDE
    {
        all.admins_added.extend(beside.admins_added.iter().cloned());
        all.admins_withdrawn
            .extend(beside.admins_withdrawn.iter().cloned());
        let named = beside.revoked.iter().filter(|entry| entry.by.is_some());
        all.revoked.extend(named.cloned());
    }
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
/// can't keep its removal out by counting up.
pub(super) fn take(
    root: &[u8],
    mesh_id: &str,
    held_envelope: &Envelope,
    incoming: &Envelope,
) -> Result<(Envelope, Policy), MeshError> {
    let refuse = |why: String| Err(MeshError::Policy(why));
    let policy = incoming.verify(root, mesh_id)?;
    let cached = held_envelope.verify(root, mesh_id)?;
    let founders = Founders::of(&incoming.admins)?;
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
        let merged = founders.merge(&theirs, &Entries::default());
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
    let merged = founders.merge(&ours, &theirs);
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
/// Both verified, and of one founding set.
pub(super) fn hear(
    held_envelope: &Envelope,
    cached: &Policy,
    incoming: &Envelope,
    policy: &Policy,
) -> Result<(Envelope, bool), MeshError> {
    let founders = Founders::of(&held_envelope.admins)?;
    let ours = held(cached, &held_envelope.beside);
    // One without a maker is the policy's own: it proves nothing here.
    let mut theirs = held(policy, &incoming.beside);
    theirs.revoked.retain(|entry| entry.by.is_some());
    let (pool, taken) = founders.merge(&ours, &theirs);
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

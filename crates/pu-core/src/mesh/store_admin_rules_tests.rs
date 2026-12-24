//! What no admin's entries may do, whoever writes them: each made by hand,
//! as another program with an admin's key could, heard through `apply` and
//! `note_conflict`, and followed by a founding admin's signature.

use serde_json::{Value, json};

use super::admins::{add, fleet};
use super::*;
use crate::identity::MemoryKey;
use crate::mesh::admins::{Addition, Withdrawal, sign};
use crate::mesh::jcs;
use crate::mesh::policy::{Decision, LocalRestrictions, ProjectScope, authorize};

fn hash(value: &Value) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(jcs::canonicalize(value).unwrap());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `fields` as an entry of `kind` states them, made by `by`.
fn body(mesh: &Computer, kind: &str, fields: Value, by: &str, via: Option<&str>) -> Value {
    let mut body = fields;
    body["type"] = json!(kind);
    body["mesh_id"] = json!(mesh.policy().mesh_id);
    body["set"] = json!(hash(&mesh.envelope().admins.set));
    body["by"] = json!(by);
    if let Some(via) = via {
        body["via"] = json!(via);
    }
    body
}

fn hash_of(mesh: &Computer, addition: &Addition) -> String {
    let fields = json!({ "admin": addition.admin, "nonce": addition.nonce });
    hash(&body(mesh, "pu-admin-add/1", fields, &addition.by, None))
}

/// The addition that makes `admin` one.
fn role(admin: &Computer) -> String {
    let policy = admin.policy();
    let mut added = policy.admins_added.iter();
    let addition = added.find(|a| a.admin.id == admin.id()).unwrap();
    hash_of(admin, addition)
}

fn removal(by: &Computer, via: Option<&str>, mut entry: Revoked) -> Revoked {
    let fields = json!({
        "id": entry.id, "cert_serial": entry.cert_serial, "at": entry.at, "reason": entry.reason,
    });
    let body = body(by, "pu-revoke/1", fields, &by.id(), via);
    entry.sig = Some(sign(by.key.as_ref(), &body).unwrap());
    entry.by = Some(by.id());
    entry.via = via.map(Into::into);
    entry
}

fn withdrawal(by: &Computer, via: Option<&str>, addition: Addition) -> Withdrawal {
    let fields = json!({ "addition": hash_of(by, &addition) });
    let body = body(by, "pu-admin-withdraw/1", fields, &by.id(), via);
    Withdrawal {
        sig: sign(by.key.as_ref(), &body).unwrap(),
        addition,
        by: by.id(),
        via: via.map(Into::into),
    }
}

/// `policy` signed by `by` as it is, whatever it says.
fn signed(by: &Computer, policy: &Policy) -> Envelope {
    let value = serde_json::to_value(policy).unwrap();
    Envelope {
        sig: sign(by.key.as_ref(), &value).unwrap(),
        signer: by.id(),
        policy: value,
        beside: Entries::default(),
        ..by.envelope()
    }
}

/// Whether `at` gives `peer` everything, as it does an admin.
pub(super) fn trusts(at: &Computer, peer: &Computer) -> bool {
    let cert = peer.store.own_member(now()).unwrap().unwrap();
    let local = LocalRestrictions::default();
    let me = at.id();
    let scope = ProjectScope::None;
    authorize(&at.policy(), &local, &cert, &me, "kill", scope, now()) == Decision::Allowed
}

fn serial_of(at: &Computer, id: &str) -> String {
    at.policy().member(id).unwrap().cert_serial.clone()
}

/// The founding admin `first` is one everywhere, signs, and removes `other`.
fn still_in_charge(all: &[&Computer], other: &Computer) {
    let first = all[0];
    for machine in all {
        assert!(trusts(machine, first), "the founding admin is let in");
    }
    let signed = first.sign_again();
    for machine in &all[1..] {
        machine.hear(&signed);
        assert!(trusts(machine, first), "after it signs");
    }
    let (removed, _) = first.store.revoke(&other.id(), "out", None, now()).unwrap();
    for machine in all {
        machine.hear(&removed);
        assert!(trusts(machine, first));
        assert!(!trusts(machine, other));
        assert_eq!(machine.envelope().policy, removed.policy);
        // What it holds it accepts itself, and can sign from.
        machine.copy().store.policy().unwrap().unwrap();
    }
}

/// A removal never reaches a founding admin, by its ID or its certificate.
#[test]
fn given_a_removal_by_a_founding_admins_certificate_should_leave_it_in() {
    let (all, paper) = fleet(4);
    add(&all[0], &all[1], &all);
    let via = role(&all[1]);
    let (id, serial) = (all[0].id(), serial_of(&all[1], &all[0].id()));
    for named in [None, Some(id), Some(all[3].id())] {
        let entry = Revoked::new(named, Some(serial.clone()), now(), "mine");
        let entry = removal(&all[1], Some(&via), entry);
        for in_policy in [false, true] {
            let machines: Vec<Computer> = all.iter().map(Computer::copy).collect();
            let mut policy = machines[1].policy().next(now());
            if in_policy {
                policy.revoked.push(entry.clone());
            }
            let mut hostile = signed(&machines[1], &policy);
            if !in_policy {
                hostile.beside.revoked.push(entry.clone());
            }
            let mut rival = hostile.clone();
            rival.policy = machines[1].envelope().policy;
            rival.sig = machines[1].envelope().sig;
            rival.signer = machines[1].envelope().signer;
            machines[0].hear(&hostile);
            machines[2].hear(&hostile);
            machines[3].hear(&rival);
            let recovered = machines[0].copy();
            recovered.recover(&paper).unwrap();
            assert!(trusts(&recovered, &recovered));
            let machines = [&machines[0], &machines[2], &machines[3]];
            still_in_charge(&machines, &all[1]);
        }
    }
}

/// Nor one founding admin's another's, in a mesh with no added admin.
#[test]
fn given_two_founding_admins_neither_should_remove_the_other_without_the_key() {
    let (all, paper) = fleet(3);
    let two = all[1].recover(&paper).unwrap();
    all[0].store.apply(&two).unwrap();
    all[2].store.apply(&two).unwrap();
    let serial = serial_of(&all[1], &all[0].id());
    for named in [None, Some(all[0].id())] {
        let entry = Revoked::new(named, Some(serial.clone()), now(), "mine");
        let mut hostile = signed(&all[1], &all[1].policy().next(now()));
        hostile.beside.revoked = vec![removal(&all[1], None, entry)];
        for machine in [&all[0], &all[2]] {
            let machine = machine.copy();
            machine.hear(&hostile);
            assert!(trusts(&machine, &all[0]));
        }
        let first = all[0].copy();
        first.hear(&hostile);
        let next = first.sign_again();
        let other = all[2].copy();
        other.hear(&hostile);
        other.store.apply(&next).unwrap();
        assert!(trusts(&other, &all[0]));
        assert!(trusts(&first.copy(), &all[0]));
    }
}

/// Only an addition a founding admin signed can be undone: entries about
/// others are nothing, and no list of them keeps anyone from signing.
#[test]
fn given_withdrawals_of_additions_nobody_made_should_not_count() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let via = role(&all[1]);
    let made_up = || {
        let addition = Addition {
            admin: AdminKey::of(&computer().spki),
            nonce: "ab".repeat(16),
            sig: "AAAA".into(),
            ..all[1].policy().admins_added[0].clone()
        };
        withdrawal(&all[1], Some(&via), addition)
    };
    for count in [1, 64] {
        let machines: Vec<Computer> = all.iter().map(Computer::copy).collect();
        let mut policy = machines[1].policy().next(now());
        policy.admins_withdrawn = (0..count).map(|_| made_up()).collect();
        let in_policy = signed(&machines[1], &policy);
        let mut beside = machines[1].envelope();
        beside.beside.admins_withdrawn = (0..count).map(|_| made_up()).collect();
        let machines = [&machines[0], &machines[2], &machines[3]];
        for machine in machines {
            machine.hear(&in_policy);
            machine.hear(&beside);
            assert!(machine.policy().admins_withdrawn.is_empty(), "{count}");
        }
        still_in_charge(&machines, &all[1]);
        // A role can still be given and ended.
        let first = machines[0];
        first.store.add_admin(&all[2].spki, now()).unwrap();
        first.store.stop_admin(&all[2].id(), now()).unwrap();
    }
}

/// However many roles were given and ended, one can always be ended.
#[test]
fn given_many_roles_given_and_ended_should_still_end_one() {
    let (all, _) = fleet(3);
    add(&all[0], &all[2], &all);
    let first = &all[0].store;
    while first.add_admin(&all[1].spki, now()).is_ok() {
        first.stop_admin(&all[1].id(), now()).unwrap();
    }
    let stopped = first.stop_admin(&all[2].id(), now()).unwrap();
    all[1].store.apply(&stopped).unwrap();
    assert_eq!(all[1].admins(), [all[0].id()].into());
}

/// A founding admin is let in by its key, which the recovery key signed: no
/// other admin's roster shuts it out.
#[test]
fn given_a_changed_roster_entry_should_not_shut_a_founding_admin_out() {
    type Change = fn(&mut Policy, &str);
    let changes: [Change; 3] = [
        |policy, id| {
            let entry = policy.members.iter_mut().find(|m| m.id == id).unwrap();
            entry.cert_serial = "00".repeat(16);
        },
        |policy, id| {
            let mut entry = policy.member(id).unwrap().clone();
            entry.admin = false;
            policy.members.insert(0, entry);
        },
        // Someone else's entry with its certificate, to be removed with it.
        |policy, id| {
            let serial = policy.member(id).unwrap().cert_serial.clone();
            policy
                .members
                .iter_mut()
                .filter(|m| m.id != id)
                .for_each(|m| {
                    m.cert_serial = serial.clone();
                });
        },
    ];
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    for change in changes {
        let machines: Vec<Computer> = all.iter().map(Computer::copy).collect();
        let mut policy = machines[1].policy().next(now());
        change(&mut policy, &all[0].id());
        let hostile = signed(&machines[1], &policy);
        let machines = [&machines[0], &machines[2], &machines[3]];
        for machine in machines {
            machine.hear(&hostile);
        }
        still_in_charge(&machines, &all[1]);
    }
}

/// A role an admin ended stays ended when another's removal of that machine
/// lapses with the admin that made it.
#[test]
fn given_a_removal_that_lapses_the_role_ended_before_it_should_stay_ended() {
    let (all, _) = fleet(5);
    for n in [1, 2, 3] {
        add(&all[0], &all[n], &all);
    }
    let stopped = all[2].store.stop_admin(&all[1].id(), now()).unwrap();
    all[3].store.apply(&stopped).unwrap();
    let (removed, _) = all[3]
        .store
        .revoke(&all[1].id(), "too", None, now())
        .unwrap();
    all[4].store.apply(&removed).unwrap();
    // The founding admin heard of neither, and removes the last one.
    let (settled, _) = all[0]
        .store
        .revoke(&all[3].id(), "out", None, now())
        .unwrap();
    all[4].hear(&settled);
    assert!(!all[4].admins().contains(&all[1].id()));
    all[0].hear(&all[4].envelope());
    let settled = all[0].sign_again();
    all[4].store.apply(&settled).unwrap();
    assert_eq!(all[4].admins(), [&all[0], &all[2]].map(Computer::id).into());
}

/// Two admins' word for one removal is two proofs: it stands while either
/// does.
#[test]
fn given_a_removal_two_admins_vouch_for_should_outlast_either() {
    let (all, _) = fleet(5);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    for (honest, other) in [(&all[1], &all[2]), (&all[2], &all[1])] {
        let (first, last) = (all[0].copy(), all[4].copy());
        let maker = honest.copy();
        let (removed, _) = maker
            .store
            .revoke(&all[3].id(), "lost", None, now())
            .unwrap();
        last.store.apply(&removed).unwrap();
        let other = other.copy();
        other.store.apply(&removed).unwrap();
        let mut policy = other.policy().next(now());
        let entry = removal(&other, Some(&role(&other)), policy.revoked[0].unsigned());
        policy.revoked = vec![entry];
        last.hear(&signed(&other, &policy));
        let (settled, _) = first.store.revoke(&other.id(), "out", None, now()).unwrap();
        last.hear(&settled);
        assert!(last.policy().is_revoked(&all[3].id(), "-"));
        first.hear(&last.envelope());
        last.store.apply(&first.sign_again()).unwrap();
        assert!(last.policy().is_revoked(&all[3].id(), "-"));
    }
}

/// No machine writes a policy it would refuse, and says so instead.
#[test]
fn given_a_policy_it_would_refuse_should_not_write_it() {
    let (all, _) = fleet(2);
    let before = all[0].envelope();
    let mut wrong = all[0].policy().next(now());
    wrong.members.clear();
    assert!(all[0].store.publish(wrong, now()).is_err());
    assert_eq!(all[0].envelope(), before);
}

/// `count` removals by `by` of machines nobody knows, by the longest IDs.
fn junk(by: &Computer, via: Option<&str>, from: usize, count: usize) -> Vec<Revoked> {
    let entries = (from..from + count).map(|n| {
        let entry = Revoked::new(Some(format!("m-{n:062}")), None, now(), &"x".repeat(256));
        removal(by, via, entry)
    });
    entries.collect()
}

fn made_by(policy: &Policy, by: &Computer) -> usize {
    let made = policy.revoked.iter().filter(|r| r.by == Some(by.id()));
    made.count()
}

/// The next policy of `by`, as large as an added admin's may be.
fn full(by: &Computer, via: &str) -> Envelope {
    let mut policy = by.policy().next(now());
    policy.revoked = junk(by, Some(via), 0, 128);
    policy.name = String::new();
    let size = serde_json::to_string(&policy).unwrap().len();
    policy.name = "x".repeat(256 * 1024 - size);
    signed(by, &policy)
}

/// No limit on a policy blocks a removal, an added admin's or a founding
/// one's: what makes the policy too large needn't be removals.
#[test]
fn given_a_policy_as_large_as_it_may_be_should_still_remove_and_stop() {
    let (all, _) = fleet(5);
    for n in [1, 2] {
        add(&all[0], &all[n], &all);
    }
    let hostile = full(&all[1], &role(&all[1]));
    for machine in [&all[0], &all[2], &all[3]] {
        machine.store.apply(&hostile).unwrap();
    }
    let (first, other) = (&all[0], &all[2]);
    // Another change waits for a founding admin; a removal doesn't.
    assert!(other.store.rename(&other.id(), "new", now()).is_err());
    let heard = [&all[3], first];
    for gone in [&all[4], &all[1]] {
        let (removed, _) = other.store.revoke(&gone.id(), "out", None, now()).unwrap();
        for machine in heard {
            machine.hear(&removed);
            assert!(!trusts(machine, gone));
        }
        assert!(!trusts(other, gone));
    }
    let stopped = other.copy();
    let envelope = stopped.store.stop_admin(&stopped.id(), now()).unwrap();
    let last = all[3].copy();
    last.hear(&envelope);
    assert!(!last.admins().contains(&other.id()));
    // One founding signature settles it.
    let settled = first.sign_again();
    for machine in [other, &all[3]] {
        machine.store.apply(&settled).unwrap();
        assert!(!trusts(machine, &all[4]) && !trusts(machine, &all[1]));
        assert_eq!(machine.envelope(), settled);
    }
}

/// However many an added admin makes, again after each founding signature, a
/// founding admin gives its word for no more than its share of them, and
/// always signs its own.
#[test]
fn given_removals_without_end_a_founding_admin_should_keep_its_own_room() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let via = role(&all[1]);
    let (first, hostile, last) = (&all[0], &all[1], &all[2]);
    for round in 0..4 {
        let mut policy = hostile.policy().next(now());
        policy.revoked = junk(hostile, Some(&via), round * 1000, 128);
        let mut next = signed(hostile, &policy);
        next.beside.revoked = junk(hostile, Some(&via), round * 1000 + 500, 128);
        let signed = {
            first.store.apply(&next).unwrap();
            first.sign_again()
        };
        for machine in [hostile, last] {
            machine.store.apply(&signed).unwrap();
        }
        assert!(made_by(&first.policy(), first) <= 256, "{round}");
    }
    let (removed, _) = first
        .store
        .revoke(&hostile.id(), "out", None, now())
        .unwrap();
    assert_eq!(removed.signer, first.id());
    last.store.apply(&removed).unwrap();
    for machine in [first, last] {
        assert!(!trusts(machine, hostile));
        // What it had no word for ends with the one that made it.
        assert_eq!(machine.policy().revoked.len(), 257);
    }
}

/// What one admin makes takes no other's room, beside a policy or in the
/// other's own.
#[test]
fn given_one_admins_many_removals_should_leave_anothers_room() {
    let (all, _) = fleet(6);
    for n in [1, 2] {
        add(&all[0], &all[n], &all);
    }
    let via = role(&all[1]);
    let (hostile, honest, last) = (&all[1], &all[2], &all[3]);
    let mut many = hostile.policy().next(now());
    many.revoked = junk(hostile, Some(&via), 0, 129);
    let refused = signed(hostile, &many);
    assert!(
        last.copy().store.apply(&refused).is_err(),
        "one more than it may"
    );

    many.revoked.pop();
    let mut next = signed(hostile, &many);
    next.beside.revoked = junk(hostile, Some(&via), 500, 200);
    for machine in [honest, last] {
        machine.store.apply(&next).unwrap();
        assert_eq!(made_by(&machine.policy(), hostile), 256);
    }
    // It removes that one, so its word is the one left for the others: for
    // half its room.
    let (removed, _) = honest
        .store
        .revoke(&hostile.id(), "out", None, now())
        .unwrap();
    last.store.apply(&removed).unwrap();
    for machine in [honest, last] {
        assert!(!trusts(machine, hostile));
        assert_eq!(made_by(&machine.policy(), honest), 64);
        assert!(machine.policy().is_revoked(&format!("m-{:062}", 127), "-"));
    }
    for gone in [&all[4], &all[5]] {
        let (removed, _) = honest.store.revoke(&gone.id(), "out", None, now()).unwrap();
        assert_eq!(removed.signer, honest.id(), "it signs, and fills no limit");
        last.store.apply(&removed).unwrap();
        assert!(!trusts(last, gone));
    }
}

/// An addition `by` signs of a machine nobody knows.
fn addition_of(by: &Computer, spki: &[u8]) -> Addition {
    let mut addition = Addition {
        admin: AdminKey::of(spki),
        by: by.id(),
        nonce: "ab".repeat(16),
        sig: String::new(),
    };
    let fields = json!({ "admin": addition.admin, "nonce": addition.nonce });
    let body = body(by, "pu-admin-add/1", fields, &by.id(), None);
    addition.sig = sign(by.key.as_ref(), &body).unwrap();
    addition
}

/// The largest envelope an honest machine hands on fits in one message of
/// 1 MiB, with as much of every kind beside the policy as it keeps.
#[test]
fn given_the_most_beside_the_largest_policy_should_fit_one_message() {
    let (all, _) = fleet(7);
    for n in 1..6 {
        add(&all[0], &all[n], &all);
    }
    let first = &all[0];
    let last = &all[6];
    let made: Vec<Addition> = (0..300)
        .map(|_| addition_of(first, MemoryKey::generate().public_key_spki()))
        .collect();
    let (stopped, removed) = made.split_at(130);
    for (n, admin) in all[1..6].iter().enumerate() {
        let via = role(admin);
        let mut heard = last.envelope();
        let stop = |addition: &Addition| withdrawal(admin, Some(&via), addition.clone());
        heard.beside.admins_withdrawn = stopped.iter().map(stop).collect();
        heard.beside.admins_added = removed.to_vec();
        let reason = "x".repeat(256);
        let gone = removed.iter().skip(n * 34).take(34).map(|addition| {
            let id = Some(addition.admin.id.clone());
            removal(admin, Some(&via), Revoked::new(id, None, now(), &reason))
        });
        heard.beside.revoked = gone.collect();
        heard.beside.revoked.extend(junk(admin, Some(&via), 0, 200));
        last.hear(&heard);
    }
    let held = last.envelope().beside;
    let size = serde_json::to_string(&held).unwrap().len();
    assert_eq!(held.revoked.len(), 512);
    for admin in &all[1..6] {
        assert!(
            made_by(&last.policy(), admin) >= 512 / 5,
            "each has its share"
        );
        let stops = held.admins_withdrawn.iter().filter(|w| w.by == admin.id());
        assert!(stops.count() >= held.admins_withdrawn.len() / 5);
    }
    assert!(held.admins_withdrawn.len() >= 128);
    assert!(size + 512 * 1024 < 1000 * 1024, "{size}");
    first.hear(&last.envelope());
    first.sign_again();
}

/// A v0.18.6 policy with a removal that names only a certificate: it holds
/// after the update, in the policies signed next, and for a machine that
/// hears them.
#[test]
fn given_an_older_policys_removal_by_certificate_should_keep_it() {
    let (all, _) = fleet(5);
    let (first, gone) = (&all[0], &all[4]);
    let mut policy = first.policy().next(now());
    let old = Revoked::new(None, Some(serial_of(first, &gone.id())), 7, "lost");
    policy.revoked.push(old.clone());
    let envelope = signed(first, &policy);
    // Exactly what v0.18.6 writes: none of the new fields.
    let keys = |value: &Value| {
        let keys = value.as_object().unwrap().keys().cloned();
        keys.collect::<Vec<_>>().join(" ")
    };
    let written = serde_json::to_value(&envelope).unwrap();
    assert_eq!(keys(&written), "admins alg format policy sig signer");
    assert!(written["policy"].get("admins_added").is_none());
    assert_eq!(
        keys(&written["policy"]["revoked"][0]),
        "at cert_serial id reason"
    );
    for machine in &all[..4] {
        let file = serde_json::to_vec(&written).unwrap();
        machine.store.write("policy.json", &file).unwrap();
        assert!(!trusts(machine, gone), "loaded");
        assert!(machine.policy().revoked.contains(&old));
    }

    add(first, &all[1], &all[..4]);
    assert!(all[..4].iter().all(|machine| !trusts(machine, gone)));
    // An added admin signs the next, then a founding one.
    for by in [&all[1], first] {
        let next = by.sign_again();
        for machine in all[..4].iter().filter(|m| m.id() != by.id()) {
            machine.store.apply(&next).unwrap();
        }
        for machine in &all[..4] {
            let policy = machine.policy();
            assert!(policy.is_revoked("m-any", old.cert_serial.as_ref().unwrap()));
            assert!(!trusts(machine, gone));
        }
    }
}

/// Only the recovery key shuts a founding admin out, and it does: for good,
/// by its ID, though its certificate is valid and the root key issues it
/// another.
#[test]
fn given_the_recovery_key_should_shut_a_founding_admin_out() {
    let (all, paper) = fleet(4);
    add(&all[0], &all[1], &all);
    let (first, second, last) = (&all[0], &all[2], &all[3]);
    let two = second.recover(&paper).unwrap();
    for machine in [first, &all[1], last] {
        machine.store.apply(&two).unwrap();
    }
    for by in [&all[1], second] {
        let refused = by.store.revoke(&first.id(), "out", None, now());
        assert!(matches!(refused, Err(MeshError::RecoveryKeyNeeded(_))));
    }
    assert!(trusts(last, first));

    let (removed, _) = second.revoke_with_key(&first.id(), &paper).unwrap();
    let own = first.store.own_member(now()).unwrap().unwrap();
    for machine in [&all[1], last] {
        machine.store.apply(&removed).unwrap();
    }
    for machine in [&all[1], second, last] {
        assert!(!trusts(machine, first));
        let policy = machine.policy();
        assert!(!policy.is_founding(&first.id()));
        assert!(policy.is_revoked(&own.member_id, &own.serial));
        assert!(policy.is_revoked(&own.member_id, "another certificate"));
        // Nor does it get back in with a policy of its own.
        let own = first.sign_again();
        machine.hear(&own);
        assert!(!trusts(machine, first));
    }
}

/// A role an admin ended stays ended, however many other removals the one
/// that ended it made, and though it is removed itself.
#[test]
fn given_a_role_ended_among_many_removals_should_stay_ended() {
    let (all, _) = fleet(5);
    for n in [1, 2, 3] {
        add(&all[0], &all[n], &all);
    }
    let via = role(&all[1]);
    let (first, busy, ended, last) = (&all[0], &all[1], &all[2], &all[4]);
    let mut next = busy.envelope();
    next.beside.revoked = junk(busy, Some(&via), 0, 128);
    first.hear(&next);
    first.sign_again();
    next.beside.revoked = junk(busy, Some(&via), 500, 128);
    first.hear(&next);
    let signed_by_first = first.sign_again();
    assert_eq!(made_by(&first.policy(), first), 256);
    for machine in [busy, &all[3], last] {
        machine.store.apply(&signed_by_first).unwrap();
    }
    // Another admin ends the role; this one then removes the machine too.
    let stopped = all[3].store.stop_admin(&ended.id(), now()).unwrap();
    busy.store.apply(&stopped).unwrap();
    let mut policy = busy.policy().next(now());
    policy.members.retain(|m| m.id != ended.id());
    policy.admins_added.retain(|a| a.admin.id != ended.id());
    let gone = Revoked::new(Some(ended.id()), None, now(), "too");
    policy.revoked.extend(junk(busy, Some(&via), 900, 100));
    policy.revoked.push(removal(busy, Some(&via), gone));
    first.store.apply(&signed(busy, &policy)).unwrap();
    let settled = first.sign_again();
    last.store.apply(&settled).unwrap();
    let (removed, _) = first.store.revoke(&busy.id(), "out", None, now()).unwrap();
    last.store.apply(&removed).unwrap();
    for machine in [first, last] {
        assert!(!machine.admins().contains(&ended.id()));
        assert!(machine.policy().is_revoked(&ended.id(), "-"));
    }
}

/// A mesh with no added admin signs what it did before, a long reason too.
#[test]
fn given_no_added_admin_should_sign_a_long_reason_as_it_is() {
    let (all, _) = fleet(2);
    let reason = "x".repeat(400);
    let (removed, _) = all[0]
        .store
        .revoke(&all[1].id(), &reason, None, now())
        .unwrap();
    assert_eq!(removed.policy["revoked"][0]["reason"], reason);
}

/// A machine an added admin removed is no admin again when that admin's own
/// role ends, however many removals the founding admin gave its word for
/// before, and whether or not its role was withdrawn too.
#[test]
fn given_a_removed_admin_should_stay_out_when_its_remover_is_stopped() {
    let (all, _) = fleet(5);
    for n in [1, 2, 3] {
        add(&all[0], &all[n], &all);
    }
    for withdrawn in [true, false] {
        let all: Vec<Computer> = all.iter().map(Computer::copy).collect();
        let (first, gone, honest, other) = (&all[0], &all[1], &all[2], &all[3]);
        let last = &all[4];
        let via = role(gone);
        for from in [0, 500] {
            let mut many = gone.envelope();
            many.beside.revoked = junk(gone, Some(&via), from, 128);
            first.hear(&many);
            first.sign_again();
        }
        assert_eq!(made_by(&first.policy(), first), 256);
        for machine in [honest, other, last] {
            machine.store.apply(&first.envelope()).unwrap();
        }
        let removed = if withdrawn {
            let removed = honest.store.revoke(&gone.id(), "out", None, now());
            let removed = removed.unwrap().0;
            let ended = removed.policy["admins_withdrawn"].as_array().unwrap();
            assert_eq!(ended.len(), 1, "its role ends on a word of its own");
            removed
        } else {
            // As another program might: the removal alone.
            let mut policy = honest.policy().next(now());
            policy.members.retain(|m| m.id != gone.id());
            policy.admins_added.retain(|a| a.admin.id != gone.id());
            let entry = Revoked::new(Some(gone.id()), None, now(), "out");
            let entry = removal(honest, Some(&role(honest)), entry);
            policy.revoked.push(entry);
            signed(honest, &policy)
        };
        // Another added admin signs before the founding one hears.
        other.store.apply(&removed).unwrap();
        first.store.apply(&other.sign_again()).unwrap();
        first.sign_again();
        let stopped = first.store.stop_admin(&honest.id(), now()).unwrap();
        last.store.apply(&stopped).unwrap();
        // The removed one signs on from what it held.
        let mut policy = gone.policy().next(now());
        policy.version = last.policy().version + 5;
        let hostile = signed(gone, &policy);
        for machine in [first, last] {
            machine.hear(&hostile);
            assert!(!machine.admins().contains(&gone.id()), "{withdrawn}");
            assert!(!trusts(machine, gone), "{withdrawn}");
            assert!(machine.policy().is_revoked(&gone.id(), "-"));
        }
    }
}

/// A founding admin's removal of the last added admin counts on a machine
/// that holds another founding one's rival policy, which still lists it: at
/// once, for its signature too, and for good once that one signs.
#[test]
fn given_two_founding_admins_policies_a_removal_in_either_should_count() {
    let (all, paper) = fleet(4);
    let two = all[1].recover(&paper).unwrap();
    for n in [0, 2, 3] {
        all[n].store.apply(&two).unwrap();
    }
    add(&all[0], &all[2], &all);
    let (first, second, gone, last) = (&all[0], &all[1], &all[2], &all[3]);
    for ahead in [1, 3] {
        let [first, second, last] = [first, second, last].map(Computer::copy);
        for _ in 0..ahead {
            second.sign_again();
        }
        last.store.apply(&second.envelope()).unwrap();
        let (removed, _) = first.store.revoke(&gone.id(), "out", None, now()).unwrap();
        assert!(removed.policy.get("admins_added").is_none(), "the last one");
        for machine in [&last, &second] {
            machine.hear(&removed);
            assert!(!trusts(machine, gone));
            assert!(!machine.admins().contains(&gone.id()));
            assert!(trusts(machine, &first) && trusts(machine, &second));
        }
        // Nor is it an admin whose word counts there.
        let mut policy = gone.policy().next(now());
        policy.version = last.policy().version + 1;
        let hostile = signed(gone, &policy);
        assert!(last.store.apply(&hostile).is_err());
        let mut beside = gone.envelope();
        let entry = Revoked::new(Some(id_of(&all[3])), None, now(), "mine");
        beside.beside.revoked = vec![removal(gone, Some(&role(gone)), entry)];
        last.hear(&beside);
        assert!(!last.policy().is_revoked(&all[3].id(), "-"));

        let settled = second.sign_again();
        for machine in [&first, &last] {
            machine.store.apply(&settled).unwrap();
            assert_eq!(machine.sees(), second.sees());
            assert!(!trusts(machine, gone));
            assert!(machine.policy().member(&gone.id()).is_none());
        }
        assert!(last.store.conflict().unwrap().is_none());
    }
}

/// A removal from before the first added admin holds through every policy
/// after it, for a machine that heard none in between.
#[test]
fn given_a_machine_away_while_there_was_an_added_admin_should_take_the_next_policy() {
    let (all, _) = fleet(4);
    let (before, _) = all[0]
        .store
        .revoke(&all[3].id(), "lost", None, now())
        .unwrap();
    all[2].store.apply(&before).unwrap();
    all[0].store.add_admin(&all[1].spki, now()).unwrap();
    let (after, _) = all[0]
        .store
        .revoke(&all[1].id(), "out", None, now())
        .unwrap();
    all[2].store.apply(&after).unwrap();
    for gone in [&all[1], &all[3]] {
        assert!(!trusts(&all[2], gone));
    }
}

/// A machine that carries a removal hands on another admin's signed word for
/// it all the same: a machine that heard neither takes it from there.
#[test]
fn given_a_carried_removal_should_still_hand_on_another_admins_proof() {
    let (all, paper) = fleet(6);
    let two = all[1].recover(&paper).unwrap();
    for n in [0, 2, 3, 4, 5] {
        all[n].store.apply(&two).unwrap();
    }
    add(&all[0], &all[2], &all);
    let [first, second, gone, honest, carrier, last] = &all[..] else {
        unreachable!()
    };
    // The other founding admin adds one more, which the first doesn't hear.
    let rival = second.store.add_admin(&honest.spki, now()).unwrap();
    for machine in [honest, carrier, last] {
        machine.store.apply(&rival).unwrap();
    }
    let (proof, _) = honest.store.revoke(&gone.id(), "out", None, now()).unwrap();
    for _ in 0..3 {
        let ahead = second.sign_again();
        carrier.store.apply(&ahead).unwrap();
        last.store.apply(&ahead).unwrap();
    }
    let (removed, _) = first.store.revoke(&gone.id(), "out", None, now()).unwrap();
    carrier.hear(&removed);
    assert!(!trusts(carrier, gone));
    carrier.hear(&proof);
    assert!(trusts(last, gone), "it heard neither");
    last.hear(&carrier.envelope());
    assert!(!trusts(last, gone));
    assert!(!last.admins().contains(&gone.id()));
    assert!(!carrier.admins().contains(&gone.id()));
}

/// An admin kept with the recovery key is one in the first policy of the new
/// epoch, so a removal only some machines had heard of ends with the old one.
#[test]
fn given_an_admin_kept_with_the_recovery_key_should_be_one_everywhere_at_once() {
    let (all, paper) = fleet(5);
    for n in [1, 2] {
        add(&all[0], &all[n], &all);
    }
    let (kept, by, recovering, last) = (&all[1], &all[2], &all[3], &all[4]);
    let (removed, _) = by.store.revoke(&kept.id(), "out", None, now()).unwrap();
    last.store.apply(&removed).unwrap();
    assert!(!trusts(last, kept));
    let first = recovering.recover(&paper).unwrap();
    assert_eq!(first.policy["version"], 1);
    for machine in [kept, last] {
        machine.store.apply(&first).unwrap();
        assert!(trusts(machine, kept));
        assert!(machine.admins().contains(&kept.id()));
    }
    last.store.apply(&kept.sign_again()).unwrap();
}

//! What no admin's entries may do, whoever writes them: each made by hand,
//! as another program with an admin's key could, heard through `apply` and
//! `note_conflict`, and followed by a founding admin's signature.

use serde_json::{Value, json};

use super::admins::{add, fleet};
use super::*;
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
fn trusts(at: &Computer, peer: &Computer) -> bool {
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
            recovered.store.recover(&paper, now()).unwrap();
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
    let two = all[1].store.recover(&paper, now()).unwrap();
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

/// However many removals a mesh has, an admin can still make one: the oldest
/// stay beside the policy when it would be too large to sign.
#[test]
fn given_more_removals_than_fit_an_admin_should_still_remove_one() {
    let (all, _) = fleet(5);
    for n in [1, 2] {
        add(&all[0], &all[n], &all);
    }
    let via = role(&all[1]);
    // The next policy of `by`, listing 8 more removals and as large as it may be.
    let full = |by: &Computer, via: Option<&str>, kib: usize| {
        let mut policy = by.policy().next(now());
        policy.revoked.extend((0..8).map(|n| {
            let id = format!("m-{kib:08}{n:08}");
            let entry = Revoked::new(Some(id), None, now(), &"x".repeat(200));
            removal(by, via, entry)
        }));
        policy.name = String::new();
        let size = serde_json::to_string(&policy).unwrap().len();
        policy.name = "x".repeat(kib * 1024 - size);
        signed(by, &policy)
    };
    let hostile = full(&all[1], Some(&via), 512);
    for machine in [&all[0], &all[2], &all[3]] {
        machine.store.apply(&hostile).unwrap();
    }
    // An added admin removes one more, then the one that filled it up.
    let other = all[2].copy();
    for n in [4, 1] {
        let (removed, _) = other
            .store
            .revoke(&all[n].id(), "out", None, now())
            .unwrap();
        let heard = all[3].copy();
        heard.hear(&removed);
        for machine in [&heard, &other] {
            assert!(!trusts(machine, &all[n]), "{n}");
            assert!(machine.policy().is_revoked("m-0000051200000000", "-"));
        }
    }
    // So does a founding one, at its own limit.
    let first = &all[0];
    let own = full(first, None, 832);
    for machine in [first, &all[2], &all[3]] {
        machine.hear(&own);
    }
    let (removed, _) = first
        .store
        .revoke(&all[1].id(), "out", None, now())
        .unwrap();
    for machine in [first, &all[2], &all[3]] {
        machine.hear(&removed);
        assert!(!trusts(machine, &all[1]));
        assert!(machine.policy().is_revoked("m-0000083200000000", "-"));
    }
}

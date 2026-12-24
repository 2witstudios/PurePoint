//! Admins added by another admin, stopped, removed, and changed by several
//! at once (plan contracts A1–A5, A12, A13).

use super::*;
use crate::mesh::admins::MAX_ADMIN_ENTRIES;

impl Computer {
    fn id(&self) -> String {
        id_of(self)
    }

    fn policy(&self) -> Policy {
        self.store.policy().unwrap().unwrap()
    }

    fn envelope(&self) -> Envelope {
        self.store.envelope().unwrap().unwrap()
    }

    /// Take `envelope` as the daemon does: apply it, else note it.
    fn hear(&self, envelope: &Envelope) -> bool {
        self.store.apply(envelope).is_ok() || self.store.note_conflict(envelope).unwrap().is_some()
    }

    fn admins(&self) -> std::collections::BTreeSet<String> {
        let policy = self.policy();
        let admins = policy.members.iter().filter(|m| m.admin);
        admins.map(|m| m.id.clone()).collect()
    }

    /// Whom this machine lets in, and which of them are admins.
    fn sees(&self) -> std::collections::BTreeSet<(String, bool)> {
        let policy = self.policy();
        let members = policy.members.iter();
        members
            .filter(|m| !policy.is_revoked(&m.id, &m.cert_serial))
            .map(|m| (m.id.clone(), m.admin))
            .collect()
    }

    /// The same machine as it is now, to try something else with.
    fn copy(&self) -> Computer {
        let home = tempfile::TempDir::new().unwrap();
        let dir = mesh_dir(home.path());
        create_private_dir(&dir).unwrap();
        for file in std::fs::read_dir(self.store.dir()).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), dir.join(file.file_name())).unwrap();
        }
        Computer {
            store: MeshStore::new(home.path()).with_key(self.key.clone()),
            _home: home,
            key: self.key.clone(),
            spki: self.spki.clone(),
        }
    }

    /// An ordinary change, which signs the next policy.
    fn sign_again(&self) -> Envelope {
        let name = format!("m{}", self.policy().version);
        self.store.rename(&self.id(), &name, now()).unwrap()
    }
}

/// Everyone hears what everyone holds until nobody learns anything.
fn gossip(machines: &[&Computer]) {
    let digest = |machine: &Computer| machine.envelope().digest().unwrap();
    let mut held: Vec<String> = machines.iter().map(|machine| digest(machine)).collect();
    // What each heard already: hearing it again changes nothing.
    let mut heard = std::collections::HashSet::new();
    for _ in 0..20 {
        let mut news = false;
        for from in 0..machines.len() {
            let envelope = machines[from].envelope();
            for to in 0..machines.len() {
                let said = held[from].clone();
                if held[to] != said && heard.insert((to, held[to].clone(), said)) {
                    news |= machines[to].hear(&envelope);
                    held[to] = digest(machines[to]);
                }
            }
        }
        if !news {
            return;
        }
    }
    panic!("machines never stop telling each other news");
}

/// `count` machines in one mesh: the founding admin first.
fn fleet(count: usize) -> (Vec<Computer>, String) {
    let first = computer();
    let (_, paper) = first.store.create("m0", Some("home"), now()).unwrap();
    let mut machines = vec![first];
    for n in 1..count {
        let next = {
            let (admin, others) = machines.split_first().unwrap();
            let others: Vec<&Computer> = others.iter().collect();
            join_third(admin, &others, &format!("n{n}"))
        };
        machines.push(next);
    }
    (machines, paper)
}

/// `admin` makes `new` an admin, and everyone hears.
fn add(admin: &Computer, new: &Computer, all: &[Computer]) {
    let envelope = admin.store.add_admin(&new.spki, now()).unwrap();
    for machine in all {
        if machine.id() != admin.id() {
            machine.store.apply(&envelope).unwrap();
        }
    }
}

fn orders(count: usize) -> Vec<Vec<usize>> {
    if count == 0 {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for order in orders(count - 1) {
        for at in 0..=order.len() {
            let mut order = order.clone();
            order.insert(at, count - 1);
            all.push(order);
        }
    }
    all
}

#[test]
fn given_an_admin_should_make_a_machine_an_admin_that_signs_and_adds_in_turn() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let signed = all[1].sign_again();
    for machine in [&all[0], &all[2], &all[3]] {
        machine.store.apply(&signed).unwrap();
    }
    add(&all[1], &all[2], &all);
    let signed = all[2].sign_again();
    all[3].store.apply(&signed).unwrap();
    assert_eq!(
        all[3].admins(),
        [&all[0], &all[1], &all[2]].map(Computer::id).into()
    );
    // It is one already: nothing is signed.
    let before = all[2].envelope();
    assert_eq!(all[2].store.add_admin(&all[1].spki, now()).unwrap(), before);
    assert!(all[3].store.add_admin(&all[3].spki, now()).is_err());
}

/// A mesh without added admins signs exactly what it did before them.
#[test]
fn given_no_added_admin_should_sign_policies_as_before() {
    let (all, _) = fleet(3);
    let (envelope, _) = all[0]
        .store
        .revoke(&all[2].id(), "lost", None, now())
        .unwrap();
    let text = serde_json::to_string(&envelope).unwrap();
    for new in [
        "admins_added",
        "admins_withdrawn",
        "beside",
        "\"by\"",
        "\"via\"",
    ] {
        assert!(!text.contains(new), "{new}");
    }
    // And again once the last added admin is gone for good.
    let (all, _) = fleet(3);
    add(&all[0], &all[1], &all);
    all[0]
        .store
        .revoke(&all[1].id(), "lost", None, now())
        .unwrap();
    let text = serde_json::to_string(&all[0].envelope()).unwrap();
    for new in [
        "admins_added",
        "admins_withdrawn",
        "beside",
        "\"by\"",
        "\"via\"",
    ] {
        assert!(!text.contains(new), "{new}");
    }
    all[2].store.apply(&all[0].envelope()).unwrap();
}

/// A12: it stays in the mesh, keeps its grants, and can be made one again.
#[test]
fn given_a_stopped_admin_should_keep_its_place_and_become_one_again() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    add(&all[1], &all[2], &all);
    let before = all[0].policy();
    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    for machine in &all[1..] {
        machine.store.apply(&stopped).unwrap();
        // What hung from it ended too.
        assert_eq!(machine.admins(), [all[0].id()].into());
        assert_eq!(machine.policy().members.len(), 4);
        assert_eq!(machine.policy().grants, before.grants);
    }
    let error = all[1]
        .store
        .rename(&all[1].id(), "still", now())
        .unwrap_err();
    assert!(error.to_string().contains("not a mesh admin"), "{error}");

    add(&all[0], &all[1], &all);
    assert_eq!(all[3].admins(), [&all[0], &all[1]].map(Computer::id).into());
    let signed = all[1].sign_again();
    all[3].store.apply(&signed).unwrap();
}

#[test]
fn given_an_added_admin_should_stop_itself_and_sign_nothing_after() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    add(&all[1], &all[2], &all);
    let (_, _) = all[1]
        .store
        .revoke(&all[3].id(), "lost", None, now())
        .unwrap();
    let stopped = all[1].store.stop_admin(&all[1].id(), now()).unwrap();
    for machine in [&all[0], &all[2]] {
        machine.store.apply(&stopped).unwrap();
        assert_eq!(machine.admins(), [all[0].id()].into());
        // What it removed while it was one stays removed.
        assert!(machine.policy().is_revoked(&all[3].id(), "-"));
    }
    // One it signs later all the same is refused.
    let later = all[1].policy().next(now());
    let later = all[1].store.sign(&later).unwrap();
    assert!(all[2].store.apply(&later).is_err());
    // It lets no one in either.
    let bundle = JoinBundle {
        policy_envelope: later,
        ..approved_in(&all[0], "new")
    };
    let new = computer();
    assert!(new.store.join(&bundle, &new.spki, None, now()).is_err());
    // The founding admin signs on, taking its removals over.
    let signed = all[0].sign_again();
    all[2].store.apply(&signed).unwrap();
    assert!(all[2].policy().is_revoked(&all[3].id(), "-"));
}

fn approved_in(admin: &Computer, name: &str) -> JoinBundle {
    let request = computer().request(name);
    let approved = admin.store.approve_member(&request, Vec::new(), now());
    approved.unwrap().0
}

/// Only the recovery key ends a founding admin's role.
#[test]
fn given_a_founding_admin_no_added_one_should_stop_or_revoke_it() {
    let (all, _) = fleet(3);
    add(&all[0], &all[1], &all);
    let founder = all[0].id();
    for error in [
        all[1].store.stop_admin(&founder, now()).unwrap_err(),
        all[1]
            .store
            .revoke(&founder, "mine now", None, now())
            .unwrap_err(),
    ] {
        assert!(matches!(error, MeshError::RecoveryKeyNeeded(_)), "{error}");
    }
    // Nor signed by hand, in the policy or beside it.
    let mut policy = all[1].policy().next(now());
    let revoked = Revoked::new(Some(founder), None, now(), "mine now");
    policy.revoked.push(revoked);
    let founders = Founders::of(&all[1].envelope().admins).unwrap();
    founders.settle(&mut policy, all[1].key.as_ref()).unwrap();
    let forged = all[1].store.sign(&policy).unwrap();
    let error = all[2].store.apply(&forged).unwrap_err();
    assert!(error.to_string().contains("revokes an admin"), "{error}");
    let mut beside = all[1].envelope();
    beside.beside.revoked = policy.revoked;
    all[2].store.note_conflict(&beside).unwrap();
    assert!(all[2].admins().contains(&all[0].id()));
}

/// Ending the role its own hangs from would end its own: it says so.
#[test]
fn given_an_admin_should_not_end_the_role_its_own_hangs_from() {
    let (all, _) = fleet(3);
    add(&all[0], &all[1], &all);
    add(&all[1], &all[2], &all);
    let above = all[1].id();
    let before = all[2].envelope();
    for error in [
        all[2].store.stop_admin(&above, now()).unwrap_err(),
        all[2]
            .store
            .revoke(&above, "lost", None, now())
            .unwrap_err(),
    ] {
        assert!(error.to_string().contains("only through n1"), "{error}");
    }
    assert_eq!(all[2].envelope(), before);
}

/// A revoked machine is no admin, and can't be made one again.
#[test]
fn given_an_added_admin_should_revoke_it_without_the_key() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    add(&all[1], &all[2], &all);
    let gone = all[1].id();
    let (envelope, _) = all[0].store.revoke(&gone, "lost", None, now()).unwrap();
    all[3].store.apply(&envelope).unwrap();
    assert_eq!(all[3].admins(), [all[0].id()].into());
    assert!(all[3].policy().member(&gone).is_none());
    assert!(all[3].policy().member(&all[2].id()).is_some());
    assert!(all[0].store.add_admin(&all[1].spki, now()).is_err());
    // The removed one signs its own way back in: refused here.
    let mut back = all[1].policy().next(now());
    back.version += 50;
    let back = all[1].store.sign(&back).unwrap();
    assert!(all[3].store.apply(&back).is_err());
    all[3].store.note_conflict(&back).unwrap();
    assert_eq!(all[3].admins(), [all[0].id()].into());
}

/// A13: whatever a founding admin, two added ones and one of those being
/// removed sign at the same moment, and in whatever order it arrives, one
/// signature by the founding admin brings every machine to the same admins
/// and members.
#[test]
fn given_rivals_in_every_order_one_founding_signature_should_settle_everyone() {
    // 0 founding; 1, 2, 7 added by it; 3 added by 1; 4, 5, 6 ordinary.
    let (all, _) = fleet(8);
    add(&all[0], &all[7], &all);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    add(&all[1], &all[3], &all);
    let ids: Vec<String> = all.iter().map(Computer::id).collect();
    type Change = fn(&MeshStore, &[String], &[Vec<u8>]) -> Envelope;
    let keys: Vec<Vec<u8>> = all.iter().map(|c| c.spki.clone()).collect();
    let scenes: Vec<(&str, Vec<(usize, Change)>)> = vec![
        (
            "stopped while it removes and adds",
            vec![
                (0, |s, id, _| s.stop_admin(&id[1], now()).unwrap()),
                (1, |s, id, _| {
                    s.revoke(&id[4], "spite", None, now()).unwrap();
                    s.stop_admin(&id[2], now()).unwrap()
                }),
                (2, |s, id, _| {
                    s.revoke(&id[5], "lost", None, now()).unwrap().0
                }),
                (3, |s, _, key| s.add_admin(&key[6], now()).unwrap()),
            ],
        ),
        (
            "removed while it counts the version up",
            vec![
                (0, |s, id, _| {
                    s.revoke(&id[1], "lost", None, now()).unwrap().0
                }),
                (1, |s, id, _| {
                    s.revoke(&id[2], "spite", None, now()).unwrap();
                    let mut far = s.policy().unwrap().unwrap();
                    far.version += MAX_VERSION_STEP - 3;
                    s.sign(&far).unwrap()
                }),
                (2, |s, _, key| s.add_admin(&key[6], now()).unwrap()),
                (3, |s, id, _| {
                    s.revoke(&id[5], "lost", None, now()).unwrap().0
                }),
            ],
        ),
        (
            "two added ones remove each other",
            vec![
                (1, |s, id, _| s.stop_admin(&id[2], now()).unwrap()),
                (2, |s, id, _| s.stop_admin(&id[1], now()).unwrap()),
                (3, |s, id, _| {
                    s.revoke(&id[4], "lost", None, now()).unwrap().0
                }),
            ],
        ),
        (
            "three added ones remove each other in a ring",
            vec![
                (1, |s, id, _| s.revoke(&id[2], "x", None, now()).unwrap().0),
                (2, |s, id, _| s.revoke(&id[7], "x", None, now()).unwrap().0),
                (7, |s, id, _| s.revoke(&id[1], "x", None, now()).unwrap().0),
                (0, |s, id, _| {
                    s.revoke(&id[5], "lost", None, now()).unwrap().0
                }),
            ],
        ),
        (
            "one stops itself while another removes for it",
            vec![
                (1, |s, id, _| {
                    s.revoke(&id[4], "lost", None, now()).unwrap();
                    s.stop_admin(&id[1], now()).unwrap()
                }),
                (2, |s, id, _| {
                    s.revoke(&id[3], "lost", None, now()).unwrap().0
                }),
                (0, |s, _, key| s.add_admin(&key[5], now()).unwrap()),
            ],
        ),
    ];
    let rivals: Vec<(&str, Vec<Envelope>)> = scenes
        .iter()
        .map(|(what, changes)| {
            let made = changes
                .iter()
                .map(|(by, change)| change(&all[*by].copy().store, &ids, &keys));
            (*what, made.collect())
        })
        .collect();
    let runs: Vec<(&str, &[Envelope], usize)> = rivals
        .iter()
        .flat_map(|(what, rivals)| {
            (0..orders(rivals.len()).len()).map(move |n| (*what, &rivals[..], n))
        })
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(&(what, rivals, n)) =
                    runs.get(next.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
                {
                    settles(&all, what, rivals, n);
                }
            });
        }
    });
}

/// Each machine hears `rivals` in an order of its own (`n` picks them), all
/// tell each other, and the founding admin signs once.
fn settles(all: &[Computer], what: &str, rivals: &[Envelope], n: usize) {
    let orders = orders(rivals.len());
    let machines: Vec<Computer> = all.iter().map(Computer::copy).collect();
    for (at, machine) in machines.iter().enumerate() {
        for &rival in &orders[(n + at * 5) % orders.len()] {
            machine.hear(&rivals[rival]);
        }
    }
    let machines: Vec<&Computer> = machines.iter().collect();
    gossip(&machines);
    let signed = machines[0].sign_again();
    for machine in &machines[1..] {
        machine.hear(&signed);
    }
    gossip(&machines);
    let settled = machines[0].sees();
    for machine in &machines {
        assert_eq!(machine.sees(), settled, "{what}, order {n}");
        assert_eq!(machine.envelope().policy, signed.policy, "{what} {n}");
        assert!(machine.envelope().beside.is_empty(), "{what} {n}");
        assert!(machine.store.conflict().unwrap().is_none(), "{what} {n}");
    }
}

/// The same when the founding admin signs before it has heard anything: the
/// machines still end up alike, with every removal by an admin that is one.
#[test]
fn given_a_founding_admin_that_heard_nothing_should_lose_no_removal() {
    let (all, _) = fleet(5);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    // 1 removes 4; 2 signs on top of it; nobody else heard of either.
    let (lost, _) = all[1]
        .store
        .revoke(&all[4].id(), "lost", None, now())
        .unwrap();
    all[2].store.apply(&lost).unwrap();
    let on_top = all[2].sign_again();
    all[3].store.apply(&on_top).unwrap();
    // Meanwhile 2 is removed, by one that knows neither.
    let (removed, _) = all[0]
        .store
        .revoke(&all[2].id(), "gone", None, now())
        .unwrap();
    // 3 takes that over the policy 2 signed, at a lower version, and keeps
    // what 1 removed, on 1's own word.
    all[3].store.apply(&removed).unwrap();
    assert!(all[3].policy().version < on_top.standing().unwrap().rank.version);
    assert!(all[3].policy().is_revoked(&all[4].id(), "-"));
    assert!(all[3].policy().is_revoked(&all[2].id(), "-"));
    // It proves it to the founding admin, though 1 is gone from sight.
    assert!(all[0].hear(&all[3].envelope()));
    assert_eq!(all[0].sees(), all[3].sees());
    let signed = all[0].sign_again();
    all[3].store.apply(&signed).unwrap();
    assert!(all[3].envelope().beside.is_empty());
    assert!(all[3].policy().is_revoked(&all[4].id(), "-"));
}

/// What a removed admin made doesn't come back when it is an admin again.
#[test]
fn given_an_admin_made_one_again_its_old_entries_should_stay_ended() {
    let (all, _) = fleet(5);
    add(&all[0], &all[1], &all);
    let one = all[1].copy();
    one.store.add_admin(&all[2].spki, now()).unwrap();
    one.store
        .revoke(&all[4].id(), "spite", None, now())
        .unwrap();
    let old = one.envelope();
    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    for machine in &all[1..] {
        machine.store.apply(&stopped).unwrap();
    }
    add(&all[0], &all[1], &all);
    all[3].hear(&old);
    let mut beside = all[0].envelope();
    let rogue = serde_json::from_value::<Policy>(old.policy).unwrap();
    beside.beside = Entries {
        admins_added: rogue.admins_added,
        admins_withdrawn: Vec::new(),
        revoked: rogue.revoked,
    };
    all[3].hear(&beside);
    assert_eq!(all[3].admins(), [&all[0], &all[1]].map(Computer::id).into());
    assert!(!all[3].policy().is_revoked(&all[4].id(), "-"));
}

/// An added admin that fills the lists, or plants machines nobody approved,
/// can't keep the others from removing it or from signing.
#[test]
fn given_a_hostile_added_admin_should_not_fill_the_lists_against_its_removal() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    let founders = Founders::of(&all[1].envelope().admins).unwrap();
    let hostile = all[1].key.as_ref();
    let mut policy = all[1].policy().next(now());
    for _ in 0..MAX_ADMIN_ENTRIES {
        let stranger = computer();
        founders.add(&mut policy, &stranger.spki, hostile).unwrap();
        let id = AdminKey::of(&stranger.spki).id;
        founders.withdraw(&mut policy, &id, hostile).unwrap();
    }
    let full = all[1].store.sign(&policy).unwrap();
    let mut planted = all[1].envelope();
    let mut more = all[1].policy();
    for _ in 0..MAX_ADMIN_ENTRIES - 2 {
        founders.add(&mut more, &computer().spki, hostile).unwrap();
    }
    planted.beside.admins_added = more.admins_added;
    for machine in [&all[0], &all[2], &all[3]] {
        assert!(machine.hear(&full));
        machine.hear(&planted);
        assert!(machine.envelope().beside.admins_added.is_empty());
    }
    // Full: the next stop is refused, and says what to do instead.
    let error = all[0].store.stop_admin(&all[2].id(), now()).unwrap_err();
    assert!(error.to_string().contains("remove the machine"), "{error}");
    let (removed, _) = all[2]
        .store
        .revoke(&all[1].id(), "hostile", None, now())
        .unwrap();
    all[3].store.apply(&removed).unwrap();
    all[0].store.apply(&removed).unwrap();
    assert!(all[0].policy().admins_withdrawn.is_empty());
    all[0].store.stop_admin(&all[2].id(), now()).unwrap();
}

/// A founding admin's policy reaches machines an added admin led far ahead.
#[test]
fn given_an_added_admin_far_ahead_the_founding_ones_signature_should_still_reach_all() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    for _ in 0..3 {
        let mut far = all[1].policy();
        far.version += MAX_VERSION_STEP;
        let far = all[1].store.sign(&far).unwrap();
        all[1].store.apply(&far).unwrap();
        all[2].store.apply(&far).unwrap();
    }
    assert!(all[0].store.apply(&all[2].envelope()).is_err());
    let (ahead, behind) = (all[2].copy(), all[3].copy());
    // It heard of it: its next version is past it, for everyone.
    let first = all[0].copy();
    first
        .store
        .note_conflict(&all[2].envelope())
        .unwrap()
        .unwrap();
    let signed = first.sign_again();
    ahead.store.apply(&signed).unwrap();
    behind.store.apply(&signed).unwrap();
    // It didn't, and stops the one that did it: the version doesn't matter.
    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    all[2].store.apply(&stopped).unwrap();
    all[3].store.apply(&stopped).unwrap();
}

/// What an added admin says counts only where it is an admin: a machine that
/// knows it was stopped takes no removal from it, new to it or not.
#[test]
fn given_a_stopped_added_admin_its_later_removals_should_count_nowhere_it_is_stopped() {
    let (all, _) = fleet(5);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    let stopped = all[1].store.stop_admin(&all[2].id(), now()).unwrap();
    all[4].store.apply(&stopped).unwrap();
    all[2]
        .store
        .revoke(&all[3].id(), "lost", None, now())
        .unwrap();

    all[4].hear(&all[2].envelope());

    assert!(all[4].sees().contains(&(all[3].id(), false)));
}

/// An older policy never comes back because of who signed the one held.
#[test]
fn given_an_older_policy_from_a_founding_admin_should_not_roll_back_a_later_admin() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let old = all[0].envelope();
    add(&all[1], &all[2], &all);
    let signed = all[2].sign_again();
    all[3].store.apply(&signed).unwrap();
    let error = all[3].store.apply(&old).unwrap_err();
    assert!(error.to_string().contains("rollback"), "{error}");
    all[3].hear(&old);
    assert_eq!(all[3].envelope(), signed);
}

/// Nor with proof, from elsewhere, that the one who signed it is an admin no
/// more: only a policy that says so itself comes next whatever its version.
#[test]
fn given_an_older_policy_beside_a_later_removal_should_not_roll_back() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let old = all[0].envelope();
    let signed = all[1].sign_again();
    all[0].store.apply(&signed).unwrap();
    all[3].store.apply(&signed).unwrap();
    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    let mut replayed = old.clone();
    replayed.beside.admins_withdrawn = old_policy(&stopped).admins_withdrawn;

    for older in [&replayed, &old] {
        let error = all[3].store.apply(older).unwrap_err();
        assert!(error.to_string().contains("rollback"), "{error}");
        all[3].hear(older);
        assert_eq!(all[3].envelope().policy, signed.policy);
        assert!(
            !all[3].admins().contains(&all[1].id()),
            "the removal counts"
        );
    }
    all[3].store.apply(&stopped).unwrap();
}

/// The recovery key's new epoch starts with its founding admins alone.
#[test]
fn given_a_new_epoch_entries_of_the_old_one_should_mean_nothing() {
    let (all, paper) = fleet(4);
    add(&all[0], &all[1], &all);
    all[1]
        .store
        .revoke(&all[3].id(), "lost", None, now())
        .unwrap();
    let old = all[1].envelope();
    all[2].store.apply(&old).unwrap();
    let new = all[0].store.recover(&paper, now()).unwrap();
    all[2].store.apply(&new).unwrap();
    assert_eq!(all[2].admins(), [all[0].id()].into());
    // Kept, though the new epoch's signer never heard of it (N1).
    assert!(all[2].policy().is_revoked(&all[3].id(), "-"));
    let mut beside = new.clone();
    beside.beside.admins_added = old_policy(&old).admins_added;
    all[2].hear(&beside);
    assert!(all[2].store.apply(&old).is_err());
    assert_eq!(all[2].admins(), [all[0].id()].into());
}

fn old_policy(envelope: &Envelope) -> Policy {
    serde_json::from_value(envelope.policy.clone()).unwrap()
}

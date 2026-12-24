//! Admins added by another admin, stopped, removed, and changed by several
//! at once (plan contracts A1–A5, A12, A13).

use super::*;

impl Computer {
    pub(super) fn id(&self) -> String {
        id_of(self)
    }

    pub(super) fn policy(&self) -> Policy {
        self.store.policy().unwrap().unwrap()
    }

    pub(super) fn envelope(&self) -> Envelope {
        self.store.envelope().unwrap().unwrap()
    }

    /// Take `envelope` as the daemon does: apply it, else note it.
    pub(super) fn hear(&self, envelope: &Envelope) -> bool {
        self.store.apply(envelope).is_ok()
            || matches!(self.store.note_conflict(envelope), Ok(Some(_)))
    }

    pub(super) fn admins(&self) -> std::collections::BTreeSet<String> {
        let policy = self.policy();
        let admins = policy.members.iter().filter(|m| m.admin);
        admins.map(|m| m.id.clone()).collect()
    }

    /// Whom this machine lets in, and which of them are admins.
    pub(super) fn sees(&self) -> std::collections::BTreeSet<(String, bool)> {
        let policy = self.policy();
        let members = policy.members.iter();
        members
            .filter(|m| !policy.is_revoked(&m.id, &m.cert_serial))
            .map(|m| (m.id.clone(), m.admin))
            .collect()
    }

    /// The same machine as it is now, to try something else with.
    pub(super) fn copy(&self) -> Computer {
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
    pub(super) fn sign_again(&self) -> Envelope {
        let name = format!("m{}", self.policy().version);
        self.store.rename(&self.id(), &name, now()).unwrap()
    }
}

/// Everyone hears what everyone holds until nobody learns anything.
pub(super) fn gossip(machines: &[&Computer]) {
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
pub(super) fn fleet(count: usize) -> (Vec<Computer>, String) {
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
pub(super) fn add(admin: &Computer, new: &Computer, all: &[Computer]) {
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
fn given_a_founding_admin_should_make_a_machine_an_admin_that_signs_and_adds_none() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    let signed = all[1].sign_again();
    for machine in [&all[0], &all[2], &all[3]] {
        machine.store.apply(&signed).unwrap();
    }
    let error = all[1].store.add_admin(&all[3].spki, now()).unwrap_err();
    assert!(
        error.to_string().contains("Only an admin that made"),
        "{error}"
    );
    assert!(all[3].store.add_admin(&all[2].spki, now()).is_err());
    add(&all[0], &all[2], &all);
    let signed = all[2].sign_again();
    all[3].store.apply(&signed).unwrap();
    assert_eq!(
        all[3].admins(),
        [&all[0], &all[1], &all[2]].map(Computer::id).into()
    );
    // It is one already: nothing is signed.
    let before = all[0].envelope();
    assert_eq!(all[0].store.add_admin(&all[1].spki, now()).unwrap(), before);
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
    let before = all[0].policy();
    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    for machine in &all[1..] {
        machine.store.apply(&stopped).unwrap();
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
}

/// A revoked machine is no admin, and can't be made one again.
#[test]
fn given_an_added_admin_should_revoke_it_without_the_key() {
    let (all, _) = fleet(4);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    let gone = all[1].id();
    let (envelope, _) = all[2].store.revoke(&gone, "lost", None, now()).unwrap();
    all[3].store.apply(&envelope).unwrap();
    all[0].store.apply(&envelope).unwrap();
    let left: std::collections::BTreeSet<_> = [&all[0], &all[2]].map(Computer::id).into();
    assert_eq!(all[3].admins(), left);
    assert!(all[3].policy().member(&gone).is_none());
    assert!(all[0].store.add_admin(&all[1].spki, now()).is_err());
    // The removed one signs its own way back in: refused here.
    let mut back = all[1].policy().next(now());
    back.version += 50;
    let back = all[1].store.sign(&back).unwrap();
    assert!(all[3].store.apply(&back).is_err());
    all[3].store.note_conflict(&back).unwrap();
    assert_eq!(all[3].admins(), left);
}

/// A13: whatever a founding admin, two added ones and one of those being
/// removed sign at the same moment, and in whatever order it arrives, one
/// signature by the founding admin brings every machine to the same admins
/// and members.
#[test]
fn given_rivals_in_every_order_one_founding_signature_should_settle_everyone() {
    // 0 founding; 1, 2, 3, 7 added by it; 4, 5, 6 ordinary.
    let (all, _) = fleet(8);
    add(&all[0], &all[7], &all);
    add(&all[0], &all[1], &all);
    add(&all[0], &all[2], &all);
    add(&all[0], &all[3], &all);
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
                (3, |s, id, _| {
                    s.revoke(&id[1], "too", None, now()).unwrap().0
                }),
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
                (2, |s, id, _| s.stop_admin(&id[3], now()).unwrap()),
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
        admins_withdrawn: rogue.admins_withdrawn,
        revoked: rogue.revoked,
    };
    all[3].hear(&beside);
    assert_eq!(all[3].admins(), [&all[0], &all[1]].map(Computer::id).into());
    assert!(!all[3].policy().is_revoked(&all[4].id(), "-"));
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
    add(&all[0], &all[2], &all);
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
    let new = all[0].recover_with(&paper, &[], &[all[1].id()]).unwrap();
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

/// Plan A7: an added admin approves joins only once it has the root key,
/// keeps the pinned one alone, and gives it up with its role.
#[test]
fn given_an_added_admin_should_keep_the_root_key_only_while_it_is_one() {
    let (all, _) = fleet(3);
    let key = all[0].store.root_key().unwrap();
    assert!(
        all[1].store.keep_root_key(&key, now()).is_err(),
        "no admin yet"
    );
    assert!(matches!(
        all[1].store.check_may_approve(),
        Err(MeshError::Key(_))
    ));
    add(&all[0], &all[1], &all);
    assert!(matches!(
        all[1].store.check_may_approve(),
        Err(MeshError::NoRootKey(_))
    ));
    let (others, _) = fleet(1);
    let wrong = others[0].store.root_key().unwrap();
    assert!(all[1].store.keep_root_key(&wrong, now()).is_err());
    assert!(!all[1].store.holds_root());

    all[1].store.keep_root_key(&key, now()).unwrap();
    all[1].store.check_may_approve().unwrap();
    assert!(!all[1].store.drop_root_key(now()).unwrap(), "still one");
    assert!(all[1].store.root_key().unwrap() == key);

    let stopped = all[0].store.stop_admin(&all[1].id(), now()).unwrap();
    all[1].store.apply(&stopped).unwrap();
    assert!(all[1].store.drop_root_key(now()).unwrap());
    assert!(!all[1].store.holds_root());
    assert!(!all[0].store.drop_root_key(now()).unwrap());
    assert!(all[0].store.holds_root());
}

/// The root key is on its way in a message, and no print of one shows it.
#[test]
fn given_a_root_key_a_debug_print_should_not_show_it() {
    let (all, _) = fleet(1);
    let key = all[0].store.root_key().unwrap();
    let sent = serde_json::to_string(&key).unwrap();
    let printed = format!("{key:?}");
    assert!(!printed.contains(&sent[1..20]), "{printed}");
}

/// Removing the admin that would have given it the key, with the recovery
/// key, leaves an admin that can approve.
#[test]
fn given_the_recovery_key_a_waiting_admin_should_have_the_root_key() {
    let (all, paper) = fleet(3);
    let epoch = all[1].recover(&paper).unwrap();
    all[0].store.apply(&epoch).unwrap();
    all[1].store.remove("root.key").unwrap();
    all[1].revoke_with_key(&all[0].id(), &paper).unwrap();
    all[1].store.check_may_approve().unwrap();
}

/// Plan A27: what stops an addition says which it is, before anything is
/// signed.
#[test]
fn given_an_added_admin_should_say_a_founding_one_is_needed() {
    let (all, _) = fleet(3);
    all[0].store.check_may_add_admin().unwrap();
    add(&all[0], &all[1], &all);
    assert!(matches!(
        all[1].store.check_may_add_admin(),
        Err(MeshError::FoundingAdminNeeded(_))
    ));
}

/// Plan A26: the key does nothing until each other admin is said to stay one
/// or not. The list to choose from comes back, without this machine and the
/// one being removed.
#[test]
fn given_the_recovery_key_every_other_admin_should_be_named_once() {
    let (all, paper) = fleet(4);
    let two = all[1].recover(&paper).unwrap();
    all[0].store.apply(&two).unwrap();
    all[2].store.apply(&two).unwrap();
    add(&all[0], &all[2], &all);
    let (zero, me, added, plain) = (all[0].id(), &all[1], all[2].id(), all[3].id());
    let before = me.envelope();
    let wrong: [(Vec<&String>, Vec<&String>); 6] = [
        (vec![], vec![]),
        (vec![&zero], vec![]),
        (vec![&zero, &added], vec![&added]),
        (vec![&zero, &zero], vec![&added]),
        (vec![&zero, &added, &plain], vec![]),
        (vec![&zero, &added], vec![&plain]),
    ];
    for (keep, drop) in wrong {
        let owned = |ids: Vec<&String>| ids.into_iter().cloned().collect::<Vec<_>>();
        let Err(MeshError::ConfirmAdmins(admins, _)) =
            me.recover_with(&paper, &owned(keep), &owned(drop))
        else {
            panic!("a list that isn't the admins now");
        };
        let ids: BTreeSet<_> = admins.iter().map(|a| a.member_id.clone()).collect();
        assert_eq!(ids, [zero.clone(), added.clone()].into());
        let added = admins.iter().find(|a| a.member_id == added).unwrap();
        assert_eq!(added.added_by.as_ref(), Some(&zero));
    }
    let with_key = WithRecoveryKey {
        paper_key: &paper,
        keep: &[],
        drop: &[],
    };
    let Err(MeshError::ConfirmAdmins(admins, _)) =
        me.store.revoke(&zero, "lost", Some(&with_key), now())
    else {
        panic!("one admin wasn't named");
    };
    assert_eq!(admins.len(), 1, "not the one being removed");
    assert_eq!(admins[0].member_id, added);
    // A wrong key answers before the list does.
    let (_, other) = fleet(1);
    let refused = me.recover_with(&other, &[], &[]);
    assert!(matches!(refused, Err(MeshError::RecoveryOtherMesh)));
    assert_eq!(me.envelope(), before, "nothing was signed");
}

/// Plan A6, A14: a kept added admin is one on the word of the machine where
/// the key was used; a dropped one, founding or added, stays in the mesh.
#[test]
fn given_the_recovery_key_should_keep_and_drop_whom_the_person_said() {
    let (all, paper) = fleet(6);
    let two = all[1].recover(&paper).unwrap();
    for machine in &all {
        machine.hear(&two);
    }
    add(&all[0], &all[2], &all);
    add(&all[0], &all[3], &all);
    let (user, last) = (&all[4], &all[5]);
    let keep = [all[1].id(), all[2].id()];
    let new = user
        .recover_with(&paper, &keep, &[all[0].id(), all[3].id()])
        .unwrap();
    user.store.check_may_approve().unwrap();
    for machine in &all {
        machine.hear(&new);
        let policy = machine.policy();
        assert_eq!(
            machine.admins(),
            [user.id(), all[1].id(), all[2].id()].into()
        );
        assert!(policy.is_founding(&user.id()) && policy.is_founding(&all[1].id()));
        let admins = MeshAdmin::all(&policy);
        let kept = admins.iter().find(|a| a.member_id == all[2].id()).unwrap();
        assert_eq!(kept.added_by, Some(user.id()));
        for dropped in [&all[0], &all[3]] {
            let own = dropped.store.own_member(now()).unwrap().unwrap();
            assert!(policy.lists(&own.member_id, &own.serial));
            assert!(!policy.is_revoked(&own.member_id, &own.serial));
        }
    }
    // The kept one signs, the dropped founding one doesn't.
    let signed = all[2].sign_again();
    last.store.apply(&signed).unwrap();
    assert!(all[0].store.rename(&last.id(), "mine", now()).is_err());
    assert!(all[0].store.drop_root_key(now()).unwrap());
}

/// Plan A6: the added admin, or a machine that was none, that removes a
/// founding one with the key is a founding admin after.
#[test]
fn given_the_recovery_key_where_it_is_used_should_be_a_founding_admin() {
    let (all, paper) = fleet(4);
    add(&all[0], &all[1], &all);
    for by in [&all[1], &all[2]] {
        let by = by.copy();
        let (new, _) = by.revoke_with_key(&all[0].id(), &paper).unwrap();
        assert!(by.policy().is_founding(&by.id()));
        by.store.check_may_approve().unwrap();
        let other = all[3].copy();
        other.store.apply(&new).unwrap();
        assert_eq!(other.admins(), [by.id(), all[1].id()].into());
        assert!(!super::admin_rules::trusts(&other, &all[0]));
    }
    // Nor can a machine sign itself away.
    let refused = all[0].revoke_with_key(&all[0].id(), &paper);
    assert!(matches!(refused, Err(MeshError::Policy(_))));
    assert!(all[0].policy().is_founding(&all[0].id()));
}

/// Two uses of the recovery key that hadn't heard of each other: the one that
/// settles it is asked about the other side's admins too, by the names they
/// have there, and each stays what it was or stops being one.
#[test]
fn given_two_uses_of_the_key_should_ask_about_the_other_sides_admins() {
    let (all, paper) = fleet(6);
    let [first, one, two, helper, sold, last] = &all[..] else {
        unreachable!()
    };
    let theirs = one.recover(&paper).unwrap();
    for new in [helper, sold] {
        one.store.add_admin(&new.spki, now()).unwrap();
    }
    let late = join_third(one, &[], "late");
    let rival = one.store.add_admin(&late.spki, now()).unwrap();
    let ours = two.recover(&paper).unwrap();
    last.store.apply(&ours).unwrap();
    // This side removed one of them, so it isn't asked about.
    two.store.revoke(&sold.id(), "sold", None, now()).unwrap();
    assert!(two.store.rival_admins().unwrap().is_empty());
    two.store.note_conflict(&rival).unwrap().unwrap();
    // An older one of theirs doesn't take what it lacks off the list.
    two.store.note_conflict(&theirs).unwrap();

    let ours_only = [first.id()];
    let asked = two.recover_with(&paper, &ours_only, &[]).unwrap_err();
    let MeshError::ConfirmAdmins(asked, _) = asked else {
        panic!("not asked")
    };
    let asked: std::collections::BTreeMap<String, MeshAdmin> = asked
        .into_iter()
        .map(|admin| (admin.member_id.clone(), admin))
        .collect();
    let ids: Vec<&String> = asked.keys().collect();
    let mut expected = [first, one, helper, &late].map(Computer::id);
    expected.sort();
    assert_eq!(ids, expected.iter().collect::<Vec<_>>());
    assert_eq!(asked[&first.id()].rival_name, None);
    assert!(asked[&one.id()].founding);
    assert!(asked[&one.id()].rival_name.is_some());
    assert!(!asked[&late.id()].founding);
    assert_eq!(asked[&late.id()].rival_name.as_deref(), Some("late"));
    assert_eq!(asked[&late.id()].added_by, Some(one.id()));
    assert_eq!(two.store.rival_admins().unwrap().len(), 3);

    let keep = [first, one, &late].map(Computer::id);
    let settled = two.recover_with(&paper, &keep, &[helper.id()]).unwrap();
    for machine in [first, one, helper, &late, last] {
        machine.store.apply(&settled).unwrap();
    }
    for machine in [first, one, two, helper, &late, last] {
        let admins = [first, one, two, &late].map(Computer::id);
        assert_eq!(machine.admins(), admins.into());
        let policy = machine.policy();
        assert!(policy.is_founding(&one.id()) && !policy.is_founding(&late.id()));
        assert!(policy.member(&helper.id()).is_some());
        assert!(machine.store.conflict().unwrap().is_none());
        assert!(machine.store.rival_admins().unwrap().is_empty());
    }
    last.store.apply(&late.sign_again()).unwrap();
}

/// A removal in another admin set's policy doesn't end an admin here, added
/// ones included: the recovery key settles who is one. Any other member it
/// removes is out at once.
#[test]
fn given_a_rival_set_removing_an_added_admin_should_not_end_its_role() {
    let (all, paper) = fleet(4);
    let [one, two, added, member] = &all[..] else {
        unreachable!()
    };
    one.recover(&paper).unwrap();
    two.recover(&paper).unwrap();
    two.store.add_admin(&added.spki, now()).unwrap();
    one.store.revoke(&added.id(), "sold", None, now()).unwrap();
    let (rival, _) = one.store.revoke(&member.id(), "sold", None, now()).unwrap();

    let new = two.store.note_conflict(&rival).unwrap().unwrap();

    let named: Vec<Option<String>> = new.into_iter().map(|entry| entry.id).collect();
    assert_eq!(named, [Some(member.id())]);
    assert!(two.admins().contains(&added.id()));
    assert!(!two.policy().is_revoked(&added.id(), "-"));
    assert!(two.policy().is_revoked(&member.id(), "-"));
}

/// Only an entry for a machine whatever its certificate stands for the others
/// of that machine.
#[test]
fn given_a_revocation_of_one_certificate_should_not_stand_for_the_machines() {
    let entry = |serial: Option<&str>| Revoked {
        id: Some("m-one".into()),
        cert_serial: serial.map(str::to_string),
        at: 1,
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    };
    let lists = |listed, entry| super::super::admins::lists_revocation(&[listed], &entry);
    assert!(lists(entry(None), entry(Some("a"))));
    assert!(lists(entry(Some("a")), entry(Some("a"))));
    assert!(!lists(entry(Some("a")), entry(None)));
    assert!(!lists(entry(Some("a")), entry(Some("b"))));
}

/// Two uses of the recovery key, one of which removed an admin: `there` did,
/// `here` hadn't heard. The other machine holds what `here` signed.
struct RemovedThere {
    all: Vec<Computer>,
    paper: String,
    ours: Envelope,
    theirs: Envelope,
}

fn removed_there(founding: bool) -> RemovedThere {
    let (all, paper) = fleet(5);
    let [first, here, there, added, other] = &all[..] else {
        unreachable!()
    };
    add(first, added, &all);
    let gone = if founding { first } else { added };
    let (theirs, _) = there.revoke_with_key(&gone.id(), &paper).unwrap();
    let ours = here.recover(&paper).unwrap();
    other.store.apply(&ours).unwrap();
    assert!(here.hear(&theirs) && there.hear(&ours));
    RemovedThere {
        all,
        paper,
        ours,
        theirs,
    }
}

/// An admin the other side of a conflict removed is said to be: who isn't
/// kept leaves the mesh, whichever side settles it, and who is kept is what it
/// was.
#[test]
fn given_an_admin_removed_on_the_other_side_should_say_so_and_let_it_leave() {
    for founding in [true, false] {
        for (settled_here, kept) in [(true, false), (true, true), (false, false)] {
            let case = format!("founding={founding} here={settled_here} kept={kept}");
            let RemovedThere { all, paper, .. } = removed_there(founding);
            let [first, here, there, added, other] = &all[..] else {
                unreachable!()
            };
            let gone = if founding { first } else { added };
            assert!(here.admins().contains(&gone.id()), "{case}");
            let by = if settled_here { here } else { there };
            let MeshError::ConfirmAdmins(asked, names) =
                by.recover_with(&paper, &[], &[]).unwrap_err()
            else {
                panic!("not asked")
            };
            let mark = asked.iter().find(|admin| admin.member_id == gone.id());
            if settled_here {
                let mark = mark.unwrap();
                assert_eq!(mark.removed_there, Some(true), "{case}");
                assert_eq!((mark.founding, &mark.rival_name), (founding, &None));
                assert!(by.store.rival_admins().unwrap().contains(mark), "{case}");
            } else {
                assert!(mark.is_none(), "{case}: this side removed it");
            }
            assert!(!names.contains("m-"), "names, not IDs: {names}");
            let marks = asked.iter().filter(|admin| admin.removed_there.is_some());
            assert_eq!(marks.count(), usize::from(settled_here), "{case}");

            let ids = asked.iter().map(|admin| admin.member_id.clone());
            let (drop, keep): (Vec<_>, Vec<_>) = ids.partition(|id| *id == gone.id() && !kept);
            let settled = by.recover_with(&paper, &keep, &drop).unwrap();
            for machine in [first, here, there, added, other] {
                if machine.id() != by.id() && (kept || machine.id() != gone.id()) {
                    machine.store.apply(&settled).unwrap();
                }
            }
            for machine in [here, there, other] {
                let policy = machine.policy();
                let inside = machine.sees().iter().any(|(id, _)| *id == gone.id());
                assert_eq!(inside, kept, "{case}");
                assert_eq!(machine.admins().contains(&gone.id()), kept, "{case}");
                assert_eq!(policy.is_founding(&gone.id()), kept && founding, "{case}");
                assert_eq!(policy.is_revoked(&gone.id(), "-"), !kept, "{case}");
                assert_eq!(policy.member(&gone.id()).is_some(), kept, "{case}");
                assert!(machine.store.conflict().unwrap().is_none(), "{case}");
            }
            assert_eq!(here.sees(), there.sees(), "{case}");
            assert_eq!(here.sees(), other.sees(), "{case}");
        }
    }
}

/// Removing a machine with the key settles the conflict too: it asks whom the
/// other side removed, but never about the one being removed.
#[test]
fn given_a_removal_that_settles_a_conflict_should_ask_whom_the_other_side_removed() {
    let RemovedThere { all, paper, .. } = removed_there(true);
    let (first, other) = (&all[0], &all[4]);
    let remove = |member: &Computer, drop: &[String]| {
        let here = all[1].copy();
        let mut keep = here.other_admins(Some(&member.id()));
        keep.retain(|id| !drop.contains(id));
        let with_key = WithRecoveryKey {
            paper_key: &paper,
            keep: &keep,
            drop,
        };
        let done = here
            .store
            .revoke(&member.id(), "lost", Some(&with_key), now());
        done.map(|_| here.policy())
    };
    let dropped = remove(other, &[first.id()]).unwrap();
    assert!(dropped.member(&first.id()).is_none() && dropped.member(&other.id()).is_none());
    assert!(dropped.is_revoked(&first.id(), "-"));
    let kept = remove(other, &[]).unwrap();
    assert!(kept.is_founding(&first.id()));
    let itself = remove(first, &[]).unwrap();
    assert!(itself.is_revoked(&first.id(), "-"));
    assert!(remove(first, &[first.id()]).is_err(), "not to be named");
}

/// A member that is no admin, removed by one that is no admin here, stays
/// (V9), and is named.
#[test]
fn given_a_member_removed_on_the_other_side_should_name_it() {
    let (all, paper) = fleet(4);
    let [_, here, there, member] = &all[..] else {
        unreachable!()
    };
    there.recover(&paper).unwrap();
    let (theirs, _) = there
        .store
        .revoke(&member.id(), "sold", None, now())
        .unwrap();
    here.recover(&paper).unwrap();
    assert!(here.store.removed_elsewhere().unwrap().is_empty());
    here.store.note_conflict(&theirs).unwrap().unwrap();
    assert!(!here.policy().is_revoked(&member.id(), "-"));
    assert_eq!(here.store.removed_elsewhere().unwrap(), ["n3"]);
    here.store
        .revoke(&member.id(), "sold", None, now())
        .unwrap();
    assert!(here.store.removed_elsewhere().unwrap().is_empty());
}

/// A conflict v0.18 noted doesn't say who the other side's admins are, nor
/// whom it removed: after the update it is heard again.
#[test]
fn given_a_conflict_noted_without_its_admins_should_hear_it_again() {
    let RemovedThere {
        all, ours, theirs, ..
    } = removed_there(true);
    let (first, here) = (&all[0], &all[1]);
    let file = here.store.dir().join("conflict.json");
    let mut noted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let fields = noted.as_object_mut().unwrap();
    assert!(fields.remove("admins").is_some() && fields.remove("removed").is_some());
    std::fs::write(&file, noted.to_string()).unwrap();
    let here = here.copy();
    assert!(here.store.note_conflict(&theirs).unwrap().is_none());
    assert!(here.store.rival_admins().unwrap().is_empty());

    here.store.hear_rivals_again().unwrap();
    let digest = theirs.digest().unwrap();
    assert!(!here.store.conflict().unwrap().unwrap().lists(&digest));
    here.store.note_conflict(&theirs).unwrap().unwrap();
    let said = here.store.rival_admins().unwrap();
    let gone = said.iter().find(|admin| admin.member_id == first.id());
    assert_eq!(gone.unwrap().removed_there, Some(true));
    // Once it knows them it asks no more.
    here.store.hear_rivals_again().unwrap();
    assert!(here.store.conflict().unwrap().unwrap().lists(&digest));
    assert_eq!(here.envelope().digest().unwrap(), ours.digest().unwrap());
}

/// An error from the recovery key changed nothing: here the root key can't be
/// written.
#[test]
fn given_a_recovery_that_answers_an_error_should_have_changed_nothing() {
    let (all, paper) = fleet(3);
    let (one, other) = (&all[1], &all[2]);
    let before = one.envelope().digest().unwrap();
    for file in ["root.key", "policy.json"] {
        *one.store.unwritable.lock().unwrap() = Some(file);
        assert!(one.recover(&paper).is_err(), "{file}");
        assert!(one.revoke_with_key(&other.id(), &paper).is_err(), "{file}");
        assert_eq!(one.envelope().digest().unwrap(), before, "{file}");
        assert!(!one.store.dir().join("root.key").exists(), "{file}");
    }
    *one.store.unwritable.lock().unwrap() = None;
    one.recover(&paper).unwrap();
}

/// The other side removed the very machine the key is typed on: it says so,
/// itself in the list, and stays only when that is said. It can't let itself
/// go. Kept, both sides end the same; the side that removed it doesn't ask.
#[test]
fn given_this_machine_removed_on_the_other_side_should_ask_about_itself() {
    // An admin that used the key, too, and a machine that is none.
    for admin in [true, false] {
        for removing in [false, true] {
            let case = format!("admin={admin} removing={removing}");
            let (all, paper) = fleet(5);
            let [_, here, there, other, lost] = &all[..] else {
                unreachable!()
            };
            if admin {
                let both = here.recover(&paper).unwrap();
                for machine in [&all[0], there, other, lost] {
                    machine.store.apply(&both).unwrap();
                }
            }
            let (theirs, _) = there.revoke_with_key(&here.id(), &paper).unwrap();
            let ours = all[if admin { 1 } else { 0 }].recover(&paper).unwrap();
            for machine in &all {
                if machine.id() != there.id() && machine.envelope() != ours {
                    machine.store.apply(&ours).unwrap();
                }
            }
            assert!(here.hear(&theirs) && there.hear(&ours), "{case}");
            assert_eq!(here.admins().contains(&here.id()), admin, "{case}");

            let shown = here.store.rival_admins().unwrap();
            let itself = shown.iter().find(|a| a.member_id == here.id()).unwrap();
            assert_eq!(itself.removed_there, Some(true), "{case}");
            assert_eq!((itself.founding, &itself.rival_name), (admin, &None));
            assert!(here.store.removed_elsewhere().unwrap().is_empty(), "{case}");
            let on_there = there.store.rival_admins().unwrap();
            assert!(on_there.iter().all(|a| a.member_id != here.id()), "{case}");

            let settle = |keep: &[String], drop: &[String]| {
                let with_key = WithRecoveryKey {
                    paper_key: &paper,
                    keep,
                    drop,
                };
                match removing {
                    true => {
                        let done = here
                            .store
                            .revoke(&lost.id(), "lost", Some(&with_key), now());
                        done.map(|(envelope, _)| envelope)
                    }
                    false => here.store.recover(&with_key, now()),
                }
            };
            let before = here.envelope();
            let everyone = here.other_admins(None);
            assert!(everyone.contains(&here.id()), "{case}");
            let mut others = everyone.clone();
            others.retain(|id| *id != here.id());
            let MeshError::ConfirmAdmins(asked, _) = settle(&others, &[]).unwrap_err() else {
                panic!("{case}: not asked")
            };
            assert!(asked.contains(itself), "{case}");
            let refused = settle(&others, &[here.id()]).unwrap_err().to_string();
            assert!(
                refused.contains("use the key on one that stays"),
                "{refused}"
            );
            assert_eq!(here.envelope(), before, "{case}: the key wasn't used");

            let settled = settle(&everyone, &[]).unwrap();
            let policy = here.policy();
            assert!(policy.is_founding(&here.id()), "{case}");
            assert_eq!(policy.member(&lost.id()).is_none(), removing, "{case}");
            for machine in [there, other] {
                machine.store.apply(&settled).unwrap();
                assert_eq!(machine.sees(), here.sees(), "{case}");
                assert!(machine.store.conflict().unwrap().is_none(), "{case}");
            }
        }
    }
}

/// An admin this machine knows only by an entry beside its policy is one: the
/// other side of a conflict takes it out only when the person says so.
#[test]
fn given_an_admin_known_beside_the_policy_should_ask_before_it_leaves() {
    let (all, paper) = fleet(4);
    let [first, here, there, added] = &all[..] else {
        unreachable!()
    };
    let both = there.recover(&paper).unwrap();
    for machine in [first, here, added] {
        machine.store.apply(&both).unwrap();
    }
    // `there` is an admin here too, so its word on removals counts here.
    let (theirs, _) = there.revoke_with_key(&added.id(), &paper).unwrap();
    let ours = here.recover(&paper).unwrap();
    first.store.apply(&ours).unwrap();
    let addition = first.store.add_admin(&added.spki, now()).unwrap();
    here.sign_again();
    here.sign_again();
    assert!(here.hear(&addition));
    assert!(here.envelope().policy != addition.policy, "only beside");
    assert!(here.admins().contains(&added.id()));

    assert!(here.hear(&theirs));
    assert!(here.admins().contains(&added.id()), "it doesn't just leave");
    let shown = here.store.rival_admins().unwrap();
    let asked = shown.iter().find(|a| a.member_id == added.id()).unwrap();
    assert_eq!(asked.removed_there, Some(true));
}

/// A machine that is no admin, removed by one that is an admin here, is out:
/// it can't use the recovery key, though its own policy still lists it.
#[test]
fn given_this_machine_removed_by_an_admin_here_should_refuse_the_recovery_key() {
    let (all, paper) = fleet(4);
    let [one, two, member, lost] = &all[..] else {
        unreachable!()
    };
    let both = two.recover(&paper).unwrap();
    for machine in [one, member, lost] {
        machine.store.apply(&both).unwrap();
    }
    let ours = two.recover(&paper).unwrap();
    member.store.apply(&ours).unwrap();
    one.recover(&paper).unwrap();
    let (theirs, _) = one.store.revoke(&member.id(), "sold", None, now()).unwrap();
    member.store.note_conflict(&theirs).unwrap().unwrap();
    assert!(member.policy().member(&member.id()).is_some());
    assert!(member.policy().is_revoked(&member.id(), "-"));

    let before = member.envelope();
    let recovered = member.recover(&paper).map(|_| ());
    let revoked = member.revoke_with_key(&lost.id(), &paper).map(|_| ());
    for refused in [recovered, revoked] {
        let why = refused.unwrap_err().to_string();
        assert!(
            why.contains("this machine isn't in the mesh any more"),
            "{why}"
        );
    }
    assert_eq!(member.envelope(), before, "the key wasn't used");
    assert!(!member.admins().contains(&member.id()));
}

/// The names in the question about the other admins can be the other side's:
/// nothing in them reaches a terminal or turns the text.
#[test]
fn given_a_name_of_the_other_side_the_question_should_hold_only_its_text() {
    let (all, paper) = fleet(3);
    let [_, here, there] = &all[..] else {
        unreachable!()
    };
    there.recover(&paper).unwrap();
    // An admin only the other side has, so the name is that side's.
    let late = join_third(there, &[], "late");
    there.store.add_admin(&late.spki, now()).unwrap();
    // Signed past the check of a new name, as another machine could.
    let mut policy = there.policy().next(now());
    for member in &mut policy.members {
        if member.id == late.id() {
            member.name = "at\u{1b}[2J\u{202e}tic".into();
        }
    }
    let theirs = there.store.publish(policy, now()).unwrap();
    here.recover(&paper).unwrap();
    assert!(here.hear(&theirs));

    let asked = here.recover_with(&paper, &[], &[]).unwrap_err();
    let MeshError::ConfirmAdmins(_, names) = &asked else {
        panic!("not asked: {asked}")
    };
    assert!(names.contains("at[2Jtic"), "{names:?}");
    assert!(
        !asked.to_string().contains(['\u{1b}', '\u{202e}']),
        "{asked:?}"
    );
}

/// The apps say it themselves once the recovery key settled a conflict, and
/// find the machines to say it of by the same sentence in its message.
#[test]
fn given_a_machine_that_stays_the_apps_should_say_what_the_conflict_said() {
    let page: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../docs/reference/fixtures/machines-page/page.json"
    ))
    .unwrap();
    let words = page["words"]["settleStays"].as_str().unwrap();
    let said = words.replace("<name>", "attic");
    assert_eq!(said, stays_here("attic"));
    // The apps leave out the same characters of a name, or they wouldn't find
    // the sentence: each app's test has this list too.
    for hidden in "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{1b}\r\n\u{85}".chars() {
        assert_eq!(said, stays_here(&format!("at{hidden}tic")), "{hidden:?}");
    }
}

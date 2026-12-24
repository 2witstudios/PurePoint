//! What one policy may say about admins (A2), as vectors the iPhone and iPad
//! check too. What machines do with several policies: `store_admin_tests.rs`.

use std::sync::Arc;

use super::*;
use crate::identity::MemoryKey;
use crate::mesh::policy::RosterEntry;
use crate::mesh::root::MeshRoot;

const FIXTURE: &str = include_str!("../../../../docs/reference/fixtures/mesh-admins/policies.json");

/// A mesh: `keys[0]` its founding admin, the others in the roster, and one
/// device.
struct Mesh {
    root: MeshRoot,
    keys: Vec<Arc<MemoryKey>>,
    admins: SignedAdminSet,
    founders: Founders,
    policy: Policy,
    device: Vec<u8>,
}

fn entry(id: String, kind: MemberKind, serial: &str, admin: bool) -> RosterEntry {
    RosterEntry {
        name: format!("n{serial}"),
        id,
        kind,
        cert_serial: serial.into(),
        admin,
        cert_not_after: None,
    }
}

impl Mesh {
    fn new() -> Self {
        let root = MeshRoot::generate().unwrap();
        let keys: Vec<_> = (0..5).map(|_| MemoryKey::generate()).collect();
        let admins = AdminSet {
            mesh_id: root.mesh_id().into(),
            epoch: 1,
            admins: vec![AdminKey::of(keys[0].public_key_spki())],
        }
        .sign(root.recovery().unwrap())
        .unwrap();
        let first = entry(
            member_of(keys[0].as_ref()),
            MemberKind::Computer,
            "00",
            true,
        );
        let mut policy = Policy::initial(root.mesh_id(), "home", first, 100);
        for (n, key) in keys.iter().enumerate().skip(1) {
            let id = member_of(key.as_ref());
            let member = entry(id, MemberKind::Computer, &format!("0{n}"), false);
            policy.members.push(member);
        }
        let phone = MemoryKey::generate();
        let device = root
            .issue(MemberKind::Device, phone.public_key_spki())
            .unwrap();
        let serial = crate::mesh::root::serial_of(&device).unwrap();
        let id = member_id_from_spki(MemberKind::Device, phone.public_key_spki());
        policy
            .members
            .push(entry(id, MemberKind::Device, &serial, false));
        Self {
            founders: Founders::of(&admins).unwrap(),
            root,
            keys,
            admins,
            policy,
            device,
        }
    }

    fn id(&self, n: usize) -> String {
        member_of(self.keys[n].as_ref())
    }

    /// `by` makes `new` an admin.
    fn add(&mut self, by: usize, new: usize) {
        let spki = self.keys[new].public_key_spki().to_vec();
        let key = self.keys[by].clone();
        self.founders
            .add(&mut self.policy, &spki, key.as_ref())
            .unwrap();
        self.founders.mark(&mut self.policy);
    }

    fn revoke(&mut self, member: usize) {
        let id = self.id(member);
        self.policy.members.retain(|m| m.id != id);
        let serial = Some(format!("0{member}"));
        let revoked = Revoked::new(Some(id), serial, 200, "lost");
        self.policy.revoked.push(revoked);
    }

    fn settle(&mut self, by: usize) {
        let key = self.keys[by].clone();
        self.founders
            .settle(&mut self.policy, &Entries::default(), key.as_ref())
            .unwrap();
    }

    /// The policy as it is, signed by `by`, whoever that is.
    fn sign(&self, by: usize) -> Envelope {
        let policy = serde_json::to_value(&self.policy).unwrap();
        Envelope {
            format: 2,
            alg: "ES256".into(),
            sig: sign(self.keys[by].as_ref(), &policy).unwrap(),
            policy,
            signer: self.id(by),
            admins: self.admins.clone(),
            beside: Entries::default(),
        }
    }
}

type Change = fn(&mut Mesh);

/// Policies every machine accepts: what they are, how they came to be, who
/// signs, and which of the five are admins.
const ACCEPTED: &[(&str, Change, usize, &[usize])] = &[
    ("no added admin", |_| {}, 0, &[0]),
    ("one added, signed by it", |m| m.add(0, 1), 1, &[0, 1]),
    (
        "two added",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
        },
        2,
        &[0, 1, 2],
    ),
    (
        "one stopped by a founding admin and by an added one",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            let added = m.policy.admins_added.remove(0);
            m.stop(added.clone(), 0);
            m.stop_by(added, 2);
            m.flag(&[0, 2]);
        },
        2,
        &[0, 2],
    ),
    (
        "one stopped and added again",
        |m| {
            m.add(0, 1);
            let (id, key) = (m.id(1), m.keys[0].clone());
            m.founders
                .withdraw(&mut m.policy, &id, key.as_ref())
                .unwrap();
            m.add(0, 1);
            m.settle(0);
        },
        1,
        &[0, 1],
    ),
    (
        "one that stops itself, signed by it",
        |m| {
            m.add(0, 1);
            m.revoke(4);
            m.settle(1);
            let (id, key) = (m.id(1), m.keys[1].clone());
            m.founders
                .withdraw(&mut m.policy, &id, key.as_ref())
                .unwrap();
            m.settle(1);
        },
        1,
        &[0],
    ),
    (
        "a member revoked by an added admin",
        |m| {
            m.add(0, 1);
            m.revoke(4);
            m.settle(1);
        },
        1,
        &[0, 1],
    ),
    (
        "an added admin revoked, its removals taken over",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            m.revoke(4);
            m.settle(1);
            m.revoke(1);
            m.settle(2);
        },
        2,
        &[0, 2],
    ),
];

/// Policies every machine refuses, each signed by a machine that could, or
/// that has something to gain.
const REFUSED: &[(&str, Change, usize)] = &[
    (
        "a member adds itself as a founding admin would",
        |m| m.forge(1, 1),
        1,
    ),
    ("a member adds another", |m| m.forge(1, 2), 0),
    (
        "an added admin adds another",
        |m| {
            m.add(0, 1);
            m.forge(1, 2);
        },
        1,
    ),
    (
        "an addition nobody made, undone",
        |m| {
            m.add(0, 1);
            m.forge(1, 2);
            let mut added = m.policy.admins_added.remove(1);
            added.by = m.id(0);
            m.stop(added, 0);
            m.flag(&[0, 1]);
        },
        0,
    ),
    (
        "a founding admin listed twice",
        |m| {
            m.add(0, 1);
            let mut twice = m.policy.members[0].clone();
            twice.admin = false;
            m.policy.members.insert(0, twice);
        },
        1,
    ),
    (
        "a founding admin listed as a device",
        |m| {
            m.add(0, 1);
            m.policy.members[0].kind = MemberKind::Device;
        },
        1,
    ),
    (
        "an added admin removes a certificate",
        |m| {
            m.add(0, 1);
            m.sign_removal(1, None, Some("ff"), "lost");
        },
        1,
    ),
    (
        "a removal of a machine and of a certificate at once",
        |m| {
            m.add(0, 1);
            let id = m.id(3);
            m.sign_removal(1, Some(id), Some("00"), "lost");
        },
        1,
    ),
    (
        "a removal with a reason that is too long",
        |m| {
            m.add(0, 1);
            let id = m.id(3);
            m.sign_removal(0, Some(id), None, &"x".repeat(257));
        },
        0,
    ),
    (
        "a removal with an ID that is too long",
        |m| {
            m.add(0, 1);
            m.sign_removal(0, Some("m".repeat(65)), None, "lost");
        },
        0,
    ),
    (
        "an addition with another key",
        |m| {
            m.add(0, 1);
            m.policy.admins_added[0].admin = AdminKey::of(m.keys[2].public_key_spki());
            m.flag(&[0, 2]);
        },
        2,
    ),
    (
        "an addition with an ID that isn't its key's",
        |m| {
            m.add(0, 1);
            m.policy.admins_added[0].admin.id = m.id(2);
            m.flag(&[0, 2]);
        },
        0,
    ),
    (
        "an addition by another admin than its signer",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            m.policy.admins_added[1].by = m.id(1);
        },
        0,
    ),
    (
        "an addition with another nonce",
        |m| {
            m.add(0, 1);
            m.policy.admins_added[0].nonce = "0".repeat(32);
        },
        0,
    ),
    (
        "an addition made under another admin set",
        |m| {
            let hash = std::mem::replace(&mut m.founders.hash, "22".repeat(32));
            m.add(0, 1);
            m.founders.hash = hash;
        },
        0,
    ),
    (
        "one addition twice",
        |m| {
            m.add(0, 1);
            m.policy.admins_added.push(m.policy.admins_added[0].clone());
        },
        0,
    ),
    (
        "a founding admin added",
        |m| {
            m.add(0, 1);
            m.forge(0, 0);
        },
        0,
    ),
    (
        "an admin nobody added",
        |m| {
            m.add(0, 1);
            m.flag(&[0, 1, 2]);
        },
        0,
    ),
    ("an admin nobody added, and no list", |m| m.flag(&[0, 2]), 0),
    (
        "an added admin the roster doesn't mark",
        |m| {
            m.add(0, 1);
            m.flag(&[0]);
        },
        0,
    ),
    (
        "an added admin that isn't in the roster",
        |m| {
            m.add(0, 1);
            let id = m.id(1);
            m.policy.members.retain(|member| member.id != id);
        },
        0,
    ),
    (
        "a stopped admin still listed",
        |m| {
            m.add(0, 1);
            let added = m.policy.admins_added.clone();
            let (id, key) = (m.id(1), m.keys[0].clone());
            m.founders
                .withdraw(&mut m.policy, &id, key.as_ref())
                .unwrap();
            m.policy.admins_added = added;
        },
        0,
    ),
    (
        "an admin stopped by a member",
        |m| {
            m.add(0, 1);
            let added = m.policy.admins_added.remove(0);
            m.stop(added, 3);
            m.flag(&[0]);
        },
        0,
    ),
    (
        "an admin stopped by a member in a founding admin's name",
        |m| {
            m.add(0, 1);
            let added = m.policy.admins_added.remove(0);
            m.stop(added, 3);
            m.policy.admins_withdrawn[0].by = m.id(0);
            m.flag(&[0]);
        },
        0,
    ),
    (
        "an admin stopped twice",
        |m| {
            m.add(0, 1);
            let added = m.policy.admins_added.remove(0);
            m.stop(added.clone(), 0);
            m.stop(added, 0);
            m.flag(&[0]);
        },
        0,
    ),
    (
        "signed by an admin another one stopped",
        |m| {
            m.add(0, 1);
            let (id, key) = (m.id(1), m.keys[0].clone());
            m.founders
                .withdraw(&mut m.policy, &id, key.as_ref())
                .unwrap();
            m.settle(0);
        },
        1,
    ),
    ("signed by a member", |m| m.add(0, 1), 2),
    (
        "a removal nobody vouches for",
        |m| {
            m.add(0, 1);
            m.revoke(4);
        },
        1,
    ),
    (
        "a removal vouched for by a member",
        |m| {
            m.add(0, 1);
            m.revoke(4);
            m.vouch(3);
        },
        0,
    ),
    (
        "a removal by an admin since stopped",
        |m| {
            m.add(0, 1);
            m.revoke(4);
            m.settle(1);
            let (id, key) = (m.id(1), m.keys[0].clone());
            m.founders
                .withdraw(&mut m.policy, &id, key.as_ref())
                .unwrap();
            m.flag(&[0]);
        },
        0,
    ),
    (
        "a removal with another reason",
        |m| {
            m.add(0, 1);
            m.revoke(4);
            m.settle(1);
            m.policy.revoked[0].id = Some(m.id(3));
        },
        0,
    ),
    (
        "a founding admin removed",
        |m| {
            m.add(0, 1);
            let id = m.id(0);
            m.sign_removal(1, Some(id), None, "mine");
        },
        1,
    ),
    (
        "an added admin's certificate removed, and not its role",
        |m| {
            m.add(0, 1);
            m.sign_removal(0, None, Some("01"), "half");
        },
        0,
    ),
    (
        "a removal that names its maker, with no added admin",
        |m| {
            m.revoke(4);
            m.vouch(0);
        },
        0,
    ),
];

/// Fields no policy may spell out as nothing: signed so by a founding admin.
const REFUSED_NULLS: &[&str] = &["admins_added", "admins_withdrawn", "revoked"];

/// What no revocation may leave out: signed so by a founding admin.
const REFUSED_GAPS: &[&str] = &["at", "reason"];

fn with_null(field: &str) -> (Mesh, Envelope) {
    let mesh = Mesh::new();
    let envelope = changed(&mesh, |policy| policy[field] = Value::Null);
    (mesh, envelope)
}

fn with_gap(field: &str) -> (Mesh, Envelope) {
    let mut mesh = Mesh::new();
    mesh.revoke(4);
    let envelope = changed(&mesh, |policy| {
        let entry = policy["revoked"][0].as_object_mut().unwrap();
        entry.remove(field).unwrap();
    });
    (mesh, envelope)
}

fn changed(mesh: &Mesh, change: impl FnOnce(&mut Value)) -> Envelope {
    let mut envelope = mesh.sign(0);
    change(&mut envelope.policy);
    envelope.sig = sign(mesh.keys[0].as_ref(), &envelope.policy).unwrap();
    envelope
}

impl Mesh {
    /// An addition of `new` that `by` signs with no right to.
    fn forge(&mut self, by: usize, new: usize) {
        let mut addition = Addition {
            admin: AdminKey::of(self.keys[new].public_key_spki()),
            by: self.id(by),
            nonce: "ab".repeat(16),
            sig: String::new(),
        };
        let body = self.founders.addition_body(&addition);
        addition.sig = sign(self.keys[by].as_ref(), &body).unwrap();
        self.policy.admins_added.push(addition);
        let id = self.id(new);
        for member in &mut self.policy.members {
            member.admin |= member.id == id;
        }
    }

    fn stop(&mut self, addition: Addition, by: usize) {
        let hash = self.founders.hash_of(&addition).unwrap();
        let maker = Maker {
            id: self.id(by),
            via: None,
        };
        let body = self.founders.withdrawal_body(&hash, &maker);
        self.policy.admins_withdrawn.push(Withdrawal {
            addition,
            by: maker.id,
            via: None,
            sig: sign(self.keys[by].as_ref(), &body).unwrap(),
        });
    }

    /// [`Self::stop`] by an added admin.
    fn stop_by(&mut self, addition: Addition, by: usize) {
        let hash = self.founders.hash_of(&addition).unwrap();
        let maker = self.maker(by);
        let body = self.founders.withdrawal_body(&hash, &maker);
        self.policy.admins_withdrawn.push(Withdrawal {
            addition,
            by: maker.id,
            via: maker.via,
            sig: sign(self.keys[by].as_ref(), &body).unwrap(),
        });
    }

    fn maker(&self, by: usize) -> Maker {
        let entries = Entries::of(&self.policy);
        let pool = self.founders.pool(entries.additions());
        let maker = self.founders.maker(&pool, &entries, &self.id(by));
        maker.unwrap()
    }

    fn sign_removal(&mut self, by: usize, id: Option<String>, serial: Option<&str>, why: &str) {
        let maker = self.maker(by);
        let mut entry = Revoked::new(id, serial.map(Into::into), 200, why);
        let body = self.founders.revocation_body(&entry, &maker);
        entry.sig = Some(sign(self.keys[by].as_ref(), &body).unwrap());
        (entry.by, entry.via) = (Some(maker.id), maker.via);
        self.policy.revoked.push(entry);
    }

    /// `by` signs every revocation as a founding admin would.
    fn vouch(&mut self, by: usize) {
        let maker = Maker {
            id: self.id(by),
            via: None,
        };
        for entry in &mut self.policy.revoked {
            let body = self.founders.revocation_body(entry, &maker);
            entry.sig = Some(sign(self.keys[by].as_ref(), &body).unwrap());
            entry.by = Some(maker.id.clone());
        }
    }

    fn flag(&mut self, admins: &[usize]) {
        let ids: Vec<String> = admins.iter().map(|&n| self.id(n)).collect();
        for member in &mut self.policy.members {
            member.admin = ids.contains(&member.id);
        }
    }
}

fn admins_of(policy: &Policy) -> BTreeSet<String> {
    let admins = policy.members.iter().filter(|m| m.admin);
    admins.map(|m| m.id.clone()).collect()
}

#[test]
fn given_a_policy_should_accept_only_admins_a_founding_one_stands_behind() {
    for (what, change, signer, admins) in ACCEPTED {
        let mut mesh = Mesh::new();
        change(&mut mesh);
        let policy = mesh
            .sign(*signer)
            .verify(mesh.root.cert_der(), mesh.root.mesh_id())
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        let expected = admins.iter().map(|&n| mesh.id(n)).collect();
        assert_eq!(admins_of(&policy), expected, "{what}");
    }
    for (what, change, signer) in REFUSED {
        let mut mesh = Mesh::new();
        change(&mut mesh);
        let verdict = mesh
            .sign(*signer)
            .verify(mesh.root.cert_der(), mesh.root.mesh_id());
        assert!(verdict.is_err(), "{what} was accepted");
    }
}

#[test]
fn given_the_shared_policies_should_judge_each_as_the_fixture_says() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let cases = fixture["policies"].as_array().unwrap();
    assert_eq!(
        cases.len(),
        ACCEPTED.len() + REFUSED.len() + REFUSED_NULLS.len() + REFUSED_GAPS.len()
    );
    for case in cases {
        let what = case["name"].as_str().unwrap();
        let root = base64::engine::general_purpose::STANDARD
            .decode(case["root_cert_der_b64"].as_str().unwrap())
            .unwrap();
        let envelope: Envelope = serde_json::from_value(case["envelope"].clone()).unwrap();
        let verdict = envelope.verify(&root, case["mesh_id"].as_str().unwrap());
        match case["admins"].as_array() {
            Some(admins) => {
                let admins = admins.iter().map(|id| id.as_str().unwrap().to_string());
                assert_eq!(admins_of(&verdict.unwrap()), admins.collect(), "{what}");
            }
            None => assert!(verdict.is_err(), "{what} was accepted"),
        }
    }
}

fn device_of(mesh: &Mesh) -> Value {
    let mut members = mesh.policy.members.iter().rev();
    let device = members.find(|m| m.kind == MemberKind::Device).unwrap();
    json!({ "id": device.id, "cert_serial": device.cert_serial })
}

type Story = fn(&mut Mesh) -> Vec<(Envelope, bool)>;

impl Mesh {
    /// The next policy, `by` signing it ready for others.
    fn next(&mut self, by: usize) -> Envelope {
        self.policy.version += 1;
        self.settle(by);
        self.sign(by)
    }

    fn stop_role(&mut self, member: usize, by: usize) {
        let (id, key) = (self.id(member), self.keys[by].clone());
        self.founders
            .withdraw(&mut self.policy, &id, key.as_ref())
            .unwrap();
    }

    /// The recovery key makes `new` the only founding admin, and `new`
    /// revokes the one before.
    fn replace_founder(&mut self, new: usize) -> Envelope {
        self.new_set(new);
        self.next(new)
    }

    /// [`Self::replace_founder`], its first policy not signed yet.
    fn new_set(&mut self, new: usize) {
        let old = self.admins.unverified().unwrap();
        let set = AdminSet {
            epoch: old.epoch + 1,
            admins: vec![AdminKey::of(self.keys[new].public_key_spki())],
            ..old
        };
        self.admins = set.sign(self.root.recovery().unwrap()).unwrap();
        self.founders = Founders::of(&self.admins).unwrap();
        self.policy.set_admins(&set);
        self.revoke(0);
    }

    /// `count` revocations by `by` of machines nobody knows.
    fn flood(&mut self, by: usize, from: usize, count: usize) {
        for n in from..from + count {
            self.sign_removal(by, Some(format!("m-{n:016}")), None, "x");
        }
    }

    /// `change` made from the policy as it is, which stays as it was.
    fn aside<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> T {
        let policy = self.policy.clone();
        let made = change(self);
        self.policy = policy;
        made
    }
}

/// What a machine or phone is given one after another, from the policy it
/// joined with, and whether it takes each.
const STORIES: &[(&str, Story)] = &[
    ("an added admin's policy, and an older one", |m| {
        let first = m.next(0);
        m.add(0, 1);
        let added = m.next(0);
        let signed = m.next(1);
        vec![
            (first.clone(), true),
            (added.clone(), true),
            (signed, true),
            (added, false),
            (first, false),
        ]
    }),
    (
        "a founding admin's lower policy that stops the one ahead",
        |m| {
            m.add(0, 1);
            let first = m.next(0);
            let ahead = m.aside(|m| {
                m.policy.version += 500;
                m.next(1)
            });
            let old = m.next(0);
            m.stop_role(1, 0);
            let stopped = m.next(0);
            let mut replayed = old.clone();
            replayed.beside.admins_withdrawn = m.policy.admins_withdrawn.clone();
            vec![
                (first, true),
                (ahead, true),
                (old, false),
                (replayed, false),
                (stopped, true),
            ]
        },
    ),
    (
        "a stopped admin removed for good, and its policies after",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            let first = m.next(0);
            let late = m.aside(|m| {
                m.policy.version += 9;
                m.next(1)
            });
            m.stop_role(1, 0);
            let stopped = m.next(0);
            m.revoke(1);
            let removed = m.next(0);
            vec![
                (first, true),
                (stopped, true),
                (late, false),
                (removed, true),
            ]
        },
    ),
    (
        "one stopped and made one again while nobody listened",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            m.stop_role(2, 1);
            let first = m.next(1);
            m.stop_role(1, 0);
            m.add(0, 1);
            m.add(0, 2);
            m.policy.version += 3;
            let again = m.next(0);
            let signed = m.next(1);
            vec![(first, true), (again, true), (signed, true)]
        },
    ),
    (
        "a removal held beside, that the next policy doesn't know",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            let mut first = m.next(0);
            first.beside.revoked = m.aside(|m| {
                m.revoke(4);
                m.next(1);
                m.policy.revoked.clone()
            });
            let unaware = m.next(2);
            m.revoke(4);
            let settled = m.next(0);
            vec![(first, true), (unaware, true), (settled, true)]
        },
    ),
    (
        "a removal two admins vouch for, and one of them removed",
        |m| {
            m.add(0, 1);
            m.add(0, 2);
            let mut first = m.next(0);
            for by in [1, 2] {
                let id = m.id(4);
                let revoked = m.aside(|m| {
                    m.sign_removal(by, Some(id), None, "lost");
                    m.policy.revoked.clone()
                });
                first.beside.revoked.extend(revoked);
            }
            m.revoke(1);
            let one = m.next(0);
            vec![(first, true), (one, true)]
        },
    ),
    (
        "a removal by an admin a founding one then stops, unaware",
        |m| {
            m.add(0, 1);
            let first = m.next(0);
            let removed = m.aside(|m| {
                m.revoke(4);
                m.next(1)
            });
            m.stop_role(1, 0);
            m.policy.version += 1;
            let stopped = m.next(0);
            vec![(first, true), (removed, true), (stopped, true)]
        },
    ),
    (
        "entries beside that name a founding admin or nobody's addition",
        |m| {
            m.add(0, 1);
            let mut first = m.next(0);
            let (founder, other) = (m.id(0), m.id(4));
            m.aside(|m| {
                m.sign_removal(1, Some(founder), None, "mine");
                m.sign_removal(1, None, Some("00"), "mine");
                m.sign_removal(1, Some(other), Some("00"), "mine");
                m.forge(2, 3);
                let made_up = m.policy.admins_added.pop().unwrap();
                m.stop_by(made_up, 1);
                first.beside.revoked = m.policy.revoked.clone();
                first.beside.admins_withdrawn = m.policy.admins_withdrawn.clone();
            });
            let next = m.next(0);
            vec![(first, true), (next, true)]
        },
    ),
    ("versions far ahead", |m| {
        m.add(0, 1);
        let first = m.next(0);
        m.policy.version += MAX_VERSION_STEP;
        let added = m.next(1);
        m.policy.version += MAX_VERSION_STEP;
        let founding = m.next(0);
        vec![(first, true), (added, false), (founding, true)]
    }),
    ("an admin that stops itself, and signs again", |m| {
        m.add(0, 1);
        m.revoke(4);
        let first = m.next(1);
        m.stop_role(1, 1);
        let stopped = m.next(1);
        m.policy.version += 1;
        let later = m.sign(1);
        let founding = m.next(0);
        vec![
            (first, true),
            (stopped, true),
            (later, false),
            (founding, true),
        ]
    }),
    ("an older policy's removal by certificate", |m| {
        let lost = Revoked::new(None, Some("04".into()), 7, "lost");
        m.policy.revoked.push(lost);
        let first = m.next(0);
        m.add(0, 1);
        let added = m.next(0);
        let signed = m.next(1);
        vec![(first, true), (added, true), (signed, true)]
    }),
    ("the recovery key removes the founding admin", |m| {
        m.add(0, 1);
        let first = m.next(0);
        let own = m.aside(|m| {
            m.policy.version += 40;
            m.next(0)
        });
        let replaced = m.replace_founder(2);
        vec![(first, true), (replaced, true), (own, false)]
    }),
    (
        "one removed before the recovery key, and an admin of its first policy",
        |m| {
            let unaware = m.policy.clone();
            m.revoke(4);
            let first = m.next(0);
            m.policy = unaware;
            m.new_set(2);
            m.add(2, 4);
            let fresh = m.next(2);
            let signed = m.next(4);
            vec![(first, true), (fresh, true), (signed, true)]
        },
    ),
    (
        "one removed before the recovery key, and an admin only later",
        |m| {
            let unaware = m.policy.clone();
            m.revoke(4);
            let first = m.next(0);
            m.policy = unaware;
            let fresh = m.replace_founder(2);
            m.add(2, 4);
            let added = m.next(2);
            let refused = m.aside(|m| m.next(4));
            m.policy.version += 1;
            let later = m.next(2);
            vec![
                (first, true),
                (fresh, true),
                (added, true),
                (refused, false),
                (later, true),
            ]
        },
    ),
    ("more removals than one admin may list", |m| {
        m.add(0, 1);
        let first = m.next(0);
        let full = m.aside(|m| {
            m.flood(1, 0, 128);
            m.next(1)
        });
        let over = m.aside(|m| {
            m.policy.version += 1;
            m.flood(1, 0, 129);
            m.next(1)
        });
        vec![(first, true), (full, true), (over, false)]
    }),
    ("more removals beside than there is room for", |m| {
        for n in 1..5 {
            m.add(0, n);
        }
        let mut first = m.next(0);
        for n in 1..5 {
            first.beside.revoked.extend(m.aside(|m| {
                m.flood(n, n * 1000, 140);
                m.policy.revoked.clone()
            }));
        }
        first.beside.revoked.extend(m.aside(|m| {
            m.flood(0, 9000, 3);
            m.policy.revoked.clone()
        }));
        first.beside.revoked.truncate(700);
        let next = m.next(0);
        vec![(first, true), (next, true)]
    }),
    ("a removal from before the added admins, since gone", |m| {
        m.revoke(4);
        let first = m.next(0);
        m.add(0, 1);
        m.next(0);
        m.revoke(1);
        let removed = m.next(0);
        vec![(first, true), (removed, true)]
    }),
    ("no added admin: a policy that drops a removal", |m| {
        let first = m.next(0);
        let without = m.aside(|m| {
            m.policy.version += 5;
            m.next(0)
        });
        m.revoke(4);
        let removed = m.next(0);
        m.add(0, 1);
        let added = m.next(0);
        vec![
            (first, true),
            (removed, true),
            (without, false),
            (added, true),
        ]
    }),
];

/// What a machine holds: a policy, and the revocations carried past the last
/// new admin set, as `store.rs` keeps them.
struct Held {
    envelope: Envelope,
    carried: Vec<Revoked>,
}

impl Held {
    fn policy(&self, root: &[u8], mesh_id: &str) -> Policy {
        let mut policy = self.envelope.verify(root, mesh_id).unwrap();
        let founders = Founders::of(&self.envelope.admins).unwrap();
        founders.in_force(&mut policy, &self.envelope.beside);
        let carried = self.carried.iter();
        let news = carried.filter(|entry| !lists_revocation(&policy.revoked, entry));
        let news: Vec<Revoked> = news.cloned().collect();
        policy.revoked.extend(news);
        founders.end_revoked(&mut policy);
        policy
    }

    fn take(&mut self, root: &[u8], mesh_id: &str, next: &Envelope) -> Result<(), MeshError> {
        let before = self.policy(root, mesh_id);
        let (envelope, policy) = take(root, mesh_id, &self.envelope, &self.carried, next)?;
        self.carried = carried_past(&before, &self.carried, &policy);
        self.envelope = envelope;
        Ok(())
    }
}

/// Each step of a story, checked: the envelope, whether it was taken, and
/// what is in force after it.
fn told(what: &str, mesh: &Mesh, steps: Vec<(Envelope, bool)>) -> Vec<Value> {
    let (root, id) = (mesh.root.cert_der(), mesh.root.mesh_id());
    let mut held: Option<Held> = None;
    let mut told = Vec::new();
    for (n, (envelope, expected)) in steps.into_iter().enumerate() {
        let taken = match &mut held {
            Some(held) => held.take(root, id, &envelope),
            None => Ok(()),
        };
        assert_eq!(taken.is_ok(), expected, "{what}, step {n}: {taken:?}");
        let held = held.get_or_insert_with(|| Held {
            envelope: envelope.clone(),
            carried: Vec::new(),
        });
        let policy = held.policy(root, id);
        let admins = admins_of(&policy);
        let revoked = policy.revoked.iter();
        let removed: BTreeSet<String> = revoked.clone().filter_map(|r| r.id.clone()).collect();
        let certificates: BTreeSet<String> =
            revoked.filter_map(|r| r.cert_serial.clone()).collect();
        for founder in held.envelope.admins.unverified().unwrap().admins {
            assert!(admins.contains(&founder.id) && !removed.contains(&founder.id));
        }
        told.push(json!({
            "envelope": envelope, "taken": expected, "admins": admins, "removed": removed,
            "removed_certificates": certificates,
        }));
    }
    told
}

#[test]
fn given_one_policy_after_another_should_take_each_as_the_story_says() {
    for (what, story) in STORIES {
        let mut mesh = Mesh::new();
        let steps = story(&mut mesh);
        told(what, &mesh, steps);
    }
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let stories = fixture["stories"].as_array().unwrap();
    assert_eq!(stories.len(), STORIES.len());
    for story in stories {
        let what = story["name"].as_str().unwrap();
        let root = base64::engine::general_purpose::STANDARD
            .decode(story["root_cert_der_b64"].as_str().unwrap())
            .unwrap();
        let mesh_id = story["mesh_id"].as_str().unwrap();
        let mut held: Option<Held> = None;
        for step in story["steps"].as_array().unwrap() {
            let next: Envelope = serde_json::from_value(step["envelope"].clone()).unwrap();
            let taken = match &mut held {
                Some(held) => held.take(&root, mesh_id, &next).is_ok(),
                None => true,
            };
            assert_eq!(json!(taken), step["taken"], "{what}");
            let held = held.get_or_insert_with(|| Held {
                envelope: next,
                carried: Vec::new(),
            });
            let admins = admins_of(&held.policy(&root, mesh_id));
            assert_eq!(json!(admins), step["admins"], "{what}");
        }
    }
}

/// Writes `docs/reference/fixtures/mesh-admins/policies.json` afresh:
/// `cargo test -p pu-core --lib -- --ignored write_admins_fixture`.
#[test]
#[ignore = "writes the shared admins fixture; run by hand to regenerate it"]
fn write_admins_fixture() {
    let entry = |what: &str, mesh: &Mesh, envelope: Envelope, admins: Option<Vec<String>>| {
        json!({
            "name": what,
            "root_cert_der_b64":
                base64::engine::general_purpose::STANDARD.encode(mesh.root.cert_der()),
            "mesh_id": mesh.root.mesh_id(),
            "device": device_of(mesh),
            "envelope": envelope,
            "admins": admins,
        })
    };
    let case = |what: &str, change: &Change, signer: usize, admins: Option<&[usize]>| {
        let mut mesh = Mesh::new();
        change(&mut mesh);
        let admins = admins.map(|admins| admins.iter().map(|&n| mesh.id(n)).collect());
        entry(what, &mesh, mesh.sign(signer), admins)
    };
    let stories = STORIES.iter().map(|(what, story)| {
        let mut mesh = Mesh::new();
        let steps = story(&mut mesh);
        let cert = &mesh.device;
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let member =
            crate::mesh::root::verify_member(mesh.root.cert_der(), cert, mesh.root.mesh_id(), now);
        json!({
            "name": what,
            "root_cert_der_b64":
                base64::engine::general_purpose::STANDARD.encode(mesh.root.cert_der()),
            "mesh_id": mesh.root.mesh_id(),
            "device_cert_der_b64": base64::engine::general_purpose::STANDARD.encode(cert),
            "now": member.map(|_| now).unwrap(),
            "steps": told(what, &mesh, steps),
        })
    });
    let nulls = REFUSED_NULLS.iter().map(|field| {
        let (mesh, envelope) = with_null(field);
        entry(&format!("{field} is null"), &mesh, envelope, None)
    });
    let gaps = REFUSED_GAPS.iter().map(|field| {
        let (mesh, envelope) = with_gap(field);
        entry(&format!("a removal with no {field}"), &mesh, envelope, None)
    });
    let accepted = ACCEPTED
        .iter()
        .map(|(what, change, signer, admins)| case(what, change, *signer, Some(admins)));
    let refused = REFUSED
        .iter()
        .map(|(what, change, signer)| case(what, change, *signer, None));
    let fixture = json!({
        "about": "Policies with admins another admin added, stopped or removed. Loaded by pu-core (crates/pu-core/src/mesh/admins_tests.rs) and the iPhone and iPad apps (MeshEnrollmentTests.swift). Each case is its own mesh, with test keys only. `stories` are policies one after another, the first held already: whether each is taken, and the admins and removed machines in force after it. `admins` lists the admins of a policy every machine accepts; null is one every machine refuses. `device` is the device each roster lists.",
        "stories": stories.collect::<Vec<_>>(),
        "policies": accepted.chain(refused).chain(nulls).chain(gaps).collect::<Vec<_>>(),
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/fixtures/mesh-admins/policies.json"
    );
    let mut text = serde_json::to_string_pretty(&fixture).unwrap();
    text.push('\n');
    std::fs::write(path, text).unwrap();
}

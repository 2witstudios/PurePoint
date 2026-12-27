use super::*;
use crate::audit::{AUDIT_KEEP, AUDIT_ROTATE_BYTES};
use crate::mesh::join::MeshJoinRequest;
use crate::mesh::policy::{Decision, authorize};

struct Computer {
    _home: tempfile::TempDir,
    store: MeshStore,
    key: std::sync::Arc<crate::identity::MemoryKey>,
    spki: Vec<u8>,
}

fn computer() -> Computer {
    let home = tempfile::TempDir::new().unwrap();
    let key = crate::identity::MemoryKey::generate();
    let spki = key.public_key_spki().to_vec();
    Computer {
        store: MeshStore::new(home.path()).with_key(key.clone()),
        _home: home,
        key,
        spki,
    }
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

impl Computer {
    /// The recovery key used here, `keep` and `drop` as given.
    fn recover_with(
        &self,
        paper: &str,
        keep: &[String],
        drop: &[String],
    ) -> Result<Envelope, MeshError> {
        let with_key = WithRecoveryKey {
            paper_key: paper,
            keep,
            drop,
        };
        self.store.recover(&with_key, now())
    }

    /// Every admin but `removing`, a rival set's too, and this one only when
    /// the other side removed it.
    fn other_admins(&self, removing: Option<&str>) -> Vec<String> {
        let mut admins = MeshAdmin::all(&self.store.policy().unwrap().unwrap());
        let rivals = self.store.rival_admins().unwrap().into_iter();
        let me = AdminKey::of(&self.spki).id;
        admins.retain(|a| a.member_id != me);
        admins.extend(rivals.filter(|a| a.rival_name.is_some() || a.member_id == me));
        admins.retain(|a| Some(a.member_id.as_str()) != removing);
        admins.into_iter().map(|a| a.member_id).collect()
    }

    /// The recovery key used here, every other admin staying one.
    fn recover(&self, paper: &str) -> Result<Envelope, MeshError> {
        self.recover_with(paper, &self.other_admins(None), &[])
    }

    /// `member` removed with the recovery key, every other admin staying one.
    fn revoke_with_key(&self, member: &str, paper: &str) -> Result<(Envelope, Revoked), MeshError> {
        let keep = self.other_admins(Some(member));
        let with_key = WithRecoveryKey {
            paper_key: paper,
            keep: &keep,
            drop: &[],
        };
        self.store.revoke(member, "lost", Some(&with_key), now())
    }

    fn request(&self, name: &str) -> SignedJoinRequest {
        MeshJoinRequest::new(MemberKind::Computer, name, &self.spki, now())
            .unwrap()
            .sign(|bytes| self.key.sign(bytes).map_err(|_| "sign"))
            .unwrap()
    }
}

/// An admin and a member joined offline (request, sign, bundle).
fn mesh() -> (Computer, Computer, String) {
    let admin = computer();
    let (summary, recovery) = admin.store.create("admin", Some("home"), now()).unwrap();
    assert!(summary.admin && summary.policy_version == 1);
    let member = computer();
    let (bundle, entry) = admin
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();
    assert_eq!(entry.name, "laptop");
    let joined = member
        .store
        .join(&bundle, &member.spki, None, now())
        .unwrap();
    assert_eq!(joined.mesh_id, summary.mesh_id);
    assert_eq!(joined.root_fingerprint, summary.root_fingerprint);
    assert!(!joined.admin);
    assert_eq!(joined.policy_version, 2);
    (admin, member, recovery)
}

#[test]
fn given_a_join_that_finishes_while_status_is_read_should_not_look_cancelled() {
    let admin = computer();
    let (summary, _) = admin.store.create("admin", Some("home"), now()).unwrap();
    let member = computer();
    let request = member.request("laptop");
    let code = crate::mesh::join_code::JoinCode {
        root_sha256: [7; 32],
        token: crate::mesh::invite::new_token(),
        expires_at: now() + 900,
        computer: summary.member_id.clone(),
        endpoints: vec!["192.168.1.20:47950".into()],
        hub: Vec::new(),
    };
    let joining = Joining::new(&code, request.clone(), now()).unwrap();
    member.store.joining_start(&joining).unwrap();
    let (bundle, _) = admin
        .store
        .approve_member(&request, Vec::new(), now())
        .unwrap();
    let membership = || member.store.summary(&member.spki);

    // The membership is read just before the join stores it.
    let (mesh, waiting) = member
        .store
        .membership_or_joining(|| {
            let before = membership()?;
            member.store.join(&bundle, &member.spki, None, now())?;
            Ok(before)
        })
        .unwrap();
    assert!(mesh.is_none());
    assert_eq!(waiting, Some(joining), "it still waits, as far as was read");

    let (mesh, waiting) = member.store.membership_or_joining(membership).unwrap();
    assert_eq!(mesh.unwrap().mesh_id, summary.mesh_id);
    assert_eq!(waiting, None);
}

#[test]
fn given_create_and_an_offline_join_should_pin_the_root_and_share_the_policy() {
    let (admin, member, _) = mesh();
    let policy = member.store.policy().unwrap().unwrap();
    assert_eq!(policy.members.len(), 2);
    // The name is in the signed policy, so every member shows it (Rev 2.4.2).
    assert_eq!(policy.name, "home");
    let summary = member.store.summary(&member.spki).unwrap().unwrap();
    assert_eq!(summary.name, "home");
    assert!(
        policy
            .members
            .iter()
            .any(|m| m.name == "laptop" && !m.admin)
    );
    // A computer belongs to one mesh.
    let other = computer();
    other.store.create("other", None, now()).unwrap();
    let (bundle, _) = other
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();
    assert!(
        member
            .store
            .join(&bundle, &member.spki, None, now())
            .is_err()
    );
    // A bundle for another key is refused.
    let stranger = computer();
    let (bundle, _) = admin
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();
    assert!(
        stranger
            .store
            .join(&bundle, &stranger.spki, None, now())
            .is_err()
    );
    // A member without the root cannot sign.
    assert!(
        member
            .store
            .approve_member(&stranger.request("x"), Vec::new(), now())
            .is_err()
    );
}

#[test]
fn given_policies_should_apply_newer_ones_and_refuse_a_rollback() {
    let (admin, member, _) = mesh();
    let v2 = admin.store.envelope().unwrap().unwrap();
    let grant = Grant {
        from: "*computers".into(),
        to: "*computers".into(),
        ops: vec!["spawn".into()],
        projects: None,
        expires_at: None,
    };
    let v3 = admin.store.grant(grant, now()).unwrap();
    assert_eq!(member.store.apply(&v3).unwrap().version, 3);
    assert!(member.store.apply(&v2).is_err(), "rollback refused");
    assert!(member.store.apply(&v3).is_err(), "same version refused");
    assert_eq!(member.store.policy().unwrap().unwrap().version, 3);
}

/// Rev 2.8.4 ruling 16: an ungrant re-signs the next version without the
/// matching grants and leaves the roster and revocations; nothing matching
/// answers the current policy, not re-signed.
#[test]
fn given_an_ungrant_should_re_sign_without_the_grants_or_answer_the_current_policy() {
    let (admin, member, _) = mesh();
    let member_id = member.store.own_member(now()).unwrap().unwrap().member_id;
    let admin_id = admin.store.own_member(now()).unwrap().unwrap().member_id;
    let scoped = |projects: &[&str]| Grant {
        from: member_id.clone(),
        to: admin_id.clone(),
        ops: vec!["spawn".into()],
        projects: Some(projects.iter().map(|p| (*p).into()).collect()),
        expires_at: None,
    };
    admin.store.grant(scoped(&["p1", "p2"]), now()).unwrap();
    let before = admin.store.policy().unwrap().unwrap();

    let p1 = vec!["p1".to_string()];
    let envelope = admin
        .store
        .ungrant(&member_id, &admin_id, None, Some(&p1), now())
        .unwrap();
    let after = member.store.apply(&envelope).unwrap();
    assert_eq!(after.version, before.version + 1);
    let policy = admin.store.policy().unwrap().unwrap();
    let defaults: Vec<Grant> = before
        .grants
        .iter()
        .filter(|g| g.from != member_id)
        .cloned()
        .collect();
    assert_eq!(
        policy.grants,
        [defaults.clone(), vec![scoped(&["p2"])]].concat()
    );
    assert_eq!(policy.members, before.members, "the roster is untouched");
    assert_eq!(policy.revoked, before.revoked);

    // No-op: the same envelope back, at the same version.
    let current = admin.store.envelope().unwrap().unwrap();
    let again = admin
        .store
        .ungrant(&member_id, &admin_id, None, Some(&p1), now())
        .unwrap();
    assert_eq!(again, current);
    assert_eq!(
        admin.store.policy().unwrap().unwrap().version,
        after.version
    );

    // `projects: []` touches only unscoped grants (ruling 18): the scoped
    // grant stays, so nothing changes.
    let unscoped_only = admin
        .store
        .ungrant(&member_id, &admin_id, None, Some(&[]), now())
        .unwrap();
    assert_eq!(unscoped_only, current);

    // The last project's scoping removes the grant.
    let p2 = vec!["p2".to_string()];
    admin
        .store
        .ungrant(&member_id, &admin_id, None, Some(&p2), now())
        .unwrap();
    assert_eq!(admin.store.policy().unwrap().unwrap().grants, defaults);

    // An empty op list names nothing, and only an admin re-signs.
    assert!(
        admin
            .store
            .ungrant(&member_id, &admin_id, Some(&[]), None, now())
            .is_err()
    );
    assert!(
        member
            .store
            .ungrant(&member_id, &admin_id, None, None, now())
            .is_err()
    );
}

/// Rev 2.8.4 ruling 19: `exact` removes one grant equal to it, even when
/// another is the same; none equal signs nothing.
#[test]
fn given_an_exact_ungrant_should_remove_one_equal_grant() {
    let (admin, member, _) = mesh();
    let member_id = member.store.own_member(now()).unwrap().unwrap().member_id;
    let admin_id = admin.store.own_member(now()).unwrap().unwrap().member_id;
    let grant = Grant {
        from: member_id.clone(),
        to: admin_id,
        ops: vec!["spawn".into()],
        projects: None,
        expires_at: Some(4_102_444_800),
    };
    admin.store.grant(grant.clone(), now()).unwrap();
    admin.store.grant(grant.clone(), now()).unwrap();
    let theirs = |store: &MeshStore| {
        store
            .policy()
            .unwrap()
            .unwrap()
            .grants
            .into_iter()
            .filter(|g| g.from == member_id)
            .count()
    };

    assert!(admin.store.ungrant_exact(&grant, now()).unwrap().is_some());
    assert_eq!(theirs(&admin.store), 1);
    let version = admin.store.policy().unwrap().unwrap().version;
    let other_expiry = Grant {
        expires_at: None,
        ..grant.clone()
    };
    assert!(
        admin
            .store
            .ungrant_exact(&other_expiry, now())
            .unwrap()
            .is_none()
    );
    assert_eq!(admin.store.policy().unwrap().unwrap().version, version);
    assert!(admin.store.ungrant_exact(&grant, now()).unwrap().is_some());
    assert!(admin.store.ungrant_exact(&grant, now()).unwrap().is_none());
    assert_eq!(theirs(&admin.store), 0);
}

#[test]
fn given_a_revocation_should_report_it_once_and_deny_the_member() {
    let (admin, member, _) = mesh();
    let me = member.store.own_member(now()).unwrap().unwrap();
    let (envelope, revoked) = admin
        .store
        .revoke(&me.member_id, "lost", None, now())
        .unwrap();
    let applied = member.store.apply(&envelope).unwrap();
    assert_eq!(applied.newly_revoked, vec![revoked]);
    let policy = admin.store.policy().unwrap().unwrap();
    let admin_id = admin.store.own_member(now()).unwrap().unwrap().member_id;
    assert_eq!(
        authorize(
            &policy,
            &LocalRestrictions::default(),
            &me,
            &admin_id,
            "status",
            crate::mesh::policy::ProjectScope::None,
            now()
        ),
        Decision::Revoked
    );
    // Rejoining with the revoked key is refused.
    assert!(
        admin
            .store
            .approve_member(&member.request("laptop"), Vec::new(), now())
            .is_err()
    );
}

/// MESH-ISSUE.23: the paper key makes a member an admin in a new admin
/// epoch, which every member applies; the recovery key is never stored.
#[test]
fn given_the_paper_key_should_make_a_member_an_admin_in_a_new_epoch() {
    let (admin, member, paper) = mesh();
    assert!(member.store.root().unwrap().is_none());
    // A member that isn't an admin signs nothing.
    let error = member.store.set_hub(None, Vec::new(), now()).unwrap_err();
    assert!(error.to_string().contains("not a mesh admin"), "{error}");
    let envelope = member.recover(&paper).unwrap();
    assert!(member.store.root().unwrap().is_some());
    let me = member.store.own_member(now()).unwrap().unwrap().member_id;
    let policy = member.store.policy().unwrap().unwrap();
    assert!(policy.member(&me).unwrap().admin);
    assert_eq!(policy.admin_epoch, 2);
    admin.store.apply(&envelope).unwrap();
    // Both admins sign now: the other's next policy is applied here.
    let next = admin.store.set_hub(None, Vec::new(), now()).unwrap();
    member.store.apply(&next).unwrap();
    assert!(member.store.summary(&member.spki).unwrap().unwrap().admin);
    // A paper key for another mesh is refused.
    let (_, _, other) = mesh();
    assert!(member.recover(&other).is_err());
}

#[test]
fn given_leave_should_keep_a_root_holder_until_told_and_then_forget_everything() {
    let (admin, member, _) = mesh();
    member.store.leave(false, now()).unwrap();
    assert!(member.store.pinned_root().unwrap().is_none());
    assert!(member.store.policy().unwrap().is_none());
    assert!(admin.store.leave(false, now()).is_err());
    admin.store.leave(true, now()).unwrap();
    assert!(admin.store.root().unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn given_mesh_state_should_be_private() {
    use std::os::unix::fs::PermissionsExt;
    let (admin, _, recovery) = mesh();
    let dir = &admin.store.dir;
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let key = std::fs::metadata(dir.join("root.key")).unwrap();
    assert_eq!(key.permissions().mode() & 0o777, 0o600);
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert!(
        !audit.contains(&recovery) && !audit.contains("BEGIN"),
        "{audit}"
    );
}

#[test]
fn given_a_concurrent_revoke_and_sign_should_keep_both() {
    for _ in 0..8 {
        let (admin, member, _) = mesh();
        let me = member.store.own_member(now()).unwrap().unwrap().member_id;
        let joiner = computer();
        let request = joiner.request("studio");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                admin.store.revoke(&me, "lost", None, now()).unwrap();
            });
            scope.spawn(|| {
                barrier.wait();
                admin
                    .store
                    .approve_member(&request, Vec::new(), now())
                    .unwrap();
            });
        });
        let policy = admin.store.policy().unwrap().unwrap();
        assert_eq!(policy.version, 4, "each edit signed its own version");
        assert!(policy.revoked.iter().any(|r| r.id.as_deref() == Some(&me)));
        assert!(policy.members.iter().any(|m| m.name == "studio"));
    }
}

/// MESH-ISSUE.23: revoking an admin takes the paper key and a new admin
/// epoch; the removed admin's root key then signs nothing anyone accepts,
/// and the mesh always keeps an admin.
#[test]
fn given_an_admin_should_revoke_it_only_with_the_paper_key() {
    let (admin, member, paper) = mesh();
    let admin_id = admin.store.own_member(now()).unwrap().unwrap().member_id;
    member.recover(&paper).unwrap();
    admin
        .store
        .apply(&member.store.envelope().unwrap().unwrap())
        .unwrap();
    let error = member
        .store
        .revoke(&admin_id, "lost", None, now())
        .unwrap_err();
    assert!(matches!(error, MeshError::RecoveryKeyNeeded(_)), "{error}");
    let (envelope, _) = member.revoke_with_key(&admin_id, &paper).unwrap();
    let policy = member.store.policy().unwrap().unwrap();
    assert_eq!(policy.admin_epoch, 3);
    assert!(policy.member(&admin_id).is_none());

    // The removed admin still holds the root key, and its own policy at a
    // far higher version under the old admin set is refused where the new
    // set is in force.
    let mut forged = admin.store.policy().unwrap().unwrap().next(now());
    forged.version = 1_000;
    let forged = forged
        .sign(admin.key.as_ref(), &admin.store.admins().unwrap())
        .unwrap();
    let error = member.store.apply(&forged).unwrap_err();
    assert!(error.to_string().contains("rollback"), "{error}");
    // The old admin applies the new epoch over its higher version.
    admin.store.apply(&envelope).unwrap();

    // The last admin cannot be removed.
    let me = member.store.own_member(now()).unwrap().unwrap().member_id;
    let error = member.revoke_with_key(&me, &paper).unwrap_err();
    assert!(error.to_string().contains("only admin"), "{error}");
}

/// MESH-ISSUE.23 review 1: an admin that signs a policy at the largest
/// version JCS allows can't outlive its revocation. Nowhere applies it over
/// a lower version (the step cap), and even where it is held the paper-key
/// revoke of its signer starts the new epoch at version 1, so it signs.
#[test]
fn given_a_policy_at_the_largest_version_should_still_let_the_paper_key_revoke_its_signer() {
    let (admin, rogue, paper) = mesh();
    rogue.recover(&paper).unwrap();
    admin
        .store
        .apply(&rogue.store.envelope().unwrap().unwrap())
        .unwrap();
    let rogue_id = rogue.store.own_member(now()).unwrap().unwrap().member_id;
    let mut exhausted = rogue.store.policy().unwrap().unwrap().next(now());
    exhausted.version = crate::mesh::jcs::MAX_SAFE_INTEGER;
    let exhausted = rogue.store.sign(&exhausted).unwrap();
    let error = admin.store.apply(&exhausted).unwrap_err();
    assert!(error.to_string().contains("too far"), "{error}");

    // Held anyway (a computer whose first policy it was).
    admin.store.write_envelope(&exhausted).unwrap();
    let (envelope, _) = admin.revoke_with_key(&rogue_id, &paper).unwrap();
    let policy = envelope
        .verify(
            &admin.store.pinned_root().unwrap().unwrap(),
            &policy_mesh(&envelope),
        )
        .unwrap();
    assert_eq!(
        policy.rank(),
        crate::mesh::policy::Rank {
            admin_epoch: 3,
            version: 1
        }
    );
    assert!(policy.member(&rogue_id).is_none());
    rogue.store.apply(&envelope).unwrap();
}

fn policy_mesh(envelope: &crate::mesh::policy::Envelope) -> String {
    envelope.policy["mesh_id"].as_str().unwrap().to_string()
}

#[test]
fn given_names_should_be_unique_and_refuse_an_ambiguous_revoke() {
    let (admin, member, _) = mesh();
    // A second computer cannot join under a name already on the roster.
    let rogue = computer();
    let error = admin
        .store
        .approve_member(&rogue.request("laptop"), Vec::new(), now())
        .unwrap_err();
    assert!(error.to_string().contains("taken"), "{error}");
    // The same member signing again keeps its name.
    admin
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();

    // A roster that already has two members with one name (signed before
    // names were unique) refuses a revoke by that name and lists the IDs.
    let mut policy = admin.store.policy().unwrap().unwrap().next(now());
    let mut twin = policy.members[1].clone();
    twin.id = "c-twin".into();
    policy.members.push(twin);
    admin.store.publish(policy, now()).unwrap();
    let error = admin
        .store
        .revoke("laptop", "lost", None, now())
        .unwrap_err();
    let me = member.store.own_member(now()).unwrap().unwrap().member_id;
    assert!(
        error.to_string().contains(&me) && error.to_string().contains("c-twin"),
        "{error}"
    );
    admin.store.revoke(&me, "lost", None, now()).unwrap();
}

#[test]
fn given_a_create_or_join_that_stopped_part_way_should_run_again() {
    let admin = computer();
    // A create that stopped before the membership marker landed: staged
    // files and a stray root key, but no root.pem.
    let staging = admin.store.dir.join("staging");
    create_private_dir(&staging).unwrap();
    write_private_file(&staging.join("policy.json"), b"{}").unwrap();
    write_private_file(&admin.store.dir.join("root.key"), b"stale").unwrap();
    assert!(admin.store.pinned_root().unwrap().is_none());
    let (summary, recovery) = admin.store.create("admin", None, now()).unwrap();
    assert_eq!(summary.name, "admin", "named after the computer");
    assert!(!staging.exists());
    // Its reply lost: create again makes the untouched mesh again, with a
    // new paper key (the recovery key was never stored).
    let (again, recovery_again) = admin.store.create("admin", None, now()).unwrap();
    assert_ne!(again.mesh_id, summary.mesh_id);
    assert_ne!(recovery_again, recovery);
    assert!(admin.recover(&recovery_again).is_ok());

    // A join that stopped part-way left no marker, so it can run again.
    let member = computer();
    let (bundle, _) = admin
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();
    create_private_dir(&member.store.dir).unwrap();
    write_private_file(&member.store.dir.join("member.pem"), b"half").unwrap();
    write_private_file(&member.store.dir.join("root.key"), b"stray").unwrap();
    let joined = member
        .store
        .join(&bundle, &member.spki, None, now())
        .unwrap();
    assert!(!joined.admin, "a stray root key is removed");
    // Once the mesh changed, create refuses instead of resuming.
    assert!(admin.store.create("admin", None, now()).is_err());
}

#[test]
fn given_a_full_audit_log_should_rotate_keeping_three_private_files() {
    let home = tempfile::TempDir::new().unwrap();
    let store = MeshStore::new(home.path());
    let dir = mesh_dir(home.path());
    store.audit(1, "first");
    let big = vec![b'x'; AUDIT_ROTATE_BYTES as usize];
    for round in 0..5 {
        std::fs::write(dir.join("audit.log"), &big).unwrap();
        store.audit(2 + round, &format!("after rotation {round}"));
    }

    let current = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert_eq!(current, "6 after rotation 4\n");
    for n in 1..=AUDIT_KEEP {
        let rotated = dir.join(format!("audit.log.{n}"));
        assert!(rotated.exists(), "{}", rotated.display());
    }
    assert!(!dir.join(format!("audit.log.{}", AUDIT_KEEP + 1)).exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("audit.log"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn given_an_unwritable_audit_log_should_drop_the_line_without_failing() {
    let home = tempfile::TempDir::new().unwrap();
    let store = MeshStore::new(home.path());
    // A directory where the log should be: every write fails.
    std::fs::create_dir_all(mesh_dir(home.path()).join("audit.log")).unwrap();
    store.audit(1, "dropped");
}

#[test]
fn given_peer_addresses_should_keep_them_in_order_once_and_forget_them_on_remove() {
    let home = tempfile::TempDir::new().unwrap();
    let store = MeshStore::new(home.path());

    store.add_peer("m-a", "192.168.1.20").unwrap();
    store.add_peer("m-a", "100.94.14.74:4000").unwrap();
    store.add_peer("m-a", "192.168.1.20:47950").unwrap();
    let peers = store.add_peer("m-b", "[fd7a:115c:a1e0::1]:5").unwrap();

    assert_eq!(
        peers,
        vec![
            PeerHint {
                member_id: "m-a".into(),
                addresses: vec!["192.168.1.20:47950".into(), "100.94.14.74:4000".into()],
            },
            PeerHint {
                member_id: "m-b".into(),
                addresses: vec!["[fd7a:115c:a1e0::1]:5".into()],
            },
        ]
    );
    assert_eq!(store.remove_peer("m-a").unwrap().len(), 1);
    assert_eq!(store.peers().unwrap()[0].member_id, "m-b");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = mesh_dir(home.path()).join("peers.json");
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn given_an_address_outside_the_lanp_rule_should_refuse_it() {
    for bad in [
        "8.8.8.8",
        "169.254.1.2",
        "0.0.0.0",
        "example.com",
        "192.168.1.2:0",
        "192.168.1.2:99999",
        "[fe80::1]:47950",
    ] {
        let error = peer_address(bad).unwrap_err();
        assert!(matches!(error, MeshError::Peer(_)), "{bad}: {error}");
    }
    assert_eq!(peer_address("127.0.0.1").unwrap(), "127.0.0.1:47950");
    assert_eq!(peer_address("fd00::2").unwrap(), "[fd00::2]:47950");
}

/// An admin's offline approval of `member`, and the admin's member id.
fn approved(member: &Computer) -> (JoinBundle, String) {
    let admin = computer();
    let (summary, _) = admin.store.create("admin", Some("home"), now()).unwrap();
    let (bundle, _) = admin
        .store
        .approve_member(&member.request("laptop"), Vec::new(), now())
        .unwrap();
    (bundle, summary.member_id)
}

/// The machine that made the code is kept, at the addresses this one
/// reached it at, with the membership: a reader that sees the mesh sees
/// them too.
#[test]
fn given_a_join_should_keep_the_inviters_addresses_with_the_membership() {
    let member = computer();
    let (bundle, via) = approved(&member);
    let endpoints = vec!["127.0.0.1:4000".to_string(), "not an address".to_string()];

    member
        .store
        .join(&bundle, &member.spki, Some((&via, &endpoints)), now())
        .unwrap();

    assert_eq!(
        member.store.peers().unwrap(),
        vec![PeerHint {
            member_id: via,
            addresses: vec!["127.0.0.1:4000".into()],
        }]
    );
}

/// An inviter the signed policy doesn't list is no member to dial.
#[test]
fn given_a_join_from_an_inviter_the_policy_does_not_list_should_keep_no_address() {
    let member = computer();
    let (bundle, _) = approved(&member);
    let endpoints = vec!["127.0.0.1:4000".to_string()];

    member
        .store
        .join(
            &bundle,
            &member.spki,
            Some(("m-aaaaaaaaaaaaaaaa", &endpoints)),
            now(),
        )
        .unwrap();

    assert!(member.store.peers().unwrap().is_empty());
}

/// The address goes in first: when it can't be kept, no membership is,
/// so no machine is ever a member that can reach nobody.
#[test]
fn given_the_inviters_address_cannot_be_kept_should_take_no_membership() {
    let member = computer();
    let (bundle, via) = approved(&member);
    let endpoints = vec!["127.0.0.1:4000".to_string()];
    // A directory where the addresses go: writing them fails.
    std::fs::create_dir_all(member.store.path("peers.json")).unwrap();

    let refused = member
        .store
        .join(&bundle, &member.spki, Some((&via, &endpoints)), now());

    assert!(refused.is_err());
    assert!(member.store.summary(&member.spki).unwrap().is_none());
    assert!(member.store.policy().unwrap().is_none());
}

#[test]
fn given_leave_should_forget_the_peer_addresses() {
    let me = computer();
    me.store.create("me", None, now()).unwrap();
    me.store.add_peer("m-x", "10.0.0.2").unwrap();

    me.store.leave(true, now()).unwrap();

    assert!(me.store.peers().unwrap().is_empty());
}

/// A3: an `audit.log` an older version left at 0644 is 0600 after the next
/// audit line.
#[cfg(unix)]
#[test]
fn given_an_existing_readable_audit_log_should_make_it_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().unwrap();
    let store = MeshStore::new(home.path());
    let path = mesh_dir(home.path()).join("audit.log");
    crate::private_fs::create_private_dir(&mesh_dir(home.path())).unwrap();
    std::fs::write(&path, "1 old line\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    store.audit(2, "new line");

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "1 old line\n2 new line\n"
    );
}

/// Review #5 on #545: the directory checks of MESH-ISSUE.46 on Windows,
/// where private is a protected owner-only DACL, read back as SDDL.
#[cfg(windows)]
mod windows_dacl {
    use super::*;
    use crate::win_security::{check_private, dacl_sddl, loosen_for_test};

    pub(super) fn assert_private(dir: &std::path::Path, when: &str) {
        let sddl = dacl_sddl(dir).unwrap();
        assert!(sddl.starts_with("D:P"), "{when}: not protected: {sddl}");
        assert!(!sddl.contains(";;;WD)"), "{when}: Everyone: {sddl}");
        check_private(dir).unwrap_or_else(|e| panic!("{when}: {e}: {sddl}"));
    }

    pub(super) fn assert_loose(dir: &std::path::Path, when: &str) {
        let sddl = dacl_sddl(dir).unwrap();
        assert!(sddl.contains(";;;WD)"), "{when}: {sddl}");
    }

    #[test]
    fn given_an_audit_line_should_make_only_a_missing_directory_private() {
        let home = tempfile::tempdir().unwrap();
        let store = MeshStore::new(home.path());
        let dir = mesh_dir(home.path());

        store.audit(1, "first");
        assert_private(&dir, "a missing directory is created private");
        loosen_for_test(&dir).unwrap();
        store.audit(2, "second");
        assert_loose(&dir, "an existing one is left as it is");
        assert_eq!(
            std::fs::read_to_string(dir.join("audit.log")).unwrap(),
            "1 first\n2 second\n"
        );
    }

    #[test]
    fn given_a_loose_mesh_directory_should_be_private_after_start_create_and_join() {
        let admin = computer();
        let member = computer();
        for computer in [&admin, &member] {
            std::fs::create_dir_all(computer.store.dir()).unwrap();
            loosen_for_test(computer.store.dir()).unwrap();
            assert_loose(computer.store.dir(), "loosened");
        }
        admin.store.secure_dir().unwrap();
        assert_private(admin.store.dir(), "at start");

        loosen_for_test(admin.store.dir()).unwrap();
        admin.store.create("admin", Some("home"), now()).unwrap();
        assert_private(admin.store.dir(), "after create");

        let (bundle, _) = admin
            .store
            .approve_member(&member.request("member"), Vec::new(), now())
            .unwrap();
        member
            .store
            .join(&bundle, &member.spki, None, now())
            .unwrap();
        assert_private(member.store.dir(), "after join");
    }

    /// Code review 6: the root key is sealed machine-scoped (DPAPI blob
    /// flag `CRYPTPROTECT_LOCAL_MACHINE`, which an S4U boot task can open)
    /// in a file only the user and SYSTEM can open, and still issues.
    #[test]
    fn given_a_created_mesh_should_seal_the_root_key_machine_scoped_in_a_private_file() {
        let admin = computer();
        let member = computer();
        admin.store.create("admin", Some("home"), now()).unwrap();
        let key = admin.store.dir().join("root.key");
        assert_private(&key, "root.key");
        let sealed = std::fs::read(&key).unwrap();
        // dwVersion, guidProvider, dwMasterKeyVersion, guidMasterKey, dwFlags.
        let flags = u32::from_le_bytes(sealed[40..44].try_into().unwrap());
        assert_ne!(flags & 0x4, 0, "not machine-scoped: flags {flags:#x}");
        admin
            .store
            .approve_member(&member.request("member"), Vec::new(), now())
            .unwrap();
    }

    /// Delta review N2: a root key sealed for the user (before the machine
    /// seal) is sealed for the machine the first time it opens.
    #[test]
    fn given_a_root_key_sealed_for_the_user_should_seal_it_for_the_machine_on_read() {
        let admin = computer();
        admin.store.create("admin", Some("home"), now()).unwrap();
        let path = admin.store.dir().join("root.key");
        let pkcs8 = crate::mesh::store::unseal(&std::fs::read(&path).unwrap()).unwrap();
        let for_user = crate::mesh::store::dpapi::protect_for_user(&pkcs8).unwrap();
        assert!(!crate::mesh::store::machine_sealed(&for_user));
        std::fs::write(&path, &for_user).unwrap();

        assert!(admin.store.root().unwrap().is_some());
        let resealed = std::fs::read(&path).unwrap();
        assert!(
            crate::mesh::store::machine_sealed(&resealed),
            "not sealed for the machine"
        );
        assert_eq!(crate::mesh::store::unseal(&resealed).unwrap(), pkcs8);
        assert_private(&path, "root.key");
    }
}

/// MESH-ISSUE.46: every peer request writes an audit line, so a line never
/// re-applies the directory's permissions (on Windows a protected DACL,
/// which Windows carries down the whole mesh tree each time); a missing
/// directory is still created private.
#[cfg(unix)]
#[test]
fn given_an_audit_line_should_make_only_a_missing_directory_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().unwrap();
    let store = MeshStore::new(home.path());
    let dir = mesh_dir(home.path());

    store.audit(1, "first");
    let created = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
    store.audit(2, "second");
    let kept = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;

    assert_eq!(created, 0o700, "a missing directory is created private");
    assert_eq!(kept, 0o750, "an existing one is left as it is");
    assert_eq!(
        std::fs::read_to_string(dir.join("audit.log")).unwrap(),
        "1 first\n2 second\n"
    );
}

/// MESH-ISSUE.46: a mesh directory left loose (an older build, a restore,
/// tampering) is private again at the next start, and after create or join;
/// a computer with no mesh gets no directory.
#[cfg(unix)]
#[test]
fn given_a_loose_mesh_directory_should_be_private_after_start_create_and_join() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |dir: &std::path::Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    let loosen = |dir: &std::path::Path| {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap()
    };

    let empty = tempfile::TempDir::new().unwrap();
    MeshStore::new(empty.path()).secure_dir().unwrap();
    assert!(!mesh_dir(empty.path()).exists(), "no mesh, no directory");

    let admin = computer();
    let member = computer();
    for computer in [&admin, &member] {
        std::fs::create_dir_all(computer.store.dir()).unwrap();
        loosen(computer.store.dir());
    }
    admin.store.secure_dir().unwrap();
    assert_eq!(mode(admin.store.dir()), 0o700, "at start");

    loosen(admin.store.dir());
    admin.store.create("admin", Some("home"), now()).unwrap();
    assert_eq!(mode(admin.store.dir()), 0o700, "after create");

    let (bundle, _) = admin
        .store
        .approve_member(&member.request("member"), Vec::new(), now())
        .unwrap();
    member
        .store
        .join(&bundle, &member.spki, None, now())
        .unwrap();
    assert_eq!(mode(member.store.dir()), 0o700, "after join");
}

/// MESH-ISSUE.29: a peer request's reads of the policy, this computer's
/// certificate and the local denies are stats only while the files are
/// unchanged; a file changed outside the store, a removed one, and one the
/// store writes are all read again.
#[test]
fn given_unchanged_files_should_stat_them_and_read_nothing() {
    let (admin, _member, _) = mesh();
    let store = &admin.store;
    let read_all = || {
        (
            store.policy().unwrap().unwrap(),
            store.own_member(now()).unwrap().unwrap(),
            store.local().unwrap(),
        )
    };
    let first = read_all();
    let reads = store.reads();

    let again = read_all();
    assert_eq!(store.reads(), reads, "a cache hit reads no file");
    assert_eq!(again, first);

    // Changed outside the store: read again.
    let local = mesh_dir(admin._home.path()).join("local.json");
    crate::private_fs::write_private_file(&local, br#"{"deny":[{"ops":["spawn"]}]}"#).unwrap();
    assert_eq!(store.local().unwrap().deny.len(), 1);
    assert!(store.reads() > reads);
    std::fs::remove_file(&local).unwrap();
    assert!(store.local().unwrap().deny.is_empty());

    // Written by the store: the next read sees the new policy.
    let version = store.policy().unwrap().unwrap().version;
    store
        .grant(
            crate::mesh::policy::Grant {
                from: crate::mesh::policy::ALL_COMPUTERS.into(),
                to: crate::mesh::policy::ALL_COMPUTERS.into(),
                ops: vec!["status".into()],
                projects: None,
                expires_at: None,
            },
            now(),
        )
        .unwrap();
    assert_eq!(store.policy().unwrap().unwrap().version, version + 1);
}

#[test]
fn given_a_computer_named_local_should_refuse_to_create_a_mesh() {
    // `local:<id>` always means this computer (C28, Rev 2.6 ruling 2).
    let admin = computer();
    let error = admin
        .store
        .create("local", Some("home"), now())
        .unwrap_err();
    assert!(error.to_string().contains("reserved"), "{error}");
    assert!(
        admin.store.pinned_root().unwrap().is_none(),
        "nothing written"
    );
}

/// C33 (Rev 2.7): an admin names the hub by name or ID with addresses,
/// signed and applied; a member applies it; off clears both; bad input is
/// refused and nothing is signed.
#[test]
fn given_hub_set_should_sign_the_hub_and_its_addresses() {
    let (admin, member, _) = mesh();
    let laptop = member
        .store
        .summary(&member.spki)
        .unwrap()
        .unwrap()
        .member_id;
    let envelope = admin
        .store
        .set_hub(Some("laptop"), vec!["hub.example.net:47950".into()], now())
        .unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert_eq!(policy.hub.as_deref(), Some(laptop.as_str()));
    assert_eq!(policy.hub_addresses, ["hub.example.net:47950"]);
    member.store.apply(&envelope).unwrap();
    assert_eq!(member.store.policy().unwrap().unwrap().hub, policy.hub);

    let version = policy.version;
    for (who, addresses) in [
        (Some("nobody"), vec!["h:1".to_string()]),
        (Some("laptop"), vec![]),
        (Some("laptop"), vec!["no-port".to_string()]),
        (Some("laptop"), vec!["h:0".to_string()]),
        (Some("laptop"), vec!["https://h:1".to_string()]),
        (Some("laptop"), (0..9).map(|i| format!("h{i}:1")).collect()),
    ] {
        assert!(
            admin.store.set_hub(who, addresses.clone(), now()).is_err(),
            "{who:?} {addresses:?}"
        );
    }
    assert_eq!(
        admin.store.policy().unwrap().unwrap().version,
        version,
        "nothing signed"
    );
    assert!(
        member.store.set_hub(None, vec![], now()).is_err(),
        "only an admin signs"
    );

    admin
        .store
        .set_hub(None, vec!["ignored:1".into()], now())
        .unwrap();
    let off = admin.store.policy().unwrap().unwrap();
    assert_eq!((off.hub, off.hub_addresses), (None, Vec::<String>::new()));
}

/// MESH-ISSUE.46: a batch of audit lines lands in order with one open.
#[test]
fn given_a_batch_of_audit_lines_should_append_them_in_order() {
    let home = tempfile::TempDir::new().unwrap();
    let store = MeshStore::new(home.path());
    store.audit(1, "first");

    store
        .audit_log()
        .append(&[(2, "second".into()), (3, "third".into())]);
    store.audit_log().append(&[]);

    assert_eq!(
        std::fs::read_to_string(mesh_dir(home.path()).join("audit.log")).unwrap(),
        "1 first\n2 second\n3 third\n"
    );
}

impl Computer {
    /// A device's join request, signed by this key.
    fn device_request(&self, name: &str) -> SignedJoinRequest {
        MeshJoinRequest::new(MemberKind::Device, name, &self.spki, now())
            .unwrap()
            .sign(|bytes| self.key.sign(bytes).map_err(|_| "sign"))
            .unwrap()
    }
}

fn pending_for(request: &SignedJoinRequest, via: &str, at: i64) -> PendingJoin {
    PendingJoin::new(serde_json::to_string(request).unwrap(), request, via, at)
}

/// C46: a computer holds at most 16 open joins for a day each; the same
/// request again is no change, another one for the member is refused, and
/// the first decision wins.
#[test]
fn given_pending_joins_should_hold_sixteen_for_a_day_and_take_the_first_decision() {
    let (_admin, member, _) = mesh();
    let store = &member.store;
    let t = now();
    let phone = computer().device_request("phone");
    let entry = pending_for(&phone, "m-holder", t);
    assert_eq!(store.pending_add(&entry, t).unwrap(), Ok(entry.clone()));
    assert_eq!(
        store.pending_add(&entry, t).unwrap(),
        Ok(entry.clone()),
        "the same again"
    );
    let mut other = entry.clone();
    other.request_json = serde_json::to_string(&computer().device_request("phone")).unwrap();
    assert_eq!(
        store.pending_add(&other, t).unwrap(),
        Err(PendingRefusal::Different)
    );
    for n in 1..PENDING_MAX {
        let device = computer().device_request(&format!("phone{n}"));
        assert_eq!(
            store
                .pending_add(&pending_for(&device, "m-holder", t), t)
                .unwrap()
                .map(|_| ()),
            Ok(())
        );
    }
    let extra = computer().device_request("extra");
    assert_eq!(
        store
            .pending_add(&pending_for(&extra, "m-holder", t), t)
            .unwrap(),
        Err(PendingRefusal::Full)
    );
    assert_eq!(store.pending_open(t).unwrap().len(), PENDING_MAX);

    // The first decision wins; a decided entry no longer counts as open.
    let id = &entry.member_id;
    assert!(
        store
            .pending_decide(id, PendingOutcome::Refused, t)
            .unwrap()
    );
    assert!(
        !store
            .pending_decide(id, PendingOutcome::Refused, t)
            .unwrap()
    );
    assert_eq!(
        store.pending_get(id, t).unwrap().unwrap().outcome,
        Some(PendingOutcome::Refused)
    );
    assert_eq!(store.pending_open(t).unwrap().len(), PENDING_MAX - 1);
    assert_eq!(
        store
            .pending_add(&pending_for(&extra, "m-holder", t), t)
            .unwrap()
            .map(|_| ()),
        Ok(())
    );

    // Expired after a day, and swept.
    let later = t + PENDING_TTL;
    assert!(store.pending_get(id, later).unwrap().is_none());
    assert!(store.pending_open(later).unwrap().is_empty());
    store.pending_sweep(later).unwrap();
    assert_eq!(
        std::fs::read_dir(store.dir().join("pending"))
            .unwrap()
            .count(),
        0
    );
}

#[cfg(unix)]
#[test]
fn given_a_pending_join_should_be_private_and_go_with_leave() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_admin, member, _) = mesh();
    let store = &member.store;
    let phone = computer().device_request("phone");
    let entry = pending_for(&phone, "m-holder", now());
    store.pending_add(&entry, now()).unwrap().unwrap();
    let dir = store.dir().join("pending");
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let file = dir.join(format!("{}.json", entry.member_id));
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    store.leave(false, now()).unwrap();
    assert!(!dir.exists());
}

/// C46: an approval signs the device's certificate and its preset's grants
/// in one version; only a device, and only grants from it.
#[test]
fn given_a_device_approval_should_sign_it_with_its_grants_in_one_version() {
    let (admin, member, _) = mesh();
    let device = computer();
    let request = device.device_request("phone");
    let id = request.request.member_id.clone();
    let grant = |from: &str| Grant {
        from: from.into(),
        to: "*computers".into(),
        ops: vec!["status".into()],
        projects: None,
        expires_at: None,
    };
    let before = admin.store.policy().unwrap().unwrap().version;
    // Approved hours after it was asked (a join waits up to a day): only
    // the proof is checked again, not the ±10 minutes.
    let (bundle, entry) = admin
        .store
        .approve_member(&request, vec![grant(&id)], now() + 6 * 3600)
        .unwrap();
    assert_eq!(entry.kind, MemberKind::Device);
    let policy = admin.store.policy().unwrap().unwrap();
    assert_eq!(policy.version, before + 1);
    assert!(policy.members.iter().any(|m| m.id == id));
    assert!(policy.grants.contains(&grant(&id)));
    assert_eq!(
        member.store.apply(&bundle.policy_envelope).unwrap().version,
        before + 1
    );

    let machine = computer().request("mini");
    // Longer than a join may wait, or from a clock well ahead: refused.
    for wrong in [now() + PENDING_TTL + 11 * 60, now() - 11 * 60] {
        assert!(admin.store.approve_member(&machine, vec![], wrong).is_err());
    }
    admin.store.approve_member(&machine, vec![], now()).unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert!(
        policy.member(&machine.request.member_id).is_some(),
        "a machine too (V8)"
    );
    assert!(
        admin
            .store
            .approve_member(
                &computer().device_request("tablet"),
                vec![grant("m-other")],
                now()
            )
            .is_err()
    );
    assert!(
        member
            .store
            .approve_member(&computer().device_request("pad"), vec![], now())
            .is_err()
    );
}

/// Access goes by ID, so a name in the policy would allow nothing.
#[test]
fn given_a_machines_name_to_reach_should_approve_the_device_for_that_machine() {
    let (admin, _, _) = mesh();
    let policy = || admin.store.policy().unwrap().unwrap();
    let machine = policy().members[1].clone();
    let request = computer().device_request("phone");
    let id = request.request.member_id.clone();
    let grant = |to: &str| Grant {
        from: id.clone(),
        to: to.into(),
        ops: vec!["status".into()],
        projects: None,
        expires_at: None,
    };

    let nobody = vec![grant("nobody")];
    assert!(admin.store.approve_member(&request, nobody, now()).is_err());
    assert!(policy().member(&id).is_none(), "nothing was signed");

    let named = vec![grant(&machine.name)];
    admin.store.approve_member(&request, named, now()).unwrap();
    assert!(policy().grants.contains(&grant(&machine.id)));
}

/// Ruling 34 (outcome B2): approving a device with a Secure Enclave key
/// beside its TLS key signs a certificate for the TLS key that carries the
/// Secure Enclave key, and the roster names it by the Secure Enclave key.
#[test]
fn given_a_b2_device_approval_should_carry_its_secure_enclave_key() {
    let (admin, _, _) = mesh();
    let tls = computer();
    let se = computer();
    let request = MeshJoinRequest::new(MemberKind::Device, "phone", &tls.spki, now())
        .unwrap()
        .with_secure_enclave(&se.spki)
        .sign_b2(
            |bytes| tls.key.sign(bytes).map_err(|_| "sign"),
            |bytes| se.key.sign(bytes).map_err(|_| "sign"),
        )
        .unwrap();

    let (bundle, entry) = admin.store.approve_member(&request, vec![], now()).unwrap();

    let se_id = crate::mesh::root::member_id_from_spki(MemberKind::Device, &se.spki);
    assert_eq!(entry.id, se_id);
    let root = crate::mesh::root::from_pem("CERTIFICATE", &bundle.root_cert_pem).unwrap();
    let cert = crate::mesh::root::from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
    let mesh_id = crate::mesh::root::mesh_id_of_root(&root).unwrap();
    let member = crate::mesh::root::verify_member(&root, &cert, &mesh_id, now()).unwrap();
    assert_eq!(member.member_id, se_id);
    assert_eq!(member.spki, tls.spki);
    assert_eq!(member.se_spki.as_deref(), Some(se.spki.as_slice()));
}

/// #578 code review 3: an approval that never reached its holder is taken
/// back, grants and all, without revoking; a newer approval is not; and an
/// approval signed again adds no second copy of its grants.
#[test]
fn given_an_undelivered_approval_should_withdraw_it() {
    let (admin, _, _) = mesh();
    let device = computer();
    let request = device.device_request("phone");
    let id = request.request.member_id.clone();
    let grant = Grant {
        from: id.clone(),
        to: "*computers".into(),
        ops: vec!["status".into()],
        projects: None,
        expires_at: None,
    };
    let before = admin.store.policy().unwrap().unwrap();
    let (_, first) = admin
        .store
        .approve_member(&request, vec![grant.clone()], now())
        .unwrap();
    let (_, second) = admin
        .store
        .approve_member(&request, vec![grant.clone()], now())
        .unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert_eq!(policy.grants.iter().filter(|g| **g == grant).count(), 1);

    assert!(
        admin
            .store
            .withdraw_member(&id, &first.cert_serial, &before, now())
            .unwrap()
            .is_none(),
        "the roster holds the newer certificate"
    );
    assert!(
        admin
            .store
            .withdraw_member(&id, &second.cert_serial, &before, now())
            .unwrap()
            .is_some()
    );
    let policy = admin.store.policy().unwrap().unwrap();
    assert!(policy.member(&id).is_none());
    assert!(policy.grants.iter().all(|g| g.from != id));
    assert!(policy.revoked.is_empty(), "not a revocation");
    assert!(
        admin
            .store
            .approve_member(&request, vec![grant.clone()], now())
            .is_ok(),
        "it may be approved again"
    );

    // V8: a member that came back keeps what it had when its new
    // certificate never reached it.
    let had = admin.store.policy().unwrap().unwrap();
    let extra = Grant {
        ops: vec!["read".into()],
        ..grant.clone()
    };
    let (_, third) = admin
        .store
        .approve_member(&request, vec![extra.clone()], now())
        .unwrap();
    admin
        .store
        .withdraw_member(&id, &third.cert_serial, &had, now())
        .unwrap()
        .unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert_eq!(policy.member(&id), had.member(&id));
    assert!(policy.grants.contains(&grant));
    assert!(!policy.grants.contains(&extra));

    // So is a preset grant v0.17 signed, which the approval made today's.
    let todays = crate::mesh::policy::presets::ops("view").unwrap();
    let mut v017: Vec<String> = todays
        .iter()
        .filter(|op| !op.ends_with("machine_stats") && !op.starts_with("sim"))
        .cloned()
        .collect();
    v017.push("point_guard".into());
    let old = Grant {
        ops: v017,
        ..grant.clone()
    };
    admin.store.grant(old.clone(), now()).unwrap();
    let had = admin.store.policy().unwrap().unwrap();
    assert!(had.grants.contains(&old));
    let (_, fourth) = admin
        .store
        .approve_member(&request, vec![extra.clone()], now())
        .unwrap();
    admin
        .store
        .withdraw_member(&id, &fourth.cert_serial, &had, now())
        .unwrap()
        .unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    let view = Grant {
        ops: todays,
        ..grant
    };
    assert!(policy.grants.contains(&view), "{:?}", policy.grants);
    assert!(!policy.grants.contains(&extra));
}

/// Code review 6: the root key's seal opens again in the same process
/// with no user secret (on Windows, machine-scoped DPAPI, which an S4U
/// boot task can open), and on Windows the sealed bytes aren't the key.
#[test]
fn given_a_sealed_root_key_should_unseal_to_the_same_bytes() {
    let pkcs8 = b"not a real key, just bytes to seal".to_vec();
    let sealed = super::seal(&pkcs8).unwrap();
    if cfg!(windows) {
        assert_ne!(sealed, pkcs8, "the root key is stored in the clear");
    }
    assert_eq!(super::unseal(&sealed).unwrap(), pkcs8);
}

/// A third computer joined through `admin`; every other computer given
/// applies the policy that adds it.
fn join_third(admin: &Computer, others: &[&Computer], name: &str) -> Computer {
    let third = computer();
    let (bundle, _) = admin
        .store
        .approve_member(&third.request(name), Vec::new(), now())
        .unwrap();
    third.store.join(&bundle, &third.spki, None, now()).unwrap();
    let envelope = admin.store.envelope().unwrap().unwrap();
    for other in others {
        other.store.apply(&envelope).unwrap();
    }
    third
}

fn revoked_entry(serial: &str) -> Revoked {
    Revoked {
        id: None,
        cert_serial: Some(serial.into()),
        at: now(),
        reason: "raced".into(),
        by: None,
        via: None,
        sig: None,
    }
}

/// Delta review N1: an admin being removed with the paper key races in a
/// revocation under the old admin set after the owner caught up. The
/// owner's new set still becomes the policy in force on the hub, which
/// keeps the raced revocation in force, and the removed admin's later
/// policies are refused there.
#[test]
fn given_a_revocation_raced_in_under_the_old_set_should_still_apply_the_new_set() {
    let (rogue, owner, paper) = mesh();
    let hub = join_third(&rogue, &[&owner], "hub");
    owner.recover(&paper).unwrap();
    let recovered = owner.store.envelope().unwrap().unwrap();
    rogue.store.apply(&recovered).unwrap();
    hub.store.apply(&recovered).unwrap();
    let rogue_id = rogue.store.own_member(now()).unwrap().unwrap().member_id;

    // The owner has caught up and signs the removal; meanwhile the rogue
    // signs a revocation under the old set, and the hub takes it first.
    let (removal, _) = owner.revoke_with_key(&rogue_id, &paper).unwrap();
    let mut raced = rogue.store.policy().unwrap().unwrap().next(now());
    raced.revoked.push(revoked_entry("x1"));
    let raced = rogue.store.sign(&raced).unwrap();
    hub.store.apply(&raced).unwrap();

    let applied = hub.store.apply(&removal).unwrap();
    assert!(!applied.newly_revoked.contains(&revoked_entry("x1")));
    let policy = hub.store.policy().unwrap().unwrap();
    assert_eq!(policy.rank(), owner.store.policy().unwrap().unwrap().rank());
    assert!(policy.member(&rogue_id).is_none(), "the rogue is removed");
    assert!(
        policy.is_revoked("m-anyone", "x1"),
        "the raced revocation stays"
    );
    // ... after a restart too: it is on disk beside the policy.
    let reopened = MeshStore::new(hub._home.path());
    assert!(
        reopened
            .policy()
            .unwrap()
            .unwrap()
            .is_revoked("m-anyone", "x1")
    );

    // The rogue's next policy under the old set is a rollback now.
    let mut again = rogue.store.policy().unwrap().unwrap().next(now());
    again.revoked.push(revoked_entry("x2"));
    let again = rogue.store.sign(&again).unwrap();
    let error = hub.store.apply(&again).unwrap_err();
    assert!(error.to_string().contains("rollback"), "{error}");
}

/// Delta review N1: `pu mesh recover` run offline, from a copy that missed
/// a revocation, makes an admin set the rest of the mesh still applies;
/// the missed revocation stays in force where it was, and the next policy
/// signed there lists it.
#[test]
fn given_an_offline_recover_from_a_stale_copy_should_apply_and_keep_the_revocation() {
    let (admin, offline, paper) = mesh();
    let lost = join_third(&admin, &[], "lost");
    let lost_member = lost.store.own_member(now()).unwrap().unwrap();
    let (revocation, _) = admin
        .store
        .revoke(&lost_member.member_id, "lost", None, now())
        .unwrap();
    // `offline` never sees the join or the revocation.
    offline.recover(&paper).unwrap();
    let recovered = offline.store.envelope().unwrap().unwrap();
    let offline_policy = offline.store.policy().unwrap().unwrap();
    assert!(!offline_policy.is_revoked(&lost_member.member_id, &lost_member.serial));

    admin.store.apply(&recovered).unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert_eq!(policy.rank(), offline_policy.rank());
    assert!(policy.is_revoked(&lost_member.member_id, &lost_member.serial));
    assert_eq!(
        authorize(
            &policy,
            &LocalRestrictions::default(),
            &lost_member,
            &offline.store.own_member(now()).unwrap().unwrap().member_id,
            "status",
            crate::mesh::policy::ProjectScope::None,
            now()
        ),
        Decision::Revoked
    );
    let _ = revocation;

    // The offline computer, the only admin now, signs the next policy
    // from its own copy; where the revocation is carried it stays in
    // force, and a policy signed from the carrying copy lists it.
    let grant = offline
        .store
        .grant(
            Grant {
                from: "*computers".into(),
                to: "*computers".into(),
                ops: vec!["status".into()],
                projects: None,
                expires_at: None,
            },
            now(),
        )
        .unwrap();
    admin.store.apply(&grant).unwrap();
    assert!(
        admin
            .store
            .policy()
            .unwrap()
            .unwrap()
            .is_revoked(&lost_member.member_id, &lost_member.serial)
    );
}

/// Delta review N1: a carried revocation never removes a member of the new
/// admin set, which the recovery key outranks.
#[test]
fn given_a_carried_revocation_of_a_new_admin_should_drop_it() {
    let (admin, member, paper) = mesh();
    let me = member.store.own_member(now()).unwrap().unwrap();
    let (revocation, _) = admin
        .store
        .revoke(&me.member_id, "lost", None, now())
        .unwrap();
    let _ = revocation;
    // The member, revoked where it was offline, recovers the mesh.
    member.recover(&paper).unwrap();
    let recovered = member.store.envelope().unwrap().unwrap();
    admin.store.apply(&recovered).unwrap();
    let policy = admin.store.policy().unwrap().unwrap();
    assert!(!policy.is_revoked(&me.member_id, &me.serial));
}

/// #585 review: the same request again with a new invite's token keeps the
/// join as held (its expiry) and takes that invite's redial hint; again with
/// no token (a redial) keeps the hint it has.
#[test]
fn given_the_same_request_with_a_new_token_should_take_its_redial_hint() {
    let (_admin, member, _) = mesh();
    let store = &member.store;
    let t = now();
    let phone = computer().device_request("phone");
    let mut first = pending_for(&phone, "m-holder", t);
    first.redial_hint = Some("first".into());
    store.pending_add(&first, t).unwrap().unwrap();

    let mut again = pending_for(&phone, "m-holder", t + 60);
    again.redial_hint = Some("second".into());
    let held = store.pending_add(&again, t + 60).unwrap().unwrap();
    assert_eq!(held.redial_hint.as_deref(), Some("second"));
    assert_eq!(held.expires_at, first.expires_at, "held as it was");
    let stored = store
        .pending_get(&first.member_id, t + 60)
        .unwrap()
        .unwrap();
    assert_eq!(stored.redial_hint.as_deref(), Some("second"));

    let mut redial = pending_for(&phone, "m-holder", t + 120);
    redial.redial_hint = None;
    let held = store.pending_add(&redial, t + 120).unwrap().unwrap();
    assert_eq!(held.redial_hint.as_deref(), Some("second"));
    assert_eq!(held.expires_at, first.expires_at);
}

/// MESH-NAME.1: a rename re-signs the next version with only that roster
/// name changed, and reaches the member like any policy.
#[test]
fn given_a_rename_on_an_admin_should_re_sign_with_only_that_name_changed() {
    let (admin, member, _) = mesh();
    let member_id = member.store.own_member(now()).unwrap().unwrap().member_id;
    let before = admin.store.policy().unwrap().unwrap();
    let envelope = admin.store.rename("laptop", "studio-pc", now()).unwrap();
    let after = admin.store.policy().unwrap().unwrap();
    assert_eq!(after.version, before.version + 1);
    assert_eq!(after.member(&member_id).unwrap().name, "studio-pc");
    let mut expected = before.clone();
    expected.members.iter_mut().for_each(|m| {
        if m.id == member_id {
            m.name = "studio-pc".into();
        }
    });
    assert_eq!(after.members, expected.members);
    assert_eq!(after.grants, before.grants);
    assert_eq!(after.revoked, before.revoked);
    // By ID too, and the member applies it.
    member.store.apply(&envelope).unwrap();
    assert_eq!(
        member
            .store
            .policy()
            .unwrap()
            .unwrap()
            .member(&member_id)
            .unwrap()
            .name,
        "studio-pc"
    );
    admin.store.rename(&member_id, "pc", now()).unwrap();
    assert_eq!(
        admin
            .store
            .policy()
            .unwrap()
            .unwrap()
            .member(&member_id)
            .unwrap()
            .name,
        "pc"
    );
    let audit = std::fs::read_to_string(admin.store.dir.join("audit.log")).unwrap();
    assert!(
        audit.contains(&format!("rename member={member_id} name=studio-pc"))
            && audit.contains(&format!("rename member={member_id} name=pc")),
        "{audit}"
    );
}

/// One name is one member in any case, for a join as for a rename.
#[test]
fn given_a_name_taken_in_another_case_a_join_should_refuse() {
    let (admin, _member, _) = mesh();
    let other = computer();
    let refused = admin
        .store
        .approve_member(&other.request("LAPTOP"), Vec::new(), now());
    assert!(refused.is_err(), "{refused:?}");
}

#[test]
fn given_a_rename_to_its_own_name_should_answer_the_current_policy() {
    let (admin, _member, _) = mesh();
    let before = admin.store.policy().unwrap().unwrap();
    admin.store.rename("laptop", "laptop", now()).unwrap();
    assert_eq!(
        admin.store.policy().unwrap().unwrap().version,
        before.version
    );
}

#[test]
fn given_a_taken_or_invalid_name_or_an_unknown_member_a_rename_should_refuse() {
    let (admin, _member, _) = mesh();
    let version = admin.store.policy().unwrap().unwrap().version;
    for (member, name) in [
        ("laptop", "ADMIN"),
        ("laptop", "two words"),
        ("laptop", "a:b"),
        ("laptop", ""),
        ("nobody", "fine"),
    ] {
        assert!(
            admin.store.rename(member, name, now()).is_err(),
            "{member} -> {name:?} should be refused"
        );
    }
    assert_eq!(admin.store.policy().unwrap().unwrap().version, version);
}

#[test]
fn given_a_rename_on_a_member_should_refuse_and_keep_the_policy() {
    let (_admin, member, _) = mesh();
    let version = member.store.policy().unwrap().unwrap().version;
    assert!(member.store.rename("laptop", "pc", now()).is_err());
    assert_eq!(member.store.policy().unwrap().unwrap().version, version);
    // Nothing was renamed, so nothing is audited as renamed.
    let audit = std::fs::read_to_string(member.store.dir.join("audit.log")).unwrap_or_default();
    assert!(!audit.contains("rename"), "{audit}");
}

/// An admin, a second admin and a plain member, all at one policy.
fn two_admins() -> (Computer, Computer, Computer) {
    let (first, second, paper) = mesh();
    let member = join_third(&first, &[&second], "member");
    let recovered = second.recover(&paper).unwrap();
    first.store.apply(&recovered).unwrap();
    member.store.apply(&recovered).unwrap();
    (first, second, member)
}

fn id_of(computer: &Computer) -> String {
    computer.store.own_member(now()).unwrap().unwrap().member_id
}

/// V9: two admins revoke different members from the same version. Each
/// side enforces both revocations, and whichever admin signs next replaces
/// both policies, everywhere.
#[test]
fn given_two_admins_signing_at_once_should_keep_both_revocations() {
    let (first, second, member) = two_admins();
    let (x, y) = (
        join_third(&first, &[&second, &member], "x"),
        join_third(&first, &[&second, &member], "y"),
    );
    // `y`'s join is the newest: everyone holds it.
    let (x_id, y_id) = (id_of(&x), id_of(&y));
    let (one, _) = first.store.revoke(&x_id, "lost", None, now()).unwrap();
    let (two, _) = second.store.revoke(&y_id, "lost", None, now()).unwrap();
    member.store.apply(&two).unwrap();
    assert!(first.store.apply(&two).is_err() && member.store.apply(&one).is_err());
    assert_ne!(one.digest().unwrap(), two.digest().unwrap());

    let new = first.store.note_conflict(&two).unwrap().unwrap();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].id.as_deref(), Some(y_id.as_str()));
    assert!(first.store.note_conflict(&two).unwrap().is_none(), "once");
    member.store.note_conflict(&one).unwrap().unwrap();
    for store in [&first.store, &member.store] {
        let policy = store.policy().unwrap().unwrap();
        assert!(policy.is_revoked(&x_id, "-") && policy.is_revoked(&y_id, "-"));
    }
    let known = first.store.conflict().unwrap().unwrap();
    assert_eq!(known.signer, id_of(&second));
    assert!(!known.recovery);

    // The same name signs again while the conflict stands, and no more
    // once it is settled.
    let id = id_of(&first);
    let union = first.store.rename(&id, "admin", now()).unwrap();
    assert!(first.store.conflict().unwrap().is_none());
    assert_eq!(first.store.rename(&id, "admin", now()).unwrap(), union);
    let policy = first.store.policy().unwrap().unwrap();
    assert!(policy.member(&x_id).is_none() && policy.member(&y_id).is_none());
    second.store.apply(&union).unwrap();
    member.store.apply(&union).unwrap();
    assert!(member.store.conflict().unwrap().is_none());
}

/// V9: the forks need not be level. The one behind can't take a higher
/// version that drops its revocation; signing there replaces both.
#[test]
fn given_a_fork_at_a_higher_version_should_sign_past_it() {
    let (first, second, member) = two_admins();
    let x = join_third(&first, &[&second, &member], "x");
    let x_id = id_of(&x);
    let (behind, _) = first.store.revoke(&x_id, "lost", None, now()).unwrap();
    let id = id_of(&second);
    second.store.rename(&id, "studio", now()).unwrap();
    let ahead = second.store.rename(&id, "attic", now()).unwrap();
    assert!(first.store.apply(&ahead).is_err());
    assert!(first.store.note_conflict(&ahead).unwrap().is_some());
    let new = second.store.note_conflict(&behind).unwrap().unwrap();
    assert_eq!(new[0].id.as_deref(), Some(x_id.as_str()));

    let union = first.store.rename(&id_of(&first), "admin", now()).unwrap();
    second.store.apply(&union).unwrap();
    member.store.apply(&union).unwrap();
    assert!(
        second
            .store
            .policy()
            .unwrap()
            .unwrap()
            .is_revoked(&x_id, "-")
    );
}

/// V9: conflicts with more than one policy add up, each noted once, and
/// one signature past them all settles them.
#[test]
fn given_two_rival_policies_should_note_both_and_sign_past_them() {
    let (first, second, paper) = mesh();
    let third = join_third(&first, &[&second], "third");
    for (admin, others) in [(&second, [&first, &third]), (&third, [&first, &second])] {
        let recovered = admin.recover(&paper).unwrap();
        for other in others {
            other.store.apply(&recovered).unwrap();
        }
    }
    let x = join_third(&first, &[&second, &third], "x");
    let y = join_third(&first, &[&second, &third], "y");
    let (x_id, y_id) = (id_of(&x), id_of(&y));
    first.store.revoke(&x_id, "lost", None, now()).unwrap();
    let (level, _) = second.store.revoke(&y_id, "lost", None, now()).unwrap();
    third.store.rename(&id_of(&third), "one", now()).unwrap();
    let ahead = third.store.rename(&id_of(&third), "two", now()).unwrap();

    for rival in [&ahead, &level] {
        assert!(first.store.note_conflict(rival).unwrap().is_some());
    }
    for rival in [&ahead, &level] {
        assert!(first.store.note_conflict(rival).unwrap().is_none(), "once");
    }
    let known = first.store.conflict().unwrap().unwrap();
    assert_eq!(known.digests.len(), 2);
    assert_eq!(known.signer, id_of(&third), "the highest");
    assert_eq!(known.rank, ahead.standing().unwrap().rank);

    let union = first.store.rename(&id_of(&first), "admin", now()).unwrap();
    assert!(first.store.conflict().unwrap().is_none());
    for other in [&second, &third] {
        other.store.apply(&union).unwrap();
        let policy = other.store.policy().unwrap().unwrap();
        assert!(policy.is_revoked(&x_id, "-") && policy.is_revoked(&y_id, "-"));
    }
}

/// V9: an admin removed with the recovery key still signs under a rival
/// admin set of the same epoch. That is a conflict, but what it revokes is
/// not enforced where it is no admin.
#[test]
fn given_a_rival_set_with_a_removed_admin_should_not_enforce_its_revocations() {
    let (first, removed, paper) = mesh();
    let unaware = join_third(&first, &[&removed], "unaware");
    let recovered = removed.recover(&paper).unwrap();
    first.store.apply(&recovered).unwrap();
    unaware.store.apply(&recovered).unwrap();
    let x = join_third(&first, &[&removed, &unaware], "x");
    let x_id = id_of(&x);

    let gone = id_of(&removed);
    first.revoke_with_key(&gone, &paper).unwrap();
    let rival = unaware.recover(&paper).unwrap();
    removed.store.apply(&rival).unwrap();
    let (rogue, _) = removed.store.revoke(&x_id, "spite", None, now()).unwrap();

    let new = first.store.note_conflict(&rogue).unwrap().unwrap();
    assert!(new.is_empty(), "{new:?}");
    let known = first.store.conflict().unwrap().unwrap();
    assert!(known.recovery && known.revoked.is_empty(), "{known:?}");
    let policy = first.store.policy().unwrap().unwrap();
    assert!(!policy.is_revoked(&x_id, "-"));
    // Nor does it raise the version signed next.
    let next = first.store.rename(&x_id, "y", now()).unwrap();
    assert_eq!(
        next.standing().unwrap().rank.version,
        policy.version + 1,
        "{known:?}"
    );
    let settled = first.recover(&paper).unwrap();
    let settled: Policy = serde_json::from_value(settled.policy).unwrap();
    assert!(settled.member(&x_id).is_some() && !settled.is_revoked(&x_id, "-"));
}

/// However many rivals are noted, by an admin removed here or by one of
/// ours, an admin's revocation is still enforced.
#[test]
fn given_more_rivals_than_are_listed_should_still_enforce_an_admins_revocation() {
    let (first, removed, paper) = mesh();
    let unaware = join_third(&first, &[&removed], "unaware");
    let member = join_third(&first, &[&removed, &unaware], "member");
    let recovered = removed.recover(&paper).unwrap();
    for computer in [&first, &unaware, &member] {
        computer.store.apply(&recovered).unwrap();
    }
    let x = join_third(&first, &[&removed, &unaware, &member], "x");
    let y = join_third(&first, &[&removed, &unaware, &member, &x], "y");
    let gone = id_of(&removed);
    first.revoke_with_key(&gone, &paper).unwrap();
    let rival = unaware.recover(&paper).unwrap();
    removed.store.apply(&rival).unwrap();
    let ours = first.store.envelope().unwrap().unwrap();
    member.store.apply(&ours).unwrap();

    // `from` signs policies of the version after its own, applied nowhere.
    let rivals = |from: &MeshStore, count: usize| -> Vec<Envelope> {
        let next = from.policy().unwrap().unwrap().next(now());
        (0..count)
            .map(|n| {
                let mut policy = next.clone();
                policy.name = format!("rival {n}");
                from.sign(&policy).unwrap()
            })
            .collect()
    };
    let noted = |envelope: &Envelope| member.store.note_conflict(envelope).unwrap();
    let is_revoked = |id: &str| {
        let policy = member.store.policy().unwrap().unwrap();
        policy.is_revoked(id, "-")
    };

    // The removed admin fills its list, and one more adds nothing.
    let strangers = rivals(&removed.store, MAX_RIVALS + 1);
    for rival in &strangers[..MAX_RIVALS] {
        assert_eq!(noted(rival), Some(Vec::new()));
    }
    assert_eq!(noted(&strangers[MAX_RIVALS]), None);

    // An admin here fills the other list. The member holds one of its
    // policies, so each of the rest forks from that.
    let forks = rivals(&first.store, MAX_RIVALS + 2);
    member.store.apply(&forks[0]).unwrap();
    for fork in &forks[1..=MAX_RIVALS] {
        assert_eq!(noted(fork), Some(Vec::new()));
    }
    assert_eq!(noted(&forks[MAX_RIVALS + 1]), None);
    let known = member.store.conflict().unwrap().unwrap();
    assert_eq!(known.digests.len(), MAX_RIVALS);
    assert_eq!(known.untrusted.len(), MAX_RIVALS);
    assert!(known.lists(&forks[MAX_RIVALS + 1].digest().unwrap()));

    // Its revocation takes effect; the removed admin's still doesn't.
    let (revoked, _) = first.store.revoke(&id_of(&x), "lost", None, now()).unwrap();
    let new = noted(&revoked).expect("a revocation is news");
    assert_eq!(new.len(), 1, "{new:?}");
    assert!(is_revoked(&id_of(&x)));
    let (spite, _) = removed
        .store
        .revoke(&id_of(&y), "spite", None, now())
        .unwrap();
    assert_eq!(noted(&spite), None);
    assert!(!is_revoked(&id_of(&y)));
}

/// A rival a full version step away can't be settled by one signature that
/// machines at the lower version would take, so it isn't noted.
#[test]
fn given_a_rival_a_full_step_ahead_should_not_note_it() {
    let (first, second, member) = two_admins();
    let x = join_third(&first, &[&second, &member], "x");
    let (mine, _) = first.store.revoke(&id_of(&x), "lost", None, now()).unwrap();
    let mut far = second.store.policy().unwrap().unwrap().next(now());
    far.version = mine.standing().unwrap().rank.version + MAX_VERSION_STEP;
    let refused = second.store.sign(&far).unwrap();
    assert!(first.store.note_conflict(&refused).unwrap().is_none());
    far.version -= 1;
    let noted = second.store.sign(&far).unwrap();
    assert!(first.store.note_conflict(&noted).unwrap().is_some());
    let union = first.store.rename(&id_of(&first), "admin", now()).unwrap();
    member.store.apply(&mine).unwrap();
    member.store.apply(&union).unwrap();
}

/// An older policy this one grew from, a forged one and another mesh's are
/// no conflict, and leaving the mesh forgets one that was noted.
#[test]
fn given_an_ancestor_or_a_forgery_should_note_no_conflict() {
    let (first, second, member) = two_admins();
    let old = first.store.envelope().unwrap().unwrap();
    let id = id_of(&first);
    let one = first.store.rename(&id, "studio", now()).unwrap();
    assert!(first.store.note_conflict(&old).unwrap().is_none());
    assert!(
        first.store.note_conflict(&one).unwrap().is_none(),
        "its own"
    );

    let two = second.store.rename(&id, "attic", now()).unwrap();
    let mut forged = two.clone();
    forged.policy["name"] = "mine".into();
    assert!(first.store.note_conflict(&forged).is_err());
    let (other, _, _) = mesh();
    let foreign = other.store.envelope().unwrap().unwrap();
    assert!(first.store.note_conflict(&foreign).is_err());
    assert!(first.store.conflict().unwrap().is_none());

    member.store.apply(&one).unwrap();
    assert!(member.store.note_conflict(&two).unwrap().is_some());
    member.store.leave(false, now()).unwrap();
    assert!(member.store.conflict().unwrap().is_none());
}

#[path = "store_admin_tests.rs"]
mod admins;

#[path = "store_admin_rules_tests.rs"]
mod admin_rules;

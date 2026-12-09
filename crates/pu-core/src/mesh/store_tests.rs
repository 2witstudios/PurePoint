use super::*;
use crate::identity::p256_spki;
use crate::mesh::join::MeshJoinRequest;
use crate::mesh::policy::{Decision, authorize};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};

struct Computer {
    _home: tempfile::TempDir,
    store: MeshStore,
    key: EcdsaKeyPair,
    spki: Vec<u8>,
}

fn computer() -> Computer {
    let home = tempfile::TempDir::new().unwrap();
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let key =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let spki = p256_spki(key.public_key().as_ref()).unwrap();
    Computer {
        store: MeshStore::new(home.path()),
        _home: home,
        key,
        spki,
    }
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

impl Computer {
    fn request(&self, name: &str) -> SignedJoinRequest {
        MeshJoinRequest::new(MemberKind::Computer, name, &self.spki, now())
            .unwrap()
            .sign(|bytes| {
                self.key
                    .sign(&SystemRandom::new(), bytes)
                    .map(|s| s.as_ref().to_vec())
                    .map_err(|_| "sign")
            })
            .unwrap()
    }
}

/// An admin and a member joined offline (request, sign, bundle).
fn mesh() -> (Computer, Computer, String) {
    let admin = computer();
    let (summary, recovery) = admin
        .store
        .create(&admin.spki, "admin", Some("home"), now())
        .unwrap();
    assert!(summary.admin && summary.policy_version == 1);
    let member = computer();
    let (bundle, entry) = admin
        .store
        .sign_join(&member.request("laptop"), now())
        .unwrap();
    assert_eq!(entry.name, "laptop");
    let joined = member.store.join(&bundle, &member.spki, now()).unwrap();
    assert_eq!(joined.mesh_id, summary.mesh_id);
    assert_eq!(joined.root_fingerprint, summary.root_fingerprint);
    assert!(!joined.admin);
    assert_eq!(joined.policy_version, 2);
    (admin, member, recovery)
}

#[test]
fn given_create_and_an_offline_join_should_pin_the_root_and_share_the_policy() {
    let (admin, member, _) = mesh();
    let policy = member.store.policy().unwrap().unwrap();
    assert_eq!(policy.members.len(), 2);
    // The name is in the signed policy, so every member shows it (Rev 2.4.2).
    assert_eq!(policy.name.as_deref(), Some("home"));
    let summary = member.store.summary(&member.spki).unwrap().unwrap();
    assert_eq!(summary.name.as_deref(), Some("home"));
    assert!(
        policy
            .members
            .iter()
            .any(|m| m.name == "laptop" && !m.admin)
    );
    // A computer belongs to one mesh.
    let other = computer();
    other
        .store
        .create(&other.spki, "other", None, now())
        .unwrap();
    let (bundle, _) = other
        .store
        .sign_join(&member.request("laptop"), now())
        .unwrap();
    assert!(member.store.join(&bundle, &member.spki, now()).is_err());
    // A bundle for another key is refused.
    let stranger = computer();
    let (bundle, _) = admin
        .store
        .sign_join(&member.request("laptop"), now())
        .unwrap();
    assert!(stranger.store.join(&bundle, &stranger.spki, now()).is_err());
    // A member without the root cannot sign.
    assert!(
        member
            .store
            .sign_join(&stranger.request("x"), now())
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

#[test]
fn given_a_revocation_should_report_it_once_and_deny_the_member() {
    let (admin, member, _) = mesh();
    let me = member.store.own_member(now()).unwrap().unwrap();
    let (envelope, revoked) = admin.store.revoke(&me.member_id, "lost", now()).unwrap();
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
            None,
            now()
        ),
        Decision::Revoked
    );
    // Rejoining with the revoked key is refused.
    assert!(
        admin
            .store
            .sign_join(&member.request("laptop"), now())
            .is_err()
    );
}

#[test]
fn given_the_recovery_key_or_an_imported_root_should_make_a_member_an_admin() {
    let (admin, member, recovery) = mesh();
    assert!(member.store.root().unwrap().is_none());
    let envelope = member
        .store
        .recover(&recovery, &member.spki, now())
        .unwrap();
    assert!(member.store.root().unwrap().is_some());
    let me = member.store.own_member(now()).unwrap().unwrap().member_id;
    let policy = member.store.policy().unwrap().unwrap();
    assert!(policy.member(&me).unwrap().admin);
    admin.store.apply(&envelope).unwrap();

    // A key that is not the root is refused by import.
    let other = crate::mesh::root::MeshRoot::generate().unwrap();
    assert!(member.store.import_root(other.pkcs8(), now()).is_err());
    let root = admin.store.root().unwrap().unwrap();
    member.store.import_root(root.pkcs8(), now()).unwrap();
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

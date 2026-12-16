use super::*;
use ring::signature::KeyPair as _;

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn member_key() -> (EcdsaKeyPair, Vec<u8>) {
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
        .unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(
        &ECDSA_P256_SHA256_ASN1_SIGNING,
        pkcs8.as_ref(),
        &SystemRandom::new(),
    )
    .unwrap();
    let spki = p256_spki(pair.public_key().as_ref()).unwrap();
    (pair, spki)
}

#[test]
fn given_a_new_root_should_be_a_pathlen_0_ca_for_20_years_named_by_its_key() {
    let root = MeshRoot::generate().unwrap();
    assert!(root.mesh_id().starts_with("x-") && root.mesh_id().len() == 18);
    assert_eq!(root.mesh_id(), &mesh_id_from_spki(root.spki()));
    let (_, cert) = x509_parser::parse_x509_certificate(root.cert_der()).unwrap();
    let constraints = cert.basic_constraints().unwrap().unwrap().value;
    assert!(constraints.ca);
    assert_eq!(constraints.path_len_constraint, Some(0));
    let usage = cert.key_usage().unwrap().unwrap().value;
    assert!(usage.key_cert_sign() && usage.crl_sign());
    let years = (cert.validity().not_after.timestamp() - now()) / (365 * 86_400);
    assert_eq!(years, 20);
}

#[test]
fn given_a_member_key_should_issue_a_certificate_binding_its_id_kind_and_mesh() {
    let root = MeshRoot::generate().unwrap();
    let (_, spki) = member_key();
    let der = root.issue(MemberKind::Computer, &spki).unwrap();
    let member = verify_member(root.cert_der(), &der, root.mesh_id(), now()).unwrap();
    assert_eq!(member.member_id, machine_id_from_spki(&spki));
    assert_eq!(member.kind, MemberKind::Computer);
    assert_eq!(member.serial.len(), 32, "a 128-bit serial");
    let (_, cert) = x509_parser::parse_x509_certificate(&der).unwrap();
    let names: Vec<String> = cert
        .subject_alternative_name()
        .unwrap()
        .unwrap()
        .value
        .general_names
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert!(
        names.contains(&format!("DNSName({}.mesh.pu)", member.member_id)),
        "{names:?}"
    );
    let eku = cert.extended_key_usage().unwrap().unwrap().value;
    assert!(eku.server_auth && eku.client_auth);
    let days = (member.expires_at - now()) / 86_400;
    assert!((729..=730).contains(&days), "{days}");

    let device = root.issue(MemberKind::Device, &spki).unwrap();
    let device = verify_member(root.cert_der(), &device, root.mesh_id(), now()).unwrap();
    assert!(device.member_id.starts_with("d-"));
    assert_eq!(device.kind, MemberKind::Device);
}

#[test]
fn given_another_mesh_or_an_expired_certificate_should_refuse_it() {
    let root = MeshRoot::generate().unwrap();
    let other = MeshRoot::generate().unwrap();
    let (_, spki) = member_key();
    let der = other.issue(MemberKind::Computer, &spki).unwrap();
    assert!(verify_member(root.cert_der(), &der, root.mesh_id(), now()).is_err());
    assert!(verify_member(other.cert_der(), &der, root.mesh_id(), now()).is_err());
    let mine = root.issue(MemberKind::Computer, &spki).unwrap();
    let in_three_years = now() + 3 * 365 * 86_400;
    assert!(verify_member(root.cert_der(), &mine, root.mesh_id(), in_three_years).is_err());
}

#[test]
fn given_the_paper_key_should_restore_the_root_and_recovery_key_and_refuse_a_typo_or_another_mesh()
{
    let root = MeshRoot::generate().unwrap();
    let recovery = root.recovery().unwrap();
    assert_eq!(recovery_spki(root.cert_der()).unwrap(), recovery.spki());
    let key = root.paper_key().unwrap();
    assert!(key.split('-').all(|group| group.len() <= 5), "{key}");
    let restored = MeshRoot::recover(&key.to_lowercase(), root.cert_der()).unwrap();
    assert_eq!(restored.mesh_id(), root.mesh_id());
    assert_eq!(restored.recovery().unwrap().spki(), recovery.spki());
    let (_, spki) = member_key();
    let der = restored.issue(MemberKind::Computer, &spki).unwrap();
    verify_member(root.cert_der(), &der, root.mesh_id(), now()).unwrap();

    let mut typo = key.clone().into_bytes();
    typo[0] = if typo[0] == b'A' { b'B' } else { b'A' };
    assert!(matches!(
        MeshRoot::recover(std::str::from_utf8(&typo).unwrap(), root.cert_der()),
        Err(MeshError::Recovery(_))
    ));
    let other = MeshRoot::generate().unwrap();
    assert!(matches!(
        MeshRoot::recover(&key, other.cert_der()),
        Err(MeshError::Recovery(_))
    ));
}

/// MESH-ISSUE.23: a root loaded from disk has no recovery key, so it can
/// neither show the paper key nor sign an admin set.
#[test]
fn given_a_stored_root_should_hold_no_recovery_key() {
    let root = MeshRoot::generate().unwrap();
    let loaded = MeshRoot::load(root.pkcs8(), root.cert_der()).unwrap();
    assert!(loaded.recovery().is_none());
    assert!(loaded.paper_key().is_err());
}

#[test]
fn given_a_stored_root_should_load_it_and_refuse_a_mismatched_certificate() {
    let root = MeshRoot::generate().unwrap();
    let loaded = MeshRoot::load(root.pkcs8(), root.cert_der()).unwrap();
    assert_eq!(loaded.mesh_id(), root.mesh_id());
    let other = MeshRoot::generate().unwrap();
    assert!(MeshRoot::load(root.pkcs8(), other.cert_der()).is_err());
    let pem = root.cert_pem();
    assert_eq!(from_pem("CERTIFICATE", &pem).unwrap(), root.cert_der());
}

/// C21 Rev 2.5 A2: a session certificate gets 5 minutes of leeway before its
/// `not_before` and none at its `not_after`.
#[test]
fn given_clock_skew_should_allow_five_minutes_before_validity_and_none_after() {
    let root = MeshRoot::generate().unwrap();
    let (_, spki) = member_key();
    let der = root.issue(MemberKind::Computer, &spki).unwrap();
    let (_, cert) = x509_parser::parse_x509_certificate(&der).unwrap();
    let (not_before, not_after) = (
        cert.validity().not_before.timestamp(),
        cert.validity().not_after.timestamp(),
    );
    let check = |now| verify_session_member(root.cert_der(), &der, root.mesh_id(), now);
    assert!(check(not_before - NOT_BEFORE_LEEWAY + 1).is_ok());
    let early = check(not_before - NOT_BEFORE_LEEWAY - 60).unwrap_err();
    assert!(early.to_string().contains("clock"), "{early}");
    assert!(check(not_after - 1).is_ok());
    let late = check(not_after).unwrap_err();
    assert!(late.to_string().contains("expired"), "{late}");
}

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
        Err(MeshError::RecoveryOtherMesh)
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

/// Ruling 34: the extension's OID is the UUID arc, whose DER (worked out
/// apart from this code) is what certificates carry, and rcgen's stand-in
/// is the same length so swapping it changes no length.
#[test]
fn given_the_b2_extension_oid_should_encode_the_uuid_arc() {
    assert_eq!(
        se_spki_oid_body(),
        [
            0x69, 0xaf, 0xbf, 0xa5, 0xb9, 0xb0, 0x8a, 0xd2, 0xa4, 0xfb, 0xb7, 0xc5, 0xc0, 0xdb,
            0xa6, 0xa5, 0xf9, 0xcb, 0x35
        ]
    );
    assert_eq!(
        oid_der(&SE_SPKI_STAND_IN.map(u128::from)).len(),
        oid_der(&SE_SPKI_ARCS).len()
    );
    assert_eq!(
        format!("2.25.{}", SE_SPKI_ARCS[2]),
        SE_SPKI_OID,
        "the arcs are the OID's"
    );
}

/// Ruling 34 (outcome B2): the certificate is for the TLS key, carries the
/// Secure Enclave key in a non-critical extension, and names the member by
/// the Secure Enclave key; an outcome A certificate carries none.
#[test]
fn given_a_secure_enclave_key_beside_the_tls_key_should_issue_a_b2_certificate() {
    let root = MeshRoot::generate().unwrap();
    let (_, tls) = member_key();
    let (_, se) = member_key();

    let der = root.issue_device(&tls, &se).unwrap();

    let member = verify_member(root.cert_der(), &der, root.mesh_id(), now()).unwrap();
    assert_eq!(
        member.member_id,
        member_id_from_spki(MemberKind::Device, &se)
    );
    assert_eq!(member.kind, MemberKind::Device);
    assert_eq!(member.spki, tls, "the certificate is the TLS key's");
    assert_eq!(member.se_spki.as_deref(), Some(se.as_slice()));
    let (_, cert) = x509_parser::parse_x509_certificate(&der).unwrap();
    let extension = cert
        .extensions()
        .iter()
        .find(|extension| extension.oid.as_bytes() == se_spki_oid_body().as_slice())
        .expect("the Secure Enclave extension");
    assert!(!extension.critical);
    assert_eq!(extension.value, se.as_slice());
    let stand_in = oid_der(&SE_SPKI_STAND_IN.map(u128::from));
    assert!(
        !der.windows(stand_in.len()).any(|window| window == stand_in),
        "rcgen's stand-in OID is gone"
    );

    let a = root.issue(MemberKind::Device, &tls).unwrap();
    let a = verify_member(root.cert_der(), &a, root.mesh_id(), now()).unwrap();
    assert_eq!(a.se_spki, None);
    assert_eq!(a.member_id, member_id_from_spki(MemberKind::Device, &tls));

    assert!(root.issue_device(&tls, b"not a key").is_err());
}

/// A certificate signed by the root with `member_id` and `kind`, carrying
/// `se_spki` (if any) as ruling 34's extension: what a forger can't make
/// without the root, here to check what verify_member refuses.
fn forged(
    root: &MeshRoot,
    kind: MemberKind,
    member_id: &str,
    spki: &[u8],
    se_spki: &[u8],
) -> Vec<u8> {
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = dn(member_id);
    params.subject_alt_names = vec![rcgen::SanType::URI(
        format!("pu://{}/{}/{member_id}", root.mesh_id(), kind.as_str())
            .try_into()
            .unwrap(),
    )];
    params.extended_key_usages = vec![
        rcgen::ExtendedKeyUsagePurpose::ServerAuth,
        rcgen::ExtendedKeyUsagePurpose::ClientAuth,
    ];
    params.serial_number = Some(random_serial().unwrap());
    let now = OffsetDateTime::now_utc();
    params.not_before = now - BACKDATE;
    params.not_after = now + Duration::days(1);
    let mut extension =
        rcgen::CustomExtension::from_oid_content(&SE_SPKI_STAND_IN, se_spki.to_vec());
    extension.set_criticality(false);
    params.custom_extensions.push(extension);
    let (from, to) = (
        oid_der(&SE_SPKI_STAND_IN.map(u128::from)),
        oid_der(&SE_SPKI_ARCS),
    );
    let signer = SwappingSigner {
        inner: &root.signer,
        from: from.clone(),
        to: to.clone(),
    };
    let issuer = rcgen::Issuer::from_ca_cert_der(&root.cert_der().to_vec().into(), signer).unwrap();
    let public = rcgen::SubjectPublicKeyInfo::from_der(spki).unwrap();
    let cert = params.signed_by(&public, &issuer).unwrap();
    swap_once(cert.der(), &from, &to).unwrap()
}

/// Ruling 34: the member ID is the Secure Enclave key's whenever the
/// extension is there (not the TLS key's), only a device carries one, and
/// what it carries must be a P-256 key.
#[test]
fn given_a_b2_extension_that_does_not_fit_should_refuse_the_certificate() {
    let root = MeshRoot::generate().unwrap();
    let (_, tls) = member_key();
    let (_, se) = member_key();
    let verify = |der: &[u8]| verify_member(root.cert_der(), der, root.mesh_id(), now());

    let fits = forged(
        &root,
        MemberKind::Device,
        &member_id_from_spki(MemberKind::Device, &se),
        &tls,
        &se,
    );
    assert!(verify(&fits).is_ok(), "{:?}", verify(&fits));

    let tls_named = forged(
        &root,
        MemberKind::Device,
        &member_id_from_spki(MemberKind::Device, &tls),
        &tls,
        &se,
    );
    let error = verify(&tls_named).unwrap_err().to_string();
    assert!(error.contains("not its key's"), "{error}");

    let computer = forged(
        &root,
        MemberKind::Computer,
        &member_id_from_spki(MemberKind::Computer, &se),
        &tls,
        &se,
    );
    let error = verify(&computer).unwrap_err().to_string();
    assert!(error.contains("only a device"), "{error}");

    let junk = forged(
        &root,
        MemberKind::Device,
        &member_id_from_spki(MemberKind::Device, b"junk"),
        &tls,
        b"junk",
    );
    let error = verify(&junk).unwrap_err().to_string();
    assert!(error.contains("not a P-256"), "{error}");
}

/// Ruling 34's shared vector, checked by pu-core here, by the daemon
/// (`pu-engine` `mesh::device` tests) and by the phone apps.
const DEVICE_PROOF: &str =
    include_str!("../../../../docs/reference/fixtures/mesh-device/device-proof.json");

fn fixture_bytes(value: &serde_json::Value, key: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(value[key].as_str().unwrap_or_else(|| panic!("{key}")))
        .unwrap()
}

/// A certificate's own `not_before`, where the phone checks it.
fn not_before(der: &[u8]) -> i64 {
    x509_parser::parse_x509_certificate(der)
        .unwrap()
        .1
        .validity()
        .not_before
        .timestamp()
}

/// Whether the vector (or a refused row's overrides on it) is a sound B2
/// device: the certificate chains to the root at its `not_before`, carries
/// the Secure Enclave key the member ID is from (not the TLS key), and the
/// signature is that key's over the 32-byte exporter.
fn b2_holds(fixture: &serde_json::Value, row: &serde_json::Value) -> Result<(), String> {
    let field = |key: &str| {
        if row.get(key).is_some() {
            fixture_bytes(row, key)
        } else {
            fixture_bytes(fixture, key)
        }
    };
    let cert = field("member_cert_der_b64");
    let se_spki = fixture_bytes(fixture, "se_spki_der_b64");
    let member = verify_member(
        &fixture_bytes(fixture, "root_cert_der_b64"),
        &cert,
        fixture["mesh_id"].as_str().unwrap(),
        not_before(&cert),
    )
    .map_err(|error| error.to_string())?;
    if member.member_id != fixture["member_id"]
        || member.member_id != member_id_from_spki(MemberKind::Device, &se_spki)
        || member.se_spki.as_deref() != Some(se_spki.as_slice())
        || member.spki == se_spki
    {
        return Err(format!("another member: {member:?}"));
    }
    let exporter = field("exporter_b64");
    if exporter.len() != 32 {
        return Err("the exporter isn't 32 bytes".into());
    }
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, p256_point(&se_spki).unwrap())
        .verify(&exporter, &field("sig_b64"))
        .map_err(|_| "the signature".to_string())
}

/// Ruling 34's shared vector: the B2 certificate names the member by the
/// Secure Enclave key it carries and that key signed the exporter, and
/// every refused row fails.
#[test]
fn given_the_shared_device_proof_vector_should_hold_and_refuse_as_it_says() {
    let fixture: serde_json::Value = serde_json::from_str(DEVICE_PROOF).unwrap();
    let root = fixture_bytes(&fixture, "root_cert_der_b64");
    assert_eq!(mesh_id_of_root(&root).unwrap(), fixture["mesh_id"]);
    assert_eq!(b2_holds(&fixture, &serde_json::json!({})), Ok(()));
    let refused = fixture["refused"].as_array().unwrap();
    assert!(refused.len() >= 5);
    for row in refused {
        assert!(
            b2_holds(&fixture, row).is_err(),
            "{} should be refused: {}",
            row["name"],
            row["why"]
        );
        // A refused certificate fails verification itself, or verifies as
        // another member than the vector's B2 device (an outcome-A one, with
        // no Secure Enclave key): not only the vector's own checks.
        if row.get("member_cert_der_b64").is_some() {
            let cert = fixture_bytes(row, "member_cert_der_b64");
            let se_spki = fixture_bytes(&fixture, "se_spki_der_b64");
            assert!(
                verify_member(
                    &root,
                    &cert,
                    fixture["mesh_id"].as_str().unwrap(),
                    not_before(&cert)
                )
                .map_or(true, |member| member.se_spki.as_deref()
                    != Some(se_spki.as_slice())),
                "{}",
                row["name"]
            );
        }
    }
}

/// A test signer that swaps every [`SE_SPKI_STAND_IN`], for a certificate
/// carrying the extension more than once.
struct SwapAll<'a> {
    inner: &'a rcgen::KeyPair,
    from: Vec<u8>,
    to: Vec<u8>,
}

fn swap_all(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0;
    while at + from.len() <= out.len() {
        if out[at..at + from.len()] == *from {
            out[at..at + to.len()].copy_from_slice(to);
            at += from.len();
        } else {
            at += 1;
        }
    }
    out
}

impl rcgen::PublicKeyData for SwapAll<'_> {
    fn der_bytes(&self) -> &[u8] {
        self.inner.der_bytes()
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        self.inner.algorithm()
    }
}

impl rcgen::SigningKey for SwapAll<'_> {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        rcgen::SigningKey::sign(self.inner, &swap_all(message, &self.from, &self.to))
    }
}

/// A device certificate for `spki` carrying the extension once per entry
/// of `carried`, named by `se_spki`'s key.
fn forged_repeating(root: &MeshRoot, spki: &[u8], se_spki: &[u8], carried: usize) -> Vec<u8> {
    let member_id = member_id_from_spki(MemberKind::Device, se_spki);
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = dn(&member_id);
    params.subject_alt_names = vec![rcgen::SanType::URI(
        format!("pu://{}/device/{member_id}", root.mesh_id())
            .try_into()
            .unwrap(),
    )];
    params.serial_number = Some(random_serial().unwrap());
    let now = OffsetDateTime::now_utc();
    params.not_before = now - BACKDATE;
    params.not_after = now + Duration::days(1);
    for _ in 0..carried {
        let mut extension =
            rcgen::CustomExtension::from_oid_content(&SE_SPKI_STAND_IN, se_spki.to_vec());
        extension.set_criticality(false);
        params.custom_extensions.push(extension);
    }
    let (from, to) = (
        oid_der(&SE_SPKI_STAND_IN.map(u128::from)),
        oid_der(&SE_SPKI_ARCS),
    );
    let signer = SwapAll {
        inner: &root.signer,
        from: from.clone(),
        to: to.clone(),
    };
    let issuer = rcgen::Issuer::from_ca_cert_der(&root.cert_der().to_vec().into(), signer).unwrap();
    let public = rcgen::SubjectPublicKeyInfo::from_der(spki).unwrap();
    swap_all(
        params.signed_by(&public, &issuer).unwrap().der(),
        &from,
        &to,
    )
}

/// Writes `docs/reference/fixtures/mesh-device/device-proof.json` afresh
/// (new keys, new mesh):
/// `cargo test -p pu-core --lib -- --ignored write_device_proof_fixture`.
#[test]
#[ignore = "writes the shared device-proof fixture; run by hand to regenerate it"]
fn write_device_proof_fixture() {
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let key = || {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let spki = p256_spki(pair.public_key().as_ref()).unwrap();
        (pair, spki)
    };
    let root = MeshRoot::generate().unwrap();
    let elsewhere = MeshRoot::generate().unwrap();
    let (tls, tls_spki) = key();
    let (se, se_spki) = key();
    let mut exporter = [0u8; 32];
    SystemRandom::new().fill(&mut exporter).unwrap();
    let mut other = exporter;
    other[0] ^= 1;
    let sign = |pair: &EcdsaKeyPair, message: &[u8]| {
        b64(pair.sign(&SystemRandom::new(), message).unwrap().as_ref())
    };
    let device = |id_key: &[u8], carried: &[u8]| {
        b64(&forged(
            &root,
            MemberKind::Device,
            &member_id_from_spki(MemberKind::Device, id_key),
            &tls_spki,
            carried,
        ))
    };
    let fixture = serde_json::json!({
        "about": "Outcome B2's shared vector (Hub mesh C45, plan §9 ruling 34), owned by the mesh lane. Loaded by pu-core (crates/pu-core/src/mesh/root_tests.rs), the daemon (crates/pu-engine/src/mesh/device_tests.rs) and the iPhone and iPad apps. All bytes are standard base64. Check a certificate at its own not_before. `member_cert_der_b64` chains to `root_cert_der_b64`; it is issued for the device's keychain TLS key and carries its Secure Enclave key's DER SubjectPublicKeyInfo (`se_spki_der_b64`) as the value of one non-critical extension, OID 2.25.31565491684413047661678529808063948213; `member_id` is d- + the first 16 lowercase base32 characters of SHA-256 over that SPKI, not the TLS key's. `exporter_b64` stands for one session's 32-byte RFC 8446 exporter (label EXPORTER-pu-device-se, empty context) and `sig_b64` is the Secure Enclave key's ASN.1 DER ECDSA P-256 SHA-256 signature over it, the `sig` of the device's `{\"type\":\"device_proof\",\"sig\":…}` line. ECDSA signatures are randomized, so check by verifying, not by comparing bytes. Each `refused` row replaces the named fields of the vector and must fail.",
        "root_cert_der_b64": b64(root.cert_der()),
        "member_cert_der_b64": b64(&root.issue_device(&tls_spki, &se_spki).unwrap()),
        "mesh_id": root.mesh_id(),
        "member_id": member_id_from_spki(MemberKind::Device, &se_spki),
        "se_spki_der_b64": b64(&se_spki),
        "exporter_b64": b64(&exporter),
        "sig_b64": sign(&se, &exporter),
        "refused": [
            {"name": "wrong signature", "sig_b64": sign(&tls, &exporter),
             "why": "signed by the TLS key, not the Secure Enclave key"},
            {"name": "signature over a different exporter", "sig_b64": sign(&se, &other),
             "why": "the Secure Enclave key signed another session's exporter"},
            {"name": "replayed on another session", "exporter_b64": b64(&other),
             "why": "the vector's signature checked against another session's exporter"},
            {"name": "repeated extension",
             "member_cert_der_b64": b64(&forged_repeating(&root, &tls_spki, &se_spki, 2)),
             "why": "the Secure Enclave key's extension appears twice"},
            {"name": "malformed extension", "member_cert_der_b64": device(b"not a key", b"not a key"),
             "why": "the extension holds no P-256 SubjectPublicKeyInfo"},
            {"name": "extension on a computer certificate",
             "member_cert_der_b64": b64(&forged(&root, MemberKind::Computer, &member_id_from_spki(MemberKind::Computer, &se_spki), &tls_spki, &se_spki)),
             "why": "only a device's certificate carries a Secure Enclave key"},
            {"name": "member ID from the TLS key", "member_cert_der_b64": device(&tls_spki, &se_spki),
             "why": "the extension is there but the member ID is the TLS key's"},
            {"name": "certificate without the Secure Enclave extension",
             "member_cert_der_b64": b64(&root.issue(MemberKind::Device, &tls_spki).unwrap()),
             "why": "a sound outcome-A device certificate: it carries no Secure Enclave key, so it isn't this B2 device"},
            {"name": "certificate from another mesh",
             "member_cert_der_b64": b64(&elsewhere.issue_device(&tls_spki, &se_spki).unwrap()),
             "why": "the same keys, issued by another mesh's root"},
            {"name": "31-byte exporter", "exporter_b64": b64(&exporter[..31]),
             "why": "an RFC 8446 exporter for a device session is 32 bytes"},
        ],
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference/fixtures/mesh-device/device-proof.json");
    std::fs::write(
        path,
        format!("{}\n", serde_json::to_string_pretty(&fixture).unwrap()),
    )
    .unwrap();
}

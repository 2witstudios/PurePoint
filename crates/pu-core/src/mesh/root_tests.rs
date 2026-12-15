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
fn given_the_recovery_key_should_restore_the_root_and_refuse_a_typo_or_another_mesh() {
    let root = MeshRoot::generate().unwrap();
    let key = root.recovery_key().unwrap();
    assert!(key.split('-').all(|group| group.len() <= 5), "{key}");
    let restored = MeshRoot::recover(&key.to_lowercase(), root.cert_der()).unwrap();
    assert_eq!(restored.mesh_id(), root.mesh_id());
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

/// The shared B2 vector (ruling 34), checked by pu-core here, by the daemon
/// (`pu-engine` `mesh::device` tests) and by the phone apps.
const B2_FIXTURE: &str = include_str!("../../../../docs/reference/fixtures/mesh-device/b2.json");

fn fixture_bytes(value: &serde_json::Value, key: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(value[key].as_str().unwrap_or_else(|| panic!("{key}")))
        .unwrap()
}

/// Ruling 34's shared vector: the B2 certificate names the member by the
/// Secure Enclave key it carries, the A certificate by its TLS key, the
/// forged ones are refused, and the valid proof's signature is the Secure
/// Enclave key's over the exporter bytes.
#[test]
fn given_the_shared_b2_vector_should_verify_as_it_says() {
    let fixture: serde_json::Value = serde_json::from_str(B2_FIXTURE).unwrap();
    let now = fixture["now"].as_i64().unwrap();
    let mesh_id = fixture["mesh_id"].as_str().unwrap();
    let root = fixture_bytes(&fixture, "root_cert_der_b64");
    let tls_spki = fixture_bytes(&fixture, "tls_spki_der_b64");
    let se_spki = fixture_bytes(&fixture, "se_spki_der_b64");
    assert_eq!(mesh_id_of_root(&root).unwrap(), mesh_id);
    assert_eq!(fixture["extension_oid"], SE_SPKI_OID);
    assert_eq!(
        fixture["extension_oid_der_hex"],
        hex(&oid_der(&SE_SPKI_ARCS))
    );

    let b2 = verify_member(
        &root,
        &fixture_bytes(&fixture, "b2_cert_der_b64"),
        mesh_id,
        now,
    )
    .unwrap();
    assert_eq!(b2.member_id, fixture["b2_member_id"]);
    assert_eq!(
        b2.member_id,
        member_id_from_spki(MemberKind::Device, &se_spki)
    );
    assert_eq!(b2.spki, tls_spki);
    assert_eq!(b2.se_spki.as_deref(), Some(se_spki.as_slice()));
    let a = verify_member(
        &root,
        &fixture_bytes(&fixture, "a_cert_der_b64"),
        mesh_id,
        now,
    )
    .unwrap();
    assert_eq!(a.member_id, fixture["a_member_id"]);
    assert_eq!(
        a.member_id,
        member_id_from_spki(MemberKind::Device, &tls_spki)
    );
    assert_eq!(a.se_spki, None);

    for case in fixture["refused_certs"].as_array().unwrap() {
        let error = verify_member(&root, &fixture_bytes(case, "cert_der_b64"), mesh_id, now)
            .unwrap_err()
            .to_string();
        let expected = match case["reason"].as_str().unwrap() {
            "member_id" => "not its key's",
            "kind" => "only a device",
            "key" => "not a P-256",
            other => panic!("{other}"),
        };
        assert!(error.contains(expected), "{}: {error}", case["name"]);
    }

    let exporter = (0..32)
        .map(|i| {
            u8::from_str_radix(
                &fixture["exporter_hex"].as_str().unwrap()[2 * i..2 * i + 2],
                16,
            )
            .unwrap()
        })
        .collect::<Vec<u8>>();
    let line: serde_json::Value =
        serde_json::from_str(fixture["proof_line"].as_str().unwrap().trim_end()).unwrap();
    let sig = fixture_bytes(&line, "sig");
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, p256_point(&se_spki).unwrap())
        .verify(&exporter, &sig)
        .expect("the Secure Enclave key signed the exporter");
    assert!(
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, p256_point(&tls_spki).unwrap())
            .verify(&exporter, &sig)
            .is_err()
    );
}

/// Writes `docs/reference/fixtures/mesh-device/b2.json` afresh (new keys,
/// new mesh): `cargo test -p pu-core --lib -- --ignored write_b2_fixture`.
#[test]
#[ignore = "writes the shared B2 fixture; run by hand to regenerate it"]
fn write_b2_fixture() {
    use base64::Engine as _;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let key = || {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let spki = p256_spki(pair.public_key().as_ref()).unwrap();
        (pair, spki, pkcs8.as_ref().to_vec())
    };
    let root = MeshRoot::generate().unwrap();
    let (tls, tls_spki, tls_pkcs8) = key();
    let (se, se_spki, se_pkcs8) = key();
    let mut exporter = [0u8; 32];
    SystemRandom::new().fill(&mut exporter).unwrap();
    let sign = |pair: &EcdsaKeyPair, message: &[u8]| {
        b64(pair.sign(&SystemRandom::new(), message).unwrap().as_ref())
    };
    let line = |value: serde_json::Value| format!("{value}\n");
    let proof = |sig: String| line(serde_json::json!({"type": "device_proof", "sig": sig}));
    let mut other = exporter;
    other[0] ^= 1;
    let b2_id = member_id_from_spki(MemberKind::Device, &se_spki);
    let fixture = serde_json::json!({
        "about": "Outcome B2's shared vector (Hub mesh C45, plan §9 ruling 34), owned by the mesh lane. Loaded by pu-core (crates/pu-core/src/mesh/root_tests.rs), the daemon (crates/pu-engine/src/mesh/device_tests.rs) and the iPhone and iPad apps. Check everything at `now` (Unix seconds). All bytes are standard base64 unless named _hex. Under B2 the device's member certificate (`b2_cert_der_b64`, chaining to `root_cert_der_b64`) is for its keychain TLS key (`tls_spki_der_b64`) and carries its Secure Enclave key's DER SubjectPublicKeyInfo (`se_spki_der_b64`) as the value of a non-critical extension with OID `extension_oid` (DER `extension_oid_der_hex`, tag and length included); the member ID (`b2_member_id`) is d- + the first 16 lowercase base32 characters of SHA-256 over that SPKI, not the TLS key's. `a_cert_der_b64` is an outcome A certificate for the TLS key alone (no extension; `a_member_id` from the TLS key). `refused_certs` must not verify: `member_id` (the extension is there but the ID is the TLS key's), `kind` (a computer certificate carrying the extension), `key` (the extension holds no P-256 SPKI). After the TLS handshake and before GET /v1, a B2 device writes `proof_line`: compact JSON and a newline, `sig` the Secure Enclave key's ASN.1 DER ECDSA P-256 SHA-256 signature over the session's 32-byte RFC 8446 exporter, label `exporter_label`, empty context; here `exporter_hex` stands for one session's exporter. ECDSA signatures are randomized, so check by verifying, not by comparing bytes. `refused_proofs` must be refused with `reason`: `signature` (another key, or other exporter bytes) or `malformed` (not that one JSON object, or `sig` not base64). The test keys' PKCS#8 are included for tests only.",
        "now": OffsetDateTime::now_utc().unix_timestamp(),
        "mesh_id": root.mesh_id(),
        "root_cert_der_b64": b64(root.cert_der()),
        "extension_oid": SE_SPKI_OID,
        "extension_oid_der_hex": hex(&oid_der(&SE_SPKI_ARCS)),
        "tls_spki_der_b64": b64(&tls_spki),
        "tls_pkcs8_b64": b64(&tls_pkcs8),
        "se_spki_der_b64": b64(&se_spki),
        "se_pkcs8_b64": b64(&se_pkcs8),
        "b2_cert_der_b64": b64(&root.issue_device(&tls_spki, &se_spki).unwrap()),
        "b2_member_id": b2_id,
        "a_cert_der_b64": b64(&root.issue(MemberKind::Device, &tls_spki).unwrap()),
        "a_member_id": member_id_from_spki(MemberKind::Device, &tls_spki),
        "refused_certs": [
            {"name": "the member ID is the TLS key's", "reason": "member_id",
             "cert_der_b64": b64(&forged(&root, MemberKind::Device, &member_id_from_spki(MemberKind::Device, &tls_spki), &tls_spki, &se_spki))},
            {"name": "a computer certificate carrying the extension", "reason": "kind",
             "cert_der_b64": b64(&forged(&root, MemberKind::Computer, &member_id_from_spki(MemberKind::Computer, &se_spki), &tls_spki, &se_spki))},
            {"name": "the extension holds no P-256 key", "reason": "key",
             "cert_der_b64": b64(&forged(&root, MemberKind::Device, &member_id_from_spki(MemberKind::Device, b"not a key"), &tls_spki, b"not a key"))},
        ],
        "exporter_label": "EXPORTER-pu-device-se",
        "exporter_hex": hex(&exporter),
        "proof_line": proof(sign(&se, &exporter)),
        "refused_proofs": [
            {"name": "signed by the TLS key", "reason": "signature", "line": proof(sign(&tls, &exporter))},
            {"name": "over another session's exporter", "reason": "signature", "line": proof(sign(&se, &other))},
            {"name": "another type", "reason": "malformed",
             "line": line(serde_json::json!({"type": "device_hello", "sig": sign(&se, &exporter)}))},
            {"name": "an unknown field", "reason": "malformed",
             "line": line(serde_json::json!({"type": "device_proof", "sig": sign(&se, &exporter), "key": "x"}))},
            {"name": "sig not base64", "reason": "malformed", "line": proof("not base64!".into())},
            {"name": "not JSON (a GET first)", "reason": "malformed", "line": "GET /v1 HTTP/1.1\r\n"},
        ],
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference/fixtures/mesh-device/b2.json");
    std::fs::write(
        path,
        format!("{}\n", serde_json::to_string_pretty(&fixture).unwrap()),
    )
    .unwrap();
}

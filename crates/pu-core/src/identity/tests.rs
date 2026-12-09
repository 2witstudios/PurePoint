use std::path::Path;

use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};

use super::*;

thread_local! {
    /// Makes the next [`reenrol`] on this thread stop once the keys are gone.
    pub(super) static STOP_REENROL_AFTER_KEYS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// A fixed SPKI: the P-256 prefix around the point `04 01 02 … 40`.
fn sample_spki() -> Vec<u8> {
    let mut point = vec![0x04];
    point.extend(1..=64u8);
    p256_spki(&point).unwrap()
}

fn verify(key: &dyn MachineIdentity, message: &[u8], signature: &[u8]) {
    let point = p256_point(key.public_key_spki()).expect("a P-256 SPKI");
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
        .verify(message, signature)
        .expect("the signature verifies against the machine's public key");
}

fn key_path(pu_dir: &Path, backend: Backend) -> PathBuf {
    identity_dir(pu_dir).join(backend.key_file_name())
}

fn assert_reenrolment(result: Result<Box<dyn MachineIdentity>, IdentityError>, machine_id: &str) {
    match result {
        Err(IdentityError::ReenrolmentRequired { machine_id: id, .. }) => {
            assert_eq!(id, machine_id)
        }
        other => panic!("expected ReenrolmentRequired, got {other:?}"),
    }
}

// --- derivation -------------------------------------------------------------

#[test]
fn given_an_spki_should_derive_m_plus_16_base32_chars_of_its_sha256() {
    // Independently: base64.b32encode(sha256(spki)).lower()[:16].
    assert_eq!(machine_id_from_spki(&sample_spki()), "m-cvmlefwxx7jt253v");
    assert!(is_machine_id(&machine_id_from_spki(&sample_spki())));
}

#[test]
fn given_rfc4648_vectors_should_encode_lowercase_base32() {
    assert_eq!(base32_lower(b""), "");
    assert_eq!(base32_lower(b"f"), "my");
    assert_eq!(base32_lower(b"foobar"), "mzxw6ytboi");
}

#[test]
fn given_a_different_key_should_derive_a_different_id() {
    let mut other = sample_spki();
    *other.last_mut().unwrap() ^= 1;
    assert_ne!(
        machine_id_from_spki(&other),
        machine_id_from_spki(&sample_spki())
    );
}

#[test]
fn given_ids_of_the_wrong_shape_should_not_be_machine_ids() {
    for id in [
        "",
        "m-",
        "m-CVMLEFWXX7JT253V",
        "m-cvmlefwxx7jt253",
        "p-cvmlefwxx7jt253v",
        "m-cvmlefwxx7jt2531",
    ] {
        assert!(!is_machine_id(id), "{id}");
    }
}

#[test]
fn given_a_point_should_round_trip_through_spki() {
    let spki = sample_spki();
    assert_eq!(spki.len(), 91);
    assert_eq!(
        p256_point(&spki).unwrap()[1..],
        (1..=64u8).collect::<Vec<_>>()[..]
    );
    assert!(p256_spki(&[0x04; 64]).is_err());
    assert!(p256_spki(&[0x02; 65]).is_err());
}

#[test]
fn given_a_raw_signature_should_convert_to_a_der_signature_that_verifies() {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    // Enough signatures that some r or s has its high bit set or a leading zero.
    for i in 0..64u8 {
        let message = [i; 7];
        let raw = pair.sign(&rng, &message).unwrap();
        let der = ecdsa_raw_to_der(raw.as_ref()).unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, pair.public_key().as_ref())
            .verify(&message, &der)
            .unwrap();
    }
    assert!(ecdsa_raw_to_der(&[1, 2, 3]).is_err());
}

#[test]
fn given_backend_choices_should_parse_only_platform_and_file() {
    assert_eq!(BackendChoice::parse(None).unwrap(), BackendChoice::Platform);
    assert_eq!(
        BackendChoice::parse(Some("")).unwrap(),
        BackendChoice::Platform
    );
    assert_eq!(
        BackendChoice::parse(Some("platform")).unwrap(),
        BackendChoice::Platform
    );
    assert_eq!(
        BackendChoice::parse(Some("file")).unwrap(),
        BackendChoice::File
    );
    assert!(matches!(
        BackendChoice::parse(Some("tpm")),
        Err(IdentityError::InvalidChoice(_))
    ));
}

#[test]
fn given_this_platform_should_pick_its_hardware_store_and_file_only_on_other_platforms() {
    let expected = if cfg!(target_os = "macos") {
        Backend::SecureEnclave
    } else if cfg!(windows) {
        Backend::Tpm
    } else {
        Backend::File
    };
    assert_eq!(Backend::platform(), expected);
    assert_eq!(BackendChoice::File.backend(), Backend::File);
}

// --- persistence (file backend) --------------------------------------------

#[test]
fn given_a_new_install_should_enrol_a_file_key_bound_to_the_install_id() {
    let pu = tempfile::tempdir().unwrap();
    let key = open(pu.path(), BackendChoice::File).unwrap();
    assert_eq!(key.backend(), Backend::File);
    assert!(is_machine_id(&key.machine_id()));

    let record = read_record(pu.path()).unwrap().unwrap();
    assert_eq!(record.machine_id, key.machine_id());
    assert_eq!(record.backend, Backend::File);
    let install_id =
        std::fs::read_to_string(crate::install_id::install_id_path(pu.path())).unwrap();
    assert_eq!(
        record.install_id,
        install_id.trim(),
        "reuses ~/.pu/install-id"
    );
    assert!(key_path(pu.path(), Backend::File).is_file());

    let message = b"pair with me";
    verify(key.as_ref(), message, &key.sign(message).unwrap());
}

#[cfg(unix)]
#[test]
fn given_an_enrolment_should_keep_the_key_and_record_private() {
    use std::os::unix::fs::PermissionsExt;
    let pu = tempfile::tempdir().unwrap();
    open(pu.path(), BackendChoice::File).unwrap();
    let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(key_path(pu.path(), Backend::File)), 0o600);
    assert_eq!(mode(record_path(pu.path())), 0o600);
    assert_eq!(mode(identity_dir(pu.path())), 0o700);
}

#[cfg(unix)]
#[test]
fn given_a_key_file_readable_by_others_should_refuse_it() {
    use std::os::unix::fs::PermissionsExt;
    let pu = tempfile::tempdir().unwrap();
    open(pu.path(), BackendChoice::File).unwrap();
    let path = key_path(pu.path(), Backend::File);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(open(pu.path(), BackendChoice::File).is_err());
}

#[test]
fn given_a_restart_should_open_the_same_identity() {
    let pu = tempfile::tempdir().unwrap();
    let first = open(pu.path(), BackendChoice::File).unwrap();
    let second = open(pu.path(), BackendChoice::File).unwrap();
    assert_eq!(first.machine_id(), second.machine_id());
    assert_eq!(first.public_key_spki(), second.public_key_spki());
    // The choice only applies to a new enrolment.
    let platform = open(pu.path(), BackendChoice::Platform).unwrap();
    assert_eq!(platform.machine_id(), first.machine_id());
    assert_eq!(platform.backend(), Backend::File);
}

#[test]
fn given_concurrent_first_opens_should_agree_on_one_identity() {
    let pu = tempfile::tempdir().unwrap();
    let ids: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| open(pu.path(), BackendChoice::File).unwrap().machine_id()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(ids.iter().all(|id| id == &ids[0]), "{ids:?}");
}

#[test]
fn given_a_lost_key_should_require_reenrolment_rather_than_make_a_new_identity() {
    let pu = tempfile::tempdir().unwrap();
    let id = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    std::fs::remove_file(key_path(pu.path(), Backend::File)).unwrap();
    assert_reenrolment(open(pu.path(), BackendChoice::File), &id);
    assert_reenrolment(open(pu.path(), BackendChoice::File), &id);
    assert!(
        !key_path(pu.path(), Backend::File).exists(),
        "no new key was made"
    );
    assert_eq!(read_record(pu.path()).unwrap().unwrap().machine_id, id);
}

#[test]
fn given_a_replaced_key_should_require_reenrolment() {
    let pu = tempfile::tempdir().unwrap();
    let id = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    let path = key_path(pu.path(), Backend::File);
    std::fs::remove_file(&path).unwrap();
    file_key::create(&path).unwrap();
    assert_reenrolment(open(pu.path(), BackendChoice::File), &id);
}

#[test]
fn given_an_identity_copied_to_another_install_should_require_reenrolment() {
    let pu = tempfile::tempdir().unwrap();
    let id = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    let install = crate::install_id::install_id_path(pu.path());
    std::fs::remove_file(&install).unwrap();
    std::fs::write(&install, "another-install\n").unwrap();
    assert_reenrolment(open(pu.path(), BackendChoice::File), &id);
}

#[test]
fn given_an_explicit_reenrolment_should_make_a_new_identity_and_retire_the_old_record() {
    let pu = tempfile::tempdir().unwrap();
    let old = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    std::fs::remove_file(key_path(pu.path(), Backend::File)).unwrap();
    let new = reenrol(pu.path(), BackendChoice::File).unwrap();
    assert_ne!(new.machine_id(), old);
    assert_eq!(
        open(pu.path(), BackendChoice::File).unwrap().machine_id(),
        new.machine_id()
    );
    let retired: Vec<_> = std::fs::read_dir(identity_dir(pu.path()))
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("machine.json.retired-"))
        .collect();
    assert_eq!(retired.len(), 1, "{retired:?}");
}

#[test]
fn given_a_key_left_without_a_record_should_adopt_it() {
    let pu = tempfile::tempdir().unwrap();
    crate::private_fs::create_private_dir(&identity_dir(pu.path())).unwrap();
    let orphan = file_key::create(&key_path(pu.path(), Backend::File)).unwrap();
    let key = open(pu.path(), BackendChoice::File).unwrap();
    assert_eq!(key.machine_id(), orphan.machine_id());
}

#[test]
fn given_a_corrupt_record_should_refuse_rather_than_reenrol() {
    let pu = tempfile::tempdir().unwrap();
    open(pu.path(), BackendChoice::File).unwrap();
    let record = record_path(pu.path());
    std::fs::remove_file(&record).unwrap();
    write_new_private(&record, b"{not json").unwrap();
    assert!(matches!(
        open(pu.path(), BackendChoice::File),
        Err(IdentityError::Corrupt(_))
    ));
}

#[test]
fn given_no_enrolment_should_read_no_record() {
    let pu = tempfile::tempdir().unwrap();
    assert!(read_record(pu.path()).unwrap().is_none());
}

// --- the platform store -----------------------------------------------------

#[test]
fn given_an_unavailable_store_should_fall_back_to_the_file_key_only_on_macos_policy() {
    assert_eq!(policy_fallback(Backend::SecureEnclave), Some(Backend::File));
    assert_eq!(policy_fallback(Backend::Tpm), None);
    assert_eq!(policy_fallback(Backend::File), None);
}

#[test]
fn given_an_enrolment_should_write_the_c10_record_shape() {
    let pu = tempfile::tempdir().unwrap();
    let key = open(pu.path(), BackendChoice::File).unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record_path(pu.path())).unwrap()).unwrap();
    let fields: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut sorted = fields.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ["backend", "install_id", "machine_id", "spki"]);
    assert_eq!(json["backend"], "file");
    assert_eq!(json["machine_id"], key.machine_id());
    assert_eq!(
        serde_json::to_value(Backend::SecureEnclave).unwrap(),
        "secure-enclave"
    );
    assert_eq!(serde_json::to_value(Backend::Tpm).unwrap(), "tpm");
}

/// macOS: an enclave key, or the file key by policy when the enclave is
/// unavailable (D-H25), recorded as such. Windows: a TPM key, or (no TPM, as on
/// CI virtual machines) an explicit error that leaves no file key or record.
/// Elsewhere: the file key.
#[test]
fn given_the_platform_store_should_enrol_in_hardware_or_by_recorded_policy() {
    let pu = tempfile::tempdir().unwrap();
    match open(pu.path(), BackendChoice::Platform) {
        Ok(key) => {
            let allowed = [
                Some(Backend::platform()),
                policy_fallback(Backend::platform()),
            ];
            assert!(
                allowed.contains(&Some(key.backend())),
                "{:?}",
                key.backend()
            );
            eprintln!("platform enrolment used the {} store", key.backend());
            let message = b"platform key";
            verify(key.as_ref(), message, &key.sign(message).unwrap());
            let reopened = open(pu.path(), BackendChoice::Platform).unwrap();
            assert_eq!(reopened.machine_id(), key.machine_id());
            assert_eq!(
                read_record(pu.path()).unwrap().unwrap().backend,
                key.backend()
            );
            #[cfg(windows)]
            tpm::delete(&key_path(pu.path(), Backend::Tpm)).unwrap();
        }
        Err(IdentityError::Unavailable { backend, reason }) => {
            assert_eq!(backend, Backend::platform());
            assert_eq!(
                policy_fallback(backend),
                None,
                "this store has a policy fallback"
            );
            eprintln!("{backend} unavailable here: {reason}");
            assert!(read_record(pu.path()).unwrap().is_none());
            assert!(
                !key_path(pu.path(), Backend::File).exists(),
                "no silent file key"
            );
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}
#[test]
fn given_open_existing_should_load_an_enrolment_but_never_make_one() {
    let pu = tempfile::tempdir().unwrap();
    assert!(open_existing(pu.path()).unwrap().is_none());
    assert!(read_record(pu.path()).unwrap().is_none());
    let id = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    assert_eq!(open_existing(pu.path()).unwrap().unwrap().machine_id(), id);
    std::fs::remove_file(key_path(pu.path(), Backend::File)).unwrap();
    assert!(matches!(
        open_existing(pu.path()),
        Err(IdentityError::ReenrolmentRequired { .. })
    ));
}

/// P0 gate A9: a reenrolment that stops after removing the key leaves a
/// record with no key, which needs reenrolment; the old identity is never
/// adopted again.
#[test]
fn given_a_reenrolment_that_stops_part_way_should_never_bring_back_the_old_identity() {
    let pu = tempfile::tempdir().unwrap();
    let old = open(pu.path(), BackendChoice::File).unwrap().machine_id();
    STOP_REENROL_AFTER_KEYS.with(|stop| stop.set(true));
    assert!(reenrol(pu.path(), BackendChoice::File).is_err());
    assert_reenrolment(open(pu.path(), BackendChoice::File), &old);
    let new = reenrol(pu.path(), BackendChoice::File).unwrap();
    assert_ne!(new.machine_id(), old);
}

/// P0 gate A10: key and record files are written through a synced temp file
/// in the same directory and linked into place, never over an existing file;
/// temp files a stopped write left are removed under the enrol lock.
#[test]
fn given_a_private_write_should_never_replace_a_file_or_leave_its_temp_behind() {
    let pu = tempfile::tempdir().unwrap();
    let dir = identity_dir(pu.path());
    crate::private_fs::create_private_dir(&dir).unwrap();
    let path = dir.join("machine.json");
    write_new_private(&path, b"first").unwrap();
    let again = write_new_private(&path, b"second").unwrap_err();
    assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&path).unwrap(), b"first");

    let stale = dir.join(format!(".machine.key{TEMP_MARK}left"));
    std::fs::write(&stale, b"half").unwrap();
    drop(lock(&dir).unwrap());
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(TEMP_MARK))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

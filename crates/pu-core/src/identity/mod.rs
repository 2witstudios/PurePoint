//! The machine identity (Hub mesh MESH-ID): one P-256 key per daemon install,
//! kept outside every repository and non-exportable where the hardware allows.
//!
//! - macOS: a Secure Enclave key. Its token blob (usable only by this Mac's
//!   enclave) is kept in `~/.pu/identity/machine-key.se`; no keychain entry, so
//!   no signing entitlement is needed.
//! - Windows: a TPM key through CNG (Microsoft Platform Crypto Provider). Its
//!   key name is kept in `~/.pu/identity/machine-key.tpm`.
//! - Linux and every other platform: a PKCS#8 file, `~/.pu/identity/machine-key.p8`,
//!   mode 0600. (A TPM backend for Linux may come later.)
//!
//! Every platform can use the file key when asked: [`BackendChoice::File`]
//! (`PU_MACHINE_KEY=file`). Otherwise the file key is used only by recorded
//! policy ([`policy_fallback`]): a Mac without a usable enclave enrols the file
//! key, and `machine.json` and `pu status` say `file` (D-H25). A Windows
//! computer without a TPM is an error. Nothing falls back silently, and an
//! enrolled identity never moves to another store.
//!
//! The machine ID is `m-` + the first 16 lowercase base32 characters of the
//! SHA-256 of the key's DER SubjectPublicKeyInfo ([`machine_id_from_spki`]). It
//! depends only on the key, so renames and address changes keep it. The
//! enrolment record (`~/.pu/identity/machine.json`) binds the key to the
//! install ID (`~/.pu/install-id`, see [`crate::install_id`]); a lost or
//! replaced key, or a record copied from another install, is an explicit
//! re-enrolment error ([`IdentityError::ReenrolmentRequired`]), never a new
//! identity. [`reenrol`] is the one explicit way to make a new key.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod file_key;
mod memory_key;
pub use memory_key::MemoryKey;
#[cfg(target_os = "macos")]
mod secure_enclave;
#[cfg(windows)]
mod tpm;

#[cfg(test)]
mod tests;

/// Every machine ID starts with this.
pub const MACHINE_ID_PREFIX: &str = "m-";
/// Base32 characters of the SPKI hash kept in a machine ID.
pub const MACHINE_ID_HASH_LEN: usize = 16;
/// The environment variable that picks the key store at enrolment.
pub const BACKEND_ENV: &str = "PU_MACHINE_KEY";

/// `m-` + the first 16 lowercase base32 (RFC 4648) characters of SHA-256 over
/// the DER SubjectPublicKeyInfo.
pub fn machine_id_from_spki(spki: &[u8]) -> String {
    let digest = Sha256::digest(spki);
    let mut encoded = base32_lower(&digest);
    encoded.truncate(MACHINE_ID_HASH_LEN);
    format!("{MACHINE_ID_PREFIX}{encoded}")
}

/// Whether `id` has the shape of a machine ID.
pub fn is_machine_id(id: &str) -> bool {
    id.strip_prefix(MACHINE_ID_PREFIX).is_some_and(|hash| {
        hash.len() == MACHINE_ID_HASH_LEN
            && hash
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    })
}

/// Lowercase RFC 4648 base32 without padding. Machine IDs and the engine
/// state IDs (`i-`, `r-`, `w-`) share it.
pub fn base32_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// The DER SubjectPublicKeyInfo prefix of an uncompressed P-256 point
/// (id-ecPublicKey, prime256v1, BIT STRING of 66 bytes).
const P256_SPKI_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// The DER SubjectPublicKeyInfo of an uncompressed P-256 point (`04 || X || Y`).
pub fn p256_spki(point: &[u8]) -> Result<Vec<u8>, IdentityError> {
    if point.len() != 65 || point[0] != 0x04 {
        return Err(IdentityError::Corrupt(format!(
            "not an uncompressed P-256 point ({} bytes)",
            point.len()
        )));
    }
    let mut spki = Vec::with_capacity(P256_SPKI_PREFIX.len() + point.len());
    spki.extend_from_slice(&P256_SPKI_PREFIX);
    spki.extend_from_slice(point);
    Ok(spki)
}

/// The uncompressed point inside a P-256 SubjectPublicKeyInfo.
pub fn p256_point(spki: &[u8]) -> Option<&[u8]> {
    spki.strip_prefix(&P256_SPKI_PREFIX[..])
        .filter(|point| point.len() == 65 && point[0] == 0x04)
}

/// An ASN.1 DER ECDSA signature from a raw `r || s` (as CNG returns it).
pub fn ecdsa_raw_to_der(raw: &[u8]) -> Result<Vec<u8>, IdentityError> {
    if raw.is_empty() || !raw.len().is_multiple_of(2) || raw.len() > 132 {
        return Err(IdentityError::Corrupt(format!(
            "not a raw ECDSA signature ({} bytes)",
            raw.len()
        )));
    }
    let (r, s) = raw.split_at(raw.len() / 2);
    let integer = |value: &[u8]| {
        let start = value
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(value.len() - 1);
        let value = &value[start..];
        let mut out = vec![0x02];
        let pad = value[0] & 0x80 != 0;
        out.push((value.len() + usize::from(pad)) as u8);
        if pad {
            out.push(0);
        }
        out.extend_from_slice(value);
        out
    };
    let (r, s) = (integer(r), integer(s));
    let mut der = vec![0x30, (r.len() + s.len()) as u8];
    der.extend(r);
    der.extend(s);
    Ok(der)
}

/// Where a machine key lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    /// A 0600 PKCS#8 file in `~/.pu/identity/`.
    File,
    /// The macOS Secure Enclave.
    SecureEnclave,
    /// A TPM, through CNG on Windows.
    Tpm,
}

impl Backend {
    /// The file in the identity directory that holds this backend's key material
    /// (the key itself, or a handle that only the hardware can use).
    pub fn key_file_name(self) -> &'static str {
        match self {
            Backend::File => "machine-key.p8",
            Backend::SecureEnclave => "machine-key.se",
            Backend::Tpm => "machine-key.tpm",
        }
    }

    /// This platform's own key store: what [`BackendChoice::Platform`] enrols.
    pub fn platform() -> Backend {
        if cfg!(target_os = "macos") {
            Backend::SecureEnclave
        } else if cfg!(windows) {
            Backend::Tpm
        } else {
            Backend::File
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Backend::File => "file",
            Backend::SecureEnclave => "secure-enclave",
            Backend::Tpm => "tpm",
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which key store a new enrolment uses. An existing enrolment always keeps
/// the store it was made in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendChoice {
    /// [`Backend::platform`]; an error if that hardware is unavailable.
    #[default]
    Platform,
    /// The file key, chosen explicitly.
    File,
}

impl BackendChoice {
    /// Reads `PU_MACHINE_KEY`: unset, empty or `platform` → [`Self::Platform`];
    /// `file` → [`Self::File`]; anything else is an error.
    pub fn from_env() -> Result<Self, IdentityError> {
        Self::parse(std::env::var(BACKEND_ENV).ok().as_deref())
    }

    pub fn parse(value: Option<&str>) -> Result<Self, IdentityError> {
        match value.map(str::trim) {
            None | Some("") | Some("platform") => Ok(Self::Platform),
            Some("file") => Ok(Self::File),
            Some(other) => Err(IdentityError::InvalidChoice(other.to_owned())),
        }
    }

    fn backend(self) -> Backend {
        match self {
            Self::Platform => Backend::platform(),
            Self::File => Backend::File,
        }
    }
}

/// A machine key: its public half, and signing with the private half, which
/// never leaves its store.
pub trait MachineIdentity: Send + Sync + fmt::Debug {
    fn backend(&self) -> Backend;
    /// The public key as DER SubjectPublicKeyInfo.
    fn public_key_spki(&self) -> &[u8];
    /// An ECDSA P-256 SHA-256 signature over `message`, ASN.1 DER.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError>;

    fn machine_id(&self) -> String {
        machine_id_from_spki(self.public_key_spki())
    }
}

/// `~/.pu/identity/machine.json` (contract C10): what was enrolled, and for
/// which install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRecord {
    pub machine_id: String,
    pub backend: Backend,
    /// The DER SubjectPublicKeyInfo, standard base64.
    pub spki: String,
    /// The install ID (`~/.pu/install-id`) this key belongs to.
    pub install_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error(
        "the {backend} machine key store is unavailable: {reason}. Set {BACKEND_ENV}=file to enrol a file key instead"
    )]
    Unavailable { backend: Backend, reason: String },
    #[error(
        "machine identity {machine_id} needs explicit re-enrolment: {reason}. The old identity cannot be recovered; a new one must be trusted again by its peers"
    )]
    ReenrolmentRequired { machine_id: String, reason: String },
    #[error("invalid {BACKEND_ENV} value {0:?}: use `platform` or `file`")]
    InvalidChoice(String),
    #[error("machine identity is corrupt: {0}")]
    Corrupt(String),
    #[error("machine key operation failed: {0}")]
    Key(String),
    #[error("machine identity I/O: {0}")]
    Io(#[from] io::Error),
}

/// `~/.pu/identity` for the daemon whose state lives in `pu_dir`.
pub fn identity_dir(pu_dir: &Path) -> PathBuf {
    pu_dir.join("identity")
}

/// The enrolment record's path.
pub fn record_path(pu_dir: &Path) -> PathBuf {
    identity_dir(pu_dir).join("machine.json")
}

/// The enrolment record, if this install has one. Reads only: for clients
/// that show the ID without holding the key.
pub fn read_record(pu_dir: &Path) -> Result<Option<IdentityRecord>, IdentityError> {
    let path = record_path(pu_dir);
    let mut file = match crate::private_fs::open_private_no_follow(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let record: IdentityRecord = serde_json::from_str(&text)
        .map_err(|e| IdentityError::Corrupt(format!("{}: {e}", path.display())))?;
    if !is_machine_id(&record.machine_id) {
        return Err(IdentityError::Corrupt(format!(
            "{}: invalid machine id {:?}",
            path.display(),
            record.machine_id
        )));
    }
    Ok(Some(record))
}

/// This install's machine identity: the enrolled key, or a new enrolment in
/// `choice`'s store when there is none. The install ID is read (or created) at
/// `~/.pu/install-id`, the same file that keys local-only project IDs.
pub fn open(
    pu_dir: &Path,
    choice: BackendChoice,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    let install_id =
        crate::install_id::load_or_create(&crate::install_id::install_id_path(pu_dir))?;
    let dir = identity_dir(pu_dir);
    crate::private_fs::create_private_dir(&dir)?;
    let _lock = lock(&dir)?;
    if let Some(record) = read_record(pu_dir)? {
        return load_enrolled(&dir, &record, &install_id);
    }
    enrol_choice(pu_dir, &dir, choice, &install_id)
}

/// The enrolled identity, without enrolling one when there is none: for
/// daemons that should use an identity but not create it (test and
/// development daemons on their own sockets).
pub fn open_existing(pu_dir: &Path) -> Result<Option<Box<dyn MachineIdentity>>, IdentityError> {
    let Some(record) = read_record(pu_dir)? else {
        return Ok(None);
    };
    let install_id =
        crate::install_id::load_or_create(&crate::install_id::install_id_path(pu_dir))?;
    load_enrolled(&identity_dir(pu_dir), &record, &install_id).map(Some)
}

/// Retires the current enrolment and enrols a new key: the one explicit way to
/// change this machine's ID. The old key material is removed first, then the
/// old record is kept beside the new one as `machine.json.retired-<time>`. A
/// reenrolment that stops between the two leaves a record with no key, which
/// needs reenrolment again; never a key with no record, which the next open
/// would adopt as the old identity (P0 gate A9).
pub fn reenrol(
    pu_dir: &Path,
    choice: BackendChoice,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    let install_id =
        crate::install_id::load_or_create(&crate::install_id::install_id_path(pu_dir))?;
    let dir = identity_dir(pu_dir);
    crate::private_fs::create_private_dir(&dir)?;
    let _lock = lock(&dir)?;
    for backend in [Backend::File, Backend::SecureEnclave, Backend::Tpm] {
        remove_key(&dir, backend)?;
    }
    crate::private_fs::sync_dir(&dir)?;
    #[cfg(test)]
    if tests::STOP_REENROL_AFTER_KEYS.with(std::cell::Cell::take) {
        return Err(IdentityError::Key("stopped after removing the keys".into()));
    }
    let record = record_path(pu_dir);
    if record.exists() {
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
        std::fs::rename(&record, dir.join(format!("machine.json.retired-{stamp}")))?;
        crate::private_fs::sync_dir(&dir)?;
    }
    enrol_choice(pu_dir, &dir, choice, &install_id)
}

/// Enrols in `choice`'s store. Where [`policy_fallback`] allows it, an
/// unavailable hardware store falls back to the file key by policy: the record
/// then says `backend: "file"`, and status shows it.
fn enrol_choice(
    pu_dir: &Path,
    dir: &Path,
    choice: BackendChoice,
    install_id: &str,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    match enrol(pu_dir, dir, choice.backend(), install_id) {
        Err(IdentityError::Unavailable { backend, reason })
            if choice == BackendChoice::Platform
                && policy_fallback(backend) == Some(Backend::File) =>
        {
            tracing::warn!(%backend, %reason, "hardware machine key unavailable; using the file key by policy (D-H25)");
            enrol(pu_dir, dir, Backend::File, install_id)
        }
        other => other,
    }
}

/// The store a platform enrolment falls back to when `backend` is unavailable.
/// macOS: the file key (D-H25: the cargo-built daemon may lack the enclave;
/// MESH-ISSUE.6 tracks moving every Mac to it). Windows: none; a missing TPM is
/// an error unless `PU_MACHINE_KEY=file` is set.
pub fn policy_fallback(backend: Backend) -> Option<Backend> {
    match backend {
        Backend::SecureEnclave => Some(Backend::File),
        Backend::Tpm | Backend::File => None,
    }
}

/// One enrolment at a time per identity directory. Temp files a write that
/// stopped part-way left (see [`write_new_private`]) are removed under it.
fn lock(dir: &Path) -> Result<std::fs::File, IdentityError> {
    let file = crate::private_fs::open_private_file(&dir.join("enrol.lock"))?;
    fs4::FileExt::lock(&file)?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().contains(TEMP_MARK) {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(file)
}

/// In the name of every temp file [`write_new_private`] makes.
const TEMP_MARK: &str = ".pu-tmp.";

fn load_enrolled(
    dir: &Path,
    record: &IdentityRecord,
    install_id: &str,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    let reenrol = |reason: String| IdentityError::ReenrolmentRequired {
        machine_id: record.machine_id.clone(),
        reason,
    };
    if record.install_id != install_id {
        return Err(reenrol(format!(
            "it was enrolled for install {}, but this is install {install_id}",
            record.install_id
        )));
    }
    let key = match load_key(dir, record.backend)? {
        Some(key) => key,
        None => {
            return Err(reenrol(format!(
                "its {} key is missing ({})",
                record.backend,
                dir.join(record.backend.key_file_name()).display()
            )));
        }
    };
    let expected = base64::engine::general_purpose::STANDARD
        .decode(&record.spki)
        .map_err(|e| IdentityError::Corrupt(format!("record public key: {e}")))?;
    if key.public_key_spki() != expected.as_slice() || key.machine_id() != record.machine_id {
        return Err(reenrol(format!(
            "its {} key was replaced (now {})",
            record.backend,
            key.machine_id()
        )));
    }
    Ok(key)
}

fn enrol(
    pu_dir: &Path,
    dir: &Path,
    backend: Backend,
    install_id: &str,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    // Key material left by an enrolment that stopped before its record was
    // written is this install's key: adopt it rather than make another.
    let key = match load_key(dir, backend)? {
        Some(key) => key,
        None => create_key(dir, backend, install_id)?,
    };
    let record = IdentityRecord {
        machine_id: key.machine_id(),
        backend: key.backend(),
        spki: base64::engine::general_purpose::STANDARD.encode(key.public_key_spki()),
        install_id: install_id.to_owned(),
    };
    let json = serde_json::to_vec_pretty(&record)
        .map_err(|e| IdentityError::Corrupt(format!("record: {e}")))?;
    write_new_private(&record_path(pu_dir), &json)?;
    tracing::info!(machine_id = %record.machine_id, %backend, "enrolled machine identity");
    Ok(key)
}

fn load_key(
    dir: &Path,
    backend: Backend,
) -> Result<Option<Box<dyn MachineIdentity>>, IdentityError> {
    let path = dir.join(backend.key_file_name());
    match backend {
        Backend::File => Ok(file_key::load(&path)?.map(boxed)),
        #[cfg(target_os = "macos")]
        Backend::SecureEnclave => Ok(secure_enclave::load(&path)?.map(boxed)),
        #[cfg(windows)]
        Backend::Tpm => Ok(tpm::load(&path)?.map(boxed)),
        #[allow(unreachable_patterns)]
        other => {
            if path.exists() {
                Err(IdentityError::Unavailable {
                    backend: other,
                    reason: "not supported on this platform".into(),
                })
            } else {
                Ok(None)
            }
        }
    }
}

fn create_key(
    dir: &Path,
    backend: Backend,
    install_id: &str,
) -> Result<Box<dyn MachineIdentity>, IdentityError> {
    let path = dir.join(backend.key_file_name());
    let _ = install_id;
    match backend {
        Backend::File => Ok(boxed(file_key::create(&path)?)),
        #[cfg(target_os = "macos")]
        Backend::SecureEnclave => Ok(boxed(secure_enclave::create(&path)?)),
        #[cfg(windows)]
        Backend::Tpm => Ok(boxed(tpm::create(&path, install_id)?)),
        #[allow(unreachable_patterns)]
        other => Err(IdentityError::Unavailable {
            backend: other,
            reason: "not supported on this platform".into(),
        }),
    }
}

fn remove_key(dir: &Path, backend: Backend) -> Result<(), IdentityError> {
    let path = dir.join(backend.key_file_name());
    #[cfg(windows)]
    if backend == Backend::Tpm {
        tpm::delete(&path)?;
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn boxed<K: MachineIdentity + 'static>(key: K) -> Box<dyn MachineIdentity> {
    Box::new(key)
}

/// Writes `contents` to a new 0600 file at `path`, synced; fails if it exists.
/// The bytes go to a temp file in the same (0700) directory, which is synced
/// and then linked into place, so `path` never exists half-written (P0 gate
/// A10). The link fails if `path` exists, like a rename that never replaces.
pub(crate) fn write_new_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let temp = parent.join(format!(".{name}{TEMP_MARK}{}", uuid::Uuid::new_v4()));
    let write = || -> io::Result<()> {
        let mut file = crate::private_fs::create_new_private_file(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp, path)
    };
    let written = write();
    let _ = std::fs::remove_file(&temp);
    written?;
    crate::private_fs::sync_dir(parent)
}

/// Reads a private key-material file, checking its owner and mode; `None` if
/// it does not exist.
pub(crate) fn read_private(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = match crate::private_fs::open_private_no_follow(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    crate::private_fs::check_private_file(&file, path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

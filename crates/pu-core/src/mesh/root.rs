//! The mesh root and member certificates (C17), and the recovery key
//! (MESH-ISSUE.23).
//!
//! The root is a software P-256 key (copyable on purpose: every admin
//! computer issues member certificates with it, and paper recovery restores
//! it) with a self-signed CA certificate, CA:TRUE with pathlen 0, valid 20
//! years. It only issues certificates: a certificate opens no session unless
//! the signed roster lists its member, and policies are signed by admin
//! computers' own machine keys. The recovery key, a second P-256 key that
//! exists only on paper, signs the admin set; the root certificate names its
//! public key (`pu://<mesh>/recovery/<base64url SPKI>`), so it is fixed when
//! the mesh is made. The mesh ID is `x-` + the first 16 lowercase
//! base32 characters of SHA-256 over the root's SubjectPublicKeyInfo, the
//! same scheme as machine IDs. A member certificate binds the member ID (its
//! CN and `<id>.mesh.pu`), its kind and the mesh ID (`pu://<mesh>/<kind>/<id>`);
//! the display name lives in the signed roster instead.

use rcgen::PublicKeyData as _;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use crate::identity::{base32_lower, machine_id_from_spki, p256_point, p256_spki};

/// How long a root certificate is valid.
pub const ROOT_VALIDITY_DAYS: i64 = 20 * 365 + 5;
/// How long a member certificate is valid (renewal is MESH-ADMIN's).
pub const MEMBER_VALIDITY_DAYS: i64 = 2 * 365;
/// Clock skew a certificate's start tolerates.
const BACKDATE: Duration = Duration::minutes(10);

/// Ruling 34 (outcome B2): a device's certificate carries its Secure Enclave
/// key's DER SubjectPublicKeyInfo in a non-critical extension with this OID,
/// and its member ID derives from that key instead of the TLS key.
pub const SE_SPKI_OID: &str = "2.25.31565491684413047661678529808063948213";
const SE_SPKI_ARCS: [u128; 3] = [2, 25, 31_565_491_684_413_047_661_678_529_808_063_948_213];
/// rcgen takes OID arcs as `u64`, which the UUID arc above isn't: it writes
/// this OID instead, whose DER is the same length, and the root signs (and
/// [`MeshRoot::issue_device`] returns) the bytes with the real one swapped in.
const SE_SPKI_STAND_IN: [u64; 4] = [2, 25, 0x0123_4567_89ab_cdef, 0x7edc_ba98_7654_3210];

/// The DER body of an OID (no tag or length).
fn oid_body(arcs: &[u128]) -> Vec<u8> {
    let mut body = vec![u8::try_from(arcs[0] * 40 + arcs[1]).unwrap_or(u8::MAX)];
    for &arc in &arcs[2..] {
        let mut digits = vec![(arc & 0x7f) as u8];
        let mut rest = arc >> 7;
        while rest > 0 {
            digits.push((rest & 0x7f) as u8 | 0x80);
            rest >>= 7;
        }
        body.extend(digits.iter().rev());
    }
    body
}

/// An OID's whole DER (tag, length, body).
fn oid_der(arcs: &[u128]) -> Vec<u8> {
    let body = oid_body(arcs);
    let mut der = vec![0x06, u8::try_from(body.len()).unwrap_or(u8::MAX)];
    der.extend(body);
    der
}

/// The DER body of [`SE_SPKI_OID`].
pub fn se_spki_oid_body() -> Vec<u8> {
    oid_body(&SE_SPKI_ARCS)
}

/// `bytes` with its one `from` replaced by `to`, the same length.
fn swap_once(bytes: &[u8], from: &[u8], to: &[u8]) -> Option<Vec<u8>> {
    let mut found = bytes
        .windows(from.len())
        .enumerate()
        .filter(|(_, window)| *window == from)
        .map(|(at, _)| at);
    let at = found.next()?;
    if found.next().is_some() || from.len() != to.len() {
        return None;
    }
    let mut out = bytes.to_vec();
    out[at..at + to.len()].copy_from_slice(to);
    Some(out)
}

/// The root's key, signing what rcgen hands it with [`SE_SPKI_STAND_IN`]
/// swapped for the real OID.
struct SwappingSigner<'a> {
    inner: &'a rcgen::KeyPair,
    from: Vec<u8>,
    to: Vec<u8>,
}

impl rcgen::PublicKeyData for SwappingSigner<'_> {
    fn der_bytes(&self) -> &[u8] {
        self.inner.der_bytes()
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        self.inner.algorithm()
    }
}

impl rcgen::SigningKey for SwappingSigner<'_> {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let message =
            swap_once(message, &self.from, &self.to).ok_or(rcgen::Error::UnsupportedExtension)?;
        rcgen::SigningKey::sign(self.inner, &message)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("mesh key: {0}")]
    Key(String),
    #[error("certificate: {0}")]
    Certificate(String),
    #[error("recovery key: {0}")]
    Recovery(String),
    /// A well-formed recovery key, but not this mesh's.
    #[error("recovery key: this key is another mesh's")]
    RecoveryOtherMesh,
    /// The change needs the paper recovery key, and none was given.
    #[error("{0}")]
    RecoveryKeyNeeded(String),
    /// The recovery key was given without saying, for exactly these other
    /// admins, whether each stays one (plan A26). It wasn't used.
    #[error("say for each other admin whether it stays one: {}", .0.iter().map(|a| a.member_id.as_str()).collect::<Vec<_>>().join(", "))]
    ConfirmAdmins(Vec<super::store::MeshAdmin>),
    /// Only a founding admin makes another machine an admin.
    #[error("{0}")]
    FoundingAdminNeeded(String),
    /// As many admins were made as an admin set allows.
    #[error("{0}")]
    AdminLimit(String),
    /// This admin still waits for the root key from another one.
    #[error("{0}")]
    NoRootKey(String),
    #[error("join request: {0}")]
    Request(String),
    #[error("policy: {0}")]
    Policy(String),
    /// A policy no machine takes, for its size.
    #[error("policy: {0}")]
    TooLarge(String),
    #[error("mesh peer: {0}")]
    Peer(String),
}

/// A computer (`m-…`) or a device (`d-…`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum MemberKind {
    Computer,
    Device,
}

impl MemberKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Computer => "computer",
            Self::Device => "device",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "computer" => Some(Self::Computer),
            "device" => Some(Self::Device),
            _ => None,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Computer => "m-",
            Self::Device => "d-",
        }
    }
}

/// `x-` + 16 lowercase base32 characters of SHA-256 over the root's SPKI.
pub fn mesh_id_from_spki(spki: &[u8]) -> String {
    format!("x-{}", &machine_id_from_spki(spki)[2..])
}

/// A member's ID from its public key: `m-…` or `d-…` over its SPKI.
pub fn member_id_from_spki(kind: MemberKind, spki: &[u8]) -> String {
    format!("{}{}", kind.prefix(), &machine_id_from_spki(spki)[2..])
}

/// The SHA-256 fingerprint of a certificate, lowercase hex in colon pairs.
pub fn fingerprint(cert_der: &[u8]) -> String {
    Sha256::digest(cert_der)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The root key on its way from one admin's daemon to another's (plan A7),
/// PKCS#8 DER in base64. Nothing that prints a message prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RootKey(String);

impl RootKey {
    pub(super) fn of(pkcs8: &[u8]) -> Self {
        use base64::Engine as _;
        Self(base64::engine::general_purpose::STANDARD.encode(pkcs8))
    }

    pub(super) fn pkcs8(&self) -> Result<Vec<u8>, MeshError> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(&self.0)
            .map_err(|_| MeshError::Key("the root key is not base64".into()))
    }
}

impl std::fmt::Debug for RootKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RootKey(…)")
    }
}

/// The mesh root: its key and its self-signed CA certificate.
pub struct MeshRoot {
    pkcs8: Vec<u8>,
    signer: rcgen::KeyPair,
    cert_der: Vec<u8>,
    spki: Vec<u8>,
    mesh_id: String,
    /// Only on a root just made or rebuilt from paper: never stored.
    recovery: Option<RecoveryKey>,
}

/// The paper-only key that signs the admin set (MESH-ISSUE.23).
pub struct RecoveryKey {
    pkcs8: Vec<u8>,
    spki: Vec<u8>,
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveryKey").finish_non_exhaustive()
    }
}

impl RecoveryKey {
    fn generate() -> Result<Self, MeshError> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
                .map_err(|_| MeshError::Key("could not generate a P-256 key".into()))?;
        Self::load(pkcs8.as_ref())
    }

    fn load(pkcs8: &[u8]) -> Result<Self, MeshError> {
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &SystemRandom::new())
                .map_err(key_error)?;
        use ring::signature::KeyPair as _;
        let spki = p256_spki(pair.public_key().as_ref()).map_err(key_error)?;
        Ok(Self {
            pkcs8: pkcs8.to_vec(),
            spki,
        })
    }

    /// The recovery key's SubjectPublicKeyInfo, DER.
    pub fn spki(&self) -> &[u8] {
        &self.spki
    }

    /// Sign `message` (ECDSA P-256 SHA-256, ASN.1 DER).
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, MeshError> {
        sign_pkcs8(&self.pkcs8, message)
    }
}

fn sign_pkcs8(pkcs8: &[u8], message: &[u8]) -> Result<Vec<u8>, MeshError> {
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &SystemRandom::new())
            .map_err(key_error)?;
    pair.sign(&SystemRandom::new(), message)
        .map(|signature| signature.as_ref().to_vec())
        .map_err(|_| MeshError::Key("could not sign".into()))
}

/// The SAN URI by which a root certificate names its mesh's recovery key.
fn recovery_uri(mesh_id: &str, spki: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "pu://{mesh_id}/recovery/{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(spki)
    )
}

/// The recovery key's SPKI that the root certificate `root_der` names.
pub fn recovery_spki(root_der: &[u8]) -> Result<Vec<u8>, MeshError> {
    use base64::Engine as _;
    let (_, cert) = x509_parser::parse_x509_certificate(root_der).map_err(cert_error)?;
    let prefix = format!(
        "pu://{}/recovery/",
        mesh_id_from_spki(cert.public_key().raw)
    );
    cert.subject_alternative_name()
        .map_err(cert_error)?
        .into_iter()
        .flat_map(|san| san.value.general_names.iter())
        .find_map(|name| match name {
            x509_parser::extensions::GeneralName::URI(uri) => uri.strip_prefix(prefix.as_str()),
            _ => None,
        })
        .and_then(|encoded| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(encoded)
                .ok()
        })
        .filter(|spki| p256_point(spki).is_some())
        .ok_or_else(|| MeshError::Certificate("the root names no recovery key".into()))
}

impl std::fmt::Debug for MeshRoot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshRoot")
            .field("mesh_id", &self.mesh_id)
            .finish_non_exhaustive()
    }
}

/// What a member certificate says, once its chain to the pinned root holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCert {
    pub member_id: String,
    pub kind: MemberKind,
    pub mesh_id: String,
    /// The certificate's serial, lowercase hex.
    pub serial: String,
    pub spki: Vec<u8>,
    /// Outcome B2 (ruling 34): the device's Secure Enclave key, DER SPKI,
    /// whose proof each session must carry. `None` is outcome A: the TLS
    /// key is the device's key.
    pub se_spki: Option<Vec<u8>>,
    /// Unix seconds.
    pub expires_at: i64,
}

fn key_error(error: impl std::fmt::Display) -> MeshError {
    MeshError::Key(error.to_string())
}

fn cert_error(error: impl std::fmt::Display) -> MeshError {
    MeshError::Certificate(error.to_string())
}

impl MeshRoot {
    /// A new root key, a new recovery key, and the root's CA certificate
    /// naming the recovery key. The recovery key is kept only in memory, for
    /// the paper key and the first admin set.
    pub fn generate() -> Result<Self, MeshError> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
                .map_err(|_| MeshError::Key("could not generate a P-256 key".into()))?;
        let recovery = RecoveryKey::generate()?;
        let key = Self::key(pkcs8.as_ref())?;
        let spki = key.subject_public_key_info();
        let mesh_id = mesh_id_from_spki(&spki);
        let mut params = rcgen::CertificateParams::default();
        params.distinguished_name = dn(&mesh_id);
        params.subject_alt_names = vec![rcgen::SanType::URI(
            recovery_uri(&mesh_id, recovery.spki())
                .try_into()
                .map_err(cert_error)?,
        )];
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        params.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        params.serial_number = Some(random_serial()?);
        let now = OffsetDateTime::now_utc();
        params.not_before = now - BACKDATE;
        params.not_after = now + Duration::days(ROOT_VALIDITY_DAYS);
        let cert = params.self_signed(&key).map_err(cert_error)?;
        let mut root = Self::load(pkcs8.as_ref(), cert.der())?;
        root.recovery = Some(recovery);
        Ok(root)
    }

    /// The root from its PKCS#8 key and CA certificate, which must match.
    pub fn load(pkcs8: &[u8], cert_der: &[u8]) -> Result<Self, MeshError> {
        let signer = Self::key(pkcs8)?;
        let spki = signer.subject_public_key_info();
        let (_, cert) = x509_parser::parse_x509_certificate(cert_der).map_err(cert_error)?;
        if cert.public_key().raw != spki.as_slice() {
            return Err(MeshError::Key(
                "the root key does not match the root certificate".into(),
            ));
        }
        Ok(Self {
            pkcs8: pkcs8.to_vec(),
            signer,
            cert_der: cert_der.to_vec(),
            mesh_id: mesh_id_from_spki(&spki),
            spki,
            recovery: None,
        })
    }

    fn key(pkcs8: &[u8]) -> Result<rcgen::KeyPair, MeshError> {
        rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
            &pki_types::PrivatePkcs8KeyDer::from(pkcs8),
            &rcgen::PKCS_ECDSA_P256_SHA256,
        )
        .map_err(key_error)
    }

    pub fn mesh_id(&self) -> &str {
        &self.mesh_id
    }

    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    pub fn cert_pem(&self) -> String {
        pem("CERTIFICATE", &self.cert_der)
    }

    pub fn spki(&self) -> &[u8] {
        &self.spki
    }

    /// The private key, PKCS#8 DER: for `root.key` only.
    pub fn pkcs8(&self) -> &[u8] {
        &self.pkcs8
    }

    /// Sign `message` with the root (ECDSA P-256 SHA-256, ASN.1 DER).
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, MeshError> {
        sign_pkcs8(&self.pkcs8, message)
    }

    /// The recovery key, on a root just made or rebuilt from paper.
    pub fn recovery(&self) -> Option<&RecoveryKey> {
        self.recovery.as_ref()
    }

    /// A member certificate for `spki`, whose member ID it derives itself.
    pub fn issue(&self, kind: MemberKind, spki: &[u8]) -> Result<Vec<u8>, MeshError> {
        self.issue_member(kind, spki, None)
    }

    /// Outcome B2 (ruling 34): a device's certificate for its TLS key
    /// `spki` that carries its Secure Enclave key `se_spki`, from which the
    /// member ID derives.
    pub fn issue_device(&self, spki: &[u8], se_spki: &[u8]) -> Result<Vec<u8>, MeshError> {
        self.issue_member(MemberKind::Device, spki, Some(se_spki))
    }

    fn issue_member(
        &self,
        kind: MemberKind,
        spki: &[u8],
        se_spki: Option<&[u8]>,
    ) -> Result<Vec<u8>, MeshError> {
        p256_point(spki).ok_or_else(|| MeshError::Certificate("not a P-256 public key".into()))?;
        if let Some(se_spki) = se_spki {
            p256_point(se_spki).ok_or_else(|| {
                MeshError::Certificate("the Secure Enclave key is not a P-256 public key".into())
            })?;
        }
        let member_id = member_id_from_spki(kind, se_spki.unwrap_or(spki));
        let mut params = rcgen::CertificateParams::default();
        params.distinguished_name = dn(&member_id);
        params.subject_alt_names = vec![
            rcgen::SanType::DnsName(
                format!("{member_id}.mesh.pu")
                    .try_into()
                    .map_err(cert_error)?,
            ),
            rcgen::SanType::URI(
                format!("pu://{}/{}/{member_id}", self.mesh_id, kind.as_str())
                    .try_into()
                    .map_err(cert_error)?,
            ),
        ];
        params.extended_key_usages = vec![
            rcgen::ExtendedKeyUsagePurpose::ServerAuth,
            rcgen::ExtendedKeyUsagePurpose::ClientAuth,
        ];
        params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        params.serial_number = Some(random_serial()?);
        params.use_authority_key_identifier_extension = true;
        let now = OffsetDateTime::now_utc();
        params.not_before = now - BACKDATE;
        params.not_after = now + Duration::days(MEMBER_VALIDITY_DAYS);
        let public = rcgen::SubjectPublicKeyInfo::from_der(spki).map_err(cert_error)?;
        let Some(se_spki) = se_spki else {
            let issuer =
                rcgen::Issuer::from_ca_cert_der(&self.cert_der.clone().into(), &self.signer)
                    .map_err(cert_error)?;
            let cert = params.signed_by(&public, &issuer).map_err(cert_error)?;
            return Ok(cert.der().to_vec());
        };
        let mut extension =
            rcgen::CustomExtension::from_oid_content(&SE_SPKI_STAND_IN, se_spki.to_vec());
        extension.set_criticality(false);
        params.custom_extensions.push(extension);
        let stand_in = oid_der(&SE_SPKI_STAND_IN.map(u128::from));
        let real = oid_der(&SE_SPKI_ARCS);
        let signer = SwappingSigner {
            inner: &self.signer,
            from: stand_in.clone(),
            to: real.clone(),
        };
        let issuer = rcgen::Issuer::from_ca_cert_der(&self.cert_der.clone().into(), signer)
            .map_err(cert_error)?;
        let cert = params.signed_by(&public, &issuer).map_err(cert_error)?;
        swap_once(cert.der(), &stand_in, &real)
            .ok_or_else(|| MeshError::Certificate("could not write the Secure Enclave key".into()))
    }

    /// The paper recovery key: the 32-byte root scalar, the 32-byte
    /// recovery scalar and 4 bytes of their SHA-256, base32 in groups of
    /// five. Shown once, at create; only a root that still has its recovery
    /// key in memory has one.
    pub fn paper_key(&self) -> Result<String, MeshError> {
        let recovery = self
            .recovery
            .as_ref()
            .ok_or_else(|| MeshError::Recovery("this root has no recovery key in memory".into()))?;
        let mut bytes = scalar_of(&self.pkcs8)?.to_vec();
        bytes.extend_from_slice(&scalar_of(&recovery.pkcs8)?);
        let check = Sha256::digest(&bytes);
        bytes.extend_from_slice(&check[..4]);
        let text = base32_lower(&bytes).to_uppercase();
        Ok(text
            .as_bytes()
            .chunks(5)
            .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("-"))
    }

    /// The root and the recovery key from a paper key and the pinned root
    /// certificate: the root half must sign for the pinned root, and the
    /// recovery half for the recovery key the root names.
    pub fn recover(paper_key: &str, pinned_root_der: &[u8]) -> Result<Self, MeshError> {
        let (root_scalar, recovery_scalar) = parse_paper_key(paper_key)?;
        let (_, cert) = x509_parser::parse_x509_certificate(pinned_root_der).map_err(cert_error)?;
        let pinned_spki = cert.public_key().raw.to_vec();
        let not_ours = || MeshError::RecoveryOtherMesh;
        let point = p256_point(&pinned_spki)
            .ok_or_else(|| MeshError::Recovery("the pinned root is not a P-256 key".into()))?;
        let mut root = Self::load(&pkcs8_from(&root_scalar, point)?, pinned_root_der)
            .map_err(|_| not_ours())?;
        let named = recovery_spki(pinned_root_der)?;
        let recovery_point = p256_point(&named).ok_or_else(not_ours)?;
        let recovery = RecoveryKey::load(&pkcs8_from(&recovery_scalar, recovery_point)?)
            .map_err(|_| not_ours())?;
        // Prove both: a fresh challenge each key signs verifies under the
        // public key the pinned root certificate names.
        let mut challenge = [0u8; 32];
        SystemRandom::new()
            .fill(&mut challenge)
            .map_err(|_| MeshError::Key("no randomness".into()))?;
        for (signature, point) in [
            (root.sign(&challenge)?, point),
            (recovery.sign(&challenge)?, recovery_point),
        ] {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                .verify(&challenge, &signature)
                .map_err(|_| not_ours())?;
        }
        root.recovery = Some(recovery);
        Ok(root)
    }
}

/// Check `member_der` against the pinned root at `now` (unix seconds): its
/// chain, its validity, that it binds `mesh_id`, and what it names.
pub fn verify_member(
    root_der: &[u8],
    member_der: &[u8],
    mesh_id: &str,
    now: i64,
) -> Result<MemberCert, MeshError> {
    let root_cert = pki_types::CertificateDer::from(root_der);
    let anchor = webpki::anchor_from_trusted_cert(&root_cert).map_err(cert_error)?;
    let member = pki_types::CertificateDer::from(member_der);
    let end_entity = webpki::EndEntityCert::try_from(&member).map_err(cert_error)?;
    let time = pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
        u64::try_from(now).map_err(cert_error)?,
    ));
    for usage in [
        webpki::KeyUsage::client_auth(),
        webpki::KeyUsage::server_auth(),
    ] {
        end_entity
            .verify_for_usage(
                &[webpki::ring::ECDSA_P256_SHA256],
                std::slice::from_ref(&anchor),
                &[],
                time,
                usage,
                None,
                None,
            )
            .map_err(cert_error)?;
    }
    let (_, cert) = x509_parser::parse_x509_certificate(member_der).map_err(cert_error)?;
    let spki = cert.public_key().raw.to_vec();
    let common_name = cert
        .subject()
        .iter_common_name()
        .next()
        .and_then(|cn| cn.as_str().ok())
        .ok_or_else(|| MeshError::Certificate("no member ID".into()))?
        .to_string();
    let uris: Vec<String> = cert
        .subject_alternative_name()
        .map_err(cert_error)?
        .map(|san| {
            san.value
                .general_names
                .iter()
                .filter_map(|name| match name {
                    x509_parser::extensions::GeneralName::URI(uri) => Some(uri.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let kind = [MemberKind::Computer, MemberKind::Device]
        .into_iter()
        .find(|kind| uris.contains(&format!("pu://{mesh_id}/{}/{common_name}", kind.as_str())))
        .ok_or_else(|| MeshError::Certificate(format!("not a member of {mesh_id}")))?;
    // Ruling 34: a device's Secure Enclave key, which its ID is then from.
    let oid = se_spki_oid_body();
    let mut carried = cert
        .extensions()
        .iter()
        .filter(|extension| extension.oid.as_bytes() == oid.as_slice());
    let se_spki = carried.next().map(|extension| extension.value.to_vec());
    if carried.next().is_some() {
        return Err(MeshError::Certificate(
            "the Secure Enclave key appears twice".into(),
        ));
    }
    if let Some(se_spki) = &se_spki {
        if kind != MemberKind::Device {
            return Err(MeshError::Certificate(
                "only a device's certificate carries a Secure Enclave key".into(),
            ));
        }
        p256_point(se_spki).ok_or_else(|| {
            MeshError::Certificate("the Secure Enclave key is not a P-256 public key".into())
        })?;
    }
    if member_id_from_spki(kind, se_spki.as_deref().unwrap_or(&spki)) != common_name {
        return Err(MeshError::Certificate(
            "the member ID is not its key's".into(),
        ));
    }
    Ok(MemberCert {
        member_id: common_name,
        kind,
        mesh_id: mesh_id.to_string(),
        serial: hex(cert.raw_serial()),
        spki,
        se_spki,
        expires_at: cert.validity().not_after.timestamp(),
    })
}

/// How long before its `not_before` a session certificate is accepted, for
/// clock skew between members (C21 Rev 2.5 A2). Expiry gets none.
pub const NOT_BEFORE_LEEWAY: i64 = 5 * 60;

/// [`verify_member`] for a session (C21): a certificate up to
/// [`NOT_BEFORE_LEEWAY`] before its `not_before` is accepted, one at or past
/// its `not_after` never is. A validity failure names the skew.
pub fn verify_session_member(
    root_der: &[u8],
    member_der: &[u8],
    mesh_id: &str,
    now: i64,
) -> Result<MemberCert, MeshError> {
    let (_, cert) = x509_parser::parse_x509_certificate(member_der).map_err(cert_error)?;
    let not_before = cert.validity().not_before.timestamp();
    let not_after = cert.validity().not_after.timestamp();
    if now >= not_after {
        return Err(MeshError::Certificate(format!(
            "the certificate expired {} s ago",
            now - not_after
        )));
    }
    if now + NOT_BEFORE_LEEWAY < not_before {
        return Err(MeshError::Certificate(format!(
            "the certificate is not valid for another {} s: check this machine's clock",
            not_before - now
        )));
    }
    verify_member(root_der, member_der, mesh_id, now.max(not_before))
}

/// The mesh ID a root certificate names (from its key).
pub fn mesh_id_of_root(root_der: &[u8]) -> Result<String, MeshError> {
    let (_, cert) = x509_parser::parse_x509_certificate(root_der).map_err(cert_error)?;
    Ok(mesh_id_from_spki(cert.public_key().raw))
}

/// A certificate's serial, as rosters and revocations name it.
pub fn serial_of(cert_der: &[u8]) -> Result<String, MeshError> {
    let (_, cert) = x509_parser::parse_x509_certificate(cert_der).map_err(cert_error)?;
    Ok(hex(cert.raw_serial()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// PEM text for DER bytes.
pub fn pem(label: &str, der: &[u8]) -> String {
    ::pem::encode(&::pem::Pem::new(label, der.to_vec()))
}

/// The DER inside the first PEM block labelled `label`.
pub fn from_pem(label: &str, text: &str) -> Result<Vec<u8>, MeshError> {
    ::pem::parse_many(text)
        .map_err(cert_error)?
        .into_iter()
        .find(|block| block.tag() == label)
        .map(|block| block.into_contents())
        .ok_or_else(|| MeshError::Certificate(format!("no {label} block")))
}

fn dn(common_name: &str) -> rcgen::DistinguishedName {
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, common_name);
    dn
}

/// A random positive 128-bit serial.
fn random_serial() -> Result<rcgen::SerialNumber, MeshError> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| MeshError::Key("no randomness".into()))?;
    bytes[0] &= 0x7f;
    bytes[0] |= 0x40;
    Ok(rcgen::SerialNumber::from_slice(&bytes))
}

/// ECPrivateKey `version 1` then the 32-byte private key's OCTET STRING.
const SCALAR_MARK: [u8; 5] = [0x02, 0x01, 0x01, 0x04, 0x20];

fn scalar_of(pkcs8: &[u8]) -> Result<[u8; 32], MeshError> {
    let at = pkcs8
        .windows(SCALAR_MARK.len())
        .position(|window| window == SCALAR_MARK)
        .ok_or_else(|| MeshError::Key("not a P-256 PKCS#8 key".into()))?
        + SCALAR_MARK.len();
    pkcs8
        .get(at..at + 32)
        .and_then(|scalar| scalar.try_into().ok())
        .ok_or_else(|| MeshError::Key("not a P-256 PKCS#8 key".into()))
}

/// A PKCS#8 document for `scalar` and `point`, in ring's own layout (taken
/// from a fresh key: prefix, scalar, middle, point).
fn pkcs8_from(scalar: &[u8; 32], point: &[u8]) -> Result<Vec<u8>, MeshError> {
    let template =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
            .map_err(|_| MeshError::Key("could not generate a P-256 key".into()))?;
    let template = template.as_ref();
    let at = template
        .windows(SCALAR_MARK.len())
        .position(|window| window == SCALAR_MARK)
        .ok_or_else(|| MeshError::Key("unexpected PKCS#8 layout".into()))?
        + SCALAR_MARK.len();
    let point_at = template.len() - 65;
    let mut out = template[..at].to_vec();
    out.extend_from_slice(scalar);
    out.extend_from_slice(&template[at + 32..point_at]);
    out.extend_from_slice(point);
    Ok(out)
}

type Scalar = [u8; 32];

fn parse_paper_key(text: &str) -> Result<(Scalar, Scalar), MeshError> {
    let cleaned: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let bytes = base32_decode(&cleaned)
        .filter(|bytes| bytes.len() == 68)
        .ok_or_else(|| MeshError::Recovery("not a recovery key".into()))?;
    let (scalars, check) = bytes.split_at(64);
    if Sha256::digest(scalars)[..4] != *check {
        return Err(MeshError::Recovery(
            "the checksum does not match: check for a typo".into(),
        ));
    }
    let (root, recovery) = scalars.split_at(32);
    Ok((
        root.try_into().expect("32 bytes"),
        recovery.try_into().expect("32 bytes"),
    ))
}

/// Lowercase RFC 4648 base32 without padding, the inverse of `base32_lower`.
fn base32_decode(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.bytes() {
        let value = ALPHABET.iter().position(|&a| a == byte)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The SPKI of the uncompressed P-256 `point`.
pub fn spki_of_point(point: &[u8]) -> Result<Vec<u8>, MeshError> {
    p256_spki(point).map_err(key_error)
}

#[cfg(test)]
#[path = "root_tests.rs"]
mod tests;

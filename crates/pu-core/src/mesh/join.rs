//! The join request and its proof of possession (C17, C18).
//!
//! A joiner sends its member ID, kind, name, public key, a nonce and the
//! time, signed by its member key (on Apple and Windows the hardware key
//! signs through the machine identity) over the request's JCS bytes. The
//! signer checks that the ID is derived from the key, the signature, and
//! that the request is within ±10 minutes of its own clock.

use base64::Engine as _;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

use super::jcs;
use super::policy::Envelope;
use super::root::{MemberKind, MeshError, member_id_from_spki};
use crate::identity::p256_point;

/// How far a request's `issued_at` may be from the signer's clock.
pub const SKEW_SECONDS: i64 = 10 * 60;

/// Whether `issued_at` is within [`SKEW_SECONDS`] of `now`, without
/// overflow on any input (a signed request can carry any `i64`).
pub fn within_skew(issued_at: i64, now: i64) -> bool {
    issued_at.abs_diff(now) <= SKEW_SECONDS as u64
}

/// The 8 characters both a device and the approval sheet show, so the
/// admin can compare them (Rev 2.8.6 ruling 28): the member ID's first 8
/// characters, its `d-` prefix included (`d-kzvwo7`).
pub fn fingerprint(member_id: &str) -> String {
    member_id.chars().take(8).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshJoinRequest {
    pub member_id: String,
    pub kind: MemberKind,
    pub name: String,
    pub spki_der_b64: String,
    /// Not checked against a replay cache, on purpose: an admin approves a
    /// request at most a day old, and a replay only re-issues a certificate
    /// for the joiner's own key.
    pub nonce: String,
    /// Unix seconds.
    pub issued_at: i64,
    /// A device whose Secure Enclave key can sign but can't be its TLS
    /// identity (Rev 2.8.5 ruling 20, outcome B2): that key's
    /// SubjectPublicKeyInfo, while `spki_der_b64` is the keychain TLS key.
    /// The member ID then derives from this key. Left out otherwise, so a
    /// request without it signs the same bytes as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub se_spki_der_b64: Option<String>,
}

/// A join request with the member key's signature (base64 ASN.1 DER).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignedJoinRequest {
    pub request: MeshJoinRequest,
    pub sig: String,
    /// B2 (ruling 20): the Secure Enclave key's signature over the same
    /// bytes, its proof of possession. Present exactly when
    /// `request.se_spki_der_b64` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub se_sig: Option<String>,
    /// What the joiner's PurePoint can do ([`super::admins::FEATURE`]). Left
    /// out by an older one. Not signed: it says nothing about who joins, and
    /// a machine that passes the request on without it only gets it refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub features: Vec<String>,
}

/// What the admin returns: the member's certificate, the root to pin and the
/// current policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct JoinBundle {
    pub member_cert_pem: String,
    pub root_cert_pem: String,
    pub policy_envelope: Envelope,
}

fn request_error(error: impl std::fmt::Display) -> MeshError {
    MeshError::Request(error.to_string())
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// The machine name addresses use for "this computer" (C28, Rev 2.6
/// ruling 2): never a roster name.
pub const RESERVED_MEMBER_NAME: &str = "local";

/// Whether `name` may be a roster name: printable and not empty; not
/// `local` in any case (an address's word for this computer); and without
/// `:` or whitespace, so `<machine>:<id>` is one word (C28, rulings 10, 12.7).
pub fn check_member_name(name: &str) -> Result<(), MeshError> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(MeshError::Request(
            "the name is empty or not printable".into(),
        ));
    }
    if name.trim().eq_ignore_ascii_case(RESERVED_MEMBER_NAME) {
        return Err(MeshError::Request(format!(
            "the name {name:?} is reserved: `{RESERVED_MEMBER_NAME}:<id>` always means this machine; rename the machine"
        )));
    }
    if name.contains(':') {
        return Err(MeshError::Request(format!(
            "the name {name:?} contains ':', which separates a machine from an ID in an address; rename the machine"
        )));
    }
    // `<name>:<id>` is one shell word (ruling 12.7).
    if name.chars().any(char::is_whitespace) {
        return Err(MeshError::Request(format!(
            "the name {name:?} contains a space, so `<name>:<id>` would not be one word; rename the machine (PU_COMPUTER_NAME)"
        )));
    }
    Ok(())
}

impl MeshJoinRequest {
    /// B2 (ruling 34): the Secure Enclave key's DER SPKI, when the device
    /// has one beside its TLS key.
    pub fn se_spki(&self) -> Result<Option<Vec<u8>>, MeshError> {
        self.se_spki_der_b64
            .as_deref()
            .map(|text| b64().decode(text).map_err(request_error))
            .transpose()
    }

    /// A request for the key `spki`, issued `now`.
    pub fn new(kind: MemberKind, name: &str, spki: &[u8], now: i64) -> Result<Self, MeshError> {
        check_member_name(name)?;
        let mut nonce = [0u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| MeshError::Key("no randomness".into()))?;
        Ok(Self {
            member_id: member_id_from_spki(kind, spki),
            kind,
            name: name.to_string(),
            spki_der_b64: b64().encode(spki),
            nonce: b64().encode(nonce),
            issued_at: now,
            se_spki_der_b64: None,
        })
    }

    fn signed_bytes(&self) -> Result<Vec<u8>, MeshError> {
        let value = serde_json::to_value(self).map_err(request_error)?;
        jcs::canonicalize(&value).map_err(request_error)
    }

    /// Sign with the member key (`sign` returns an ASN.1 DER signature).
    pub fn sign<E: std::fmt::Display>(
        self,
        sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
    ) -> Result<SignedJoinRequest, MeshError> {
        let sig = sign(&self.signed_bytes()?).map_err(request_error)?;
        Ok(SignedJoinRequest {
            request: self,
            sig: b64().encode(sig),
            se_sig: None,
            features: vec![super::admins::FEATURE.into()],
        })
    }

    /// B2 (ruling 34): a device request for the TLS key it was made with
    /// and the Secure Enclave key `se_spki`, whose member ID this is.
    pub fn with_secure_enclave(mut self, se_spki: &[u8]) -> Self {
        self.member_id = member_id_from_spki(self.kind, se_spki);
        self.se_spki_der_b64 = Some(b64().encode(se_spki));
        self
    }

    /// Sign a B2 request with both keys, over the same bytes.
    pub fn sign_b2<E: std::fmt::Display>(
        self,
        sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
        se_sign: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
    ) -> Result<SignedJoinRequest, MeshError> {
        let bytes = self.signed_bytes()?;
        let se_sig = se_sign(&bytes).map_err(request_error)?;
        let mut signed = self.sign(sign)?;
        signed.se_sig = Some(b64().encode(se_sig));
        Ok(signed)
    }
}

impl SignedJoinRequest {
    /// Whether the joiner can read a policy that names added admins.
    pub fn reads_added_admins(&self) -> bool {
        self.features.iter().any(|f| f == super::admins::FEATURE)
    }

    /// The request and its key, if the ID is the key's, the signature holds
    /// and it was issued within ±10 minutes of `now`.
    pub fn verify(&self, now: i64) -> Result<(MeshJoinRequest, Vec<u8>), MeshError> {
        let verified = self.verify_key()?;
        if !within_skew(self.request.issued_at, now) {
            return Err(MeshError::Request(
                "issued more than 10 minutes from this machine's clock".into(),
            ));
        }
        Ok(verified)
    }

    /// [`Self::verify`] for a request that waited up to `held` seconds for an
    /// admin: older than that, or from a clock ahead of this one, it is
    /// refused, so an old request can't be brought back.
    pub fn verify_held(
        &self,
        now: i64,
        held: i64,
    ) -> Result<(MeshJoinRequest, Vec<u8>), MeshError> {
        let verified = self.verify_key()?;
        let age = now.saturating_sub(self.request.issued_at);
        if age > held.saturating_add(SKEW_SECONDS) || age < -SKEW_SECONDS {
            return Err(MeshError::Request(
                "the join request is too old, or from a clock ahead of this machine's: start the join again with a new code".into(),
            ));
        }
        Ok(verified)
    }

    /// [`Self::verify`] without the clock: the ID, every signature and the
    /// name. A device join is checked against the clock when it arrives,
    /// and its proof again when an admin approves it, up to a day later
    /// (C46).
    pub fn verify_key(&self) -> Result<(MeshJoinRequest, Vec<u8>), MeshError> {
        let request = &self.request;
        let spki = b64().decode(&request.spki_der_b64).map_err(request_error)?;
        let point =
            p256_point(&spki).ok_or_else(|| MeshError::Request("not a P-256 public key".into()))?;
        let bytes = request.signed_bytes()?;
        let check = |point: &[u8], sig: &str| {
            let sig = b64().decode(sig).map_err(request_error)?;
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
                .verify(&bytes, &sig)
                .map_err(|_| MeshError::Request("the signature does not verify".into()))
        };
        // B2 (ruling 20): the member ID is the Secure Enclave key's, and
        // both keys prove possession over the same bytes.
        let identity = match (&request.se_spki_der_b64, &self.se_sig) {
            (None, None) => spki.clone(),
            (Some(se_spki), Some(se_sig)) => {
                if request.kind != MemberKind::Device {
                    return Err(MeshError::Request(
                        "only a device joins with a Secure Enclave key beside its TLS key".into(),
                    ));
                }
                let se_spki = b64().decode(se_spki).map_err(request_error)?;
                let se_point = p256_point(&se_spki).ok_or_else(|| {
                    MeshError::Request("the Secure Enclave key is not a P-256 public key".into())
                })?;
                check(se_point, se_sig)?;
                se_spki
            }
            _ => {
                return Err(MeshError::Request(
                    "a Secure Enclave key and its signature come together".into(),
                ));
            }
        };
        if member_id_from_spki(request.kind, &identity) != request.member_id {
            return Err(MeshError::Request(
                "the member ID is not derived from its key".into(),
            ));
        }
        check(point, &self.sig)?;
        check_member_name(&request.name)?;
        Ok((request.clone(), spki))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::p256_spki;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};

    fn key() -> (EcdsaKeyPair, Vec<u8>) {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let spki = p256_spki(pair.public_key().as_ref()).unwrap();
        (pair, spki)
    }

    fn signed(pair: &EcdsaKeyPair, request: MeshJoinRequest) -> SignedJoinRequest {
        request
            .sign(|bytes| {
                pair.sign(&SystemRandom::new(), bytes)
                    .map(|s| s.as_ref().to_vec())
                    .map_err(|_| "sign")
            })
            .unwrap()
    }

    #[test]
    fn given_a_request_signed_by_its_key_should_verify_within_ten_minutes() {
        let (pair, spki) = key();
        let request = MeshJoinRequest::new(MemberKind::Computer, "studio", &spki, 1_000).unwrap();
        assert!(request.member_id.starts_with("m-"));
        let signed = signed(&pair, request.clone());
        let (verified, key) = signed.verify(1_000 + SKEW_SECONDS).unwrap();
        assert_eq!((verified, key), (request, spki));
        // What it can read is said beside the signature, so a machine from
        // before that passes the request on without breaking it (plan A8).
        assert!(signed.reads_added_admins());
        let mut older = signed.clone();
        older.features.clear();
        assert!(!older.reads_added_admins() && older.verify(1_000).is_ok());
        assert!(
            serde_json::to_value(&older)
                .unwrap()
                .get("features")
                .is_none()
        );
        assert!(signed.verify(1_000 + SKEW_SECONDS + 1).is_err());
        assert!(signed.verify(1_000 - SKEW_SECONDS - 1).is_err());
    }

    #[test]
    fn given_another_key_or_a_borrowed_id_should_refuse_the_request() {
        let (pair, spki) = key();
        let (other, other_spki) = key();
        // Signed by a key that is not the one it presents.
        let request = MeshJoinRequest::new(MemberKind::Computer, "studio", &spki, 0).unwrap();
        assert!(signed(&other, request.clone()).verify(0).is_err());
        // Claims an ID that is not its key's.
        let mut borrowed = MeshJoinRequest::new(MemberKind::Computer, "x", &other_spki, 0).unwrap();
        borrowed.member_id = request.member_id.clone();
        assert!(signed(&other, borrowed).verify(0).is_err());
        // A field changed after signing.
        let mut tampered = signed(&pair, request);
        tampered.request.name = "renamed".into();
        assert!(tampered.verify(0).is_err());
    }

    /// B2 (ruling 20): a device signs with both keys, and the member ID is
    /// the Secure Enclave key's.
    fn b2(
        tls: &EcdsaKeyPair,
        tls_spki: &[u8],
        se: &EcdsaKeyPair,
        se_spki: &[u8],
    ) -> SignedJoinRequest {
        let mut request = MeshJoinRequest::new(MemberKind::Device, "phone", tls_spki, 0).unwrap();
        request.member_id = member_id_from_spki(MemberKind::Device, se_spki);
        request.se_spki_der_b64 = Some(b64().encode(se_spki));
        let bytes = request.signed_bytes().unwrap();
        let sign = |pair: &EcdsaKeyPair| {
            b64().encode(pair.sign(&SystemRandom::new(), &bytes).unwrap().as_ref())
        };
        SignedJoinRequest {
            sig: sign(tls),
            se_sig: Some(sign(se)),
            features: Vec::new(),
            request,
        }
    }

    #[test]
    fn given_a_secure_enclave_key_beside_the_tls_key_should_need_both_signatures() {
        let (tls, tls_spki) = key();
        let (se, se_spki) = key();
        let signed = b2(&tls, &tls_spki, &se, &se_spki);
        let (request, spki) = signed.verify(0).unwrap();
        assert_eq!(spki, tls_spki, "the certificate is for the TLS key");
        assert_eq!(
            request.member_id,
            member_id_from_spki(MemberKind::Device, &se_spki)
        );

        // The member ID must be the Secure Enclave key's, not the TLS key's.
        let mut tls_id = signed.clone();
        tls_id.request.member_id = member_id_from_spki(MemberKind::Device, &tls_spki);
        assert!(tls_id.verify(0).is_err());
        // Each signature is checked.
        let (other, _) = key();
        let forged = b2(&tls, &tls_spki, &other, &se_spki);
        assert!(forged.verify(0).is_err(), "SE signature by another key");
        let forged = b2(&other, &tls_spki, &se, &se_spki);
        assert!(forged.verify(0).is_err(), "TLS signature by another key");
        // The key and its signature come together.
        let mut no_sig = signed.clone();
        no_sig.se_sig = None;
        assert!(no_sig.verify(0).is_err());
        let mut no_key = signed.clone();
        no_key.request.se_spki_der_b64 = None;
        assert!(no_key.verify(0).is_err());
        // Only a device.
        let mut computer =
            MeshJoinRequest::new(MemberKind::Computer, "mini", &tls_spki, 0).unwrap();
        computer.member_id = member_id_from_spki(MemberKind::Computer, &se_spki);
        computer.se_spki_der_b64 = Some(b64().encode(&se_spki));
        let bytes = computer.signed_bytes().unwrap();
        let computer = SignedJoinRequest {
            sig: b64().encode(tls.sign(&SystemRandom::new(), &bytes).unwrap().as_ref()),
            se_sig: Some(b64().encode(se.sign(&SystemRandom::new(), &bytes).unwrap().as_ref())),
            features: Vec::new(),
            request: computer,
        };
        assert!(computer.verify(0).is_err());
    }

    /// Outcome A's requests sign the bytes they always did: the B2 fields
    /// are left out, not `null`.
    #[test]
    fn given_no_secure_enclave_key_should_leave_the_b2_fields_out() {
        let (pair, spki) = key();
        let request = MeshJoinRequest::new(MemberKind::Device, "phone", &spki, 0).unwrap();
        let text = serde_json::to_string(&signed(&pair, request)).unwrap();
        assert!(!text.contains("se_"), "{text}");
    }

    #[test]
    fn given_a_reserved_or_unaddressable_name_should_refuse_it_on_both_sides() {
        let (pair, spki) = key();
        for name in [
            "local",
            "LOCAL",
            " Local ",
            "a:b",
            "",
            " ",
            "tab\t",
            "Studio 2",
            "mini\u{a0}2",
        ] {
            assert!(
                MeshJoinRequest::new(MemberKind::Computer, name, &spki, 0).is_err(),
                "joiner: {name:?}"
            );
            // A request built by hand still meets the signer's check.
            let mut request = MeshJoinRequest::new(MemberKind::Computer, "ok", &spki, 0).unwrap();
            request.name = name.into();
            assert!(
                signed(&pair, request).verify(0).is_err(),
                "signer: {name:?}"
            );
        }
        for name in ["localhost", "my-local", "mini.lan", "Studio-2"] {
            assert!(check_member_name(name).is_ok(), "{name:?}");
        }
    }

    /// #578 review 9: any `issued_at` is a comparison, never an overflow.
    #[test]
    fn given_any_issued_at_should_compare_without_overflow() {
        assert!(within_skew(1_000, 1_000 + SKEW_SECONDS));
        assert!(!within_skew(1_000, 1_000 + SKEW_SECONDS + 1));
        assert!(!within_skew(i64::MIN, 1_800_000_000));
        assert!(!within_skew(i64::MAX, -1_800_000_000));
        assert!(!within_skew(1_800_000_000 + i64::MIN / 2, 1_800_000_000));
        // Wrapping subtraction would make these 1 apart.
        assert!(!within_skew(i64::MIN, i64::MAX));
        assert!(!within_skew(i64::MAX, i64::MIN));
    }

    /// Rev 2.8.6 ruling 28: the first 8 characters, prefix included.
    #[test]
    fn given_a_member_id_should_fingerprint_its_first_eight_characters() {
        assert_eq!(fingerprint("d-kzvwo7abcdefgh"), "d-kzvwo7");
        assert_eq!(fingerprint("d-abc"), "d-abc");
    }
}

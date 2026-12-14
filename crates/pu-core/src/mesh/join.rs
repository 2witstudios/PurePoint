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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshJoinRequest {
    pub member_id: String,
    pub kind: MemberKind,
    pub name: String,
    pub spki_der_b64: String,
    /// Not checked against a replay cache, on purpose: submitting a request
    /// takes the admin's SSH or socket, and a replay only re-issues a
    /// certificate for the joiner's own key.
    pub nonce: String,
    /// Unix seconds.
    pub issued_at: i64,
}

/// A join request with the member key's signature (base64 ASN.1 DER).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignedJoinRequest {
    pub request: MeshJoinRequest,
    pub sig: String,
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
            "the name {name:?} is reserved: `{RESERVED_MEMBER_NAME}:<id>` always means this computer; rename the computer"
        )));
    }
    if name.contains(':') {
        return Err(MeshError::Request(format!(
            "the name {name:?} contains ':', which separates a machine from an ID in an address; rename the computer"
        )));
    }
    // `<name>:<id>` is one shell word (ruling 12.7).
    if name.chars().any(char::is_whitespace) {
        return Err(MeshError::Request(format!(
            "the name {name:?} contains a space, so `<name>:<id>` would not be one word; rename the computer (PU_COMPUTER_NAME)"
        )));
    }
    Ok(())
}

impl MeshJoinRequest {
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
        })
    }
}

impl SignedJoinRequest {
    /// The request and its key, if the ID is the key's, the signature holds
    /// and it was issued within ±10 minutes of `now`.
    pub fn verify(&self, now: i64) -> Result<(MeshJoinRequest, Vec<u8>), MeshError> {
        let request = &self.request;
        let spki = b64().decode(&request.spki_der_b64).map_err(request_error)?;
        let point =
            p256_point(&spki).ok_or_else(|| MeshError::Request("not a P-256 public key".into()))?;
        if member_id_from_spki(request.kind, &spki) != request.member_id {
            return Err(MeshError::Request(
                "the member ID is not derived from its key".into(),
            ));
        }
        let sig = b64().decode(&self.sig).map_err(request_error)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
            .verify(&request.signed_bytes()?, &sig)
            .map_err(|_| MeshError::Request("the signature does not verify".into()))?;
        if (request.issued_at - now).abs() > SKEW_SECONDS {
            return Err(MeshError::Request(
                "issued more than 10 minutes from this computer's clock".into(),
            ));
        }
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
}

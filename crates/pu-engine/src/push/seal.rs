//! `pp1` sealed boxes: a notification preview encrypted to one device's
//! X25519 key, so neither the push relay nor Apple can read it.
//!
//! ```text
//! pp1.<base64url, no padding: ephemeral public key (32) | nonce (12) | ciphertext | tag (16)>
//! key = HKDF-SHA256(ikm = X25519(ephemeral, device),
//!                   salt = ephemeral public key | device public key,
//!                   info = "purepoint push preview v1"), 32 bytes
//! box = ChaCha20-Poly1305(key, nonce, plaintext, aad = the push's event key)
//! ```
//!
//! The iOS Notification Service Extension opens it with CryptoKit
//! (`Curve25519.KeyAgreement`, `HKDF<SHA256>`, `ChaChaPoly`). Binding the
//! event key as associated data keeps a box from being replayed under another
//! notification.
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

const PREFIX: &str = "pp1.";
const INFO: &[u8] = b"purepoint push preview v1";

/// The device key from its base64 form, when it is a usable X25519 key.
pub(crate) fn device_key(base64: &str) -> Option<[u8; 32]> {
    let bytes = STANDARD
        .decode(base64.trim())
        .or_else(|_| URL_SAFE_NO_PAD.decode(base64.trim()))
        .ok()?;
    let key: [u8; 32] = bytes.try_into().ok()?;
    // An all-zero key (or any low-order point) would make every shared secret
    // predictable; the agreement check in `seal_with` catches the rest.
    (key != [0; 32]).then_some(key)
}

/// Seal `plaintext` to `device` with fresh randomness.
pub(crate) fn seal(device: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Option<String> {
    seal_with(rand::random(), rand::random(), device, aad, plaintext)
}

/// Seal with a given ephemeral secret and nonce: deterministic, for test vectors.
pub(crate) fn seal_with(
    ephemeral: [u8; 32],
    nonce: [u8; 12],
    device: &[u8; 32],
    aad: &[u8],
    plaintext: &[u8],
) -> Option<String> {
    let ephemeral = StaticSecret::from(ephemeral);
    let ephemeral_public = PublicKey::from(&ephemeral);
    let device = PublicKey::from(*device);
    let shared = ephemeral.diffie_hellman(&device);
    if !shared.was_contributory() {
        return None;
    }
    let key = derive(
        shared.as_bytes(),
        ephemeral_public.as_bytes(),
        device.as_bytes(),
    );
    let cipher = ChaCha20Poly1305::new_from_slice(&key).ok()?;
    let sealed = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .ok()?;
    let mut out = Vec::with_capacity(32 + 12 + sealed.len());
    out.extend_from_slice(ephemeral_public.as_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Some(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(out)))
}

fn derive(shared: &[u8; 32], ephemeral: &[u8; 32], device: &[u8; 32]) -> [u8; 32] {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(ephemeral);
    salt[32..].copy_from_slice(device);
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared)
        .expand(INFO, &mut key)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

/// Open a box with the device's secret key (what the iOS extension does).
#[cfg(test)]
pub(crate) fn open(secret: [u8; 32], aad: &[u8], sealed: &str) -> Option<Vec<u8>> {
    let raw = URL_SAFE_NO_PAD.decode(sealed.strip_prefix(PREFIX)?).ok()?;
    if raw.len() < 32 + 12 + 16 {
        return None;
    }
    let ephemeral: [u8; 32] = raw[..32].try_into().ok()?;
    let nonce: [u8; 12] = raw[32..44].try_into().ok()?;
    let secret = StaticSecret::from(secret);
    let device = PublicKey::from(&secret);
    let shared = secret.diffie_hellman(&PublicKey::from(ephemeral));
    let key = derive(shared.as_bytes(), &ephemeral, device.as_bytes());
    ChaCha20Poly1305::new_from_slice(&key)
        .ok()?
        .decrypt(
            &nonce.into(),
            Payload {
                msg: &raw[44..],
                aad,
            },
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_SECRET: [u8; 32] = [7; 32];

    fn device_public() -> [u8; 32] {
        *PublicKey::from(&StaticSecret::from(DEVICE_SECRET)).as_bytes()
    }

    #[test]
    fn given_a_device_key_should_seal_so_only_that_device_opens_it_under_the_same_event() {
        let sealed = seal(&device_public(), b"event-1", b"Ship it?").unwrap();
        assert!(sealed.starts_with("pp1."));
        assert_eq!(
            open(DEVICE_SECRET, b"event-1", &sealed).unwrap(),
            b"Ship it?"
        );
        assert_eq!(open([8; 32], b"event-1", &sealed), None, "another device");
        assert_eq!(
            open(DEVICE_SECRET, b"event-2", &sealed),
            None,
            "another event"
        );
        let mut tampered = sealed.clone();
        tampered.pop();
        tampered.push(if sealed.ends_with('A') { 'B' } else { 'A' });
        assert_eq!(open(DEVICE_SECRET, b"event-1", &tampered), None);
        assert_ne!(
            seal(&device_public(), b"event-1", b"Ship it?").unwrap(),
            sealed,
            "fresh randomness"
        );
    }

    #[test]
    fn given_fixed_inputs_should_produce_the_shared_test_vector() {
        // The same vector is opened by the iOS extension's tests: change both together.
        let sealed =
            seal_with([1; 32], [2; 12], &device_public(), b"e", b"{\"b\":\"hi\"}").unwrap();
        assert_eq!(sealed, include_str!("seal_vector.txt").trim());
        assert_eq!(
            STANDARD.encode(device_public()),
            include_str!("seal_vector_key.txt").trim()
        );
    }

    #[test]
    fn given_bad_keys_should_refuse_them() {
        assert_eq!(device_key("not base64!"), None);
        assert_eq!(device_key(&STANDARD.encode([1u8; 31])), None);
        assert_eq!(device_key(&STANDARD.encode([0u8; 32])), None);
        assert_eq!(
            device_key(&STANDARD.encode(device_public())),
            Some(device_public())
        );
        assert_eq!(
            device_key(&URL_SAFE_NO_PAD.encode(device_public())),
            Some(device_public())
        );
        // A low-order point gives a non-contributory secret.
        let mut low_order = [0u8; 32];
        low_order[0] = 1;
        assert_eq!(seal(&low_order, b"e", b"x"), None);
    }
}

//! The macOS Secure Enclave key. The enclave makes the key and never releases
//! it; what is stored is the enclave's token blob for it, which only this
//! Mac's enclave can use. The key is not added to a keychain, so the daemon
//! needs no keychain entitlement.

use std::fmt;
use std::path::Path;

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::error::CFError;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use security_framework::key::{Algorithm, GenerateKeyOptions, KeyType, SecKey, Token};
use security_framework_sys::item::{
    kSecAttrIsPermanent, kSecAttrKeySizeInBits, kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom,
    kSecAttrTokenID, kSecAttrTokenIDSecureEnclave,
};
use security_framework_sys::key::SecKeyCreateRandomKey;

use super::{Backend, IdentityError, MachineIdentity, p256_spki, read_private, write_new_private};

/// The attribute holding a token key's blob (`kSecAttrTokenOID`).
const TOKEN_OID: &str = "toid";

pub(super) struct SecureEnclaveKey {
    key: SecKey,
    spki: Vec<u8>,
}

impl fmt::Debug for SecureEnclaveKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecureEnclaveKey")
            .field("machine_id", &self.machine_id())
            .finish_non_exhaustive()
    }
}

fn unavailable(reason: impl fmt::Display) -> IdentityError {
    IdentityError::Unavailable {
        backend: Backend::SecureEnclave,
        reason: reason.to_string(),
    }
}

/// Makes a new enclave key and writes its token blob to `path`.
pub(super) fn create(path: &Path) -> Result<SecureEnclaveKey, IdentityError> {
    let mut options = GenerateKeyOptions::default();
    options
        .set_key_type(KeyType::ec_sec_prime_random())
        .set_size_in_bits(256)
        .set_token(Token::SecureEnclave);
    let key = SecKey::new(&options).map_err(|e| unavailable(e.description()))?;
    let attributes = key.attributes();
    let blob = attributes
        .find(CFString::from_static_string(TOKEN_OID).as_CFTypeRef())
        .map(|value| unsafe { CFData::wrap_under_get_rule(*value as _) })
        .ok_or_else(|| unavailable("the enclave key has no token blob"))?;
    write_new_private(path, blob.bytes())?;
    from_key(key)
}

/// The enclave key whose blob is at `path`, if there is one.
pub(super) fn load(path: &Path) -> Result<Option<SecureEnclaveKey>, IdentityError> {
    let Some(blob) = read_private(path)? else {
        return Ok(None);
    };
    let attributes = unsafe {
        CFDictionary::from_CFType_pairs(&[
            (
                CFString::wrap_under_get_rule(kSecAttrKeyType).as_CFType(),
                CFString::wrap_under_get_rule(kSecAttrKeyTypeECSECPrimeRandom).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrKeySizeInBits).as_CFType(),
                CFNumber::from(256i32).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrTokenID).as_CFType(),
                CFString::wrap_under_get_rule(kSecAttrTokenIDSecureEnclave).as_CFType(),
            ),
            (
                CFString::from_static_string(TOKEN_OID).as_CFType(),
                CFData::from_buffer(&blob).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrIsPermanent).as_CFType(),
                CFBoolean::false_value().as_CFType(),
            ),
        ])
    };
    // `GenerateKeyOptions` cannot carry a token blob, so this calls
    // SecKeyCreateRandomKey directly (what the deprecated `SecKey::generate` did).
    let mut error = std::ptr::null_mut();
    let key = unsafe { SecKeyCreateRandomKey(attributes.as_concrete_TypeRef(), &mut error) };
    if key.is_null() {
        let reason = if error.is_null() {
            "unknown error".to_owned()
        } else {
            unsafe { CFError::wrap_under_create_rule(error) }
                .description()
                .to_string()
        };
        return Err(unavailable(format!(
            "could not open the enclave key in {}: {reason}",
            path.display()
        )));
    }
    let key = unsafe { SecKey::wrap_under_create_rule(key) };
    from_key(key).map(Some)
}

fn from_key(key: SecKey) -> Result<SecureEnclaveKey, IdentityError> {
    let point = key
        .public_key()
        .and_then(|public| public.external_representation())
        .ok_or_else(|| unavailable("the enclave key has no public key"))?;
    let spki = p256_spki(point.bytes())?;
    Ok(SecureEnclaveKey { key, spki })
}

impl MachineIdentity for SecureEnclaveKey {
    fn backend(&self) -> Backend {
        Backend::SecureEnclave
    }

    fn public_key_spki(&self) -> &[u8] {
        &self.spki
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
        self.key
            .create_signature(Algorithm::ECDSASignatureMessageX962SHA256, message)
            .map_err(|e| IdentityError::Key(format!("enclave signing failed: {}", e.description())))
    }
}

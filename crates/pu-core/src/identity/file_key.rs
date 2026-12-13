//! The file key: a P-256 PKCS#8 document in a 0600 file. Every platform can
//! use it, but only by explicit choice where hardware storage exists.

use std::fmt;
use std::path::Path;

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

use super::{Backend, IdentityError, MachineIdentity, p256_spki, read_private, write_new_private};

pub(super) struct FileKey {
    pair: EcdsaKeyPair,
    spki: Vec<u8>,
    rng: SystemRandom,
}

impl fmt::Debug for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileKey")
            .field("machine_id", &self.machine_id())
            .finish_non_exhaustive()
    }
}

/// Makes a new key and writes it to `path`, which must not exist.
pub(super) fn create(path: &Path) -> Result<FileKey, IdentityError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| IdentityError::Key("could not generate a P-256 key".into()))?;
    write_new_private(path, pkcs8.as_ref())?;
    from_pkcs8(pkcs8.as_ref(), rng)
}

/// The key at `path`, if there is one.
pub(super) fn load(path: &Path) -> Result<Option<FileKey>, IdentityError> {
    let Some(pkcs8) = read_private(path)? else {
        return Ok(None);
    };
    from_pkcs8(&pkcs8, SystemRandom::new())
        .map(Some)
        .map_err(|e| IdentityError::Corrupt(format!("{}: {e}", path.display())))
}

fn from_pkcs8(pkcs8: &[u8], rng: SystemRandom) -> Result<FileKey, IdentityError> {
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &rng)
        .map_err(|e| IdentityError::Corrupt(format!("not a P-256 PKCS#8 key: {e}")))?;
    let spki = p256_spki(pair.public_key().as_ref())?;
    Ok(FileKey { pair, spki, rng })
}

impl MachineIdentity for FileKey {
    fn backend(&self) -> Backend {
        Backend::File
    }

    fn public_key_spki(&self) -> &[u8] {
        &self.spki
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
        self.pair
            .sign(&self.rng, message)
            .map(|signature| signature.as_ref().to_vec())
            .map_err(|_| IdentityError::Key("file key signing failed".into()))
    }
}

//! A machine key held in memory: the file backend's algorithm without the
//! file. For tests, here and in the crates that use pu-core.

use std::sync::Arc;

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};

use super::{Backend, IdentityError, MachineIdentity, p256_spki};

#[derive(Debug)]
pub struct MemoryKey {
    pair: EcdsaKeyPair,
    spki: Vec<u8>,
}

impl MemoryKey {
    /// A new P-256 key.
    pub fn generate() -> Arc<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("a P-256 key");
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .expect("its own PKCS#8");
        let spki = p256_spki(pair.public_key().as_ref()).expect("a P-256 point");
        Arc::new(Self { pair, spki })
    }
}

impl MachineIdentity for MemoryKey {
    fn backend(&self) -> Backend {
        Backend::File
    }

    fn public_key_spki(&self) -> &[u8] {
        &self.spki
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
        self.pair
            .sign(&SystemRandom::new(), message)
            .map(|signature| signature.as_ref().to_vec())
            .map_err(|_| IdentityError::Key("could not sign".into()))
    }
}

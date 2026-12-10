//! The mesh edge (C21, Rev 2.5): the TLS profile and the listener.
//!
//! - TLS 1.3 only, ECDSA P-256 SHA-256 only (certificates and handshake
//!   signatures), key exchange X25519 or secp256r1.
//! - Both sides present a member certificate checked against the pinned
//!   root by [`super::verify`].
//! - A client dials an expected member ID: it sends SNI
//!   `<member-id>.mesh.pu` and accepts only that member, so no route can
//!   swap who answers. A server answers only its own name.
//! - No resumption and no 0-RTT: every session is a full mutual handshake,
//!   so a revocation always meets a fresh certificate check.
//! - The machine key signs through [`MachineKey`]: it never leaves its
//!   backend (Secure Enclave, TPM or file).

use std::fmt;
use std::sync::Arc;

use pu_core::identity::MachineIdentity;
use rustls::client::{ResolvesClientCert, Resumption};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::server::{ClientHello, NoServerSessionStorage, ResolvesServerCert};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::time_provider::{DefaultTimeProvider, TimeProvider};
use rustls::{Error, SignatureAlgorithm, SignatureScheme};

use super::verify::{ClientVerifier, SCHEME, ServerVerifier, Trust};

/// This computer's member certificate and its machine key.
#[derive(Clone)]
pub struct Credentials {
    pub cert_der: Vec<u8>,
    pub member_id: String,
    pub key: Arc<dyn MachineIdentity>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("member_id", &self.member_id)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    fn certified_key(&self) -> Arc<CertifiedKey> {
        Arc::new(CertifiedKey::new(
            vec![CertificateDer::from(self.cert_der.clone())],
            Arc::new(MachineKey(self.key.clone())),
        ))
    }
}

/// The machine key as a rustls signing key: every signature is made by the
/// key's backend (C21). A failure aborts the handshake and names the
/// backend's error, never the key.
#[derive(Clone)]
pub struct MachineKey(pub Arc<dyn MachineIdentity>);

impl fmt::Debug for MachineKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MachineKey")
    }
}

impl SigningKey for MachineKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SCHEME)
            .then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }

    fn public_key(&self) -> Option<rustls::pki_types::SubjectPublicKeyInfoDer<'_>> {
        Some(self.0.public_key_spki().into())
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

impl Signer for MachineKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.sign(message).map_err(|error| {
            tracing::warn!(%error, "the machine key could not sign a mesh handshake");
            Error::General(format!("machine key: {error}"))
        })
    }

    fn scheme(&self) -> SignatureScheme {
        SCHEME
    }
}

/// Answers only this member's own name.
#[derive(Debug)]
struct OwnName {
    name: String,
    key: Arc<CertifiedKey>,
}

impl ResolvesServerCert for OwnName {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        (hello.server_name() == Some(self.name.as_str())).then(|| self.key.clone())
    }
}

#[derive(Debug)]
struct OwnCert(Arc<CertifiedKey>);

impl ResolvesClientCert for OwnCert {
    fn resolve(&self, _hints: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        schemes.contains(&SCHEME).then(|| self.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// The ring provider narrowed to the mesh profile: TLS 1.3 suites and the
/// X25519 and secp256r1 key exchanges. (ring has no post-quantum hybrid,
/// which is what its provider's deprecation notes; the key exchanges are
/// named here anyway.)
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    use rustls::crypto::ring as r;
    Arc::new(CryptoProvider {
        cipher_suites: vec![
            r::cipher_suite::TLS13_AES_128_GCM_SHA256,
            r::cipher_suite::TLS13_AES_256_GCM_SHA384,
            r::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ],
        kx_groups: vec![r::kx_group::X25519, r::kx_group::SECP256R1],
        ..r::default_provider()
    })
}

/// Key logging (`PU_MESH_KEYLOG=1`) exists only in debug builds (Rev 2.5
/// A7); a release build ignores the variable and says so once.
fn key_log() -> Option<Arc<dyn rustls::KeyLog>> {
    let asked = std::env::var_os("PU_MESH_KEYLOG").is_some_and(|v| v == "1");
    #[cfg(debug_assertions)]
    if asked {
        return Some(Arc::new(rustls::KeyLogFile::new()));
    }
    #[cfg(not(debug_assertions))]
    if asked {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!("PU_MESH_KEYLOG is ignored in a release build"));
    }
    None
}

/// The system clock, which every session's certificate checks read.
pub fn system_clock() -> Arc<dyn TimeProvider> {
    Arc::new(DefaultTimeProvider)
}

/// The listener's TLS configuration (C21), checking certificates at
/// `clock`'s time.
pub fn server_config(
    trust: &Trust,
    me: &Credentials,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ServerConfig, Error> {
    let mut config = rustls::ServerConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(ClientVerifier {
            trust: trust.clone(),
        }))
        .with_cert_resolver(Arc::new(OwnName {
            name: super::server_name(&me.member_id),
            key: me.certified_key(),
        }));
    config.alpn_protocols = vec![super::ALPN_PEER.to_vec()];
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.max_early_data_size = 0;
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

/// A dialler's TLS configuration for `expected` (C21).
pub fn client_config(
    trust: &Trust,
    me: &Credentials,
    expected: &str,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ClientConfig, Error> {
    let mut config = rustls::ClientConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ServerVerifier {
            trust: trust.clone(),
            expected: expected.to_string(),
        }))
        .with_client_cert_resolver(Arc::new(OwnCert(me.certified_key())));
    config.alpn_protocols = vec![super::ALPN_PEER.to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

#[cfg(test)]
#[path = "edge_tests.rs"]
mod tests;

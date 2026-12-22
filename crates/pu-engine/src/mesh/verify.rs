//! Peer certificate verification, the same code both ways (C21, Rev 2.5).
//!
//! - Both sides present a member certificate signed by the pinned mesh root
//!   and nothing else: no system roots, no intermediates. It is checked
//!   with [`verify_session_member`]: the chain, both EKUs, the mesh binding,
//!   the ID derived from the key, 5 minutes of `not_before` leeway and none
//!   at expiry (A2).
//! - A client accepts exactly the member it dialled: the SNI it sent and the
//!   certificate's member ID must both name it.
//! - Handshake signatures are ECDSA P-256 SHA-256 only, checked with ring.

use std::fmt;

use pu_core::mesh::root::{MemberCert, MemberKind, verify_session_member};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};

/// The only signature scheme a mesh session uses, both ways.
pub const SCHEME: SignatureScheme = SignatureScheme::ECDSA_NISTP256_SHA256;

/// What a session trusts: the pinned root and the mesh it names.
#[derive(Clone, PartialEq, Eq)]
pub struct Trust {
    pub root_der: Vec<u8>,
    pub mesh_id: String,
}

impl fmt::Debug for Trust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trust")
            .field("mesh_id", &self.mesh_id)
            .finish_non_exhaustive()
    }
}

impl Trust {
    /// The member a presented certificate names, checked against the pin
    /// at `now`.
    pub fn verify(&self, cert: &[u8], now: i64) -> Result<MemberCert, Error> {
        verify_session_member(&self.root_der, cert, &self.mesh_id, now).map_err(|error| {
            tracing::warn!(%error, "a mesh peer's certificate was refused");
            Error::General(format!("mesh certificate: {error}"))
        })
    }
}

/// Check a TLS 1.3 handshake signature: P-256 SHA-256 by the certificate's
/// key, nothing else.
pub(super) fn verify_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    if dss.scheme != SCHEME {
        return Err(Error::PeerMisbehaved(
            rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme,
        ));
    }
    let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
        .map_err(|_| Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
    let point = parsed.public_key().subject_public_key.data.as_ref();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
        .verify(message, dss.signature())
        .map(|()| HandshakeSignatureValid::assertion())
        .map_err(|_| Error::InvalidCertificate(rustls::CertificateError::BadSignature))
}

fn unix(now: UnixTime) -> i64 {
    i64::try_from(now.as_secs()).unwrap_or(i64::MAX)
}

/// The server side's check of a client: a member of this mesh of `kind`
/// (its roster, revocation and grants are checked after the handshake,
/// C22). A certificate of the other kind fails in the handshake with
/// `bad_certificate`: a device on `pu-peer/2` or `pu-hub/2`, or a computer
/// on `pu-device/3` (Rev 2.8.5 ruling 21).
#[derive(Debug)]
pub struct ClientVerifier {
    pub(super) trust: Trust,
    pub(super) kind: MemberKind,
}

impl ClientCertVerifier for ClientVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if !intermediates.is_empty() {
            return Err(Error::General(
                "a mesh certificate has no intermediates".into(),
            ));
        }
        let member = self.trust.verify(end_entity.as_ref(), unix(now))?;
        if member.kind != self.kind {
            // Ruling 21: a member of the other kind for the protocol it
            // offered (a computer on `pu-device/3`, a device on
            // `pu-peer/2`). rustls sends `bad_certificate` for this error
            // (`Other` would be `certificate_unknown`).
            tracing::debug!(
                member_id = %member.member_id,
                kind = ?member.kind,
                "a member certificate of the wrong kind for its protocol"
            );
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::NotValidForName,
            ));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }
}

/// The client side's check of a server: exactly the member it dialled.
#[derive(Debug)]
pub struct ServerVerifier {
    pub(super) trust: Trust,
    pub(super) expected: String,
}

impl ServerCertVerifier for ServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if !intermediates.is_empty() {
            return Err(Error::General(
                "a mesh certificate has no intermediates".into(),
            ));
        }
        if server_name.to_str() != super::server_name(&self.expected) {
            return Err(Error::General("dialled the wrong server name".into()));
        }
        let member = self.trust.verify(end_entity.as_ref(), unix(now))?;
        if member.member_id != self.expected {
            tracing::warn!(
                expected = %self.expected,
                answered = %member.member_id,
                "a mesh route answered with another member"
            );
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::NotValidForName,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }
}

/// The member a finished handshake's peer certificate names, checked again
/// (the verifiers cannot hand it back).
pub fn peer_member(
    trust: &Trust,
    certs: Option<&[CertificateDer<'_>]>,
    now: i64,
) -> Result<MemberCert, Error> {
    let cert = certs
        .and_then(|certs| certs.first())
        .ok_or(Error::NoCertificatesPresented)?;
    trust.verify(cert.as_ref(), now)
}

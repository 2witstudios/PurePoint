//! Mesh sessions and direct routes (P2: MESH-EDGE, MESH-PEER, MESH-INGRESS;
//! contracts C21–C27, Rev 2.5).
//!
//! - [`verify`]: peer certificates against the pinned root, both ways (C21).
//! - [`edge`]: the TLS profile and the listener (C21).

pub mod bridge;
pub mod device;
pub mod discovery;
pub mod edge;
pub mod enroll;
#[cfg(test)]
mod hostile_hub_tests;
pub mod hub;
pub mod ingress;
#[cfg(test)]
mod ingress_tests;
pub mod link;
pub mod monitor;
#[cfg(test)]
mod monitor_tests;
pub mod peer;
#[cfg(test)]
mod peer_tests;
pub mod prefixed;
pub mod route;
#[cfg(test)]
mod session_tests;
pub mod sessions;
pub mod ssh_route;
pub mod verify;

/// What this computer presents and trusts in a session, read from the
/// mesh state when a session starts.
#[derive(Debug, Clone)]
pub struct Identity {
    pub trust: verify::Trust,
    pub me: edge::Credentials,
    /// The policy version in force, for the hello (C22).
    pub policy_version: u64,
}

/// What a session presents, cached by the engine: the identity, its TLS
/// server configuration, and when the certificate expires.
#[derive(Clone)]
pub(crate) struct EdgeState {
    pub identity: Identity,
    pub server: std::sync::Arc<rustls::ServerConfig>,
    /// `pu-enroll/1`'s configuration (C46).
    pub enrol: std::sync::Arc<rustls::ServerConfig>,
    /// `pu-device/1`'s configuration (C45).
    pub device: std::sync::Arc<rustls::ServerConfig>,
    pub expires_at: i64,
    /// The verified policy in force, read with the identity and kept until
    /// the mesh state changes: the front door and the hub read it from
    /// here, never from disk (P4 gate, ruling d; P2 review #3).
    pub policy: std::sync::Arc<pu_core::mesh::policy::Policy>,
}

/// Whether the roster in force lists a peer with the certificate it
/// presented (C22 step 4, A5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Roster {
    Present,
    /// Admitted with default reads only; the audit marks it.
    Absent,
}

/// The ALPN value of the computer-to-computer protocol (C21).
pub const ALPN_PEER: &[u8] = b"pu-peer/1";

/// The ALPN value of a link to the hub (C35).
pub const ALPN_HUB: &[u8] = b"pu-hub/1";

/// The ALPN value of a device's session (C45).
pub const ALPN_DEVICE: &[u8] = b"pu-device/1";

/// The name a member answers to in TLS (SNI and the certificate's
/// dNSName): `<member-id>.mesh.pu` (C17, C21).
pub fn server_name(member_id: &str) -> String {
    format!("{member_id}.mesh.pu")
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

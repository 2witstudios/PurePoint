//! Mesh sessions and direct routes (P2: MESH-EDGE, MESH-PEER, MESH-INGRESS;
//! contracts C21–C27, Rev 2.5).
//!
//! - [`verify`]: peer certificates against the pinned root, both ways (C21).
//! - [`edge`]: the TLS profile and the listener (C21).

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
pub mod join;
pub mod link;
pub mod monitor;
#[cfg(test)]
mod monitor_tests;
mod outdated;
pub mod peer;
#[cfg(test)]
mod peer_tests;
pub mod prefixed;
pub mod route;
#[cfg(test)]
mod session_tests;
pub mod sessions;
pub mod spread;
pub mod verify;
pub mod wake;

/// What this computer presents and trusts in a session, read from the
/// mesh state when a session starts.
#[derive(Debug, Clone)]
pub struct Identity {
    pub trust: verify::Trust,
    pub me: edge::Credentials,
    /// Where the policy in force stands and which it is, for the hello
    /// (C22, MESH-ISSUE.23, V9).
    pub policy: pu_core::mesh::policy::Standing,
}

/// What a session presents, cached by the engine: the identity, its TLS
/// server configuration, and when the certificate expires.
#[derive(Clone)]
pub(crate) struct EdgeState {
    pub identity: Identity,
    pub server: std::sync::Arc<rustls::ServerConfig>,
    /// `pu-enroll/1`'s configuration (C46).
    pub enrol: std::sync::Arc<rustls::ServerConfig>,
    /// `pu-device/3`'s configuration (C45).
    pub device: std::sync::Arc<rustls::ServerConfig>,
    pub expires_at: i64,
    /// The verified policy in force, read with the identity and kept until
    /// the mesh state changes: the front door and the hub read it from
    /// here, never from disk (P4 gate, ruling d; P2 review #3).
    pub policy: std::sync::Arc<pu_core::mesh::policy::Policy>,
}

/// The ALPN value of the computer-to-computer protocol (C21).
pub const ALPN_PEER: &[u8] = b"pu-peer/2";

/// The ALPN value of a link to the hub (C35).
pub const ALPN_HUB: &[u8] = b"pu-hub/2";

/// The ALPN value of a device's session carrying the daemon's own protocol
/// (C1): the MACH-013 mux, one daemon connection per channel, every request
/// the device's.
pub const ALPN_DEVICE: &[u8] = b"pu-device/3";

/// The name a member answers to in TLS (SNI and the certificate's
/// dNSName): `<member-id>.mesh.pu` (C17, C21).
pub fn server_name(member_id: &str) -> String {
    format!("{member_id}.mesh.pu")
}

/// What a session that carries only its control channel may hold: a link's
/// longest line is 1 MiB ([`link`]).
const CONTROL_BUDGET: usize = 4 * 1024 * 1024;

/// How a session with only a control channel is served.
fn control_config() -> pu_transport::mux::ServerConfig {
    pu_transport::mux::ServerConfig::new(pu_transport::budget::Member::standalone(CONTROL_BUDGET))
}

/// For a session with only one channel: hands the first one opened to the
/// future returned beside it, and refuses every other, saying `message`.
fn only_channel(
    message: String,
) -> (
    impl FnMut(pu_transport::mux::MuxStream) -> Result<(), pu_transport::mux::OpenRefusal>,
    impl Future<Output = Option<pu_transport::mux::MuxStream>>,
) {
    let (first, opened) = tokio::sync::oneshot::channel();
    let mut first = Some(first);
    let accept = move |stream| match first.take() {
        Some(first) => {
            let _ = first.send(stream);
            Ok(())
        }
        None => Err(pu_transport::mux::OpenRefusal {
            reason: pu_transport::mux::frame::REASON_OTHER,
            message: message.clone(),
        }),
    };
    (accept, async { opened.await.ok() })
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

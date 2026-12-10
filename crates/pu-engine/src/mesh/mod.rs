//! Mesh sessions and direct routes (P2: MESH-EDGE, MESH-PEER, MESH-INGRESS;
//! contracts C21–C27, Rev 2.5).
//!
//! - [`verify`]: peer certificates against the pinned root, both ways (C21).
//! - [`edge`]: the TLS profile and the listener (C21).

pub mod edge;
pub mod verify;

/// The ALPN value of the computer-to-computer protocol (C21).
pub const ALPN_PEER: &[u8] = b"pu-peer/1";

/// The name a member answers to in TLS (SNI and the certificate's
/// dNSName): `<member-id>.mesh.pu` (C17, C21).
pub fn server_name(member_id: &str) -> String {
    format!("{member_id}.mesh.pu")
}

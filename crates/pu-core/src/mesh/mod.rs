//! The mesh root, member certificates and the signed policy (MESH-ROOT,
//! hub plan C17–C20).

pub mod address;
pub mod admins;
pub mod invite;
pub mod jcs;
pub mod join;
pub mod join_code;
pub mod machine_address;
pub mod policy;
pub mod reach;
pub mod root;
pub mod store;
pub mod wake;

/// Whether the member ID `member` is a computer's.
pub fn is_computer(member: &str) -> bool {
    member.starts_with("m-")
}

/// Whether the member ID `member` is a phone's or a tablet's.
pub fn is_device(member: &str) -> bool {
    member.starts_with("d-")
}

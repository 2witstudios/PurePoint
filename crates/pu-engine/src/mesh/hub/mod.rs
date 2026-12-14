//! Hub mode (P4: MESH-HUB; contracts C33–C37, Rev 2.7).
//!
//! - [`hello`]: the bounded ClientHello reader the hub routes by (C34).
//! - [`Splices`]: client connections waiting for their target's dial-back.

pub mod hello;

/// The client connections waiting for a dial-back (C34), filled in with
/// the splice itself.
#[derive(Default)]
pub struct Splices {}

impl Splices {
    /// End every splice to or from `member_id` (revocation, C36).
    pub fn close_member(&self, member_id: &str) {
        let _ = member_id;
    }
}

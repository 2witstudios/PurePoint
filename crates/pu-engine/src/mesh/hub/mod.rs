//! Hub mode (P4: MESH-HUB; contracts C33–C37, Rev 2.7).
//!
//! - [`hello`]: the bounded ClientHello reader the hub routes by (C34).
//! - [`splice`]: dial-back matching and the byte splice (C34, C37).

pub mod hello;
pub mod splice;

pub use splice::Splices;

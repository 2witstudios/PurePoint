//! Credential storage backed by the Windows Credential Manager (REQ-WINAPP-075).
//!
//! - `chat`: Point Guard's local chat credential (`Services/PiPairingSecret.swift`), service
//!   `PurePoint.PointGuard.Pairing` with the endpoint as account (WIN-9.7).

pub mod chat;

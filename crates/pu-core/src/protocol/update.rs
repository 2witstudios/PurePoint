//! Updating a machine and saying what happened (MESH-ADMIN, C51).
//!
//! - The machine being updated keeps one [`UpdateState`], on disk, so it
//!   survives the restart an update ends with. `MeshUpdate`, `DaemonUpdate`
//!   and their `…Status` requests all answer it, as `UpdateStatus`.
//! - Where a desktop app installed the daemon, that app installs the update:
//!   it registers itself on a local connection (`RegisterApp`), is asked on
//!   the same connection (`AppUpdateRequested`), and reports each phase
//!   (`ReportAppUpdate`).

use serde::{Deserialize, Serialize};

/// How far an update got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    /// Looking for the release and downloading it.
    Downloading,
    /// Putting the downloaded release in place.
    Installing,
    /// The daemon is about to stop, or has, and starts on the new version.
    Restarting,
    /// The daemon runs `to_version`.
    Done,
    /// The machine keeps what it ran before; `message` says why.
    Failed,
}

impl UpdatePhase {
    /// Whether the update is over.
    pub fn is_over(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
}

/// The last update a machine was asked for, running or over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UpdateState {
    /// Names this update (`up-…`).
    pub id: String,
    pub phase: UpdatePhase,
    /// The version the daemon ran when it was asked, such as `0.20.0`.
    pub from_version: String,
    /// The version being installed; null until it is known. Equal to
    /// `from_version` when `done`: it was already up to date.
    pub to_version: Option<String>,
    /// Why it failed, in one plain sentence to show as it is; null otherwise.
    pub message: Option<String>,
    /// Unix seconds.
    pub started_at: i64,
    /// Unix seconds: when the update last moved.
    pub updated_at: i64,
}

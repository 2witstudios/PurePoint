//! Placing a project on a computer (plan §9 C4 to C6, protocol 24): publish a
//! local-only project to a remote, clone a project onto this computer, and
//! create worktrees from a freshly fetched base.
use serde::{Deserialize, Serialize};

/// How far a `CloneProject` has got, in `CloneProgress` replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClonePhase {
    Connecting,
    Receiving,
    Resolving,
    Checkout,
}

impl ClonePhase {
    /// The wire name, as `CloneProgress.phase` carries it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Receiving => "receiving",
            Self::Resolving => "resolving",
            Self::Checkout => "checkout",
        }
    }
}

/// `PublishProject`: `git ls-remote` could not read the remote.
pub const INVALID_REMOTE: &str = "INVALID_REMOTE";
/// `PublishProject`: a remote with that name already exists.
pub const REMOTE_EXISTS: &str = "REMOTE_EXISTS";
/// `PublishProject`: the remote was added but the push failed.
pub const PUSH_FAILED: &str = "PUSH_FAILED";
/// `CloneProject` failures. Nothing is registered unless the clone completed.
pub const AUTH_FAILED: &str = "AUTH_FAILED";
pub const HOST_KEY: &str = "HOST_KEY";
pub const DEST_EXISTS: &str = "DEST_EXISTS";
pub const NO_SPACE: &str = "NO_SPACE";
pub const NETWORK: &str = "NETWORK";
pub const CANCELLED: &str = "CANCELLED";

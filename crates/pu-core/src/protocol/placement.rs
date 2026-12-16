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

/// `Spawn.base_commit`: the receiver could not get the exact commit from
/// any of its sources (MESH-BRIDGE). Nothing was created.
pub const SOURCE_UNAVAILABLE: &str = "SOURCE_UNAVAILABLE";
/// A repeated `op_id` whose first attempt has not settled yet.
pub const OP_IN_PROGRESS: &str = "OP_IN_PROGRESS";
/// A repeated `op_id` whose first attempt was cut short by a daemon restart:
/// it may or may not have launched, so it is never run again (R2).
pub const OP_UNKNOWN: &str = "OP_UNKNOWN";
/// A launch from another computer names a folder that is not a project
/// registered on this one (R2 bridge contract 4).
pub const PROJECT_NOT_REGISTERED: &str = "PROJECT_NOT_REGISTERED";
/// The mesh has no hub, or the hub keeps no project mirrors (MESH-MIRROR).
pub const MIRROR_UNAVAILABLE: &str = "MIRROR_UNAVAILABLE";

/// The location key of this computer in `ProjectLocations`.
pub const LOCAL_LOCATION: &str = "local";

/// Where a project's new worktrees can go (MESH-PLACE): this computer and
/// every computer in the mesh, for the location picker and
/// `pu projects location`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectLocationsReport {
    pub project_root: String,
    /// The project's C1 ID; `None` when it has none (then only `local`).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The key of the location new worktrees go to by default: the last
    /// one chosen for this project on this computer, `local` without one.
    pub default_location: String,
    /// `local` first, then the mesh's computers in roster order.
    pub locations: Vec<LocationOption>,
}

/// One place a worktree can be created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LocationOption {
    /// `local`, or the computer's member ID (`m-…`).
    pub key: String,
    /// `local`, or its roster name.
    pub name: String,
    /// A C31 state: `self`, `ok`, `unreachable`, `timeout`, `not_granted`,
    /// `revoked`, `identity`, `version`, `expired` or `error`.
    pub state: String,
    /// The project's checkout there (its registered root), if it has one.
    #[serde(default)]
    pub checkout: Option<String>,
    /// Whether this computer may spawn there: always at `local`; elsewhere
    /// when the signed policy grants it `spawn` on that computer.
    pub can_spawn: bool,
    /// Whether the checkout is in a macOS folder the privacy settings (TCC)
    /// protect, on a computer that is macOS (Desktop, Documents, Downloads,
    /// iCloud Drive, removable volumes; that computer decides): a run
    /// another computer starts there disclaims responsibility (C14 Rev
    /// 2.2.6), so it needs its own access and may be refused or prompt on
    /// a computer nobody watches. Clients warn before spawning there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub tcc_protected: bool,
}

/// Whether `path` is inside a folder macOS privacy settings (TCC) guard,
/// for a computer whose home folder is `home`: `~/Desktop`, `~/Documents`,
/// `~/Downloads`, iCloud Drive (`~/Library/Mobile Documents`) or a
/// removable volume (`/Volumes/<name>`). Only meaningful on macOS: see
/// [`tcc_protected_here`].
pub fn tcc_protected_in(path: &str, home: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "Desktop",
        "Documents",
        "Downloads",
        "Library/Mobile Documents",
    ];
    let inside = |path: &str, folder: &str| {
        path.strip_prefix(folder)
            .is_some_and(|after| after.is_empty() || after.starts_with('/'))
    };
    let home = home.trim_end_matches('/');
    let in_home = !home.is_empty()
        && path
            .strip_prefix(home)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|rest| PROTECTED.iter().any(|folder| inside(rest, folder)));
    let on_a_volume = path
        .strip_prefix("/Volumes/")
        .is_some_and(|rest| !rest.is_empty());
    in_home || on_a_volume
}

/// Whether `path` on this computer is in a TCC-guarded folder: true only
/// on macOS, for this computer's own home folder.
pub fn tcc_protected_here(path: &str) -> bool {
    cfg!(target_os = "macos")
        && crate::paths::home_dir()
            .is_ok_and(|home| tcc_protected_in(path, &home.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::tcc_protected_in;

    #[test]
    fn given_a_checkout_path_should_flag_only_the_folders_macos_guards() {
        let home = "/Users/sam";
        assert!(tcc_protected_in("/Users/sam/Documents/app", home));
        assert!(tcc_protected_in("/Users/sam/Desktop", home));
        assert!(tcc_protected_in("/Users/sam/Downloads/x", home));
        assert!(tcc_protected_in(
            "/Users/sam/Library/Mobile Documents/x",
            home
        ));
        assert!(tcc_protected_in("/Volumes/USB/app", home));
        assert!(!tcc_protected_in("/Users/sam/DocumentsArchive/app", home));
        assert!(!tcc_protected_in("/Users/sam/Pictures/app", home));
        assert!(!tcc_protected_in("/Users/sam/code/app", home));
        assert!(!tcc_protected_in("/Users/other/Documents/app", home));
        assert!(!tcc_protected_in("/Volumes/", home));
    }
}

#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

/// The version this build was released as: the tag when the release sets
/// `PU_RELEASE_VERSION`, else the crate version (as `pu phone` records it).
pub const VERSION: &str = match option_env!("PU_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

pub mod agent_def;
pub mod canon;
pub mod config;
pub mod env_path;
pub mod error;
pub mod fs_retry;
pub mod git_env;
pub mod git_hook;
pub mod git_identity;
pub mod guidance;
pub mod id;
pub mod identity;
pub mod install_id;
pub mod machines;
pub mod manifest;
pub mod mesh;
pub mod opencode_server;
pub mod paths;
pub mod private_fs;
pub mod process;
pub mod protocol;
pub mod schedule_def;
pub mod serde_defaults;
pub mod swarm_def;
pub mod template;
pub mod trigger_def;
pub mod types;
pub mod validation;
pub mod worktree_layout;

pub mod channel;
pub mod conversation;
pub mod read;

pub mod signals;
pub mod ssh;
pub mod ssh_failure;

#[cfg(all(test, feature = "ts"))]
mod ts_export;

#[cfg(windows)]
pub mod engine_binary;
#[cfg(windows)]
pub mod win_security;

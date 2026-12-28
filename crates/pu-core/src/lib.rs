#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

/// The version this build was released as: `PU_RELEASE_VERSION`, which the
/// release sets to the tag and a Release build of the macOS app to the app's
/// version, else the crate version.
pub const VERSION: &str = match option_env!("PU_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Whether this is a released build, or one that somebody made themselves.
pub const IS_RELEASED: bool = option_env!("PU_RELEASE_VERSION").is_some();

pub mod agent_def;
pub mod audit;
pub mod canon;
pub mod commit_checks;
pub mod config;
mod definition_file;
pub mod duration;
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
pub mod manifest;
pub mod mesh;
pub mod naming;
pub mod opencode_server;
pub mod paths;
pub mod private_fs;
pub mod process;
pub mod protocol;
pub mod serde_defaults;
pub mod skills;
pub mod swarm_def;
pub mod template;
pub mod trigger_migration;
pub mod trigger_preset;
pub mod types;
pub mod validation;
pub mod worktree_layout;

pub mod conversation;
pub mod read;

pub mod signals;

#[cfg(all(test, feature = "ts"))]
mod ts_export;

#[cfg(windows)]
pub mod engine_binary;
pub mod roles;
#[cfg(windows)]
pub mod win_security;

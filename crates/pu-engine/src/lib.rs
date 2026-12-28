// A refusal is a `Response`, handed straight back to the client.
#![allow(clippy::result_large_err)]
#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

/// Each daemon worker thread's stack: a guard. A request's future nests the
/// dispatcher, a launch and what it awaits (placement, an exact commit
/// fetched from the hub's mirror), polled with large frames in unoptimized
/// builds. Tokio's 2 MiB default overflowed on Linux while a launch with an
/// operation ID entered the dispatcher twice (fixed by MESH-ISSUE.76; a
/// launch now fits 2 MiB); an overflow aborts the daemon and every run it
/// holds, so the margin stays.
pub const WORKER_STACK: usize = 8 * 1024 * 1024;

pub mod agent_monitor;
pub mod agent_tools;
#[cfg(any(target_os = "macos", test))]
mod app_proof;
mod audit;
pub mod browser;
pub mod build_cache;
pub mod callers;
pub mod chat;
mod chat_attachments;
mod chat_revision;
pub mod daemon_lifecycle;
pub mod delivery;
mod desktop_app;
pub mod engine;
pub mod engine_state;
pub mod gate;
pub mod git;
#[cfg(unix)]
pub mod guardian;
#[cfg(test)]
mod heap_count;
pub mod ipc_server;
pub mod machine_stats;
pub mod mesh;
mod naming;
pub mod opencode_route;
pub mod opencode_sidecar;
pub mod os;
pub mod output_buffer;
mod own_tools;
pub use own_tools::{READ_BACK, read_back};
mod parts;
pub mod perf;
pub(crate) mod picture;
pub mod principal;
pub mod pty_manager;
pub mod read_source;
mod roles;
pub mod run_responsibility;
pub mod screen;
mod shorten;

#[cfg(test)]
pub(crate) mod test_helpers;
#[cfg(any(test, feature = "test-support"))]
pub mod test_isolation;

pub(crate) mod push;
pub mod service_unit;
pub mod signals;
pub mod sim;
mod title_session;
mod viewers;

#[cfg(windows)]
pub(crate) mod win_env;
#[cfg(windows)]
pub(crate) mod win_proc;

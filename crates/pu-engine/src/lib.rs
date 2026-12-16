#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

pub mod agent_monitor;
pub mod browser;
pub mod build_cache;
pub mod chat;
mod chat_attachments;
mod chat_revision;
pub mod daemon_lifecycle;
pub mod delivery;
pub mod engine;
pub mod engine_state;
pub mod gate;
pub mod git;
#[cfg(unix)]
pub mod guardian;
pub mod ipc_server;
pub mod mesh;
pub mod opencode_route;
pub mod opencode_sidecar;
pub mod os;
pub mod output_buffer;
pub mod perf;
pub mod principal;
pub mod pty_manager;
pub mod read_source;
pub mod run_responsibility;
pub mod screen;

#[cfg(test)]
pub(crate) mod test_helpers;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_isolation;

pub(crate) mod push;
pub mod signals;

#[cfg(windows)]
pub(crate) mod win_env;
#[cfg(windows)]
pub(crate) mod win_proc;

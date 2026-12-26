//! This invocation's daemon: the one machine its arguments chose, which every
//! request of a command goes to. The client itself is `pu_tools::client`.

use std::path::Path;

use pu_core::protocol::{Request, Response};

pub use pu_tools::client::{Daemon, connect, send_local_request};

use crate::error::CliError;

/// The daemon this invocation is routed to.
pub fn selected(socket: &Path) -> Daemon {
    crate::address::route(socket).daemon()
}

/// [`selected`], for agents in `--project` only when it was given.
pub fn in_project(socket: &Path) -> Daemon {
    selected(socket).in_project(crate::commands::explicit_project())
}

/// The mesh member this invocation's requests go to, if any (C29).
pub fn mesh_member() -> Option<&'static str> {
    crate::address::routed_member().map(|(member_id, _)| member_id)
}

pub async fn send_request(socket: &Path, request: &Request) -> Result<Response, CliError> {
    in_project(socket).send(request).await
}

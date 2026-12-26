//! `pu mcp`: PurePoint's tools for a chat, over stdin and stdout.

use std::path::Path;
use std::sync::Arc;

use pu_tools::purepoint::{INSTRUCTIONS, PurePoint, StartDaemon};
use pu_tools::{mcp, tools::Caller};

use crate::daemon_ctrl;
use crate::error::CliError;

/// Serve until the chat closes stdin. Only MCP messages go to stdout: a log
/// line there would break the connection.
pub async fn run(socket: &Path) -> Result<(), CliError> {
    log_to_stderr();
    let daemon_socket = socket.to_owned();
    let start_daemon: StartDaemon = Arc::new(move || {
        let socket = daemon_socket.clone();
        Box::pin(async move { daemon_ctrl::ensure_daemon(&socket).await })
    });
    let tools = PurePoint::new(socket.to_owned(), super::here()?, start_daemon);
    let caller = Caller {
        claimed_agent: std::env::var("PU_AGENT_ID")
            .ok()
            .filter(|id| !id.is_empty()),
    };
    let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
    mcp::serve(mcp::purepoint(tools), caller, INSTRUCTIONS, input, output).await
}

fn log_to_stderr() {
    use tracing_subscriber::filter::{LevelFilter, Targets};
    use tracing_subscriber::prelude::*;
    // `rmcp` warns of every error it answers with, which the client has.
    let what = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("rmcp", LevelFilter::ERROR);
    let lines = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false);
    tracing_subscriber::registry()
        .with(lines.with_filter(what))
        .init();
}

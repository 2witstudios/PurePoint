//! `pu mcp`: PurePoint's tools for a chat, over stdin and stdout.

use std::path::Path;
use std::sync::Arc;

use pu_tools::purepoint::{INSTRUCTIONS, PurePoint, StartDaemon};
use pu_tools::{
    mcp,
    tools::{Caller, Toolbox},
};

use crate::daemon_ctrl;
use crate::error::CliError;

/// Serve until the chat closes stdin. Only MCP messages go to stdout: a log
/// line there would break the connection.
///
/// `for_chat` is the server the daemon gives each chat (MCP-2).
pub async fn run(socket: &Path, for_chat: bool) -> Result<(), CliError> {
    log_to_stderr();
    let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
    let given = std::env::var_os(pu_core::config::CHAT_TOOLS_ENV).is_some();
    if given && !for_chat {
        // Added by hand, in a chat that has the tools already.
        let caller = Caller::default();
        return mcp::serve(Toolbox::empty(), caller, "", input, output).await;
    }
    let daemon_socket = socket.to_owned();
    let start_daemon: StartDaemon = Arc::new(move || {
        let socket = daemon_socket.clone();
        Box::pin(async move {
            // The chat ends with its daemon, so there is none to bring back.
            if for_chat {
                return Ok(());
            }
            daemon_ctrl::ensure_daemon(&socket).await
        })
    });
    let tools = PurePoint::new(socket.to_owned(), super::here()?, start_daemon);
    let caller = Caller {
        claimed_agent: std::env::var("PU_AGENT_ID")
            .ok()
            .filter(|id| !id.is_empty()),
    };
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

//! `pu mcp`: PurePoint's tools for an agent, over stdin and stdout.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{CallingAgent, Request, Response};
use pu_tools::purepoint::{INSTRUCTIONS, PurePoint, StartDaemon};
use pu_tools::{
    mcp,
    tools::{Caller, Toolbox},
};

use crate::daemon_ctrl;
use crate::error::CliError;

/// How long the daemon has to say who this server is for: it can take some
/// seconds over a process that has only just started.
const KNOWN_WITHIN: Duration = Duration::from_secs(10);

/// Serve until the harness closes stdin. Only MCP messages go to stdout: a log
/// line there would break the connection.
///
/// `for_agent` is the server the daemon gives each agent (MCP-2, MCP-15).
pub async fn run(socket: &Path, for_agent: bool) -> Result<(), CliError> {
    log_to_stderr();
    let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
    let agent = own_agent(socket).await;
    if !for_agent && agent.as_ref().is_some_and(|agent| agent.has_tools) {
        // Added by hand, for an agent that has the tools already.
        let caller = Caller::default();
        return mcp::serve(Toolbox::empty(), caller, "", input, output).await;
    }
    let daemon_socket = socket.to_owned();
    let start_daemon: StartDaemon = Arc::new(move || {
        let socket = daemon_socket.clone();
        Box::pin(async move {
            // The agent ends with its daemon, so there is none to bring back.
            if for_agent {
                return Ok(());
            }
            daemon_ctrl::ensure_daemon(&socket).await
        })
    });
    let tools = PurePoint::new(socket.to_owned(), super::here()?, start_daemon);
    let caller = agent.map_or_else(Caller::default, |agent| Caller {
        agent: Some(agent.agent_id),
        permissions: Some(agent.permissions),
    });
    mcp::serve(mcp::purepoint(tools), caller, INSTRUCTIONS, input, output).await
}

/// The agent this server is for, by what the daemon knows of it. With no
/// daemon there is none: an agent runs only while its daemon does.
async fn own_agent(socket: &Path) -> Option<CallingAgent> {
    let daemon = pu_tools::Daemon::new(socket, None).within(KNOWN_WITHIN);
    match daemon.ask(&Request::WhoAmI).await {
        Ok(Response::Caller { agent }) => agent,
        Ok(_) | Err(pu_tools::Error::DaemonNotRunning) => None,
        Err(error) => {
            // Its calls are refused with the reason, if there is one.
            eprintln!("pu mcp: could not tell which agent this is for: {error}");
            None
        }
    }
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

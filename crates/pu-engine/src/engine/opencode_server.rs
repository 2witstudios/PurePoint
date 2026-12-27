//! The server of an OpenCode agent in a terminal (MCP-18).
//!
//! OpenCode's terminal interface only shows what a server does: that one runs
//! the agent's shell commands and MCP servers. Left to itself it is a
//! background service every OpenCode terminal shares, which carries the
//! identity of whichever agent started it. So each agent gets its own, and
//! everything below it is that agent.

use std::path::Path;
use std::sync::Arc;

use pu_core::opencode_server::PASSWORD_ENV;
use pu_core::protocol::Response;
use pu_core::types::LaunchedBy;

use super::Engine;
use super::launch_runs::RunGuard;
use crate::callers::Registered;
use crate::opencode_sidecar::{Sidecar, SidecarLaunch};

/// It ends when this is dropped.
pub(super) struct OwnServer {
    sidecar: Arc<Sidecar>,
    _acts_for_the_agent: Option<Registered>,
}

impl OwnServer {
    /// Keep it for as long as the agent's terminal runs.
    pub(super) fn keep_until(self, mut exit: tokio::sync::watch::Receiver<Option<i32>>) {
        tokio::spawn(async move {
            // An error means the process is gone too.
            let _ = exit.wait_for(Option::is_some).await;
            drop(self);
        });
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        let sidecar = Arc::clone(&self.sidecar);
        // Without a runtime the daemon is ending, and its end of the server's
        // stdin with it.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { sidecar.shutdown().await });
        }
    }
}

/// An OpenCode agent about to start in a terminal.
pub(super) struct Starting<'a> {
    pub agent_type: &'a str,
    pub command: &'a str,
    pub version: Option<&'a str>,
    pub cwd: &'a str,
    pub launched_by: &'a LaunchedBy,
    pub run: Option<&'a RunGuard>,
}

impl Engine {
    /// Start the server of an OpenCode agent, and have its terminal, about to
    /// start with `args` and `env`, show that one. Others need none.
    ///
    /// Without it the agent would act as another one, so an error ends the
    /// launch.
    pub(super) async fn own_opencode_server(
        &self,
        starting: Starting<'_>,
        args: &mut Vec<String>,
        env: &mut Vec<(String, String)>,
    ) -> Result<Option<OwnServer>, Response> {
        let Starting {
            agent_type,
            command,
            version,
            cwd,
            launched_by,
            run,
        } = starting;
        if !crate::opencode_sidecar::terminal_takes_server(agent_type, command, args, version) {
            return Ok(None);
        }
        crate::signals::strip_inherited(env);
        let launch = SidecarLaunch {
            command: command.to_owned(),
            args: Vec::new(),
            env: env.clone(),
            env_remove: crate::pty_manager::AGENT_STRIPPED_ENV
                .map(String::from)
                .to_vec(),
            disclaim: crate::run_responsibility::disclaims(launched_by),
        };
        let sidecar = Sidecar::start(Path::new(cwd), &launch)
            .await
            .map_err(|error| Response::error("SPAWN_FAILED", error.to_string()))?;
        // It starts no process of its own before the first request.
        let registered = run.zip(sidecar.pid()).and_then(|(run, pid)| run.also(pid));
        if let Some(state) = self.engine_state() {
            sidecar.record_in(state).await;
        }
        args.splice(0..0, ["--server".to_owned(), sidecar.url().to_owned()]);
        env.retain(|(key, _)| key != PASSWORD_ENV);
        env.push((PASSWORD_ENV.to_owned(), sidecar.password().to_owned()));
        Ok(Some(OwnServer {
            sidecar,
            _acts_for_the_agent: registered,
        }))
    }
}

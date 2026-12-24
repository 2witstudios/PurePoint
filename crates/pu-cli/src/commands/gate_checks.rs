//! `pu gate list`, `on` and `off`: a project's commit checks and which of
//! them this machine has on.

use std::path::Path;

use clap::ValueEnum;
use pu_core::protocol::Request;
use pu_core::types::CommitCheckPhase;

use crate::error::CliError;
use crate::{client, commands, daemon_ctrl, output};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Phase {
    BeforeCommit,
    BeforePush,
}

impl From<Phase> for CommitCheckPhase {
    fn from(phase: Phase) -> Self {
        match phase {
            Phase::BeforeCommit => Self::BeforeCommit,
            Phase::BeforePush => Self::BeforePush,
        }
    }
}

pub async fn list(socket: &Path, json: bool) -> Result<(), CliError> {
    let project_root = commands::project_root_string()?;
    show(socket, &Request::CommitChecksGet { project_root }, json).await
}

/// The check to turn on or off.
#[derive(clap::Args)]
pub struct Switch {
    phase: Phase,
    /// The command, exactly as in .pu/config.yaml
    command: String,
    /// Output as JSON
    #[arg(long)]
    json: bool,
}

impl Switch {
    pub async fn set(self, socket: &Path, enabled: bool) -> Result<(), CliError> {
        let request = Request::CommitCheckSet {
            project_root: commands::project_root_string()?,
            phase: self.phase.into(),
            command: self.command,
            enabled,
        };
        show(socket, &request, self.json).await
    }
}

async fn show(socket: &Path, request: &Request, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = client::send_request(socket, request).await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
}

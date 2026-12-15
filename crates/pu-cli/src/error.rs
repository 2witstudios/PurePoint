use thiserror::Error;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("daemon not running — it should auto-start; check `~/.pu/logs/daemon.log` for errors")]
    DaemonNotRunning,

    #[error("daemon request timed out after {0} seconds")]
    RequestTimeout(u64),

    #[error("daemon returned error [{code}]: {message}{hint}", hint = grant_hint_line(.detail))]
    DaemonError {
        code: String,
        message: String,
        /// A mesh refusal's detail (C43), when the daemon sent one.
        detail: Option<Box<pu_core::protocol::ErrorDetail>>,
    },

    #[error("{0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    WorkspaceManifest(pu_core::error::PuError),

    #[error("{0}")]
    Other(String),

    /// The command failed and has already said why on stdout; exit 1 without another line.
    #[error("")]
    Reported,
}

/// An admin's grant hint (C43), on a line of its own after the error.
fn grant_hint_line(detail: &Option<Box<pu_core::protocol::ErrorDetail>>) -> String {
    detail
        .as_ref()
        .and_then(|detail| detail.grant_hint.as_deref())
        .map(|hint| format!("\n  to allow it: {hint}"))
        .unwrap_or_default()
}

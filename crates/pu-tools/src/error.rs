//! What an operation reports when it can't do what was asked.

/// Every failure an operation can report. A front end adds only how it is shown.
#[derive(Debug, thiserror::Error)]
pub enum Error {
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

    /// The daemon and this program don't speak the same protocol version.
    #[error("{0}")]
    Incompatible(String),

    /// A message whose outcome is unknown: the connection or the daemon
    /// failed after it was sent. It is reconciled by its request ID, never
    /// sent again, which could deliver it twice.
    #[error(
        "Delivery to {agent} unknown: {error}. Reconcile chat request {request_id} with `pu wait {agent} --request-id {request_id}`."
    )]
    DeliveryUnknown {
        /// The agent as an address that works from this machine.
        agent: String,
        request_id: String,
        error: String,
    },

    /// Refused before a daemon was asked to act.
    #[error("{message}{command_hint}")]
    Refused {
        code: &'static str,
        message: String,
        /// What to do about it with the commands: for a person, not a tool.
        command_hint: &'static str,
    },

    #[error("{0}")]
    Other(String),

    /// The command failed and has already said why on stdout; exit 1 without another line.
    #[error("")]
    Reported,
}

/// Codes after which a mesh call may or may not have reached its target.
pub(crate) const IN_DOUBT: &[&str] = &["PEER_UNREACHABLE", "PEER_BUSY", "ANSWER_LOST"];

impl Error {
    /// Whether the daemon or the machine behind it is out of reach, perhaps
    /// only for a moment.
    pub fn is_out_of_reach(&self) -> bool {
        match self {
            Self::Io(_) | Self::DaemonNotRunning | Self::RequestTimeout(_) => true,
            Self::DaemonError { code, .. } => IN_DOUBT.contains(&code.as_str()),
            _ => false,
        }
    }

    /// What to print after "error: ". One raised by the machine a command ran
    /// on names it (C29); `machine` is that machine's name.
    pub fn line(&self, machine: Option<&str>) -> String {
        match (machine, self) {
            // It doesn't know the request: its parser's words say nothing to a person.
            (Some(name), Self::DaemonError { code, message, .. })
                if code == "PARSE_ERROR" && message.starts_with("unknown variant `") =>
            {
                format!("{name} needs a newer PurePoint to work with this machine.")
            }
            (Some(name), Self::DaemonError { .. }) => format!("{name}: {self}"),
            _ => self.to_string(),
        }
    }
}

/// An admin's grant hint (C43), on a line of its own after the error.
fn grant_hint_line(detail: &Option<Box<pu_core::protocol::ErrorDetail>>) -> String {
    detail
        .as_ref()
        .and_then(|detail| detail.grant_hint.as_deref())
        .map(|hint| format!("\n  to allow it: {hint}"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_machine_too_old_for_the_request_should_say_it_needs_a_newer_purepoint() {
        let refused = |code: &str, message: &str| Error::DaemonError {
            code: code.into(),
            message: message.into(),
            detail: None,
        };
        let old = refused(
            "PARSE_ERROR",
            "unknown variant `agent_triggers_get`, expected one of",
        );
        assert_eq!(
            old.line(Some("studio")),
            "studio needs a newer PurePoint to work with this machine."
        );
        for other in [
            refused("PARSE_ERROR", "missing field `project_root`"),
            refused("AGENT_NOT_FOUND", "unknown variant `x`"),
        ] {
            assert_eq!(other.line(Some("studio")), format!("studio: {other}"));
        }
        assert_eq!(old.line(None), old.to_string());
        assert_eq!(Error::Other("no".into()).line(Some("studio")), "no");
    }
}

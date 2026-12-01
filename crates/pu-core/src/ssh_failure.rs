//! Why an ssh connection attempt failed (MACH-018), from ssh's exit status and stderr.
//!
//! "Offline" alone does not tell a user whether to fix their network, their keys or their
//! server, so every client classifies a failure into one [`SshFailureCause`] and shows its
//! [`SshFailureCause::summary`]. The Swift clients mirror these rules
//! (`Services/SSH/SSHFailureCause.swift`); keep the two in step.

use serde::{Deserialize, Serialize};

/// The cause of one failed connection attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshFailureCause {
    /// The server closed or reset the connection before authentication: sshd `MaxStartups`,
    /// fail2ban, sshguard or a firewall rate limit refused the login.
    ServerRefused,
    /// The host could not be reached: timeout, no route, unreachable network, DNS failure,
    /// connection refused (no sshd listening) or a link that dropped mid-session.
    Network,
    /// The server rejected every key (`Permission denied`).
    Auth,
    /// The host key is unknown or changed.
    HostKey,
    /// `pu` is not installed on the machine (exit 127 or 9009).
    PuMissing,
    /// The relay reached the machine but no daemon answers (exit 69).
    DaemonStopped,
    /// Anything else.
    Other,
}

/// stderr fragments, matched case-insensitively, in priority order.
const RULES: &[(&str, SshFailureCause)] = &[
    ("host key verification failed", SshFailureCause::HostKey),
    (
        "remote host identification has changed",
        SshFailureCause::HostKey,
    ),
    ("no matching host key type", SshFailureCause::HostKey),
    ("permission denied", SshFailureCause::Auth),
    ("too many authentication failures", SshFailureCause::Auth),
    ("no supported authentication methods", SshFailureCause::Auth),
    // An established session that dropped: the path, not the server's login limits.
    ("client_loop", SshFailureCause::Network),
    (
        "kex_exchange_identification",
        SshFailureCause::ServerRefused,
    ),
    (
        "ssh_exchange_identification",
        SshFailureCause::ServerRefused,
    ),
    ("connection closed by", SshFailureCause::ServerRefused),
    ("exceeded maxstartups", SshFailureCause::ServerRefused),
    ("could not resolve hostname", SshFailureCause::Network),
    ("name or service not known", SshFailureCause::Network),
    ("nodename nor servname", SshFailureCause::Network),
    ("no such host is known", SshFailureCause::Network),
    ("timed out", SshFailureCause::Network),
    ("no route to host", SshFailureCause::Network),
    ("network is unreachable", SshFailureCause::Network),
    ("host is unreachable", SshFailureCause::Network),
    ("connection refused", SshFailureCause::Network),
    ("broken pipe", SshFailureCause::Network),
    ("connection reset by peer", SshFailureCause::Network),
    ("timeout, server", SshFailureCause::Network),
    ("not responding", SshFailureCause::Network),
];

impl SshFailureCause {
    /// Classify a finished ssh process. `exit` is its status (`None` when it was killed or
    /// never started); `stderr` is what it wrote.
    pub fn classify(exit: Option<i32>, stderr: &str) -> Self {
        match exit {
            Some(69) => return Self::DaemonStopped,
            Some(127) | Some(9009) => return Self::PuMissing,
            _ => {}
        }
        Self::from_stderr(stderr).unwrap_or(Self::Other)
    }

    /// The cause named by an ssh error message, if any rule matches.
    pub fn from_stderr(stderr: &str) -> Option<Self> {
        let lower = stderr.to_ascii_lowercase();
        RULES
            .iter()
            .find(|(fragment, _)| lower.contains(fragment))
            .map(|&(_, cause)| cause)
    }

    /// A short, user-facing explanation that says where to look.
    pub fn summary(self) -> &'static str {
        match self {
            Self::ServerRefused => {
                "The server refused the login (rate limit or MaxStartups). Run `pu doctor --machine` to check its sshd and fail2ban settings."
            }
            Self::Network => {
                "The machine could not be reached over the network (or a firewall such as fail2ban dropped it)."
            }
            Self::Auth => "The server rejected the SSH key.",
            Self::HostKey => "The machine's host key is unknown or changed.",
            Self::PuMissing => "PurePoint is not installed on the machine.",
            Self::DaemonStopped => "The machine is reachable but its daemon is stopped.",
            Self::Other => "The SSH connection failed.",
        }
    }

    /// Whether retrying soon can help: false for causes that need the user to act.
    pub fn is_transient(self) -> bool {
        matches!(self, Self::ServerRefused | Self::Network | Self::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_pre_auth_close_should_report_server_refused() {
        // given
        let samples = [
            "kex_exchange_identification: Connection closed by remote host\r\nConnection closed by 10.0.0.5 port 22",
            "kex_exchange_identification: read: Connection reset by peer",
            "ssh_exchange_identification: Connection closed by remote host",
        ];

        // when / then
        for stderr in samples {
            assert_eq!(
                SshFailureCause::classify(Some(255), stderr),
                SshFailureCause::ServerRefused,
                "{stderr}"
            );
        }
    }

    #[test]
    fn given_network_errors_should_report_network() {
        // given
        let samples = [
            "ssh: connect to host studio port 22: Operation timed out",
            "ssh: connect to host 10.0.0.5 port 22: No route to host",
            "ssh: connect to host 10.0.0.5 port 22: Network is unreachable",
            "ssh: Could not resolve hostname studio: Name or service not known",
            "ssh: connect to host studio port 22: Connection refused",
            "Timeout, server studio not responding.",
            "client_loop: send disconnect: Broken pipe",
            "client_loop: send disconnect: Connection reset by peer",
            "read: Connection reset by peer",
        ];

        // when / then
        for stderr in samples {
            assert_eq!(
                SshFailureCause::classify(Some(255), stderr),
                SshFailureCause::Network,
                "{stderr}"
            );
        }
    }

    #[test]
    fn given_auth_and_host_key_failures_should_name_them() {
        assert_eq!(
            SshFailureCause::classify(Some(255), "user@studio: Permission denied (publickey)."),
            SshFailureCause::Auth
        );
        assert_eq!(
            SshFailureCause::classify(Some(255), "Host key verification failed."),
            SshFailureCause::HostKey
        );
        assert_eq!(
            SshFailureCause::classify(
                Some(255),
                "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed."
            ),
            SshFailureCause::HostKey
        );
    }

    #[test]
    fn given_relay_exit_codes_should_win_over_stderr() {
        assert_eq!(
            SshFailureCause::classify(Some(69), "error: cannot connect to the daemon"),
            SshFailureCause::DaemonStopped
        );
        assert_eq!(
            SshFailureCause::classify(Some(127), "sh: pu: not found"),
            SshFailureCause::PuMissing
        );
        assert_eq!(
            SshFailureCause::classify(Some(9009), ""),
            SshFailureCause::PuMissing
        );
    }

    #[test]
    fn given_unknown_message_should_report_other() {
        assert_eq!(
            SshFailureCause::classify(None, "something odd"),
            SshFailureCause::Other
        );
        assert_eq!(SshFailureCause::from_stderr(""), None);
    }

    #[test]
    fn given_causes_should_say_which_need_the_user() {
        assert!(SshFailureCause::ServerRefused.is_transient());
        assert!(SshFailureCause::Network.is_transient());
        assert!(!SshFailureCause::Auth.is_transient());
        assert!(!SshFailureCause::HostKey.is_transient());
        assert!(!SshFailureCause::PuMissing.is_transient());
        assert!(!SshFailureCause::DaemonStopped.is_transient());
    }

    #[test]
    fn given_server_refused_should_point_at_doctor() {
        assert!(
            SshFailureCause::ServerRefused
                .summary()
                .contains("pu doctor --machine")
        );
    }

    #[test]
    fn given_cause_should_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&SshFailureCause::ServerRefused).unwrap(),
            "\"server_refused\""
        );
    }
}

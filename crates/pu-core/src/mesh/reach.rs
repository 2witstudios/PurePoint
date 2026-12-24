//! What reaching another computer found (C31): one state per computer,
//! shared by `pu status --mesh` and the daemon's `SubscribeMesh` stream
//! (C44), so the CLI and the Devices view name states the same way.

/// What one computer's probe says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// This computer, read locally.
    SelfLocal,
    Ok,
    Unreachable,
    Timeout,
    NotGranted,
    Revoked,
    Identity,
    Version,
    Expired,
    /// It has no policy that lists this computer yet: a computer that has just
    /// joined, until the policy that added it spreads (V9). Not a failure.
    NotListed,
    /// Any other refusal or failure, with its code alongside.
    Error,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelfLocal => "self",
            Self::Ok => "ok",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::NotGranted => "not_granted",
            Self::Revoked => "revoked",
            Self::Identity => "identity",
            Self::Version => "version",
            Self::Expired => "expired",
            Self::NotListed => "not_listed",
            Self::Error => "error",
        }
    }

    /// The state an error code puts a computer in (C25, C26).
    pub fn of_code(code: &str) -> Self {
        match code {
            "PEER_UNREACHABLE" | "ANSWER_LOST" => Self::Unreachable,
            "not_granted" => Self::NotGranted,
            "REVOKED" => Self::Revoked,
            "PEER_IDENTITY" => Self::Identity,
            // An older daemon there doesn't know the call.
            "PEER_VERSION" | "PARSE_ERROR" => Self::Version,
            "CERT_EXPIRED" => Self::Expired,
            "NOT_IN_ROSTER" => Self::NotListed,
            _ => Self::Error,
        }
    }
}

//! What to do about a refusal with the commands. The daemon's messages don't
//! say, because they also reach the apps and agents that have tools instead.

use crate::error::CliError;

/// The line to print under `error`, if a command helps.
pub fn command(error: &CliError) -> Option<&'static str> {
    let CliError::DaemonError { code, .. } = error else {
        return None;
    };
    Some(match code.as_str() {
        "BROWSER_NO_TAB" => "`pu browser open <url>` opens one.",
        "SIM_NOT_OPEN" => "`pu sim open` opens one, and `--sim` says which one you mean.",
        "SIM_NOT_FOUND" | "SIM_IN_USE" => "`pu sim list` shows them.",
        "SIM_NO_APP" | "SIM_BAD_APP" => "`pu sim apps` lists the installed apps.",
        "NOT_A_TERMINAL" => "`pu read` and `pu send` work on it.",
        "NO_ANSWER" => "`pu workspace` shows what is there now.",
        "ROLE_NOT_FOUND" => "`pu role list` shows them.",
        "ROLE_NOT_APPROVED" if cfg!(any(target_os = "macos", windows)) => {
            "The person can, in the PurePoint app."
        }
        "ROLE_NOT_APPROVED" => "The person can with `pu role approve <name>`.",
        "READ_IDENTITY_UNAVAILABLE" => "`pu read <agent> --session <id>` gives its native session.",
        code if code == pu_core::protocol::OP_UNKNOWN => "`pu status` shows the agents.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_refusal_should_name_a_command_only_where_one_helps() {
        let refused = |code: &str| CliError::DaemonError {
            code: code.into(),
            message: "no".into(),
            detail: None,
        };
        assert_eq!(
            command(&refused("ROLE_NOT_FOUND")),
            Some("`pu role list` shows them.")
        );
        assert_eq!(command(&refused("BUSY")), None);
        assert_eq!(command(&CliError::Other("no".into())), None);
    }
}

pub mod agent_def;
pub mod attach;
pub mod bench;
pub mod browser;
pub mod chat_controls;
pub mod clean;
pub mod conversation;
pub mod daemon;
pub mod diff;
pub mod elsewhere;
pub mod gate;
pub mod gate_checks;
pub mod health;
pub mod init;
pub mod inventory;
pub mod kill;
pub mod locate;
pub mod lockfiles;
pub mod logs;
pub mod machine_rows;
pub mod machine_view;
pub mod machines;
pub mod mesh;
pub mod project_root;
pub mod projects;
pub mod prompt;
pub mod pulse;
pub mod push;
pub mod read;
pub mod recover;
pub mod send;
pub mod sim;
pub mod skills;
pub mod spawn;
pub mod status;
pub mod swarm;
pub mod trigger;
pub mod wait;
pub mod watch;
pub mod workspace;
pub mod worktrees;

use std::collections::HashMap;

use crate::error::CliError;

static PROJECT_OVERRIDE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The project commands act on: `--project`, or the one holding the ID a
/// command was given.
pub fn set_project_override(root: String) {
    *PROJECT_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(root);
}
pub fn explicit_project() -> Option<String> {
    PROJECT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Agent IDs are daemon-wide; only --project constrains targeted operations.
pub fn agent_project_root() -> String {
    explicit_project().unwrap_or_default()
}

pub fn cwd_string() -> Result<String, CliError> {
    Ok(std::env::current_dir()?.to_string_lossy().to_string())
}

pub(super) fn project_command(program: &str, directory: &std::path::Path) -> std::process::Command {
    let mut command = pu_core::process::command(program);
    command
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_NAMESPACE")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS");
    command
}

/// Resolve the project root directory.
/// Checks --project first, then PU_PROJECT_ROOT (set for worktree agents),
/// then the project whose worktree home holds the current working directory
/// (its marker names it), then the current working directory. With --machine
/// or a mesh address only --project counts: local paths mean nothing on another machine.
pub fn project_root_string() -> Result<String, CliError> {
    if explicit_project().is_none()
        && let Some((_, name)) = crate::address::routed_member()
    {
        // A mesh address (C29): a local path means nothing on that machine.
        return Err(remote_project_required(name));
    }
    local_project_root_string()
}

/// The project here, even when the command is routed to a mesh machine:
/// `pu spawn --at` finds that machine's checkout of this one.
pub fn local_project_root_string() -> Result<String, CliError> {
    if let Some(root) = explicit_project() {
        return Ok(root);
    }
    if let Ok(root) = std::env::var("PU_PROJECT_ROOT")
        && !root.is_empty()
    {
        return Ok(root);
    }
    let cwd = std::env::current_dir()?;
    if let Some(root) = pu_core::worktree_layout::project_for_worktree(&cwd) {
        return Ok(root.to_string_lossy().into_owned());
    }
    Ok(cwd.to_string_lossy().into_owned())
}

pub fn remote_project_required(machine: &str) -> CliError {
    CliError::Other(format!(
        "this command needs a project on {machine} — pass --project <project root on {machine}>"
    ))
}

/// Parse --var KEY=VALUE pairs into a HashMap.
pub fn parse_vars(vars: &[String]) -> Result<HashMap<String, String>, CliError> {
    let mut map = HashMap::new();
    for v in vars {
        let (key, value) = v.split_once('=').ok_or_else(|| {
            CliError::Other(format!("invalid --var format: {v} (expected KEY=VALUE)"))
        })?;
        map.insert(key.to_string(), value.to_string());
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_vars_valid_input() {
        let input = vec!["FOO=bar".to_string(), "BAZ=qux".to_string()];
        let result = parse_vars(&input).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result["FOO"], "bar");
        assert_eq!(result["BAZ"], "qux");
    }

    #[test]
    fn parse_vars_value_with_equals() {
        let input = vec!["URL=http://host?a=b".to_string()];
        let result = parse_vars(&input).unwrap();
        assert_eq!(result["URL"], "http://host?a=b");
    }

    #[test]
    fn parse_vars_missing_equals() {
        let input = vec!["NOEQUALS".to_string()];
        let result = parse_vars(&input);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("NOEQUALS"),
            "error should mention the bad input"
        );
    }

    #[test]
    fn parse_vars_empty_input() {
        let input: Vec<String> = vec![];
        let result = parse_vars(&input).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn parse_vars_duplicate_keys_last_wins() {
        let input = vec!["KEY=first".to_string(), "KEY=second".to_string()];
        let result = parse_vars(&input).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result["KEY"], "second");
    }

    #[test]
    fn parse_vars_empty_key() {
        let input = vec!["=value".to_string()];
        let result = parse_vars(&input).unwrap();
        assert_eq!(result[""], "value");
    }

    #[test]
    fn parse_vars_empty_value() {
        let input = vec!["KEY=".to_string()];
        let result = parse_vars(&input).unwrap();
        assert_eq!(result["KEY"], "");
    }
}

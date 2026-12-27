//! A confined agent's harness, held to its role's lists (ROLE-6).
//!
//! Claude Code asks before every tool call ([`ToolGate`]). What no list can
//! hold is refused, so is a tool that isn't known here.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use pu_core::canon::canonicalize;
use pu_core::conversation::{GateAnswer, GatedCall, ToolGate};
use pu_core::protocol::Permission;
use pu_core::roles::Access;
use serde_json::Value;

/// What configures Git, PurePoint or an agent, by the name of its file or
/// folder in the project: an edit there could run something.
const CONFIGURES: [&str; 15] = [
    ".agents",
    ".claude",
    ".codex",
    ".cursor",
    ".envrc",
    ".gemini",
    ".git",
    ".gitmodules",
    ".husky",
    ".mcp.json",
    ".opencode",
    ".pi",
    ".pu",
    "opencode.json",
    "opencode.jsonc",
];

/// What `access` lets a chat in `home` do with Claude Code's tools.
pub(crate) fn gate(access: Arc<Access>, home: &Path) -> ToolGate {
    let home = home.to_path_buf();
    let named = access.names_tools();
    let gate = ToolGate::new(move |call| match verdict(&access, &home, call) {
        Ok(answer) => answer,
        Err(why) => GateAnswer::Refuse(why),
    });
    if named {
        gate.with_person_servers()
    } else {
        gate
    }
}

fn verdict(access: &Access, home: &Path, call: GatedCall<'_>) -> Result<GateAnswer, String> {
    let text = |name: &str| call.input.get(name).and_then(Value::as_str);
    match call.tool {
        "Bash" | "Monitor" => {
            let command = text("command").ok_or("there is no command in it")?;
            access.runs(command, Path::new(call.cwd), home)?;
            Ok(GateAnswer::Allow)
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            if !access.allows(Permission::Files) {
                return Err(format!(
                    "the role `{}` doesn't have the permission `{}`, so it edits no files",
                    access.role,
                    Permission::Files
                ));
            }
            let mut paths = ["file_path", "notebook_path"]
                .into_iter()
                .filter_map(text)
                .peekable();
            paths.peek().ok_or("there is no path in it")?;
            for path in paths {
                editable(&Path::new(call.cwd).join(path), home)?;
            }
            Ok(GateAnswer::Allow)
        }
        // Claude keeps these to the folder, links followed. The person's own
        // rules may let it read more.
        "Read" | "Glob" | "Grep" | "WebFetch" | "AskUserQuestion" => Ok(GateAnswer::Rules),
        // Somewhere else, or in a new worktree, it would be held to nothing.
        "Agent" | "Task"
            if ["isolation", "cwd"]
                .iter()
                .any(|name| call.input.get(name).is_some_and(|v| !v.is_null())) =>
        {
            Err(format!(
                "the role `{}` has its own agents work in its folder: leave `isolation` and `cwd` out",
                access.role
            ))
        }
        // These call the others, each of which is asked about, or nothing.
        "Agent" | "Task" | "Skill" | "TaskCreate" | "TaskGet" | "TaskList" | "TaskOutput"
        | "TaskStop" | "TaskUpdate" | "TodoWrite" | "ToolSearch" | "WebSearch" => {
            Ok(GateAnswer::Allow)
        }
        tool => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            // The daemon checks these.
            Some((crate::agent_tools::SERVER, _)) => Ok(GateAnswer::Allow),
            Some((server, name)) if access.has_tool(server, name) => Ok(GateAnswer::Allow),
            _ => Err(format!(
                "the role `{}` doesn't have the tool `{tool}`",
                access.role
            )),
        },
    }
}

/// Whether `path` is a file of the project's in `home`, links followed.
fn editable(path: &Path, home: &Path) -> Result<(), String> {
    let real_home = canonicalize(home).map_err(|error| format!("{}: {error}", home.display()))?;
    let real = resolved(path).ok_or_else(|| format!("can't tell where {} is", path.display()))?;
    let Ok(inside) = real.strip_prefix(&real_home) else {
        return Err(format!("this role edits only in {}", home.display()));
    };
    let configures = inside.components().find(|part| {
        // Some file systems don't tell the cases apart, and Windows drops
        // what follows some names. `ſ` is an `s` to some, and others skip
        // what can't be seen.
        let name = part.as_os_str().to_string_lossy();
        let mut name = name.to_uppercase().to_lowercase();
        name.retain(|c| c.is_ascii());
        let name = name.split(':').next().unwrap_or_default();
        CONFIGURES.contains(&name.trim_end_matches(['.', ' ']))
    });
    match configures {
        Some(part) => Err(format!(
            "this role can't change `{}`: it sets up what runs here",
            part.as_os_str().to_string_lossy()
        )),
        None => Ok(()),
    }
}

/// `path` with every link followed. What isn't there yet is made where it
/// says; a link to nothing would be written through, so it has no answer.
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut there = path;
    let mut missing = Vec::new();
    loop {
        match canonicalize(there) {
            Ok(mut real) => {
                real.extend(missing.iter().rev());
                return Some(real);
            }
            Err(_) if there.symlink_metadata().is_ok() => return None,
            Err(_) => {
                match there.components().next_back()? {
                    Component::Normal(name) => missing.push(name),
                    _ => return None,
                }
                there = there.parent()?;
            }
        }
    }
}

/// Git for a confined agent: no program of a branch's making. Hooks run from
/// the repository's own `hooks` folder alone, where PurePoint's are, never
/// from one that a branch brings.
pub(crate) fn git_env(env: &mut Vec<(String, String)>, hooks: &str) {
    // With `CDPATH` a `cd` could go to a folder of the same name elsewhere.
    env.retain(|(key, _)| {
        let key = key.to_ascii_uppercase();
        !key.starts_with("GIT_CONFIG") && key != "CDPATH"
    });
    let config = [
        ("safe.bareRepository", "explicit"),
        ("core.fsmonitor", ""),
        ("core.hooksPath", hooks),
    ];
    env.push(("GIT_CONFIG_COUNT".into(), config.len().to_string()));
    for (index, (key, value)) in config.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key.into()));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value.into()));
    }
}

#[cfg(test)]
#[path = "confine_tests.rs"]
mod tests;

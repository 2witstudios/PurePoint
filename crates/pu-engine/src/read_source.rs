//! Native storage effects; normalization stays in pu-core.

use std::io::BufRead;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use pu_core::read::{Runtime, Transcript, parse_jsonl};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use pu_core::conversation::driver::GoalSource;
use pu_core::conversation::{Goal, GoalState};

pub const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_DISCOVERY: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Binding {
    pub version: u8,
    pub runtime: Runtime,
    pub session_id: String,
    pub path: PathBuf,
    pub cwd: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("native session identity is unavailable; use --session with its exact native ID")]
    IdentityUnavailable,
    #[error("multiple native sessions belong to this process; an exact binding is required")]
    Ambiguous,
    #[error("native session identity or working directory does not match")]
    IdentityMismatch,
    #[error("unsupported native storage schema: {0}")]
    UnsupportedSchema(String),
    #[error("native source unavailable: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Parse(#[from] pu_core::read::ReadError),
    #[error("native database unavailable: {0}")]
    Database(#[from] rusqlite::Error),
}

/// A native session ID: letters, digits, `-` and `_`, at most 128 bytes,
/// and not starting with `-`, as it becomes a command-line argument
/// (`claude --resume <id>`) where it must not read as an option.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The known agents that take `--session-id` and can open that session again.
/// Only their own programs do, so callers rule out a wrapper before
/// [`prepare_session_args`].
pub fn takes_session_id(agent_type: &str) -> bool {
    matches!(agent_type, "pi" | "copilot" | "gemini")
}

/// Whether Gemini saved a reply in session `id`. It refuses to resume one with
/// nothing in it, and to start one under an ID that has a file.
pub(crate) fn gemini_replied(id: &str, env: &[(String, String)]) -> bool {
    let home = env
        .iter()
        .rev()
        .find(|(key, value)| key == "GEMINI_CLI_HOME" && !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| {
            pu_core::paths::home_from(|key| {
                env.iter()
                    .rev()
                    .find(|(k, _)| k == key)
                    .map(|(_, value)| value.into())
            })
        });
    let (Some(home), Some(short)) = (home, id.get(..8)) else {
        return false;
    };
    let entries = |dir: PathBuf| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .take(MAX_DISCOVERY)
            .map(|entry| entry.path())
    };
    entries(home.join(".gemini").join("tmp"))
        .flat_map(|project| entries(project.join("chats")))
        .filter(|path| {
            path.file_stem()
                .is_some_and(|name| name.to_string_lossy().ends_with(&format!("-{short}")))
        })
        .any(|path| {
            let Ok(file) = std::fs::File::open(path) else {
                return false;
            };
            let (mut named, mut replied) = (false, false);
            for line in std::io::BufReader::new(file.take(MAX_SOURCE_BYTES)).split(b'\n') {
                let Ok(line) = line else { break };
                let line: String = String::from_utf8_lossy(&line).split_whitespace().collect();
                named |= line.contains(&format!("\"sessionId\":\"{id}\""));
                replied |= line.contains("\"type\":\"gemini\"");
                if named && replied {
                    return true;
                }
            }
            false
        })
}

/// Pure launch argument policy. Identity is chosen at spawn, not at read time.
pub fn prepare_session_args(
    agent_type: &str,
    args: &mut Vec<String>,
    generated_id: &str,
) -> Result<Option<String>, SourceError> {
    // These take an ID of ours too. One told which session to use keeps it, and
    // stays unread.
    if takes_session_id(agent_type) {
        // `-s` is not among them: it is `--sandbox` in Gemini.
        const OWN: [&str; 11] = [
            "--session",
            "--session-id",
            "--continue",
            "-c",
            "--resume",
            "-r",
            "--fork",
            "--no-session",
            "--session-dir",
            "--session-file",
            "--fork-session",
        ];
        if args
            .iter()
            .any(|arg| OWN.contains(&arg.split('=').next().unwrap_or(arg)))
        {
            return Ok(None);
        }
        if !valid_session_id(generated_id) {
            return Err(SourceError::IdentityMismatch);
        }
        args.extend(["--session-id".into(), generated_id.into()]);
        return Ok(Some(generated_id.into()));
    }
    let forbidden: &[&str] = match agent_type {
        "claude" => &["--session-id", "--resume", "--continue", "-r", "-c"],
        "opencode" => &["--session", "--continue", "-s", "-c"],
        "codex" => &["resume", "--last", "--session"],
        _ => return Ok(None),
    };
    if args.iter().any(|arg| {
        forbidden
            .iter()
            .any(|flag| arg == flag || arg.starts_with(&format!("{flag}=")))
    }) {
        return Err(SourceError::IdentityMismatch);
    }
    match agent_type {
        "claude" | "opencode" => {
            if !valid_session_id(generated_id) {
                return Err(SourceError::IdentityMismatch);
            }
            args.push(
                if agent_type == "claude" {
                    "--session-id"
                } else {
                    "--session"
                }
                .into(),
            );
            args.push(generated_id.into());
            Ok(Some(generated_id.into()))
        }
        "codex" => {
            if !args.iter().any(|arg| arg == "--no-daemon") {
                args.push("--no-daemon".into());
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Pure storage-root policy using the environment supplied to the worker.
pub fn native_root(runtime: Runtime, env: &[(String, String)]) -> Result<PathBuf, SourceError> {
    let get = |key: &str| {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| PathBuf::from(v))
    };
    let home = pu_core::paths::home_from(|key| get(key).map(PathBuf::into_os_string))
        .ok_or(SourceError::IdentityUnavailable)?;
    Ok(match runtime {
        Runtime::Claude => get("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
        Runtime::Codex => get("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
        Runtime::Opencode => get("XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local").join("share"))
            .join("opencode"),
        Runtime::Pi => get("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi").join("agent")),
        Runtime::Terminal | Runtime::Acp => return Err(SourceError::IdentityUnavailable),
    })
}

/// Claude Code's or pi's own sessions for `cwd`, newest first, as its
/// `/resume` lists them. Claude's are titled by the latest custom title, else
/// the AI title, else the latest prompt, else the first one
/// (`claude::sessions`); pi's by their name, else the first prompt.
pub(crate) fn list_sessions(
    runtime: Runtime,
    cwd: &str,
    env: &[(String, String)],
) -> Result<Vec<pu_core::conversation::driver::NativeSession>, SourceError> {
    use pu_core::conversation::{claude, pi};
    let config = native_root(runtime, env)?;
    let sessions = match runtime {
        Runtime::Claude => claude::sessions::list_sessions(&config, cwd)?,
        Runtime::Pi => pi::sessions::list_sessions(&config, cwd)?,
        _ => return Err(SourceError::IdentityUnavailable),
    };
    Ok(sessions
        .into_iter()
        .filter(|session| valid_session_id(&session.id))
        .take(100)
        .collect())
}

pub(crate) fn read_native_goal(
    source: GoalSource,
    id: &str,
    cwd: &str,
    env: &[(String, String)],
) -> Result<GoalState, SourceError> {
    match source {
        GoalSource::ClaudeTranscript => {
            let binding = resolve_exact(Runtime::Claude, id, cwd, env)?;
            let mut file = match std::fs::File::open(&binding.path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(GoalState::default());
                }
                Err(error) => return Err(error.into()),
            };
            let len = file.metadata()?.len();
            let start = len.saturating_sub(8 * 1024 * 1024);
            file.seek(SeekFrom::Start(start))?;
            let mut tail = Vec::new();
            file.take(len - start).read_to_end(&mut tail)?;
            for line in tail.rsplit(|byte| *byte == b'\n') {
                let Ok(record) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                if record["type"] != "attachment"
                    || record["sessionId"] != id
                    || record["isSidechain"] == true
                {
                    continue;
                }
                let goal = &record["attachment"];
                if goal["type"] != "goal_status" || goal["sentinel"] != true {
                    continue;
                }
                let Some(met) = goal["met"].as_bool() else {
                    continue;
                };
                return Ok(GoalState {
                    current: if met {
                        None
                    } else {
                        goal["condition"].as_str().map(|objective| Goal {
                            objective: objective.into(),
                            status: "active".into(),
                        })
                    },
                });
            }
            if start == 0 {
                Ok(GoalState::default())
            } else {
                Err(SourceError::IdentityUnavailable)
            }
        }
        GoalSource::OpenCodePlugin => {
            use rusqlite::OptionalExtension as _;
            let binding = resolve_exact(Runtime::Opencode, id, cwd, env)?;
            let db = rusqlite::Connection::open_with_flags(
                &binding.path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            db.busy_timeout(std::time::Duration::from_millis(100))?;
            // OpenCode 2.3.0's plugin host UTF-16-hex encodes the plugin ID
            // and GoalPlugin stores under session:<native session ID>.
            let key =
                format!("plugin:006f00700065006e0063006f00640065002e0067006f0061006c:session:{id}");
            let goal: Option<String> = db
                .query_row("SELECT value FROM kv WHERE key=?1", [key], |row| row.get(0))
                .optional()?;
            let Some(goal) = goal else {
                return Ok(GoalState::default());
            };
            let current = serde_json::from_str(&goal)
                .map_err(|error| SourceError::UnsupportedSchema(error.to_string()))?;
            Ok(GoalState {
                current: Some(current),
            })
        }
    }
}

/// Resume refuses to launch the same native ID into a different storage root.
pub fn validate_resume_root(
    binding: &Binding,
    env: &[(String, String)],
) -> Result<(), SourceError> {
    let original = match binding.runtime {
        Runtime::Claude => binding
            .path
            .parent()
            .and_then(|p| p.parent())
            .filter(|p| p.file_name().is_some_and(|x| x == "projects"))
            .and_then(|p| p.parent()),
        Runtime::Codex | Runtime::Pi => binding
            .path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|x| x == "sessions"))
            .and_then(|p| p.parent()),
        Runtime::Opencode if binding.path.extension().is_some_and(|x| x == "json") => binding
            .path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|x| x == "storage"))
            .and_then(|p| p.parent()),
        Runtime::Opencode => binding.path.parent(),
        Runtime::Terminal | Runtime::Acp => return Ok(()),
    }
    .ok_or(SourceError::IdentityMismatch)?;
    if native_root(binding.runtime, env)? != original {
        return Err(SourceError::IdentityMismatch);
    }
    Ok(())
}

pub fn resolve_exact(
    runtime: Runtime,
    id: &str,
    cwd: &str,
    env: &[(String, String)],
) -> Result<Binding, SourceError> {
    if !valid_session_id(id) {
        return Err(SourceError::IdentityMismatch);
    }
    let root = native_root(runtime, env)?;
    let path = match runtime {
        Runtime::Claude => {
            let escaped: String = cwd
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            root.join("projects")
                .join(escaped)
                .join(format!("{id}.jsonl"))
        }
        Runtime::Opencode => {
            let db = root.join("opencode.db");
            if db.exists() || !root.join("storage/session").exists() {
                db
            } else {
                let mut found = Vec::new();
                let mut visited = 0;
                for entry in std::fs::read_dir(root.join("storage/session"))? {
                    let entry = entry?;
                    visited += 1;
                    if visited > MAX_DISCOVERY {
                        return Err(pu_core::read::ReadError::TooLarge.into());
                    }
                    if entry.file_type()?.is_dir() {
                        let candidate = entry.path().join(format!("{id}.json"));
                        if candidate.is_file() {
                            found.push(candidate);
                        }
                    } else if entry.file_name() == format!("{id}.json").as_str() {
                        found.push(entry.path());
                    }
                }
                match found.len() {
                    0 => return Err(SourceError::IdentityUnavailable),
                    1 => found.remove(0),
                    _ => return Err(SourceError::Ambiguous),
                }
            }
        }
        Runtime::Codex | Runtime::Pi => {
            let mut pending = vec![root.join("sessions")];
            let mut visited = 0;
            let mut matches = Vec::new();
            while let Some(dir) = pending.pop() {
                for entry in std::fs::read_dir(dir)? {
                    let entry = entry?;
                    visited += 1;
                    if visited > MAX_DISCOVERY {
                        return Err(pu_core::read::ReadError::TooLarge.into());
                    }
                    let kind = entry.file_type()?;
                    if kind.is_dir() {
                        pending.push(entry.path());
                    } else if kind.is_file()
                        && entry.path().extension().is_some_and(|x| x == "jsonl")
                    {
                        if !entry.file_name().to_string_lossy().contains(id) {
                            continue;
                        }
                        let header = first_record(&entry.path())?;
                        let p = if runtime == Runtime::Codex {
                            &header["payload"]
                        } else {
                            &header
                        };
                        if p["id"] == id
                            && (runtime != Runtime::Codex || p["source"] == "cli")
                            && p["cwd"] == cwd
                        {
                            matches.push(entry.path());
                        }
                    }
                }
            }
            match matches.len() {
                0 => return Err(SourceError::IdentityUnavailable),
                1 => matches.remove(0),
                _ => return Err(SourceError::Ambiguous),
            }
        }
        _ => return Err(SourceError::IdentityUnavailable),
    };
    Ok(Binding {
        version: 1,
        runtime,
        session_id: id.into(),
        path,
        cwd: cwd.into(),
    })
}

fn binding_path(root: &Path, agent: &str) -> Result<PathBuf, SourceError> {
    if !valid_session_id(agent) {
        return Err(SourceError::IdentityMismatch);
    }
    Ok(root.join(".pu/read-bindings").join(format!("{agent}.json")))
}

pub fn load_binding(root: &Path, agent: &str) -> Result<Binding, SourceError> {
    let file = std::fs::File::open(binding_path(root, agent)?)?;
    let mut bytes = Vec::new();
    file.take(8193).read_to_end(&mut bytes)?;
    if bytes.len() > 8192 {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    serde_json::from_slice(&bytes).map_err(|e| SourceError::UnsupportedSchema(e.to_string()))
}

pub fn save_binding(root: &Path, agent: &str, binding: &Binding) -> Result<(), SourceError> {
    let path = binding_path(root, agent)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let bytes =
        serde_json::to_vec(binding).map_err(|e| SourceError::UnsupportedSchema(e.to_string()))?;
    // Owner-only temp file (0600 / private DACL), synced, then renamed over.
    pu_core::private_fs::write_private_file(&path, &bytes)?;
    Ok(())
}

/// The manifest lock serializes ownership checks with stop/resume publication.
pub fn commit_binding(
    root: &Path,
    agent: &str,
    expected_pid: Option<u32>,
    expected_session: Option<&str>,
    binding: &Binding,
) -> Result<(), SourceError> {
    let mut result = Err(SourceError::IdentityUnavailable);
    pu_core::manifest::update_manifest(root, |mut m| {
        if let Some(a) = m.find_agent_mut(agent) {
            result = Err(SourceError::IdentityMismatch);
            if a.pid == expected_pid && a.session_id.as_deref() == expected_session {
                result = save_binding(root, agent, binding);
                if result.is_ok() {
                    a.session_id = Some(binding.session_id.clone());
                }
            }
        }
        m
    })
    .map_err(|e| SourceError::Io(std::io::Error::other(e)))?;
    result
}

// Descriptor ownership is local metadata. DNS/service lookups can otherwise
// stall the shared scan and withdraw every launch at the two-second deadline.
#[cfg(unix)]
fn codex_lsof_command(pids: &str, fields: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("lsof");
    command.args(["-nP", "-a", "-p", pids, fields]);
    command
}

/// Windows: the newest rollout this launch owns by creation time under the
/// Codex home its environment names (see [`discover_codex_roots`]).
#[cfg(windows)]
pub async fn discover_codex(
    pid: u32,
    cwd: &str,
    home: Option<PathBuf>,
) -> Result<Binding, SourceError> {
    discover_codex_roots(vec![(String::new(), pid, cwd.to_owned(), home)])
        .await
        .remove("")
        .flatten()
        .ok_or(SourceError::IdentityUnavailable)?
        .into_binding()
}

/// Only descriptors held by the owned process tree are discovery candidates.
#[cfg(unix)]
pub async fn discover_codex(pid: u32, cwd: &str) -> Result<Binding, SourceError> {
    use tokio::io::AsyncReadExt;
    let tree = crate::pty_manager::snapshot_process_tree().await;
    let mut pids = crate::pty_manager::descendants_from_tree(&tree, pid as i32);
    pids.push(pid as i32);
    if pids.len() > 128 {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    // Linux: /proc/<pid>/fd, since minimal servers often lack `lsof`.
    let fd_pids = pids.clone();
    if let Ok(Some(paths)) =
        tokio::task::spawn_blocking(move || crate::os::proc_open_files(&fd_pids, 100_000)).await
    {
        return select_codex_source(&filter_codex_rollouts(paths), cwd);
    }
    let pids = pids
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut child = codex_lsof_command(&pids, "-Fn")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap().take(2 * 1024 * 1024 + 1);
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stdout.read_to_end(&mut bytes),
    )
    .await
    .map_err(|_| SourceError::IdentityUnavailable)??;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()).await;
    let paths = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .map(PathBuf::from)
        .collect();
    select_codex_source(&filter_codex_rollouts(paths), cwd)
}

#[derive(Clone, Debug)]
pub(crate) enum CodexCandidate {
    Bound(Binding),
    Ambiguous,
}
impl CodexCandidate {
    pub(crate) fn into_binding(self) -> Result<Binding, SourceError> {
        match self {
            Self::Bound(binding) => Ok(binding),
            Self::Ambiguous => Err(SourceError::Ambiguous),
        }
    }
}

/// One process-tree snapshot and one owned-descriptor query for all observed
/// launches. PID-tagged lsof output preserves ownership even for identical cwds.
/// Limits fail closed; no directory scan, service, or process ownership changes.
#[cfg(unix)]
pub(crate) async fn discover_codex_roots(
    roots: Vec<(String, u32, String)>,
) -> std::collections::HashMap<String, Option<CodexCandidate>> {
    use std::collections::{HashMap, HashSet};
    use tokio::io::AsyncReadExt;
    if roots.is_empty() || roots.len() > 256 {
        return HashMap::new();
    }
    let tree = crate::pty_manager::snapshot_process_tree().await;
    let mut owners = HashMap::new();
    let mut all = HashSet::new();
    for (id, pid, cwd) in roots {
        let mut owned = HashSet::new();
        let mut queue = vec![pid as i32];
        while let Some(pid) = queue.pop() {
            if pid <= 0 || !owned.insert(pid) {
                continue;
            }
            if owned.len() > 128 {
                break;
            }
            if let Some(children) = tree.get(&pid) {
                queue.extend(children);
            }
        }
        if owned.len() > 128 {
            continue;
        }
        all.extend(owned.iter().copied());
        owners.insert(id, (owned, cwd));
    }
    if all.is_empty() || all.len() > 4096 {
        return HashMap::new();
    }
    let mut pids: Vec<_> = all.into_iter().collect();
    pids.sort_unstable();
    let proc_pids = pids.clone();
    let proc_paths = tokio::task::spawn_blocking(move || {
        let mut paths = HashMap::new();
        let mut count = 0;
        for pid in proc_pids {
            let value = crate::os::proc_open_files(&[pid], 100_000 - count)?;
            count += value.len();
            if count >= 100_000 {
                return Some(None);
            }
            paths.insert(pid, value);
        }
        Some(Some(paths))
    })
    .await;
    let paths = match proc_paths {
        Ok(Some(Some(paths))) => paths,
        Ok(Some(None)) | Err(_) => return HashMap::new(),
        Ok(None) => {
            let pid_list = pids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let Ok(mut child) = codex_lsof_command(&pid_list, "-Fpn")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
            else {
                return HashMap::new();
            };
            let mut bytes = Vec::new();
            let result = child
                .stdout
                .take()
                .unwrap()
                .take(8 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .await;
            if result.is_err() || bytes.len() > 8 * 1024 * 1024 {
                return HashMap::new();
            }
            if child.wait().await.is_err() {
                return HashMap::new();
            }
            let mut paths: HashMap<i32, Vec<PathBuf>> = HashMap::new();
            let mut owner = None;
            for line in String::from_utf8_lossy(&bytes).lines() {
                if let Some(pid) = line.strip_prefix('p') {
                    owner = pid
                        .parse::<i32>()
                        .ok()
                        .filter(|pid| pids.binary_search(pid).is_ok());
                } else if let (Some(pid), Some(path)) = (owner, line.strip_prefix('n')) {
                    paths.entry(pid).or_default().push(PathBuf::from(path));
                }
            }
            paths
        }
    };
    tokio::task::spawn_blocking(move || {
        owners
            .into_iter()
            .map(|(id, (pids, cwd))| {
                let paths = pids
                    .iter()
                    .filter_map(|pid| paths.get(pid))
                    .flatten()
                    .cloned()
                    .collect();
                let candidate = match select_codex_source(&filter_codex_rollouts(paths), &cwd) {
                    Ok(binding) => Some(CodexCandidate::Bound(binding)),
                    Err(SourceError::Ambiguous) => Some(CodexCandidate::Ambiguous),
                    Err(_) => None,
                };
                (id, candidate)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// The Codex home (`CODEX_HOME`, else `~/.codex`) an agent launched with
/// `env` writes its rollouts under. Windows discovery scans it, since there is
/// no descriptor to follow there.
#[cfg(windows)]
pub fn codex_home(env: &[(String, String)]) -> Option<PathBuf> {
    native_root(Runtime::Codex, env).ok()
}

/// Windows has no cheap open-file query (WINAPP-051), so ownership comes
/// from time: each rollout goes to the latest launch in the same cwd that
/// started at or before the rollout was created, and each launch takes its
/// newest. Process start times come from `GetProcessTimes`. Each launch names
/// the Codex home its own environment points at ([`codex_home`]); launches
/// without one find nothing.
#[cfg(windows)]
pub(crate) async fn discover_codex_roots(
    roots: Vec<(String, u32, String, Option<PathBuf>)>,
) -> std::collections::HashMap<String, Option<CodexCandidate>> {
    use std::collections::HashMap;
    if roots.is_empty() || roots.len() > 256 {
        return HashMap::new();
    }
    tokio::task::spawn_blocking(move || {
        let mut by_home: HashMap<PathBuf, Vec<_>> = HashMap::new();
        for (id, pid, cwd, home) in roots {
            if let (Some(home), Some(since)) = (home, crate::win_proc::process_start_time(pid)) {
                by_home.entry(home).or_default().push((id, since, cwd));
            }
        }
        let mut result = HashMap::new();
        for (home, launches) in by_home {
            let Some(earliest) = launches.iter().map(|(_, since, _)| *since).min() else {
                continue;
            };
            let rollouts: Vec<_> = recent_codex_rollouts(&home.join("sessions"), earliest)
                .into_iter()
                .filter_map(|(path, created)| {
                    let header = first_record(&path).ok()?;
                    Some((path, created, header))
                })
                .collect();
            result.extend(assign_codex_rollouts(&launches, &rollouts));
        }
        result
    })
    .await
    .unwrap_or_default()
}

/// Rollouts created at or after `since`, read only from the day directories
/// (`sessions/YYYY/MM/DD`, named by local date) that can hold them; a day of
/// slack on each side covers every UTC offset.
#[cfg(windows)]
fn recent_codex_rollouts(
    sessions: &Path,
    since: std::time::SystemTime,
) -> Vec<(PathBuf, std::time::SystemTime)> {
    use chrono::{DateTime, Utc};
    let first = (DateTime::<Utc>::from(since) - chrono::Duration::days(1)).date_naive();
    let last = (Utc::now() + chrono::Duration::days(1)).date_naive();
    let days: Vec<_> = first.iter_days().take_while(|day| *day <= last).collect();
    let mut found = Vec::new();
    let mut visited = 0;
    // Newest days first, so the discovery bound drops the oldest candidates.
    for day in days.iter().rev().take(400) {
        let dir = sessions
            .join(day.format("%Y").to_string())
            .join(day.format("%m").to_string())
            .join(day.format("%d").to_string());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_DISCOVERY {
                return found;
            }
            if !entry.file_type().is_ok_and(|kind| kind.is_file())
                || filter_codex_rollouts(vec![entry.path()]).is_empty()
            {
                continue;
            }
            if let Ok(created) = entry.metadata().and_then(|m| m.created())
                && created >= since
            {
                found.push((entry.path(), created));
            }
        }
    }
    found
}

/// Pure ownership rule for [`discover_codex_roots`] on Windows. `launches`
/// are `(id, start time, cwd)` and `rollouts` are `(path, creation time,
/// header)`. A rollout that launches started at the same instant could all
/// own makes each of them ambiguous unless it owns another.
#[cfg(windows)]
fn assign_codex_rollouts(
    launches: &[(String, std::time::SystemTime, String)],
    rollouts: &[(PathBuf, std::time::SystemTime, Value)],
) -> std::collections::HashMap<String, Option<CodexCandidate>> {
    use std::collections::{HashMap, HashSet};
    let mut owned: HashMap<&str, Vec<(std::time::SystemTime, Binding)>> = HashMap::new();
    let mut contested: HashSet<&str> = HashSet::new();
    for (path, created, header) in rollouts {
        let claims: Vec<_> = launches
            .iter()
            .filter(|(_, since, _)| since <= created)
            .filter_map(|(id, since, cwd)| {
                let binding = codex_header_binding(path, header, cwd).ok()??;
                Some((id.as_str(), *since, binding))
            })
            .collect();
        let Some(latest) = claims.iter().map(|(_, since, _)| *since).max() else {
            continue;
        };
        let mut owners: Vec<_> = claims
            .into_iter()
            .filter(|(_, since, _)| *since == latest)
            .collect();
        if owners.len() == 1 {
            let (id, _, binding) = owners.pop().unwrap();
            owned.entry(id).or_default().push((*created, binding));
        } else {
            contested.extend(owners.iter().map(|(id, ..)| *id));
        }
    }
    launches
        .iter()
        .map(|(id, ..)| {
            let newest = owned.remove(id.as_str()).and_then(|mut bindings| {
                bindings.sort_by_key(|(created, _)| *created);
                bindings.pop()
            });
            let candidate = match newest {
                Some((_, binding)) => Some(CodexCandidate::Bound(binding)),
                None => contested
                    .contains(id.as_str())
                    .then_some(CodexCandidate::Ambiguous),
            };
            (id.clone(), candidate)
        })
        .collect()
}

fn filter_codex_rollouts(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
                && p.extension().is_some_and(|x| x == "jsonl")
        })
        .collect()
}

fn first_record(path: &Path) -> Result<Value, SourceError> {
    // Header candidates are untrusted paths even when an owned process holds
    // them. Never follow a replacement link or block a shared scan on a FIFO.
    let file = pu_core::private_fs::open_no_follow(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !pu_core::private_fs::owned_by_current_user(&file)? {
        return Err(SourceError::IdentityUnavailable);
    }
    let mut line = String::new();
    std::io::BufReader::new(file.take(1024 * 1024 + 1)).read_line(&mut line)?;
    if line.len() > 1024 * 1024 {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    serde_json::from_str(&line).map_err(|e| SourceError::UnsupportedSchema(e.to_string()))
}

/// Candidate paths must come from the owned process, not a directory timestamp.
pub fn select_codex_source(paths: &[PathBuf], cwd: &str) -> Result<Binding, SourceError> {
    if paths.len() > MAX_DISCOVERY {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    let mut bindings = std::collections::BTreeMap::new();
    for path in paths {
        let header = first_record(path)?;
        if let Some(binding) = codex_header_binding(path, &header, cwd)? {
            bindings.insert(path.clone(), binding);
        }
    }
    match bindings.len() {
        0 => Err(SourceError::IdentityUnavailable),
        1 => Ok(bindings.into_values().next().unwrap()),
        _ => Err(SourceError::Ambiguous),
    }
}

/// A rollout header's binding when it is a CLI session in `cwd`; None when it
/// is another kind of session or another cwd.
fn codex_header_binding(
    path: &Path,
    header: &Value,
    cwd: &str,
) -> Result<Option<Binding>, SourceError> {
    let p = &header["payload"];
    if header["type"] != "session_meta" || p["source"] != "cli" {
        return Ok(None);
    }
    if p["cwd"].as_str() != Some(cwd) {
        return Ok(None);
    }
    let Some(id) = p["id"].as_str().filter(|id| valid_session_id(id)) else {
        return Err(SourceError::IdentityMismatch);
    };
    if p.get("session_id").is_some_and(|v| v.as_str() != Some(id)) {
        return Err(SourceError::IdentityMismatch);
    }
    Ok(Some(Binding {
        version: 1,
        runtime: Runtime::Codex,
        session_id: id.to_owned(),
        path: path.to_path_buf(),
        cwd: cwd.to_owned(),
    }))
}

pub fn read_jsonl(binding: &Binding) -> Result<Transcript, SourceError> {
    if binding.version != 1 || !valid_session_id(&binding.session_id) {
        return Err(SourceError::IdentityMismatch);
    }
    let file = std::fs::File::open(&binding.path)?;
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes)?;
    let first_line = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
    if first_line.len() > 1024 * 1024 {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    let header: Value = match serde_json::from_slice(first_line) {
        Ok(header) => header,
        Err(e)
            if !bytes.contains(&b'\n')
                && (e.is_eof()
                    || bytes.is_empty()
                    || std::str::from_utf8(&bytes).is_err_and(|e| e.error_len().is_none())) =>
        {
            if binding.runtime == Runtime::Claude
                && binding.path.file_stem().and_then(|s| s.to_str()) != Some(&binding.session_id)
            {
                return Err(SourceError::IdentityMismatch);
            }
            let mut pending = parse_jsonl(binding.runtime, &bytes)?;
            pending.pending_tail = true;
            return Ok(pending);
        }
        Err(e) => return Err(SourceError::UnsupportedSchema(e.to_string())),
    };
    let matches = match binding.runtime {
        Runtime::Codex => {
            header["type"] == "session_meta"
                && header["payload"]["id"] == binding.session_id
                && header["payload"]["cwd"] == binding.cwd
                && header["payload"]["source"] == "cli"
        }
        Runtime::Pi => {
            header["type"] == "session"
                && header["id"] == binding.session_id
                && header["cwd"] == binding.cwd
        }
        Runtime::Claude => {
            binding.path.file_stem().and_then(|s| s.to_str()) == Some(&binding.session_id)
                && header
                    .get("sessionId")
                    .is_none_or(|id| id.as_str() == Some(&binding.session_id))
        }
        _ => false,
    };
    if !matches {
        return Err(SourceError::IdentityMismatch);
    }
    Ok(parse_jsonl(binding.runtime, &bytes)?)
}

pub fn read_opencode(binding: &Binding) -> Result<Transcript, SourceError> {
    if binding.version != 1 || !valid_session_id(&binding.session_id) {
        return Err(SourceError::IdentityMismatch);
    }
    if binding.path.extension().is_some_and(|x| x == "json") {
        return read_opencode_files(binding);
    }
    let mut db = rusqlite::Connection::open_with_flags(
        &binding.path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(std::time::Duration::from_secs(1))?;
    let tx = db.transaction()?;
    let v2: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_v2')",
        [],
        |row| row.get(0),
    )?;
    let session_query = if v2 {
        "SELECT directory FROM session_v2 WHERE id=?1"
    } else {
        "SELECT directory FROM session WHERE id=?1"
    };
    let directory: String = tx.query_row(session_query, [&binding.session_id], |row| row.get(0))?;
    if directory != binding.cwd {
        return Err(SourceError::IdentityMismatch);
    }
    let query = if v2 {
        "SELECT id,data FROM session_message WHERE session_id=?1 ORDER BY seq,id LIMIT 100001"
    } else {
        "SELECT id,data FROM message WHERE session_id=?1 ORDER BY time_created,id LIMIT 100001"
    };
    let mut statement = tx.prepare(query)?;
    let mut rows = statement.query([&binding.session_id])?;
    let mut messages = Vec::new();
    let mut total_bytes = 0;
    while let Some(row) = rows.next()? {
        if messages.len() >= 100_000 {
            return Err(pu_core::read::ReadError::TooLarge.into());
        }
        let id: String = row.get(0)?;
        let data: String = row.get(1)?;
        total_bytes += data.len() as u64;
        if total_bytes > MAX_SOURCE_BYTES || data.len() > 1024 * 1024 {
            return Err(pu_core::read::ReadError::TooLarge.into());
        }
        let mut message: Value = serde_json::from_str(&data)
            .map_err(|e| SourceError::UnsupportedSchema(e.to_string()))?;
        if !message.is_object() {
            return Err(SourceError::UnsupportedSchema(
                "message must be an object".into(),
            ));
        }
        message["id"] = Value::String(id.clone());
        if v2 {
            messages.push(message);
        } else {
            let mut parts_statement = tx.prepare("SELECT id,data FROM part WHERE message_id=?1 ORDER BY time_created,id LIMIT 100001")?;
            let mut parts_rows = parts_statement.query([&id])?;
            let mut parts = Vec::new();
            while let Some(row) = parts_rows.next()? {
                let id: String = row.get(0)?;
                let data: String = row.get(1)?;
                total_bytes += data.len() as u64;
                if total_bytes > MAX_SOURCE_BYTES
                    || data.len() > 1024 * 1024
                    || parts.len() >= 100_000
                {
                    return Err(pu_core::read::ReadError::TooLarge.into());
                }
                let mut part: Value = serde_json::from_str(&data)
                    .map_err(|e| SourceError::UnsupportedSchema(e.to_string()))?;
                if !part.is_object() {
                    return Err(SourceError::UnsupportedSchema(
                        "part must be an object".into(),
                    ));
                }
                part["id"] = Value::String(id);
                parts.push(part);
            }
            messages.push(serde_json::json!({"info":message,"parts":parts}));
        }
    }
    Ok(pu_core::read::parse_opencode(
        &serde_json::json!({"messages":messages}),
    )?)
}

fn read_json_bounded(path: &Path, total: &mut u64) -> Result<Value, SourceError> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    *total += bytes.len() as u64;
    if bytes.len() > 1024 * 1024 || *total > MAX_SOURCE_BYTES {
        return Err(pu_core::read::ReadError::TooLarge.into());
    }
    serde_json::from_slice(&bytes).map_err(|e| SourceError::UnsupportedSchema(e.to_string()))
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>, SourceError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut paths = Vec::new();
    let mut count = 0;
    for entry in entries {
        let entry = entry?;
        count += 1;
        if count > MAX_DISCOVERY {
            return Err(pu_core::read::ReadError::TooLarge.into());
        }
        if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|x| x == "json") {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn read_opencode_files(binding: &Binding) -> Result<Transcript, SourceError> {
    let mut total = 0;
    let session = read_json_bounded(&binding.path, &mut total)?;
    if session["id"] != binding.session_id || session["directory"] != binding.cwd {
        return Err(SourceError::IdentityMismatch);
    }
    let storage = binding
        .path
        .ancestors()
        .find(|p| p.file_name().is_some_and(|x| x == "storage"))
        .ok_or(SourceError::IdentityMismatch)?;
    let mut infos = Vec::new();
    for path in json_files(&storage.join("message").join(&binding.session_id))? {
        let info = read_json_bounded(&path, &mut total)?;
        if info["sessionID"] != binding.session_id
            || info["id"].as_str().is_none_or(|id| !valid_session_id(id))
        {
            return Err(SourceError::IdentityMismatch);
        }
        infos.push(info);
    }
    infos.sort_by(|a, b| {
        a["time"]["created"]
            .as_i64()
            .cmp(&b["time"]["created"].as_i64())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    let mut messages = Vec::new();
    for info in infos {
        let id = info["id"].as_str().unwrap();
        let mut parts = Vec::new();
        for path in json_files(&storage.join("part").join(id))? {
            let part = read_json_bounded(&path, &mut total)?;
            if part["sessionID"] != binding.session_id || part["messageID"] != id {
                return Err(SourceError::IdentityMismatch);
            }
            parts.push(part);
        }
        messages.push(serde_json::json!({"info":info,"parts":parts}));
    }
    Ok(pu_core::read::parse_opencode(
        &serde_json::json!({"messages":messages}),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_id_that_would_read_as_an_option_should_not_take_it_for_a_session_id() {
        for id in ["--dangerously-skip-permissions", "-p", "-"] {
            assert!(!valid_session_id(id), "{id}");
        }
        for id in [
            "11111111-1111-4111-8111-111111111111",
            "ses_0abc",
            "019a-thread",
        ] {
            assert!(valid_session_id(id), "{id}");
        }
    }

    #[test]
    fn given_claude_sessions_on_disk_should_list_them_newest_first_with_claudes_titles() {
        // given: CLAUDE_CONFIG_DIR from the worker's environment
        let config = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(work.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let folder: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let dir = config.path().join("projects").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let old = "11111111-1111-4111-8111-111111111111";
        let new = "22222222-2222-4222-8222-222222222222";
        let user = |text: &str| {
            serde_json::json!({"type": "user", "cwd": cwd, "message": {"content": text}})
                .to_string()
        };
        std::fs::write(
            dir.join(format!("{old}.jsonl")),
            user("first prompt") + "\n",
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let titled = [
            user("make a file"),
            r#"{"type":"ai-title","aiTitle":"File creation"}"#.into(),
            r#"{"type":"custom-title","customTitle":"Renamed by host"}"#.into(),
        ]
        .join("\n");
        std::fs::write(dir.join(format!("{new}.jsonl")), titled).unwrap();
        std::fs::write(dir.join("not a session.jsonl"), user("x")).unwrap();
        let env = vec![
            ("HOME".to_owned(), "/nowhere".to_owned()),
            (
                "CLAUDE_CONFIG_DIR".to_owned(),
                config.path().to_string_lossy().into_owned(),
            ),
        ];

        // when
        let sessions = list_sessions(Runtime::Claude, &cwd, &env).unwrap();

        // then
        let listed: Vec<(&str, &str)> = sessions
            .iter()
            .map(|s| (s.id.as_str(), s.label.as_str()))
            .collect();
        assert_eq!(listed, [(new, "Renamed by host"), (old, "first prompt")]);
        assert_eq!(sessions[0].cwd, cwd);
    }

    #[test]
    fn given_first_native_record_is_partial_should_return_pending_without_text() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("exact.jsonl");
        std::fs::write(
            &path,
            b"{\"type\":\"assistant\",\"sessionId\":\"exact\",\"message\":",
        )
        .unwrap();
        let binding = Binding {
            version: 1,
            runtime: Runtime::Claude,
            session_id: "exact".into(),
            path,
            cwd: "/project".into(),
        };
        // when
        let transcript = read_jsonl(&binding).unwrap();
        // then
        assert!(transcript.pending_tail);
        assert!(transcript.records.is_empty());
    }

    #[test]
    fn given_changed_native_roots_should_reject_resume_in_another_store() {
        // given
        let binding = Binding {
            version: 1,
            runtime: Runtime::Opencode,
            session_id: "ses_exact".into(),
            path: "/original/opencode/opencode.db".into(),
            cwd: "/project".into(),
        };
        let original = vec![
            ("HOME".into(), "/home".into()),
            ("XDG_DATA_HOME".into(), "/original".into()),
        ];
        let changed = vec![
            ("HOME".into(), "/home".into()),
            ("XDG_DATA_HOME".into(), "/new".into()),
        ];
        // when / then
        assert!(validate_resume_root(&binding, &original).is_ok());
        assert!(matches!(
            validate_resume_root(&binding, &changed),
            Err(SourceError::IdentityMismatch)
        ));
    }

    #[test]
    fn given_legacy_opencode_json_should_read_the_exact_session_in_native_order() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let storage = temp.path().join("storage");
        for dir in [
            "session/project",
            "message/ses_exact",
            "part/msg_a",
            "part/msg_b",
        ] {
            std::fs::create_dir_all(storage.join(dir)).unwrap();
        }
        std::fs::write(
            storage.join("session/project/ses_exact.json"),
            serde_json::json!({"id":"ses_exact","directory":"/project"}).to_string(),
        )
        .unwrap();
        for (id, timestamp, text) in [("msg_b", 2, "Answer"), ("msg_a", 1, "Question")] {
            std::fs::write(storage.join(format!("message/ses_exact/{id}.json")), serde_json::json!({"id":id,"sessionID":"ses_exact","role":if timestamp==1 {"user"} else {"assistant"},"time":{"created":timestamp}}).to_string()).unwrap();
            std::fs::write(storage.join(format!("part/{id}/part.json")), serde_json::json!({"id":"part","sessionID":"ses_exact","messageID":id,"type":"text","text":text}).to_string()).unwrap();
        }
        let binding = Binding {
            version: 1,
            runtime: Runtime::Opencode,
            session_id: "ses_exact".into(),
            path: storage.join("session/project/ses_exact.json"),
            cwd: "/project".into(),
        };
        // when
        let result = read_opencode(&binding).unwrap();
        // then
        assert_eq!(
            result
                .records
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>(),
            ["Question", "Answer"]
        );
    }

    #[test]
    fn given_replaced_worker_should_reject_a_stale_binding_commit() {
        // given
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(".pu")).unwrap();
        pu_core::manifest::write_manifest(
            temp.path(),
            &pu_core::types::Manifest::new(temp.path().to_string_lossy().into_owned()),
        )
        .unwrap();
        pu_core::manifest::update_manifest(temp.path(), |mut m| {
            let a = serde_json::from_value(serde_json::json!({"id":"ag-one","name":"one","agentType":"codex","status":"running","startedAt":"2026-10-10T00:00:00Z","pid":22})).unwrap();
            m.agents.insert("ag-one".into(), a); m
        }).unwrap();
        let binding = Binding {
            version: 1,
            runtime: Runtime::Codex,
            session_id: "old".into(),
            path: temp.path().join("old.jsonl"),
            cwd: temp.path().to_string_lossy().into_owned(),
        };
        // when
        let result = commit_binding(temp.path(), "ag-one", Some(11), None, &binding);
        // then
        assert!(matches!(result, Err(SourceError::IdentityMismatch)));
        assert!(load_binding(temp.path(), "ag-one").is_err());
        commit_binding(temp.path(), "ag-one", Some(22), None, &binding).unwrap();
        assert_eq!(
            load_binding(temp.path(), "ag-one").unwrap().session_id,
            "old"
        );
    }

    #[test]
    fn given_native_roots_should_resolve_exact_ids_and_preserve_bindings() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let env = vec![
            ("HOME".into(), temp.path().to_string_lossy().into_owned()),
            (
                "CLAUDE_CONFIG_DIR".into(),
                temp.path().join("custom").to_string_lossy().into_owned(),
            ),
        ];
        let cwd = "/workspace/project";
        // when
        let binding = resolve_exact(Runtime::Claude, "exact", cwd, &env).unwrap();
        save_binding(temp.path(), "ag-one", &binding).unwrap();
        let loaded = load_binding(temp.path(), "ag-one").unwrap();
        // then
        assert_eq!(
            binding.path,
            temp.path()
                .join("custom/projects/-workspace-project/exact.jsonl")
        );
        assert_eq!(loaded.session_id, "exact");
        assert!(resolve_exact(Runtime::Claude, "../other", cwd, &env).is_err());
    }

    #[test]
    fn given_opencode_sqlite_should_read_only_the_exact_session_and_detect_live_updates() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("opencode.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY,directory TEXT); CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,data TEXT);").unwrap();
        let cwd = temp.path().to_str().unwrap();
        for id in ["ses_exact", "ses_other"] {
            db.execute(
                "INSERT INTO session_v2 VALUES(?1,?2)",
                rusqlite::params![id, cwd],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO session_message VALUES('m1','ses_exact','user',1,?1)",
            [r#"{"id":"m1","type":"user","text":"Question"}"#],
        )
        .unwrap();
        db.execute("INSERT INTO session_message VALUES('m2','ses_other','assistant',2,?1)", [r#"{"id":"m2","type":"assistant","content":[{"type":"text","text":"Other session"}]}"#]).unwrap();
        let binding = Binding {
            version: 1,
            runtime: Runtime::Opencode,
            session_id: "ses_exact".into(),
            path,
            cwd: cwd.into(),
        };
        // when
        let first = read_opencode(&binding).unwrap();
        let cursor = pu_core::read::paginate("exact", &first, None, 10)
            .unwrap()
            .next_cursor;
        db.execute(
            "UPDATE session_message SET data=?1 WHERE id='m1'",
            [r#"{"id":"m1","type":"user","text":"Updated"}"#],
        )
        .unwrap();
        let changed = read_opencode(&binding).unwrap();
        // then
        assert_eq!(first.records.len(), 1);
        assert_eq!(first.records[0].text, "Question");
        assert!(matches!(
            pu_core::read::paginate("exact", &changed, Some(&cursor), 10),
            Err(pu_core::read::ReadError::StaleCursor)
        ));
    }

    #[test]
    fn given_native_launch_should_bind_explicit_ids_and_reject_conflicting_options() {
        // given
        let mut opencode = vec!["--model".into(), "model".into()];
        let mut codex = vec!["--sandbox".into(), "workspace-write".into()];
        // when
        let id = prepare_session_args("opencode", &mut opencode, "ses_exact").unwrap();
        prepare_session_args("codex", &mut codex, "unused").unwrap();
        // then
        assert_eq!(id.as_deref(), Some("ses_exact"));
        assert_eq!(&opencode[2..], &["--session", "ses_exact"]);
        assert_eq!(codex.last().map(String::as_str), Some("--no-daemon"));
        let mut conflict = vec!["--session=ses_other".into()];
        assert!(prepare_session_args("opencode", &mut conflict, "ses_exact").is_err());
    }

    #[test]
    fn given_known_agents_should_take_an_id_unless_told_which_session_to_use() {
        for (agent, given, id) in [
            ("pi", "--continue", None),
            ("gemini", "-r", None),
            ("gemini", "-s", Some("mine")),
            ("copilot", "--model", Some("mine")),
            // Whether these keep it is not confirmed.
            ("grok", "--model", None),
            ("qwen", "--model", None),
            ("qoder", "--model", None),
        ] {
            let mut args = vec![given.to_owned()];
            let taken = prepare_session_args(agent, &mut args, "mine").unwrap();
            assert_eq!(taken.as_deref(), id, "{agent} {given}");
            assert_eq!(args.len(), if id.is_some() { 3 } else { 1 }, "{agent}");
        }
    }

    #[test]
    fn given_a_gemini_session_should_count_as_saved_once_it_has_a_reply() {
        // given
        let home = tempfile::tempdir().unwrap();
        let chats = home.path().join(".gemini/tmp/project/chats");
        std::fs::create_dir_all(&chats).unwrap();
        let env = [("HOME".to_owned(), home.path().display().to_string())];
        let id = "b6b58149-605a-495c-bc06-a185b7b76d02";
        let file = chats.join("session-2026-12-02T18-53-b6b58149.jsonl");
        let head = format!("{{\"sessionId\":\"{id}\"}}\n{{\"type\":\"user\"}}\n");

        // when / then
        assert!(!gemini_replied(id, &env));
        std::fs::write(&file, &head).unwrap();
        assert!(!gemini_replied(id, &env));
        std::fs::write(&file, format!("{head}{{\"type\": \"gemini\"}}\n")).unwrap();
        assert!(gemini_replied(id, &env));
        assert!(!gemini_replied("b6b58149-another", &env));
    }

    #[test]
    fn given_exact_codex_source_should_verify_identity_and_ignore_delegated_threads() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_string_lossy().into_owned();
        let root = temp.path().join("rollout-root.jsonl");
        let child = temp.path().join("rollout-child.jsonl");
        std::fs::write(&root, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"root\",\"cwd\":{cwd:?},\"source\":\"cli\"}}}}\n")).unwrap();
        std::fs::write(&child, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"child\",\"session_id\":\"root\",\"cwd\":{cwd:?},\"source\":{{\"subagent\":{{}}}}}}}}\n")).unwrap();
        // when
        let binding = select_codex_source(&[child, root.clone()], &cwd).unwrap();
        // then
        assert_eq!(binding.session_id, "root");
        assert_eq!(binding.path, root);
        let other = temp.path().join("rollout-other.jsonl");
        std::fs::write(&other, format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"other\",\"cwd\":{cwd:?},\"source\":\"cli\"}}}}\n")).unwrap();
        assert!(matches!(
            select_codex_source(&[binding.path, other], &cwd),
            Err(SourceError::Ambiguous)
        ));
    }
}

// These use symlinks, FIFOs and `sh` children holding descriptors.
#[cfg(all(test, unix))]
mod batched_discovery_tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn given_slow_network_name_resolution_should_still_find_owned_rollouts() {
        use pu_core::canon::CanonicalPath;
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let rollout = temp.path().join("rollout-owned.jsonl");
        let held = std::fs::File::create(&rollout).unwrap();
        let rollout = rollout.canonical().unwrap();
        let wrapper = temp.path().join("lsof-resolution-probe");
        // Reproduce a slow resolver without touching this machine's DNS. The
        // numeric path delegates to the real lsof and real owned descriptor.
        std::fs::write(&wrapper, "#!/bin/sh\ncase \" $* \" in\n *' -nP '*) exec /usr/sbin/lsof \"$@\" ;;\n *) exec /bin/sleep 5 ;;\nesac\n").unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        for fields in ["-Fn", "-Fpn"] {
            let command = codex_lsof_command(&std::process::id().to_string(), fields);
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tokio::process::Command::new(&wrapper)
                    .args(command.as_std().get_args())
                    .kill_on_drop(true)
                    .output(),
            )
            .await;
            let output = result
                .expect("Native descriptor discovery must not wait for name resolution")
                .unwrap();
            assert!(String::from_utf8_lossy(&output.stdout).contains(rollout.to_str().unwrap()));
        }
        drop(held);
    }
    #[test]
    fn given_symlink_rollout_should_not_follow_it_during_shared_discovery() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::write(
            &target,
            r#"{"type":"session_meta","payload":{"source":"cli","id":"root","cwd":"/same"}}"#,
        )
        .unwrap();
        let link = temp.path().join("rollout-link.jsonl");
        std::os::unix::fs::symlink(target, &link).unwrap();
        assert!(select_codex_source(&[link], "/same").is_err());
    }

    #[test]
    fn given_fifo_rollout_should_reject_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("rollout-pipe.jsonl");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(select_codex_source(&[path], "/same").is_err());
    }

    #[tokio::test]
    async fn given_two_owned_root_files_should_preserve_ambiguous_binding_failure() {
        use tokio::io::AsyncReadExt;
        let temp = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..2).map(|n| {
            let path = temp.path().join(format!("rollout-{n}.jsonl"));
            std::fs::write(&path, format!("{{\"type\":\"session_meta\",\"payload\":{{\"source\":\"cli\",\"id\":\"root-{n}\",\"cwd\":\"/same\"}}}}\n")).unwrap();
            path
        }).collect();
        let mut child = tokio::process::Command::new("sh")
            .args([
                "-c",
                "exec 3< \"$1\"; exec 4< \"$2\"; printf x; exec sleep 30",
                "probe",
            ])
            .args(&paths)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut ready = [0];
        child
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut ready)
            .await
            .unwrap();
        let result =
            discover_codex_roots(vec![("launch".into(), child.id().unwrap(), "/same".into())])
                .await;
        let candidate = result["launch"].clone().unwrap();
        assert!(matches!(
            candidate.into_binding(),
            Err(SourceError::Ambiguous)
        ));
        child.kill().await.unwrap();
        child.wait().await.unwrap();
    }

    #[tokio::test]
    async fn given_owned_roots_in_same_directory_should_not_borrow_each_others_rollouts() {
        use tokio::io::AsyncReadExt;
        let temp = tempfile::tempdir().unwrap();
        let mut children = Vec::new();
        let mut roots = Vec::new();
        for n in 0..2 {
            let path = temp.path().join(format!("rollout-{n}.jsonl"));
            std::fs::write(&path, format!("{{\"type\":\"session_meta\",\"payload\":{{\"source\":\"cli\",\"id\":\"root-{n}\",\"cwd\":\"/same\"}}}}\n")).unwrap();
            let mut child = tokio::process::Command::new("sh")
                .args(["-c", "exec 3< \"$1\"; printf x; exec sleep 30", "probe"])
                .arg(path)
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut ready = [0];
            child
                .stdout
                .take()
                .unwrap()
                .read_exact(&mut ready)
                .await
                .unwrap();
            roots.push((n.to_string(), child.id().unwrap(), "/same".to_owned()));
            children.push(child);
        }
        let results = discover_codex_roots(roots).await;
        assert_eq!(
            results["0"]
                .clone()
                .unwrap()
                .into_binding()
                .unwrap()
                .session_id,
            "root-0"
        );
        assert_eq!(
            results["1"]
                .clone()
                .unwrap()
                .into_binding()
                .unwrap()
                .session_id,
            "root-1"
        );
        for mut child in children {
            child.kill().await.unwrap();
            child.wait().await.unwrap();
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, SystemTime};

    fn header(id: &str, cwd: &str, source: &str) -> Value {
        json!({"type":"session_meta","payload":{"id":id,"cwd":cwd,"source":source}})
    }

    fn bound(
        result: &std::collections::HashMap<String, Option<CodexCandidate>>,
        id: &str,
    ) -> String {
        match result.get(id) {
            Some(Some(CodexCandidate::Bound(binding))) => binding.session_id.clone(),
            other => panic!("{id}: {other:?}"),
        }
    }

    #[test]
    fn given_two_concurrent_codex_agents_should_each_take_their_own_newest_rollout() {
        let t = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + s);
        let cwd = r"C:\Users\me\dev\project";
        let launches = vec![
            ("first".to_string(), t(1), cwd.to_string()),
            ("second".to_string(), t(10), cwd.to_string()),
            ("elsewhere".to_string(), t(20), r"C:\other".to_string()),
            ("idle".to_string(), t(50), cwd.to_string()),
        ];
        let rollout = |name: &str, at: u64, h: Value| (PathBuf::from(name), t(at), h);
        let rollouts = vec![
            // Created before every launch: nobody's.
            rollout("old.jsonl", 0, header("old", cwd, "cli")),
            rollout("a1.jsonl", 2, header("a1", cwd, "cli")),
            rollout("b1.jsonl", 12, header("b1", cwd, "cli")),
            // `elsewhere` launched since, but in another cwd: still `second`'s.
            rollout("b2.jsonl", 25, header("b2", cwd, "cli")),
            rollout("c1.jsonl", 22, header("c1", r"C:\other", "cli")),
            // Delegated (non-CLI) threads never bind.
            rollout("x.jsonl", 30, header("x", cwd, "exec")),
        ];
        let result = assign_codex_rollouts(&launches, &rollouts);
        assert_eq!(bound(&result, "first"), "a1");
        assert_eq!(bound(&result, "second"), "b2");
        assert_eq!(bound(&result, "elsewhere"), "c1");
        assert!(matches!(result.get("idle"), Some(None)));
    }

    #[test]
    fn given_launches_at_the_same_instant_should_report_ambiguity() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let launches = vec![
            ("a".to_string(), t, r"C:\p".to_string()),
            ("b".to_string(), t, r"C:\p".to_string()),
        ];
        let rollouts = vec![(PathBuf::from("r.jsonl"), t, header("r", r"C:\p", "cli"))];
        let result = assign_codex_rollouts(&launches, &rollouts);
        assert!(matches!(
            result.get("a"),
            Some(Some(CodexCandidate::Ambiguous))
        ));
        assert!(matches!(
            result.get("b"),
            Some(Some(CodexCandidate::Ambiguous))
        ));
    }

    #[test]
    fn given_dated_session_dirs_should_list_only_rollouts_created_since_launch() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().join("sessions");
        let today = chrono::Local::now();
        let dir = sessions
            .join(today.format("%Y").to_string())
            .join(today.format("%m").to_string())
            .join(today.format("%d").to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout-2026-11-25T10-00-00-abc.jsonl");
        std::fs::write(&rollout, "{}\n").unwrap();
        std::fs::write(dir.join("notes.jsonl"), "{}\n").unwrap();
        let hour = Duration::from_secs(3600);
        let found = recent_codex_rollouts(&sessions, SystemTime::now() - hour);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, rollout);
        assert!(recent_codex_rollouts(&sessions, SystemTime::now() + hour).is_empty());
    }

    #[test]
    fn given_windows_profile_should_resolve_native_history_roots() {
        let env = |extra: &[(&str, &str)]| {
            let mut env = vec![("USERPROFILE".to_string(), r"C:\Users\me".to_string())];
            env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            env
        };
        assert_eq!(
            native_root(Runtime::Claude, &env(&[])).unwrap(),
            PathBuf::from(r"C:\Users\me\.claude")
        );
        assert_eq!(
            native_root(Runtime::Codex, &env(&[])).unwrap(),
            PathBuf::from(r"C:\Users\me\.codex")
        );
        assert_eq!(
            native_root(Runtime::Codex, &env(&[("CODEX_HOME", r"D:\codex")])).unwrap(),
            PathBuf::from(r"D:\codex")
        );
        let opencode = native_root(Runtime::Opencode, &env(&[])).unwrap();
        assert_eq!(opencode.as_os_str(), r"C:\Users\me\.local\share\opencode");
    }

    #[test]
    fn given_windows_cwd_should_encode_claude_project_dir_like_claude_code() {
        // Claude Code 2.1.332 keeps `C:\Users\<user>\dev` sessions under
        // `%USERPROFILE%\.claude\projects\C--Users-<user>-dev` (seen on a real install).
        let env = vec![("USERPROFILE".to_string(), r"C:\Users\me".to_string())];
        let binding = resolve_exact(
            Runtime::Claude,
            "abc-123",
            r"C:\Users\me\dev\Pure Point",
            &env,
        )
        .unwrap();
        assert_eq!(
            binding.path.as_os_str(),
            r"C:\Users\me\.claude\projects\C--Users-me-dev-Pure-Point\abc-123.jsonl"
        );
    }
}

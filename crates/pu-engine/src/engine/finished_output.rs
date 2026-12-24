//! A finished terminal's output, kept so `pu read` still has it once the
//! session handle is reaped and after the daemon restarts. It can hold
//! secrets, as the terminal did: an owner-only file in the project's `.pu`,
//! removed with its agent (kill, worktree removal) and when the agent is
//! resumed, for the new process's output is read live.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pu_core::manifest;
use pu_core::types::{AgentEntry, AgentLocation};
use serde::{Deserialize, Serialize};

use super::Engine;
use crate::output_buffer::OutputBuffer;
use crate::pty_manager::AgentHandle;

/// The most text kept for one agent. Past it the start is left out, never
/// the end, where a command's result is.
const MOST: usize = 1024 * 1024;

/// Stands where the start of the output was left out.
const CUT: &str = "[earlier output isn't kept]";

/// How long output must have stopped for the command's last writes to be in.
const SETTLED: Duration = Duration::from_millis(150);
/// The longest the last writes are waited for.
const SETTLE_AT_MOST: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct FinishedOutput {
    pub pid: u32,
    pub started_at: chrono::DateTime<chrono::Utc>,
    /// The buffer generation the text was rendered at (as a live read's).
    pub generation: usize,
    pub text: String,
}

/// `text` within [`MOST`] bytes: its end, from a line start, under [`CUT`].
fn keep_end(text: String) -> String {
    if text.len() <= MOST {
        return text;
    }
    let budget = MOST - CUT.len() - 1;
    let mut start = text.len() - budget;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let start = text[start..].find('\n').map_or(start, |n| start + n + 1);
    format!("{CUT}\n{}", &text[start..])
}

/// Whether `pu read` shows the agent's terminal: a command, or an agent with
/// no transcript of its own to read.
pub(super) fn reads_as_terminal(agent_type: &str, has_command: bool) -> bool {
    has_command || !matches!(agent_type, "claude" | "codex" | "opencode" | "pi")
}

impl Engine {
    pub(super) fn finished_output_path(project_root: &Path, agent_id: &str) -> PathBuf {
        Self::finished_output_dir(project_root).join(format!("{agent_id}.json"))
    }

    pub(super) fn finished_output_dir(project_root: &Path) -> PathBuf {
        pu_core::paths::pu_dir(project_root).join("terminal-output")
    }

    /// Once `handle`'s process ends by itself, keep what its terminal shows
    /// for an agent `pu read` reads as a terminal. Not when the daemon
    /// stopped it on the way down: that agent resumes.
    pub(super) fn keep_output_when_finished(
        &self,
        project_root: &str,
        agent_id: &str,
        handle: &AgentHandle,
    ) {
        if !crate::read_source::valid_session_id(agent_id) {
            return;
        }
        let shutdown_killed = self.shutdown_killed.clone();
        let sessions = self.sessions.clone();
        let root = PathBuf::from(project_root);
        let agent_id = agent_id.to_owned();
        let (pid, started_at) = (handle.pid, handle.started_at);
        let buffer = handle.output_buffer.clone();
        let mut exit_rx = handle.exit_rx.clone();
        tokio::spawn(async move {
            while exit_rx.borrow_and_update().is_none() {
                if exit_rx.changed().await.is_err() {
                    break;
                }
            }
            if shutdown_killed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&pid)
            {
                return;
            }
            settle(&buffer).await;
            let (text, generation) = buffer.terminal_snapshot();
            let output = FinishedOutput {
                pid,
                started_at,
                generation,
                text: keep_end(text),
            };
            let path = Engine::finished_output_path(&root, &agent_id);
            let written = {
                let path = path.clone();
                tokio::task::spawn_blocking(move || write(&path, &output))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
            };
            if let Err(error) = written {
                tracing::warn!(%error, agent_id, "a finished terminal's output was not kept");
                return;
            }
            // Kept while this lifetime of the agent is the one its session or
            // the manifest holds. Checked after the write: a kill takes the
            // session, then the manifest entry, then removes this file, so
            // either the check or the kill finds it. The session covers a
            // command that ended before its agent was published.
            let in_session = sessions
                .lock()
                .await
                .get(&agent_id)
                .is_some_and(|h| h.pid == pid);
            if !in_session {
                tokio::task::spawn_blocking(move || {
                    if !in_manifest(&root, &agent_id, pid) {
                        let _ = std::fs::remove_file(&path);
                    }
                })
                .await
                .ok();
            }
        });
    }

    /// The output kept for `agent_id`, if any.
    pub(super) async fn finished_output(
        project_root: &str,
        agent_id: &str,
    ) -> Option<FinishedOutput> {
        if !crate::read_source::valid_session_id(agent_id) {
            return None;
        }
        let path = Self::finished_output_path(Path::new(project_root), agent_id);
        tokio::task::spawn_blocking(move || {
            let file = pu_core::private_fs::open_private_no_follow(&path).ok()?;
            let mut bytes = Vec::new();
            // JSON escapes take at most six bytes a character.
            file.take(6 * MOST as u64 + 4096)
                .read_to_end(&mut bytes)
                .ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .await
        .ok()
        .flatten()
    }

    /// Forget the output kept for each of `agent_ids`.
    pub(super) fn remove_finished_output(project_root: &Path, agent_ids: &[String]) {
        for id in agent_ids {
            if crate::read_source::valid_session_id(id) {
                let _ = std::fs::remove_file(Self::finished_output_path(project_root, id));
            }
        }
    }
}

/// Wait until the terminal has had its last writes: output stopped for
/// [`SETTLED`], or [`SETTLE_AT_MOST`].
async fn settle(buffer: &Arc<OutputBuffer>) {
    let deadline = tokio::time::Instant::now() + SETTLE_AT_MOST;
    while buffer.quiet_for() < SETTLED && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Write `output` at `path`, owner-only.
fn write(path: &Path, output: &FinishedOutput) -> std::io::Result<()> {
    let dir = path.parent().expect("a file in a folder");
    pu_core::private_fs::create_private_dir(dir)?;
    keep_out_of_git(dir)?;
    let bytes = serde_json::to_vec(output).map_err(std::io::Error::other)?;
    pu_core::private_fs::write_private_file(path, &bytes)
}

/// It may hold secrets: Git ignores the folder, whatever the project ignores.
fn keep_out_of_git(dir: &Path) -> std::io::Result<()> {
    let ignore = dir.join(".gitignore");
    if std::fs::read(&ignore).is_ok_and(|content| content == b"*\n") {
        return Ok(());
    }
    pu_core::private_fs::write_file(&ignore, b"*\n")
}

/// Whether the manifest holds `agent_id`'s lifetime with `pid`, as an agent
/// `pu read` reads as a terminal.
fn in_manifest(root: &Path, agent_id: &str, pid: u32) -> bool {
    let this_lifetime = |agent: &AgentEntry| {
        agent.pid == Some(pid) && reads_as_terminal(&agent.agent_type, agent.command.is_some())
    };
    manifest::read_manifest(root).is_ok_and(|m| match m.find_agent(agent_id) {
        Some(AgentLocation::Root(agent)) | Some(AgentLocation::Worktree { agent, .. }) => {
            this_lifetime(agent)
        }
        None => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_output_past_the_limit_should_keep_its_end_from_a_line_start() {
        let line = "é a line of output that goes on\n";
        let mut text = line.repeat(MOST / line.len() + 100);
        text.push_str("the result: 0");
        let kept = keep_end(text);
        assert!(kept.len() <= MOST, "{}", kept.len());
        assert!(kept.starts_with(&format!("{CUT}\n{line}")));
        assert!(kept.ends_with("the result: 0"));
    }

    #[test]
    fn given_kept_output_should_stay_out_of_git() {
        let project = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut git = crate::test_isolation::git();
            let output = git.args(args).current_dir(project.path()).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "-q"]);
        let output = FinishedOutput {
            pid: 1,
            started_at: chrono::Utc::now(),
            generation: 0,
            text: "secret".into(),
        };
        let path = Engine::finished_output_path(project.path(), "ag-1");
        write(&path, &output).unwrap();
        assert!(path.exists());
        git(&["add", "--all"]);
        assert_eq!(git(&["ls-files"]), "");
    }

    #[test]
    fn given_output_within_the_limit_should_keep_all_of_it() {
        assert_eq!(keep_end("short\noutput".into()), "short\noutput");
    }
}

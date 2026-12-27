//! PurePoint's own tools for every agent (MCP-2, MCP-15): the daemon tells the
//! agent to start `pu mcp`, beside whatever servers the person added
//! themselves. A chat is told over its protocol; [`terminal`] has the rest.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::config::CREDENTIAL_ENV;
use pu_core::conversation::{DriverKind, HostMcpServer, McpServers, version_parts};
use pu_core::protocol::Credential;

mod terminal;

pub(crate) use terminal::{InTerminal, Terminal};

/// The longest `agent_wait` waits, and time to answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(60 * 60 + 60);
/// What agents see its tools under.
pub(crate) const SERVER: &str = "purepoint";
/// The first pi with MCP servers of its own.
const PI_WITH_SERVERS: [u64; 2] = [0, 99];

/// Where an organization sets which MCP servers Claude Code has. It then takes
/// no others, and refuses to start when it is given one.
const CLAUDE_MANAGED: &str = if cfg!(target_os = "macos") {
    "/Library/Application Support/ClaudeCode/managed-mcp.json"
} else if cfg!(windows) {
    r"C:\Program Files\ClaudeCode\managed-mcp.json"
} else {
    "/etc/claude-code/managed-mcp.json"
};

/// What it takes to give an agent this daemon's tools.
#[derive(Debug, Clone)]
pub struct AgentTools {
    /// The `pu` that belongs to this daemon: never another one on the path,
    /// which may be of another version.
    program: PathBuf,
    socket: PathBuf,
    /// Holds the files that tell an agent of the server, each as long as its
    /// process runs.
    dir: PathBuf,
    /// [`CLAUDE_MANAGED`].
    claude_managed: PathBuf,
    /// [`terminal::GEMINI_DEFAULTS`].
    gemini_defaults: PathBuf,
}

/// The servers for one agent process.
#[derive(Debug, Default)]
pub(crate) struct Given {
    pub servers: McpServers,
    /// Keep it for as long as the process runs.
    pub file: Option<ServersFile>,
}

/// Deleted when dropped.
#[derive(Debug)]
pub(crate) struct ServersFile(PathBuf);

impl Drop for ServersFile {
    fn drop(&mut self) {
        if let Err(error) = pu_core::fs_retry::remove_file(&self.0) {
            tracing::warn!(file = %self.0.display(), %error, "could not remove an agent's tools file");
        }
    }
}

impl AgentTools {
    /// For the daemon on `socket`, which is the only one: what an earlier
    /// daemon there left behind is removed.
    pub fn new(socket: &Path, program: PathBuf) -> Self {
        let dir = crate::engine_state::state_dir_for_socket(socket).join("chat-tools");
        if let Err(error) = std::fs::remove_dir_all(&dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(dir = %dir.display(), %error, "could not remove old agent tools files");
        }
        Self {
            program,
            socket: socket.to_owned(),
            dir,
            claude_managed: CLAUDE_MANAGED.into(),
            gemini_defaults: terminal::GEMINI_DEFAULTS.into(),
        }
    }

    /// Whether the person has the tools on (the default). An unreadable
    /// settings file leaves them on, matching a missing one.
    fn enabled() -> bool {
        pu_core::config::load_global_agent_settings().map_or(true, |settings| settings.agent_tools)
    }

    /// The servers for a process about to start, working in `project` unless
    /// a call names another (none when empty), or `None` when the person
    /// has turned them off. An error says why this chat goes without. With
    /// `credential` the server proves whose it is.
    pub(crate) async fn give(
        &self,
        kind: DriverKind,
        version: Option<&str>,
        agent_id: &str,
        project: &str,
        credential: Option<Credential>,
    ) -> Result<Option<Given>, String> {
        self.takes_servers(kind, version)?;
        let (tools, agent_id, project) = (self.clone(), agent_id.to_owned(), project.to_owned());
        tokio::task::spawn_blocking(move || {
            Self::enabled()
                .then(|| tools.prepare(kind, &agent_id, &project, credential.as_ref()))
                .transpose()
        })
        .await
        .map_err(|error| error.to_string())?
    }

    /// Why an agent of `kind` can't be given a server, if it can't.
    fn takes_servers(&self, kind: DriverKind, version: Option<&str>) -> Result<(), String> {
        if kind == DriverKind::Pi
            && version
                .and_then(version_parts)
                .is_some_and(|version| version.as_slice() < &PI_WITH_SERVERS[..])
        {
            return Err("this version of pi takes no MCP servers; update pi".into());
        }
        if kind == DriverKind::Claude && self.claude_managed.exists() {
            return Err(format!(
                "your organization sets which MCP servers Claude Code has ({})",
                self.claude_managed.display()
            ));
        }
        Ok(())
    }

    fn prepare(
        &self,
        kind: DriverKind,
        agent_id: &str,
        project: &str,
        credential: Option<&Credential>,
    ) -> Result<Given, String> {
        let mut server = self.server(agent_id, project)?;
        if let Some(credential) = credential {
            let secret = (CREDENTIAL_ENV.into(), credential.expose().into());
            server.env.push(secret);
        }
        let servers = McpServers::new(vec![server]).map_err(|error| error.to_string())?;
        let Some(file) = kind.mcp_servers_file(&servers) else {
            return Ok(Given {
                servers,
                file: None,
            });
        };
        let (file, name) = self.write(file.extension, &file.contents)?;
        Ok(Given {
            servers: servers.written_to(name),
            file: Some(file),
        })
    }

    /// `pu mcp` for one agent.
    fn server(&self, agent_id: &str, project: &str) -> Result<HostMcpServer, String> {
        if !self.program.is_file() {
            return Err(format!("{} is missing", self.program.display()));
        }
        Ok(HostMcpServer {
            name: SERVER.into(),
            command: text(&self.program)?,
            args: vec![
                "--socket".into(),
                text(&self.socket)?,
                "mcp".into(),
                "--for-agent".into(),
            ],
            env: vec![
                ("PU_AGENT_ID".into(), agent_id.into()),
                ("PU_PROJECT_ROOT".into(), project.into()),
            ],
            start_timeout: None,
            call_timeout: Some(CALL_TIMEOUT),
        })
    }

    /// A file only this user can read, and its path as text.
    fn write(&self, extension: &str, contents: &str) -> Result<(ServersFile, String), String> {
        let failed =
            |error: std::io::Error| format!("could not write {}: {error}", self.dir.display());
        let path = self
            .dir
            .join(format!("{}.{extension}", pu_core::id::session_id()));
        let name = text(&path)?;
        pu_core::private_fs::create_private_dir(&self.dir).map_err(failed)?;
        pu_core::private_fs::write_private_file(&path, contents.as_bytes()).map_err(failed)?;
        Ok((ServersFile(path), name))
    }
}

fn text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not Unicode", path.display()))
}

/// The `pu` beside the running daemon.
pub fn own_cli() -> std::io::Result<PathBuf> {
    let name = format!("pu{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools(dir: &Path) -> AgentTools {
        // Their settings say whether agents have the tools.
        crate::test_isolation::isolate_user_dirs();
        let program = dir.join("pu");
        std::fs::write(&program, "").unwrap();
        AgentTools::new(&dir.join("daemon.sock"), program)
    }

    fn files(tools: &AgentTools) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&tools.dir).into_iter().flatten();
        entries.map(|entry| entry.unwrap().path()).collect()
    }

    #[tokio::test]
    async fn given_an_agent_that_reads_a_file_should_keep_it_private_and_only_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let tools = tools(dir.path());
        for (kind, version, extension) in [
            (DriverKind::Claude, "2.1.358", "json"),
            (DriverKind::Pi, "1.1.0", "ts"),
        ] {
            let give = || tools.give(kind, Some(version), "ag-1", "/work", None);
            let (first, second) = (
                give().await.unwrap().unwrap(),
                give().await.unwrap().unwrap(),
            );
            let files_now = files(&tools);
            assert_eq!(
                files_now.len(),
                2,
                "each process has its own: {files_now:?}"
            );
            for file in &files_now {
                assert_eq!(file.extension().unwrap(), extension);
                pu_core::private_fs::check_private(file).unwrap();
                let contents = std::fs::read_to_string(file).unwrap();
                assert!(contents.contains("ag-1") && contents.contains("--for-agent"));
            }
            drop(first);
            assert_eq!(files(&tools).len(), 1);
            drop(second);
            assert!(files(&tools).is_empty());
        }
    }

    #[tokio::test]
    async fn given_a_daemon_that_was_killed_should_leave_no_files_to_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let first = tools(dir.path());
        let given = first
            .give(DriverKind::Claude, None, "ag-1", "/work", None)
            .await;
        std::mem::forget(given);
        assert_eq!(files(&first).len(), 1);
        assert!(files(&tools(dir.path())).is_empty());
    }

    #[tokio::test]
    async fn given_what_cannot_work_should_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = tools(dir.path());
        let old = tools.give(DriverKind::Pi, Some("0.98.2"), "ag-1", "/work", None);
        assert!(old.await.unwrap_err().contains("update pi"));
        // Claude Code would refuse to start.
        tools.claude_managed = dir.path().join("managed-mcp.json");
        std::fs::write(&tools.claude_managed, "{}").unwrap();
        let managed = tools.give(DriverKind::Claude, None, "ag-1", "/work", None);
        assert!(managed.await.unwrap_err().contains("your organization"));
        let other = tools.give(DriverKind::Codex, None, "ag-1", "/work", None);
        assert!(other.await.unwrap().is_some());
        std::fs::remove_file(&tools.claude_managed).unwrap();
        tools.program = dir.path().join("gone");
        let missing = tools.give(DriverKind::Codex, None, "ag-1", "/work", None);
        assert!(missing.await.unwrap_err().contains("gone is missing"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_no_tools_should_open_the_chat_and_say_so_once() {
        use crate::chat::{ChatSession, FAKE_ACP_TURNS, fake_launch};
        use pu_core::conversation::{ItemBody, TurnStatus};

        let dir = tempfile::tempdir().unwrap();
        let mut launch = fake_launch(dir.path(), FAKE_ACP_TURNS);
        let mut tools = tools(dir.path());
        tools.program = dir.path().join("gone");
        launch.tools = Some(tools);
        let project = dir.path().display().to_string();
        let on_change = std::sync::Arc::new(|| {});
        let chat = ChatSession::new("ag-1", &project, launch, None, None, on_change);
        let turn_ended = async || {
            loop {
                let snapshot = chat.snapshot().await;
                if snapshot
                    .turn
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        for _ in 0..2 {
            chat.send("hi").await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), turn_ended())
                .await
                .unwrap();
            chat.stop().await;
        }
        let items = chat.snapshot().await.items;
        let notices: Vec<_> = items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::Notice { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].starts_with("This chat has no PurePoint tools:"));
    }
}

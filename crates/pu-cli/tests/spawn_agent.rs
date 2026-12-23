//! Which agent `pu spawn` starts: `--agent`, else the one its template or prompt file names, else
//! the project's `defaultAgent`.

// Talks to the daemon over its Unix socket.
#![cfg(unix)]

use pu_core::canon::CanonicalPath;
use pu_engine::test_isolation;
use std::path::{Path, PathBuf};

struct Project {
    _tmp: tempfile::TempDir,
    socket: PathBuf,
    root: PathBuf,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Project {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Project {
    /// A project whose config names `default_agent`, on a daemon of its own.
    async fn new(default_agent: &str) -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let socket = tmp.path().join("test.sock");
        let registry = pu_core::paths::project_registry_path(&socket);
        let engine = pu_engine::engine::Engine::with_project_registry(registry).unwrap();
        let server = pu_engine::ipc_server::IpcServer::bind(&socket, engine).unwrap();
        let server = tokio::spawn(async move { server.run().await.unwrap() });
        let root = tmp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonical().unwrap().to_path_buf();
        let project = Self {
            _tmp: tmp,
            socket,
            root,
            server,
        };
        project.pu(&["init", "--json"]).await.unwrap();
        std::fs::create_dir_all(project.root.join(".pu/templates")).unwrap();
        project.write(
            ".pu/config.yaml",
            &format!("defaultAgent: {default_agent}\n"),
        );
        project
    }

    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.root.join(path), content).unwrap();
    }

    /// `pu <args>` in the project: its JSON, or what it failed with.
    async fn pu(&self, args: &[&str]) -> Result<serde_json::Value, String> {
        let output = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            test_isolation::home(),
        ))
        .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
        .arg("--socket")
        .arg(&self.socket)
        .args(args)
        .current_dir::<&Path>(&self.root)
        .output()
        .await
        .unwrap();
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    }

    /// The type of the agent `pu spawn --root <args>` starts.
    async fn spawn(&self, args: &[&str]) -> Result<String, String> {
        let spawned = self
            .pu(&[&["spawn", "--root", "--json"], args].concat())
            .await?;
        let id = spawned["agent_id"].as_str().unwrap();
        let shown = self.pu(&["status", "--agent", id, "--json"]).await.unwrap();
        self.pu(&["kill", "--agent", id, "--json"]).await.unwrap();
        Ok(shown["agent_type"].as_str().unwrap().to_owned())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_no_agent_should_start_the_projects_default() {
    let project = Project::new("terminal").await;
    project.write("plain.md", "echo hello\n");
    project.write("titled.md", "---\nname: titled\n---\necho hello\n");
    project.write(".pu/templates/plain.md", "echo {{WORD}}\n");
    for args in [
        &["echo hello"][..],
        &["--file", "plain.md"],
        &["--file", "titled.md"],
        &["--template", "plain", "--var", "WORD=hello"],
        &["--command", "sleep 5"],
        &[],
    ] {
        assert_eq!(
            project.spawn(args).await.as_deref(),
            Ok("terminal"),
            "{args:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_named_agent_should_start_it_whatever_the_default() {
    // A default that cannot start: reaching for it fails.
    let project = Project::new("missing").await;
    let named = "---\nagent: terminal\n---\necho hello\n";
    project.write("named.md", named);
    project.write("windows.md", &named.replace('\n', "\r\n"));
    project.write("other.md", "---\nagent: also-missing\n---\necho hello\n");
    project.write(".pu/templates/named.md", named);
    for args in [
        &["--agent", "terminal", "echo hello"][..],
        &["--agent", "terminal", "--file", "other.md"],
        &["--file", "named.md"],
        &["--file", "windows.md"],
        &["--template", "named"],
    ] {
        assert_eq!(
            project.spawn(args).await.as_deref(),
            Ok("terminal"),
            "{args:?}"
        );
    }
    // An agent nobody has is named, and so is the setting it came from.
    let refused = project.spawn(&["echo hello"]).await.unwrap_err();
    assert!(refused.contains("'missing' (defaultAgent"), "{refused}");
    let refused = project.spawn(&["--file", "other.md"]).await.unwrap_err();
    assert!(
        refused.contains("unknown agent type: also-missing"),
        "{refused}"
    );
}

use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use crate::engine::Engine;

/// Shared test helper: initialise a project and spawn a root agent.
/// Returns (engine, agent_id, _tmp).
pub(crate) async fn init_and_spawn() -> (Engine, String, TempDir) {
    init_and_spawn_command(None).await
}

/// Use a controlled PTY command when a test requires deterministic output.
pub(crate) async fn init_and_spawn_command(command: Option<&str>) -> (Engine, String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let project_root = tmp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    let pr = project_root.to_string_lossy().to_string();

    let engine = Engine::new();

    // Init
    engine
        .handle_request(Request::Init {
            project_root: pr.clone(),
        })
        .await;

    // Spawn with --root so no git worktree needed
    let resp = engine
        .handle_request(Request::Spawn {
            prefer_chat: Default::default(),
            mode: None,
            project_root: pr,
            prompt: String::new(),
            agent: "terminal".into(),
            name: None,
            base: None,
            root: true,
            worktree: None,
            command: command.map(str::to_owned),
            no_auto: false,
            extra_args: vec![],
            plan_mode: false,
            no_trigger: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
        })
        .await;

    let agent_id = match resp {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("expected SpawnResult, got {other:?}"),
    };

    (engine, agent_id, tmp)
}

/// A PTY program that prints nothing of its own and echoes what it is sent:
/// `cat` on Unix; `findstr` on Windows, where the console's line editing
/// echoes typed input (ConPTY has no `cat`).
#[cfg(unix)]
pub(crate) const ECHO_COMMAND: &str = "/bin/cat";
#[cfg(windows)]
pub(crate) const ECHO_COMMAND: &str = "findstr.exe x*";

/// Type `marker` and Enter into an [`ECHO_COMMAND`] session and wait until
/// the session is quiet again, so the caller's next step (an attach replay or
/// a baseline) sees no late output from it as a stray Output frame.
///
/// On a tty the marker shows up twice: the terminal echoes the typed line,
/// then `cat` prints its own copy. `findstr` prints nothing until its input
/// ends, so a ConPTY shows only the console's echo, and conhost then still
/// writes a window title and a cursor show. Each platform's copies are awaited,
/// then a quiet spell covers whatever the terminal draws after them.
pub(crate) async fn wait_for_echo(engine: &Engine, agent_id: &str, marker: &[u8]) {
    const COPIES: usize = if cfg!(windows) { 1 } else { 2 };
    const QUIET: std::time::Duration = std::time::Duration::from_millis(250);
    let mut line = marker.to_vec();
    // The console's line editing ends a line on Enter (`\r`); a tty on `\n`.
    line.push(if cfg!(windows) { b'\r' } else { b'\n' });
    assert!(matches!(
        engine
            .handle_request(Request::Input {
                agent_id: agent_id.into(),
                data: line,
                submit: false,
                cancel_on_disconnect: false,
            })
            .await,
        Response::Ok
    ));
    let buffer = engine.get_attach_handles(agent_id).await.unwrap().0;
    let copies = |data: &[u8]| data.windows(marker.len()).filter(|w| *w == marker).count();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while copies(&buffer.read_from(0).0) < COPIES {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut seen = buffer.read_from(0).0.len();
        let mut quiet_since = tokio::time::Instant::now();
        while quiet_since.elapsed() < QUIET {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let now = buffer.read_from(0).0.len();
            if now != seen {
                seen = now;
                quiet_since = tokio::time::Instant::now();
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "echo session never echoed its marker {COPIES} time(s) and went quiet: {:?}",
            String::from_utf8_lossy(&buffer.read_from(0).0)
        )
    });
}

/// A Git project whose `claude` is the fake Claude TUI
/// (`tests/fixtures/fake_tui.py`), drawing its input box `ready_delay_ms`
/// after launch. Each agent's submitted prompts are appended, one JSON
/// string per line, to `<perf dir>/<agent id>.submits`; see [`fake_submits`].
#[cfg(unix)]
pub(crate) async fn fake_claude_project(ready_delay_ms: u64) -> (Engine, String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(tmp.path())
        .unwrap()
        .join("project");
    std::fs::create_dir_all(&root).unwrap();
    for args in [
        &["init", "-q"][..],
        &["commit", "-q", "--allow-empty", "-m", "start"],
    ] {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    let pr = root.to_string_lossy().into_owned();
    let engine = Engine::new();
    engine
        .handle_request(Request::Init {
            project_root: pr.clone(),
        })
        .await;
    let submits = fake_submits_dir(&pr);
    std::fs::create_dir_all(&submits).unwrap();
    let python = which::which("python3").unwrap();
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  claude:\n    name: claude\n    command: {} {} --perf-dir {} --ready-delay-ms {ready_delay_ms}\n    mode: terminal\n",
            python.display(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_tui.py"),
            submits.display(),
        ),
    )
    .unwrap();
    (engine, pr, tmp)
}

#[cfg(unix)]
fn fake_submits_dir(project_root: &str) -> std::path::PathBuf {
    std::path::Path::new(project_root).join(".pu/fake-submits")
}

/// The prompts a [`fake_claude_project`] agent has submitted, in order.
#[cfg(unix)]
pub(crate) fn fake_submits(project_root: &str, agent_id: &str) -> Vec<String> {
    std::fs::read_to_string(fake_submits_dir(project_root).join(format!("{agent_id}.submits")))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

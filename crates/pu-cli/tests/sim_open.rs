//! What `pu sim open` asks for, and in which order, and what `pu sim install` says, against
//! a scripted daemon.
#![cfg(unix)]

use std::sync::{Arc, Mutex};

use pu_engine::test_isolation;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// What a run of `pu sim <args>` sent, one word for each request, and its result.
struct Run {
    asked: Vec<String>,
    ok: bool,
    stdout: String,
    stderr: String,
}

fn reply(request: &Value, shown: &Value) -> Value {
    let sim = |power: &str| {
        json!({"type": "sim", "sim": {
            "sim_id": "ios:1", "name": "PurePoint iPhone", "platform": "ios",
            "os_version": "iOS 26.3", "power": power, "driver": "agent", "viewers": 0,
            "made_by_purepoint": true,
        }})
    };
    if matches!(request["op"]["action"].as_str(), Some("install" | "apps")) {
        return shown.clone();
    }
    match (request["type"].as_str(), request["op"]["wait"].as_bool()) {
        (Some("health"), _) => json!({
            "type": "health_report", "pid": 1, "uptime_seconds": 1,
            "protocol_version": pu_core::protocol::PROTOCOL_VERSION,
            "projects": [], "agent_count": 0,
        }),
        (Some("sim"), Some(false)) => sim("booting"),
        (Some("sim"), _) => sim("on"),
        (Some("workspace"), _) => shown.clone(),
        _ => json!({"type": "ok"}),
    }
}

async fn open(args: &[&str], agent: Option<&str>, shown: Value) -> Run {
    sim(&[&["open"], args].concat(), agent, shown).await
}

/// `shown` is what the daemon answers to the one request that is not about opening.
async fn sim(args: &[&str], agent: Option<&str>, shown: Value) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("d.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let record = asked.clone();
    let daemon = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            let _ = BufReader::new(read).read_line(&mut line).await;
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let word = match request["type"].as_str() {
                Some("sim") => Some(format!(
                    "open {} wait={}",
                    request["op"]["sim"].as_str().unwrap_or("-"),
                    request["op"]["wait"].as_bool().unwrap_or(true)
                )),
                Some("workspace") => Some(format!(
                    "{} {} for {}",
                    request["command"]["action"].as_str().unwrap(),
                    request["command"]["sim_id"].as_str().unwrap(),
                    request["caller"].as_str().unwrap_or("-")
                )),
                _ => None,
            };
            record.lock().unwrap().extend(word);
            let line = format!("{}\n", reply(&request, &shown));
            let _ = write.write_all(line.as_bytes()).await;
        }
    });
    let mut command = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu"),
        test_isolation::home(),
    ));
    command
        .env_remove("PU_AGENT_ID")
        .arg("--socket")
        .arg(&socket)
        .arg("--project")
        .arg(dir.path())
        .arg("sim")
        .args(args)
        .kill_on_drop(true);
    if let Some(agent) = agent {
        command.env("PU_AGENT_ID", agent);
    }
    let output = command.output().await.unwrap();
    daemon.abort();
    let asked = asked.lock().unwrap().clone();
    Run {
        asked,
        ok: output.status.success(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn answer(outcome: &str, message: &str) -> Value {
    json!({"type": "workspace_result", "answer": {"outcome": outcome, "message": message}})
}

const SHOWN: [&str; 3] = [
    "open - wait=false",
    "show_sim ios:1 for ag-1",
    "open ios:1 wait=true",
];

#[tokio::test]
async fn given_an_agent_opens_one_should_show_it_while_it_starts_then_wait() {
    let run = open(&[], Some("ag-1"), answer("applied", "Shown.")).await;
    assert_eq!(run.asked, SHOWN, "{}", run.stderr);
    assert!(run.ok);
    assert!(run.stdout.contains("ios:1"), "{}", run.stdout);
    assert!(!run.stderr.contains("Not shown"), "{}", run.stderr);
}

#[tokio::test]
async fn given_nothing_shows_it_should_open_all_the_same_with_a_note() {
    let no_app = json!({"type": "error", "code": "NO_APP", "message": "No PurePoint app"});
    let declined = answer("refused", "No room for a pane.");
    for (shown, why) in [(no_app, "No PurePoint app"), (declined, "No room")] {
        let run = open(&["--json"], Some("ag-1"), shown).await;
        assert_eq!(run.asked, SHOWN);
        assert!(run.ok, "{}", run.stderr);
        assert!(run.stderr.contains("Not shown in your workspace"));
        assert!(run.stderr.contains(why), "{}", run.stderr);
        // The note stays out of what a script reads.
        let sim: Value = serde_json::from_str(&run.stdout).unwrap();
        assert!(sim.to_string().contains("ios:1"));
    }
}

#[tokio::test]
async fn given_an_install_should_name_the_app_or_say_it_cannot() {
    let apps = |apps: Value| json!({"type": "sim_apps", "sim_id": "ios:1", "apps": apps});
    let named = apps(json!([{"app_id": "com.x", "name": "X"}]));
    let install = ["install", "/b/App.app"];
    let run = sim(&install, None, named).await;
    assert_eq!((run.ok, run.stdout.as_str()), (true, "com.x  X\n"));
    let run = sim(&install, None, apps(json!([]))).await;
    assert!(
        run.ok && run.stdout.starts_with("Installed. "),
        "{}",
        run.stdout
    );
    // A script still gets the answer itself, and no apps at all is no install.
    let run = sim(&["install", "/b/App.app", "--json"], None, apps(json!([]))).await;
    let answer: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(answer["apps"], json!([]));
    let run = sim(&["apps"], None, apps(json!([]))).await;
    assert_eq!((run.ok, run.stdout.as_str()), (true, ""));
}

#[tokio::test]
async fn given_no_show_or_no_agent_should_only_open() {
    for (args, agent) in [(&["--no-show"][..], Some("ag-1")), (&[][..], None)] {
        let run = open(args, agent, answer("applied", "Shown.")).await;
        assert_eq!(run.asked, ["open - wait=true"], "{}", run.stderr);
        assert!(run.ok);
    }
}

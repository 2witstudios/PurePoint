//! The move of the tools' keys out of `secrets.json` (HAND-5.9), by the real
//! `pu-engine` that is killed after each of its steps. It happens once on each
//! computer and by itself, so nothing may be lost, whenever it ends.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pu_core::protocol::own_tools::digest;
use pu_core::protocol::{OwnToolInfo, Request, Response};
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// In the order that they come in.
const STEPS: [&str; 6] = [
    "noting",
    "writing one",
    "writing",
    "reading back",
    "naming",
    "forgetting",
];
/// Four secrets and a sign-in.
const VALUES: usize = 5;

struct World {
    home: TempDir,
    /// Where the keys go: `PU_TEST_KEYS`.
    keys: &'static str,
}

impl World {
    /// With what 0.21 kept.
    fn new(keys: &'static str) -> Self {
        let world = Self {
            home: TempDir::new().unwrap(),
            keys,
        };
        let tool = |name: &str| {
            // Says what it was given, and ends.
            let script = r#"printf '%s\n%s\n' "$ONE" "$TWO" > "$0""#;
            json!({"tool": {"name": name, "runs": {
                "kind": "server", "command": "/bin/sh",
                "args": ["-c", script, world.given(name)], "env": ["ONE", "TWO"],
            }}, "added_at": 1})
        };
        let url = "http://127.0.0.1:9/mcp";
        let web = json!({"tool": {"name": "web", "runs": {"kind": "web", "url": url}},
            "added_at": 1});
        let hidden = json!({
            "first": {"values": world.values("first")},
            "second": {"values": world.values("second")},
            "web": {"sign_in": {"id": "si-1", "place": digest(url), "credentials": {
                "client_id": "made-up",
                "token_response": {"access_token": "made-up-access", "token_type": "bearer",
                    "refresh_token": "made-up-refresh"},
            }}},
        });
        let dir = world.state("");
        std::fs::create_dir_all(&dir).unwrap();
        let tools = json!([tool("first"), tool("second"), web]);
        std::fs::write(world.state("tools.json"), tools.to_string()).unwrap();
        std::fs::write(world.state("secrets.json"), hidden.to_string()).unwrap();
        if keys == "keychain" {
            let of = Path::new(&std::env::var_os("HOME").unwrap()).join("Library/Keychains");
            let library = world.home.path().join("Library");
            std::fs::create_dir_all(&library).unwrap();
            std::os::unix::fs::symlink(of, library.join("Keychains")).unwrap();
        }
        world
    }

    fn values(&self, name: &str) -> BTreeMap<&'static str, String> {
        ["ONE", "TWO"]
            .map(|it| (it, format!("made-up-{name}-{it}")))
            .into()
    }

    /// Where a tool says what it was given.
    fn given(&self, name: &str) -> PathBuf {
        self.home.path().join(format!("given-{name}"))
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join("d.sock")
    }

    fn state(&self, file: &str) -> PathBuf {
        let state = pu_engine::engine_state::state_dir_for_socket(&self.socket());
        state.join("own-tools").join(file)
    }

    fn read(&self, file: &str) -> Value {
        match std::fs::read(self.state(file)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(_) => json!({}),
        }
    }

    /// Whether `left.json` has nothing to let go. An ID that a tool uses may
    /// stand in it: it was noted before it was written, and the daemon passes
    /// it over.
    fn has_nothing_left(&self) -> bool {
        let used = self.read("tools.json").to_string();
        let left = self.read("left.json");
        let ids = left.as_object().into_iter().flat_map(|it| it.values());
        let mut ids = ids.flat_map(|it| it.as_array().into_iter().flatten());
        ids.all(|id| used.contains(id.as_str().unwrap()))
    }

    fn engine(&self, dies_after: Option<&str>) -> Child {
        let program = env!("CARGO_BIN_EXE_pu-engine");
        let mut command = Command::from(test_isolation::program(program, self.home.path()));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .env("PU_TEST_KEYS", self.keys)
            .envs(dies_after.map(|it| ("PU_TEST_DIES_AFTER", it)))
            .arg("--socket")
            .arg(self.socket())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command.spawn().unwrap()
    }

    async fn ask(&self, request: &Request) -> Option<Response> {
        let endpoint = Endpoint::for_socket(&self.socket()).unwrap();
        let stream = pu_transport::connect(&endpoint).await.ok()?;
        let (reader, mut writer) = stream.into_split();
        let line = serde_json::to_string(request).unwrap() + "\n";
        writer.write_all(line.as_bytes()).await.ok()?;
        let mut reply = String::new();
        BufReader::new(reader).read_line(&mut reply).await.ok()?;
        serde_json::from_str(&reply).ok()
    }

    async fn tools(&self) -> Option<Vec<OwnToolInfo>> {
        match self.ask(&Request::OwnToolList { after: None }).await? {
            Response::OwnTools { tools, .. } => Some(tools),
            _ => None,
        }
    }

    /// The IDs that `tools.json` names, with no value beside them.
    fn named(&self) -> Vec<String> {
        let tools = self.read("tools.json");
        assert!(!tools.to_string().contains("made-up-"), "{tools}");
        let mut named = Vec::new();
        for tool in tools.as_array().unwrap() {
            for held in tool["keys"]
                .as_object()
                .into_iter()
                .flat_map(|it| it.values())
            {
                let values = held["values"].as_object().into_iter();
                named.extend(values.flat_map(|it| it.values().cloned()));
                named.extend(held["sign_in"].get("kept_as").cloned());
            }
        }
        let mut named: Vec<_> = named.iter().map(|it| it.as_str().unwrap().into()).collect();
        named.sort();
        named
    }

    /// The IDs that the store has, of all that anybody ever noted here.
    fn stored(&self) -> Vec<String> {
        if self.keys == "file" {
            let all = self.read("keys.json");
            return all.as_object().unwrap().keys().cloned().collect();
        }
        // Without their values.
        let mut dump = std::process::Command::new("security");
        let dump = dump.arg("dump-keychain").output().unwrap();
        let dump = String::from_utf8_lossy(&dump.stdout).into_owned();
        let of_ours = |entry: &&str| entry.contains(r#""svce"<blob>="PurePoint""#);
        let id = |entry: &str| {
            let (_, id) = entry.split_once(r#""acct"<blob>=""#)?;
            Some(id.split_once('"')?.0.to_owned())
        };
        let mut ids: Vec<_> = dump
            .split("keychain: ")
            .filter(of_ours)
            .filter_map(id)
            .collect();
        ids.sort();
        ids
    }
}

async fn killed_after_each_step(keys: &'static str) {
    for step in STEPS {
        let world = World::new(keys);
        let before = world.stored();
        let mut engine = world.engine(Some(step));
        let ended = tokio::time::timeout(Duration::from_secs(30), engine.wait()).await;
        let ended = ended.unwrap_or_else(|_| panic!("it goes on after {step}"));
        assert_eq!(ended.unwrap().signal(), Some(9), "after {step}");
        let is_there = world.state("secrets.json").exists();
        assert_eq!(is_there, step != "forgetting", "after {step}");

        let mut engine = world.engine(None);
        let done = async {
            loop {
                let is_done = !world.state("secrets.json").exists()
                    && world.has_nothing_left()
                    && world.tools().await.is_some();
                if is_done {
                    return;
                }
                assert!(engine.try_wait().unwrap().is_none(), "it ended");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(50), done).await;
        done.unwrap_or_else(|_| panic!("it isn't done, killed after {step}"));

        // Each is there once, and nothing else is.
        let mut stored = world.stored();
        stored.retain(|id| !before.contains(id));
        assert_eq!(stored.len(), VALUES, "killed after {step}: {stored:?}");
        assert_eq!(stored, world.named(), "killed after {step}");
        for tool in world.tools().await.unwrap() {
            assert!(tool.missing.is_empty(), "killed after {step}: {tool:?}");
            let is_web = tool.tool.name == "web";
            assert_eq!(tool.sign_in.is_some(), is_web, "killed after {step}");
        }
        // And reads as what it was.
        if keys == "file" {
            let all = world.read("keys.json").to_string();
            assert!(all.contains("made-up-refresh"), "killed after {step}");
        }
        for name in ["first", "second"] {
            let name = name.to_owned();
            world.ask(&Request::OwnToolTry { name: name.clone() }).await;
            let given = std::fs::read_to_string(world.given(&name)).unwrap();
            let had: Vec<_> = world.values(&name).into_values().collect();
            assert_eq!(given.trim(), had.join("\n"), "killed after {step}");
        }

        for name in ["first", "second", "web"] {
            let remove = Request::OwnToolRemove { name: name.into() };
            assert!(matches!(world.ask(&remove).await, Some(Response::Ok)));
        }
        assert_eq!(world.stored(), before, "killed after {step}");
    }
}

/// `.github/scripts/no-test-switches.sh` looks for these in what people get.
#[test]
fn given_a_build_for_tests_should_have_the_switches_that_a_release_must_not() {
    let program = std::fs::read(env!("CARGO_BIN_EXE_pu-engine")).unwrap();
    for switch in ["PU_TEST_KEYS", "PU_TEST_DIES_AFTER"] {
        let has = |part: &[u8]| part == switch.as_bytes();
        assert!(program.windows(switch.len()).any(has), "{switch}");
    }
}

#[tokio::test]
async fn given_a_daemon_that_is_killed_should_keep_every_key_once_in_the_file() {
    killed_after_each_step("file").await;
}

/// The real login keychain, so only on a computer that is thrown away
/// afterwards.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn given_a_daemon_that_is_killed_should_keep_every_key_once_in_the_keychain() {
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        killed_after_each_step("keychain").await;
    }
}

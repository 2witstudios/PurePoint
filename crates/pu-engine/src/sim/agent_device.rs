//! What is on an iOS screen, and typing into it, through `agent-device`.
//!
//! Its command line is run once per question; a daemon of its own keeps the test runner on
//! the simulator between them. An agent's words never become its arguments: text goes in a
//! file of steps, and everything else on the command line is the daemon's own.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::kit::Kits;
use super::procs::{self, Recognised};
use super::seams::{Control, Fut, Node, Rect};
use super::{SimError, SimResult, lock, simctl};

const SCRIPT: &str = "agent-device/bin/agent-device.mjs";
/// The app it puts on a simulator to read and type. Not one of the person's.
pub const RUNNER: &str = "com.callstack.agentdevice.runner.uitests.xctrunner";
const HOME_SCREEN: &str = "com.apple.springboard";
/// The first question starts the test runner, which took 25 to 48 seconds.
const FIRST: Duration = Duration::from_secs(4 * 60);
const LATER: Duration = Duration::from_secs(60);

pub struct AgentDevice {
    kits: Arc<Kits>,
    /// This engine's own folder.
    run: PathBuf,
    /// The app each simulator's session is on.
    open: Mutex<HashMap<String, String>>,
    /// Simulators whose runner answers. The lock is held while one starts, so two
    /// questions do not start two.
    ready: tokio::sync::Mutex<HashSet<String>>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Value,
    #[serde(default)]
    error: Option<Complaint>,
}

#[derive(Deserialize)]
struct Complaint {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

fn answer(stdout: &[u8], complaint: &str) -> SimResult<Value> {
    // It prints its answer last; a notice may come before it.
    let text = String::from_utf8_lossy(stdout);
    let json = text.find('{').map_or("", |from| &text[from..]);
    let answer: Answer = serde_json::from_str(json).map_err(|_| {
        SimError::new(
            "SIM_FAILED",
            format!("reading the screen failed: {complaint}"),
        )
    })?;
    if answer.success {
        return Ok(answer.data);
    }
    let (code, message) = answer
        .error
        .map_or_else(Default::default, |error| (error.code, error.message));
    tracing::debug!(code, message, "agent-device refused");
    // "Batch failed at step 1 (type): ..." is about our own steps file.
    let message = match message.strip_prefix("Batch failed at step 1 ") {
        Some(rest) => rest.split_once("): ").map_or(rest, |(_, why)| why),
        None => &message,
    };
    Err(SimError::new(
        "SIM_FAILED",
        format!("the simulator could not do that: {message}"),
    ))
}

fn nodes(data: &Value) -> Vec<Node> {
    #[derive(Deserialize)]
    struct Told {
        #[serde(rename = "ref", default)]
        handle: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        value: Option<Value>,
        #[serde(default)]
        identifier: Option<String>,
        #[serde(default)]
        depth: usize,
        #[serde(default)]
        rect: Rect,
        #[serde(default = "yes")]
        enabled: bool,
    }
    fn yes() -> bool {
        true
    }
    let list = data["nodes"].as_array().cloned().unwrap_or_default();
    list.into_iter()
        .filter_map(|node| serde_json::from_value::<Told>(node).ok())
        .map(|node| Node {
            handle: format!("@{}", node.handle),
            kind: node.kind,
            label: node.label.unwrap_or_default(),
            value: match node.value {
                Some(Value::String(text)) => text,
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            },
            identifier: node.identifier.unwrap_or_default(),
            depth: node.depth,
            rect: node.rect,
            enabled: node.enabled,
        })
        .collect()
}

impl AgentDevice {
    pub fn new(kits: Arc<Kits>, run: PathBuf) -> Self {
        Self {
            kits,
            run,
            open: Mutex::default(),
            ready: tokio::sync::Mutex::default(),
        }
    }

    async fn ask(&self, id: &str, args: &[&str], patience: Duration) -> SimResult<Value> {
        let kit = self.kits.installed()?;
        for folder in ["home", "work"] {
            std::fs::create_dir_all(self.run.join(folder)).map_err(super::files::unwritable)?;
        }
        let mut command = kit.node(&self.run, SCRIPT);
        // It writes to the home folder whatever its state folder is.
        command
            .env("HOME", self.run.join("home"))
            .env("AGENT_DEVICE_STATE_DIR", self.run.join("state"))
            .env("AGENT_DEVICE_NO_UPDATE_NOTIFIER", "1")
            .current_dir(self.run.join("work"))
            .args(args)
            .args(["--platform", "ios", "--udid", id])
            .args(["--session", &format!("pu-{id}"), "--json"]);
        if let Some(dir) = simctl::developer_dir() {
            command.env("DEVELOPER_DIR", dir);
        }
        let output = procs::run(command, patience).await?;
        answer(&output.stdout, &output.complaint())
    }

    /// Runs one step whose input is data, not arguments.
    async fn step(&self, id: &str, command: &str, input: Value) -> SimResult<Value> {
        let steps = tempfile::Builder::new()
            .prefix("steps-")
            .tempfile_in(&self.run)
            .map_err(super::files::unwritable)?;
        let step = json!([{ "command": command, "input": input }]);
        std::fs::write(steps.path(), step.to_string()).map_err(super::files::unwritable)?;
        let path = steps.path().to_string_lossy();
        self.ask(id, &["batch", "--steps-file", &path], LATER).await
    }

    /// Starts the runner on `id` if it does not run yet.
    async fn started(&self, id: &str) -> SimResult<()> {
        let mut ready = self.ready.lock().await;
        if ready.contains(id) {
            return Ok(());
        }
        if ready.is_empty() {
            self.sweep().await;
        }
        self.ask(id, &["prepare", "ios-runner"], FIRST).await?;
        ready.insert(id.into());
        Ok(())
    }

    /// Points the session at the app in front, or its answers are about another.
    async fn follow(&self, id: &str, front: Option<&str>) -> SimResult<()> {
        self.started(id).await?;
        let known = lock(&self.open).get(id).cloned();
        let front = match (front, &known) {
            (Some(front), _) => front,
            (None, Some(_)) => return Ok(()),
            (None, None) => HOME_SCREEN,
        };
        if known.as_deref() == Some(front) {
            return Ok(());
        }
        let mut args = vec!["open"];
        if front == HOME_SCREEN {
            args.extend(["--surface", "springboard", "--no-snapshot"]);
        } else {
            args.extend([front, "--no-snapshot", "--no-post-gesture-stabilization"]);
        }
        self.ask(id, &args, LATER).await?;
        lock(&self.open).insert(id.into(), front.into());
        Ok(())
    }

    async fn sweep(&self) {
        #[derive(Deserialize)]
        struct Its {
            pid: u32,
        }
        // Its daemon does not name the folder on its command line, but notes its id there.
        let its = std::fs::read(self.run.join("state/daemon.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Its>(&bytes).ok());
        let daemon = its.map(|its| Recognised {
            pid: Some(its.pid),
            names: "agent-device".into(),
        });
        procs::sweep(self.run.clone(), daemon.into_iter().collect()).await;
        let _ = std::fs::remove_file(self.run.join("state/daemon.json"));
    }

    async fn end_runner(id: &str) {
        let mut command =
            tokio::process::Command::from(pu_core::process::command("/usr/bin/xcrun"));
        if let Some(dir) = simctl::developer_dir() {
            command.env("DEVELOPER_DIR", dir);
        }
        command.args(["simctl", "terminate", id, RUNNER]);
        let _ = procs::run(command, Duration::from_secs(10)).await;
    }
}

impl Control for AgentDevice {
    fn warm<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(self.started(id))
    }

    fn outline<'a>(&'a self, id: &'a str, front: Option<&'a str>) -> Fut<'a, Vec<Node>> {
        Box::pin(async move {
            self.follow(id, front).await?;
            let look = || self.ask(id, &["snapshot"], LATER);
            let data = match look().await {
                Ok(data) => data,
                // Its session or runner may have ended with an app: once more from the start.
                Err(first) => {
                    lock(&self.open).remove(id);
                    self.ready.lock().await.remove(id);
                    if self.follow(id, front).await.is_err() {
                        return Err(first);
                    }
                    look().await?
                }
            };
            Ok(nodes(&data))
        })
    }

    fn type_text<'a>(&'a self, id: &'a str, into: Option<&'a str>, text: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            self.started(id).await?;
            match into {
                Some(field) => {
                    let input = json!({ "ref": field, "text": text });
                    self.step(id, "fill", input).await?
                }
                None => self.step(id, "type", json!({ "text": text })).await?,
            };
            Ok(())
        })
    }

    fn lock<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            self.started(id).await?;
            let now = self.ask(id, &["lock-screen", "status"], LATER).await?;
            let to = match now["state"].as_str() {
                Some("locked") => "unlock",
                _ => "lock",
            };
            self.ask(id, &["lock-screen", to], LATER).await?;
            Ok(())
        })
    }

    fn release<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            lock(&self.open).remove(id);
            if self.ready.lock().await.remove(id) {
                let _ = self.ask(id, &["close"], LATER).await;
                Self::end_runner(id).await;
            }
            Ok(())
        })
    }

    fn stop(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            let ready = std::mem::take(&mut *self.ready.lock().await);
            lock(&self.open).clear();
            // One that never got ready has started its daemon too.
            if ready.is_empty() && !self.run.join("state/daemon.json").exists() {
                return Ok(());
            }
            self.sweep().await;
            for id in ready {
                Self::end_runner(&id).await;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_answer_should_take_its_nodes_or_say_why_not() {
        let said = br#"{"success":true,"data":{"nodes":[
            {"ref":"e2","kind":"search-field","label":"Search","value":"x","depth":1,
             "rect":{"x":1,"y":2.5,"width":3,"height":4},"enabled":false},
            {"ref":"e3","kind":"switch","value":1}]}}"#;
        let nodes = nodes(&answer(said, "").unwrap());
        assert_eq!((nodes[0].handle.as_str(), nodes[0].enabled), ("@e2", false));
        assert_eq!(nodes[0].rect.centre(), (2.5, 4.5));
        assert_eq!((nodes[1].value.as_str(), nodes[1].enabled), ("1", true));
        let no = br#"{"success":false,"error":{"code":"X","message":"no such field"}}"#;
        assert!(
            answer(no, "")
                .unwrap_err()
                .message
                .contains("no such field")
        );
        assert!(answer(b"", "boom").unwrap_err().message.contains("boom"));
    }
}

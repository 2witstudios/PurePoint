//! What only a test runner on the simulator can do, through `agent-device`: typing
//! characters no key has without iOS asking whether the app may paste, and the lock.
//!
//! It does not read the screen: its answers are about an app it brings to the front first.
//! Its command line is run once per question; a daemon of its own keeps the runner on the
//! simulator between them. An agent's words never become its arguments: text goes in a
//! file of steps, and everything else on the command line is the daemon's own.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::kit::Kits;
use super::procs::{self, Engines, Owner, Recorded};
use super::seams::{Control, Fut};
use super::{SimError, SimResult, lock, simctl};

const SCRIPT: &str = "agent-device/bin/agent-device.mjs";
/// The app it puts on a simulator to read and type. Not one of the person's.
pub const RUNNER: &str = "com.callstack.agentdevice.runner.uitests.xctrunner";
const HOME_SCREEN: &str = "com.apple.springboard";
/// The first question starts the test runner, which took 25 to 48 seconds.
const FIRST: Duration = Duration::from_secs(4 * 60);
const LATER: Duration = Duration::from_secs(60);
/// How long a locked screen may take to turn off. An iPhone 17 took 1.8 seconds.
const TURNS_OFF: Duration = Duration::from_secs(10);

pub struct AgentDevice {
    kits: Arc<Kits>,
    /// This engine's own folder.
    run: PathBuf,
    owner: Owner,
    /// Its daemon, recorded by the id it noted.
    daemon: Mutex<Option<(u32, Recorded)>>,
    /// The app each simulator's session is on.
    open: Mutex<HashMap<String, String>>,
    /// Simulators whose runner answers. The lock is held while one starts, so two
    /// questions do not start two.
    ready: tokio::sync::Mutex<HashSet<String>>,
    /// Told to a runner that is starting, which nothing waits for once it has to stop.
    stops: tokio::sync::watch::Sender<()>,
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
            format!("the simulator's test runner failed: {complaint}"),
        )
    })?;
    if answer.success {
        return Ok(answer.data);
    }
    let (code, message) = answer
        .error
        .map_or_else(Default::default, |error| (error.code, error.message));
    // Not its message, which may quote what it was to type.
    tracing::debug!(code, "agent-device refused");
    Err(SimError::new(
        "SIM_FAILED",
        format!("the simulator could not do that: {message}"),
    ))
}

impl AgentDevice {
    pub fn new(kits: Arc<Kits>, run: PathBuf, owner: Owner) -> Self {
        Self {
            kits,
            run,
            owner,
            daemon: Mutex::default(),
            open: Mutex::default(),
            ready: tokio::sync::Mutex::default(),
            stops: tokio::sync::watch::Sender::default(),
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
        let ran = procs::run_owned(command, patience, &self.owner).await;
        self.own_daemon().await;
        let output = ran?;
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
        let mut stops = self.stops.subscribe();
        let mut ready = self.ready.lock().await;
        if ready.contains(id) {
            return Ok(());
        }
        if ready.is_empty() {
            self.sweep().await;
        }
        tokio::select! {
            prepared = self.ask(id, &["prepare", "ios-runner"], FIRST) => prepared?,
            _ = stops.changed() => {
                return Err(SimError::new("SIM_NOT_READY", "the daemon let go of it; try again"));
            }
        };
        ready.insert(id.into());
        Ok(())
    }

    /// Points the session at the app in front, which it types into.
    async fn follow(&self, id: &str, front: &str) -> SimResult<()> {
        if lock(&self.open).get(id).is_some_and(|open| open == front) {
            return Ok(());
        }
        let args: &[&str] = match front {
            HOME_SCREEN => &["open", "--surface", "springboard", "--no-snapshot"],
            app => &[
                "open",
                app,
                "--no-snapshot",
                "--no-post-gesture-stabilization",
            ],
        };
        self.ask(id, args, LATER).await?;
        lock(&self.open).insert(id.into(), front.into());
        Ok(())
    }

    async fn turn_lock(&self, id: &str) -> SimResult<()> {
        let now = self.ask(id, &["lock-screen", "status"], LATER).await?;
        let to = match now["state"].as_str() {
            Some("locked") => "unlock",
            _ => "lock",
        };
        self.ask(id, &["lock-screen", to], LATER).await?;
        if to == "lock" {
            until_off(|| simctl::screen_is_off(id)).await;
        }
        Ok(())
    }

    /// Its daemon does not name the folder on its command line, but notes its id there.
    fn daemon_id(&self) -> Option<u32> {
        #[derive(Deserialize)]
        struct Its {
            pid: u32,
        }
        let bytes = std::fs::read(self.run.join("state/daemon.json")).ok()?;
        Some(serde_json::from_slice::<Its>(&bytes).ok()?.pid)
    }

    /// Records the daemon it started, with the runner that one starts, as this daemon's own.
    async fn own_daemon(&self) {
        let Some(id) = self.daemon_id() else { return };
        if lock(&self.daemon)
            .as_ref()
            .is_some_and(|(its, _)| *its == id)
        {
            return;
        }
        let recorded = self.owner.record(id).await;
        *lock(&self.daemon) = Some((id, recorded));
    }

    async fn sweep(&self) {
        procs::sweep(Engines {
            kits: self.kits.folder().into(),
            run: self.run.clone(),
            daemon: self.daemon_id(),
        })
        .await;
        let _ = std::fs::remove_file(self.run.join("state/daemon.json"));
        let recorded = lock(&self.daemon).take();
        if let Some((_, recorded)) = recorded {
            self.owner.forget(recorded).await;
        }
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

/// Waits until a locked screen is off. An always-on one dims first, and unlocked meanwhile it
/// stays dimmed, with the keys going to the home screen in place of the app. One that somebody
/// wakes meanwhile, or that cannot be asked, is not waited for any longer than that.
async fn until_off<F: Future<Output = SimResult<bool>>>(is_off: impl Fn() -> F) {
    let deadline = Instant::now() + TURNS_OFF;
    while Instant::now() < deadline {
        match is_off().await {
            Ok(true) => return,
            Ok(false) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(error) => {
                tracing::debug!(code = error.code, "whether the screen is off: unknown");
                return;
            }
        }
    }
}

impl Control for AgentDevice {
    fn type_text<'a>(&'a self, id: &'a str, front: &'a str, text: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            self.started(id).await?;
            self.follow(id, front).await?;
            let typed = self.step(id, "type", json!({ "text": text })).await;
            // Its session may have ended with the app: the next one starts over.
            typed.map(|_| ()).map_err(|error| {
                lock(&self.open).remove(id);
                match error.code {
                    // What it says may quote the text, which may be a password.
                    "SIM_FAILED" => {
                        SimError::new("SIM_FAILED", "the simulator did not take the text")
                    }
                    _ => error,
                }
            })
        })
    }

    fn lock<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            self.started(id).await?;
            // It needs a session, on whatever: the home screen's leaves the app in front there.
            if !lock(&self.open).contains_key(id) {
                self.follow(id, HOME_SCREEN).await?;
            }
            self.turn_lock(id).await.inspect_err(|_| {
                lock(&self.open).remove(id);
            })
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
            self.stops.send_replace(());
            // Held through the sweep, which would end one that starts meanwhile too.
            let mut held = self.ready.lock().await;
            let ready = std::mem::take(&mut *held);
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

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_runner_that_is_starting_should_stop_without_waiting_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let kits = Kits::with_node(&dir.path().join("kits"), "touch started; exec sleep 60");
        let run = dir.path().join("run");
        let control = Arc::new(AgentDevice::new(
            Arc::new(kits),
            run.clone(),
            Owner::default(),
        ));
        let starting = tokio::spawn({
            let control = control.clone();
            async move { control.lock("ID").await }
        });
        while !run.join("work/started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let patience = Duration::from_secs(20);
        tokio::time::timeout(patience, control.stop())
            .await
            .expect("it waited for the runner")
            .unwrap();
        assert_eq!(starting.await.unwrap().unwrap_err().code, "SIM_NOT_READY");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_runner_should_own_the_daemon_that_keeps_it() {
        use crate::engine_state::{EngineState, Limits};
        let dir = tempfile::tempdir().unwrap();
        let state = EngineState::open(dir.path(), "none", None, Limits::default()).unwrap();
        let owner = Owner::default();
        owner.record_in(state.clone());
        let script = "case \"$*\" in *prepare*) mkdir -p \"$AGENT_DEVICE_STATE_DIR\"
            sleep 60 >/dev/null 2>&1 &
            echo \"{\\\"pid\\\":$!}\" > \"$AGENT_DEVICE_STATE_DIR/daemon.json\";;
            esac; echo '{\"success\":true}'";
        let kits = Arc::new(Kits::with_node(&dir.path().join("kits"), script));
        let control = AgentDevice::new(kits, dir.path().join("run"), owner);
        control.lock("ID").await.unwrap();
        let daemon = control.daemon_id().unwrap();
        // The command line's own processes have ended, and are forgotten soon after.
        let mut owned = Vec::new();
        for _ in 0..200 {
            owned = state.owned_processes().await.unwrap();
            if owned.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(owned.len(), 1);
        assert_eq!(lock(&control.daemon).as_ref().unwrap().0, daemon);
        control.sweep().await;
        assert!(state.owned_processes().await.unwrap().is_empty());
        let daemon = nix::unistd::Pid::from_raw(i32::try_from(daemon).unwrap());
        let _ = nix::sys::signal::kill(daemon, nix::sys::signal::Signal::SIGKILL);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_nothing_typed_yet_should_lock_and_unlock() {
        let dir = tempfile::tempdir().unwrap();
        // As the real one: only `open` starts a session, and the lock needs one.
        let script = r#"[ -e state ] || echo unlocked > state
            case "$*" in
            *' open '*) echo "$*" >> opened;;
            *lock-screen*) [ -e opened ] || {
                echo '{"success":false,"error":{"message":"No active session"}}'; exit; };;
            esac
            case "$*" in
            *' lock '*) echo locked > state;;
            *' unlock '*) echo unlocked > state;;
            esac
            echo "{\"success\":true,\"data\":{\"state\":\"$(cat state)\"}}""#;
        let kits = Arc::new(Kits::with_node(&dir.path().join("kits"), script));
        let run = dir.path().join("run");
        let control = AgentDevice::new(kits, run.clone(), Owner::default());
        for wanted in ["locked", "unlocked"] {
            control.lock("ID").await.unwrap();
            let state = std::fs::read_to_string(run.join("work/state")).unwrap();
            assert_eq!(state.trim(), wanted);
        }
        // Once, and never an app: that would come to the front.
        let opened = std::fs::read_to_string(run.join("work/opened")).unwrap();
        assert_eq!(opened.lines().count(), 1, "{opened}");
        assert!(opened.contains("--surface springboard"), "{opened}");
    }

    #[tokio::test(start_paused = true)]
    async fn given_a_locked_screen_should_wait_until_it_is_off() {
        let start = Instant::now();
        until_off(|| async { Ok(start.elapsed() >= Duration::from_secs(2)) }).await;
        assert_eq!(start.elapsed().as_secs(), 2);
        // Somebody woke it.
        let start = Instant::now();
        until_off(|| async { Ok(false) }).await;
        assert_eq!(start.elapsed(), TURNS_OFF);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_text_it_refuses_should_not_repeat_the_text() {
        let dir = tempfile::tempdir().unwrap();
        // One that says what it was to type, in its answer or in place of one.
        for refusal in [
            r#"{"success":false,"error":{"message":"cannot type s3cr\u00e9t"}}"#,
            "cannot type s3cr\u{e9}t",
        ] {
            let script = format!(
                "case \"$*\" in *' batch '*) echo '{refusal}'; echo '{refusal}' >&2;;
                *) echo '{{\"success\":true}}';; esac"
            );
            let kits = Arc::new(Kits::with_node(&dir.path().join("kits"), &script));
            let control = AgentDevice::new(kits, dir.path().join("run"), Owner::default());
            let error = control.type_text("ID", "com.x", "s3cr\u{e9}t").await;
            let error = error.unwrap_err();
            assert_eq!(error.code, "SIM_FAILED");
            assert!(!error.message.contains("s3cr"), "{}", error.message);
        }
    }

    #[test]
    fn given_an_answer_should_take_its_data_or_say_why_not() {
        let said = b"notice\n{\"success\":true,\"data\":{\"state\":\"locked\"}}";
        assert_eq!(answer(said, "").unwrap()["state"], "locked");
        let no = br#"{"success":false,"error":{"code":"X","message":"no such field"}}"#;
        let refused = answer(no, "").unwrap_err().message;
        assert!(refused.ends_with(": no such field"), "{refused}");
        assert!(answer(b"", "boom").unwrap_err().message.contains("boom"));
    }
}

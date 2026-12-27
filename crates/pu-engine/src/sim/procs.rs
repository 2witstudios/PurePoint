//! The engines' processes: run with what they need, recorded so they die with the daemon,
//! and swept when one was left behind.
//!
//! Killing the process the daemon started is not enough. `agent-device` puts its own
//! daemon, `xcodebuild` and helpers in process groups of their own, and stopping it leaves
//! some running. A sweep finds those by what they are *and* whose they are: a kit's Node,
//! or a tool it starts, that has this daemon's run folder among its arguments; and what
//! those started. A shell, an editor or an agent given the same path is none of them.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::{SimError, SimResult};
use crate::engine_state::{EngineState, ProcessIdentity};

/// A tool's output is read up to this much; the rest is thrown away.
const MOST_OUTPUT: u64 = 16 * 1024 * 1024;

/// Where the engines' processes are recorded as the daemon's own, so the guardian kills
/// them when the daemon dies without a chance to.
#[derive(Clone, Default)]
pub struct Owner(Arc<OnceLock<EngineState>>);

/// A recorded process. [`Owner::forget`] it once it has stopped; dropped, it is forgotten a
/// little later.
#[derive(Default)]
pub struct Recorded(Option<(EngineState, String)>);

impl Drop for Recorded {
    fn drop(&mut self) {
        if let Some((state, key)) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(forget(state, key));
        }
    }
}

async fn forget(state: EngineState, key: String) {
    if let Err(error) = state.forget_owned_process(&key).await {
        tracing::warn!(%error, "could not forget a simulator engine's record");
    }
}

impl Owner {
    pub fn record_in(&self, state: EngineState) {
        let _ = self.0.set(state);
    }

    pub async fn record(&self, pid: u32) -> Recorded {
        let Some(state) = self.0.get() else {
            return Recorded(None);
        };
        let Some(identity) = ProcessIdentity::capture_leader(pid).await else {
            return Recorded(None);
        };
        match state.record_owned_process("simulator", &identity).await {
            Ok(key) => Recorded(Some((state.clone(), key))),
            Err(error) => {
                tracing::warn!(%error, "a simulator engine is not recorded as the daemon's");
                Recorded(None)
            }
        }
    }

    pub async fn forget(&self, mut recorded: Recorded) {
        if let Some((state, key)) = recorded.0.take() {
            forget(state, key).await;
        }
    }
}

/// Ends its task when dropped.
pub struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct Output {
    pub ok: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// The last thing it said went wrong, on one line.
    pub fn complaint(&self) -> String {
        let said = if self.stderr.trim().is_empty() {
            self.text()
        } else {
            self.stderr.clone()
        };
        let line = said.lines().rev().find(|line| !line.trim().is_empty());
        line.unwrap_or("it did not say why").trim().to_string()
    }
}

/// Runs `command` to its end, or kills it after `patience`.
pub async fn run(command: Command, patience: Duration) -> SimResult<Output> {
    run_to_end(command, patience, None, None).await
}

/// The same, with `input` for it to read: what must not be on a command line, which every
/// program of this machine can see.
pub async fn run_fed(command: Command, input: &str, patience: Duration) -> SimResult<Output> {
    run_to_end(command, patience, None, Some(input)).await
}

/// The same for one that takes long or starts others: it dies with the daemon, however that
/// ends.
pub async fn run_owned(command: Command, patience: Duration, owner: &Owner) -> SimResult<Output> {
    run_to_end(command, patience, Some(owner), None).await
}

async fn run_to_end(
    mut command: Command,
    patience: Duration,
    owner: Option<&Owner>,
    input: Option<&str>,
) -> SimResult<Output> {
    let program = Path::new(command.as_std().get_program())
        .file_name()
        .unwrap_or(OsStr::new("it"))
        .to_string_lossy()
        .into_owned();
    let failed = |error: std::io::Error| {
        SimError::new("SIM_FAILED", format!("could not run {program}: {error}"))
    };
    command
        .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // The guardian ends a recorded process by its group.
    #[cfg(unix)]
    if owner.is_some() {
        command.process_group(0);
    }
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(failed)?;
    let _recorded = match (owner, child.id()) {
        (Some(owner), Some(pid)) => owner.record(pid).await,
        _ => Recorded::default(),
    };
    let mut feed = child.stdin.take();
    let mut out = child.stdout.take().expect("piped").take(MOST_OUTPUT);
    let mut err = child.stderr.take().expect("piped").take(MOST_OUTPUT);
    let ran = async {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let status = {
            let read = async {
                let write = async {
                    if let Some((feed, input)) = feed.as_mut().zip(input) {
                        let _ = feed.write_all(input.as_bytes()).await;
                    }
                    // Closed, so it knows that was all.
                    drop(feed.take());
                };
                let _ = tokio::join!(
                    write,
                    out.read_to_end(&mut stdout),
                    err.read_to_end(&mut stderr)
                );
            };
            tokio::pin!(read);
            tokio::select! {
                () = &mut read => child.wait().await,
                // One it leaves behind may hold the pipes open: only what is there already.
                status = child.wait() => {
                    let _ = tokio::time::timeout(Duration::from_millis(500), read).await;
                    status
                }
            }
        };
        status.map(|status| Output {
            ok: status.success(),
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    };
    match tokio::time::timeout(patience, ran).await {
        Ok(output) => output.map_err(failed),
        Err(_) => Err(SimError::new(
            "SIM_TIMEOUT",
            format!("{program} did not finish in {} s", patience.as_secs()),
        )),
    }
}

/// Leaves the daemon's own Node settings out of an engine: they are for the person's.
pub fn clean(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        let theirs = upper.starts_with("NODE_")
            || upper.starts_with("NPM_CONFIG_")
            || upper.starts_with("AGENT_DEVICE_")
            || upper.starts_with("EXPO_DEVICE_HUB_");
        if theirs {
            command.env_remove(&name);
        }
    }
}

/// `None`, and logged, when this computer can't list them.
fn processes() -> Option<System> {
    let mut system = System::new()
        .inspect_err(|error| tracing::warn!(%error, "the processes can't be listed"))
        .ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    Some(system)
}

/// What `agent-device` starts that outlives it, given a path in the run folder.
const TOOLS: [&str; 3] = ["xcodebuild", "xcrun", "simctl"];

/// Whose processes a sweep ends.
#[derive(Debug, Clone)]
pub struct Engines {
    /// Every version set's folder, `~/.pu/sim`: a kit's Node runs from in there.
    pub kits: PathBuf,
    /// This daemon's own folder, or one engine's part of it.
    pub run: PathBuf,
    /// The one process that has no path in `run` among its arguments: `agent-device`'s own
    /// daemon, by the id it noted. The id may be another's by now, so it has to be a kit's
    /// Node running `agent-device` as well.
    pub daemon: Option<u32>,
}

struct Process {
    pid: u32,
    parent: Option<u32>,
    program: PathBuf,
    args: Vec<OsString>,
}

/// `path` as given and with its links resolved, which is how the system names a program.
fn both(path: &Path) -> Vec<PathBuf> {
    let mut paths = vec![path.to_path_buf()];
    paths.extend(path.canonical().ok().filter(|real| real != path));
    paths
}

impl Engines {
    /// The engines in `table`, and everything those started.
    fn among(&self, table: &[Process]) -> HashSet<u32> {
        if !self.kits.is_absolute() || !self.run.is_absolute() {
            return HashSet::new();
        }
        let (kits, run) = (both(&self.kits), both(&self.run));
        // By component, so `run/1` is not `run/10`.
        let within = |path: &Path, folders: &[PathBuf]| folders.iter().any(|f| path.starts_with(f));
        // A path of its own, or an option's value; not one that is only mentioned.
        let names_run = |arg: &OsString| {
            let arg = arg.to_string_lossy();
            let value = arg.split_once('=').map_or("", |(_, value)| value);
            within(Path::new(&*arg), &run) || within(Path::new(value), &run)
        };
        let runs_agent_device = |arg: &OsString| {
            let path = Path::new(arg);
            within(path, &kits) && path.iter().any(|part| part == "agent-device")
        };
        let is_engine = |process: &Process| {
            let name = process.program.file_name().unwrap_or_default();
            let node = name == super::kit::node_name() && within(&process.program, &kits);
            let tool = TOOLS.iter().any(|tool| name == *tool);
            // `agent-device` builds one that the simulator runs, not its daemon.
            within(&process.program, &run)
                || (node || tool) && process.args.iter().any(names_run)
                || node
                    && self.daemon == Some(process.pid)
                    && process.args.iter().any(runs_agent_device)
        };
        let mut found: HashSet<u32> = table
            .iter()
            .filter(|process| is_engine(process))
            .map(|process| process.pid)
            .collect();
        // And their children, however deep.
        loop {
            let children: Vec<u32> = table
                .iter()
                .filter(|process| !found.contains(&process.pid))
                .filter(|process| process.parent.is_some_and(|parent| found.contains(&parent)))
                .map(|process| process.pid)
                .collect();
            if children.is_empty() {
                break;
            }
            found.extend(children);
        }
        found.remove(&std::process::id());
        found
    }
}

/// Kills `engines` and everything they started. Returns how many.
pub async fn sweep(engines: Engines) -> usize {
    let swept = tokio::task::spawn_blocking(move || {
        let Some(system) = processes() else {
            return 0;
        };
        let table: Vec<Process> = system
            .processes()
            .iter()
            // A thread is no process of its own (Linux lists both).
            .filter(|(_, process)| process.thread_kind().is_none())
            .map(|(pid, process)| Process {
                pid: pid.as_u32(),
                parent: process.parent().map(Pid::as_u32),
                program: process.exe().map(Path::to_path_buf).unwrap_or_default(),
                args: process.cmd().to_vec(),
            })
            .collect();
        engines
            .among(&table)
            .into_iter()
            .filter_map(|pid| system.process(Pid::from_u32(pid)))
            .filter(|process| process.kill())
            .count()
    });
    swept.await.unwrap_or(0)
}

/// What tells one boot of a simulator from another: its first process. `marks` are texts
/// that process's command line contains, answered in the same order.
pub async fn boots(marks: Vec<[String; 2]>) -> Vec<Option<String>> {
    if marks.is_empty() {
        return Vec::new();
    }
    let count = marks.len();
    tokio::task::spawn_blocking(move || {
        let Some(system) = processes() else {
            return vec![None; count];
        };
        marks
            .iter()
            .map(|both| {
                system.processes().values().find_map(|process| {
                    let line = process
                        .cmd()
                        .iter()
                        .map(|arg| arg.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(" ");
                    both.iter()
                        .all(|mark| line.contains(mark.as_str()))
                        .then(|| format!("{}@{}", process.pid(), process.start_time()))
                })
            })
            .collect()
    })
    .await
    .unwrap_or_else(|_| vec![None; count])
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const NODE: &str = "/h/.pu/sim/v1/node";
    const RUN: &str = "/h/.pu/state/d.sock/sim/1";

    /// Which of `table` (id, parent, program, arguments) a sweep would end.
    fn found(daemon: Option<u32>, table: &[(u32, u32, &str, &[&str])]) -> Vec<u32> {
        let engines = Engines {
            kits: "/h/.pu/sim".into(),
            run: RUN.into(),
            daemon,
        };
        let table: Vec<_> = table
            .iter()
            .map(|(pid, parent, program, args)| Process {
                pid: *pid,
                parent: Some(*parent),
                program: program.into(),
                args: std::iter::once(program)
                    .chain(*args)
                    .map(OsString::from)
                    .collect(),
            })
            .collect();
        let mut found: Vec<_> = engines.among(&table).into_iter().collect();
        found.sort_unstable();
        found
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_input_should_feed_it_all_while_reading_what_comes_out() {
        // More than either pipe holds.
        let input = "a word ".repeat(50_000);
        let fed = |program, input| {
            let command = Command::from(pu_core::process::command(program));
            async move { run_fed(command, input, Duration::from_secs(20)).await }
        };
        assert_eq!(fed("cat", &input).await.unwrap().text(), input);
        // One that does not read it is no failure of ours.
        assert!(fed("true", &input).await.unwrap().ok);
    }

    #[test]
    fn given_engines_and_what_they_started_should_find_them_all() {
        let xcodebuild = "/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild";
        let table: [(u32, u32, &str, &[&str]); 7] = [
            (
                10,
                1,
                NODE,
                &[
                    "--report-directory=/h/.pu/state/d.sock/sim/1/screens",
                    "cli.mjs",
                ],
            ),
            (11, 10, "/usr/bin/helper", &[]),
            (12, 11, "/bin/sh", &["-c", "sleep 9"]),
            // Left behind: its parent is gone.
            (
                20,
                1,
                xcodebuild,
                &["-derivedDataPath", "/h/.pu/state/d.sock/sim/1/control/dd"],
            ),
            (
                30,
                1,
                NODE,
                &["/h/.pu/sim/v1/node_modules/agent-device/dist/daemon.js"],
            ),
            (31, 30, xcodebuild, &["test"]),
            // Its parent is the simulator.
            (
                40,
                2,
                "/h/.pu/state/d.sock/sim/1/control/snapshot-bridge",
                &["serve"],
            ),
        ];
        assert_eq!(found(None, &table), [10, 11, 12, 20, 40]);
        assert_eq!(found(Some(30), &table), [10, 11, 12, 20, 30, 31, 40]);
    }

    #[test]
    fn given_anyone_else_who_names_the_folder_should_leave_them_and_their_children() {
        let log = "/h/.pu/state/d.sock/sim/1/log";
        let sibling = "--report-directory=/h/.pu/state/d.sock/sim/10";
        let table: [(u32, u32, &str, &[&str]); 12] = [
            (10, 1, "/bin/zsh", &[RUN]),
            (11, 10, "/usr/bin/tail", &["-f", log]),
            (12, 10, "/usr/bin/grep", &["-r", "x", RUN]),
            (13, 1, "/usr/bin/vim", &[log]),
            (
                14,
                1,
                "/h/.local/bin/claude",
                &["look into /h/.pu/state/d.sock/sim/1", RUN],
            ),
            (15, 14, "/bin/bash", &["-c", "sleep 9"]),
            // The person's own Node, and one that only borrows the name.
            (16, 1, "/usr/local/bin/node", &[RUN]),
            (17, 1, "/h/.pu/sim-notes/node", &[RUN]),
            // Another daemon's engines, and tools at other work.
            (18, 1, NODE, &[sibling]),
            (
                19,
                1,
                "/usr/bin/xcodebuild",
                &["-derivedDataPath", "/h/.pu/state/d.sock/sim/10"],
            ),
            (20, 1, "/usr/bin/xcodebuild", &["-project", "App.xcodeproj"]),
            (21, 1, "/h/.pu/sim/v1/other", &[RUN]),
        ];
        assert_eq!(found(None, &table), [0; 0]);
        // An id noted long ago may be anyone's by now.
        for noted in [14, 16, 18] {
            assert_eq!(found(Some(noted), &table), [0; 0]);
        }
    }

    /// Not a test: what `given_real_processes…` runs a copy of this program for.
    #[test]
    fn an_engine_idles() {
        if std::env::var_os("PU_TEST_ENGINE").is_none() {
            return;
        }
        #[allow(clippy::disallowed_methods, reason = "a test's own child")]
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("61.5")
            .spawn()
            .unwrap();
        println!("child {}", child.id());
        let _ = child.wait();
    }

    /// Its first line that starts with "child", as the id that follows.
    async fn child_of(process: &mut tokio::process::Child) -> i32 {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        loop {
            let line = lines.next_line().await.unwrap().expect("a child");
            if let Some((_, id)) = line.split_once("child ") {
                return id.trim().parse().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn given_real_processes_should_end_the_engine_and_its_child_and_no_shell() {
        let dir = tempfile::tempdir().unwrap();
        let (kits, run) = (dir.path().join("sim"), dir.path().join("run/1"));
        std::fs::create_dir_all(kits.join("v1")).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        let node = kits.join("v1").join(super::super::kit::node_name());
        std::fs::copy(std::env::current_exe().unwrap(), &node).unwrap();
        let start = |mut command: Command| {
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        };
        let engine = |run: &Path| {
            let mut command = Command::new(&node);
            command
                .args([
                    "--exact",
                    "sim::procs::tests::an_engine_idles",
                    "--nocapture",
                ])
                .arg(run)
                .env("PU_TEST_ENGINE", "1");
            start(command)
        };
        let mut shell = Command::new("/bin/sh");
        shell
            .args(["-c", "sleep 61.5 & echo child $!; wait", "sh"])
            .arg(&run);
        let (mut ours, mut shell) = (engine(&run), start(shell));
        let mut sibling = engine(&dir.path().join("run/10"));
        let child = child_of(&mut ours).await;
        let others = [child_of(&mut shell).await, child_of(&mut sibling).await];

        let engines = Engines {
            kits,
            run,
            daemon: None,
        };
        assert_eq!(sweep(engines).await, 2);
        let ended = tokio::time::timeout(Duration::from_secs(5), ours.wait()).await;
        assert!(!ended.unwrap().unwrap().success());
        let runs = |id| nix::sys::signal::kill(nix::unistd::Pid::from_raw(id), None).is_ok();
        for _ in 0..100 {
            if !runs(child) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!runs(child));
        assert!(shell.try_wait().unwrap().is_none());
        assert!(sibling.try_wait().unwrap().is_none());
        assert!(others.into_iter().all(runs));
        for id in others {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }

    #[tokio::test]
    async fn given_a_tool_should_return_what_it_says_and_stop_waiting_in_time() {
        let shell = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(script);
            command
        };
        let second = Duration::from_secs(1);
        let output = run(shell("echo out; echo why >&2; exit 3"), second * 10)
            .await
            .unwrap();
        assert_eq!((output.ok, output.text().trim()), (false, "out"));
        assert_eq!(output.complaint(), "why");
        let slow = run(shell("sleep 30"), Duration::from_millis(50)).await;
        assert_eq!(slow.err().unwrap().code, "SIM_TIMEOUT");
        // What it leaves running does not keep the answer waiting.
        let left = run(shell("sleep 5 & echo done"), second * 4).await.unwrap();
        assert_eq!(left.text().trim(), "done");
    }
}

//! The engines' processes: run with what they need, recorded so they die with the daemon,
//! and swept when one was left behind.
//!
//! Killing the process the daemon started is not enough. `agent-device` puts its own
//! daemon, `xcodebuild` and helpers in process groups of their own, and stopping it leaves
//! some running. But each carries this daemon's run folder on its command line, or was
//! started by one that does, so a sweep by that folder finds them and nobody else's.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{SimError, SimResult};
use crate::engine_state::{EngineState, ProcessIdentity};

/// A tool's output is read up to this much; the rest is thrown away.
const MOST_OUTPUT: u64 = 16 * 1024 * 1024;

/// Where the engines' processes are recorded as the daemon's own, so the guardian kills
/// them when the daemon dies without a chance to.
#[derive(Clone, Default)]
pub struct Owner(Arc<OnceLock<EngineState>>);

/// A recorded process. [`Owner::forget`] it once it has stopped.
#[derive(Debug, Default)]
pub struct Recorded(Option<String>);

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
            Ok(key) => Recorded(Some(key)),
            Err(error) => {
                tracing::warn!(%error, "a simulator engine is not recorded as the daemon's");
                Recorded(None)
            }
        }
    }

    pub async fn forget(&self, recorded: Recorded) {
        if let (Some(state), Some(key)) = (self.0.get(), recorded.0)
            && let Err(error) = state.forget_owned_process(&key).await
        {
            tracing::warn!(%error, "could not forget a simulator engine's record");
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
pub async fn run(mut command: Command, patience: Duration) -> SimResult<Output> {
    let program = Path::new(command.as_std().get_program())
        .file_name()
        .unwrap_or(OsStr::new("it"))
        .to_string_lossy()
        .into_owned();
    let failed = |error: std::io::Error| {
        SimError::new("SIM_FAILED", format!("could not run {program}: {error}"))
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(failed)?;
    let mut out = child.stdout.take().expect("piped").take(MOST_OUTPUT);
    let mut err = child.stderr.take().expect("piped").take(MOST_OUTPUT);
    let ran = async {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let status = {
            let read = async {
                let _ = tokio::join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr));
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

fn processes() -> System {
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    system
}

/// Kills every process that names `folder` on its command line, `also`, and everything
/// those started. Returns how many.
pub async fn sweep(folder: PathBuf, also: Vec<Recognised>) -> usize {
    tokio::task::spawn_blocking(move || sweep_now(&folder, &also))
        .await
        .unwrap_or(0)
}

/// A process known by its id and by something its command line has to contain: the id
/// alone may be another's by now.
#[derive(Debug, Clone)]
pub struct Recognised {
    pub pid: Option<u32>,
    pub names: String,
}

fn sweep_now(folder: &Path, also: &[Recognised]) -> usize {
    if folder.as_os_str().is_empty() {
        return 0;
    }
    // A path of its own, or an option's value. Not one merely mentioned: an agent's prompt
    // is on its command line too.
    let within = |arg: &OsStr| {
        let arg = arg.to_string_lossy();
        let value = arg.split_once('=').map_or("", |(_, value)| value);
        Path::new(&*arg).starts_with(folder) || Path::new(value).starts_with(folder)
    };
    let system = processes();
    let us = Pid::from_u32(std::process::id());
    let says = |pid: Pid, what: &str| {
        system.process(pid).is_some_and(|process| {
            process
                .cmd()
                .iter()
                .any(|arg| arg.to_string_lossy().contains(what))
        })
    };
    let mut doomed: HashSet<Pid> = system
        .processes()
        .keys()
        .copied()
        .filter(|pid| {
            system
                .process(*pid)
                .is_some_and(|p| p.cmd().iter().any(|arg| within(arg)))
                || also.iter().any(|known| {
                    known.pid.is_none_or(|id| Pid::from_u32(id) == *pid) && says(*pid, &known.names)
                })
        })
        .collect();
    // And their children, however deep.
    loop {
        let children: Vec<Pid> = system
            .processes()
            .iter()
            .filter(|(pid, process)| {
                !doomed.contains(pid) && process.parent().is_some_and(|p| doomed.contains(&p))
            })
            .map(|(pid, _)| *pid)
            .collect();
        if children.is_empty() {
            break;
        }
        doomed.extend(children);
    }
    doomed.remove(&us);
    doomed
        .iter()
        .filter(|pid| system.process(**pid).is_some_and(|process| process.kill()))
        .count()
}

/// What tells one boot of a simulator from another: its first process. `marks` are texts
/// that process's command line contains, answered in the same order.
pub async fn boots(marks: Vec<[String; 2]>) -> Vec<Option<String>> {
    if marks.is_empty() {
        return Vec::new();
    }
    let count = marks.len();
    tokio::task::spawn_blocking(move || {
        let system = processes();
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

    fn sleeper(script: &str, arg: &Path) -> tokio::process::Child {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .arg("sh")
            .arg(arg)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn given_processes_of_a_run_folder_should_kill_them_their_children_and_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, theirs) = (dir.path().join("mine"), dir.path().join("theirs"));
        // The child names nothing; it is found through its parent.
        let mut ours = sleeper("sleep 61.5 & echo $!; wait", &mine);
        let mut other = sleeper("sleep 61.5 & echo $!; wait", &theirs);
        // An agent told about the folder is no engine.
        let prompt = format!("look into {}", mine.display());
        let mut told = sleeper("sleep 61.5 & wait", Path::new(&prompt));
        let mut line = String::new();
        let mut out = tokio::io::BufReader::new(ours.stdout.take().unwrap());
        tokio::io::AsyncBufReadExt::read_line(&mut out, &mut line)
            .await
            .unwrap();
        let child: i32 = line.trim().parse().unwrap();
        assert_eq!(sweep(mine, Vec::new()).await, 2);
        let ended = tokio::time::timeout(Duration::from_secs(5), ours.wait()).await;
        assert!(!ended.unwrap().unwrap().success());
        let gone = || nix::sys::signal::kill(nix::unistd::Pid::from_raw(child), None).is_err();
        for _ in 0..100 {
            if gone() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone());
        assert!(other.try_wait().unwrap().is_none());
        assert!(told.try_wait().unwrap().is_none());
        assert_eq!(sweep(PathBuf::from(prompt), Vec::new()).await, 2);
        let _ = told.wait().await;
        assert_eq!(sweep(theirs, Vec::new()).await, 2);
        let _ = other.wait().await;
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

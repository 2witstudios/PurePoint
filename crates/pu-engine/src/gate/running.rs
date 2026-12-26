//! The checks this daemon is running. A check belongs to the daemon, and one
//! that a chat's trigger runs belongs to its chat too: when either stops, or
//! the check itself ends, everything the check started is killed.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use super::output::Output;
use super::{CheckRun, GateShell, gate_shell};
use crate::callers::{Callers, Registered};
use crate::engine_state::{EngineState, ProcessIdentity};
use crate::principal::Principal;

#[derive(Clone, Default)]
pub struct RunningChecks(Arc<Shared>);

#[derive(Default)]
struct Shared {
    trees: Mutex<Trees>,
    /// Where each check is recorded, so that the guardian kills it when the
    /// daemon dies without stopping it.
    owner: OnceLock<EngineState>,
    callers: Arc<Callers>,
}

#[derive(Default)]
struct Trees {
    closed: bool,
    /// The chats that may start no check for now.
    held: HashSet<String>,
    next: u64,
    running: HashMap<u64, Tree>,
}

/// Whom a check is run for.
#[derive(Clone, Copy)]
pub(crate) struct Whose<'a> {
    /// Whose word it acts on.
    pub caller: &'a Principal,
    /// The chat it stops with, for one that a trigger runs.
    pub chat: Option<&'a str>,
}

#[cfg(test)]
impl<'a> Whose<'a> {
    pub fn persons(chat: Option<&'a str>) -> Self {
        let caller = &Principal::Local;
        Self { caller, chat }
    }
}

struct Tree {
    chat: Option<String>,
    pid: u32,
    _registered: Registered,
    /// Tells its children from those of a process that has its ID later.
    #[cfg(windows)]
    created: Option<u64>,
    stopped: bool,
}

impl RunningChecks {
    fn trees(&self) -> MutexGuard<'_, Trees> {
        self.0.trees.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unlist(&self, key: u64) -> Option<Tree> {
        self.trees().running.remove(&key)
    }

    /// Record every check started from now on in `state`.
    pub(crate) fn record_in(&self, state: EngineState) {
        let _ = self.0.owner.set(state);
    }

    /// These checks' own processes are registered in `callers`.
    pub(crate) fn known_to(callers: Arc<Callers>) -> Self {
        Self(Arc::new(Shared {
            callers,
            ..Shared::default()
        }))
    }

    /// Start `command` in the machine's check shell with exactly `env`, plus
    /// what a Git hook passes on.
    pub(crate) fn start(
        &self,
        whose: Whose<'_>,
        command: &str,
        cwd: &Path,
        env: &[(String, String)],
        hook_env: &[(&str, &OsStr)],
    ) -> io::Result<RunningCheck> {
        self.start_in(gate_shell(), whose, command, cwd, env, hook_env)
    }

    /// [`Self::start`], in `shell`.
    pub(super) fn start_in(
        &self,
        shell: &GateShell,
        whose: Whose<'_>,
        command: &str,
        cwd: &Path,
        env: &[(String, String)],
        hook_env: &[(&str, &OsStr)],
    ) -> io::Result<RunningCheck> {
        let Whose { caller, chat } = whose;
        let (output, writer) = Output::capture()?;
        let mut child = shell.command(command);
        child
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)))
            .envs(self.0.callers.environment(caller))
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .kill_on_drop(true);
        crate::git::clear_hook_git_env(&mut child);
        for name in [
            "PU_GIT_HOOK",
            "PU_GIT_PUSH_UPDATES_FILE",
            "PU_GIT_REMOTE_NAME",
        ] {
            child.env_remove(name);
        }
        if !hook_env.is_empty() {
            child.env("GIT_OPTIONAL_LOCKS", "0");
            child.envs(hook_env.iter().copied());
        }
        // Its own session, so killing its group reaches everything it started.
        #[cfg(unix)]
        // SAFETY: setsid(2) is async-signal-safe.
        unsafe {
            child.pre_exec(|| nix::unistd::setsid().map(drop).map_err(io::Error::from));
        }
        // Started and listed under one lock, so `close` can't miss it,
        // nor `stop` after `hold`.
        let mut trees = self.trees();
        if trees.closed {
            return Err(io::Error::other("the daemon is stopping"));
        }
        if chat.is_some_and(|chat| trees.held.contains(chat)) {
            return Err(io::Error::other("the chat's worktree is being deleted"));
        }
        let child = child.spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("the check has no process ID"))?;
        let key = trees.next;
        trees.next += 1;
        trees.running.insert(
            key,
            Tree {
                chat: chat.map(str::to_owned),
                pid,
                _registered: self.0.callers.register(pid, caller),
                #[cfg(windows)]
                created: child
                    .raw_handle()
                    .and_then(crate::pty_manager::process_creation_time),
                stopped: false,
            },
        );
        drop(trees);
        Ok(RunningCheck {
            listed: Listed {
                checks: self.clone(),
                key,
                record: None,
            },
            child,
            output,
        })
    }

    /// Start no check for these chats until the hold is dropped.
    pub(crate) fn hold(&self, chats: &[String]) -> Held {
        self.trees().held.extend(chats.iter().cloned());
        Held {
            checks: self.clone(),
            chats: chats.to_vec(),
        }
    }

    pub(crate) fn is_held(&self, chat: &str) -> bool {
        self.trees().held.contains(chat)
    }

    /// Kill the checks these chats' triggers are running.
    pub(crate) async fn stop(&self, chats: &[String]) {
        self.kill(|tree| tree.chat.as_ref().is_some_and(|chat| chats.contains(chat)))
            .await;
    }

    /// The daemon is stopping: kill every check, and start no more.
    pub(crate) async fn close(&self) {
        self.trees().closed = true;
        self.kill(|_| true).await;
    }

    async fn kill(&self, which: impl Fn(&Tree) -> bool) {
        #[cfg(windows)]
        let mut kills = tokio::task::JoinSet::new();
        {
            let mut trees = self.trees();
            for tree in trees.running.values_mut().filter(|tree| which(tree)) {
                tree.stopped = true;
                let pid = tree.pid;
                // Under the lock, so a check that ends now keeps its ID.
                #[cfg(unix)]
                kill_tree(pid);
                #[cfg(windows)]
                kills.spawn_blocking(move || kill_tree(pid));
            }
        }
        #[cfg(windows)]
        while kills.join_next().await.is_some() {}
    }
}

/// Keeps chats from starting checks until it is dropped.
#[must_use]
pub(crate) struct Held {
    checks: RunningChecks,
    chats: Vec<String>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut trees = self.checks.trees();
        for chat in &self.chats {
            trees.held.remove(chat);
        }
    }
}

/// Kill a check and everything it started. Blocks on Windows.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        let group = nix::unistd::Pid::from_raw(pid);
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
    }
    #[cfg(windows)]
    crate::pty_manager::stop_process_tree(pid);
}

/// Kill what a check that has just ended left running.
async fn kill_left_over(tree: &Tree) {
    // Its group keeps its ID for as long as anything is in it.
    #[cfg(unix)]
    kill_tree(tree.pid);
    #[cfg(windows)]
    if let Some(created) = tree.created {
        let pid = tree.pid;
        let stop = move || crate::pty_manager::stop_descendants(pid, created);
        let _ = tokio::task::spawn_blocking(stop).await;
    }
}

/// A check that was started. Dropping it kills everything it started.
pub(crate) struct RunningCheck {
    // Before the child, so on a drop the tree is killed while the child still
    // holds its process ID.
    listed: Listed,
    child: tokio::process::Child,
    output: Output,
}

impl RunningCheck {
    /// Wait for it to end, and kill it at `timeout`.
    pub(crate) async fn finish(mut self, timeout: Duration) -> io::Result<CheckRun> {
        let (checks, key) = (self.listed.checks.clone(), self.listed.key);
        let ended = async {
            let status = tokio::time::timeout(timeout, self.child.wait()).await;
            // At once: another process can have its ID now.
            let tree = status.is_ok().then(|| checks.unlist(key)).flatten();
            if let Some(tree) = &tree {
                kill_left_over(tree).await;
            }
            (status, tree)
        };
        let ((status, tree), ()) = tokio::join!(ended, self.listed.record());
        let timed_out = status.is_err();
        drop(self.listed);
        if timed_out {
            self.child.wait().await?;
        }
        Ok(CheckRun {
            exit_code: status.ok().transpose()?.and_then(|status| status.code()),
            timed_out,
            stopped: tree.is_some_and(|tree| tree.stopped),
            output: self.output.end().await,
        })
    }
}

/// A check's place in the list, killed on drop if it is still there.
struct Listed {
    checks: RunningChecks,
    key: u64,
    record: Option<String>,
}

impl Listed {
    async fn record(&mut self) {
        let pid = self
            .checks
            .trees()
            .running
            .get(&self.key)
            .map(|tree| tree.pid);
        let (Some(state), Some(pid)) = (self.checks.0.owner.get(), pid) else {
            return;
        };
        // None when it has already ended.
        let Some(identity) = ProcessIdentity::capture_leader(pid).await else {
            return;
        };
        match state.record_owned_process("check", &identity).await {
            Ok(key) => self.record = Some(key),
            Err(error) => tracing::warn!(%error, "could not record a check's process"),
        }
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        if let Some(tree) = self.checks.unlist(self.key) {
            #[cfg(unix)]
            kill_tree(tree.pid);
            // It blocks, and this may run on the runtime.
            #[cfg(windows)]
            std::thread::spawn(move || kill_tree(tree.pid));
        }
        if let (Some(state), Some(key)) = (self.checks.0.owner.get().cloned(), self.record.take())
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                if let Err(error) = state.forget_owned_process(&key).await {
                    tracing::warn!(%error, "could not forget a check's process record");
                }
            });
        }
    }
}

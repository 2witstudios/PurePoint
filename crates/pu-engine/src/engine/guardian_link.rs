//! The daemon's side of the run guardian (C14): start it before any launch,
//! record its pid, and watch it. If it dies while the daemon lives, the
//! daemon restarts it once and refuses new launches with `GUARDIAN_DOWN`
//! until it is back; runs already going keep running.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use super::Engine;

/// Whether launches need a guardian, and whether it is running.
#[derive(Default)]
pub(crate) struct GuardianLink {
    required: AtomicBool,
    down: AtomicBool,
    /// This incarnation's delegated cgroup base, when runs get leaves (C14,
    /// mechanism `cgroup`; Linux with a delegated cgroup v2 only).
    #[cfg(unix)]
    pub(super) delegation: std::sync::OnceLock<crate::guardian::cgroup::Delegation>,
}

impl GuardianLink {
    /// True when runs need a guardian and it is not running.
    pub(crate) fn is_down(&self) -> bool {
        self.required.load(Ordering::Acquire) && self.down.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn set_for_test(&self, required: bool, down: bool) {
        self.required.store(required, Ordering::Release);
        self.down.store(down, Ordering::Release);
    }
}

#[cfg(unix)]
impl Engine {
    /// Start the guardian for this incarnation and supervise it.
    pub(super) async fn start_guardian(&self, engine_exe: std::path::PathBuf) {
        let Some(state) = self.engine_state().cloned() else {
            return;
        };
        let link = std::sync::Arc::clone(&self.guardian);
        link.required.store(true, Ordering::Release);
        let args = crate::guardian::Args {
            daemon_pid: std::process::id(),
            database: state.path().to_path_buf(),
            incarnation_id: state.incarnation().incarnation_id.clone(),
        };
        let spawn = move || {
            tokio::process::Command::from(pu_core::process::command(&engine_exe))
                .args(args.to_command_line())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .kill_on_drop(false)
                .spawn()
        };
        let mut child = match spawn() {
            Ok(child) => child,
            Err(error) => {
                link.down.store(true, Ordering::Release);
                tracing::error!(%error, "could not start the run guardian; launches are refused");
                return;
            }
        };
        record_pid(&state, child.id()).await;
        link.down.store(false, Ordering::Release);
        tokio::spawn(async move {
            let mut restarted = false;
            loop {
                let status = child.wait().await;
                link.down.store(true, Ordering::Release);
                if restarted {
                    tracing::error!(?status, "the run guardian died again; launches are refused");
                    return;
                }
                // MESH-ISSUE.19 (deferred, P0 gate A8): the restarted guardian
                // starts with no memory of the members this one saw, so on
                // macOS a `setsid` descendant whose parent exited before the
                // restart cannot be reached by later scans. Fix: persist known
                // members (`owned_processes` or a sibling table).
                tracing::warn!(?status, "the run guardian died; restarting it once");
                restarted = true;
                match spawn() {
                    Ok(next) => {
                        child = next;
                        record_pid(&state, child.id()).await;
                        link.down.store(false, Ordering::Release);
                    }
                    Err(error) => {
                        tracing::error!(%error, "could not restart the run guardian; launches are refused");
                        return;
                    }
                }
            }
        });
    }
}

#[cfg(unix)]
async fn record_pid(state: &crate::engine_state::EngineState, pid: Option<u32>) {
    if let Some(pid) = pid
        && let Err(error) = state.set_guardian_pid(pid).await
    {
        tracing::warn!(%error, "could not record the guardian's pid");
    }
}

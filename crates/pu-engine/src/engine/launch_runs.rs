//! Durable launches (C12) for the engine's PTY agents.
//!
//! A launch takes a [`RunGuard`] before anything is created. Each step commits
//! before the next starts: accepted (capacity reserved), the worktree recorded,
//! starting, then running with the process identity. The guard watches for the
//! exit and records it, releasing the reservation. A launch that returns early
//! drops its guard unsettled, which records the run as `failed`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use pu_core::protocol::{AgentRunState, Response};
use sha2::{Digest as _, Sha256};

use super::Engine;
use crate::engine_state::{
    EngineState, Launch, LaunchAccepted, Limits, ProcessIdentity, ReconcileReport, RunRecord,
    RunSweeper, StateError, SweepOutcome, WorktreeOutcome,
};

use crate::engine_state::RUN_ID_ENV;

type RunStates = Arc<std::sync::Mutex<HashMap<String, AgentRunState>>>;

/// The lifetime mechanism of a daemon started without the guardian
/// ([`Engine::init_engine_state`], used by tests and embedders): Windows agents
/// still run in a kill-on-close job object; elsewhere nothing keeps a run from
/// outliving the daemon, and status says so. The daemon itself starts with
/// [`Engine::init_engine_state_guarded`].
pub(crate) fn lifetime_mechanism() -> &'static str {
    if cfg!(windows) { "job" } else { "none" }
}

/// The cgroup base for `incarnation_id` under the delegated cgroup `own`, and
/// the lifetime mechanism to record: `cgroup` only once the base exists,
/// otherwise `tree-sweep` (P0 gate C5).
#[cfg(unix)]
pub(crate) fn choose_lifetime(
    own: Option<std::path::PathBuf>,
    incarnation_id: &str,
) -> (Option<crate::guardian::cgroup::Delegation>, &'static str) {
    use crate::guardian::cgroup;
    let delegation = own.and_then(
        |own| match cgroup::Delegation::create(&own, incarnation_id) {
            Ok(delegation) => Some(delegation),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not create this daemon's cgroup base; runs fall back to tree-sweep"
                );
                None
            }
        },
    );
    let mechanism = if delegation.is_some() {
        cgroup::MECHANISM
    } else {
        "tree-sweep"
    };
    (delegation, mechanism)
}

fn state_error(error: &StateError) -> Response {
    Response::Error {
        code: error.code().unwrap_or("STATE_ERROR").into(),
        message: error.to_string(),
        detail: None,
    }
}

impl Engine {
    /// Open `<home>/engine.db` (`home` is the daemon's state directory,
    /// [`crate::engine_state::state_dir_for_socket`]), settle runs earlier daemons left behind
    /// (C12), and load each agent's run for status. Call before the daemon
    /// admits any request.
    pub async fn init_engine_state(&self, home: &Path) -> Result<ReconcileReport, StateError> {
        self.init_engine_state_with(home, Limits::default()).await
    }

    /// The default daemon's start: like [`Engine::init_engine_state`] with the
    /// configured [`Limits`], and on
    /// Unix every run is guarded by `pu-engine guardian` (`engine_exe`),
    /// started before any launch is admitted (C14, mechanism `tree-sweep`).
    pub async fn init_engine_state_guarded(
        &self,
        home: &Path,
        engine_exe: std::path::PathBuf,
    ) -> Result<ReconcileReport, StateError> {
        #[cfg(unix)]
        {
            let incarnation_id = crate::engine_state::new_id("i");
            let (delegation, mechanism) =
                choose_lifetime(crate::guardian::cgroup::delegated(), &incarnation_id);
            let report = match self
                .open_engine_state(home, Limits::configured(), mechanism, Some(incarnation_id))
                .await
            {
                Ok(report) => report,
                Err(error) => {
                    if let Some(delegation) = &delegation {
                        let _ = std::fs::remove_dir(delegation.base());
                    }
                    return Err(error);
                }
            };
            if let Some(delegation) = delegation {
                let _ = self.guardian.delegation.set(delegation);
            }
            self.start_guardian(engine_exe).await;
            Ok(report)
        }
        #[cfg(not(unix))]
        {
            let _ = engine_exe;
            self.init_engine_state_with(home, Limits::configured())
                .await
        }
    }

    pub(crate) async fn init_engine_state_with(
        &self,
        home: &Path,
        limits: Limits,
    ) -> Result<ReconcileReport, StateError> {
        self.open_engine_state(home, limits, lifetime_mechanism(), None)
            .await
    }

    async fn open_engine_state(
        &self,
        home: &Path,
        limits: Limits,
        mechanism: &str,
        incarnation_id: Option<String>,
    ) -> Result<ReconcileReport, StateError> {
        let incarnation_id = incarnation_id.unwrap_or_else(|| crate::engine_state::new_id("i"));
        let state = EngineState::open_as(home, incarnation_id, mechanism, None, limits)?;
        let report = state.reconcile(Arc::new(LocalSweeper)).await?;
        state.settle_unanswered_launches().await?;
        // Cgroup bases earlier incarnations of this state left behind, with
        // whatever their leaves still hold (P0 gate A2).
        #[cfg(unix)]
        if let Some(own) = crate::guardian::cgroup::own_dir() {
            let earlier = state.incarnation_ids().await?;
            let current = state.incarnation().incarnation_id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                use crate::guardian::cgroup;
                for id in cgroup::bases_under(&own) {
                    if id != current && earlier.contains(&id) {
                        let deadline = std::time::Instant::now() + crate::guardian::SWEEP_DEADLINE;
                        if !cgroup::kill_base(&cgroup::base_of(&own, &id), deadline) {
                            tracing::warn!(incarnation = %id, "a dead incarnation's cgroup base was not emptied");
                        }
                    }
                }
            })
            .await;
        }
        let current = state.current_runs().await?;
        {
            let mut states = self.run_states.lock().unwrap_or_else(|e| e.into_inner());
            for run in current {
                states.insert(
                    run.agent_id,
                    AgentRunState {
                        run_id: run.run_id,
                        control_epoch: Some(run.control_epoch),
                        session_revision: Some(run.session_revision),
                        lifecycle: Some(run.lifecycle),
                        lifetime_mechanism: run.lifetime_mechanism,
                    },
                );
            }
        }
        self.checks.record_in(state.clone());
        self.roles.open(state.clone()).await?;
        let _ = self.engine_state.set(state);
        Ok(report)
    }

    pub fn engine_state(&self) -> Option<&EngineState> {
        self.engine_state.get()
    }

    /// The agent's run and control state for status; empty when unknown.
    pub(super) fn run_state(&self, agent_id: &str) -> AgentRunState {
        self.run_states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
    }

    /// C12 step 1 for a local launch of `agent_id`. `Ok(None)` when the daemon
    /// keeps no durable state; `CAPACITY` when `max_runs` runs are live.
    pub(super) async fn accept_run(
        &self,
        subject: crate::callers::Subject,
        kind: &str,
        source_commit: Option<String>,
    ) -> Result<Option<RunGuard>, Response> {
        match self.run_launcher() {
            Some(launcher) => launcher
                .accept(subject, kind, source_commit)
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    /// `RecoverRun` (C12, Rev 2.2.3): settle `agent_id`'s `unknown` runs
    /// with the same sweep restart reconciliation uses (C14).
    pub(super) async fn handle_recover_run(
        &self,
        agent_id: &str,
        mark_interrupted: bool,
    ) -> Response {
        let Some(state) = self.engine_state.get() else {
            return Response::Error {
                code: "STATE_ERROR".into(),
                message: "this daemon keeps no run state".into(),
                detail: None,
            };
        };
        let outcomes = match state
            .recover(agent_id, mark_interrupted, Arc::new(LocalSweeper))
            .await
        {
            Ok(outcomes) => outcomes,
            Err(error) => return state_error(&error),
        };
        let runs = outcomes
            .into_iter()
            .map(|(run_id, outcome, released)| {
                let lifecycle = if released { "interrupted" } else { "unknown" };
                mirror(&self.run_states, agent_id, &run_id, lifecycle, None);
                let (sweep, detail) = match outcome {
                    SweepOutcome::Confirmed => ("confirmed", None),
                    SweepOutcome::Uncertain(why) => ("uncertain", Some(why)),
                };
                pu_core::protocol::RecoveredRun {
                    run_id,
                    sweep: sweep.into(),
                    detail,
                    lifecycle: lifecycle.into(),
                }
            })
            .collect();
        Response::RecoverRunResult {
            agent_id: agent_id.into(),
            runs,
        }
    }

    /// What a launch outside the engine (a chat's host process) needs to
    /// become a run; `None` when the daemon keeps no durable state.
    pub(crate) fn run_launcher(&self) -> Option<RunLauncher> {
        Some(RunLauncher {
            state: self.engine_state.get()?.clone(),
            run_states: Arc::clone(&self.run_states),
            guardian: Arc::clone(&self.guardian),
            shutdown_killed: Arc::clone(&self.shutdown_killed),
            callers: Arc::clone(&self.callers),
        })
    }
}

/// Accepts runs (C12) for one daemon incarnation, for the engine's PTY agents
/// and for chats' host processes alike.
#[derive(Clone)]
pub(crate) struct RunLauncher {
    state: EngineState,
    run_states: RunStates,
    guardian: Arc<super::guardian_link::GuardianLink>,
    shutdown_killed: Arc<std::sync::Mutex<HashSet<u32>>>,
    callers: Arc<crate::callers::Callers>,
}

impl RunLauncher {
    /// C12 step 1: reserve capacity and record the run as accepted.
    /// `CAPACITY` when `max_runs` runs are live, `GUARDIAN_DOWN` while the
    /// guardian is down.
    pub(crate) async fn accept(
        &self,
        subject: crate::callers::Subject,
        kind: &str,
        source_commit: Option<String>,
    ) -> Result<RunGuard, Response> {
        let agent_id = subject.agent_id.clone();
        let state = &self.state;
        if self.guardian.is_down() {
            return Err(Response::Error {
                code: crate::engine_state::codes::GUARDIAN_DOWN.into(),
                message: "the run guardian is not running, so a new run could outlive \
                          the daemon; existing runs keep running"
                    .into(),
                detail: None,
            });
        }
        let digest = hex(&Sha256::digest(format!("{kind}\n{agent_id}")));
        let accepted = state
            .accept_launch(Launch {
                principal: "local".into(),
                op_id: None,
                kind: kind.into(),
                payload_digest: digest,
                window_id: None,
                agent_id: agent_id.clone(),
                source_commit,
            })
            .await
            .map_err(|error| state_error(&error))?;
        let LaunchAccepted::New { run_id, .. } = accepted else {
            return Err(Response::Error {
                code: "STATE_ERROR".into(),
                message: format!("launch of {agent_id} matched an earlier operation"),
                detail: None,
            });
        };
        #[cfg(unix)]
        let leaf = self
            .guardian
            .delegation
            .get()
            .map(|delegation| delegation.leaf(&run_id));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut guard = RunGuard {
            state: state.clone(),
            run_states: Arc::clone(&self.run_states),
            callers: Arc::clone(&self.callers),
            agent_id,
            run_id,
            settled: false,
            failure: "launch_failed".into(),
            #[cfg(unix)]
            leaf: None,
        };
        #[cfg(unix)]
        match leaf {
            Some(Ok(leaf)) => {
                guard.leaf = Some((leaf.dir, Arc::new(leaf.procs)));
            }
            // Dropping the guard records the run as failed.
            Some(Err(error)) => {
                return Err(Response::Error {
                    code: "SPAWN_FAILED".into(),
                    message: format!("could not create the run's cgroup: {error}"),
                    detail: None,
                });
            }
            None => {}
        }
        self.callers.accepted(&guard.run_id, subject);
        guard.mirror("accepted", true);
        Ok(guard)
    }

    /// The set a process's pid goes into when the daemon stops it on its way
    /// down, so its run is recorded `interrupted` rather than `exited`.
    pub(crate) fn shutdown_killed(&self) -> Arc<std::sync::Mutex<HashSet<u32>>> {
        Arc::clone(&self.shutdown_killed)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One launch's run, from acceptance until it is running (then its exit is
/// watched) or it is dropped unsettled (then it is recorded `failed`).
pub(crate) struct RunGuard {
    state: EngineState,
    run_states: RunStates,
    callers: Arc<crate::callers::Callers>,
    agent_id: String,
    run_id: String,
    settled: bool,
    /// Why the launch failed, recorded when the guard drops unsettled.
    failure: String,
    /// The run's cgroup leaf and its open `cgroup.procs` (mechanism `cgroup`).
    #[cfg(unix)]
    leaf: Option<(std::path::PathBuf, Arc<std::fs::File>)>,
}

impl RunGuard {
    pub(crate) fn run_id(&self) -> &str {
        &self.run_id
    }

    /// The run's `cgroup.procs` for the child to join before exec, if the run
    /// has a cgroup leaf (C14).
    pub(crate) fn cgroup_procs(&self) -> Option<Arc<std::fs::File>> {
        #[cfg(unix)]
        {
            self.leaf.as_ref().map(|(_, procs)| Arc::clone(procs))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    #[cfg(unix)]
    fn leaf_dir(&self) -> Option<std::path::PathBuf> {
        self.leaf.as_ref().map(|(dir, _)| dir.clone())
    }

    #[cfg(not(unix))]
    fn leaf_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Give the launched process its `PU_RUN_ID`.
    pub(crate) fn set_env(&self, env: &mut Vec<(String, String)>) {
        env.retain(|(key, _)| key != RUN_ID_ENV);
        env.push((RUN_ID_ENV.into(), self.run_id.clone()));
    }

    fn mirror(&self, lifecycle: &str, new_run: bool) {
        mirror(
            &self.run_states,
            &self.agent_id,
            &self.run_id,
            lifecycle,
            new_run.then(|| self.state.incarnation().lifetime_mechanism.clone()),
        );
    }

    /// C12 step 2: record the worktree before creating it.
    pub(super) async fn record_worktree(&self, path: &str) -> Result<(), Response> {
        self.state
            .record_worktree(&self.run_id, path)
            .await
            .map_err(|error| state_error(&error))
    }

    /// C12 step 3: before the process is created.
    pub(crate) async fn starting(&self) -> Result<(), Response> {
        self.state
            .mark_starting(&self.run_id)
            .await
            .map_err(|error| state_error(&error))?;
        self.mirror("starting", false);
        Ok(())
    }

    /// A credential for the agent of this run (C2).
    pub(crate) fn credential(&self) -> Option<pu_core::protocol::Credential> {
        self.callers.credential(&self.run_id)
    }

    /// The agent has PurePoint's tools without a credential.
    pub(super) fn with_tools(&self) {
        self.callers.given_tools(&self.run_id);
    }

    /// The process `pid`, which the daemon started for the agent beside its
    /// own, is the agent's too for as long as what this returns is kept.
    pub(super) fn also(&self, pid: u32) -> Option<crate::callers::Registered> {
        self.callers.register_for(&self.run_id, pid)
    }

    /// The agent goes without the tools [`Self::credential`] was for.
    pub(crate) fn without_tools(&self) {
        self.callers.forget_credential(&self.run_id);
    }

    /// C12 step 4: the process exists. Records its identity, then watches for
    /// its exit (step 6). A process that is already gone is recorded as exited.
    pub(crate) async fn running(
        mut self,
        pid: u32,
        exit_rx: tokio::sync::watch::Receiver<Option<i32>>,
        shutdown_killed: Arc<std::sync::Mutex<HashSet<u32>>>,
    ) -> Result<(), Response> {
        // Before anything is awaited: what it asks the daemon for waits.
        self.callers.started(&self.run_id, pid);
        let (state, run_states) = (self.state.clone(), Arc::clone(&self.run_states));
        let (agent_id, run_id) = (self.agent_id.clone(), self.run_id.clone());
        match ProcessIdentity::capture_leader(pid).await {
            Some(identity) => {
                // Learn the run's members while its root lives, so they
                // can be swept when it exits (C14 Rev 2.2.6, P0 gate A2).
                #[cfg(unix)]
                if let ProcessIdentity::Unix {
                    pid, start_time, ..
                } = &identity
                {
                    let (run_id, root) = (run_id.clone(), (*pid, *start_time));
                    let _ = tokio::task::spawn_blocking(move || {
                        crate::guardian::tracker::track(&run_id, root)
                    })
                    .await;
                }
                // Settled only once `running` commits: otherwise the run is
                // recorded `failed` with the pid the caller kills, and its
                // capacity is released (P0 gate A3).
                if let Err(error) = state.mark_running(&run_id, identity).await {
                    self.failure = format!("could not record running (pid {pid}, killed): {error}");
                    return Err(state_error(&error));
                }
                self.mirror("running", false);
            }
            None => {
                tracing::warn!(%agent_id, %run_id, pid, "run's process was gone before it was identified");
                #[cfg(unix)]
                {
                    let run_id = run_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        crate::guardian::tracker::track_left_by(&run_id, pid)
                    })
                    .await;
                }
            }
        }
        self.settled = true;
        let leaf = self.leaf_dir();
        let callers = Arc::clone(&self.callers);
        tokio::spawn(watch_exit(
            RunExit {
                state,
                run_states,
                callers,
                agent_id,
                run_id,
                leaf,
            },
            pid,
            exit_rx,
            shutdown_killed,
        ));
        Ok(())
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        self.callers.ended(&self.run_id, HashSet::new());
        self.mirror("failed", false);
        if let Some(dir) = self.leaf_dir() {
            let _ = std::fs::remove_dir(dir);
        }
        let (state, run_id) = (self.state.clone(), self.run_id.clone());
        let failure = std::mem::take(&mut self.failure);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = state.mark_failed(&run_id, &failure).await {
                    tracing::warn!(%run_id, %error, "could not record the failed launch");
                }
            });
        }
    }
}

fn mirror(
    run_states: &RunStates,
    agent_id: &str,
    run_id: &str,
    lifecycle: &str,
    new_mechanism: Option<String>,
) {
    let mut states = run_states.lock().unwrap_or_else(|e| e.into_inner());
    let entry = states.entry(agent_id.to_string()).or_default();
    if let Some(mechanism) = new_mechanism {
        entry.run_id = Some(run_id.to_string());
        entry.lifetime_mechanism = Some(mechanism);
        entry.control_epoch.get_or_insert(0);
        entry.session_revision.get_or_insert(0);
    } else if entry.run_id.as_deref() != Some(run_id) {
        // A newer run of this agent has taken over; leave it alone.
        return;
    }
    entry.lifecycle = Some(lifecycle.to_string());
}

/// What [`watch_exit`] settles once the run's process exits.
struct RunExit {
    state: EngineState,
    run_states: RunStates,
    callers: Arc<crate::callers::Callers>,
    agent_id: String,
    run_id: String,
    /// The run's cgroup leaf, removed if empty.
    leaf: Option<std::path::PathBuf>,
}

/// C12 step 6. A process the daemon killed on its way down is `interrupted`;
/// any other exit is `exited` with its code.
async fn watch_exit(
    run: RunExit,
    pid: u32,
    mut exit_rx: tokio::sync::watch::Receiver<Option<i32>>,
    shutdown_killed: Arc<std::sync::Mutex<HashSet<u32>>>,
) {
    while exit_rx.borrow_and_update().is_none() {
        if exit_rx.changed().await.is_err() {
            break;
        }
    }
    let RunExit {
        state,
        run_states,
        callers,
        agent_id,
        run_id,
        leaf,
    } = run;
    let code = *exit_rx.borrow();
    // Before the run is settled and its capacity released: kill its cgroup
    // leaf and sweep the members learned while the root lived, so a
    // backgrounded or detached child does not outlive its run (C14 Rev
    // 2.2.6 for every run, P0 gate A2). An empty leaf is removed.
    #[cfg(unix)]
    {
        use crate::guardian::{sweep, tracker};
        callers.ending(&run_id, tracker::seen(&run_id));
        let run = run_id.clone();
        let left = tokio::task::spawn_blocking(move || {
            let mut tree = tracker::finish(&run).unwrap_or_else(|| sweep::RunTree::new(&run));
            tree.cgroup = leaf;
            crate::guardian::kill_runs(&[tree], sweep::current_uid(), &sweep::own_ids())
        })
        .await
        .unwrap_or_default();
        if !left.is_empty() {
            tracing::warn!(%run_id, left = left.len(), "processes of an exited run survived its sweep");
        }
        callers.ended(&run_id, left);
    }
    #[cfg(not(unix))]
    {
        let _ = leaf;
        callers.ended(&run_id, HashSet::new());
    }
    let killed_by_shutdown = shutdown_killed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&pid);
    let (result, lifecycle) = if killed_by_shutdown {
        (state.mark_interrupted(&run_id).await, "interrupted")
    } else {
        (
            state
                .mark_exited(&run_id, serde_json::json!({ "code": code }))
                .await,
            "exited",
        )
    };
    match result {
        Ok(_) => mirror(&run_states, &agent_id, &run_id, lifecycle, None),
        Err(error) => tracing::warn!(%agent_id, %run_id, %error, "could not record the run's exit"),
    }
}

/// Restart reconciliation's sweep (C14): the same sweep the guardian runs
/// when the daemon dies. On Unix it kills the run's tree, session, process
/// group and (where the platform shows other processes' environments) every
/// process carrying its `PU_RUN_ID`, then confirms none is left. On Windows the
/// dead daemon's kill-on-close job already ended the run.
struct LocalSweeper;

impl RunSweeper for LocalSweeper {
    fn sweep(&self, run: &RunRecord) -> SweepOutcome {
        sweep_run(run)
    }

    fn remove_worktree_if_pristine(&self, run: &RunRecord) -> WorktreeOutcome {
        let Some(path) = run.worktree_path.as_deref().map(Path::new) else {
            return WorktreeOutcome::Removed;
        };
        remove_pristine_worktree(path, run.source_commit.as_deref())
    }
}

#[cfg(unix)]
fn sweep_run(run: &RunRecord) -> SweepOutcome {
    use crate::guardian::{sweep, table};

    let mut tree = sweep::RunTree::new(run.run_id.clone());
    let recorded_cgroup = match &run.process_identity {
        Some(ProcessIdentity::Unix { cgroup, .. }) => cgroup.as_deref(),
        _ => None,
    };
    tree.cgroup =
        crate::guardian::cgroup::existing_leaf(recorded_cgroup, &run.incarnation_id, &run.run_id);
    match &run.process_identity {
        Some(ProcessIdentity::Unix {
            pid,
            start_time,
            pgid,
            sid,
            ..
        }) => {
            tree.root = Some((*pid, *start_time));
            tree.pgid = Some(*pgid);
            tree.sid = Some(*sid);
        }
        Some(ProcessIdentity::Windows { .. }) => {
            return SweepOutcome::Uncertain("the run was recorded on another platform".into());
        }
        // Started but never identified: only its leaf or its marker can
        // find it.
        None if tree.cgroup.is_none() && !table::ENVIRONMENT_READABLE => {
            return SweepOutcome::Uncertain(
                "no process was recorded for the run, and this platform cannot \
                 search other processes' environments for it"
                    .into(),
            );
        }
        None => {}
    }
    let leaf = tree.cgroup.clone();
    let left = crate::guardian::kill_runs(&[tree], sweep::current_uid(), &sweep::own_ids());
    if let Some(dir) = leaf.filter(|dir| dir.exists()) {
        return SweepOutcome::Uncertain(format!("its cgroup {} is not empty", dir.display()));
    }
    // A root the sweep refused (it sits in the daemon's own group or
    // session) is still running: never confirm such a run gone.
    if let Some(identity) = run.process_identity.as_ref().filter(|id| id.is_alive()) {
        return SweepOutcome::Uncertain(format!("its process {} is still running", identity.pid()));
    }
    if left.is_empty() {
        SweepOutcome::Confirmed
    } else {
        SweepOutcome::Uncertain(format!("{} of its processes are still running", left.len()))
    }
}

#[cfg(windows)]
fn sweep_run(run: &RunRecord) -> SweepOutcome {
    // The run's job object is kill-on-close, and only the dead daemon held it.
    let Some(identity) = &run.process_identity else {
        return SweepOutcome::Confirmed;
    };
    if identity.is_alive() {
        SweepOutcome::Uncertain(format!("process {} is still running", identity.pid()))
    } else {
        SweepOutcome::Confirmed
    }
}

/// Remove `path` if it is a clean worktree whose HEAD has no commits beyond
/// `source_commit`. Anything else is kept, with the reason.
fn remove_pristine_worktree(path: &Path, source_commit: Option<&str>) -> WorktreeOutcome {
    if !path.exists() {
        return WorktreeOutcome::Removed;
    }
    let git = |args: &[&str]| -> Result<String, String> {
        let output = pu_core::git_env::git()
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
        }
    };
    match git(&["status", "--porcelain"]) {
        Ok(changes) if !changes.is_empty() => {
            return WorktreeOutcome::Kept("it has uncommitted changes".into());
        }
        Ok(_) => {}
        Err(error) => return WorktreeOutcome::Kept(format!("it could not be checked: {error}")),
    }
    let Some(base) = source_commit else {
        return WorktreeOutcome::Kept("its base commit was not recorded".into());
    };
    match git(&["rev-list", "--count", &format!("{base}..HEAD")]) {
        Ok(count) if count == "0" => {}
        Ok(_) => return WorktreeOutcome::Kept("it has commits beyond its base".into()),
        Err(error) => return WorktreeOutcome::Kept(format!("it could not be checked: {error}")),
    }
    let common = match git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        Ok(common) => std::path::PathBuf::from(common),
        Err(error) => return WorktreeOutcome::Kept(format!("it could not be checked: {error}")),
    };
    let Some(repo) = common.parent() else {
        return WorktreeOutcome::Kept("its repository could not be found".into());
    };
    let removed = pu_core::git_env::git()
        .arg("-C")
        .arg(repo)
        .args(["worktree", "remove", "--force"])
        .arg(path)
        .output();
    match removed {
        Ok(output) if output.status.success() => WorktreeOutcome::Removed,
        Ok(output) => WorktreeOutcome::Kept(format!(
            "removing it failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => WorktreeOutcome::Kept(format!("removing it failed: {error}")),
    }
}

#[cfg(test)]
#[path = "launch_runs_tests.rs"]
mod tests;

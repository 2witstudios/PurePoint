//! Restart reconciliation (C12). On start, before admitting any mutation, the
//! daemon settles every run an earlier incarnation left `accepted`, `starting`,
//! `running` or `unknown`:
//!
//! - `accepted`: provably no process. The run is `failed`
//!   (`interrupted_before_launch`) and releases its reservation. A worktree the
//!   operation created is removed only if it is clean with no commits beyond
//!   its base; otherwise it is kept and reported.
//! - `starting` / `running`: the sweeper enforces C14 on the run's container
//!   and confirms it is empty. Confirmed: `interrupted`, released. Otherwise
//!   `unknown`, keeping its reservation.
//! - `unknown`: swept again, but released only by an explicit
//!   `pu recover <agent> --mark-interrupted`. Uncertain side effects never
//!   trigger a second launch on their own.

use std::sync::Arc;

use super::runs::{self, RunRecord, RunStage};
use super::{EngineState, StateError, now_ms};

/// What a C14 sweep established about a run's processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepOutcome {
    /// The run's container is empty: nothing of the run is still running.
    Confirmed,
    /// Something may still be running; the reason says what.
    Uncertain(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeOutcome {
    Removed,
    /// Kept because it has changes or commits of its own, or could not be checked.
    Kept(String),
}

/// The platform side of reconciliation. MESH-RUN supplies the C14 sweep; the
/// engine supplies worktree removal.
pub trait RunSweeper: Send + Sync {
    /// Enforce C14 on the run's container, then confirm it is empty. A pid
    /// match alone never counts: match by `process_identity`, the container and
    /// the run's `PU_RUN_ID` marker.
    fn sweep(&self, run: &RunRecord) -> SweepOutcome;

    /// Remove `run.worktree_path` if it is clean and has no commits beyond its
    /// base. Called only for runs whose operation created the worktree.
    fn remove_worktree_if_pristine(&self, run: &RunRecord) -> WorktreeOutcome;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// `accepted` runs now `failed` (`interrupted_before_launch`).
    pub failed: Vec<String>,
    /// Runs confirmed gone and now `interrupted`.
    pub interrupted: Vec<String>,
    /// Runs left (or now) `unknown`, with why; they keep their reservation.
    pub unknown: Vec<(String, String)>,
    pub worktrees_removed: Vec<String>,
    /// Worktrees kept, with why.
    pub worktrees_kept: Vec<(String, String)>,
}

impl ReconcileReport {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The reason recorded on a run that never got past `accepted`.
pub const INTERRUPTED_BEFORE_LAUNCH: &str = "interrupted_before_launch";

async fn sweep(sweeper: &Arc<dyn RunSweeper>, run: &RunRecord) -> SweepOutcome {
    let (sweeper, run) = (Arc::clone(sweeper), run.clone());
    tokio::task::spawn_blocking(move || sweeper.sweep(&run))
        .await
        .unwrap_or_else(|error| SweepOutcome::Uncertain(format!("sweep panicked: {error}")))
}

impl EngineState {
    /// C12 restart reconciliation. Runs of this incarnation are never touched.
    pub async fn reconcile(
        &self,
        sweeper: Arc<dyn RunSweeper>,
    ) -> Result<ReconcileReport, StateError> {
        let current = self.incarnation.incarnation_id.clone();
        let pending = self
            .call(|conn| {
                runs::runs_in_stages(
                    conn,
                    &[
                        RunStage::Accepted,
                        RunStage::Starting,
                        RunStage::Running,
                        RunStage::Unknown,
                    ],
                )
            })
            .await?;
        let mut report = ReconcileReport::default();
        for run in pending
            .into_iter()
            .filter(|run| run.incarnation_id != current)
        {
            match run.stage {
                RunStage::Accepted => {
                    self.mark_failed(&run.run_id, INTERRUPTED_BEFORE_LAUNCH)
                        .await?;
                    report.failed.push(run.run_id.clone());
                    if run.worktree_created_by_op && run.worktree_path.is_some() {
                        let path = run.worktree_path.clone().unwrap_or_default();
                        let (sweeper, run) = (Arc::clone(&sweeper), run.clone());
                        let outcome = tokio::task::spawn_blocking(move || {
                            sweeper.remove_worktree_if_pristine(&run)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            WorktreeOutcome::Kept(format!("check panicked: {error}"))
                        });
                        match outcome {
                            WorktreeOutcome::Removed => report.worktrees_removed.push(path),
                            WorktreeOutcome::Kept(why) => report.worktrees_kept.push((path, why)),
                        }
                    }
                }
                RunStage::Starting | RunStage::Running => match sweep(&sweeper, &run).await {
                    SweepOutcome::Confirmed => {
                        self.set_stage(&run.run_id, RunStage::Interrupted).await?;
                        report.interrupted.push(run.run_id);
                    }
                    SweepOutcome::Uncertain(why) => {
                        self.set_stage(&run.run_id, RunStage::Unknown).await?;
                        report.unknown.push((run.run_id, why));
                    }
                },
                RunStage::Unknown => {
                    let why = match sweep(&sweeper, &run).await {
                        SweepOutcome::Confirmed => {
                            "confirmed gone; release it with pu recover --mark-interrupted".into()
                        }
                        SweepOutcome::Uncertain(why) => why,
                    };
                    report.unknown.push((run.run_id, why));
                }
                _ => {}
            }
        }
        Ok(report)
    }

    /// `pu recover <agent> --mark-interrupted`: sweep each of the agent's
    /// `unknown` runs (C14), then mark it `interrupted` and release it. The
    /// caller asked for the release explicitly, so it happens whatever the
    /// sweep found; each outcome is returned so it can be shown.
    pub async fn recover_mark_interrupted(
        &self,
        agent_id: &str,
        sweeper: Arc<dyn RunSweeper>,
    ) -> Result<Vec<(String, SweepOutcome)>, StateError> {
        Ok(self
            .recover(agent_id, true, sweeper)
            .await?
            .into_iter()
            .map(|(run_id, outcome, _)| (run_id, outcome))
            .collect())
    }

    /// `pu recover <agent>` (Rev 2.2.3): sweep each of the agent's `unknown`
    /// runs again. One the sweep confirms gone, or every one when
    /// `mark_interrupted`, is marked `interrupted` and frees its capacity;
    /// the rest stay `unknown`. Returns each run, its sweep and whether it
    /// was marked.
    pub async fn recover(
        &self,
        agent_id: &str,
        mark_interrupted: bool,
        sweeper: Arc<dyn RunSweeper>,
    ) -> Result<Vec<(String, SweepOutcome, bool)>, StateError> {
        let agent = agent_id.to_string();
        let unknown = self
            .call(move |conn| {
                Ok(runs::runs_in_stages(conn, &[RunStage::Unknown])?
                    .into_iter()
                    .filter(|run| run.agent_id == agent)
                    .collect::<Vec<_>>())
            })
            .await?;
        let mut outcomes = Vec::with_capacity(unknown.len());
        for run in unknown {
            let outcome = sweep(&sweeper, &run).await;
            let release = mark_interrupted || outcome == SweepOutcome::Confirmed;
            if release {
                self.set_stage(&run.run_id, RunStage::Interrupted).await?;
            }
            outcomes.push((run.run_id, outcome, release));
        }
        Ok(outcomes)
    }

    async fn set_stage(&self, run_id: &str, to: RunStage) -> Result<RunRecord, StateError> {
        let run_id = run_id.to_string();
        self.call(move |conn| runs::transition(conn, &run_id, to, None, None, now_ms()))
            .await
    }
}

impl EngineState {
    /// The daemon itself stopped the run (shutdown): `interrupted`, released.
    pub async fn mark_interrupted(&self, run_id: &str) -> Result<RunRecord, StateError> {
        self.set_stage(run_id, RunStage::Interrupted).await
    }
}

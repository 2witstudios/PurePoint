//! Runs and per-agent control (C11) and the durable launch steps (C12).
//!
//! Each step is one committed transaction, and the caller does not move past a
//! step until its call returns:
//! 1. [`EngineState::accept_launch`] reserves capacity and records the operation
//!    and the run as `accepted`. Only after it returns may the daemon acknowledge.
//! 2. [`EngineState::record_worktree`] before creating a worktree.
//! 3. [`EngineState::mark_starting`] before creating the process.
//! 4. [`EngineState::mark_running`] with the process identity.
//! 5. The initial prompt is delivered only after step 4 (C13).
//! 6. [`EngineState::mark_exited`] records the exit and releases the
//!    reservation in the same transaction.

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use serde_json::Value;

use super::operations::{self, OpBegin, OpState, Operation};
use super::{EngineState, ProcessIdentity, StateError, new_id, now_ms};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStage {
    Accepted,
    Starting,
    Running,
    Exited,
    Failed,
    Interrupted,
    Unknown,
}

impl RunStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    fn parse(value: &str) -> rusqlite::Result<Self> {
        Ok(match value {
            "accepted" => Self::Accepted,
            "starting" => Self::Starting,
            "running" => Self::Running,
            "exited" => Self::Exited,
            "failed" => Self::Failed,
            "interrupted" => Self::Interrupted,
            "unknown" => Self::Unknown,
            other => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    format!("unknown run stage {other:?}").into(),
                ));
            }
        })
    }

    /// Stages after which the run holds no capacity and never changes again.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Exited | Self::Failed | Self::Interrupted)
    }

    /// Whether a run in this stage may move to `to`.
    fn may_become(self, to: Self) -> bool {
        use RunStage::*;
        matches!(
            (self, to),
            (Accepted, Starting | Failed)
                | (Starting, Running | Exited | Failed | Interrupted | Unknown)
                | (Running, Exited | Interrupted | Unknown)
                | (Unknown, Interrupted)
        )
    }
}

impl std::fmt::Display for RunStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A launch to accept (C12 step 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub principal: String,
    /// The caller's operation ID; `None` for local requests, which get one.
    pub op_id: Option<String>,
    pub kind: String,
    pub payload_digest: String,
    pub window_id: Option<String>,
    pub agent_id: String,
    pub source_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LaunchAccepted {
    /// Capacity is reserved and the run is recorded as `accepted`.
    New { run_id: String, op_id: String },
    /// This operation was already accepted; nothing new was reserved.
    Replay(Operation),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    pub run_id: String,
    pub agent_id: String,
    pub op_id: String,
    pub incarnation_id: String,
    pub stage: RunStage,
    pub source_commit: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_created_by_op: bool,
    pub process_identity: Option<ProcessIdentity>,
    pub lifetime_mechanism: String,
    pub holds_reservation: bool,
    pub exit_status: Option<Value>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentControl {
    pub agent_id: String,
    pub owner_machine_id: Option<String>,
    pub controller_kind: String,
    pub controller_id: Option<String>,
    pub control_epoch: i64,
    pub session_revision: i64,
    pub lifecycle: String,
    pub run_id: Option<String>,
    pub updated_at: i64,
}

const RUN_COLUMNS: &str = "run_id, agent_id, op_id, incarnation_id, stage, source_commit,
     worktree_path, worktree_created_by_op, process_identity, lifetime_mechanism,
     holds_reservation, exit_status, created_at, updated_at";

fn run_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(RunRecord, Option<String>, Option<String>)> {
    Ok((
        RunRecord {
            run_id: row.get(0)?,
            agent_id: row.get(1)?,
            op_id: row.get(2)?,
            incarnation_id: row.get(3)?,
            stage: RunStage::parse(&row.get::<_, String>(4)?)?,
            source_commit: row.get(5)?,
            worktree_path: row.get(6)?,
            worktree_created_by_op: row.get(7)?,
            process_identity: None,
            lifetime_mechanism: row.get(9)?,
            holds_reservation: row.get(10)?,
            exit_status: None,
            created_at: row.get(12)?,
            updated_at: row.get(13)?,
        },
        row.get(8)?,
        row.get(11)?,
    ))
}

fn decode_run(
    (mut run, identity, exit): (RunRecord, Option<String>, Option<String>),
) -> Result<RunRecord, StateError> {
    run.process_identity = identity.as_deref().map(serde_json::from_str).transpose()?;
    run.exit_status = exit.as_deref().map(serde_json::from_str).transpose()?;
    Ok(run)
}

pub(crate) fn get_run(conn: &Connection, run_id: &str) -> Result<Option<RunRecord>, StateError> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM runs WHERE run_id = ?1"),
        [run_id],
        run_from_row,
    )
    .optional()?
    .map(decode_run)
    .transpose()
}

pub(crate) fn runs_in_stages(
    conn: &Connection,
    stages: &[RunStage],
) -> Result<Vec<RunRecord>, StateError> {
    let wanted: Vec<&str> = stages.iter().map(|stage| stage.as_str()).collect();
    let mut statement = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM runs WHERE stage IN (SELECT value FROM json_each(?1))
         ORDER BY created_at, run_id"
    ))?;
    let rows = statement.query_map([serde_json::to_string(&wanted)?], run_from_row)?;
    rows.map(|row| decode_run(row?)).collect()
}

pub(crate) fn live_runs(conn: &Connection) -> Result<u32, StateError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM runs WHERE holds_reservation = 1",
        [],
        |row| row.get(0),
    )?)
}

pub(crate) fn get_control(
    conn: &Connection,
    agent_id: &str,
) -> Result<Option<AgentControl>, StateError> {
    Ok(conn
        .query_row(
            "SELECT agent_id, owner_machine_id, controller_kind, controller_id, control_epoch,
                    session_revision, lifecycle, run_id, updated_at
             FROM agent_control WHERE agent_id = ?1",
            [agent_id],
            |row| {
                Ok(AgentControl {
                    agent_id: row.get(0)?,
                    owner_machine_id: row.get(1)?,
                    controller_kind: row.get(2)?,
                    controller_id: row.get(3)?,
                    control_epoch: row.get(4)?,
                    session_revision: row.get(5)?,
                    lifecycle: row.get(6)?,
                    run_id: row.get(7)?,
                    updated_at: row.get(8)?,
                })
            },
        )
        .optional()?)
}

/// C12 step 1, in one transaction.
pub(crate) fn accept(
    conn: &mut Connection,
    launch: &Launch,
    incarnation_id: &str,
    lifetime_mechanism: &str,
    max_runs: u32,
    now: i64,
    receipt_ttl_ms: i64,
) -> Result<LaunchAccepted, StateError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let op_id = match operations::begin(
        &tx,
        &launch.principal,
        launch.op_id.as_deref(),
        &launch.kind,
        &launch.payload_digest,
        launch.window_id.as_deref(),
        now,
        receipt_ttl_ms,
    )? {
        OpBegin::Replay(op) => return Ok(LaunchAccepted::Replay(op)),
        OpBegin::Fresh { op_id } => op_id,
    };
    let live = live_runs(&tx)?;
    if live >= max_runs {
        // Dropping the transaction rolls back the operation record too.
        return Err(StateError::Capacity {
            live,
            max: max_runs,
        });
    }
    let run_id = new_id("r");
    tx.execute(
        "INSERT INTO runs
             (run_id, agent_id, op_id, incarnation_id, stage, source_commit, worktree_path,
              worktree_created_by_op, process_identity, lifetime_mechanism, holds_reservation,
              exit_status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'accepted', ?5, NULL, 0, NULL, ?6, 1, NULL, ?7, ?7)",
        params![
            run_id,
            launch.agent_id,
            op_id,
            incarnation_id,
            launch.source_commit,
            lifetime_mechanism,
            now,
        ],
    )?;
    tx.execute(
        "INSERT INTO agent_control
             (agent_id, controller_kind, control_epoch, session_revision, lifecycle, run_id,
              updated_at)
         VALUES (?1, 'local', 0, 0, 'accepted', ?2, ?3)
         ON CONFLICT (agent_id) DO UPDATE SET
             lifecycle = 'accepted', run_id = excluded.run_id, updated_at = excluded.updated_at",
        params![launch.agent_id, run_id, now],
    )?;
    tx.commit()?;
    Ok(LaunchAccepted::New { run_id, op_id })
}

/// Move `run_id` to `to`, releasing its reservation when `to` is final, and
/// mirror the stage into the agent's lifecycle while this is its current run.
pub(crate) fn transition(
    conn: &mut Connection,
    run_id: &str,
    to: RunStage,
    process_identity: Option<&ProcessIdentity>,
    exit_status: Option<&Value>,
    now: i64,
) -> Result<RunRecord, StateError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let run = get_run(&tx, run_id)?.ok_or_else(|| StateError::UnknownRun(run_id.to_string()))?;
    if !run.stage.may_become(to) {
        return Err(StateError::Transition {
            run_id: run_id.to_string(),
            from: run.stage,
            to,
        });
    }
    let identity = process_identity.map(serde_json::to_string).transpose()?;
    let exit = exit_status.map(serde_json::to_string).transpose()?;
    tx.execute(
        "UPDATE runs SET stage = ?2,
             process_identity = COALESCE(?3, process_identity),
             exit_status = COALESCE(?4, exit_status),
             holds_reservation = CASE WHEN ?5 THEN 0 ELSE holds_reservation END,
             updated_at = ?6
         WHERE run_id = ?1",
        params![run_id, to.as_str(), identity, exit, to.is_final(), now],
    )?;
    tx.execute(
        "UPDATE agent_control SET lifecycle = ?2, updated_at = ?3
         WHERE agent_id = ?4 AND run_id = ?1",
        params![run_id, to.as_str(), now, run.agent_id],
    )?;
    let updated =
        get_run(&tx, run_id)?.ok_or_else(|| StateError::UnknownRun(run_id.to_string()))?;
    tx.commit()?;
    Ok(updated)
}

impl EngineState {
    pub(super) fn receipt_ttl_ms(&self) -> i64 {
        i64::try_from(self.limits.receipt_ttl.as_millis()).unwrap_or(i64::MAX)
    }

    /// C12 step 1: reserve capacity and record the operation and the run.
    /// `CAPACITY` when `max_runs` runs are live; `OP_CONFLICT` when the op ID
    /// was used with a different request; `OP_WINDOW_CLOSED` when its window
    /// is closed or unknown.
    pub async fn accept_launch(&self, launch: Launch) -> Result<LaunchAccepted, StateError> {
        let incarnation_id = self.incarnation.incarnation_id.clone();
        let mechanism = self.incarnation.lifetime_mechanism.clone();
        let max_runs = self.limits.max_runs;
        let ttl = self.receipt_ttl_ms();
        self.call(move |conn| {
            accept(
                conn,
                &launch,
                &incarnation_id,
                &mechanism,
                max_runs,
                now_ms(),
                ttl,
            )
        })
        .await
    }

    /// C12 step 2: record the worktree this operation is about to create.
    pub async fn record_worktree(
        &self,
        run_id: &str,
        worktree_path: &str,
    ) -> Result<(), StateError> {
        let (run_id, path) = (run_id.to_string(), worktree_path.to_string());
        self.call(move |conn| {
            let changed = conn.execute(
                "UPDATE runs SET worktree_path = ?2, worktree_created_by_op = 1, updated_at = ?3
                 WHERE run_id = ?1 AND stage = 'accepted'",
                params![run_id, path, now_ms()],
            )?;
            if changed == 0 {
                return Err(StateError::UnknownRun(run_id));
            }
            Ok(())
        })
        .await
    }

    /// C12 step 3, before the process is created.
    pub async fn mark_starting(&self, run_id: &str) -> Result<RunRecord, StateError> {
        let run_id = run_id.to_string();
        self.call(move |conn| transition(conn, &run_id, RunStage::Starting, None, None, now_ms()))
            .await
    }

    /// C12 step 4: the process exists and is identified.
    pub async fn mark_running(
        &self,
        run_id: &str,
        identity: ProcessIdentity,
    ) -> Result<RunRecord, StateError> {
        #[cfg(test)]
        if self
            .faults
            .mark_running
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StateError::Closed);
        }
        let run_id = run_id.to_string();
        self.call(move |conn| {
            transition(
                conn,
                &run_id,
                RunStage::Running,
                Some(&identity),
                None,
                now_ms(),
            )
        })
        .await
    }

    /// C12 step 6: record the exit and release the reservation together.
    pub async fn mark_exited(
        &self,
        run_id: &str,
        exit_status: Value,
    ) -> Result<RunRecord, StateError> {
        let run_id = run_id.to_string();
        self.call(move |conn| {
            transition(
                conn,
                &run_id,
                RunStage::Exited,
                None,
                Some(&exit_status),
                now_ms(),
            )
        })
        .await
    }

    /// The launch failed before a process ran; release the reservation.
    pub async fn mark_failed(&self, run_id: &str, reason: &str) -> Result<RunRecord, StateError> {
        let run_id = run_id.to_string();
        let status = serde_json::json!({ "failed": reason });
        self.call(move |conn| {
            transition(
                conn,
                &run_id,
                RunStage::Failed,
                None,
                Some(&status),
                now_ms(),
            )
        })
        .await
    }

    /// Settle an operation's receipt.
    pub async fn finish_operation(
        &self,
        principal: &str,
        op_id: &str,
        state: OpState,
        result: Option<Value>,
    ) -> Result<(), StateError> {
        let (principal, op_id) = (principal.to_string(), op_id.to_string());
        let ttl = self.receipt_ttl_ms();
        self.call(move |conn| {
            operations::finish(
                conn,
                &principal,
                &op_id,
                state,
                result.as_ref(),
                now_ms(),
                ttl,
            )
        })
        .await
    }

    /// Issue an operation window for `principal` (C11), open for the
    /// configured `op_window`.
    pub async fn open_operation_window(&self, principal: &str) -> Result<String, StateError> {
        let principal = principal.to_string();
        let window_ms = i64::try_from(self.limits.op_window.as_millis()).unwrap_or(i64::MAX);
        self.call(move |conn| operations::open_window(conn, &principal, now_ms(), window_ms))
            .await
    }

    pub async fn operation(
        &self,
        principal: &str,
        op_id: &str,
    ) -> Result<Option<Operation>, StateError> {
        let (principal, op_id) = (principal.to_string(), op_id.to_string());
        self.call(move |conn| operations::get(conn, &principal, &op_id))
            .await
    }

    /// Every operation recorded for `principal`, oldest first.
    pub async fn operations_of(&self, principal: &str) -> Result<Vec<Operation>, StateError> {
        let principal = principal.to_string();
        self.call(move |conn| {
            let ids = {
                let mut statement = conn.prepare(
                    "SELECT op_id FROM operations WHERE principal = ?1 ORDER BY created_at, op_id",
                )?;
                statement
                    .query_map([&principal], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            ids.iter()
                .filter_map(|id| operations::get(conn, &principal, id).transpose())
                .collect()
        })
        .await
    }

    /// Drop expired receipts and closed windows (C15 retention).
    pub async fn compact(&self) -> Result<usize, StateError> {
        self.call(|conn| operations::compact(conn, now_ms())).await
    }

    pub async fn run(&self, run_id: &str) -> Result<Option<RunRecord>, StateError> {
        let run_id = run_id.to_string();
        self.call(move |conn| get_run(conn, &run_id)).await
    }

    pub async fn agent_control(&self, agent_id: &str) -> Result<Option<AgentControl>, StateError> {
        let agent_id = agent_id.to_string();
        self.call(move |conn| get_control(conn, &agent_id)).await
    }

    /// Runs holding a reservation, across every incarnation.
    pub async fn live_runs(&self) -> Result<u32, StateError> {
        self.call(|conn| live_runs(conn)).await
    }
}

/// One agent's control row with its current run's stage and mechanism.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentRun {
    pub agent_id: String,
    pub run_id: Option<String>,
    pub control_epoch: i64,
    pub session_revision: i64,
    pub lifecycle: String,
    pub lifetime_mechanism: Option<String>,
}

pub(crate) fn current_runs(conn: &Connection) -> Result<Vec<CurrentRun>, StateError> {
    let mut statement = conn.prepare(
        "SELECT c.agent_id, c.run_id, c.control_epoch, c.session_revision, c.lifecycle,
                r.lifetime_mechanism
         FROM agent_control c LEFT JOIN runs r ON r.run_id = c.run_id
         ORDER BY c.agent_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(CurrentRun {
            agent_id: row.get(0)?,
            run_id: row.get(1)?,
            control_epoch: row.get(2)?,
            session_revision: row.get(3)?,
            lifecycle: row.get(4)?,
            lifetime_mechanism: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

impl EngineState {
    /// Every agent's control row and current run, for status.
    pub async fn current_runs(&self) -> Result<Vec<CurrentRun>, StateError> {
        self.call(|conn| current_runs(conn)).await
    }
}

/// Take control of `agent_id` (C13): the control epoch and session revision
/// both move on, durably, before anything acknowledges the takeover. An agent
/// with no control row yet gets one.
pub(crate) fn take_control(
    conn: &mut Connection,
    agent_id: &str,
    controller_kind: &str,
    controller_id: Option<&str>,
    now: i64,
) -> Result<AgentControl, StateError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT OR IGNORE INTO agent_control
             (agent_id, controller_kind, control_epoch, session_revision, lifecycle, updated_at)
         VALUES (?1, 'none', 0, 0, 'none', ?2)",
        params![agent_id, now],
    )?;
    tx.execute(
        "UPDATE agent_control SET
             control_epoch = control_epoch + 1,
             session_revision = session_revision + 1,
             controller_kind = ?2, controller_id = ?3, updated_at = ?4
         WHERE agent_id = ?1",
        params![agent_id, controller_kind, controller_id, now],
    )?;
    let control = get_control(&tx, agent_id)?.expect("the row was just written");
    tx.commit()?;
    Ok(control)
}

impl EngineState {
    /// The agents whose controller is `controller_kind`/`controller_id`.
    pub async fn agents_controlled_by(
        &self,
        controller_kind: &str,
        controller_id: &str,
    ) -> Result<Vec<String>, StateError> {
        let (kind, id) = (controller_kind.to_string(), controller_id.to_string());
        self.call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT agent_id FROM agent_control
                 WHERE controller_kind = ?1 AND controller_id = ?2 ORDER BY agent_id",
            )?;
            let agents = statement
                .query_map(params![kind, id], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            Ok(agents)
        })
        .await
    }

    /// Fence a principal's accepted operations that have not started: each
    /// is failed with `result` (C20 revocation). Returns their IDs. One that
    /// started writing ([`Self::start_delivery`]) is left to finish or to be
    /// stopped at its next chunk, and records what it actually typed.
    pub async fn fail_accepted_operations(
        &self,
        principal: &str,
        result: Value,
    ) -> Result<Vec<String>, StateError> {
        let principal = principal.to_string();
        let result = serde_json::to_string(&result)?;
        self.call(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ids = {
                let mut statement = tx.prepare(
                    "SELECT op_id FROM operations
                     WHERE principal = ?1 AND state = 'accepted' AND result IS NULL
                     ORDER BY op_id",
                )?;
                statement
                    .query_map([&principal], |row| row.get(0))?
                    .collect::<Result<Vec<String>, _>>()?
            };
            tx.execute(
                "UPDATE operations SET state = 'failed', result = ?2
                 WHERE principal = ?1 AND state = 'accepted' AND result IS NULL",
                params![principal, result],
            )?;
            tx.commit()?;
            Ok(ids)
        })
        .await
    }

    /// Mark an accepted delivery as writing, unless a revocation fenced it
    /// first: false when it is no longer accepted and unstarted. Either the
    /// fence or the start wins, never both.
    pub async fn start_delivery(&self, principal: &str, op_id: &str) -> Result<bool, StateError> {
        let (principal, op_id) = (principal.to_string(), op_id.to_string());
        self.call(move |conn| {
            let changed = conn.execute(
                "UPDATE operations SET result = '{\"outcome\":\"writing\"}'
                 WHERE principal = ?1 AND op_id = ?2 AND state = 'accepted' AND result IS NULL",
                params![principal, op_id],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    /// C13 takeover, committed before it is acknowledged.
    pub async fn take_control(
        &self,
        agent_id: &str,
        controller_kind: &str,
        controller_id: Option<&str>,
    ) -> Result<AgentControl, StateError> {
        let (agent_id, kind) = (agent_id.to_string(), controller_kind.to_string());
        let controller_id = controller_id.map(str::to_string);
        self.call(move |conn| {
            take_control(conn, &agent_id, &kind, controller_id.as_deref(), now_ms())
        })
        .await
    }
}

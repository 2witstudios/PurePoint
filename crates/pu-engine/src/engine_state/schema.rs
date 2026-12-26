//! Forward-only migrations. `schema_version` holds the one version row; a
//! database newer than this daemon is refused rather than guessed at.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _};

use super::StateError;

/// Each entry upgrades from its index to index + 1. Append only: never edit a
/// shipped migration.
const MIGRATIONS: &[&str] = &[
    // 1: C11.
    "CREATE TABLE incarnations (
         incarnation_id     TEXT PRIMARY KEY,
         started_at         INTEGER NOT NULL,
         pid                INTEGER NOT NULL,
         guardian_pid       INTEGER,
         lifetime_mechanism TEXT NOT NULL
     );
     CREATE TABLE agent_control (
         agent_id         TEXT PRIMARY KEY,
         owner_machine_id TEXT,
         controller_kind  TEXT NOT NULL CHECK (controller_kind IN ('local', 'host', 'none')),
         controller_id    TEXT,
         control_epoch    INTEGER NOT NULL DEFAULT 0,
         session_revision INTEGER NOT NULL DEFAULT 0,
         lifecycle        TEXT NOT NULL,
         run_id           TEXT,
         updated_at       INTEGER NOT NULL
     );
     CREATE TABLE runs (
         run_id                 TEXT PRIMARY KEY,
         agent_id               TEXT NOT NULL,
         op_id                  TEXT NOT NULL,
         incarnation_id         TEXT NOT NULL REFERENCES incarnations (incarnation_id),
         stage                  TEXT NOT NULL CHECK (stage IN
             ('accepted', 'starting', 'running', 'exited', 'failed', 'interrupted', 'unknown')),
         source_commit          TEXT,
         worktree_path          TEXT,
         worktree_created_by_op INTEGER NOT NULL DEFAULT 0,
         process_identity       TEXT,
         lifetime_mechanism     TEXT NOT NULL,
         holds_reservation      INTEGER NOT NULL,
         exit_status            TEXT,
         created_at             INTEGER NOT NULL,
         updated_at             INTEGER NOT NULL
     );
     CREATE INDEX runs_by_agent ON runs (agent_id);
     CREATE INDEX runs_holding ON runs (holds_reservation) WHERE holds_reservation = 1;
     CREATE TABLE operations (
         principal      TEXT NOT NULL,
         op_id          TEXT NOT NULL,
         kind           TEXT NOT NULL,
         payload_digest TEXT NOT NULL,
         state          TEXT NOT NULL CHECK (state IN ('accepted', 'completed', 'failed', 'unknown')),
         result         TEXT,
         window_id      TEXT,
         created_at     INTEGER NOT NULL,
         expires_at     INTEGER NOT NULL,
         PRIMARY KEY (principal, op_id)
     );
     CREATE TABLE op_windows (
         window_id TEXT PRIMARY KEY,
         principal TEXT NOT NULL,
         opened_at INTEGER NOT NULL,
         closes_at INTEGER NOT NULL
     );",
    // 2: C14 Rev 2.2.5. Processes the daemon owns that are not runs (the
    // OpenCode sidecar): never counted against capacity, but the guardian
    // kills them with the daemon like any run.
    "CREATE TABLE owned_processes (
         process_key      TEXT PRIMARY KEY,
         incarnation_id   TEXT NOT NULL REFERENCES incarnations (incarnation_id),
         kind             TEXT NOT NULL,
         process_identity TEXT NOT NULL,
         created_at       INTEGER NOT NULL
     );",
    // 3: ROLE-6. What each agent that has less than everything may do, and
    // the role files the person approved, by their contents.
    "CREATE TABLE agent_access (
         agent_id TEXT PRIMARY KEY,
         access   TEXT NOT NULL,
         given_at INTEGER NOT NULL
     );
     CREATE TABLE approved_roles (
         root        TEXT NOT NULL,
         name        TEXT NOT NULL,
         content     TEXT NOT NULL,
         approved_at INTEGER NOT NULL,
         PRIMARY KEY (root, name)
     );",
];

/// The schema version this daemon writes.
pub(crate) const CURRENT: i64 = MIGRATIONS.len() as i64;

pub(crate) fn migrate(conn: &mut Connection, path: &Path) -> Result<(), StateError> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);")?;
    let found: Option<i64> = tx
        .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
        .optional()?;
    let found = found.unwrap_or(0);
    if found > CURRENT {
        return Err(StateError::NewerSchema {
            path: path.to_path_buf(),
            found,
            known: CURRENT,
        });
    }
    for migration in &MIGRATIONS[found as usize..] {
        tx.execute_batch(migration)?;
    }
    tx.execute("DELETE FROM schema_version", [])?;
    tx.execute(
        "INSERT INTO schema_version (version) VALUES (?1)",
        [CURRENT],
    )?;
    tx.commit()?;
    Ok(())
}

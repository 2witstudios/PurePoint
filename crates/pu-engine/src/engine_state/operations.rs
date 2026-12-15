//! Operations and their receipts (C11). An operation is keyed by
//! `(principal, op_id)`: repeating it with the same payload digest returns the
//! stored receipt, and repeating it with a different one is `OP_CONFLICT`.
//! Operation windows are issued by this receiver; a new write that names a
//! closed or unknown window is refused even after its receipts are compacted.

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::Value;

use super::{StateError, new_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpState {
    Accepted,
    Completed,
    Failed,
    Unknown,
}

impl OpState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    fn parse(value: &str) -> rusqlite::Result<Self> {
        Ok(match value {
            "accepted" => Self::Accepted,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "unknown" => Self::Unknown,
            other => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    format!("unknown operation state {other:?}").into(),
                ));
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub principal: String,
    pub op_id: String,
    pub kind: String,
    pub payload_digest: String,
    pub state: OpState,
    pub result: Option<Value>,
    pub window_id: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// What [`begin`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum OpBegin {
    /// A new operation, now recorded as `accepted`.
    Fresh { op_id: String },
    /// The same operation was already recorded; this is its receipt.
    Replay(Operation),
}

pub(crate) fn get(
    conn: &Connection,
    principal: &str,
    op_id: &str,
) -> Result<Option<Operation>, StateError> {
    conn.query_row(
        "SELECT principal, op_id, kind, payload_digest, state, result, window_id,
                    created_at, expires_at
             FROM operations WHERE principal = ?1 AND op_id = ?2",
        params![principal, op_id],
        |row| {
            let result: Option<String> = row.get(5)?;
            Ok((
                Operation {
                    principal: row.get(0)?,
                    op_id: row.get(1)?,
                    kind: row.get(2)?,
                    payload_digest: row.get(3)?,
                    state: OpState::parse(&row.get::<_, String>(4)?)?,
                    result: None,
                    window_id: row.get(6)?,
                    created_at: row.get(7)?,
                    expires_at: row.get(8)?,
                },
                result,
            ))
        },
    )
    .optional()?
    .map(|(mut op, result)| -> Result<Operation, StateError> {
        op.result = result.as_deref().map(serde_json::from_str).transpose()?;
        Ok(op)
    })
    .transpose()
}

/// Record a new operation, or find the earlier record of the same one.
/// `op_id: None` (a local request without one) gets a daemon-generated ID.
#[allow(clippy::too_many_arguments)]
pub(crate) fn begin(
    conn: &Connection,
    principal: &str,
    op_id: Option<&str>,
    kind: &str,
    payload_digest: &str,
    window_id: Option<&str>,
    now: i64,
    receipt_ttl_ms: i64,
) -> Result<OpBegin, StateError> {
    let op_id = match op_id {
        Some(op_id) => {
            if let Some(existing) = get(conn, principal, op_id)? {
                if existing.kind == kind && existing.payload_digest == payload_digest {
                    return Ok(OpBegin::Replay(existing));
                }
                return Err(StateError::OpConflict {
                    op_id: op_id.to_string(),
                });
            }
            op_id.to_string()
        }
        None => new_id("o"),
    };
    if let Some(window_id) = window_id {
        let open: Option<i64> = conn
            .query_row(
                "SELECT closes_at FROM op_windows WHERE window_id = ?1 AND principal = ?2",
                params![window_id, principal],
                |row| row.get(0),
            )
            .optional()?;
        if open.is_none_or(|closes_at| now >= closes_at) {
            return Err(StateError::WindowClosed {
                window_id: window_id.to_string(),
            });
        }
    }
    conn.execute(
        "INSERT INTO operations
             (principal, op_id, kind, payload_digest, state, result, window_id,
              created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, 'accepted', NULL, ?5, ?6, ?7)",
        params![
            principal,
            op_id,
            kind,
            payload_digest,
            window_id,
            now,
            now.saturating_add(receipt_ttl_ms),
        ],
    )?;
    Ok(OpBegin::Fresh { op_id })
}

/// Settle an operation and keep its receipt for `receipt_ttl_ms` from now.
pub(crate) fn finish(
    conn: &Connection,
    principal: &str,
    op_id: &str,
    state: OpState,
    result: Option<&Value>,
    now: i64,
    receipt_ttl_ms: i64,
) -> Result<(), StateError> {
    let result = result.map(serde_json::to_string).transpose()?;
    conn.execute(
        "UPDATE operations SET state = ?3, result = ?4, expires_at = ?5
         WHERE principal = ?1 AND op_id = ?2",
        params![
            principal,
            op_id,
            state.as_str(),
            result,
            now.saturating_add(receipt_ttl_ms),
        ],
    )?;
    Ok(())
}

/// Issue a window for `principal`, open from `now` for `window_ms`.
pub(crate) fn open_window(
    conn: &Connection,
    principal: &str,
    now: i64,
    window_ms: i64,
) -> Result<String, StateError> {
    let window_id = new_id("ow");
    conn.execute(
        "INSERT INTO op_windows (window_id, principal, opened_at, closes_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![window_id, principal, now, now.saturating_add(window_ms)],
    )?;
    Ok(window_id)
}

/// Drop expired receipts and closed windows. Receipts that may still own
/// execution or capacity are kept: `accepted` and `unknown` operations, and any
/// operation whose run still holds a reservation.
pub(crate) fn compact(conn: &Connection, now: i64) -> Result<usize, StateError> {
    let receipts = conn.execute(
        "DELETE FROM operations
         WHERE expires_at <= ?1
           AND state IN ('completed', 'failed')
           AND NOT EXISTS (SELECT 1 FROM runs
                           WHERE runs.op_id = operations.op_id AND runs.holds_reservation = 1)",
        [now],
    )?;
    let windows = conn.execute("DELETE FROM op_windows WHERE closes_at <= ?1", [now])?;
    Ok(receipts + windows)
}

impl super::EngineState {
    /// Record a local text delivery to `agent_id` before it is attempted
    /// (C13). Returns its operation ID.
    pub async fn begin_delivery(
        &self,
        principal: &str,
        agent_id: &str,
        text: &str,
    ) -> Result<String, StateError> {
        #[cfg(test)]
        if self
            .faults
            .begin_delivery
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StateError::Closed);
        }
        use sha2::{Digest as _, Sha256};
        let digest: String = Sha256::digest(format!("{agent_id}\n{text}"))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let ttl = self.receipt_ttl_ms();
        let principal = principal.to_string();
        self.call(move |conn| {
            match begin(
                conn,
                &principal,
                None,
                "deliver_text",
                &digest,
                None,
                super::now_ms(),
                ttl,
            )? {
                OpBegin::Fresh { op_id } => Ok(op_id),
                OpBegin::Replay(op) => Ok(op.op_id),
            }
        })
        .await
    }

    /// Settle a delivery: `written`, `partial{written_bytes}`, `unknown` or
    /// `not_delivered`. Nothing is ever replayed from this record.
    pub async fn finish_delivery(
        &self,
        principal: &str,
        op_id: &str,
        state: OpState,
        result: Value,
    ) -> Result<(), StateError> {
        self.finish_operation(principal, op_id, state, Some(result))
            .await
    }
}

/// The kinds of a launch request a caller named by its own op ID
/// (MESH-BRIDGE): its receipt holds the answer it got.
pub const LAUNCH_KINDS: [&str; 2] = ["launch:spawn", "launch:resume"];

impl super::EngineState {
    /// Record launch request `op_id` of `principal` before it runs, or find
    /// the earlier record of the same one (`OP_CONFLICT` for another
    /// request under that ID).
    pub async fn begin_launch_request(
        &self,
        principal: &str,
        op_id: &str,
        kind: &str,
        payload_digest: &str,
    ) -> Result<OpBegin, StateError> {
        let (principal, op_id, kind, digest) = (
            principal.to_string(),
            op_id.to_string(),
            kind.to_string(),
            payload_digest.to_string(),
        );
        let ttl = self.receipt_ttl_ms();
        self.call(move |conn| {
            begin(
                conn,
                &principal,
                Some(&op_id),
                &kind,
                &digest,
                None,
                super::now_ms(),
                ttl,
            )
        })
        .await
    }

    /// At start, before any request: a launch request an earlier daemon
    /// accepted but never answered may or may not have launched, so its
    /// receipt becomes `unknown` and a repeat is never run again (R2).
    /// Returns how many.
    pub async fn settle_unanswered_launches(&self) -> Result<usize, StateError> {
        self.call(|conn| {
            Ok(conn.execute(
                "UPDATE operations SET state = 'unknown'
                 WHERE state = 'accepted' AND kind IN (?1, ?2)",
                params![LAUNCH_KINDS[0], LAUNCH_KINDS[1]],
            )?)
        })
        .await
    }
}

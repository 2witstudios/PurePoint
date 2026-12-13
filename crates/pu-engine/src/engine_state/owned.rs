//! Processes the daemon owns that are not runs (C14 Rev 2.2.5): the OpenCode
//! sidecar. They take no capacity and have no lifecycle, but share the runs'
//! lifetime: the guardian reads them with this incarnation's runs and kills
//! them when the daemon dies.

use rusqlite::params;

use super::{EngineState, ProcessIdentity, StateError, new_id, now_ms};

impl EngineState {
    /// Record a daemon-owned process of `kind` for this incarnation. Returns
    /// its key, for [`forget_owned_process`](Self::forget_owned_process).
    pub async fn record_owned_process(
        &self,
        kind: &str,
        identity: &ProcessIdentity,
    ) -> Result<String, StateError> {
        let key = new_id("p");
        let incarnation_id = self.incarnation().incarnation_id.clone();
        let kind = kind.to_string();
        let identity = serde_json::to_string(identity)?;
        let recorded = key.clone();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO owned_processes
                     (process_key, incarnation_id, kind, process_identity, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![recorded, incarnation_id, kind, identity, now_ms()],
            )?;
            Ok(())
        })
        .await?;
        Ok(key)
    }

    /// The process stopped (or is being stopped by the daemon): stop tracking it.
    pub async fn forget_owned_process(&self, key: &str) -> Result<(), StateError> {
        let key = key.to_string();
        self.call(move |conn| {
            conn.execute("DELETE FROM owned_processes WHERE process_key = ?1", [key])?;
            Ok(())
        })
        .await
    }

    /// Keys and kinds of this incarnation's owned processes (tests, health).
    pub async fn owned_processes(&self) -> Result<Vec<(String, String)>, StateError> {
        let incarnation_id = self.incarnation().incarnation_id.clone();
        self.call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT process_key, kind FROM owned_processes
                 WHERE incarnation_id = ?1 ORDER BY created_at, process_key",
            )?;
            let rows = statement.query_map([incarnation_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }
}

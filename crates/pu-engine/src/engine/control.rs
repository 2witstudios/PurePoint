//! Control epochs, writers and sequenced input (Hub mesh C13, second part).
//!
//! - **Takeover** durably moves an agent's control epoch and session revision
//!   on, then fences the agent's command boundary (queued behind everything
//!   sent before it, at most one 2 s chunk), so a delivery's later chunks for
//!   the old epoch are refused, then fences the agent's writer. From then on a command for an older epoch or run is refused with
//!   `STALE_EPOCH` or `STALE_RUN` and the current state.
//! - **Writers**: [`Engine::open_writer`] gives a `w-` ID and fences the
//!   agent's previous writer, so there is one active writer per agent, run and
//!   epoch. Writers live in memory and belong to this daemon incarnation: after
//!   a restart every old writer gets `STALE_WRITER`.
//! - **Sequenced input** carries `(run_id, control_epoch, writer_id, seq,
//!   digest)` in a window of 64: an exact duplicate returns its earlier ack and
//!   writes nothing, a conflicting one gets `SEQ_CONFLICT`, a gap `SEQ_GAP`.
//!   Acks are kept in memory only.
//!
//! Local requests that carry no epoch keep working as before, at the current
//! local epoch; they reach the terminal through the same command boundary.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use pu_core::protocol::Response;
use serde::Serialize;

use super::Engine;
use crate::engine_state::{StateError, codes, new_id};

/// Sequenced inputs remembered per writer (C15).
pub(crate) const WRITER_WINDOW: usize = 64;

/// An agent's control state, sent back with every refusal so the caller can
/// catch up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ControlView {
    pub run_id: Option<String>,
    pub control_epoch: i64,
    pub session_revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedInput {
    pub run_id: String,
    pub control_epoch: i64,
    pub writer_id: String,
    pub seq: u64,
    pub digest: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct InputAck {
    pub seq: u64,
    pub written: usize,
    /// Only `written` bytes went out (`partial{written_bytes}`, C13); the
    /// rest was never written and is never retried.
    pub partial: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    #[error("agent {0} not found")]
    NotFound(String),
    #[error("the daemon keeps no control state")]
    NoState,
    #[error("control epoch is stale")]
    StaleEpoch(ControlView),
    #[error("run is stale")]
    StaleRun(ControlView),
    #[error("writer is not this agent's active writer")]
    StaleWriter(ControlView),
    #[error("session revision is stale")]
    StaleRevision(ControlView),
    #[error("input {got} skips ahead; next is {expected}")]
    SeqGap { expected: u64, got: u64 },
    #[error("input {0} was already used for different input")]
    SeqConflict(u64),
    #[error(transparent)]
    State(#[from] StateError),
    #[error("write failed: {0}")]
    Io(#[from] std::io::Error),
}

impl ControlError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "AGENT_NOT_FOUND",
            Self::NoState => "STATE_ERROR",
            Self::StaleEpoch(_) => codes::STALE_EPOCH,
            Self::StaleRun(_) => codes::STALE_RUN,
            Self::StaleWriter(_) => codes::STALE_WRITER,
            Self::StaleRevision(_) => codes::STALE_REVISION,
            Self::SeqGap { .. } => codes::SEQ_GAP,
            Self::SeqConflict(_) => codes::SEQ_CONFLICT,
            Self::State(error) => error.code().unwrap_or("STATE_ERROR"),
            Self::Io(_) => "IO_ERROR",
        }
    }

    pub fn current(&self) -> Option<&ControlView> {
        match self {
            Self::StaleEpoch(view)
            | Self::StaleRun(view)
            | Self::StaleWriter(view)
            | Self::StaleRevision(view) => Some(view),
            _ => None,
        }
    }

    /// `Error { code, message }`; a stale refusal's message ends with the
    /// current state as JSON.
    pub fn into_response(self) -> Response {
        let message = match self.current() {
            Some(view) => format!(
                "{self}; current: {}",
                serde_json::to_string(view).unwrap_or_default()
            ),
            None => self.to_string(),
        };
        Response::Error {
            code: self.code().into(),
            message,
            detail: None,
        }
    }
}

/// One agent's active writer.
struct Writer {
    writer_id: String,
    run_id: String,
    control_epoch: i64,
    next_seq: u64,
    /// The last [`WRITER_WINDOW`] inputs: `(seq, digest, ack)`.
    window: VecDeque<(u64, String, InputAck)>,
}

/// Per-agent control locks and writers. A takeover and a sequenced input of
/// the same agent never overlap: each holds the agent's lock throughout.
#[derive(Default)]
pub(crate) struct Controls {
    locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<Writer>>>>>,
}

impl Controls {
    fn agent(&self, agent_id: &str) -> Arc<tokio::sync::Mutex<Option<Writer>>> {
        self.locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(agent_id.to_string())
            .or_default()
            .clone()
    }
}

impl Engine {
    pub(super) fn control_view(&self, agent_id: &str) -> ControlView {
        let run = self.run_state(agent_id);
        ControlView {
            run_id: run.run_id,
            control_epoch: run.control_epoch.unwrap_or(0),
            session_revision: run.session_revision.unwrap_or(0),
        }
    }

    async fn agent_pty(&self, agent_id: &str) -> Result<crate::pty_manager::Pty, ControlError> {
        self.sessions
            .lock()
            .await
            .get(agent_id)
            .map(|handle| handle.pty())
            .ok_or_else(|| ControlError::NotFound(agent_id.to_string()))
    }

    /// Take control of `agent_id` for `controller_kind` (`local` or `host`).
    /// A local takeover is always allowed; remote policy is MESH-BRIDGE's.
    pub async fn take_control(
        &self,
        agent_id: &str,
        controller_kind: &str,
        controller_id: Option<&str>,
    ) -> Result<ControlView, ControlError> {
        let state = self.engine_state().ok_or(ControlError::NoState)?;
        let pty = self.agent_pty(agent_id).await?;
        let agent = self.controls.agent(agent_id);
        let mut writer = agent.lock().await;
        let control = state
            .take_control(agent_id, controller_kind, controller_id)
            .await?;
        {
            let mut states = self.run_states.lock().unwrap_or_else(|e| e.into_inner());
            let entry = states.entry(agent_id.to_string()).or_default();
            entry.control_epoch = Some(control.control_epoch);
            entry.session_revision = Some(control.session_revision);
        }
        // The fence, queued at the boundary: whatever was queued before the
        // takeover lands (or is reported partial) first, and from then on a
        // chunk sent for an older epoch or run (a delivery still in progress)
        // is refused. Then the old writer is fenced.
        let run_id = self.control_view(agent_id).run_id.unwrap_or_default();
        let epoch = control.control_epoch;
        let drained = tokio::task::spawn_blocking(move || pty.fence(&run_id, epoch))
            .await
            .unwrap_or(false);
        if !drained {
            tracing::warn!(agent_id, "takeover barrier timed out behind a stuck write");
        }
        *writer = None;
        Ok(self.control_view(agent_id))
    }

    /// Open the agent's writer for `run_id` at `control_epoch`, fencing the
    /// one before it.
    pub async fn open_writer(
        &self,
        agent_id: &str,
        run_id: &str,
        control_epoch: i64,
    ) -> Result<String, ControlError> {
        self.engine_state().ok_or(ControlError::NoState)?;
        self.agent_pty(agent_id).await?;
        let agent = self.controls.agent(agent_id);
        let mut writer = agent.lock().await;
        let view = self.control_view(agent_id);
        if view.run_id.as_deref() != Some(run_id) {
            return Err(ControlError::StaleRun(view));
        }
        if view.control_epoch != control_epoch {
            return Err(ControlError::StaleEpoch(view));
        }
        let writer_id = new_id("w");
        *writer = Some(Writer {
            writer_id: writer_id.clone(),
            run_id: run_id.to_string(),
            control_epoch,
            next_seq: 1,
            window: VecDeque::with_capacity(WRITER_WINDOW),
        });
        Ok(writer_id)
    }

    /// Write one sequenced input through the agent's command boundary.
    pub async fn sequenced_input(
        &self,
        agent_id: &str,
        input: SequencedInput,
    ) -> Result<InputAck, ControlError> {
        let pty = self.agent_pty(agent_id).await?;
        let agent = self.controls.agent(agent_id);
        let mut slot = agent.lock().await;
        let view = self.control_view(agent_id);
        if view.run_id.as_deref() != Some(input.run_id.as_str()) {
            return Err(ControlError::StaleRun(view));
        }
        if view.control_epoch != input.control_epoch {
            return Err(ControlError::StaleEpoch(view));
        }
        let Some(writer) = slot.as_mut().filter(|writer| {
            writer.writer_id == input.writer_id
                && writer.run_id == input.run_id
                && writer.control_epoch == input.control_epoch
        }) else {
            return Err(ControlError::StaleWriter(view));
        };
        if input.seq < writer.next_seq {
            return match writer.window.iter().find(|(seq, ..)| *seq == input.seq) {
                Some((_, digest, ack)) if *digest == input.digest => Ok(*ack),
                _ => Err(ControlError::SeqConflict(input.seq)),
            };
        }
        if input.seq > writer.next_seq {
            return Err(ControlError::SeqGap {
                expected: writer.next_seq,
                got: input.seq,
            });
        }
        let written = self.write_sequenced(agent_id, &pty, &input.data).await;
        let ack = match &written {
            Ok(()) => InputAck {
                seq: input.seq,
                written: input.data.len(),
                partial: false,
            },
            // Some of it may have reached the terminal: the partial ack is
            // recorded and the sequence advances before the error returns,
            // so a retry gets this ack and nothing is typed twice (P0 gate
            // A5). A write that provably never started can be retried.
            Err(error) => match partial_of(error) {
                Some(partial) if partial.written > 0 || partial.in_flight => InputAck {
                    seq: input.seq,
                    written: partial.written,
                    partial: true,
                },
                _ => return Err(written.unwrap_err().into()),
            },
        };
        if writer.window.len() == WRITER_WINDOW {
            writer.window.pop_front();
        }
        writer.window.push_back((input.seq, input.digest, ack));
        writer.next_seq += 1;
        written?;
        Ok(ack)
    }

    /// The terminal write behind [`Self::sequenced_input`]. Tests can make
    /// it stop part-way.
    async fn write_sequenced(
        &self,
        agent_id: &str,
        pty: &crate::pty_manager::Pty,
        data: &[u8],
    ) -> std::io::Result<()> {
        #[cfg(test)]
        let cut = self.engine_state().and_then(|state| {
            state
                .faults
                .partial_input
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        });
        #[cfg(test)]
        if let Some(cut) = cut {
            let cut = cut.min(data.len());
            self.write_user_input(agent_id, pty, &data[..cut]).await?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                crate::pty_manager::PartialWrite {
                    written: cut,
                    in_flight: false,
                },
            ));
        }
        self.write_user_input(agent_id, pty, data).await
    }

    /// A discrete state change that names the revision it was made against
    /// is refused with `STALE_REVISION` once the revision has moved on.
    pub fn check_revision(&self, agent_id: &str, expected: i64) -> Result<(), ControlError> {
        let view = self.control_view(agent_id);
        if view.session_revision == expected {
            Ok(())
        } else {
            Err(ControlError::StaleRevision(view))
        }
    }
}

/// The [`crate::pty_manager::PartialWrite`] inside `error`, if any.
fn partial_of(error: &std::io::Error) -> Option<crate::pty_manager::PartialWrite> {
    error
        .get_ref()?
        .downcast_ref::<crate::pty_manager::PartialWrite>()
        .copied()
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "control_load_tests.rs"]
mod load_tests;

//! What every live pane shares: browser tabs (`crate::browser`) and simulators (`crate::sim`).
//!
//! - `stream`: the attach loop (retry schedule, stale input, size replay, stalled writes).
//! - [`Sessions`]: the open sessions of one kind by id, each streaming its events to the page
//!   over a Tauri `Channel` as JSON, in stream order. As with terminal sessions, the first send
//!   that fails (the page reloaded or its renderer crashed) removes the session, which closes
//!   its stream.

#[cfg(test)]
pub mod fake_daemon;
pub mod stream;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::daemon::client::DaemonError;
use stream::Sink;

type Map<S> = HashMap<u32, Arc<S>>;

fn lock<S>(sessions: &Mutex<Map<S>>) -> std::sync::MutexGuard<'_, Map<S>> {
    sessions.lock().unwrap_or_else(|e| e.into_inner())
}

/// The open sessions of one kind of pane, by id.
pub struct Sessions<S> {
    next_id: AtomicU32,
    sessions: Arc<Mutex<Map<S>>>,
    /// What an unknown id is called in errors ("browser session").
    noun: &'static str,
}

impl<S: Send + Sync + 'static> Sessions<S> {
    pub fn new(noun: &'static str) -> Self {
        Self {
            next_id: AtomicU32::new(0),
            sessions: Arc::default(),
            noun,
        }
    }

    /// Starts a session streaming its events to `channel` and returns its id. `start` gets
    /// the sink to hand the session's stream.
    pub fn open<E: Serialize + Send + 'static>(
        &self,
        channel: Channel<InvokeResponseBody>,
        start: impl FnOnce(Sink<E>) -> S,
    ) -> u32 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let failed = Arc::new(AtomicBool::new(false));
        let sink = channel_sink(channel, id, failed.clone(), Arc::downgrade(&self.sessions));
        let session = start(sink);
        let mut sessions = lock(&self.sessions);
        // The channel may already have failed (a reload raced the open): then never insert.
        if !failed.load(Ordering::Acquire) {
            sessions.insert(id, Arc::new(session));
        }
        id
    }

    pub fn get(&self, id: u32) -> Result<Arc<S>, DaemonError> {
        lock(&self.sessions)
            .get(&id)
            .cloned()
            .ok_or_else(|| DaemonError::InvalidRequest(format!("no {} {id}", self.noun)))
    }

    pub fn remove(&self, id: u32) -> Option<Arc<S>> {
        lock(&self.sessions).remove(&id)
    }

    /// Closes every session (the page that opened them is gone). Returns how many.
    pub fn clear(&self) -> usize {
        let drained: Vec<_> = lock(&self.sessions).drain().collect();
        drained.len()
    }

    pub fn len(&self) -> usize {
        lock(&self.sessions).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A Tauri channel as a session's sink: the first failed send removes the session.
fn channel_sink<S: Send + Sync + 'static, E: Serialize>(
    channel: Channel<InvokeResponseBody>,
    id: u32,
    failed: Arc<AtomicBool>,
    sessions: Weak<Mutex<Map<S>>>,
) -> Sink<E> {
    Arc::new(move |event: E| {
        if failed.load(Ordering::Acquire) {
            return;
        }
        let Ok(json) = serde_json::to_string(&event) else {
            return;
        };
        if channel.send(InvokeResponseBody::Json(json)).is_err()
            && !failed.swap(true, Ordering::AcqRel)
        {
            let removed = sessions
                .upgrade()
                .and_then(|sessions| lock(&sessions).remove(&id));
            // Dropped outside the lock: this aborts the session's own task.
            drop(removed);
        }
    })
}

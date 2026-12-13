//! The daemon's `projects_changed` push, coalesced (MESH-ISSUE.25): at most
//! one per [`PUSH_INTERVAL`] for the whole daemon, across every root and
//! every kind of change (a registration, a removal, an identity change).
//!
//! Leading edge: a change after a quiet second is pushed at once. Changes
//! inside the second after a push are folded into one trailing push at the
//! end of it, so the last change is never lost and a burst (one fetch seen
//! by N worktrees of a repository, N commits) costs subscribers, and every
//! peer a push is relayed to, one full project list per second.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::time::Instant;

/// The least time between two `projects_changed` pushes.
pub(super) const PUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(super) struct ProjectsPush {
    tx: broadcast::Sender<()>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// When the latest push went out.
    last: Option<Instant>,
    /// A trailing push is scheduled; later changes ride on it.
    trailing: bool,
}

impl ProjectsPush {
    pub(super) fn new() -> Self {
        Self {
            tx: broadcast::channel(16).0,
            state: Arc::default(),
        }
    }

    pub(super) fn subscribe(&self) -> broadcast::Receiver<()> {
        self.tx.subscribe()
    }

    /// Something in the project list changed: push now when the last push
    /// was a whole interval ago, else once at the end of the interval.
    pub(super) fn notify(&self) {
        let mut state = self.state.lock().unwrap();
        if state.trailing {
            return;
        }
        let now = Instant::now();
        let due = state.last.map(|last| last + PUSH_INTERVAL);
        let Some(due) = due.filter(|due| *due > now) else {
            let _ = self.tx.send(());
            // Measured from the completed send, so a thread paused between the
            // two still leaves a whole interval before the next push.
            state.last = Some(Instant::now());
            return;
        };
        state.trailing = true;
        drop(state);
        let this = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    tokio::time::sleep_until(due).await;
                    this.send_trailing();
                });
            }
            // A synchronous caller outside tokio: the bound still holds.
            Err(_) => {
                std::thread::spawn(move || {
                    std::thread::sleep(
                        due.into_std()
                            .saturating_duration_since(std::time::Instant::now()),
                    );
                    this.send_trailing();
                });
            }
        }
    }

    fn send_trailing(&self) {
        let mut state = self.state.lock().unwrap();
        state.trailing = false;
        let _ = self.tx.send(());
        state.last = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Push instants, relative to `start`, as a subscriber sees them.
    fn record(push: &ProjectsPush) -> Arc<Mutex<Vec<Instant>>> {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut rx = push.subscribe();
        let log = sent.clone();
        tokio::spawn(async move {
            while rx.recv().await.is_ok() {
                log.lock().unwrap().push(Instant::now());
            }
        });
        sent
    }

    fn offsets(sent: &Mutex<Vec<Instant>>, start: Instant) -> Vec<u128> {
        sent.lock()
            .unwrap()
            .iter()
            .map(|at| (*at - start).as_millis())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn given_one_change_after_a_quiet_second_it_should_push_at_once() {
        let push = ProjectsPush::new();
        let sent = record(&push);
        let start = Instant::now();
        push.notify();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(offsets(&sent, start), [0]);

        tokio::time::sleep(Duration::from_secs(5)).await;
        let later = Instant::now();
        push.notify();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(offsets(&sent, later).last(), Some(&0));
    }

    #[tokio::test(start_paused = true)]
    async fn given_a_burst_it_should_push_once_now_and_once_at_the_end_of_the_second() {
        // As N worktrees of one repository seeing one fetch.
        let push = ProjectsPush::new();
        let sent = record(&push);
        let start = Instant::now();
        for _ in 0..50 {
            push.notify();
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        // 50 changes over 750 ms, then quiet.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(offsets(&sent, start), [0, 1_000]);
    }

    #[tokio::test(start_paused = true)]
    async fn given_changes_for_seconds_pushes_should_be_a_second_apart_and_end_with_the_last() {
        let push = ProjectsPush::new();
        let sent = record(&push);
        let start = Instant::now();
        // A change every 90 ms (never on a whole second) for 2.7 s.
        for _ in 0..31 {
            push.notify();
            tokio::time::sleep(Duration::from_millis(90)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        let at = offsets(&sent, start);
        // The changes after 2 s (the last at 2.7 s) go out at 3 s.
        assert_eq!(at, [0, 1_000, 2_000, 3_000], "{at:?}");
        for pair in at.windows(2) {
            assert!(pair[1] - pair[0] >= 1_000, "{at:?}");
        }
    }

    #[test]
    fn given_changes_from_outside_tokio_it_should_still_push_at_most_once_a_second() {
        let push = ProjectsPush::new();
        let mut rx = push.subscribe();
        let start = std::time::Instant::now();
        push.notify();
        push.notify();
        push.notify();
        assert!(rx.try_recv().is_ok(), "the first is pushed at once");
        assert!(rx.try_recv().is_err(), "the rest wait for the second");
        while rx.try_recv().is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "trailing push lost"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            start.elapsed() >= Duration::from_millis(990),
            "{:?}",
            start.elapsed()
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(rx.try_recv().is_err(), "one trailing push for the three");
    }
}

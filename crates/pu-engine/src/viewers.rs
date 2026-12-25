//! What a browser tab and a simulator share: who is watching, and how frames reach them.
//!
//! A watched thing counts its viewers (panes, in any app) in an [`Audience`]. A person may
//! drive it only while someone watches, and the last viewer leaving hands it back to
//! agents, so both are decided under the count's lock. Each viewer draws at its own pace
//! ([`InFlight`]): a slow one skips frames, and never queues them.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

/// A viewer may have this many frames sent but not yet drawn; newer frames replace undrawn
/// ones, so a slow link drops frames instead of queueing them.
const FRAMES_IN_FLIGHT: usize = 2;

/// How many viewers something has.
#[derive(Debug, Default)]
pub(crate) struct Audience(Mutex<usize>);

impl Audience {
    /// The count, which stays as it is while the guard is held.
    pub fn hold(&self) -> MutexGuard<'_, usize> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_empty(&self) -> bool {
        *self.hold() == 0
    }

    /// Counts a viewer in, then runs `then` with whether it is the first.
    pub fn enter(&self, then: impl FnOnce(bool)) {
        let mut count = self.hold();
        *count += 1;
        then(*count == 1);
    }

    /// Counts a viewer out, then runs `then` with whether it was the last.
    pub fn leave(&self, then: impl FnOnce(bool)) {
        let mut count = self.hold();
        *count = count.saturating_sub(1);
        then(*count == 0);
    }

    /// Runs `then` if anyone watches, and says whether it did. The last viewer cannot
    /// leave meanwhile: giving a person control this way never outlives their pane.
    pub fn while_watched(&self, then: impl FnOnce()) -> bool {
        let count = self.hold();
        if *count == 0 {
            return false;
        }
        then();
        true
    }
}

/// The frames sent to one viewer that it has not said it has drawn.
#[derive(Debug, Default)]
pub(crate) struct InFlight(VecDeque<u64>);

impl InFlight {
    /// Whether another frame may be sent now.
    pub fn has_room(&self) -> bool {
        self.0.len() < FRAMES_IN_FLIGHT
    }

    pub fn sent(&mut self, seq: u64) {
        self.0.push_back(seq);
    }

    /// The viewer has drawn frame `seq`, and so is done with those before it.
    pub fn drawn(&mut self, seq: u64) {
        while self.0.front().is_some_and(|sent| *sent <= seq) {
            self.0.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_viewers_coming_and_going_should_tell_the_first_and_the_last() {
        let audience = Audience::default();
        let mut told = Vec::new();
        audience.enter(|first| told.push(("in", first)));
        audience.enter(|first| told.push(("in", first)));
        audience.leave(|last| told.push(("out", last)));
        audience.leave(|last| told.push(("out", last)));
        assert_eq!(
            told,
            [("in", true), ("in", false), ("out", false), ("out", true)]
        );
    }

    #[test]
    fn given_nobody_watching_should_not_hand_over_control() {
        let audience = Audience::default();
        assert!(!audience.while_watched(|| panic!("nobody watches")));
        audience.enter(|_| ());
        assert!(audience.while_watched(|| ()));
    }

    #[test]
    fn given_two_undrawn_frames_should_hold_the_next_until_one_is_drawn() {
        let mut frames = InFlight::default();
        frames.sent(4);
        assert!(frames.has_room());
        frames.sent(9);
        assert!(!frames.has_room());
        frames.drawn(3);
        assert!(!frames.has_room());
        frames.drawn(4);
        assert!(frames.has_room());
        frames.sent(10);
        frames.drawn(10); // skips 9: the viewer only acks what it draws
        assert!(frames.has_room());
        assert_eq!(frames.0.len(), 0);
    }
}

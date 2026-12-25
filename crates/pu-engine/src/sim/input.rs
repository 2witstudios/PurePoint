//! What both platforms do with input before their engine gets it.

use pu_core::protocol::{SimOrientation, SimTouchPhase};

use super::seams::ScreenInput;

/// Turns a point of the upright screen into one of the unturned picture, which is what
/// the engine takes.
pub fn unturned(turned: SimOrientation, (x, y): (f64, f64)) -> (f64, f64) {
    match turned {
        SimOrientation::Portrait => (x, y),
        SimOrientation::PortraitUpsideDown => (1.0 - x, 1.0 - y),
        SimOrientation::LandscapeLeft => (y, 1.0 - x),
        SimOrientation::LandscapeRight => (1.0 - y, x),
    }
}

/// The same for a distance.
pub fn unturned_by(turned: SimOrientation, (dx, dy): (f64, f64)) -> (f64, f64) {
    match turned {
        SimOrientation::Portrait => (dx, dy),
        SimOrientation::PortraitUpsideDown => (-dx, -dy),
        SimOrientation::LandscapeLeft => (dy, -dx),
        SimOrientation::LandscapeRight => (-dy, dx),
    }
}

/// Adds `next` to `queued`, joining moves and scrolls that wait together: a slow engine
/// gets the newest place, not a backlog.
pub fn join(queued: &mut Vec<ScreenInput>, next: ScreenInput) {
    use ScreenInput::{Scroll, Touch};
    match (queued.last_mut(), &next) {
        (
            Some(Touch {
                phase: SimTouchPhase::Move,
                at: old,
                second: old_second,
            }),
            Touch {
                phase: SimTouchPhase::Move,
                at,
                second,
            },
        ) if old_second.is_some() == second.is_some() => {
            *old = *at;
            *old_second = *second;
        }
        (Some(Scroll { at: old, by: sum }), Scroll { at, by }) => {
            *old = *at;
            *sum = (sum.0 + by.0, sum.1 + by.1);
        }
        _ => queued.push(next),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_waiting_input_should_join_moves_and_scrolls_but_keep_their_ends() {
        let touch = |phase, x| ScreenInput::Touch {
            phase,
            at: (x, 0.0),
            second: None,
        };
        let scroll = |dy| ScreenInput::Scroll {
            at: (0.5, 0.5),
            by: (0.0, dy),
        };
        let mut queued = Vec::new();
        for input in [
            touch(SimTouchPhase::Begin, 0.1),
            touch(SimTouchPhase::Move, 0.2),
            touch(SimTouchPhase::Move, 0.3),
            touch(SimTouchPhase::End, 0.3),
            scroll(0.25),
            scroll(0.5),
        ] {
            join(&mut queued, input);
        }
        assert_eq!(
            queued,
            [
                touch(SimTouchPhase::Begin, 0.1),
                touch(SimTouchPhase::Move, 0.3),
                touch(SimTouchPhase::End, 0.3),
                scroll(0.75),
            ]
        );
    }
}

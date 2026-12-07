//! Confirmed prompt delivery to agents that draw an input box (Claude Code).
//!
//! Every step is decided from the emulated screen, not from timing guesses:
//! wait for the input box, type until the box shows the full text (retyping if
//! characters were dropped), press Enter only then, and confirm the box
//! cleared and the turn was echoed. Anything else is a loud error.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::output_buffer::OutputBuffer;
use crate::pty_manager::{NativePtyHost, Pty};
use crate::screen::{ScreenTracker, squash};

#[derive(Debug, Clone)]
pub struct DeliveryOptions {
    /// How long to wait for the input box to appear.
    pub ready_timeout: Duration,
    /// The screen must stay unchanged this long once the box is ready.
    pub ready_settle: Duration,
    /// Typed text that stops changing for this long is judged dropped.
    pub type_stall: Duration,
    /// Hard cap on one typing attempt.
    pub type_timeout: Duration,
    /// Typing attempts before giving up.
    pub max_type_attempts: u32,
    /// How long after Enter before pressing Enter once more.
    pub submit_retry_after: Duration,
    /// How long to wait for the box to clear and the turn to be echoed.
    pub submit_timeout: Duration,
}

impl Default for DeliveryOptions {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(60),
            ready_settle: Duration::from_millis(300),
            type_stall: Duration::from_millis(2000),
            type_timeout: Duration::from_secs(30),
            max_type_attempts: 3,
            submit_retry_after: Duration::from_millis(2500),
            submit_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("agent input box never became ready (is the agent waiting on a dialog?)")]
    NotReady,
    #[error(
        "typed text never fully appeared in the input box after {attempts} attempts (last saw {seen} of {expected} characters)"
    )]
    TypeMismatch {
        attempts: u32,
        seen: usize,
        expected: usize,
    },
    #[error("Enter did not submit the prompt: text is still in the input box")]
    NotSubmitted,
    /// Enter emptied the input box, so the agent almost certainly took the
    /// turn; only the on-screen echo was not seen. Never retry on this.
    #[error(
        "Enter cleared the input box, so the prompt was probably submitted, but the turn was not seen echoed on screen; check the agent before sending again"
    )]
    Unconfirmed,
    /// After Enter the input box could not be found on screen (the agent was
    /// mid-redraw), so it is unknown whether the prompt was submitted or is
    /// still sitting in the box. Neither claim delivery nor retry on this.
    #[error(
        "the input box could not be read after Enter, so it is unknown whether the prompt was submitted; check the agent before sending again"
    )]
    Unobserved,
    /// The box ended up empty without an echo, but other input reached the
    /// agent during delivery (someone typing, the phone's clear key), so the
    /// empty box may be that edit rather than the submission.
    #[error(
        "other input reached the agent during delivery, so the empty input box does not show whether the prompt was submitted; check the agent before sending again"
    )]
    Interfered,
    #[error("pty write failed: {0}")]
    Io(#[from] std::io::Error),
}

const POLL: Duration = Duration::from_millis(25);
const CTRL_U: &[u8] = b"\x15";
const BACKSPACE: u8 = 0x7f;
/// How long a final verdict waits for a mid-redraw input box to reappear.
const UNOBSERVED_GRACE: Duration = Duration::from_secs(1);

/// Window size of the PTY as `(rows, cols)`, so the emulated screen wraps
/// like the real one.
fn winsize(pty: &Pty) -> (u16, u16) {
    match pty.size() {
        Some((cols, rows)) if rows > 0 && cols > 0 => (rows, cols),
        _ => (40, 120),
    }
}

/// Re-syncs the screen until `pred` holds or `deadline` passes.
async fn wait_until(
    tracker: &mut ScreenTracker,
    output: &OutputBuffer,
    deadline: Instant,
    pred: impl Fn(&ScreenTracker) -> bool,
) -> bool {
    let mut rx = output.subscribe();
    loop {
        tracker.sync(output);
        if pred(tracker) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let wait = POLL.min(deadline - now);
        let _ = tokio::time::timeout(wait, rx.changed()).await;
    }
}

fn box_text(t: &ScreenTracker) -> Option<String> {
    t.input_box().map(|b| squash(&b.text))
}

/// The box shows all of `want` (squashed), or its end when the box scrolled.
fn box_shows(t: &ScreenTracker, want: &str) -> bool {
    t.input_box().is_some_and(|b| b.shows(want))
}

async fn wait_ready(
    tracker: &mut ScreenTracker,
    output: &OutputBuffer,
    opts: &DeliveryOptions,
) -> Result<(), DeliveryError> {
    let deadline = Instant::now() + opts.ready_timeout;
    loop {
        if !wait_until(tracker, output, deadline, |t| t.is_ready()).await {
            return Err(DeliveryError::NotReady);
        }
        // Ready is only trustworthy once the screen stops redrawing. Quiet
        // time that has already passed counts: an idle box is typed into
        // at once.
        let before = output.current_offset();
        tokio::time::sleep(opts.ready_settle.saturating_sub(output.quiet_for())).await;
        tracker.sync(output);
        if output.current_offset() == before && tracker.is_ready() {
            return Ok(());
        }
    }
}

/// Empties the input box after a bad attempt. `typed` bounds how many
/// characters the box can hold: delivery only types into an empty box.
async fn clear_box(
    host: &NativePtyHost,
    fd: &Pty,
    tracker: &mut ScreenTracker,
    output: &OutputBuffer,
    typed: &str,
) -> Result<(), DeliveryError> {
    host.write_to_pty(fd, CTRL_U).await?;
    let deadline = Instant::now() + Duration::from_secs(1);
    if wait_until(tracker, output, deadline, |t| {
        box_text(t).is_some_and(|s| s.is_empty())
    })
    .await
    {
        return Ok(());
    }
    // The box text is whitespace-squashed, so its length undercounts typed
    // spaces and newlines; leftovers would stack under the next attempt.
    let n = box_text(tracker)
        .map_or(0, |s| s.chars().count())
        .max(typed.chars().count());
    host.write_to_pty(fd, &vec![BACKSPACE; n]).await?;
    let deadline = Instant::now() + Duration::from_secs(1);
    wait_until(tracker, output, deadline, |t| {
        box_text(t).is_some_and(|s| s.is_empty())
    })
    .await;
    Ok(())
}

/// Types `text` and waits until the box shows all of it. The first attempt
/// types at the speed the agent redraws; retries type slowly, in case the
/// agent took fast input for a paste.
async fn type_text(
    host: &NativePtyHost,
    fd: &Pty,
    tracker: &mut ScreenTracker,
    output: &OutputBuffer,
    text: &str,
    opts: &DeliveryOptions,
) -> Result<(), DeliveryError> {
    let want = squash(text);
    let mut seen = 0;
    for attempt in 0..opts.max_type_attempts {
        if attempt == 0 {
            host.write_echo_paced(fd, output, text).await?;
        } else {
            host.write_chunked(fd, text.as_bytes()).await?;
        }
        let hard = Instant::now() + opts.type_timeout;
        let mut last = box_text(tracker);
        let mut last_change = Instant::now();
        loop {
            let deadline = (last_change + opts.type_stall).min(hard);
            let done = wait_until(tracker, output, deadline, |t| {
                box_shows(t, &want) || box_text(t) != last
            })
            .await;
            if box_shows(tracker, &want) {
                return Ok(());
            }
            let now_text = box_text(tracker);
            if done {
                last = now_text;
                last_change = Instant::now();
                continue;
            }
            break; // stalled or timed out
        }
        seen = box_text(tracker).map_or(0, |s| s.chars().count());
        // Clear after the last attempt too: a partial prompt left in the box
        // blocks the next delivery and invites a duplicate on resend.
        clear_box(host, fd, tracker, output, text).await?;
    }
    Err(DeliveryError::TypeMismatch {
        attempts: opts.max_type_attempts,
        seen,
        expected: want.chars().count(),
    })
}

/// Delivers `text` to the agent as one submitted turn, or says why not.
pub async fn deliver_prompt(
    host: &NativePtyHost,
    fd: &Pty,
    output: &Arc<OutputBuffer>,
    text: &str,
    opts: &DeliveryOptions,
) -> Result<(), DeliveryError> {
    deliver_prompt_watching(host, fd, output, text, opts, &OtherInput::default()).await
}

/// Writes to one agent from anything but prompt delivery (a person typing,
/// the phone's keys). Lets a delivery tell an Enter that emptied the input
/// box from an edit that did, without ever holding those keys back.
#[derive(Debug, Default)]
pub struct OtherInput {
    /// `(writes started, writes still landing)`, read and changed together.
    state: std::sync::Mutex<(u64, u32)>,
}

impl OtherInput {
    fn state(&self) -> std::sync::MutexGuard<'_, (u64, u32)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Call before writing; pair with [`OtherInput::landed`] once the write
    /// returns, whatever its result.
    pub fn started(&self) {
        let mut state = self.state();
        state.0 += 1;
        state.1 += 1;
    }

    pub fn landed(&self) {
        let mut state = self.state();
        state.1 = state.1.saturating_sub(1);
    }

    /// `(writes started, writes still landing)`.
    pub fn snapshot(&self) -> (u64, u32) {
        *self.state()
    }
}

/// [`deliver_prompt`], where `other_input` tracks writes to the same agent
/// that did not come from this delivery. An empty box is only taken as a
/// probable submit when no such write started during delivery and none was
/// still landing when it began.
pub async fn deliver_prompt_watching(
    host: &NativePtyHost,
    fd: &Pty,
    output: &Arc<OutputBuffer>,
    text: &str,
    opts: &DeliveryOptions,
    other_input: &OtherInput,
) -> Result<(), DeliveryError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let (started_before, landing_before) = other_input.snapshot();
    let (rows, cols) = winsize(fd);
    let mut tracker = ScreenTracker::new(output, rows, cols);
    let want = squash(text);

    wait_ready(&mut tracker, output, opts).await?;
    type_text(host, fd, &mut tracker, output, text, opts).await?;

    let submitted = |t: &ScreenTracker| {
        t.input_box().is_some_and(|b| b.is_empty()) && (t.exceeds_screen(text) || t.echoes(text))
    };

    host.write_to_pty(fd, b"\r").await?;
    let first = Instant::now() + opts.submit_retry_after;
    if wait_until(&mut tracker, output, first, submitted).await {
        return Ok(());
    }
    // Enter may have been swallowed. Press it again only while the box still
    // holds the whole text, so a delivered prompt is never submitted twice.
    if box_shows(&tracker, &want) {
        host.write_to_pty(fd, b"\r").await?;
    }
    let last = Instant::now() + opts.submit_timeout;
    if wait_until(&mut tracker, output, last, submitted).await {
        return Ok(());
    }
    // The verdict rests on the box, so give a redraw in progress a moment to
    // finish before judging; an unseen box is not evidence either way.
    let redraw = Instant::now() + UNOBSERVED_GRACE;
    wait_until(&mut tracker, output, redraw, |t| t.input_box().is_some()).await;
    match box_text(&tracker) {
        Some(s) if !s.is_empty() => Err(DeliveryError::NotSubmitted),
        // Only an Enter that alone emptied the box counts as probably submitted.
        Some(_) if landing_before > 0 || other_input.snapshot().0 != started_before => {
            Err(DeliveryError::Interfered)
        }
        Some(_) => Err(DeliveryError::Unconfirmed),
        None => Err(DeliveryError::Unobserved),
    }
}

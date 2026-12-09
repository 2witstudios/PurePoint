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
    /// The delivery could not be recorded before it was attempted, and its
    /// sender is not local, so nothing was written (P0 gate A4).
    #[error("the delivery could not be recorded, so it was not attempted: {0}")]
    NotRecorded(String),
    /// The sender's mesh certificate was revoked before the delivery
    /// started (C20); nothing was written.
    #[error("REVOKED: the sender's mesh certificate is revoked")]
    Revoked,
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

/// The box still holds `want` (squashed), or its end when the box scrolled.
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
        if Instant::now() >= deadline {
            return Err(DeliveryError::NotReady); // never stopped redrawing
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

/// Most bytes per write on the first typing attempt. Claude Code turns input
/// that arrives in one read into a `[Pasted text]` placeholder somewhere
/// between 256 and 300 bytes (measured on 2.1.337: 256 typed, 300 pasted).
/// Each write waits until the box has echoed everything before it, so the
/// agent has read it all and one write is at most one read.
const TYPE_CHUNK: usize = 200;
/// Bytes per write on a retry, in case the agent mangled larger reads.
const RETRY_CHUNK: usize = 16;
/// The smallest write: what a box seen to show almost nothing still gets.
const MIN_CHUNK: usize = 8;

/// The typed text proved correct so far, frame by frame (see
/// [`crate::screen::InputBox::confirms`]).
struct Proof {
    want: Vec<char>,
    confirmed: usize,
    /// Whether the last frame read agreed with `want`.
    consistent: bool,
    /// The most text the box has been seen to show at once (its rows times
    /// their width). Once it scrolls, it shows at least this much.
    capacity: usize,
}

impl Proof {
    fn new(want: &str) -> Self {
        Self {
            want: want.chars().collect(),
            confirmed: 0,
            consistent: true,
            capacity: 0,
        }
    }

    /// Bytes to write next, at most `max`. A scrolled box shows only a
    /// window, and each frame must overlap what is already proved, so a
    /// write is kept to half of what the box can show (a narrow pane shows
    /// little). Before the first frame, the smallest write.
    fn chunk(&self, max: usize) -> usize {
        (self.capacity / 2).clamp(MIN_CHUNK, max.max(MIN_CHUNK))
    }

    /// Reads the current frame. Returns whether the proof moved.
    fn observe(&mut self, t: &ScreenTracker) -> bool {
        let Some(found) = t.input_box() else {
            return false; // mid-redraw: no evidence either way
        };
        let rows = found.text.lines().count().max(1);
        // Less the side borders and prompt marker.
        let row_chars = found.width.saturating_sub(6).max(1);
        self.capacity = self.capacity.max(rows * row_chars);
        let before = (self.confirmed, self.consistent);
        match found.confirms(&self.want, self.confirmed) {
            Some(k) => {
                self.confirmed = k;
                self.consistent = true;
            }
            None => self.consistent = false,
        }
        (self.confirmed, self.consistent) != before
    }

    fn complete(&self) -> bool {
        self.consistent && self.confirmed == self.want.len()
    }
}

/// Splits off the first at most `max` bytes of `rest`, on a char boundary.
fn next_chunk(rest: &str, max: usize) -> (&str, &str) {
    let mut end = rest.len().min(max);
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        end = rest.chars().next().map_or(rest.len(), char::len_utf8);
    }
    rest.split_at(end)
}

/// One typing attempt: writes `text` in chunks of at most `chunk` bytes,
/// each only once the box has proved everything before it, so input never
/// queues up into a read the agent would take for a paste. Returns the
/// proof: complete when the box proves the whole text, short when it stalls
/// or the frame contradicts it.
async fn type_attempt(
    host: &NativePtyHost,
    fd: &Pty,
    tracker: &mut ScreenTracker,
    output: &OutputBuffer,
    text: &str,
    chunk: usize,
    opts: &DeliveryOptions,
) -> Result<Proof, DeliveryError> {
    let mut proof = Proof::new(&squash(text));
    let _perf = crate::perf::span("pty_type");
    let mut rx = output.subscribe();
    let hard = Instant::now() + opts.type_timeout;
    let mut last_change = Instant::now();
    let mut rest = text;
    let mut written = 0; // squashed chars written so far
    // Size the first write by the box as drawn now.
    tracker.sync(output);
    proof.observe(tracker);
    loop {
        // Everything written so far is on screen: write the next chunk.
        if proof.consistent && proof.confirmed >= written && !rest.is_empty() {
            let (now, tail) = next_chunk(rest, proof.chunk(chunk));
            rx.borrow_and_update();
            host.write_to_pty(fd, now.as_bytes()).await?;
            written += squash(now).chars().count();
            rest = tail;
            last_change = Instant::now();
        }
        tracker.sync(output);
        if proof.observe(tracker) {
            last_change = Instant::now();
        }
        if rest.is_empty() && proof.complete() {
            return Ok(proof);
        }
        if proof.consistent && proof.confirmed >= written && !rest.is_empty() {
            continue;
        }
        let deadline = (last_change + opts.type_stall).min(hard);
        let now = Instant::now();
        if now >= deadline {
            return Ok(proof); // stalled, or the box contradicts the text
        }
        let _ = tokio::time::timeout(POLL.min(deadline - now), rx.changed()).await;
    }
}

/// Types `text` and waits until the box proves all of it was typed. Retries
/// type in smaller chunks, in case the agent mangled larger reads.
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
        let chunk = if attempt == 0 {
            TYPE_CHUNK
        } else {
            RETRY_CHUNK
        };
        let proof = type_attempt(host, fd, tracker, output, text, chunk, opts).await?;
        if proof.complete() {
            return Ok(());
        }
        seen = proof.confirmed;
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

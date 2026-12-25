//! One simulator pane's live view of one of the machine's simulators (SIM, `docs/product/simulator.md`).
//!
//! The simulator runs on the project's daemon's machine: this PC's daemon (an Android emulator)
//! or a mesh machine's over the virtual machine socket (a Mac's iOS simulators), exactly as a
//! browser pane's tab does. A session holds one `sim_attach` stream on the shared attach loop
//! (`crate::viewer::stream`: retries, stale input, size replay), forwards what the daemon
//! streams to the pane and writes the pane's `sim` ops on the same connection, where they act
//! as the person.
//!
//! What is the simulator's own:
//! - a simulator that is turned off does not end the stream: the daemon sends its state with
//!   `power: off` and frames follow again once something opens it (the pane's Start button
//!   sends `open` as a one-shot request, not on this stream);
//! - `sim_closed` ends the session ([`SimEvent::Closed`]), and is the daemon's answer only when
//!   the simulator is gone (`removed`, also for an attach to one that no longer exists) or
//!   another project's agent has it (`in_use`);
//! - any other error answering the attach (`SIM_UNAVAILABLE`, `SIM_NOT_READY`, ...) is shown as
//!   an error with Try Again ([`SimEvent::Failed`]), not as a removed simulator; those that
//!   pass by themselves (`viewer::stream::PASSING_CODES`) are retried;
//! - an error on a live stream is a refused op, shown for a moment ([`SimEvent::Notice`]); but a
//!   `SIM_*` error before the stream's first state or frame is the daemon refusing it right
//!   after attaching, which sends nothing more: it ends the session, as an error with Try Again;
//! - a screenshot or recording saved on the daemon's machine is reported ([`SimEvent::Saved`]).

use pu_core::protocol::{Request, Response, SimApp, SimClosedReason, SimInfo, SimOp};
use serde::Serialize;

use crate::daemon::client::DaemonClient;
use crate::viewer::stream::{Step, Stream, Timing, Viewer, passes};

/// What the session tells the view.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SimEvent {
    /// The simulator the session shows, or its new state (power, driver, screen, progress,
    /// problem). `sim` keeps the protocol's snake_case fields (`SimInfo`).
    Sim { sim: Box<SimInfo> },
    /// The stream is attached; frames follow while the simulator is on.
    Live,
    /// One frame: `data` is the daemon's base64 JPEG, unchanged, `width` x `height` pixels
    /// before turning; turn it `rotation` degrees clockwise to show it upright. Ack `seq`
    /// once drawn.
    Frame {
        seq: u64,
        data: String,
        width: u32,
        height: u32,
        rotation: u16,
    },
    /// A screenshot (PNG) or recording (MP4) saved on the simulator's machine.
    Saved { what: Saved, path: String },
    /// The apps an `install` (or `apps`) on the stream answered; `app_id` keeps snake case.
    Apps { apps: Vec<SimApp> },
    /// An op on the stream was done, with nothing more to tell (`install` of an app whose id
    /// could not be told answers this).
    Done,
    /// A transient problem to show over the screen (a refused op).
    Notice { code: String, message: String },
    /// The connection failed; the session tries again after `delay_ms`.
    Retrying {
        attempt: u32,
        delay_ms: u64,
        message: String,
    },
    /// The stream is over: the simulator is gone, or another project's agent has it.
    Closed {
        reason: SimClosedReason,
        message: String,
    },
    /// The daemon refused the attach in a way only the person can fix. The session has ended.
    Failed { code: String, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Saved {
    Screenshot,
    Recording,
}

/// How a pane opens its session.
#[derive(Debug, Clone)]
pub struct SimOptions {
    pub project_root: String,
    pub sim_id: String,
    pub timing: Timing,
}

impl SimOptions {
    pub fn new(project_root: impl Into<String>, sim_id: impl Into<String>) -> Self {
        Self {
            project_root: project_root.into(),
            sim_id: sim_id.into(),
            timing: Timing::default(),
        }
    }
}

/// The message the pane shows for a final error.
pub fn describe(code: &str, message: &str) -> String {
    match code {
        "SIM_UNAVAILABLE" if message.is_empty() => {
            "The project's machine cannot run simulators yet. Update PurePoint there.".into()
        }
        _ => message.to_string(),
    }
}

/// A running simulator session. Dropping it closes the connection.
pub struct SimSession(Stream<SimViewer>);

impl SimSession {
    /// Start streaming on the current Tokio runtime.
    pub fn start(
        client: DaemonClient,
        options: SimOptions,
        sink: crate::viewer::stream::Sink<SimEvent>,
    ) -> Self {
        let viewer = SimViewer {
            project_root: options.project_root,
            sim_id: options.sim_id,
            watching: false,
            begun: false,
        };
        Self(Stream::start(client, viewer, options.timing, sink))
    }

    /// An op on the session's simulator (a `None` sim id means it). Dropped while the stream
    /// is down, except `resize`, which is kept for the next attach.
    pub fn send(&self, op: SimOp) {
        self.0.send(op);
    }

    /// An op made for live stream `stream` (counted from 1, one per `Live` event): dropped
    /// if another stream is live by then, except a `resize`.
    pub fn send_on(&self, op: SimOp, stream: u64) {
        self.0.send_on(op, stream);
    }
}

pub(crate) struct SimViewer {
    project_root: String,
    sim_id: String,
    /// The daemon refused this viewer as one that may only watch: it sends no size again.
    watching: bool,
    /// This attach sent a state or a frame, which a stream that works does at once.
    begun: bool,
}

impl Viewer for SimViewer {
    type Op = SimOp;
    type Event = SimEvent;

    fn attach(&self) -> Request {
        Request::SimAttach {
            project_root: self.project_root.clone(),
            sim_id: self.sim_id.clone(),
        }
    }

    fn attached(&mut self, first: Response) -> Step<SimEvent> {
        self.begun = false;
        match first {
            Response::SimAttached { sim } => Step::Go(vec![SimEvent::Sim { sim: Box::new(sim) }]),
            Response::SimClosed {
                reason, message, ..
            } => Step::End(SimEvent::Closed { reason, message }),
            // The machine is out of reach for now, or its session is being opened again.
            Response::Error { message, code, .. } if passes(&code) => Step::Retry(message),
            Response::Error { code, message, .. } => {
                let message = describe(&code, &message);
                Step::End(SimEvent::Failed { code, message })
            }
            _ => Step::Retry("Unexpected reply from the daemon".into()),
        }
    }

    fn line(&mut self, response: Response) -> Step<SimEvent> {
        let event = match response {
            Response::SimFrame {
                seq,
                data,
                width,
                height,
                rotation,
                ..
            } => {
                self.begun = true;
                SimEvent::Frame {
                    seq,
                    data,
                    width,
                    height,
                    rotation,
                }
            }
            Response::SimState { sim } | Response::Sim { sim } | Response::SimAttached { sim } => {
                self.begun = true;
                SimEvent::Sim { sim: Box::new(sim) }
            }
            Response::SimClosed {
                reason, message, ..
            } => return Step::End(SimEvent::Closed { reason, message }),
            Response::SimScreenshot { path, .. } => SimEvent::Saved {
                what: Saved::Screenshot,
                path,
            },
            Response::SimRecording { path, .. } => SimEvent::Saved {
                what: Saved::Recording,
                path,
            },
            Response::SimApps { apps, .. } => SimEvent::Apps { apps },
            Response::Ok => SimEvent::Done,
            // Attached, then refused after all: the daemon sends nothing more.
            Response::Error { code, message, .. } if !self.begun && code.starts_with("SIM_") => {
                let message = describe(&code, &message);
                return Step::End(SimEvent::Failed { code, message });
            }
            Response::Error { code, message, .. } => {
                self.watching |= code == "not_granted";
                SimEvent::Notice { code, message }
            }
            _ => return Step::Go(Vec::new()),
        };
        Step::Go(vec![event])
    }

    fn request(&self, op: SimOp) -> Request {
        Request::Sim {
            project_root: self.project_root.clone(),
            caller: None,
            op,
        }
    }

    fn is_resize(op: &SimOp) -> bool {
        matches!(op, SimOp::Resize { .. })
    }

    fn replays_size(&self) -> bool {
        !self.watching
    }

    fn live() -> SimEvent {
        SimEvent::Live
    }

    fn retrying(attempt: u32, delay_ms: u64, message: String) -> SimEvent {
        SimEvent::Retrying {
            attempt,
            delay_ms,
            message,
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;

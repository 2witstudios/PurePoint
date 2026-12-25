//! One simulator: who has it, who watches it, and what its clients see of it.
//!
//! The rules live here and hold whatever the engines do:
//! - one agent at a time has it (its *claim*), and with it the project it works in;
//! - a person drives only through a pane showing it, and agents only read meanwhile;
//! - the last pane going away hands it back to agents.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pu_core::protocol::{
    SimButton, SimClaim, SimClosedReason, SimDriver, SimInfo, SimInputEvent, SimKind,
    SimOrientation, SimPlatform, SimPower, SimProblem, SimProgress, SimScreen, SimTouchPhase,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::outline::Shown;
use super::seams::{Machine, Recording, Screen, ScreenEvent, ScreenInput};
use super::{SimError, SimResult};
use crate::viewers::Audience;

/// An agent that does nothing with its simulator for this long loses it.
pub const CLAIM_IDLE: Duration = Duration::from_secs(10 * 60);
/// Longest side of the video, in pixels: sharp on a phone-sized pane, and still under
/// 120 ms from a touch to the changed picture.
const LONGEST: u32 = 1200;
/// Sizes are rounded up to this, so dragging a pane's edge does not restart the video at
/// every pixel.
const SIZE_STEP: u32 = 200;

/// One video frame, shared by every viewer.
#[derive(Debug)]
pub struct Frame {
    pub seq: u64,
    pub data: String,
    pub width: u32,
    pub height: u32,
    pub rotation: u16,
}

/// A pane showing the simulator.
#[derive(Debug)]
pub struct Viewer {
    pub project: String,
    /// The longest side it draws, in pixels.
    longest: Mutex<Option<u32>>,
    /// Where its fingers are, while down.
    finger: Mutex<Option<ScreenInput>>,
    closed: watch::Sender<bool>,
    why: Mutex<Option<(SimClosedReason, String)>>,
}

impl Viewer {
    pub fn closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    /// Why its stream is over.
    pub fn why(&self) -> (SimClosedReason, String) {
        lock(&self.why)
            .clone()
            .unwrap_or_else(|| (SimClosedReason::Removed, "the simulator is gone".into()))
    }

    fn close(&self, reason: SimClosedReason, message: String) {
        lock(&self.why).get_or_insert((reason, message));
        self.closed.send_replace(true);
    }
}

struct Claim {
    agent: String,
    project: String,
    used: Instant,
    /// The daemon runs the agent, so it knows when it ends. Others end by idling.
    ours: bool,
}

struct State {
    claim: Option<Claim>,
    /// Last use by an agent or a viewer.
    used: Instant,
    /// The boot this daemon started, if it did: only that one may it turn off by itself.
    started: Option<String>,
    portrait: Option<(f64, f64)>,
    shown: Vec<Shown>,
    next_ref: u64,
    screen: Option<Arc<dyn Screen>>,
    recording: Option<(Box<dyn Recording>, PathBuf)>,
}

pub struct Sim {
    /// The daemon's id for it: stable, and opaque to clients.
    pub id: String,
    pub platform: SimPlatform,
    /// The platform's.
    pub native: String,
    info: watch::Sender<SimInfo>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    seq: AtomicU64,
    audience: Audience,
    viewers: Mutex<Vec<Arc<Viewer>>>,
    state: Mutex<State>,
    /// Held while it is turned on or off.
    pub power: tokio::sync::Mutex<()>,
    /// Held while an agent's action or outline runs: the control engine takes one at a time.
    pub acting: tokio::sync::Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn sim_id(platform: SimPlatform, native: &str) -> String {
    match platform {
        SimPlatform::Ios => format!("ios:{native}"),
        SimPlatform::Android => format!("android:{native}"),
    }
}

fn unit(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl Sim {
    pub fn new(
        platform: SimPlatform,
        machine: &Machine,
        buttons: Vec<SimButton>,
        made_by_purepoint: bool,
    ) -> Self {
        let id = sim_id(platform, &machine.id);
        let info = SimInfo {
            sim_id: id.clone(),
            name: machine.name.clone(),
            platform,
            kind: SimKind::Simulator,
            os_version: machine.os_version.clone(),
            made_by_purepoint,
            power: if machine.on {
                SimPower::On
            } else {
                SimPower::Off
            },
            driver: SimDriver::Agent,
            claim: None,
            viewers: 0,
            screen: None,
            appearance: None,
            recording: false,
            progress: None,
            problem: None,
            buttons,
        };
        Self {
            id,
            platform,
            native: machine.id.clone(),
            info: watch::Sender::new(info),
            frames: watch::Sender::new(None),
            seq: AtomicU64::new(0),
            audience: Audience::default(),
            viewers: Mutex::default(),
            state: Mutex::new(State {
                claim: None,
                used: Instant::now(),
                started: None,
                portrait: None,
                shown: Vec::new(),
                next_ref: 1,
                screen: None,
                recording: None,
            }),
            power: tokio::sync::Mutex::default(),
            acting: tokio::sync::Mutex::default(),
        }
    }

    // --- What clients see ---

    pub fn info(&self) -> SimInfo {
        self.info.borrow().clone()
    }

    pub fn subscribe_info(&self) -> watch::Receiver<SimInfo> {
        self.info.subscribe()
    }

    pub fn subscribe_frames(&self) -> watch::Receiver<Option<Arc<Frame>>> {
        self.frames.subscribe()
    }

    pub fn name(&self) -> String {
        self.info.borrow().name.clone()
    }

    /// Changes the info, and tells the viewers if that changed anything.
    pub fn update(&self, change: impl FnOnce(&mut SimInfo)) {
        self.info.send_if_modified(|info| {
            let before = info.clone();
            change(info);
            *info != before
        });
    }

    pub fn is_on(&self) -> bool {
        self.info.borrow().power == SimPower::On
    }

    pub fn progress(&self, message: &str, percent: Option<u8>) {
        self.update(|info| {
            info.progress = Some(SimProgress {
                message: message.into(),
                percent,
            });
        });
    }

    /// Shows what went wrong, until the next `open`.
    pub fn problem(&self, error: &SimError) {
        self.update(|info| {
            info.progress = None;
            info.problem = Some(SimProblem {
                code: error.code.into(),
                message: error.message.clone(),
            });
        });
    }

    // --- The agent that has it ---

    /// Gives it to `agent`. Says whether the agent did not have it before.
    pub fn claim(&self, agent: &str, project: &str, ours: bool) -> SimResult<bool> {
        let mut state = lock(&self.state);
        if let Some(claim) = &mut state.claim {
            if claim.agent != agent {
                return Err(self.taken(claim));
            }
            claim.used = Instant::now();
            return Ok(false);
        }
        let elsewhere: Vec<Arc<Viewer>> = lock(&self.viewers)
            .iter()
            .filter(|viewer| viewer.project != project)
            .cloned()
            .collect();
        if !elsewhere.is_empty() && self.info.borrow().driver == SimDriver::Human {
            return Err(self.human());
        }
        let now = Instant::now();
        state.used = now;
        state.shown.clear();
        state.claim = Some(Claim {
            agent: agent.into(),
            project: project.into(),
            used: now,
            ours,
        });
        self.update(|info| {
            info.claim = Some(SimClaim {
                agent_id: Some(agent.into()),
                project_root: Some(project.into()),
            });
        });
        drop(state);
        for viewer in elsewhere {
            viewer.close(
                SimClosedReason::InUse,
                format!("An agent in {project} is using {}.", self.name()),
            );
        }
        Ok(true)
    }

    /// Ends the claim, if `whose` says so of its agent. Returns a recording it left running.
    pub fn release(
        &self,
        whose: impl FnOnce(&str) -> bool,
    ) -> Option<(Box<dyn Recording>, PathBuf)> {
        let mut state = lock(&self.state);
        if !state.claim.as_ref().is_some_and(|c| whose(&c.agent)) {
            return None;
        }
        state.claim = None;
        state.used = Instant::now();
        state.shown.clear();
        let recording = state.recording.take();
        self.update(|info| {
            info.claim = None;
            info.recording = false;
        });
        recording
    }

    pub fn claimed_by(&self, agent: &str) -> bool {
        lock(&self.state)
            .claim
            .as_ref()
            .is_some_and(|claim| claim.agent == agent)
    }

    /// When the claim was last used, for the agent's newest one.
    pub fn claim_used(&self) -> Option<Instant> {
        lock(&self.state).claim.as_ref().map(|claim| claim.used)
    }

    fn taken(&self, claim: &Claim) -> SimError {
        SimError::new(
            "SIM_IN_USE",
            format!(
                "agent {} in {} is using {}; name another simulator (`pu sim list`), or wait",
                claim.agent,
                claim.project,
                self.name()
            ),
        )
    }

    /// The refusal while a person drives.
    pub fn human(&self) -> SimError {
        SimError::new(
            "SIM_HUMAN_DRIVING",
            format!(
                "a person is using {}; you can still look (snapshot, screenshot, logs)",
                self.name()
            ),
        )
    }

    /// Whether `agent` may do something here that `acts` or only looks.
    pub fn check_agent(&self, agent: &str, acts: bool) -> SimResult<()> {
        let mut state = lock(&self.state);
        match &mut state.claim {
            Some(claim) if claim.agent == agent => claim.used = Instant::now(),
            Some(claim) => return Err(self.taken(claim)),
            None => {
                return Err(SimError::new(
                    "SIM_NOT_OPEN",
                    format!("open {} first (`pu sim open`)", self.name()),
                ));
            }
        }
        state.used = Instant::now();
        drop(state);
        self.check_driver(acts)
    }

    /// Whether the person may, from a terminal and so not at a pane.
    pub fn check_person(&self, acts: bool) -> SimResult<()> {
        let mut state = lock(&self.state);
        if let Some(claim) = state.claim.as_ref().filter(|_| acts) {
            return Err(self.taken(claim));
        }
        state.used = Instant::now();
        drop(state);
        self.check_driver(acts)
    }

    fn check_driver(&self, acts: bool) -> SimResult<()> {
        if acts && self.info.borrow().driver == SimDriver::Human {
            return Err(self.human());
        }
        Ok(())
    }

    /// Whether the claim is over: its agent ended, or has not used it for [`CLAIM_IDLE`].
    /// It does not run down while a person drives, when the agent cannot act.
    pub fn claim_over(&self, alive: impl FnOnce(&str) -> bool) -> bool {
        let driven = self.info.borrow().driver == SimDriver::Human;
        let mut state = lock(&self.state);
        let Some(claim) = &mut state.claim else {
            return false;
        };
        if driven {
            claim.used = Instant::now();
        }
        claim.used.elapsed() >= CLAIM_IDLE || (claim.ours && !alive(&claim.agent))
    }

    /// How long nobody has had or watched it.
    pub fn unused_for(&self) -> Option<Duration> {
        let watched = !self.audience.is_empty();
        let mut state = lock(&self.state);
        if watched || state.claim.is_some() {
            state.used = Instant::now();
            return None;
        }
        Some(state.used.elapsed())
    }

    // --- Viewers ---

    /// Whether a pane of `project` may show it: not while an agent of another one has it.
    pub fn check_project(&self, project: &str) -> SimResult<()> {
        match &lock(&self.state).claim {
            Some(claim) if claim.project != project => Err(self.taken(claim)),
            _ => Ok(()),
        }
    }

    /// Counts a pane of `project` in.
    pub fn attach(&self, project: &str) -> SimResult<Arc<Viewer>> {
        let viewer = Arc::new(Viewer {
            project: project.into(),
            longest: Mutex::default(),
            finger: Mutex::default(),
            closed: watch::Sender::new(false),
            why: Mutex::default(),
        });
        {
            let state = lock(&self.state);
            if let Some(claim) = state.claim.as_ref().filter(|c| c.project != project) {
                return Err(self.taken(claim));
            }
            lock(&self.viewers).push(viewer.clone());
        }
        self.audience.enter(|_| self.show_video());
        self.update(|info| info.viewers += 1);
        Ok(viewer)
    }

    /// Counts a pane out, lifting a finger it left down.
    pub fn detach(&self, viewer: &Arc<Viewer>) {
        lock(&self.viewers).retain(|other| !Arc::ptr_eq(other, viewer));
        if let Some(ScreenInput::Touch { at, second, .. }) = lock(&viewer.finger).take()
            && let Some(screen) = self.screen()
        {
            let phase = SimTouchPhase::End;
            let _ = screen.send(ScreenInput::Touch { phase, at, second });
        }
        lock(&self.state).used = Instant::now();
        self.audience.leave(|last| {
            self.show_video();
            if last {
                // Stale by the time anyone attaches again.
                self.frames.send_replace(None);
                // Control belongs to a person at a pane: with none left, agents resume.
                self.update(|info| info.driver = SimDriver::Agent);
            }
        });
        self.update(|info| info.viewers = info.viewers.saturating_sub(1));
    }

    /// Ends every viewer's stream: the simulator no longer exists.
    pub fn removed(&self) {
        self.set_screen(None);
        for viewer in lock(&self.viewers).iter() {
            viewer.close(
                SimClosedReason::Removed,
                format!("{} was deleted.", self.name()),
            );
        }
    }

    /// Hands it to the person at a pane, or back to agents.
    pub fn set_driver(&self, driver: SimDriver) -> SimResult<()> {
        let set = || self.update(|info| info.driver = driver);
        match driver {
            SimDriver::Agent => set(),
            SimDriver::Human if self.audience.while_watched(set) => {}
            SimDriver::Human => {
                return Err(SimError::new(
                    "SIM_NO_VIEWER",
                    "take control from a pane showing this simulator",
                ));
            }
        }
        Ok(())
    }

    /// What a person did at `viewer`. Doing something takes control.
    pub fn input(&self, viewer: &Viewer, event: SimInputEvent) -> SimResult<()> {
        self.set_driver(SimDriver::Human)?;
        let input = match event {
            SimInputEvent::Touch {
                phase,
                x,
                y,
                x2,
                y2,
            } => ScreenInput::Touch {
                phase,
                at: (unit(x), unit(y)),
                second: x2.zip(y2).map(|(x, y)| (unit(x), unit(y))),
            },
            SimInputEvent::Scroll { x, y, dx, dy } => {
                if !(dx.is_finite() && dy.is_finite()) {
                    return Ok(());
                }
                ScreenInput::Scroll {
                    at: (unit(x), unit(y)),
                    by: (dx, dy),
                }
            }
            SimInputEvent::Key { action, code } => ScreenInput::Key { action, code },
            SimInputEvent::Text { text } => ScreenInput::Text(text),
            SimInputEvent::Button { button } => {
                self.check_button(button)?;
                ScreenInput::Button(button)
            }
        };
        if let ScreenInput::Touch { phase, .. } = &input {
            *lock(&viewer.finger) = (*phase != SimTouchPhase::End).then(|| input.clone());
        }
        self.live()?.send(input)
    }

    pub fn check_button(&self, button: SimButton) -> SimResult<()> {
        if self.info.borrow().buttons.contains(&button) {
            return Ok(());
        }
        Err(SimError::new(
            "SIM_NO_BUTTON",
            format!("{} has no such button", self.name()),
        ))
    }

    pub fn resize(&self, viewer: &Viewer, width: u32, height: u32) {
        *lock(&viewer.longest) = Some(width.max(height));
        self.show_video();
    }

    /// Pictures as large as the largest viewer needs, or none.
    fn show_video(&self) {
        let longest = lock(&self.viewers)
            .iter()
            .map(|viewer| lock(&viewer.longest).unwrap_or(LONGEST))
            .max()
            .map(|size| {
                size.div_ceil(SIZE_STEP)
                    .max(2)
                    .saturating_mul(SIZE_STEP)
                    .min(LONGEST)
            });
        if let Some(screen) = self.screen() {
            screen.video(longest);
        }
    }

    // --- The live screen ---

    pub fn screen(&self) -> Option<Arc<dyn Screen>> {
        lock(&self.state).screen.clone()
    }

    /// The live screen, or why there is none.
    pub fn live(&self) -> SimResult<Arc<dyn Screen>> {
        self.screen().ok_or_else(|| {
            let message = match self.info.borrow().power {
                SimPower::Off | SimPower::ShuttingDown => "is off; open it first",
                SimPower::Booting => "is still starting",
                SimPower::On => "is not connected; open it first",
            };
            SimError::new("SIM_NOT_READY", format!("{} {message}", self.name()))
        })
    }

    /// Shows `screen` from now on, or none.
    pub fn set_screen(&self, screen: Option<Arc<dyn Screen>>) {
        let gone = screen.is_none();
        // Dropped after the lock: it may end a connection.
        let _old = std::mem::replace(&mut lock(&self.state).screen, screen);
        if gone {
            lock(&self.state).shown.clear();
            self.frames.send_replace(None);
        }
        self.show_video();
    }

    /// A picture or a turn from the live screen. `Lost` is the manager's to deal with.
    pub fn on_screen(&self, event: ScreenEvent) {
        match event {
            ScreenEvent::Picture(picture) => {
                let rotation = match self.info.borrow().screen.map(|s| s.orientation) {
                    None | Some(SimOrientation::Portrait) => 0,
                    // Android's pictures come upright already, so wider than tall.
                    _ if picture.width > picture.height => 0,
                    Some(SimOrientation::LandscapeLeft) => 90,
                    Some(SimOrientation::PortraitUpsideDown) => 180,
                    Some(SimOrientation::LandscapeRight) => 270,
                };
                // Under the count, so none is kept once the last viewer has left.
                self.audience.while_watched(|| {
                    let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
                    self.frames.send_replace(Some(Arc::new(Frame {
                        seq,
                        data: picture.data,
                        width: picture.width,
                        height: picture.height,
                        rotation,
                    })));
                });
            }
            ScreenEvent::Turned(orientation) => self.turned(Some(orientation)),
            ScreenEvent::Lost => {}
        }
    }

    pub fn set_portrait(&self, size: (f64, f64)) {
        lock(&self.state).portrait = Some(size);
        self.turned(None);
    }

    fn turned(&self, orientation: Option<SimOrientation>) {
        let Some((width, height)) = lock(&self.state).portrait else {
            return;
        };
        self.update(|info| {
            let orientation = orientation
                .or(info.screen.map(|s| s.orientation))
                .unwrap_or_default();
            let (width, height) = match orientation {
                SimOrientation::Portrait | SimOrientation::PortraitUpsideDown => (width, height),
                SimOrientation::LandscapeLeft | SimOrientation::LandscapeRight => (height, width),
            };
            info.screen = Some(SimScreen {
                width,
                height,
                orientation,
            });
        });
    }

    /// `(x, y)` in points as a fraction of the upright screen.
    pub fn fraction(&self, (x, y): (f64, f64)) -> SimResult<(f64, f64)> {
        let screen = self.info.borrow().screen;
        let screen = screen
            .ok_or_else(|| SimError::new("SIM_NOT_READY", "the screen's size is not known yet"))?;
        if !(0.0..=screen.width).contains(&x) || !(0.0..=screen.height).contains(&y) {
            return Err(SimError::new(
                "SIM_OFF_SCREEN",
                format!(
                    "({x:.0}, {y:.0}) is outside the screen ({:.0}×{:.0}); scroll to it first",
                    screen.width, screen.height
                ),
            ));
        }
        Ok((x / screen.width, y / screen.height))
    }

    // --- Refs, recording, and who turned it on ---

    pub fn shown(&self) -> Vec<Shown> {
        lock(&self.state).shown.clone()
    }

    /// Makes `render`'s outline the latest one, its refs numbered on from the last.
    pub fn show(&self, render: impl FnOnce(u64) -> (String, Vec<Shown>)) -> String {
        let mut state = lock(&self.state);
        let (tree, shown) = render(state.next_ref);
        state.next_ref += shown.len() as u64;
        state.shown = shown;
        tree
    }

    pub fn start_recording(&self, recording: Box<dyn Recording>, to: PathBuf) {
        lock(&self.state).recording = Some((recording, to));
        self.update(|info| info.recording = true);
    }

    pub fn take_recording(&self) -> Option<(Box<dyn Recording>, PathBuf)> {
        let recording = lock(&self.state).recording.take();
        self.update(|info| info.recording = false);
        recording
    }

    pub fn started(&self) -> Option<String> {
        lock(&self.state).started.clone()
    }

    pub fn set_started(&self, boot: Option<String>) {
        lock(&self.state).started = boot;
    }
}

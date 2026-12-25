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
    SimButton, SimClaim, SimClosedReason, SimDriver, SimInfo, SimInputEvent, SimKeyAction, SimKind,
    SimOrientation, SimPlatform, SimPower, SimProblem, SimProgress, SimScreen, SimTouchPhase,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::files::NewFile;
use super::outline::Shown;
use super::seams::{Machine, Recording, Screen, ScreenEvent, ScreenInput};
use super::{Asker, SimError, SimResult};
use crate::viewers::Audience;

/// An agent that does nothing with its simulator for this long loses it.
pub const CLAIM_IDLE: Duration = Duration::from_secs(10 * 60);
/// A simulator nobody uses is let go of after this long, and turned off if the daemon
/// turned it on.
pub const REST_AFTER: Duration = Duration::from_secs(15 * 60);
/// A recording ends by itself after this long, so a forgotten one cannot fill the disk.
pub const LONGEST_RECORDING: Duration = Duration::from_secs(30 * 60);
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

/// What one viewer has down: its fingers and its keys. Only the viewer that last did
/// something has anything down, so nothing stays down that nobody can lift.
#[derive(Debug, Default)]
struct Held {
    /// The viewer's address, which stays its own until it detaches.
    by: usize,
    finger: Option<ScreenInput>,
    /// By place, in the order they went down.
    keys: Vec<String>,
}

fn address(viewer: &Viewer) -> usize {
    std::ptr::from_ref(viewer).addr()
}

/// Holds why text did not arrive, for whoever sent it.
type Failed = watch::Sender<Option<SimError>>;

/// A pane showing the simulator.
#[derive(Debug)]
pub struct Viewer {
    pub project: String,
    /// On another machine.
    pub peer: bool,
    /// The longest side it draws, in pixels.
    longest: Mutex<Option<u32>>,
    closed: watch::Sender<bool>,
    /// Why the last thing it sent that was answered at once did not work after all.
    failed: Failed,
    why: Mutex<Option<(SimClosedReason, String)>>,
}

impl Viewer {
    pub fn closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    pub fn failed(&self) -> watch::Receiver<Option<SimError>> {
        self.failed.subscribe()
    }

    /// Tells it so.
    pub fn fail(&self, error: SimError) {
        self.failed.send_replace(Some(error));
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

impl Claim {
    /// An agent id is only what the asker says: the project is what it was checked for.
    fn is(&self, agent: &str, project: &str) -> bool {
        self.agent == agent && self.project == project
    }
}

/// A recording under way, and where it goes.
pub struct Taping {
    pub recording: Box<dyn Recording>,
    pub file: NewFile,
    /// Whose it is.
    pub project: String,
    pub since: Instant,
}

impl Taping {
    /// Stops it and puts it in its place.
    pub async fn save(self) -> SimResult<PathBuf> {
        match self.recording.finish().await {
            Ok(()) => self.file.keep(),
            Err(why) => Err(self.file.leave(why)),
        }
    }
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
    /// A turn the screen did not follow: what was asked for, and what it showed instead.
    untaken: Option<(SimOrientation, SimOrientation)>,
    /// The boot that screen was connected to.
    connected: Option<String>,
    /// When it was first seen, or last turned on or off here.
    settled: Instant,
    taping: Option<Taping>,
    /// How often starting it failed, and why the last time.
    failures: (u64, Option<SimError>),
}

/// A slow button on its way.
pub struct Pressing(Arc<Sim>, SimButton);

impl Drop for Pressing {
    fn drop(&mut self) {
        lock(&self.0.pressing).retain(|button| *button != self.1);
    }
}

pub struct Sim {
    /// The daemon's id for it: stable, and opaque to clients.
    pub id: String,
    pub platform: SimPlatform,
    /// The platform's.
    pub native: String,
    iphone: bool,
    info: watch::Sender<SimInfo>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    seq: AtomicU64,
    audience: Audience,
    viewers: Mutex<Vec<Arc<Viewer>>>,
    held: Mutex<Held>,
    /// Told when the text sent last does not arrive.
    typed_by: Mutex<Option<Failed>>,
    state: Mutex<State>,
    /// Where an agent's finger is, while down.
    agents_finger: Mutex<Option<(f64, f64)>>,
    /// Held while it is turned on or off.
    pub power: tokio::sync::Mutex<()>,
    /// Held while an agent's action or outline runs: the control engine takes one at a time.
    pub acting: tokio::sync::Mutex<()>,
    /// The slow buttons a pane pressed that are not done yet.
    pressing: Mutex<Vec<SimButton>>,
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

/// A quarter turn clockwise, or with `left` the other way.
fn quarter_turn(from: SimOrientation, left: bool) -> SimOrientation {
    use SimOrientation::{LandscapeLeft, LandscapeRight, Portrait, PortraitUpsideDown};
    match (from, left) {
        (Portrait, false) | (PortraitUpsideDown, true) => LandscapeLeft,
        (LandscapeLeft, false) | (LandscapeRight, true) => PortraitUpsideDown,
        (PortraitUpsideDown, false) | (Portrait, true) => LandscapeRight,
        (LandscapeRight, false) | (LandscapeLeft, true) => Portrait,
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
            iphone: machine.iphone,
            info: watch::Sender::new(info),
            frames: watch::Sender::new(None),
            seq: AtomicU64::new(0),
            audience: Audience::default(),
            viewers: Mutex::default(),
            held: Mutex::default(),
            typed_by: Mutex::default(),
            state: Mutex::new(State {
                claim: None,
                used: Instant::now(),
                started: None,
                portrait: None,
                shown: Vec::new(),
                next_ref: 1,
                screen: None,
                untaken: None,
                connected: None,
                settled: Instant::now(),
                taping: None,
                failures: (0, None),
            }),
            agents_finger: Mutex::default(),
            power: tokio::sync::Mutex::default(),
            acting: tokio::sync::Mutex::default(),
            pressing: Mutex::default(),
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

    pub fn failures(&self) -> u64 {
        lock(&self.state).failures.0
    }

    /// Why starting it failed, if it has since there were `before` failures.
    pub fn failed_since(&self, before: u64) -> Option<SimError> {
        let state = lock(&self.state);
        let (count, why) = &state.failures;
        why.clone().filter(|_| *count > before)
    }

    pub fn failed(&self, why: &SimError) {
        let mut state = lock(&self.state);
        state.failures = (state.failures.0 + 1, Some(why.clone()));
    }

    // --- The agent that has it ---

    /// Gives it to `agent` of the asker's project. Says whether it did not have it before.
    pub fn claim(&self, agent: &str, asker: Asker<'_>, ours: bool) -> SimResult<bool> {
        let project = asker.project;
        let mut state = lock(&self.state);
        if let Some(claim) = &mut state.claim {
            if !claim.is(agent, project) {
                return Err(self.taken(claim, asker));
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
        // Another project's recording must not go on to show what this one does.
        if state.taping.as_ref().is_some_and(|t| t.project != project) {
            super::save_later(state.taping.take());
            self.update(|info| info.recording = false);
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
            let who = match viewer.peer {
                true => "Another project",
                false => &format!("An agent in {project}"),
            };
            viewer.close(
                SimClosedReason::InUse,
                format!("{who} is using {}.", self.name()),
            );
        }
        Ok(true)
    }

    /// Ends the claim, if `whose` says so of its agent and project. Returns a recording it
    /// left running.
    pub fn release(&self, whose: impl FnOnce(&str, &str) -> bool) -> Option<Taping> {
        let mut state = lock(&self.state);
        let theirs = |claim: &Claim| whose(&claim.agent, &claim.project);
        if !state.claim.as_ref().is_some_and(theirs) {
            return None;
        }
        state.claim = None;
        state.used = Instant::now();
        state.shown.clear();
        let taping = state.taping.take();
        self.update(|info| {
            info.claim = None;
            info.recording = false;
        });
        drop(state);
        // The claim was what let another machine see the person's own simulator.
        if !self.made() {
            for viewer in lock(&self.viewers).iter().filter(|viewer| viewer.peer) {
                viewer.close(
                    SimClosedReason::InUse,
                    format!("Your project is no longer using {}.", self.name()),
                );
            }
        }
        taping
    }

    pub fn claimed_by(&self, agent: &str, project: &str) -> bool {
        lock(&self.state)
            .claim
            .as_ref()
            .is_some_and(|claim| claim.is(agent, project))
    }

    /// When the claim was last used, for the agent's newest one.
    pub fn claim_used(&self) -> Option<Instant> {
        lock(&self.state).claim.as_ref().map(|claim| claim.used)
    }

    pub fn made(&self) -> bool {
        self.info.borrow().made_by_purepoint
    }

    fn taken(&self, claim: &Claim, asker: Asker<'_>) -> SimError {
        let name = self.name();
        let message = match asker.peer {
            true => format!("{name} is in use; name another simulator, or wait"),
            false => format!(
                "agent {} in {} is using {name}; name another simulator (`pu sim list`), or wait",
                claim.agent, claim.project,
            ),
        };
        SimError::new("SIM_IN_USE", message)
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

    /// Whether the asker may know this simulator exists. Another machine's member sees
    /// PurePoint's own, and one of the person's only while its project has it: the
    /// person's may show anything.
    pub fn is_shown_to(&self, asker: Asker<'_>) -> bool {
        let theirs = |claim: &Claim| claim.project == asker.project;
        !asker.peer || self.made() || lock(&self.state).claim.as_ref().is_some_and(theirs)
    }

    /// Whether the asker's project may use it: not while an agent of another one has it.
    pub fn check_project(&self, asker: Asker<'_>) -> SimResult<()> {
        if !self.is_shown_to(asker) {
            return Err(super::not_found());
        }
        match &lock(&self.state).claim {
            Some(claim) if claim.project != asker.project => Err(self.taken(claim, asker)),
            _ => Ok(()),
        }
    }

    /// Whether `agent` may do something here that `acts` or only looks.
    pub fn check_agent(&self, agent: &str, asker: Asker<'_>, acts: bool) -> SimResult<()> {
        let mut state = lock(&self.state);
        match &mut state.claim {
            Some(claim) if claim.is(agent, asker.project) => claim.used = Instant::now(),
            Some(claim) => return Err(self.taken(claim, asker)),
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
    pub fn check_person(&self, asker: Asker<'_>, acts: bool) -> SimResult<()> {
        let mut state = lock(&self.state);
        if let Some(claim) = state.claim.as_ref().filter(|_| acts) {
            return Err(self.taken(claim, asker));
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

    /// Whether nobody has had or watched it for [`REST_AFTER`].
    pub fn rests(&self) -> bool {
        let watched = !self.audience.is_empty();
        let mut state = lock(&self.state);
        if watched || state.claim.is_some() {
            state.used = Instant::now();
            return false;
        }
        state.used.elapsed() >= REST_AFTER
    }

    // --- Viewers ---

    /// Counts a pane of the asker's in.
    pub fn attach(&self, asker: Asker<'_>) -> SimResult<Arc<Viewer>> {
        let viewer = Arc::new(Viewer {
            project: asker.project.into(),
            peer: asker.peer,
            longest: Mutex::default(),
            closed: watch::Sender::new(false),
            failed: watch::Sender::new(None),
            why: Mutex::default(),
        });
        // Listed before it is checked, so a claim made or ended meanwhile closes it.
        lock(&self.viewers).push(viewer.clone());
        if let Err(refused) = self.check_project(asker) {
            lock(&self.viewers).retain(|other| !Arc::ptr_eq(other, &viewer));
            return Err(refused);
        }
        self.audience.enter(|_| self.show_video());
        self.update(|info| info.viewers += 1);
        Ok(viewer)
    }

    /// Lifts what `held` has down.
    fn lift(&self, held: &mut Held) {
        let Held { finger, keys, .. } = std::mem::take(held);
        let Some(screen) = self.screen() else { return };
        if let Some(ScreenInput::Touch { at, second, .. }) = finger {
            let phase = SimTouchPhase::End;
            let _ = screen.send(ScreenInput::Touch { phase, at, second });
        }
        for code in keys.into_iter().rev() {
            let action = SimKeyAction::Up;
            let _ = screen.send(ScreenInput::Key { action, code });
        }
    }

    /// Counts a pane out, lifting the finger and the keys it left down.
    pub fn detach(&self, viewer: &Arc<Viewer>) {
        lock(&self.viewers).retain(|other| !Arc::ptr_eq(other, viewer));
        {
            let mut held = lock(&self.held);
            if held.by == address(viewer) {
                self.lift(&mut held);
            }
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

    /// Whether a person still drives it and `viewer` still shows it.
    pub fn driven_from(&self, viewer: &Arc<Viewer>) -> bool {
        self.info.borrow().driver == SimDriver::Human
            && lock(&self.viewers).iter().any(|v| Arc::ptr_eq(v, viewer))
    }

    /// Notes that `button` is being pressed, until what it answers is dropped. None when it
    /// already is: an impatient second press would undo the first.
    pub fn begin_press(self: &Arc<Self>, button: SimButton) -> Option<Pressing> {
        let mut pressing = lock(&self.pressing);
        if pressing.contains(&button) {
            return None;
        }
        pressing.push(button);
        Some(Pressing(self.clone(), button))
    }

    /// Hands it to the person at a pane, or back to agents, who find nothing left down.
    pub fn set_driver(&self, driver: SimDriver) -> SimResult<()> {
        self.drive(driver, &mut lock(&self.held))
    }

    fn drive(&self, driver: SimDriver, held: &mut Held) -> SimResult<()> {
        let set = || self.update(|info| info.driver = driver);
        match driver {
            SimDriver::Agent => {
                self.lift(held);
                set();
            }
            SimDriver::Human if self.audience.while_watched(set) => {}
            SimDriver::Human => {
                return Err(SimError::new(
                    "SIM_NO_VIEWER",
                    "take control from a pane showing this simulator",
                ));
            }
        }
        if driver == SimDriver::Human {
            self.lift_agents_finger();
        }
        Ok(())
    }

    /// Moves an agent's finger if it still `may`, or lifts it unless a person's coming did.
    pub fn agent_touch(
        &self,
        phase: SimTouchPhase,
        at: (f64, f64),
        may: impl FnOnce() -> SimResult<()>,
    ) -> SimResult<()> {
        // Held while it is sent, so nothing follows a finger that was lifted.
        let mut finger = lock(&self.agents_finger);
        match phase {
            SimTouchPhase::End if finger.take().is_none() => return Ok(()),
            SimTouchPhase::End => {}
            SimTouchPhase::Move if finger.is_none() => return Err(self.human()),
            SimTouchPhase::Begin | SimTouchPhase::Move => {
                may()?;
                *finger = Some(at);
            }
        }
        self.live()?.send(ScreenInput::Touch {
            phase,
            at,
            second: None,
        })
    }

    /// Before a person's own finger comes down, which this would lift otherwise.
    fn lift_agents_finger(&self) {
        if let Some(at) = lock(&self.agents_finger).take()
            && let Some(screen) = self.screen()
        {
            let _ = screen.send(ScreenInput::Touch {
                phase: SimTouchPhase::End,
                at,
                second: None,
            });
        }
    }

    /// What a person did at `viewer`. Doing something takes control, from agents and from
    /// other viewers. The rest of a touch or a key that was lifted for them does nothing.
    pub fn input(&self, viewer: &Viewer, event: SimInputEvent) -> SimResult<()> {
        let mut held = lock(&self.held);
        let own = held.by == address(viewer);
        let over = match &event {
            SimInputEvent::Touch { phase, .. } => {
                *phase != SimTouchPhase::Begin && !(own && held.finger.is_some())
            }
            SimInputEvent::Key { action, code } => {
                *action == SimKeyAction::Up && !(own && held.keys.contains(code))
            }
            _ => false,
        };
        if over {
            return Ok(());
        }
        self.drive(SimDriver::Human, &mut held)?;
        if !own {
            self.lift(&mut held);
            held.by = address(viewer);
        }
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
            SimInputEvent::Text { text } => {
                *lock(&self.typed_by) = Some(viewer.failed.clone());
                ScreenInput::Text(text.as_str().into())
            }
            SimInputEvent::Button { button } => {
                self.check_button(button)?;
                ScreenInput::Button(button)
            }
        };
        match &input {
            ScreenInput::Touch { phase, .. } => {
                held.finger = (*phase != SimTouchPhase::End).then(|| input.clone());
            }
            ScreenInput::Key { action, code } => {
                held.keys.retain(|down| down != code);
                if *action == SimKeyAction::Down {
                    held.keys.push(code.clone());
                }
            }
            _ => {}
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

    /// Shows `screen` from now on, which is of `boot`.
    pub fn connect(&self, screen: Arc<dyn Screen>, boot: Option<String>) {
        lock(&self.state).connected = boot;
        self.set_screen(Some(screen));
    }

    /// The boot the live screen shows, if it can be told.
    pub fn connected(&self) -> Option<String> {
        let state = lock(&self.state);
        state.connected.clone().filter(|_| state.screen.is_some())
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
            ScreenEvent::NotTyped(why) => {
                tracing::warn!(why, sim = self.id, "a simulator did not take text");
                if let Some(sender) = &*lock(&self.typed_by) {
                    let message = format!("{} did not take the text: {why}", self.name());
                    let error = SimError::new("SIM_FAILED", message);
                    sender.send_replace(Some(error));
                }
            }
            ScreenEvent::Lost => {}
        }
    }

    /// An agent's text is on its way: no pane is told how it fares.
    pub fn agent_types(&self) {
        *lock(&self.typed_by) = None;
    }

    /// What a turn without an orientation asks for: a quarter clockwise, or with
    /// `left` the other way, from what is shown, or from what was asked for last if the screen did not follow.
    pub fn next_turn(&self, left: bool) -> SimOrientation {
        let shown = self.orientation();
        let from = match lock(&self.state).untaken {
            Some((asked, instead)) if instead == shown => asked,
            _ => shown,
        };
        match quarter_turn(from, left) {
            SimOrientation::PortraitUpsideDown if self.iphone => {
                quarter_turn(SimOrientation::PortraitUpsideDown, left)
            }
            to => to,
        }
    }

    /// Notes whether the screen followed a turn to `asked`.
    pub fn asked_to_turn(&self, asked: SimOrientation) {
        let shown = self.orientation();
        lock(&self.state).untaken = (shown != asked).then_some((asked, shown));
    }

    fn orientation(&self) -> SimOrientation {
        let screen = self.info.borrow().screen;
        screen.map(|s| s.orientation).unwrap_or_default()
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

    pub fn start_recording(&self, taping: Taping) {
        lock(&self.state).taping = Some(taping);
        self.update(|info| info.recording = true);
    }

    pub fn take_recording(&self) -> Option<Taping> {
        let taping = lock(&self.state).taping.take();
        self.update(|info| info.recording = false);
        taping
    }

    /// Whether a recording has run for as long as one may.
    pub fn recording_over(&self) -> bool {
        let state = lock(&self.state);
        let taping = state.taping.as_ref();
        taping.is_some_and(|taping| taping.since.elapsed() >= LONGEST_RECORDING)
    }

    /// Whether a pane shows it or an agent has it.
    pub fn is_used(&self) -> bool {
        self.info.borrow().viewers > 0 || self.claim_used().is_some()
    }

    /// Notes that turning it on or off is done: what the machine said earlier is old.
    pub fn settle(&self) {
        lock(&self.state).settled = Instant::now();
    }

    pub fn settled(&self) -> Instant {
        lock(&self.state).settled
    }

    pub fn started(&self) -> Option<String> {
        lock(&self.state).started.clone()
    }

    pub fn set_started(&self, boot: Option<String>) {
        lock(&self.state).started = boot;
    }
}

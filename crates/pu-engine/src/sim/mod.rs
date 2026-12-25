//! This machine's simulators (SIM-*, `docs/product/simulator.md`): shown live in panes,
//! driven by a person there and by agents through `pu sim`.
//!
//! [`SimManager`] runs the operations of [`SimOp`]; [`device::Sim`] holds one simulator's
//! rules (who has it, who drives); [`seams`] is what either needs from outside, one set
//! per platform. Nothing is downloaded, started or booted until something is opened.

pub mod device;
mod keys;
mod kit;
mod outline;
mod procs;
pub mod seams;

#[cfg(test)]
pub(crate) mod fakes;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pu_core::protocol::{
    Response, SimButton, SimDirection, SimDriver, SimInfo, SimInputEvent, SimKeyAction, SimOp,
    SimOrientation, SimPlatform, SimPoint, SimPower, SimSupport, SimTarget, SimTouchPhase,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use device::{Sim, Viewer, sim_id};
use seams::{Machine, Node, Platform, ScreenEvent, ScreenInput, SimDirs};

/// A simulator nobody uses is let go of after this long, and turned off if the daemon
/// turned it on.
const REST_AFTER: Duration = Duration::from_secs(15 * 60);
/// How often claims and idle simulators are looked at.
pub const UPKEEP_EVERY: Duration = Duration::from_secs(5);
/// Steps of a drag are this far apart.
const DRAG_STEP: Duration = Duration::from_millis(16);
const DEFAULT_DRAG: Duration = Duration::from_millis(300);
/// A finger that stops this long before lifting scrolls without a fling, so what the next
/// snapshot shows stays where it was.
const DRAG_REST: Duration = Duration::from_millis(80);
const TAP: Duration = Duration::from_millis(40);
/// The longest an agent may hold a finger down.
const LONGEST_HOLD: Duration = Duration::from_secs(10);
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long a turned simulator gets to turn its screen (some apps never do).
const TURN_PATIENCE: Duration = Duration::from_secs(2);
const DEFAULT_LOG_LINES: usize = 200;
const MOST_LOG_LINES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimError {
    pub code: &'static str,
    pub message: String,
}

impl SimError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn into_response(self) -> Response {
        Response::error(self.code, self.message)
    }
}

pub type SimResult<T> = Result<T, SimError>;

/// Who sent an op.
#[derive(Debug, Clone)]
pub enum Caller {
    /// `live` when this daemon runs the agent, and so knows when it ends.
    Agent { id: String, live: bool },
    /// The person, from a terminal or an app but not at a pane.
    Person,
    /// The person at a pane.
    Viewer(Arc<Viewer>),
}

/// An asker's project, and whether it may know of others'.
#[derive(Debug, Clone, Copy)]
pub struct Asker<'a> {
    pub project: &'a str,
    /// Another machine's member, which sees only the projects it was given.
    pub peer: bool,
}

impl Asker<'_> {
    /// `info` as this asker may see it.
    pub fn sees(&self, mut info: SimInfo) -> SimInfo {
        if let Some(claim) = info.claim.as_mut().filter(|_| self.peer)
            && claim.project_root.as_deref() != Some(self.project)
        {
            claim.agent_id = None;
            claim.project_root = None;
        }
        info
    }
}

/// Which simulators this daemon made and turned on, kept across restarts.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Ours {
    /// By platform-independent id.
    #[serde(default)]
    made: Vec<String>,
    /// The boot it started, by id: any other boot is the person's.
    #[serde(default)]
    started: HashMap<String, String>,
}

struct Shared {
    platforms: Vec<Platform>,
    dirs: SimDirs,
    sims: Mutex<BTreeMap<String, Arc<Sim>>>,
    ours: Mutex<Ours>,
    /// Held while PurePoint's own simulator is looked for or made, so two agents opening
    /// at once share one.
    making: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct SimManager(Arc<Shared>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl SimManager {
    pub fn new(platforms: Vec<Platform>, dirs: SimDirs) -> Self {
        let ours = std::fs::read(dirs.run.join("ours.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self(Arc::new(Shared {
            platforms,
            dirs,
            sims: Mutex::default(),
            ours: Mutex::new(ours),
            making: tokio::sync::Mutex::default(),
        }))
    }

    fn platform(&self, platform: SimPlatform) -> SimResult<&Platform> {
        self.0
            .platforms
            .iter()
            .find(|p| p.host.platform() == platform)
            .ok_or_else(|| SimError::new("SIM_UNAVAILABLE", "this daemon has no simulators"))
    }

    fn of(&self, sim: &Sim) -> SimResult<&Platform> {
        self.platform(sim.platform)
    }

    /// Whether this machine can run any simulator, for the note agents are given.
    pub fn available(&self) -> bool {
        self.0.platforms.iter().any(|p| p.host.missing().is_none())
    }

    fn get(&self, id: &str) -> Option<Arc<Sim>> {
        lock(&self.0.sims).get(id).cloned()
    }

    fn all(&self) -> Vec<Arc<Sim>> {
        lock(&self.0.sims).values().cloned().collect()
    }

    fn remember(&self, change: impl FnOnce(&mut Ours)) {
        let bytes = {
            let mut ours = lock(&self.0.ours);
            change(&mut ours);
            serde_json::to_vec(&*ours).unwrap_or_default()
        };
        let run = &self.0.dirs.run;
        let write = || {
            std::fs::create_dir_all(run)?;
            let mut file = tempfile::NamedTempFile::new_in(run)?;
            std::io::Write::write_all(&mut file, &bytes)?;
            file.persist(run.join("ours.json"))?;
            Ok::<_, std::io::Error>(())
        };
        if let Err(error) = write() {
            tracing::warn!(%error, "could not note which simulators are PurePoint's");
        }
    }

    // --- What exists ---

    /// Reads which simulators the machine has now.
    async fn refresh(&self) -> Vec<SimSupport> {
        let mut support = Vec::new();
        for platform in &self.0.platforms {
            let kind = platform.host.platform();
            let mut reason = platform.host.missing();
            if reason.is_none() {
                match platform.host.list().await {
                    Ok(machines) => self.found(platform, &machines),
                    Err(error) => reason = Some(error.message),
                }
            }
            support.push(SimSupport {
                platform: kind,
                available: reason.is_none(),
                reason,
            });
        }
        support
    }

    fn found(&self, platform: &Platform, machines: &[Machine]) {
        let kind = platform.host.platform();
        let mut gone = Vec::new();
        let mut off = Vec::new();
        {
            let mut sims = lock(&self.0.sims);
            let here: HashSet<String> = machines.iter().map(|m| sim_id(kind, &m.id)).collect();
            sims.retain(|id, sim| {
                let stays = sim.platform != kind || here.contains(id);
                if !stays {
                    gone.push(sim.clone());
                }
                stays
            });
            let ours = lock(&self.0.ours);
            for machine in machines {
                let id = sim_id(kind, &machine.id);
                let sim = sims.entry(id.clone()).or_insert_with(|| {
                    Arc::new(Sim::new(
                        kind,
                        machine,
                        platform.host.buttons(),
                        ours.made.contains(&id),
                    ))
                });
                // One that is being turned on or off right now says itself how it is.
                let Ok(_still) = sim.power.try_lock() else {
                    continue;
                };
                let ours = ours
                    .started
                    .get(&id)
                    .filter(|b| machine.boot.as_ref() == Some(b));
                sim.set_started(ours.cloned());
                if !machine.on && sim.is_on() {
                    off.push(sim.clone());
                }
                sim.update(|info| {
                    info.name = machine.name.clone();
                    info.os_version = machine.os_version.clone();
                    info.power = if machine.on {
                        SimPower::On
                    } else {
                        SimPower::Off
                    };
                });
            }
        }
        for sim in off {
            sim.set_screen(None);
        }
        for sim in gone {
            sim.removed();
        }
    }

    async fn list(&self, asker: Asker<'_>) -> Response {
        let support = self.refresh().await;
        let mut sims: Vec<SimInfo> = self.all().iter().map(|s| asker.sees(s.info())).collect();
        sims.sort_by_key(|sim| {
            (
                !sim.made_by_purepoint,
                sim.power == SimPower::Off,
                sim.name.to_lowercase(),
                sim.sim_id.clone(),
            )
        });
        Response::SimList { sims, support }
    }

    /// The simulator a person or agent calls `name`: its id, the platform's id or its name.
    async fn named(&self, name: &str) -> SimResult<Arc<Sim>> {
        self.refresh().await;
        let sims = self.all();
        if let Some(sim) = sims.iter().find(|s| s.id == name || s.native == name) {
            return Ok(sim.clone());
        }
        let mut called: Vec<&Arc<Sim>> = sims
            .iter()
            .filter(|s| s.name().eq_ignore_ascii_case(name))
            .collect();
        // Xcode makes the same phone for each iOS version: the one that is on is meant.
        if called.len() > 1 && called.iter().filter(|s| s.is_on()).count() == 1 {
            called.retain(|s| s.is_on());
        }
        match called.as_slice() {
            [sim] => Ok((*sim).clone()),
            [] => Err(SimError::new(
                "SIM_NOT_FOUND",
                format!("no simulator here is called {name:?}; `pu sim list` shows them"),
            )),
            several => Err(SimError::new(
                "SIM_AMBIGUOUS",
                format!(
                    "{} simulators are called {name:?}; use an id: {}",
                    several.len(),
                    several
                        .iter()
                        .map(|s| format!("{} ({})", s.id, s.info().os_version))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
        }
    }

    /// PurePoint's own simulator on `platform`, made if there is none.
    async fn own(&self, platform: Option<SimPlatform>) -> SimResult<Arc<Sim>> {
        let platform = match platform {
            Some(platform) => self.platform(platform)?,
            None => self
                .0
                .platforms
                .iter()
                .find(|p| p.host.missing().is_none())
                .or(self.0.platforms.first())
                .ok_or_else(|| SimError::new("SIM_UNAVAILABLE", "this daemon has no simulators"))?,
        };
        if let Some(reason) = platform.host.missing() {
            return Err(SimError::new("SIM_UNAVAILABLE", reason));
        }
        let kind = platform.host.platform();
        let _making = self.0.making.lock().await;
        self.found(platform, &platform.host.list().await?);
        let existing = self
            .all()
            .into_iter()
            .find(|sim| sim.platform == kind && sim.info().made_by_purepoint);
        if let Some(sim) = existing {
            return Ok(sim);
        }
        let id = sim_id(kind, &platform.host.create().await?);
        self.remember(|ours| ours.made.push(id.clone()));
        self.found(platform, &platform.host.list().await?);
        self.get(&id).ok_or_else(|| {
            SimError::new("SIM_FAILED", "the new simulator did not appear; try again")
        })
    }

    // --- Turning on and off ---

    async fn open(
        &self,
        asker: Asker<'_>,
        caller: &Caller,
        sim: Option<&str>,
        platform: Option<SimPlatform>,
        wait: bool,
    ) -> SimResult<Response> {
        let sim = match sim {
            Some(name) => self.named(name).await?,
            None => self.own(platform).await?,
        };
        let new_claim = match caller {
            Caller::Agent { id, live } => sim.claim(id, asker.project, *live)?,
            Caller::Person => {
                sim.check_person(false)?;
                false
            }
            Caller::Viewer(_) => false,
        };
        let manager = self.clone();
        let bringing_up = {
            let sim = sim.clone();
            // Goes on without the asker, whose pane shows how far it is.
            tokio::spawn(async move { manager.bring_up(&sim).await })
        };
        if wait {
            let result = bringing_up
                .await
                .unwrap_or_else(|_| Err(SimError::new("SIM_FAILED", "starting it failed")));
            if let Err(error) = result {
                if let Caller::Agent { id, .. } = caller
                    && new_claim
                {
                    self.release(&sim, id);
                }
                return Err(error);
            }
        }
        Ok(Response::Sim {
            sim: asker.sees(sim.info()),
        })
    }

    /// Turns `sim` on if it is off and connects its screen. Later callers wait for the
    /// first, then find it done.
    /// Boxed: a screen that is lost comes back here.
    fn bring_up<'a>(&'a self, sim: &'a Arc<Sim>) -> seams::Fut<'a, ()> {
        Box::pin(self.bring_up_now(sim))
    }

    async fn bring_up_now(&self, sim: &Arc<Sim>) -> SimResult<()> {
        let platform = self.of(sim)?;
        let _power = sim.power.lock().await;
        if sim.is_on() && sim.screen().is_some() {
            return Ok(());
        }
        let was_on = sim.is_on();
        sim.update(|info| {
            info.problem = None;
            if !was_on {
                info.power = SimPower::Booting;
            }
        });
        let result = self.start(platform, sim, was_on).await;
        match &result {
            Ok(()) => sim.update(|info| {
                info.progress = None;
                info.problem = None;
                info.power = SimPower::On;
            }),
            Err(error) => {
                tracing::warn!(sim = sim.id, code = error.code, "a simulator did not start");
                let on = self.machine(platform, sim).await.is_some_and(|m| m.on);
                sim.update(|info| {
                    info.power = if on { SimPower::On } else { SimPower::Off };
                });
                sim.problem(error);
            }
        }
        result
    }

    async fn machine(&self, platform: &Platform, sim: &Sim) -> Option<Machine> {
        let machines = platform.host.list().await.ok()?;
        machines.into_iter().find(|m| m.id == sim.native)
    }

    async fn start(&self, platform: &Platform, sim: &Arc<Sim>, was_on: bool) -> SimResult<()> {
        // The first use downloads the engines, which can run beside the boot.
        let progress: seams::Progress = {
            let sim = sim.clone();
            Arc::new(move |message: &str, percent| sim.progress(message, percent))
        };
        if !was_on {
            sim.progress(&format!("Starting {}", sim.name()), None);
        }
        let boot = async {
            if was_on {
                return Ok(());
            }
            platform.host.boot(&sim.native).await?;
            // Whose it is, noted at once: a daemon that dies here still turns it off later.
            let boot = self
                .machine(platform, sim)
                .await
                .and_then(|machine| machine.boot);
            if let Some(boot) = &boot {
                self.remember(|ours| {
                    ours.started.insert(sim.id.clone(), boot.clone());
                });
            }
            sim.set_started(boot);
            Ok(())
        };
        let (ready, booted) = tokio::join!(platform.screens.ready(progress), boot);
        booted?;
        ready?;
        sim.progress(&format!("Connecting to {}", sim.name()), None);
        sim.set_portrait(platform.host.size(&sim.native).await?);
        let events: seams::ScreenEvents = {
            let (sim, manager) = (Arc::downgrade(sim), self.clone());
            Arc::new(move |event| {
                let Some(sim) = sim.upgrade() else { return };
                if event == ScreenEvent::Lost {
                    let manager = manager.clone();
                    tokio::spawn(async move { manager.screen_lost(&sim).await });
                } else {
                    sim.on_screen(event);
                }
            })
        };
        let screen = platform.screens.open(&sim.native, events).await?;
        sim.set_screen(Some(screen));
        if let Ok(appearance) = platform.host.appearance(&sim.native).await {
            sim.update(|info| info.appearance = Some(appearance));
        }
        self.warm(platform, sim);
        Ok(())
    }

    /// Prepares typing, which is slow the first time, before the first agent needs it.
    fn warm(&self, platform: &Platform, sim: &Arc<Sim>) {
        if sim.claim_used().is_none() {
            return;
        }
        let (control, sim) = (platform.control.clone(), sim.clone());
        tokio::spawn(async move {
            if let Err(error) = control.warm(&sim.native).await {
                tracing::debug!(code = error.code, "typing was not prepared");
            }
        });
    }

    /// The live screen ended by itself: connect again if the simulator is still on.
    async fn screen_lost(&self, sim: &Arc<Sim>) {
        let Ok(platform) = self.of(sim) else { return };
        {
            let _power = sim.power.lock().await;
            // Turned off on purpose meanwhile, or already replaced.
            if sim.screen().is_none() {
                return;
            }
            sim.set_screen(None);
            if !self.machine(platform, sim).await.is_some_and(|m| m.on) {
                sim.set_started(None);
                sim.update(|info| info.power = SimPower::Off);
                sim.problem(&SimError::new(
                    "SIM_TURNED_OFF",
                    format!("{} was turned off.", sim.name()),
                ));
                return;
            }
        }
        let used = sim.info().viewers > 0 || sim.claim_used().is_some();
        if used {
            // One try: a second failure is shown, with the button that tries again.
            let _ = self.bring_up(sim).await;
        }
    }

    async fn shutdown_sim(&self, sim: &Arc<Sim>) -> SimResult<()> {
        let platform = self.of(sim)?;
        let _power = sim.power.lock().await;
        self.finish_recording(sim).await;
        sim.update(|info| {
            info.power = SimPower::ShuttingDown;
            info.progress = None;
            info.problem = None;
        });
        sim.set_screen(None);
        let _ = platform.control.release(&sim.native).await;
        let result = platform.host.shutdown(&sim.native).await;
        let on = result.is_err() && self.machine(platform, sim).await.is_some_and(|m| m.on);
        sim.update(|info| {
            info.power = if on { SimPower::On } else { SimPower::Off };
            info.appearance = None;
        });
        if !on {
            sim.set_started(None);
            self.remember(|ours| {
                ours.started.remove(&sim.id);
            });
            return Ok(());
        }
        result
    }

    fn release(&self, sim: &Sim, agent: &str) {
        if let Some((recording, _)) = sim.release(|holder| holder == agent) {
            tokio::spawn(recording.finish());
        }
    }

    async fn finish_recording(&self, sim: &Sim) -> Option<SimResult<PathBuf>> {
        let (recording, path) = sim.take_recording()?;
        Some(recording.finish().await.map(|()| path))
    }

    /// Ends claims that are over and lets idle simulators go. `alive` says whether an
    /// agent of this daemon still runs.
    pub async fn upkeep(&self, alive: impl Fn(&str) -> bool) {
        let mut in_use = false;
        for sim in self.all() {
            if sim.claim_over(&alive)
                && let Some((recording, _)) = sim.release(|_| true)
            {
                tokio::spawn(recording.finish());
            }
            let resting = sim.unused_for().is_some_and(|idle| idle >= REST_AFTER);
            if !resting {
                in_use |= sim.screen().is_some() || sim.claim_used().is_some();
                continue;
            }
            if sim.is_on() && self.still_ours(&sim).await {
                let _ = self.shutdown_sim(&sim).await;
            } else if sim.screen().is_some() {
                sim.set_screen(None);
                if let Ok(platform) = self.of(&sim) {
                    let _ = platform.control.release(&sim.native).await;
                }
            }
        }
        let starting = self.all().iter().any(|sim| sim.power.try_lock().is_err());
        if !in_use && !starting {
            self.stop_engines().await;
        }
    }

    /// Whether the boot now running is the one this daemon started, asked of the machine:
    /// the person may have turned it off and on since.
    async fn still_ours(&self, sim: &Sim) -> bool {
        let Some(started) = sim.started() else {
            return false;
        };
        match self.of(sim) {
            Ok(platform) => self
                .machine(platform, sim)
                .await
                .is_some_and(|machine| machine.boot == Some(started)),
            Err(_) => false,
        }
    }

    async fn stop_engines(&self) {
        for platform in &self.0.platforms {
            let _ = platform.screens.stop().await;
            let _ = platform.control.stop().await;
        }
    }

    /// Ends everything the engines started. Simulators stay on: the next daemon finds them,
    /// and turns off the ones this one started once they are idle.
    pub async fn shutdown(&self) {
        for sim in self.all() {
            self.finish_recording(&sim).await;
            sim.set_screen(None);
        }
        self.stop_engines().await;
    }

    // --- Panes ---

    async fn by_id(&self, sim_id: &str) -> SimResult<Arc<Sim>> {
        if let Some(sim) = self.get(sim_id) {
            return Ok(sim);
        }
        self.refresh().await;
        self.get(sim_id)
            .ok_or_else(|| SimError::new("SIM_NOT_FOUND", "that simulator no longer exists here"))
    }

    /// What a pane of the asker's project would see of `sim_id`, if it may show it.
    pub async fn peek(&self, asker: Asker<'_>, sim_id: &str) -> SimResult<SimInfo> {
        let sim = self.by_id(sim_id).await?;
        sim.check_project(asker.project)?;
        Ok(asker.sees(sim.info()))
    }

    /// Counts a pane of `project` showing `sim_id` in. The caller detaches it.
    pub async fn attach(&self, project: &str, sim_id: &str) -> SimResult<(Arc<Sim>, Arc<Viewer>)> {
        let sim = self.by_id(sim_id).await?;
        let viewer = sim.attach(project)?;
        // Already on, but let go of: a pane that only attaches still gets its picture.
        if sim.is_on() && sim.screen().is_none() {
            let (manager, sim) = (self.clone(), sim.clone());
            tokio::spawn(async move { manager.bring_up(&sim).await });
        }
        Ok((sim, viewer))
    }

    // --- Operations ---

    pub async fn handle(&self, asker: Asker<'_>, op: SimOp, caller: &Caller) -> Response {
        self.run(asker, op, caller)
            .await
            .unwrap_or_else(SimError::into_response)
    }

    /// The simulator an op without an id means: the caller's, the last used of several.
    fn current(&self, caller: &Caller) -> SimResult<Arc<Sim>> {
        let theirs = match caller {
            Caller::Agent { id, .. } => self
                .all()
                .into_iter()
                .filter(|sim| sim.claimed_by(id))
                .max_by_key(|sim| sim.claim_used()),
            _ => None,
        };
        theirs.ok_or_else(|| match caller {
            Caller::Agent { .. } => {
                SimError::new("SIM_NOT_OPEN", "open a simulator first (`pu sim open`)")
            }
            _ => SimError::new("SIM_NOT_OPEN", "say which simulator (`--sim`)"),
        })
    }

    async fn run(&self, asker: Asker<'_>, op: SimOp, caller: &Caller) -> SimResult<Response> {
        let viewer = match caller {
            Caller::Viewer(viewer) => Some(viewer),
            _ => None,
        };
        if op.is_stream_only() && viewer.is_none() {
            return Err(SimError::new(
                "ATTACH_REQUIRED",
                "this is only for a sim_attach stream",
            ));
        }
        match &op {
            SimOp::List => return Ok(self.list(asker).await),
            SimOp::Open {
                sim,
                platform,
                wait,
            } => {
                return self
                    .open(asker, caller, sim.as_deref(), *platform, *wait)
                    .await;
            }
            _ => {}
        }
        let sim = match op.sim_id() {
            Some(name) => match self.get(name) {
                Some(sim) => sim,
                None => self.named(name).await?,
            },
            None => self.current(caller)?,
        };
        match caller {
            Caller::Agent { id, .. } => sim.check_agent(id, op.acts())?,
            // The person may always take a simulator away from an agent.
            Caller::Person if matches!(op, SimOp::Close { .. } | SimOp::Shutdown { .. }) => {}
            Caller::Person => sim.check_person(op.acts())?,
            Caller::Viewer(_) => {}
        }
        let seen = || Response::Sim {
            sim: asker.sees(sim.info()),
        };
        let platform = self.of(&sim)?;
        let host = &platform.host;
        let native = sim.native.as_str();
        match op {
            SimOp::List | SimOp::Open { .. } => unreachable!("answered above"),
            SimOp::Close { .. } => {
                if let Some((recording, _)) = sim.release(|_| true) {
                    let _ = recording.finish().await;
                }
                return Ok(Response::Ok);
            }
            SimOp::Shutdown { .. } => {
                if matches!(caller, Caller::Agent { .. }) && !self.still_ours(&sim).await {
                    return Err(SimError::new(
                        "SIM_NOT_YOURS",
                        "a person turned this simulator on; close it instead",
                    ));
                }
                self.shutdown_sim(&sim).await?;
                sim.release(|_| true);
                return Ok(seen());
            }
            SimOp::Control { driver, .. } => {
                sim.set_driver(driver)?;
                return Ok(seen());
            }
            SimOp::Input { event, .. } => {
                let lock = SimInputEvent::Button {
                    button: SimButton::Lock,
                };
                if event == lock {
                    sim.set_driver(SimDriver::Human)?;
                    // Slower than input may be, which runs in the stream's order.
                    let (control, sim) = (platform.control.clone(), sim.clone());
                    tokio::spawn(async move {
                        let _acting = sim.acting.lock().await;
                        control.lock(&sim.native).await
                    });
                } else if let Some(viewer) = viewer {
                    sim.input(viewer, event)?;
                }
                return Ok(Response::Ok);
            }
            SimOp::Resize { width, height, .. } => {
                if let Some(viewer) = viewer {
                    sim.resize(viewer, width, height);
                }
                return Ok(Response::Ok);
            }
            SimOp::FrameAck { .. } => return Ok(Response::Ok),
            _ => {}
        }

        // Everything below needs it on.
        let screen = sim.live()?;
        match op {
            SimOp::Snapshot { .. } => {
                let nodes = self.look(platform, &sim).await?;
                let tree = sim.show(|first| outline::render(&nodes, first));
                Ok(Response::SimSnapshot {
                    sim: asker.sees(sim.info()),
                    tree,
                })
            }
            SimOp::Tap {
                target, hold_ms, ..
            } => {
                let at = self.locate(platform, &sim, &target).await?;
                let hold = hold_ms.map_or(TAP, |ms| Duration::from_millis(ms.into()));
                self.drag(&sim, at, at, Duration::ZERO, hold.min(LONGEST_HOLD))
                    .await?;
                Ok(Response::Ok)
            }
            SimOp::Swipe {
                from,
                to,
                duration_ms,
                ..
            } => {
                let at = |p: SimPoint| sim.fraction((p.x, p.y));
                let over = duration_ms.map_or(DEFAULT_DRAG, |ms| Duration::from_millis(ms.into()));
                self.drag(
                    &sim,
                    at(from)?,
                    at(to)?,
                    over.min(LONGEST_HOLD),
                    Duration::ZERO,
                )
                .await?;
                Ok(Response::Ok)
            }
            SimOp::Scroll {
                direction, amount, ..
            } => {
                let (from, to) = scroll(direction, amount.unwrap_or(0.6));
                self.drag(&sim, from, to, DEFAULT_DRAG, DRAG_REST).await?;
                Ok(Response::Ok)
            }
            SimOp::Type {
                target,
                text,
                submit,
                ..
            } => {
                self.type_text(platform, &sim, target.as_ref(), &text)
                    .await?;
                if submit {
                    self.press(&sim, "Enter")?;
                }
                Ok(Response::Ok)
            }
            SimOp::Press { key, .. } => {
                self.press(&sim, &key)?;
                Ok(Response::Ok)
            }
            SimOp::Button { button, .. } => {
                sim.check_button(button)?;
                if button == SimButton::Lock {
                    let _acting = sim.acting.lock().await;
                    platform.control.lock(native).await?;
                } else {
                    screen.send(ScreenInput::Button(button))?;
                }
                Ok(Response::Ok)
            }
            SimOp::Rotate { orientation, .. } => {
                let now = sim.info().screen.map(|s| s.orientation).unwrap_or_default();
                let to = orientation.unwrap_or(quarter_turn(now));
                let mut info = sim.subscribe_info();
                screen.send(ScreenInput::Turn(to))?;
                // An app that does not turn leaves the screen as it was, and says so.
                let turned = info.wait_for(|i| i.screen.is_some_and(|s| s.orientation == to));
                let _ = tokio::time::timeout(TURN_PATIENCE, turned).await;
                Ok(seen())
            }
            SimOp::Appearance { appearance, .. } => {
                host.set_appearance(native, appearance).await?;
                sim.update(|info| info.appearance = Some(appearance));
                Ok(seen())
            }
            SimOp::Screenshot { path, .. } => {
                let path = self.file(path, "screenshots", &sim, "png")?;
                host.screenshot(native, &path).await?;
                Ok(Response::SimScreenshot {
                    sim_id: sim.id.clone(),
                    path: path.to_string_lossy().into_owned(),
                })
            }
            SimOp::Record { on: true, path, .. } => {
                if sim.info().recording {
                    return Err(SimError::new("SIM_RECORDING", "it is already recording"));
                }
                let path = self.file(path, "recordings", &sim, "mp4")?;
                let recording = host.record(native, &path).await?;
                sim.start_recording(recording, path);
                Ok(seen())
            }
            SimOp::Record { on: false, .. } => match self.finish_recording(&sim).await {
                Some(saved) => Ok(Response::SimRecording {
                    sim_id: sim.id.clone(),
                    path: saved?.to_string_lossy().into_owned(),
                }),
                None => Err(SimError::new("SIM_NOT_RECORDING", "nothing is recording")),
            },
            SimOp::Install { path, .. } => {
                let path = absolute(&path)?;
                if !path.exists() {
                    return Err(SimError::new(
                        "SIM_BAD_PATH",
                        format!("{} does not exist on this machine", path.display()),
                    ));
                }
                Ok(match host.install(native, &path).await? {
                    Some(app) => Response::SimApps {
                        sim_id: sim.id.clone(),
                        apps: vec![app],
                    },
                    None => Response::Ok,
                })
            }
            SimOp::Apps { .. } => Ok(Response::SimApps {
                sim_id: sim.id.clone(),
                apps: host.apps(native).await?,
            }),
            SimOp::Launch {
                app_id, relaunch, ..
            } => {
                host.launch(native, app_name(&app_id)?, relaunch).await?;
                Ok(Response::Ok)
            }
            SimOp::Terminate { app_id, .. } => {
                host.terminate(native, app_name(&app_id)?).await?;
                Ok(Response::Ok)
            }
            SimOp::OpenUrl { url, .. } => {
                // `scheme:rest`, so it can never be read as an option or a path.
                let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
                let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
                if !named || url.chars().any(char::is_control) {
                    return Err(SimError::new("SIM_BAD_URL", "that is not an address"));
                }
                host.open_url(native, &url).await?;
                Ok(Response::Ok)
            }
            SimOp::Logs { app_id, lines, .. } => {
                let app = match app_id {
                    Some(app) => Some(app_name(&app)?.to_string()),
                    None => screen.front().await.unwrap_or(None),
                };
                let lines = lines.map_or(DEFAULT_LOG_LINES, |n| n as usize);
                let lines = lines.clamp(1, MOST_LOG_LINES);
                Ok(Response::SimLogs {
                    sim_id: sim.id.clone(),
                    lines: host.logs(native, app.as_deref(), lines).await?,
                    app_id: app,
                })
            }
            SimOp::Wait {
                text, timeout_ms, ..
            } => {
                let patience = timeout_ms.map_or(DEFAULT_WAIT, Duration::from_millis);
                let deadline = Instant::now() + patience.min(LONGEST_WAIT);
                loop {
                    let nodes = self.look(platform, &sim).await?;
                    if outline::has_text(&nodes, &text) {
                        return Ok(Response::Ok);
                    }
                    if Instant::now() >= deadline {
                        return Err(SimError::new(
                            "SIM_TIMEOUT",
                            format!("{text:?} did not appear; take a snapshot"),
                        ));
                    }
                    tokio::time::sleep(LOOK_EVERY).await;
                }
            }
            _ => unreachable!("answered above"),
        }
    }

    async fn look(&self, platform: &Platform, sim: &Sim) -> SimResult<Vec<Node>> {
        let _acting = sim.acting.lock().await;
        let front = sim.live()?.front().await?;
        platform
            .control
            .outline(&sim.native, front.as_deref())
            .await
    }

    /// Where on the screen `target` is now, as a fraction.
    async fn locate(
        &self,
        platform: &Platform,
        sim: &Sim,
        target: &SimTarget,
    ) -> SimResult<(f64, f64)> {
        if let SimTarget::Point { point } = target {
            return sim.fraction((point.x, point.y));
        }
        // A ref agents were never given costs no look at the screen.
        let shown = sim.shown();
        outline::known(target, &shown)?;
        let nodes = self.look(platform, sim).await?;
        let found = outline::find(target, &shown, &nodes)?;
        sim.fraction(found.map_or((0.0, 0.0), |node| node.rect.centre()))
    }

    async fn type_text(
        &self,
        platform: &Platform,
        sim: &Sim,
        target: Option<&SimTarget>,
        text: &str,
    ) -> SimResult<()> {
        let into = match target {
            None => None,
            Some(target @ SimTarget::Point { .. }) => {
                let at = self.locate(platform, sim, target).await?;
                self.drag(sim, at, at, Duration::ZERO, TAP).await?;
                None
            }
            Some(target) => {
                let shown = sim.shown();
                let nodes = self.look(platform, sim).await?;
                outline::find(target, &shown, &nodes)?.map(|node| node.handle.clone())
            }
        };
        let _acting = sim.acting.lock().await;
        platform
            .control
            .type_text(&sim.native, into.as_deref(), text)
            .await
    }

    /// One finger from `from` to `to`, staying `rest` before it lifts.
    async fn drag(
        &self,
        sim: &Sim,
        from: (f64, f64),
        to: (f64, f64),
        over: Duration,
        rest: Duration,
    ) -> SimResult<()> {
        let _acting = sim.acting.lock().await;
        let screen = sim.live()?;
        let touch = |phase, at| {
            screen.send(ScreenInput::Touch {
                phase,
                at,
                second: None,
            })
        };
        touch(SimTouchPhase::Begin, from)?;
        let agents = sim.info().driver == SimDriver::Agent;
        let steps = (over.as_millis() / DRAG_STEP.as_millis()).max(1) as u32;
        let mut moved = Ok(());
        if from != to {
            for step in 1..=steps {
                tokio::time::sleep(over / steps).await;
                // A person who took over meanwhile has the screen: only lift.
                if agents && sim.info().driver == SimDriver::Human {
                    moved = Err(sim.human());
                    break;
                }
                let part = f64::from(step) / f64::from(steps);
                let along = |a: f64, b: f64| a + (b - a) * part;
                touch(
                    SimTouchPhase::Move,
                    (along(from.0, to.0), along(from.1, to.1)),
                )?;
            }
        }
        tokio::time::sleep(rest).await;
        touch(SimTouchPhase::End, to)?;
        moved
    }

    fn press(&self, sim: &Sim, key: &str) -> SimResult<()> {
        let (code, shift) = keys::called(key).ok_or_else(|| {
            SimError::new(
                "SIM_NO_KEY",
                format!("no key is called {key:?}; use a name like Enter, Backspace or ArrowDown"),
            )
        })?;
        let screen = sim.live()?;
        let send = |action, code: &str| {
            screen.send(ScreenInput::Key {
                action,
                code: code.into(),
            })
        };
        if shift {
            send(SimKeyAction::Down, "ShiftLeft")?;
        }
        send(SimKeyAction::Down, code)?;
        send(SimKeyAction::Up, code)?;
        if shift {
            send(SimKeyAction::Up, "ShiftLeft")?;
        }
        Ok(())
    }

    /// Where a screenshot or recording goes: `path`, or one of the daemon's own.
    fn file(
        &self,
        path: Option<String>,
        folder: &str,
        sim: &Sim,
        extension: &str,
    ) -> SimResult<PathBuf> {
        let path = match path {
            Some(path) => absolute(&path)?,
            None => {
                let name: String = sim
                    .name()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                let when = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
                self.0
                    .dirs
                    .shared
                    .join(folder)
                    .join(format!("{name}-{when}.{extension}"))
            }
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                SimError::new("SIM_BAD_PATH", format!("{}: {error}", parent.display()))
            })?;
        }
        Ok(path)
    }
}

fn absolute(path: &str) -> SimResult<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    Err(SimError::new("SIM_BAD_PATH", "give the full path"))
}

/// A bundle id or package name, which is never an option to the tools it is given to.
fn app_name(app: &str) -> SimResult<&str> {
    let fine = app.starts_with(|c: char| c.is_ascii_alphanumeric())
        && app
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if fine {
        return Ok(app);
    }
    Err(SimError::new(
        "SIM_BAD_APP",
        format!("{app:?} is not a bundle id or package name; `pu sim apps` lists them"),
    ))
}

/// The drag that shows more content in `direction`, `amount` of the screen long.
fn scroll(direction: SimDirection, amount: f64) -> ((f64, f64), (f64, f64)) {
    let half = if amount.is_finite() {
        amount.clamp(0.05, 0.8) / 2.0
    } else {
        0.3
    };
    let (near, far) = (0.5 - half, 0.5 + half);
    match direction {
        SimDirection::Down => ((0.5, far), (0.5, near)),
        SimDirection::Up => ((0.5, near), (0.5, far)),
        SimDirection::Right => ((far, 0.5), (near, 0.5)),
        SimDirection::Left => ((near, 0.5), (far, 0.5)),
    }
}

/// A quarter turn clockwise.
fn quarter_turn(from: SimOrientation) -> SimOrientation {
    match from {
        SimOrientation::Portrait => SimOrientation::LandscapeLeft,
        SimOrientation::LandscapeLeft => SimOrientation::PortraitUpsideDown,
        SimOrientation::PortraitUpsideDown => SimOrientation::LandscapeRight,
        SimOrientation::LandscapeRight => SimOrientation::Portrait,
    }
}

/// The buttons a platform's simulators have.
pub(crate) fn buttons(platform: SimPlatform) -> Vec<SimButton> {
    match platform {
        SimPlatform::Ios => vec![SimButton::Home, SimButton::AppSwitcher, SimButton::Lock],
        SimPlatform::Android => vec![
            SimButton::Back,
            SimButton::Home,
            SimButton::AppSwitcher,
            SimButton::Lock,
        ],
    }
}

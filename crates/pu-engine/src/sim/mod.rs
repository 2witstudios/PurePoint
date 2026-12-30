//! This machine's simulators (SIM-*, `docs/product/simulator.md`): shown live in panes,
//! driven by a person there and by agents through `pu sim`.
//!
//! [`SimManager`] runs the operations of [`SimOp`]; [`device::Sim`] holds one simulator's
//! rules (who has it, who drives); [`seams`] is what either needs from outside, one set
//! per platform. Nothing is downloaded, started or booted until something is opened.

mod agent_device;
mod android;
mod android_screen;
mod cut;
pub mod device;
mod files;
mod hub;
mod input;
mod keys;
mod kit;
mod outline;
mod procs;
pub mod seams;
mod simctl;

#[cfg(test)]
pub(crate) mod fakes;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pu_core::protocol::{
    Response, SimButton, SimDirection, SimDriver, SimElement, SimInfo, SimInputEvent, SimKeyAction,
    SimOp, SimPlace, SimPlatform, SimPoint, SimPower, SimSupport, SimTarget, SimTouchPhase,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use device::{Sim, Taping, Viewer, sim_id};
use files::NewFile;
use kit::Kits;
pub use procs::Owner;
use seams::{Machine, Node, Platform, ScreenEvent, ScreenInput, SimDirs, another_boot};

/// How often claims and idle simulators are looked at.
pub const UPKEEP_EVERY: Duration = Duration::from_secs(5);
/// Steps of a drag are this far apart.
const DRAG_STEP: Duration = Duration::from_millis(16);
const DEFAULT_DRAG: Duration = Duration::from_millis(300);
/// A finger that stops this long before lifting scrolls without a fling, so what the next
/// snapshot shows stays where it was. Android wants 40 ms between the last move and the lift
/// (`VelocityTracker`), by the clock of a phone that may itself be late to see either.
const DRAG_REST: Duration = Duration::from_millis(250);
/// How far a finger that rests on an iPhone moves, back and forth. One that does not move at
/// all sends nothing there, and lifting it flings the list however long it rested.
const HAIR: f64 = 0.0005;
/// How long the engine may take to hand a touch over.
const TOUCH_PATIENCE: Duration = Duration::from_secs(10);
const TAP: Duration = Duration::from_millis(40);
/// How long a tapped field gets to take the keys.
const FOCUS: Duration = Duration::from_millis(600);
/// An agent types this many characters at a time: a person who takes over waits for no more.
const TYPED_AT_ONCE: usize = 16;
/// How long that may take.
const TYPING_PATIENCE: Duration = Duration::from_secs(20);
/// And an app to show what was typed, before the next look at it.
const SHOWN: Duration = Duration::from_millis(200);
/// The longest an agent may hold a finger down.
const LONGEST_HOLD: Duration = Duration::from_secs(10);
const DEFAULT_WAIT: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// Why typing failed. What a field reads may be a secret, so neither says that.
const ONLY_PART: &str = "the field has only part of the text: some was lost, or the field does \
                         not take all of it; take a snapshot to see what it has";
const STILL_THERE: &str = "what the field had before is still there beside the text; unless that \
                           is the field's own, it was not replaced; take a snapshot to see what \
                           it has";
const NOT_THERE: &str = "the text did not arrive: the field still reads as it did before";
/// How long a field may take to show the text typed into it.
const ARRIVES_IN: Duration = Duration::from_secs(2);
/// How long an app that just came up may have nothing to read.
const FILLS_IN: Duration = Duration::from_secs(4);
/// How long a turned simulator gets to turn its screen (some apps never do).
const TURN_PATIENCE: Duration = Duration::from_millis(1500);
/// Around the picture of one element, in points.
const MARGIN: f64 = 16.0;
/// The most Apple delivers.
const LARGEST_PUSH: usize = 4096;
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

impl Caller {
    /// The agent that calls itself `id`. `home` is the project this daemon runs it in, if
    /// it does. An id is only a claim, so another machine's member may speak for an agent
    /// only of the project it was let into.
    pub fn agent(id: String, home: Option<&str>, asker: Asker<'_>) -> SimResult<Self> {
        if asker.peer && home != Some(asker.project) {
            return Err(SimError::new(
                "SIM_NOT_YOUR_AGENT",
                format!("{id} is not an agent of this project"),
            ));
        }
        Ok(Self::Agent {
            id,
            live: home.is_some(),
        })
    }
}

/// One caller's right to one simulator, asked again whenever time has passed: a person may
/// have taken over since, or the claim ended.
struct Right<'a> {
    sim: &'a Sim,
    asker: Asker<'a>,
    caller: &'a Caller,
}

impl Right<'_> {
    fn check(&self, acts: bool) -> SimResult<()> {
        let Self { sim, asker, caller } = self;
        match caller {
            Caller::Agent { id, .. } => sim.check_agent(id, *asker, acts),
            Caller::Person => sim.check_person(*asker, acts),
            Caller::Viewer(_) => Ok(()),
        }?;
        // This machine's own person may look at any project's from a terminal.
        if asker.peer || matches!(caller, Caller::Viewer(_)) {
            sim.check_project(*asker)?;
        }
        Ok(())
    }
}

/// The same for one that does not exist and one the asker may not know of.
fn not_found() -> SimError {
    SimError::new("SIM_NOT_FOUND", "there is no such simulator here")
}

fn turned_off(sim: &Sim) -> SimError {
    SimError::new("SIM_TURNED_OFF", format!("{} was turned off.", sim.name()))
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
    /// Those it is starting, whose boot is not known yet.
    #[serde(default)]
    starting: HashSet<String>,
}

impl Ours {
    /// Settles whether `machine`, called `id`, came on as this daemon wanted. Says whether
    /// that changed anything.
    fn settle(&mut self, id: &str, machine: &Machine) -> bool {
        if !self.starting.contains(id) || machine.starting {
            return false;
        }
        match &machine.boot {
            Some(boot) if machine.on => {
                self.started.insert(id.into(), boot.clone());
            }
            _ if machine.on => return false,
            // It never came on: the next boot is someone else's.
            _ => {}
        }
        self.starting.remove(id)
    }
}

struct Shared {
    platforms: Vec<Platform>,
    dirs: SimDirs,
    sims: Mutex<BTreeMap<String, Arc<Sim>>>,
    ours: Mutex<Ours>,
    /// Held while PurePoint's own simulator is looked for or made, so two agents opening
    /// at once share one.
    making: tokio::sync::Mutex<()>,
    /// Held while an engine is restarted for one simulator.
    renewing: tokio::sync::Mutex<()>,
    /// Set once an earlier daemon's engines have ended.
    cleared: tokio::sync::OnceCell<()>,
}

#[derive(Clone)]
pub struct SimManager(Arc<Shared>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// A machine without simulators, until the daemon gives it its own ([`SimManager::real`]).
impl Default for SimManager {
    fn default() -> Self {
        Self::new(
            Vec::new(),
            SimDirs {
                shared: PathBuf::new(),
                run: PathBuf::new(),
            },
        )
    }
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
            renewing: tokio::sync::Mutex::default(),
            cleared: tokio::sync::OnceCell::new(),
        }))
    }

    /// The real ones, with this daemon's own files in `run`. `owner` records what it
    /// starts.
    pub fn real(dirs: SimDirs, owner: Owner) -> Self {
        let kits = Arc::new(Kits::new(dirs.shared.clone()).owned_by(owner.clone()));
        let ios = Platform {
            host: simctl::host(owner.clone(), kits.clone()),
            screens: Arc::new(hub::Hub::new(
                kits.clone(),
                dirs.run.join("screens"),
                owner.clone(),
            )),
            control: Arc::new(agent_device::AgentDevice::new(
                kits,
                dirs.run.join("control"),
                owner.clone(),
            )),
        };
        Self::new(vec![ios, android::platform(&dirs.run, owner)], dirs)
    }

    /// Ends the engines an earlier daemon left behind, once and before this one starts its
    /// own: a sweep cannot tell them apart.
    async fn clear(&self) {
        let sweep = async {
            let run = self.0.dirs.run.clone();
            if !run.is_dir() {
                return;
            }
            procs::sweep(procs::Engines {
                kits: self.0.dirs.shared.clone(),
                run,
                daemon: None,
            })
            .await;
            // The one that does not name the folder, which its engine knows how to find.
            for platform in &self.0.platforms {
                let _ = platform.control.stop().await;
            }
        };
        self.0.cleared.get_or_init(|| sweep).await;
    }

    /// Takes over from an earlier daemon: ends engines it left behind, and finds the
    /// simulators it had turned on, so they too turn off once idle.
    pub async fn resume(&self) {
        self.clear().await;
        let any = {
            let ours = lock(&self.0.ours);
            !(ours.started.is_empty() && ours.starting.is_empty())
        };
        if any {
            self.refresh().await;
        }
    }

    /// Looks again at those whose start was given up on, or begun by an earlier daemon.
    async fn settle(&self) {
        let starting = lock(&self.0.ours).starting.clone();
        for platform in &self.0.platforms {
            let all = sim_id(platform.host.platform(), "");
            let waits = starting.iter().filter(|id| id.starts_with(&all)).any(|id| {
                let sim = self.get(id);
                sim.is_none_or(|sim| sim.power.try_lock().is_ok())
            });
            if waits {
                let _ = self.look_up(platform).await;
            }
        }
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
        // Held while it is written, so an older list never replaces a newer one.
        let mut ours = lock(&self.0.ours);
        change(&mut ours);
        let bytes = serde_json::to_vec(&*ours).unwrap_or_default();
        let run = &self.0.dirs.run;
        let write = || {
            std::fs::create_dir_all(run)?;
            let mut file = tempfile::NamedTempFile::new_in(run)?;
            std::io::Write::write_all(&mut file, &bytes)?;
            // Closed first: Windows does not move a file that is open.
            pu_core::fs_retry::rename(file.into_temp_path(), run.join("ours.json"))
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
                reason = self.look_up(platform).await.err().map(|e| e.message);
            }
            support.push(SimSupport {
                platform: kind,
                available: reason.is_none(),
                reason,
            });
        }
        support
    }

    async fn look_up(&self, platform: &Platform) -> SimResult<()> {
        let asked = Instant::now();
        let machines = platform.host.list().await?;
        self.found(platform, asked, &machines);
        Ok(())
    }

    /// Takes in what the machine has, as it was `asked`.
    fn found(&self, platform: &Platform, asked: Instant, machines: &[Machine]) {
        let kind = platform.host.platform();
        let mut gone = Vec::new();
        let mut off = Vec::new();
        let mut back = Vec::new();
        let mut settled = false;
        {
            let mut sims = lock(&self.0.sims);
            let here: HashSet<String> = machines.iter().map(|m| sim_id(kind, &m.id)).collect();
            sims.retain(|id, sim| {
                let stays = sim.platform != kind || here.contains(id) || sim.settled() > asked;
                if !stays {
                    gone.push(sim.clone());
                }
                stays
            });
            let mut ours = lock(&self.0.ours);
            let all = sim_id(kind, "");
            // Those kept above are newer than this list.
            ours.starting
                .retain(|id| !id.starts_with(&all) || sims.contains_key(id) || here.contains(id));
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
                if sim.settled() > asked {
                    continue;
                }
                settled |= ours.settle(&id, machine);
                let ours = ours
                    .started
                    .get(&id)
                    .filter(|b| machine.boot.as_ref() == Some(b));
                sim.set_started(ours.cloned());
                let restarted = another_boot(sim.connected().as_deref(), machine.boot.as_deref());
                match (sim.is_on(), machine.on) {
                    (true, false) => off.push(sim.clone()),
                    (false, true) => back.push(sim.clone()),
                    (true, true) if restarted => back.push(sim.clone()),
                    _ => {}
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
        if settled {
            self.remember(|_| {});
        }
        for sim in off {
            if sim.screen().is_some() {
                sim.set_screen(None);
                sim.problem(&turned_off(&sim));
            }
        }
        for sim in back {
            sim.set_screen(None);
            sim.update(|info| info.problem = None);
            if sim.is_used() {
                let (manager, before) = (self.clone(), sim.failures());
                tokio::spawn(async move { manager.bring_up(&sim, before, None).await });
            }
        }
        for sim in gone {
            sim.removed();
            save_later(sim.release(|_, _| true));
            let screens = platform.screens.clone();
            tokio::spawn(async move { screens.retire(&sim.native).await });
        }
    }

    async fn list(&self, asker: Asker<'_>) -> Response {
        let support = self.refresh().await;
        let mut sims: Vec<SimInfo> = self
            .all()
            .iter()
            .filter(|sim| sim.is_shown_to(asker))
            .map(|sim| asker.sees(sim.info()))
            .collect();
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
    async fn named(&self, asker: Asker<'_>, name: &str) -> SimResult<Arc<Sim>> {
        self.refresh().await;
        let mut sims = self.all();
        sims.retain(|sim| sim.is_shown_to(asker));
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
            [] => Err(not_found()),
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
        self.look_up(platform).await?;
        let existing = self
            .all()
            .into_iter()
            .find(|sim| sim.platform == kind && sim.info().made_by_purepoint);
        if let Some(sim) = existing {
            return Ok(sim);
        }
        let id = sim_id(kind, &platform.host.create().await?);
        self.remember(|ours| ours.made.push(id.clone()));
        self.look_up(platform).await?;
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
            Some(name) => self.named(asker, name).await?,
            None => self.own(platform).await?,
        };
        let before = sim.failures();
        let opener = match caller {
            Caller::Agent { id, live } => sim
                .claim(id, asker, *live)?
                .then(|| (id.clone(), asker.project.to_string())),
            Caller::Person | Caller::Viewer(_) => {
                let right = Right {
                    sim: &sim,
                    asker,
                    caller,
                };
                right.check(false)?;
                None
            }
        };
        let manager = self.clone();
        let bringing_up = {
            let sim = sim.clone();
            // Goes on without the asker, whose pane shows how far it is.
            tokio::spawn(async move { manager.bring_up(&sim, before, opener).await })
        };
        if wait {
            bringing_up
                .await
                .unwrap_or_else(|_| Err(SimError::new("SIM_FAILED", "starting it failed")))?;
        }
        Ok(Response::Sim {
            sim: asker.sees(sim.info()),
        })
    }

    /// Turns `sim` on if it is off and connects its screen. Later callers wait for the
    /// first, then find it done, or failed if it had failed only `before` times when they
    /// asked. `opener` is the agent and project whose claim this opening made: failing ends
    /// it.
    /// Boxed: a screen that is lost comes back here.
    fn bring_up<'a>(
        &'a self,
        sim: &'a Arc<Sim>,
        before: u64,
        opener: Option<(String, String)>,
    ) -> seams::Fut<'a, ()> {
        Box::pin(async move {
            let _power = sim.power.lock().await;
            if sim.is_on() && sim.screen().is_some() {
                return Ok(());
            }
            let failed = sim.failed_since(before);
            let again = failed.is_some();
            let result = match failed {
                Some(error) => Err(error),
                None => self.bring_up_now(sim).await,
            };
            if let Err(error) = &result {
                if let Some((agent, project)) = opener {
                    save_later(sim.release(|a, p| (a, p) == (&agent, &project)));
                }
                // After the claim ended: whoever still finds it finds this failure too.
                if !again {
                    sim.failed(error);
                }
            }
            result
        })
    }

    async fn bring_up_now(&self, sim: &Arc<Sim>) -> SimResult<()> {
        let platform = self.of(sim)?;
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
        sim.settle();
        result
    }

    async fn machine(&self, platform: &Platform, sim: &Sim) -> Option<Machine> {
        let machines = platform.host.list().await.ok()?;
        machines.into_iter().find(|m| m.id == sim.native)
    }

    async fn start(&self, platform: &Platform, sim: &Arc<Sim>, was_on: bool) -> SimResult<()> {
        self.clear().await;
        // The first use downloads the engines, which can run beside the boot.
        let progress: seams::Progress = {
            let sim = sim.clone();
            Arc::new(move |message: &str, percent| sim.progress(message, percent))
        };
        // The person may have turned it on or off since it was last looked at.
        let now = self.machine(platform, sim).await;
        if was_on && now.as_ref().is_some_and(|machine| !machine.on) {
            return Err(turned_off(sim));
        }
        let on = was_on || now.as_ref().is_some_and(|machine| machine.on);
        if !on {
            sim.progress(&format!("Starting {}", sim.name()), None);
        }
        let boot = async {
            if on {
                return Ok(now.and_then(|machine| machine.boot));
            }
            // Turned off outside PurePoint, the engine still has what it kept of it. Someone
            // may be turning it on again, though, which this would undo.
            if !now.as_ref().is_some_and(|machine| machine.starting) {
                self.retire(platform, sim).await;
            }
            // Noted first: it may come on after this daemon died or gave up on it.
            self.remember(|ours| {
                ours.starting.insert(sim.id.clone());
            });
            platform.host.boot(&sim.native).await?;
            let boot = self
                .machine(platform, sim)
                .await
                .and_then(|machine| machine.boot);
            if let Some(boot) = &boot {
                self.remember(|ours| {
                    ours.started.insert(sim.id.clone(), boot.clone());
                    ours.starting.remove(&sim.id);
                });
            }
            sim.set_started(boot.clone());
            Ok(boot)
        };
        let (ready, booted) = tokio::join!(platform.screens.ready(progress.clone()), boot);
        let boot = booted?;
        ready?;
        self.renew(platform, sim, boot.as_deref(), progress).await?;
        sim.progress(&format!("Connecting to {}", sim.name()), None);
        platform
            .host
            .prepare(&sim.native, sim.info().made_by_purepoint)
            .await?;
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
        let screen = platform
            .screens
            .open(&sim.native, boot.as_deref(), events)
            .await?;
        sim.connect(screen, boot);
        if let Ok(appearance) = platform.host.appearance(&sim.native).await {
            sim.update(|info| info.appearance = Some(appearance));
        }
        Ok(())
    }

    /// Ends what the engine keeps of `sim`, which is off or on its way there. One that
    /// fails leaves it stale, for [`renew`](Self::renew).
    async fn retire(&self, platform: &Platform, sim: &Sim) {
        if let Err(error) = platform.screens.retire(&sim.native).await {
            tracing::warn!(sim = sim.id, "{}", error.message);
        }
    }

    /// Restarts the engine when it still has what it kept of an earlier boot of `sim`: its
    /// touches would go nowhere. Not under another simulator in use, whose touches and
    /// pictures that would interrupt.
    async fn renew(
        &self,
        platform: &Platform,
        sim: &Sim,
        boot: Option<&str>,
        progress: seams::Progress,
    ) -> SimResult<()> {
        let _renewing = self.0.renewing.lock().await;
        if !platform.screens.is_stale(&sim.native, boot).await? {
            return Ok(());
        }
        // The others may have restarted too, as when the Simulator app quits.
        self.look_up(platform).await?;
        let needs_it = |other: &Arc<Sim>| {
            other.id != sim.id
                && other.platform == sim.platform
                && other.screen().is_some()
                && other.is_used()
        };
        if self.all().iter().any(needs_it) {
            return Err(SimError::new(
                "SIM_NOT_READY",
                format!(
                    "{} was restarted outside PurePoint while another simulator is in use. \
                     Turn it off, then open it again.",
                    sim.name()
                ),
            ));
        }
        platform.screens.stop().await?;
        platform.screens.ready(progress).await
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
            let asked = Instant::now();
            // Without an answer, connecting again tells how it is.
            if let Ok(machines) = platform.host.list().await {
                match machines.iter().find(|m| m.id == sim.native) {
                    None => return self.found(platform, asked, &machines),
                    Some(machine) if !machine.on => {
                        sim.set_started(None);
                        sim.update(|info| info.power = SimPower::Off);
                        sim.problem(&turned_off(sim));
                        sim.settle();
                        return;
                    }
                    Some(_) => {}
                }
            }
        }
        if sim.is_used() {
            // One try: a second failure is shown, with the button that tries again.
            let _ = self.bring_up(sim, sim.failures(), None).await;
        }
    }

    async fn shutdown_sim(&self, sim: &Arc<Sim>) -> SimResult<()> {
        let platform = self.of(sim)?;
        let _power = sim.power.lock().await;
        if let Some(taping) = sim.take_recording() {
            save(taping).await;
        }
        self.turn_off(platform, sim).await
    }

    /// Lets go of one nobody has used for long, and turns it off if this daemon turned it on.
    async fn rest(&self, sim: &Arc<Sim>) {
        let Ok(platform) = self.of(sim) else { return };
        // Being turned on or off right now: not idle.
        let Ok(_power) = sim.power.try_lock() else {
            return;
        };
        // Before it goes off, which would cut the recording short.
        if let Some(taping) = sim.take_recording() {
            save(taping).await;
        }
        let ours = sim.is_on() && self.still_ours(sim).await;
        // Someone may have come meanwhile.
        if !sim.rests() {
            return;
        }
        if ours {
            let _ = self.turn_off(platform, sim).await;
        } else if sim.screen().is_some() {
            sim.set_screen(None);
            let _ = platform.control.release(&sim.native).await;
        }
    }

    /// The caller holds `sim.power`.
    async fn turn_off(&self, platform: &Platform, sim: &Arc<Sim>) -> SimResult<()> {
        sim.update(|info| {
            info.power = SimPower::ShuttingDown;
            info.progress = None;
            info.problem = None;
        });
        sim.set_screen(None);
        let _ = platform.control.release(&sim.native).await;
        self.retire(platform, sim).await;
        let result = platform.host.shutdown(&sim.native).await;
        let on = result.is_err() && self.machine(platform, sim).await.is_some_and(|m| m.on);
        sim.update(|info| {
            info.power = if on { SimPower::On } else { SimPower::Off };
            info.appearance = None;
        });
        sim.settle();
        if !on {
            sim.set_started(None);
            self.remember(|ours| {
                ours.started.remove(&sim.id);
                ours.starting.remove(&sim.id);
            });
            return Ok(());
        }
        result
    }

    /// Ends claims that are over and lets idle simulators go. `alive` says whether an
    /// agent of this daemon still runs.
    pub async fn upkeep(&self, alive: impl Fn(&str) -> bool) {
        self.settle().await;
        for sim in self.all() {
            if sim.claim_over(&alive) {
                save_later(sim.release(|_, _| true));
            }
            let resting = sim.rests();
            // One started without a claim ends here or in `rest`, whoever turned the
            // simulator on.
            if !resting && sim.recording_over() {
                save_later(sim.take_recording());
            }
            if resting {
                self.rest(&sim).await;
            }
        }
        for platform in &self.0.platforms {
            let kind = platform.host.platform();
            let shown = |sim: &Arc<Sim>| sim.screen().is_some() || sim.is_used();
            if platform.screens.outlives()
                && (self.all().iter()).any(|sim| sim.platform == kind && shown(sim))
            {
                let _ = self.look_up(platform).await;
            }
        }
        for platform in &self.0.platforms {
            // Asked now: letting others go took a while.
            let in_use = self.all().iter().any(|sim| {
                let starting = sim.power.try_lock().is_err();
                starting || sim.screen().is_some() || sim.claim_used().is_some()
            });
            if in_use {
                return;
            }
            stop(platform).await;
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

    /// Ends everything the engines started. Simulators stay on: the next daemon finds them,
    /// and turns off the ones this one started once they are idle. Recordings get half of
    /// `budget` to be saved, so the engines end within it too.
    pub async fn shutdown(&self, budget: Duration) {
        let sims = self.all();
        let saving = sims.iter().filter_map(|sim| sim.take_recording());
        let saving = saving.map(save);
        let saved = futures_util::future::join_all(saving);
        if tokio::time::timeout(budget / 2, saved).await.is_err() {
            tracing::warn!("a recording was not saved before the daemon stopped");
        }
        for sim in sims {
            sim.set_screen(None);
        }
        for platform in &self.0.platforms {
            stop(platform).await;
        }
    }

    // --- Panes ---

    async fn by_id(&self, sim_id: &str) -> SimResult<Arc<Sim>> {
        if let Some(sim) = self.get(sim_id) {
            return Ok(sim);
        }
        let support = self.refresh().await;
        if let Some(sim) = self.get(sim_id) {
            return Ok(sim);
        }
        // One that could not be looked for is not one that is gone.
        let unseen = support
            .into_iter()
            .find(|s| sim_id.starts_with(&self::sim_id(s.platform, "")))
            .and_then(|s| s.reason);
        Err(unseen.map_or_else(not_found, |why| SimError::new("SIM_UNAVAILABLE", why)))
    }

    /// What a pane of the asker's project would see of `sim_id`, if it may show it.
    pub async fn peek(&self, asker: Asker<'_>, sim_id: &str) -> SimResult<SimInfo> {
        let sim = self.by_id(sim_id).await?;
        sim.check_project(asker)?;
        Ok(asker.sees(sim.info()))
    }

    /// Counts a pane of the asker's showing `sim_id` in. The caller detaches it.
    pub async fn attach(
        &self,
        asker: Asker<'_>,
        sim_id: &str,
    ) -> SimResult<(Arc<Sim>, Arc<Viewer>)> {
        let sim = self.by_id(sim_id).await?;
        let viewer = sim.attach(asker)?;
        // Already on, but let go of: a pane that only attaches still gets its picture.
        if sim.is_on() && sim.screen().is_none() {
            let (manager, sim) = (self.clone(), sim.clone());
            let before = sim.failures();
            tokio::spawn(async move { manager.bring_up(&sim, before, None).await });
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
    fn current(&self, asker: Asker<'_>, caller: &Caller) -> SimResult<Arc<Sim>> {
        let theirs = match caller {
            Caller::Agent { id, .. } => self
                .all()
                .into_iter()
                .filter(|sim| sim.claimed_by(id, asker.project))
                .max_by_key(|sim| sim.claim_used()),
            _ => None,
        };
        theirs.ok_or_else(|| match caller {
            Caller::Agent { .. } => SimError::new("SIM_NOT_OPEN", "open a simulator first"),
            _ => SimError::new("SIM_NOT_OPEN", "say which simulator"),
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
                None => self.named(asker, name).await?,
            },
            None => self.current(asker, caller)?,
        };
        let right = Right {
            sim: &sim,
            asker,
            caller,
        };
        let ends = matches!(op, SimOp::Close { .. } | SimOp::Shutdown { .. });
        if ends && matches!(caller, Caller::Person) {
            // This machine's person may always take a simulator away from an agent; another
            // machine's member only from one of its own project.
            if asker.peer {
                sim.check_project(asker)?;
            }
        } else {
            right.check(op.acts())?;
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
                if let Some(taping) = sim.release(|_, _| true) {
                    save(taping).await;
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
                sim.release(|_, _| true);
                return Ok(seen());
            }
            SimOp::Control { driver, .. } => {
                sim.set_driver(driver)?;
                return Ok(seen());
            }
            SimOp::Input { event, .. } => {
                // Only a stream gets here, which has a viewer.
                let Some(viewer) = viewer else {
                    return Ok(Response::Ok);
                };
                if let SimInputEvent::Button { button } = event
                    && is_slow(button)
                {
                    sim.check_button(button)?;
                    sim.set_driver(SimDriver::Human)?;
                    let Some(pressing) = sim.begin_press(button) else {
                        return Ok(Response::Ok);
                    };
                    // Slower than input may be, which runs in the stream's order.
                    let (platform, sim, viewer) = (platform.clone(), sim.clone(), viewer.clone());
                    tokio::spawn(async move {
                        let _pressing = pressing;
                        let _acting = sim.acting.lock().await;
                        // It may have waited until the pane had gone, or had given control back.
                        let asker = Asker {
                            project: &viewer.project,
                            peer: viewer.peer,
                        };
                        if !sim.driven_from(&viewer) || sim.check_project(asker).is_err() {
                            return;
                        }
                        if let Err(error) = press_slowly(&platform, &sim, button).await {
                            tracing::warn!(sim = sim.id, ?button, "{}", error.message);
                            viewer.fail(error);
                        }
                    });
                } else {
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
        // Looks, the one finger and the keys take turns. Whoever waited may have lost
        // the simulator meanwhile.
        let _turn = match op {
            SimOp::Snapshot { .. }
            | SimOp::Pick { .. }
            | SimOp::Tap { .. }
            | SimOp::Swipe { .. }
            | SimOp::Scroll { .. }
            | SimOp::Type { .. }
            | SimOp::Press { .. }
            | SimOp::Button { .. }
            | SimOp::Record { on: true, .. } => {
                let turn = sim.acting.lock().await;
                right.check(op.acts())?;
                Some(turn)
            }
            _ => None,
        };
        match op {
            SimOp::Snapshot { .. } => {
                let nodes = self.read(&sim).await?;
                // Looking took a while, and the answer is only for one who still may.
                right.check(false)?;
                let tree = sim.show(|first| outline::render(&nodes, first));
                Ok(Response::SimSnapshot {
                    sim: asker.sees(sim.info()),
                    tree,
                })
            }
            SimOp::Tap {
                target, hold_ms, ..
            } => {
                let at = self.locate(&sim, &target).await?;
                let hold = hold_ms.map_or(TAP, |ms| Duration::from_millis(ms.into()));
                self.drag(&right, at, at, Duration::ZERO, hold.min(LONGEST_HOLD))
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
                    &right,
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
                for (from, to) in scroll(direction, amount.unwrap_or(0.6)) {
                    self.drag(&right, from, to, DEFAULT_DRAG, DRAG_REST).await?;
                }
                Ok(Response::Ok)
            }
            SimOp::Type {
                target,
                text,
                submit,
                ..
            } => {
                self.type_text(platform, &right, target.as_ref(), &text)
                    .await?;
                if submit {
                    self.press(&right, "Enter")?;
                }
                Ok(Response::Ok)
            }
            SimOp::Press { key, .. } => {
                self.press(&right, &key)?;
                Ok(Response::Ok)
            }
            SimOp::Button { button, .. } => {
                sim.check_button(button)?;
                if is_slow(button) {
                    press_slowly(platform, &sim, button).await?;
                } else {
                    screen.send(ScreenInput::Button(button))?;
                }
                Ok(Response::Ok)
            }
            SimOp::Rotate {
                orientation, left, ..
            } => {
                let to = orientation.unwrap_or_else(|| sim.next_turn(left));
                let mut info = sim.subscribe_info();
                screen.send(ScreenInput::Turn(to))?;
                // An app that does not turn leaves the screen as it was, and says so.
                let turned = info.wait_for(|i| i.screen.is_some_and(|s| s.orientation == to));
                let _ = tokio::time::timeout(TURN_PATIENCE, turned).await;
                sim.asked_to_turn(to);
                Ok(seen())
            }
            SimOp::Appearance { appearance, .. } => {
                host.set_appearance(native, appearance).await?;
                sim.update(|info| info.appearance = Some(appearance));
                Ok(seen())
            }
            SimOp::Screenshot { path, .. } => {
                let file = self.new_file(asker, path, "screenshots", &sim, "png")?;
                host.screenshot(native, file.writing()).await?;
                right.check(false)?;
                Ok(Response::SimScreenshot {
                    sim_id: sim.id.clone(),
                    path: file.keep()?.to_string_lossy().into_owned(),
                })
            }
            SimOp::Picture { .. } => {
                let file = NewFile::new(&self.0.dirs.run, Default::default(), "png")?;
                host.screenshot(native, file.writing()).await?;
                right.check(false)?;
                let made = tokio::task::spawn_blocking(move || {
                    let png = std::fs::read(file.writing()).map_err(|e| e.to_string())?;
                    crate::picture::pictures(&png, false).map_err(|e| e.to_string())
                });
                let (pictures, goes_on) = made
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|made| made)
                    .map_err(|e| SimError::new("SIM_FAILED", e))?;
                Ok(Response::Pictures {
                    of: sim.id.clone(),
                    pictures,
                    goes_on,
                })
            }
            SimOp::Pick { x, y, .. } => {
                let (element, path) = self.pick(platform, &right, (x, y)).await?;
                Ok(Response::SimPicked { element, path })
            }
            SimOp::Record { on: true, path, .. } => {
                if sim.info().recording {
                    return Err(SimError::new("SIM_RECORDING", "it is already recording"));
                }
                let file = self.new_file(asker, path, "recordings", &sim, "mp4")?;
                let recording = host.record(native, file.writing()).await?;
                sim.start_recording(Taping {
                    recording,
                    file,
                    project: asker.project.into(),
                    since: Instant::now(),
                });
                if let Err(refused) = right.check(false) {
                    save_later(sim.take_recording());
                    return Err(refused);
                }
                Ok(seen())
            }
            SimOp::Record { on: false, .. } => match sim.take_recording() {
                Some(taping) => Ok(Response::SimRecording {
                    sim_id: sim.id.clone(),
                    path: taping.save().await?.to_string_lossy().into_owned(),
                }),
                None => Err(SimError::new("SIM_NOT_RECORDING", "nothing is recording")),
            },
            SimOp::Install { path, .. } => {
                let path = files::existing(asker, &path)?;
                let app = host.install(native, &path).await?;
                Ok(Response::SimApps {
                    sim_id: sim.id.clone(),
                    apps: app.into_iter().collect(),
                })
            }
            SimOp::Apps { .. } => {
                let apps = host.apps(native).await?;
                right.check(false)?;
                Ok(Response::SimApps {
                    sim_id: sim.id.clone(),
                    apps,
                })
            }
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
                // An iOS simulator's apps read this machine's own files.
                if asker.peer && scheme.eq_ignore_ascii_case("file") {
                    return Err(SimError::new(
                        "SIM_BAD_URL",
                        "file: addresses are only for this simulator's own machine",
                    ));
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
                let lines = host.logs(native, app.as_deref(), lines).await?;
                right.check(false)?;
                Ok(Response::SimLogs {
                    sim_id: sim.id.clone(),
                    lines,
                    app_id: app,
                })
            }
            SimOp::Location { at, .. } => {
                let on_earth = |place: &SimPlace| {
                    // Not what is no number either.
                    place.latitude.abs() <= 90.0 && place.longitude.abs() <= 180.0
                };
                if !at.as_ref().is_none_or(on_earth) {
                    return Err(SimError::new(
                        "INVALID_ARGUMENT",
                        "a latitude is from -90 to 90, a longitude from -180 to 180",
                    ));
                }
                host.set_location(native, at).await?;
                Ok(Response::Ok)
            }
            SimOp::TextSize { size, .. } => {
                host.set_text_size(native, size).await?;
                Ok(Response::Ok)
            }
            SimOp::Permission {
                app,
                permission,
                decision,
                ..
            } => {
                host.set_permission(native, app_name(&app)?, permission, decision)
                    .await?;
                Ok(Response::Ok)
            }
            SimOp::Push { app, payload, .. } => {
                check_push(&payload)?;
                host.push(native, app_name(&app)?, &payload).await?;
                Ok(Response::Ok)
            }
            SimOp::Wait {
                text,
                gone,
                timeout_ms,
                ..
            } => {
                let patience = timeout_ms.map_or(DEFAULT_WAIT, Duration::from_millis);
                let deadline = Instant::now() + patience.min(LONGEST_WAIT);
                loop {
                    let nodes = {
                        let _turn = sim.acting.lock().await;
                        right.check(false)?;
                        let nodes = self.look(&sim).await;
                        right.check(false)?;
                        nodes
                    };
                    let late = Instant::now() >= deadline;
                    match nodes {
                        // What cannot be read yet may still be there.
                        Ok(nodes)
                            if outline::has_text(&nodes, &text) != gone
                                && !(gone && outline::is_bare(&nodes)) =>
                        {
                            return Ok(Response::Ok);
                        }
                        // One look may fail while an app starts; the next may not.
                        Err(error) if late || error.code != "SIM_FAILED" => return Err(error),
                        _ => {}
                    }
                    if late {
                        let what = if gone { "go away" } else { "appear" };
                        return Err(SimError::new(
                            "SIM_TIMEOUT",
                            format!("{text:?} did not {what}; take a snapshot"),
                        ));
                    }
                    tokio::time::sleep(LOOK_EVERY).await;
                }
            }
            _ => unreachable!("answered above"),
        }
    }

    /// What is on the screen. The caller holds `sim.acting`, here and below.
    async fn look(&self, sim: &Sim) -> SimResult<Vec<Node>> {
        sim.live()?.outline().await
    }

    /// What is on the screen, once anything is: a bare outline means it cannot be read
    /// yet, never that the screen is empty.
    async fn read(&self, sim: &Sim) -> SimResult<Vec<Node>> {
        let deadline = Instant::now() + FILLS_IN;
        loop {
            let nodes = self.look(sim).await?;
            if !outline::is_bare(&nodes) {
                return Ok(nodes);
            }
            tracing::debug!("a simulator's outline has nothing in it yet");
            if Instant::now() >= deadline {
                return Err(SimError::new(
                    "SIM_FAILED",
                    "nothing on its screen can be read yet; try again, or take a screenshot",
                ));
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    /// The element at a point given in fractions, and where a picture of it was saved.
    async fn pick(
        &self,
        platform: &Platform,
        right: &Right<'_>,
        (x, y): (f64, f64),
    ) -> SimResult<(SimElement, String)> {
        let sim = right.sim;
        if !((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)) {
            return Err(SimError::new(
                "SIM_OFF_SCREEN",
                "a point to pick is in fractions of the screen, from 0 to 1",
            ));
        }
        let size = || {
            let screen = sim.info().screen;
            screen.map(|screen| (screen.width, screen.height))
        };
        let screen = size()
            .ok_or_else(|| SimError::new("SIM_NOT_READY", "the screen's size is not known yet"))?;
        let file = self.new_file(right.asker, None, "screenshots", sim, "png")?;
        // At once, so both are of the same moment.
        let (nodes, taken) = tokio::join!(
            self.read(sim),
            platform.host.screenshot(&sim.native, file.writing())
        );
        let nodes = nodes?;
        taken?;
        right.check(false)?;
        let at = (x * screen.0, y * screen.1);
        let (node, rect) = outline::at(&nodes, at, screen)
            .ok_or_else(|| SimError::new("SIM_NOT_FOUND", "nothing there says what it is"))?;
        if size() != Some(screen) {
            return Err(SimError::new(
                "SIM_FAILED",
                "the phone was turned meanwhile; try again",
            ));
        }
        let png = file.writing().to_path_buf();
        tokio::task::spawn_blocking(move || cut::cut(&png, rect.grown(MARGIN), screen))
            .await
            .unwrap_or_else(|_| Err(SimError::new("SIM_FAILED", "its picture failed")))?;
        right.check(false)?;
        let path = file.keep()?.to_string_lossy().into_owned();
        Ok((outline::element(node, rect, screen), path))
    }

    /// Where on the screen `target` is now, as a fraction.
    async fn locate(&self, sim: &Sim, target: &SimTarget) -> SimResult<(f64, f64)> {
        if let SimTarget::Point { point } = target {
            return sim.fraction((point.x, point.y));
        }
        let found = self.find(sim, target).await?;
        sim.fraction(found.map_or((0.0, 0.0), |node| node.spot()))
    }

    /// The element `target` is now, unless it is no element.
    async fn find(&self, sim: &Sim, target: &SimTarget) -> SimResult<Option<Node>> {
        // A ref agents were never given costs no look at the screen.
        let shown = sim.shown();
        outline::known(target, &shown)?;
        let nodes = self.read(sim).await?;
        Ok(outline::find(target, &shown, &nodes)?.cloned())
    }

    /// Fails if `field`, as it was before `text` was typed into it, still reads the same, or
    /// has only part of the text. Gives the field as it is now if what it had is still there
    /// beside the text.
    /// One that is gone, or cannot be read, tells nothing.
    async fn check_typed(&self, sim: &Sim, field: &Node, text: &str) -> SimResult<Option<Node>> {
        let deadline = Instant::now() + ARRIVES_IN;
        loop {
            let nodes = self.look(sim).await.unwrap_or_default();
            let Some(now) = outline::again(field, &nodes) else {
                return Ok(None);
            };
            let same = now.value == field.value && !outline::may_hold(&now.value, text);
            let part = outline::holds_part(&now.value, text);
            let old = outline::keeps_old(&now.value, &field.value, text);
            if !same && !part && !old {
                return Ok(None);
            }
            let late = Instant::now() >= deadline;
            // Until then, more of the text may be on its way.
            if old && (late || now.value.len() >= field.value.len() + text.len()) {
                return Ok(Some(now.clone()));
            }
            if late {
                let why = if part {
                    ONLY_PART
                } else {
                    NOT_THERE
                };
                return Err(SimError::new("SIM_FAILED", why));
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    /// Fails if the field, which `had` something and then read as `both` with the text beside
    /// it, does not have `text` in its place now that this was typed again.
    async fn check_replaced(&self, sim: &Sim, had: &str, both: &Node, text: &str) -> SimResult<()> {
        let deadline = Instant::now() + ARRIVES_IN;
        loop {
            let late = Instant::now() >= deadline;
            match self.look(sim).await {
                Ok(nodes) => {
                    let Some(now) = outline::again(both, &nodes) else {
                        return Ok(());
                    };
                    // Read at once, the same is no news: the phone is known to be behind.
                    let same = now.value == both.value;
                    let part = outline::holds_part(&now.value, text);
                    // The text was just seen beside it, so signs alone tell enough here.
                    let words = |text: &str| text.contains(char::is_alphanumeric);
                    let may_hold = words(had) && words(text) && outline::may_hold(had, text);
                    let back = now.value == had && !may_hold;
                    let beside_had = outline::keeps_old(&now.value, had, text);
                    let beside_both = outline::keeps_old(&now.value, &both.value, text);
                    if !same && !part && !back && !beside_had && !beside_both {
                        return Ok(());
                    }
                    if late && (part || back) {
                        let why = if part { ONLY_PART } else { NOT_THERE };
                        return Err(SimError::new("SIM_FAILED", why));
                    }
                    if late {
                        // A sign that stays is the field's own. Of a word, nobody can tell.
                        let own = !had.contains(char::is_alphanumeric) && !beside_both;
                        let still = || SimError::new("SIM_FAILED", STILL_THERE);
                        return own.then_some(()).ok_or_else(still);
                    }
                }
                Err(_) if late => return Ok(()),
                Err(_) => {}
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    async fn type_text(
        &self,
        platform: &Platform,
        right: &Right<'_>,
        target: Option<&SimTarget>,
        text: &str,
    ) -> SimResult<()> {
        let sim = right.sim;
        let mut field = None;
        if let Some(target) = target {
            let at = if let SimTarget::Point { point } = target {
                sim.fraction((point.x, point.y))?
            } else {
                let found = self.find(sim, target).await?;
                let at = found.as_ref().map_or((0.0, 0.0), |node| node.spot());
                field = found.filter(|node| matches!(&*node.kind, "text-field" | "text-area"));
                sim.fraction(at)?
            };
            self.drag(right, at, at, Duration::ZERO, TAP).await?;
            tokio::time::sleep(FOCUS).await;
            // A point is only where to type; an element's text is replaced.
            if !matches!(target, SimTarget::Point { .. }) {
                right.check(true)?;
                sim.live()?.send(ScreenInput::SelectAll)?;
                if text.is_empty() {
                    return self.press(right, "Backspace");
                }
            }
        }
        self.enter(platform, right, text).await?;
        let Some(field) = field else { return Ok(()) };
        let Some(both) = self.check_typed(sim, &field, text).await? else {
            return Ok(());
        };
        // A phone that is behind took the tap only after everything was to be selected. By now
        // it has caught up, so the text is typed again; but not what may have submitted a
        // form or gone on to the next field.
        if text.contains(char::is_control) {
            return Err(SimError::new("SIM_FAILED", STILL_THERE));
        }
        // The field may have moved the focus on by itself, which no outline tells. So it is
        // tapped again first, or another one's text would be replaced. The tap itself can miss
        // one that is still moving, or that the keyboard came up over.
        let still = |_| SimError::new("SIM_FAILED", STILL_THERE);
        let at = sim.fraction(both.spot()).map_err(still)?;
        self.drag(right, at, at, Duration::ZERO, TAP).await?;
        tokio::time::sleep(FOCUS).await;
        right.check(true)?;
        sim.live()?.send(ScreenInput::SelectAll)?;
        self.enter(platform, right, text).await?;
        self.check_replaced(sim, &field.value, &both, text).await
    }

    /// Types `text` where the keys go now.
    async fn enter(&self, platform: &Platform, right: &Right<'_>, text: &str) -> SimResult<()> {
        let sim = right.sim;
        right.check(true)?;
        let screen = sim.live()?;
        if screen.can_type(text) {
            // What is pasted goes in one piece.
            let most = if keys::can_type(text) {
                TYPED_AT_ONCE
            } else {
                usize::MAX
            };
            sim.agent_types();
            let all: Vec<char> = text.chars().collect();
            for part in all.chunks(most) {
                right.check(true)?;
                typed(&*screen, &part.iter().collect::<String>()).await?;
            }
            tokio::time::sleep(SHOWN).await;
        } else {
            let front = screen.front().await?.ok_or_else(|| {
                SimError::new(
                    "SIM_FAILED",
                    "it is not known which app to type into; try again",
                )
            })?;
            right.check(true)?;
            platform
                .control
                .type_text(&sim.native, &front, text)
                .await?;
        }
        Ok(())
    }

    /// One finger from `from` to `to`, staying `rest` before it lifts. It comes down only if
    /// the caller still may, and lifts early once it may not.
    async fn drag(
        &self,
        right: &Right<'_>,
        from: (f64, f64),
        to: (f64, f64),
        over: Duration,
        rest: Duration,
    ) -> SimResult<()> {
        let touch = |phase, at| right.sim.agent_touch(phase, at, || right.check(true));
        let start = Instant::now();
        touch(SimTouchPhase::Begin, from)?;
        let mut at = from;
        let mut still = Ok(());
        while start.elapsed() < over || at != to {
            tokio::time::sleep(DRAG_STEP).await;
            if at == to {
                still = right.check(true);
            } else {
                let part = if over.is_zero() {
                    1.0
                } else {
                    (start.elapsed().as_secs_f64() / over.as_secs_f64()).min(1.0)
                };
                let along = |a: f64, b: f64| if part < 1.0 { a + (b - a) * part } else { b };
                at = (along(from.0, to.0), along(from.1, to.1));
                still = touch(SimTouchPhase::Move, at);
            }
            if still.is_err() {
                break;
            }
        }
        if still.is_ok() {
            let length = (to.0 - from.0).hypot(to.1 - from.1);
            let stirs = right.sim.platform == SimPlatform::Ios && length > 0.0;
            // Back along the way it came, which is on the screen.
            let aside = stirs.then(|| {
                let back = HAIR / length;
                let along = |a: f64, b: f64| b + (a - b) * back;
                [(along(from.0, to.0), along(from.1, to.1)), to]
            });
            still = self.hold(right, rest, aside).await;
        }
        touch(SimTouchPhase::End, at)?;
        still
    }

    /// Keeps the finger where it is for `rest`, counted from when the engine has handed over
    /// where that is: behind a slow one, the last move and the lift would land together.
    /// Meanwhile it goes to and fro between the points of `aside`, if any.
    async fn hold(
        &self,
        right: &Right<'_>,
        rest: Duration,
        aside: Option<[(f64, f64); 2]>,
    ) -> SimResult<()> {
        if rest.is_zero() {
            return Ok(());
        }
        let waiting = Arc::new(());
        right.sim.live()?.send(ScreenInput::Mark(waiting.clone()))?;
        let sent = Instant::now();
        let mut since = sent;
        let mut stirs = aside.iter().flatten().cycle();
        while since.elapsed() < rest {
            tokio::time::sleep(DRAG_STEP).await;
            right.check(true)?;
            if Arc::strong_count(&waiting) > 1 {
                if sent.elapsed() > TOUCH_PATIENCE {
                    return Err(SimError::new(
                        "SIM_FAILED",
                        "it does not take the touch; take a snapshot to see what it did",
                    ));
                }
                since = Instant::now();
            } else if let Some(at) = stirs.next() {
                (right.sim).agent_touch(SimTouchPhase::Move, *at, || right.check(true))?;
            }
        }
        Ok(())
    }

    fn press(&self, right: &Right<'_>, key: &str) -> SimResult<()> {
        let (code, shift) = keys::called(key).ok_or_else(|| {
            SimError::new(
                "SIM_NO_KEY",
                format!("no key is called {key:?}; use a name like Enter, Backspace or ArrowDown"),
            )
        })?;
        right.check(true)?;
        let screen = right.sim.live()?;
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
    fn new_file(
        &self,
        asker: Asker<'_>,
        path: Option<String>,
        folder: &str,
        sim: &Sim,
        extension: &str,
    ) -> SimResult<NewFile> {
        let to = match path {
            Some(path) => files::new_place(asker, &path)?,
            None => {
                let name: String = sim
                    .name()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                let when = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
                let folder = self.0.dirs.shared.join(folder);
                std::fs::create_dir_all(&folder).map_err(files::unwritable)?;
                folder.join(format!("{name}-{when}.{extension}"))
            }
        };
        NewFile::new(&self.0.dirs.run, to, extension)
    }
}

/// Ends the platform's engines.
async fn stop(platform: &Platform) {
    let _ = platform.screens.stop().await;
    let _ = platform.control.stop().await;
}

/// Whether a button takes a program to press, and so more time than input may.
fn is_slow(button: SimButton) -> bool {
    matches!(button, SimButton::Lock | SimButton::Shake)
}

/// Presses one of those. The caller holds `sim.acting`.
async fn press_slowly(platform: &Platform, sim: &Sim, button: SimButton) -> SimResult<()> {
    match button {
        SimButton::Shake => platform.host.shake(&sim.native).await,
        _ => platform.control.lock(&sim.native).await,
    }
}

/// Refuses what is no notification, before a tool does in words of its own.
fn check_push(payload: &str) -> SimResult<()> {
    let wrong = |why: &str| Err(SimError::new("INVALID_ARGUMENT", why));
    if payload.len() > LARGEST_PUSH {
        return wrong("a notification is at most 4096 bytes");
    }
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(payload) if payload["aps"].is_object() => Ok(()),
        _ => wrong(r#"a notification is a JSON object with "aps", as {"aps":{"alert":"Hello"}}"#),
    }
}

/// Types `text` and returns once that is done, or why it was not.
async fn typed(screen: &dyn seams::Screen, text: &str) -> SimResult<()> {
    let text = seams::Text::from(text);
    screen.send(ScreenInput::Text(text.clone()))?;
    let deadline = Instant::now() + TYPING_PATIENCE;
    loop {
        if let Some(result) = text.result() {
            return result.map_err(|why| {
                let message = format!("the text did not arrive, or not all of it: {why}");
                SimError::new("SIM_FAILED", message)
            });
        }
        if Instant::now() >= deadline {
            return Err(SimError::new(
                "SIM_FAILED",
                "it does not take the text; take a snapshot to see how much it has",
            ));
        }
        tokio::time::sleep(keys::PACE).await;
    }
}

/// Saves a recording whose owner is not waiting for it.
fn save_later(taping: Option<Taping>) {
    if let Some(taping) = taping {
        tokio::spawn(save(taping));
    }
}

async fn save(taping: Taping) {
    if let Err(error) = taping.save().await {
        tracing::warn!(
            code = error.code,
            "a recording was not saved: {}",
            error.message
        );
    }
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
        format!("{app:?} is not a bundle id or package name"),
    ))
}

/// The drags that show more content in `direction`, together `amount` of the screen long.
/// Up and down none is longer than half the screen: a longer one would begin on what is
/// above or below a list. Sideways it is one, as pages turn one for each.
fn scroll(direction: SimDirection, amount: f64) -> Vec<((f64, f64), (f64, f64))> {
    let amount = if amount.is_finite() {
        amount.clamp(0.05, 0.8)
    } else {
        0.6
    };
    let drags = match direction {
        SimDirection::Up | SimDirection::Down if amount > 0.5 => 2,
        _ => 1,
    };
    let half = amount / 2.0 / drags as f64;
    let (near, far) = (0.5 - half, 0.5 + half);
    let drag = match direction {
        SimDirection::Down => ((0.5, far), (0.5, near)),
        SimDirection::Up => ((0.5, near), (0.5, far)),
        SimDirection::Right => ((far, 0.5), (near, 0.5)),
        SimDirection::Left => ((near, 0.5), (far, 0.5)),
    };
    vec![drag; drags]
}

/// The buttons a platform's simulators have.
pub(crate) fn buttons(platform: SimPlatform) -> Vec<SimButton> {
    match platform {
        // No volume: nothing Apple gives to press it reaches a simulator. The hub sends one, and
        // iOS 18.5 and 26.3 do not notice (Xcode 27.2).
        SimPlatform::Ios => vec![
            SimButton::Home,
            SimButton::AppSwitcher,
            SimButton::Lock,
            SimButton::Shake,
        ],
        SimPlatform::Android => vec![
            SimButton::Back,
            SimButton::Home,
            SimButton::AppSwitcher,
            SimButton::Lock,
            SimButton::VolumeUp,
            SimButton::VolumeDown,
            SimButton::Shake,
        ],
    }
}

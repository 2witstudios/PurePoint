//! The three things a simulator needs from outside the daemon, each behind a trait so the
//! rules in [`super`] are tested against fakes:
//!
//! - [`Host`]: the machine's own tools (`simctl`; the Android SDK): which simulators
//!   exist, power, apps, screenshots, logs.
//! - [`Screens`]: live video, touches and keys, and what is on the screen as an outline.
//! - [`Control`]: the little neither can do: text no key types, and the lock.
//!
//! Positions here are fractions (0–1) of the upright screen, as on the wire.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use pu_core::protocol::{
    SimApp, SimAppearance, SimButton, SimDecision, SimKeyAction, SimOrientation, SimPermission,
    SimPlace, SimPlatform, SimTextSize, SimTouchPhase,
};

use super::SimResult;

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = SimResult<T>> + Send + 'a>>;

/// Tells whoever waits what is happening, as one plain line and maybe a percentage.
pub type Progress = Arc<dyn Fn(&str, Option<u8>) + Send + Sync>;

/// A simulator as the machine lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    /// The platform's own lasting name for it: a UDID, or an AVD's name.
    pub id: String,
    pub name: String,
    pub os_version: String,
    pub on: bool,
    /// On its way to being on.
    pub starting: bool,
    /// An iPhone: its apps refuse to be upside down.
    pub iphone: bool,
    /// Tells this boot from any other, so the daemon knows the one it started.
    pub boot: Option<String>,
}

/// Whether these are two boots. One that could not be told is not another.
pub fn another_boot(one: Option<&str>, other: Option<&str>) -> bool {
    matches!((one, other), (Some(one), Some(other)) if one != other)
}

/// A recording under way.
pub trait Recording: Send + Sync {
    /// Stops it, and returns once the file is complete.
    fn finish(self: Box<Self>) -> Fut<'static, ()>;
}

pub trait Host: Send + Sync {
    fn platform(&self) -> SimPlatform;
    /// Why this machine cannot run the platform's simulators, if it cannot.
    fn missing(&self) -> Option<String>;
    fn buttons(&self) -> Vec<SimButton>;
    fn list(&self) -> Fut<'_, Vec<Machine>>;
    /// Makes PurePoint's own simulator, off, and returns its id.
    fn create(&self) -> Fut<'_, String>;
    /// Returns once it can be used.
    fn boot<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    fn shutdown<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    /// Sets up one that is on, so its apps say what is on the screen. `ours`: PurePoint
    /// made it, so it may be set up in ways the person would not want on theirs.
    fn prepare<'a>(&'a self, id: &'a str, ours: bool) -> Fut<'a, ()>;
    /// The portrait screen's width and height in points.
    fn size<'a>(&'a self, id: &'a str) -> Fut<'a, (f64, f64)>;
    fn appearance<'a>(&'a self, id: &'a str) -> Fut<'a, SimAppearance>;
    fn set_appearance<'a>(&'a self, id: &'a str, appearance: SimAppearance) -> Fut<'a, ()>;
    fn screenshot<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, ()>;
    fn record<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, Box<dyn Recording>>;
    /// The app, unless it is installed and only cannot be named.
    fn install<'a>(&'a self, id: &'a str, app: &'a Path) -> Fut<'a, Option<SimApp>>;
    fn apps<'a>(&'a self, id: &'a str) -> Fut<'a, Vec<SimApp>>;
    fn launch<'a>(&'a self, id: &'a str, app: &'a str, relaunch: bool) -> Fut<'a, ()>;
    fn terminate<'a>(&'a self, id: &'a str, app: &'a str) -> Fut<'a, ()>;
    fn open_url<'a>(&'a self, id: &'a str, url: &'a str) -> Fut<'a, ()>;
    /// Where it says it is, or without a place, what it said before anyone asked.
    fn set_location<'a>(&'a self, id: &'a str, at: Option<SimPlace>) -> Fut<'a, ()>;
    fn set_text_size<'a>(&'a self, id: &'a str, size: SimTextSize) -> Fut<'a, ()>;
    fn set_permission<'a>(
        &'a self,
        id: &'a str,
        app: &'a str,
        permission: SimPermission,
        decision: SimDecision,
    ) -> Fut<'a, ()>;
    /// Delivers a notification; `payload` is JSON text.
    fn push<'a>(&'a self, id: &'a str, app: &'a str, payload: &'a str) -> Fut<'a, ()>;
    fn shake<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    /// The last `lines` log lines, oldest first.
    fn logs<'a>(&'a self, id: &'a str, app: Option<&'a str>, lines: usize) -> Fut<'a, Vec<String>>;
}

/// One video frame, not turned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// Base64 JPEG.
    pub data: String,
    pub width: u32,
    pub height: u32,
}

/// What a live screen reports, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum ScreenEvent {
    Picture(Picture),
    Turned(SimOrientation),
    /// Text it was handed did not arrive, and why.
    NotTyped(String),
    /// The connection ended by itself: the simulator went off, or the engine died.
    Lost,
}

pub type ScreenEvents = Arc<dyn Fn(ScreenEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum ScreenInput {
    Touch {
        phase: SimTouchPhase,
        at: (f64, f64),
        second: Option<(f64, f64)>,
    },
    Scroll {
        at: (f64, f64),
        by: (f64, f64),
    },
    /// A DOM `KeyboardEvent.code`.
    Key {
        action: SimKeyAction,
        code: String,
    },
    /// Selects all text of the field that has the keys, before any input that follows.
    SelectAll,
    Text(Text),
    /// Does nothing. The engine lets go of it once it has handed over all that came before.
    Mark(Arc<()>),
    Button(SimButton),
    Turn(SimOrientation),
}

/// Text on its way to a simulator, and what became of it. An engine that lets go of it
/// without a word has not typed it.
#[derive(Debug, Clone)]
pub struct Text {
    text: Arc<str>,
    result: Arc<OnceLock<Result<(), String>>>,
}

impl Text {
    /// For the engine: it was typed, or why not.
    pub fn done(&self, result: Result<(), String>) {
        let _ = self.result.set(result);
    }

    /// What became of it, or nothing while an engine still has it.
    pub fn result(&self) -> Option<Result<(), String>> {
        // Asked first: it says what it did before it lets go.
        let held = Arc::strong_count(&self.result) > 1;
        match self.result.get() {
            Some(result) => Some(result.clone()),
            None if held => None,
            None => Some(Err("the connection to it was lost".into())),
        }
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            result: Arc::default(),
        }
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

/// A live connection to one running simulator's screen. Dropping it ends it.
pub trait Screen: Send + Sync {
    /// Hands `input` over in order, without waiting for it to land.
    fn send(&self, input: ScreenInput) -> SimResult<()>;
    /// Pictures no larger than `longest` pixels on a side, or none.
    fn video(&self, longest: Option<u32>);
    /// What is on the screen. Looking never changes it.
    fn outline(&self) -> Fut<'_, Vec<Node>>;
    /// Whether [`ScreenInput::Text`] types all of `text` as it is.
    fn can_type(&self, text: &str) -> bool;
    /// The app in front (a bundle id or package name), when it can be told.
    fn front(&self) -> Fut<'_, Option<String>>;
}

pub trait Screens: Send + Sync {
    /// Installs and starts what the screen needs, saying so in `progress`.
    fn ready(&self, progress: Progress) -> Fut<'_, ()>;
    /// Connects to `id`, which is on since `boot`.
    fn open<'a>(
        &'a self,
        id: &'a str,
        boot: Option<&'a str>,
        events: ScreenEvents,
    ) -> Fut<'a, Arc<dyn Screen>>;
    /// Ends what the engine keeps of `id`, which is off, or is being turned off: this may
    /// turn it off.
    fn retire<'a>(&'a self, _id: &'a str) -> Fut<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Whether the engine still keeps what it had of another boot of `id` than `boot`.
    /// Only [`stop`](Self::stop) ends that while `id` is on.
    fn is_stale<'a>(&'a self, _id: &'a str, _boot: Option<&'a str>) -> Fut<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Whether a screen may seem live after its simulator went off, restarted or was
    /// deleted, so the machine has to be asked.
    fn outlives(&self) -> bool {
        false
    }
    /// Stops the engine and everything it started.
    fn stop(&self) -> Fut<'_, ()>;
}

/// An element on the screen, in points of the upright screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    pub kind: String,
    pub label: String,
    pub value: String,
    /// Nothing tells whether `value` was typed or is the hint an empty field shows.
    pub maybe_hint: bool,
    pub identifier: String,
    pub depth: usize,
    pub rect: Rect,
    /// Where it takes a tap, when that is not all of it.
    pub pressable: Option<Rect>,
    pub enabled: bool,
}

impl Node {
    /// Where to tap it.
    pub fn spot(&self) -> (f64, f64) {
        self.pressable.unwrap_or(self.rect).centre()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn centre(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn holds(&self, (x, y): (f64, f64)) -> bool {
        (self.x..=self.x + self.width).contains(&x) && (self.y..=self.y + self.height).contains(&y)
    }

    /// The part of it on a screen of this size.
    pub fn within(&self, (width, height): (f64, f64)) -> Self {
        let (x, y) = (self.x.clamp(0.0, width), self.y.clamp(0.0, height));
        Self {
            x,
            y,
            width: (self.x + self.width).clamp(x, width) - x,
            height: (self.y + self.height).clamp(y, height) - y,
        }
    }

    /// With `more` around it.
    pub fn grown(&self, more: f64) -> Self {
        Self {
            x: self.x - more,
            y: self.y - more,
            width: self.width + 2.0 * more,
            height: self.height + 2.0 * more,
        }
    }
}

pub trait Control: Send + Sync {
    /// Types `text`, which has characters no key types, into the focused field of `front`,
    /// the app in front. Slow the first time.
    fn type_text<'a>(&'a self, id: &'a str, front: &'a str, text: &'a str) -> Fut<'a, ()>;
    /// Locks the screen, or wakes and unlocks a locked one.
    fn lock<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    /// Lets go of `id`, before it is turned off or once nobody uses it.
    fn release<'a>(&'a self, id: &'a str) -> Fut<'a, ()>;
    /// Stops the engine and everything it started.
    fn stop(&self) -> Fut<'_, ()>;
}

/// One platform's three.
#[derive(Clone)]
pub struct Platform {
    pub host: Arc<dyn Host>,
    pub screens: Arc<dyn Screens>,
    pub control: Arc<dyn Control>,
}

/// Where the daemon keeps its own simulator files.
#[derive(Debug, Clone)]
pub struct SimDirs {
    /// Installed engines, screenshots and recordings (`~/.pu/sim`), shared by every daemon.
    pub shared: PathBuf,
    /// This daemon's own: engine state, and which simulators it made and booted.
    pub run: PathBuf,
}

//! Simulator wire types (SIM-*, `docs/product/simulator.md`).
//!
//! A simulator is a phone or tablet the daemon's machine shows and drives: an iOS
//! simulator, an Android emulator and, later, a real phone (`SimKind::Phone`). It belongs
//! to the machine; one agent at a time claims it. Every operation is a
//! `Request::Sim { project_root, caller, op }`. A viewer (a simulator pane in an app)
//! holds a `Request::SimAttach` stream, receives frames and state, and sends its own
//! `Request::Sim` ops on that stream. Ops sent on an attach stream act as the person at
//! the pane; ops sent anywhere else act as `caller` and are refused while a person drives.
//!
//! "Device" means a paired phone or iPad in the mesh, so nothing here is called one.
//!
//! Every position a viewer sends is a fraction (0–1) of the screen *as the person sees
//! it*: upright, whatever way the simulator is turned. Agents' positions, and the
//! rectangles in an outline, are in points of that same upright screen (`SimScreen`).
//!
//! # Error codes
//!
//! Every `SIM_*` code there is. `Response::Error.message` says what happened in words to
//! show as they are; clients branch on the code only.
//!
//! Finding and claiming one:
//! - `SIM_NOT_FOUND`: no such simulator, for `sim_attach` and every op that names one.
//!   Another machine's member gets the same answer, word for word, for one it may not know
//!   of. Also: nothing on the screen has that label.
//! - `SIM_AMBIGUOUS`: several simulators, or several things on the screen, are called that.
//! - `SIM_NOT_OPEN`: the caller has no simulator, and named none.
//! - `SIM_IN_USE`: another agent has it. Another machine's member is not told which agent or
//!   project, and gets this only for PurePoint's own simulators, which it can see anyway.
//! - `SIM_NOT_YOURS`: an agent may not turn off what the person turned on.
//! - `SIM_NOT_YOUR_AGENT`: another machine's member named an agent outside its project.
//!
//! Its state:
//! - `SIM_UNAVAILABLE`: this machine cannot run that kind, or cannot list them right now;
//!   the message says why. It says nothing about whether the one named exists.
//! - `SIM_INSTALL_FAILED`: the iOS engines could not be downloaded or checked.
//! - `SIM_NOT_READY`: it is off, starting or reconnecting.
//! - `SIM_TURNED_OFF`: it was turned off elsewhere. Only ever in `SimInfo.problem`.
//!
//! Who drives:
//! - `SIM_HUMAN_DRIVING`: a person drives; wait, or only read.
//! - `SIM_NO_VIEWER`: `control` to `human` while no pane shows it.
//!
//! The screen and its buttons:
//! - `SIM_STALE_REF`: the ref is from an older snapshot, or its element is gone.
//! - `SIM_OFF_SCREEN`: that position is outside the screen; scroll first.
//! - `SIM_NO_BUTTON`, `SIM_NO_KEY`: it has no such button; no key is called that.
//!
//! Apps, addresses and files:
//! - `SIM_NO_APP`, `SIM_BAD_APP`: the app is not installed; the file or name is not an app's.
//! - `SIM_BAD_URL`: not an address, or nothing on the phone opens it.
//! - `SIM_BAD_PATH`, `SIM_FILE_EXISTS`: the path may not be used; a file is there already.
//! - `SIM_RECORDING`, `SIM_NOT_RECORDING`: it is recording already; it is not.
//!
//! Anything else:
//! - `SIM_UNSUPPORTED`: that platform, or that version of it, cannot do this; the message
//!   says what and why.
//! - `SIM_TIMEOUT`: it took too long, or the text did not appear (or go).
//! - `SIM_FAILED`: a tool failed; the message says how.
//! - `SIM_OTHER`: on an attach stream, the op names another simulator.
//! - `SIM_BUSY`: on an attach stream, too many ops are waiting.
//!
//! `input`, `resize` and `frame_ack` sent anywhere but on an attach stream answer
//! `ATTACH_REQUIRED`, whatever simulator they name.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimPlatform {
    Ios,
    Android,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimKind {
    /// An iOS simulator or an Android emulator.
    #[default]
    Simulator,
    /// A real phone or tablet connected to the machine. No daemon lists one yet.
    Phone,
}

/// Who is in control. Agent actions (tap, type, install, launch…) are refused with
/// `SIM_HUMAN_DRIVING` while a person drives; reading (snapshot, screenshot, logs) works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimDriver {
    #[default]
    Agent,
    Human,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimPower {
    /// Off. `open` boots it.
    Off,
    /// Being set up or booted; `SimInfo.progress` says which step.
    Booting,
    On,
    ShuttingDown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimOrientation {
    #[default]
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimAppearance {
    Light,
    Dark,
}

/// The upright screen in points (dp on Android), turned with the simulator: landscape is
/// wider than it is tall.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SimScreen {
    pub width: f64,
    pub height: f64,
    pub orientation: SimOrientation,
}

/// The agent using a simulator. Both are `None` when it is an agent of a project the
/// asker may not see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct SimClaim {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
}

/// What a simulator that is not ready yet is waiting for, as one plain line for a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct SimProgress {
    /// e.g. "Downloading simulator support (first use only)", "Starting iPhone 17".
    pub message: String,
    /// 0–100, when it can be measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
}

/// Why a simulator is not showing or answering, in words for the person. A pane shows
/// `message` with a button that sends `open` again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SimProblem {
    /// A `SIM_*` error code.
    pub code: String,
    pub message: String,
}

/// One simulator, as every client sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct SimInfo {
    /// Stable across restarts of the simulator and of the daemon. Opaque to clients.
    pub sim_id: String,
    /// e.g. "iPhone 17".
    pub name: String,
    pub platform: SimPlatform,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub kind: SimKind,
    /// The system's version, e.g. "26.3".
    pub os_version: String,
    /// PurePoint made it for agents. Any other is the person's, and an agent gets one of
    /// those only by naming it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub made_by_purepoint: bool,
    pub power: SimPower,
    pub driver: SimDriver,
    /// The agent using it; `None` when it is free (or only a person is watching it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<SimClaim>,
    /// How many viewers are attached.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub viewers: u32,
    /// Known once it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<SimScreen>,
    /// Known once it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<SimAppearance>,
    /// A recording is running (`Record`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub recording: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<SimProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<SimProblem>,
    /// The buttons it has, for a pane's header and `button`.
    #[serde(default)]
    pub buttons: Vec<SimButton>,
}

/// Whether this machine can run a platform's simulators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct SimSupport {
    pub platform: SimPlatform,
    pub available: bool,
    /// When it isn't: what is missing and how to add it, or which machine has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimButton {
    Home,
    /// Android only.
    Back,
    AppSwitcher,
    Lock,
    VolumeUp,
    VolumeDown,
    /// Shakes the phone.
    Shake,
}

/// A size for the system's text, which apps that follow it take too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimTextSize {
    Small,
    Default,
    Large,
    ExtraLarge,
    /// The largest sizes, which people turn on under Accessibility.
    Accessibility,
}

/// What an app must ask the person for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimPermission {
    Camera,
    Microphone,
    Photos,
    Contacts,
    Calendar,
    Location,
    Notifications,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimDecision {
    Grant,
    Revoke,
    /// The app has to ask again.
    Reset,
}

/// A place on Earth, in degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SimPlace {
    pub latitude: f64,
    pub longitude: f64,
}

/// Something on the screen, as `pick` finds it. Texts it does not have are left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct SimElement {
    /// As in an outline, e.g. "button", "text-field".
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The accessibility identifier, or the resource id on Android.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub enabled: bool,
    /// Its rectangle, in fractions (0–1) of the upright screen.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimTouchPhase {
    Begin,
    Move,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimKeyAction {
    Down,
    Up,
}

/// A point of the upright screen, in points (dp on Android).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SimPoint {
    pub x: f64,
    pub y: f64,
}

/// What an agent's `tap` or `type` acts on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum SimTarget {
    /// A ref from the latest snapshot, e.g. `e3`. Refused with `SIM_STALE_REF` once
    /// another snapshot replaced it or the element is gone.
    Ref {
        #[serde(rename = "ref")]
        element: String,
    },
    /// The one element with this label.
    Label { label: String },
    Point {
        #[serde(flatten)]
        point: SimPoint,
    },
}

/// Input from a viewer. Positions are fractions (0–1) of the upright screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum SimInputEvent {
    /// One finger, or two when `x2` and `y2` are given (a pinch). A gesture keeps the
    /// number of fingers it began with. What a viewer has down is lifted
    /// when its stream ends, when agents get control back and when another viewer does
    /// something. What it then still sends of that touch does nothing.
    Touch {
        phase: SimTouchPhase,
        x: f64,
        y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x2: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y2: Option<f64>,
    },
    /// A trackpad or wheel turned over the point. `dx` and `dy` are fractions of the
    /// screen too; positive `dy` shows what is further down.
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// A physical key. `code` is a DOM `KeyboardEvent.code` (`"KeyA"`, `"Enter"`,
    /// `"ArrowLeft"`, `"ShiftLeft"`): the key's place, not what it types. Modifiers are
    /// keys of their own. A key left down is lifted, as a touch is.
    Key {
        action: SimKeyAction,
        code: String,
    },
    /// Committed text (paste, an on-screen keyboard, an IME's result).
    Text {
        text: String,
    },
    Button {
        button: SimButton,
    },
}

/// One simulator operation. A `None` `sim_id` means the caller's claimed simulator (the
/// one it used last, if it has two); on an attach stream, the attached one.
///
/// An agent needs the claim (`open`) for everything but `list`. Ops marked *acts* are
/// refused to agents while a person drives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum SimOp {
    /// → `SimList`. Boots and installs nothing.
    List,
    /// Boot a simulator and, for an agent, claim it. `sim` names one by id or name; without
    /// it an agent gets PurePoint's own on `platform` (made on first use), and a person's
    /// app should name one. `platform` defaults to iOS where the machine can run it, else
    /// Android. → `Sim`, once it is on; with `wait: false` at once, and an attach stream
    /// then shows the progress. A pane sends `wait: false`, then attaches.
    Open {
        #[serde(default)]
        sim: Option<String>,
        #[serde(default)]
        platform: Option<SimPlatform>,
        #[serde(default = "yes")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        wait: bool,
    },
    /// End the claim; the simulator stays on for the next agent until it has been idle a
    /// while. → `Ok`
    Close {
        #[serde(default)]
        sim_id: Option<String>,
    },
    /// Turn it off. Agents may only turn off one PurePoint booted. → `Sim`
    Shutdown {
        #[serde(default)]
        sim_id: Option<String>,
    },
    /// The screen as an outline with `[ref=eN]` on what can be used, for `tap` and `type`.
    /// → `SimSnapshot`
    Snapshot {
        #[serde(default)]
        sim_id: Option<String>,
    },
    /// *Acts.* → `Ok`
    Tap {
        #[serde(default)]
        sim_id: Option<String>,
        target: SimTarget,
        /// Hold for this long instead (a long press).
        #[serde(default)]
        hold_ms: Option<u32>,
    },
    /// *Acts.* Replace the text of `target`, or type into the focused field without one,
    /// pressing Return after when `submit`. → `Ok`
    Type {
        #[serde(default)]
        sim_id: Option<String>,
        #[serde(default)]
        target: Option<SimTarget>,
        text: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        submit: bool,
    },
    /// *Acts.* Drag one finger. → `Ok`
    Swipe {
        #[serde(default)]
        sim_id: Option<String>,
        from: SimPoint,
        to: SimPoint,
        #[serde(default)]
        duration_ms: Option<u32>,
    },
    /// *Acts.* Show more content in `direction`. `amount` is a fraction of the screen
    /// (default 0.6). → `Ok`
    Scroll {
        #[serde(default)]
        sim_id: Option<String>,
        direction: SimDirection,
        #[serde(default)]
        amount: Option<f64>,
    },
    /// *Acts.* Press a keyboard key by DOM `key` name (`Enter`, `Backspace`, `Tab`,
    /// `Escape`, `ArrowDown`, `a`). → `Ok`
    Press {
        #[serde(default)]
        sim_id: Option<String>,
        key: String,
    },
    /// *Acts.* `SIM_NO_BUTTON` when it has no such button. → `Ok`
    Button {
        #[serde(default)]
        sim_id: Option<String>,
        button: SimButton,
    },
    /// *Acts.* Without `orientation`, a quarter turn clockwise, or with `left` the other
    /// way. The daemon picks where that is. → `Sim`
    Rotate {
        #[serde(default)]
        sim_id: Option<String>,
        /// `left` means nothing beside it.
        #[serde(default)]
        orientation: Option<SimOrientation>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        left: bool,
    },
    /// *Acts.* → `Sim`
    Appearance {
        #[serde(default)]
        sim_id: Option<String>,
        appearance: SimAppearance,
    },
    /// Save a PNG on the daemon's machine (default `~/.pu/sim/screenshots/`).
    /// → `SimScreenshot`
    Screenshot {
        #[serde(default)]
        sim_id: Option<String>,
        #[serde(default)]
        path: Option<String>,
    },
    /// What the screen looks like, in the answer itself, with no file. → `Pictures`
    Picture {
        #[serde(default)]
        sim_id: Option<String>,
    },
    /// What is at a point of the screen, given in fractions (0–1) of it upright, as a pane's
    /// input is: the smallest element holding the point, and a PNG of it with a margin, saved
    /// on the daemon's machine as `screenshot` saves without a path. It only reads. Nothing
    /// there is `SIM_NOT_FOUND`. → `SimPicked`
    Pick {
        #[serde(default)]
        sim_id: Option<String>,
        x: f64,
        y: f64,
    },
    /// Start recording the screen (→ `Sim`), or stop and save it on the daemon's machine
    /// (default `~/.pu/sim/recordings/`; → `SimRecording`). `path` is read when starting.
    Record {
        #[serde(default)]
        sim_id: Option<String>,
        on: bool,
        #[serde(default)]
        path: Option<String>,
    },
    /// *Acts.* Install a built app: a `.app` folder or `.ipa` on iOS, an `.apk` on
    /// Android, on the daemon's machine. → `SimApps` with the installed app, or
    /// with none when it is installed but cannot be named.
    Install {
        #[serde(default)]
        sim_id: Option<String>,
        path: String,
    },
    /// The apps installed on it, without the system's own. → `SimApps`
    Apps {
        #[serde(default)]
        sim_id: Option<String>,
    },
    /// *Acts.* Start an app, or bring it forward. `relaunch` quits it first. → `Ok`
    Launch {
        #[serde(default)]
        sim_id: Option<String>,
        /// A bundle id or package name.
        app_id: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        relaunch: bool,
    },
    /// *Acts.* Quit an app. → `Ok`
    Terminate {
        #[serde(default)]
        sim_id: Option<String>,
        app_id: String,
    },
    /// *Acts.* Open a web address or an app's deep link. → `Ok`
    OpenUrl {
        #[serde(default)]
        sim_id: Option<String>,
        url: String,
    },
    /// *Acts.* Say where it is; without `at`, stop saying so. → `Ok`
    Location {
        #[serde(default)]
        sim_id: Option<String>,
        #[serde(default)]
        at: Option<SimPlace>,
    },
    /// *Acts.* → `Ok`
    TextSize {
        #[serde(default)]
        sim_id: Option<String>,
        size: SimTextSize,
    },
    /// *Acts.* Settle a permission of an installed app. The app may be quit by it. → `Ok`
    Permission {
        #[serde(default)]
        sim_id: Option<String>,
        /// A bundle id or package name.
        app: String,
        permission: SimPermission,
        decision: SimDecision,
    },
    /// *Acts.* Deliver a push notification to an app. iOS only. → `Ok`
    Push {
        #[serde(default)]
        sim_id: Option<String>,
        /// A bundle id.
        app: String,
        /// The notification as JSON text, an object with `aps`.
        payload: String,
    },
    /// The last log lines, oldest first, of `app_id` or the app in front. → `SimLogs`
    Logs {
        #[serde(default)]
        sim_id: Option<String>,
        #[serde(default)]
        app_id: Option<String>,
        /// Default 200, at most 2000.
        #[serde(default)]
        lines: Option<u32>,
    },
    /// Wait until `text` is on the screen, or with `gone` until it is not. → `Ok`, or
    /// `SIM_TIMEOUT`.
    Wait {
        #[serde(default)]
        sim_id: Option<String>,
        text: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        gone: bool,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// Hand it to the person or back to agents. A person is given it only while a pane
    /// shows it. → `Sim`
    Control {
        #[serde(default)]
        sim_id: Option<String>,
        driver: SimDriver,
    },
    /// Attach streams only: the person's input. It takes control first if an agent has it.
    /// Answered only on error.
    Input {
        #[serde(default)]
        sim_id: Option<String>,
        event: SimInputEvent,
    },
    /// Attach streams only: the size the viewer draws the upright screen at, in physical
    /// pixels. Frames come no larger than the largest viewer needs. Answered only on error.
    Resize {
        #[serde(default)]
        sim_id: Option<String>,
        width: u32,
        height: u32,
    },
    /// Attach streams only: the viewer has drawn frame `seq`. Never answered.
    FrameAck {
        #[serde(default)]
        sim_id: Option<String>,
        seq: u64,
    },
}

fn yes() -> bool {
    true
}

/// Why a stream ended (`SimClosed`). A simulator that is only turned off does not end it:
/// the stream sends a `SimState` with `power: off` and shows it again after an `open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SimClosedReason {
    /// It no longer exists on the machine.
    Removed,
    /// An agent of another project has it.
    InUse,
}

/// An installed app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SimApp {
    /// Its bundle id or package name.
    pub app_id: String,
    pub name: String,
}

/// Every op but `List` and `Open`, which name no `sim_id`: binds it to `$id`.
macro_rules! with_sim_id {
    ($op:expr, $id:ident => $value:expr, none => $none:expr) => {
        match $op {
            Self::List | Self::Open { .. } => $none,
            Self::Close { sim_id: $id }
            | Self::Shutdown { sim_id: $id }
            | Self::Snapshot { sim_id: $id }
            | Self::Tap { sim_id: $id, .. }
            | Self::Type { sim_id: $id, .. }
            | Self::Swipe { sim_id: $id, .. }
            | Self::Scroll { sim_id: $id, .. }
            | Self::Press { sim_id: $id, .. }
            | Self::Button { sim_id: $id, .. }
            | Self::Rotate { sim_id: $id, .. }
            | Self::Appearance { sim_id: $id, .. }
            | Self::Screenshot { sim_id: $id, .. }
            | Self::Picture { sim_id: $id }
            | Self::Pick { sim_id: $id, .. }
            | Self::Record { sim_id: $id, .. }
            | Self::Install { sim_id: $id, .. }
            | Self::Apps { sim_id: $id }
            | Self::Launch { sim_id: $id, .. }
            | Self::Terminate { sim_id: $id, .. }
            | Self::OpenUrl { sim_id: $id, .. }
            | Self::Location { sim_id: $id, .. }
            | Self::TextSize { sim_id: $id, .. }
            | Self::Permission { sim_id: $id, .. }
            | Self::Push { sim_id: $id, .. }
            | Self::Logs { sim_id: $id, .. }
            | Self::Wait { sim_id: $id, .. }
            | Self::Control { sim_id: $id, .. }
            | Self::Input { sim_id: $id, .. }
            | Self::Resize { sim_id: $id, .. }
            | Self::FrameAck { sim_id: $id, .. } => $value,
        }
    };
}

impl SimOp {
    pub fn sim_id(&self) -> Option<&str> {
        with_sim_id!(self, sim_id => sim_id.as_deref(), none => None)
    }

    /// Points an op that names no simulator at `id` (an attach stream's).
    pub fn default_sim(&mut self, id: &str) {
        with_sim_id!(self, sim_id => {
            sim_id.get_or_insert_with(|| id.to_string());
        }, none => ());
    }

    /// Ops that change what is on the screen, and so are refused while a person drives
    /// unless they come from that person's viewer.
    pub fn acts(&self) -> bool {
        match self {
            Self::Shutdown { .. }
            | Self::Tap { .. }
            | Self::Type { .. }
            | Self::Swipe { .. }
            | Self::Scroll { .. }
            | Self::Press { .. }
            | Self::Button { .. }
            | Self::Rotate { .. }
            | Self::Appearance { .. }
            | Self::Install { .. }
            | Self::Launch { .. }
            | Self::Terminate { .. }
            | Self::OpenUrl { .. }
            | Self::Location { .. }
            | Self::TextSize { .. }
            | Self::Permission { .. }
            | Self::Push { .. }
            | Self::Input { .. } => true,
            Self::List
            | Self::Open { .. }
            | Self::Close { .. }
            | Self::Snapshot { .. }
            | Self::Screenshot { .. }
            | Self::Picture { .. }
            | Self::Pick { .. }
            | Self::Record { .. }
            | Self::Apps { .. }
            | Self::Logs { .. }
            | Self::Wait { .. }
            | Self::Control { .. }
            | Self::Resize { .. }
            | Self::FrameAck { .. } => false,
        }
    }

    /// Ops only a viewer's attach stream may send.
    pub fn is_stream_only(&self) -> bool {
        matches!(
            self,
            Self::Input { .. } | Self::Resize { .. } | Self::FrameAck { .. }
        )
    }
}

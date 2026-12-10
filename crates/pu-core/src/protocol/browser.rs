//! Browser wire types (BROWSER-*, `docs/product/browser.md`).
//!
//! The daemon on each machine runs one headless Chromium per project. Every
//! operation is a `Request::Browser { project_root, op }`; a viewer (a browser
//! pane in an app) holds a `Request::BrowserAttach` stream, receives frames
//! and tab state, and sends its own `Request::Browser` ops on that stream.
//! Ops sent on an attach stream act as the person at the pane; ops sent
//! anywhere else act as an agent and are refused while a person drives.

use serde::{Deserialize, Serialize};

/// Who is in control of a tab. Agent ops (click, type, navigate, eval…) are
/// refused with `BROWSER_HUMAN_DRIVING` while a person drives; reading the page
/// (snapshot, screenshot, console) always works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BrowserDriver {
    #[default]
    Agent,
    Human,
}

/// One open tab, as every client sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct BrowserTabInfo {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub driver: BrowserDriver,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page viewport in CSS pixels (what clicks are measured against).
    pub width: u32,
    pub height: u32,
    /// The agent that opened the tab; `None` when the person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<String>,
    /// The tab is in the visible sign-in window (`SignIn`): the person is signing in
    /// there, and agents' page actions wait until they are done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub sign_in: bool,
    /// The site whose passkey request the browser refused on this page: headless,
    /// it has no window for the passkey prompt. Panes say so, and the person picks
    /// another way to sign in. Cleared when the tab leaves that site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passkey_refused: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BrowserConsoleEntry {
    /// `log`, `info`, `warning`, `error`, `debug`, `exception` or `dialog`.
    pub level: String,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BrowserMouseAction {
    Down,
    Up,
    Move,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BrowserMouseButton {
    #[default]
    None,
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BrowserKeyAction {
    Down,
    Up,
}

/// Modifier bits, as Chromium numbers them: Alt=1, Ctrl=2, Meta=4, Shift=8.
pub mod modifiers {
    pub const ALT: u32 = 1;
    pub const CTRL: u32 = 2;
    pub const META: u32 = 4;
    pub const SHIFT: u32 = 8;
}

/// Input from a viewer. Coordinates are CSS pixels in the page viewport.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum BrowserInputEvent {
    Mouse {
        action: BrowserMouseAction,
        x: f64,
        y: f64,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        button: BrowserMouseButton,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        click_count: u32,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        modifiers: u32,
    },
    /// A key press or release. `key` is a DOM `KeyboardEvent.key` value
    /// (`"a"`, `"Enter"`, `"ArrowLeft"`); `text` is what it types, if anything.
    Key {
        action: BrowserKeyAction,
        key: String,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        modifiers: u32,
    },
    /// Committed text (typing, paste, IME composition result).
    Text { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BrowserHistory {
    Back,
    Forward,
    Reload,
}

/// One browser operation. A `None` tab id means the project's most recently
/// opened or used tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum BrowserOp {
    /// Open a tab (starting the project's browser if needed). → `BrowserTab`. When `opener`
    /// already has a tab on `url`, that tab is answered instead (`reused`), so asking twice never
    /// opens a duplicate.
    Open {
        #[serde(default)]
        url: Option<String>,
        /// The agent opening it (`PU_AGENT_ID`); `None` for the person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opener: Option<String>,
    },
    /// Restart the project's browser in a visible window on this machine, for signing in
    /// to sites the headless browser cannot (Google, passkeys, password managers). Opens
    /// `url` there. → `BrowserTab`. With `done`, closes that window and returns to the
    /// headless browser → `Ok`. Agents' page actions wait while it is open.
    SignIn {
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        done: bool,
    },
    /// → `BrowserTabs`. Never starts the browser.
    List,
    /// → `Ok`. Closing the last tab stops the project's browser.
    Close {
        #[serde(default)]
        tab_id: Option<String>,
    },
    /// Load `url` and wait (up to 15 s) for it. → `BrowserTab`
    Navigate {
        #[serde(default)]
        tab_id: Option<String>,
        url: String,
    },
    /// → `BrowserTab`
    History {
        #[serde(default)]
        tab_id: Option<String>,
        direction: BrowserHistory,
    },
    /// The page as an accessibility outline with `[ref=eN]` on interactive
    /// elements, for `click` and `type`. → `BrowserSnapshot`
    Snapshot {
        #[serde(default)]
        tab_id: Option<String>,
    },
    /// Click an element from the latest snapshot. → `Ok`
    Click {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(rename = "ref")]
        element: String,
    },
    /// Type into an element from the latest snapshot (or the focused element
    /// when `ref` is left out), pressing Enter after when `submit`. → `Ok`
    Type {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default, rename = "ref")]
        element: Option<String>,
        text: String,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        submit: bool,
    },
    /// Press a key by DOM name (`Enter`, `Tab`, `Escape`, `ArrowDown`, `a`). → `Ok`
    Press {
        #[serde(default)]
        tab_id: Option<String>,
        key: String,
    },
    /// Scroll the page by CSS pixels. → `Ok`
    Scroll {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        dx: f64,
        dy: f64,
    },
    /// Save a PNG on the daemon's machine (default `~/.pu/browser/screenshots/`). → `BrowserScreenshot`
    Screenshot {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        full_page: bool,
    },
    /// Console messages, uncaught exceptions and dialogs since the tab opened
    /// (or the last `clear`), oldest first. → `BrowserConsole`
    Console {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        clear: bool,
    },
    /// Evaluate a JavaScript expression (promises are awaited). → `BrowserEvalResult`
    Eval {
        #[serde(default)]
        tab_id: Option<String>,
        expression: String,
    },
    /// Wait until `text` appears on the page, or (without `text`) until it
    /// stops loading. → `BrowserTab`, or `BROWSER_TIMEOUT`.
    Wait {
        #[serde(default)]
        tab_id: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// Hand the tab to a person or back to agents. → `BrowserTab`
    Control {
        #[serde(default)]
        tab_id: Option<String>,
        driver: BrowserDriver,
    },
    /// Viewer input. On an attach stream it is answered only on error.
    Input {
        #[serde(default)]
        tab_id: Option<String>,
        event: BrowserInputEvent,
    },
    /// Set the viewport in CSS pixels and the viewer's pixel density.
    /// On an attach stream it is answered only on error.
    Resize {
        #[serde(default)]
        tab_id: Option<String>,
        width: u32,
        height: u32,
        #[serde(default = "default_scale")]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        scale: f64,
    },
    /// Attach streams only: the viewer has drawn frame `seq`. Never answered.
    FrameAck {
        #[serde(default)]
        tab_id: Option<String>,
        seq: u64,
    },
}

fn default_scale() -> f64 {
    1.0
}

impl BrowserOp {
    pub fn tab_id(&self) -> Option<&str> {
        match self {
            Self::Open { .. } | Self::List | Self::SignIn { .. } => None,
            Self::Close { tab_id }
            | Self::Navigate { tab_id, .. }
            | Self::History { tab_id, .. }
            | Self::Snapshot { tab_id }
            | Self::Click { tab_id, .. }
            | Self::Type { tab_id, .. }
            | Self::Press { tab_id, .. }
            | Self::Scroll { tab_id, .. }
            | Self::Screenshot { tab_id, .. }
            | Self::Console { tab_id, .. }
            | Self::Eval { tab_id, .. }
            | Self::Wait { tab_id, .. }
            | Self::Control { tab_id, .. }
            | Self::Input { tab_id, .. }
            | Self::Resize { tab_id, .. }
            | Self::FrameAck { tab_id, .. } => tab_id.as_deref(),
        }
    }

    /// Points an op that names no tab at `tab_id` (an attach stream's tab).
    pub fn default_tab(&mut self, id: &str) {
        let slot = match self {
            Self::Open { .. } | Self::List | Self::SignIn { .. } => return,
            Self::Close { tab_id }
            | Self::Navigate { tab_id, .. }
            | Self::History { tab_id, .. }
            | Self::Snapshot { tab_id }
            | Self::Click { tab_id, .. }
            | Self::Type { tab_id, .. }
            | Self::Press { tab_id, .. }
            | Self::Scroll { tab_id, .. }
            | Self::Screenshot { tab_id, .. }
            | Self::Console { tab_id, .. }
            | Self::Eval { tab_id, .. }
            | Self::Wait { tab_id, .. }
            | Self::Control { tab_id, .. }
            | Self::Input { tab_id, .. }
            | Self::Resize { tab_id, .. }
            | Self::FrameAck { tab_id, .. } => tab_id,
        };
        if slot.is_none() {
            *slot = Some(id.to_string());
        }
    }

    /// Ops that act on the page and so are refused while a person drives,
    /// unless they come from that person's viewer.
    pub fn acts_on_page(&self) -> bool {
        matches!(
            self,
            Self::Navigate { .. }
                | Self::History { .. }
                | Self::Click { .. }
                | Self::Type { .. }
                | Self::Press { .. }
                | Self::Scroll { .. }
                | Self::Eval { .. }
                | Self::Input { .. }
        )
    }

    /// Ops a viewer sends many times a second; an attach stream answers them only on error.
    pub fn is_quiet_on_stream(&self) -> bool {
        matches!(
            self,
            Self::Input { .. } | Self::Resize { .. } | Self::FrameAck { .. }
        )
    }
}

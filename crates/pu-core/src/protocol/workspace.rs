use serde::{Deserialize, Serialize};

/// Workspace commands. A workspace is one sidebar row and its layout: panes (regions of the
/// screen) each holding a stack of tabs, each tab showing one thing (a chat, a terminal, a page,
/// a file). The app owns the layout (`.pu/workspaces.json`); the daemon gives each command a
/// request id, hands it to the subscribed app and waits for its [`WorkspaceAnswer`].
///
/// Pane and tab ids are stable within one workspace (`p3`, `t7` in the CLI). `None` pane means
/// "the pane showing the caller's chat", or the focused pane when there is no caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub enum WorkspaceCommand {
    /// Change nothing; answer with the snapshot (and, with `all`, every workspace's summary).
    Snapshot {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
        all: bool,
    },
    /// Split a pane, putting a new empty pane on `side`.
    SplitPane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<u32>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(as = "Option<PaneSide>", optional))]
        side: PaneSide,
    },
    /// Close a pane and every tab in it.
    ClosePane { pane: u32 },
    /// Focus a pane, or the neighbour of the focused pane in `direction`.
    FocusPane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        direction: Option<FocusDirection>,
    },
    /// Open a tab showing `agent_id` (empty without one) in `pane`, or in a new pane split
    /// off it on `new_pane`.
    OpenTab {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_pane: Option<PaneSide>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    /// Make a tab the shown tab of its pane.
    SelectTab { tab: u32 },
    /// Move a tab to another pane (at 1-based `index`, appended when `None`), or into a new
    /// pane split off its current one on `new_pane`.
    MoveTab {
        tab: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_pane: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_pane: Option<PaneSide>,
    },
    /// Close a tab (the agent it shows keeps running unless the tab was its only view).
    CloseTab { tab: u32 },
    /// Put page `browser_tab` (an id from `Request::Browser`) on screen beside the caller:
    /// already shown → bring it forward; a pane already showing pages → a tab there; room →
    /// a new pane to the right of the caller's chat; no room → a tab beside the chat. Keeps the
    /// person's focus.
    ShowPage { browser_tab: String },
    /// Put simulator `sim_id` (from `Request::Sim`) on screen beside the caller, placed as
    /// `ShowPage` places a page. Keeps the person's focus.
    ShowSim { sim_id: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PaneSide {
    #[default]
    Right,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

/// What the app did with a [`WorkspaceCommand`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceOutcome {
    /// The layout changed as asked.
    Applied,
    /// Nothing needed to change (already open, already focused); `message` says what is there.
    Unchanged,
    /// The app declined (it would leave a pane too small to read); `message` says why and what
    /// to do instead.
    Refused,
    /// A named workspace, pane, tab or agent does not exist.
    NotFound,
}

/// The app's answer to one command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct WorkspaceAnswer {
    pub outcome: WorkspaceOutcome,
    /// One plain sentence for the agent, e.g. "Opened the page in a new pane to the right (p2)."
    pub message: String,
    /// The workspace the command acted on, after the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<WorkspaceSnapshot>,
    /// Every other workspace of the project, for `Snapshot { all: true }`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<WorkspaceSummary>>", optional))]
    pub others: Vec<WorkspaceSummary>,
}

/// One workspace as an agent needs to see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct WorkspaceSnapshot {
    pub id: String,
    /// The sidebar row's name.
    pub name: String,
    /// The workspace the person has on screen right now.
    pub on_screen: bool,
    /// Where the person is when this workspace is not on screen (its name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_in: Option<String>,
    /// Panes in reading order (top to bottom, then left to right).
    pub panes: Vec<PaneSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PaneSnapshot {
    pub id: u32,
    /// The pane's region as fractions of the workspace (0–1).
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The person's keyboard focus is in this pane.
    pub focused: bool,
    pub tabs: Vec<TabSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields = nullable))]
pub struct TabSnapshot {
    pub id: u32,
    /// The pane shows this tab.
    pub shown: bool,
    pub content: TabContent,
    /// The tab's label: an agent's name, a page title, a file name.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_id: Option<String>,
    /// The agent that opened the tab; `None` when the person did (or it predates openers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<String>,
    /// Milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TabContent {
    /// An agent (chat or terminal).
    Agent,
    Page,
    File,
    /// A simulator (`TabSnapshot.sim_id`).
    Simulator,
    Empty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub on_screen: bool,
    pub panes: u32,
    pub tabs: u32,
}

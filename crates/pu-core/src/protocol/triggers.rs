//! Chat triggers and trigger presets on the wire.

use serde::{Deserialize, Serialize};

use crate::types::{PullRequestLink, Trigger, TriggerDraft};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerSwitch {
    On,
    Off,
    /// Clear a pause and carry on.
    Resume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerReport {
    Done,
    Stuck,
}

/// A chat's triggers, in the order they run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentTriggers {
    pub agent_id: String,
    /// Goes up with every change to the list.
    pub revision: u64,
    pub pull_request: Option<PullRequestLink>,
    pub offer_pr_events: bool,
    pub triggers: Vec<Trigger>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerPreset {
    pub name: String,
    pub description: String,
    /// `local` or `global`
    pub scope: String,
    pub triggers: Vec<TriggerDraft>,
    /// Why the file can't be used; it then has no triggers.
    #[serde(default)]
    pub error: Option<String>,
}

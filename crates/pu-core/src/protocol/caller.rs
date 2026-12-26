//! Who is calling the daemon, and what its audit recorded of them.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// What proves a chat's `pu mcp` is its agent's: `<run>.<secret>`. It never
/// prints, so it can't reach a log with the request that carries it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(transparent)]
pub struct Credential(String);

impl Credential {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// The run it is for, and its secret.
    pub fn parts(&self) -> (&str, &str) {
        self.0.split_once('.').unwrap_or((&self.0, ""))
    }

    /// The credential itself, to hand to the one process it is for.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[credential]")
    }
}

/// The tool call a connection's requests are made for, as the audit names it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ToolCall {
    pub tool: String,
    /// The harness's own ID for the call, when it sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
}

/// The agent the daemon takes the caller for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CallingAgent {
    pub agent_id: String,
    pub run_id: String,
    pub project_root: String,
    /// The agents between it and the person, nearest first.
    pub started_by: Vec<String>,
    /// Its chat was given PurePoint's tools.
    pub has_tools: bool,
    /// The name of its role.
    pub role: String,
    /// What its role lets it do.
    pub permissions: std::collections::BTreeSet<super::Permission>,
}

/// One line of the audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AuditEntry {
    /// Unix seconds.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
    /// Its fields, in the order they were written.
    #[cfg_attr(feature = "ts", ts(as = "std::collections::HashMap<String, String>"))]
    pub fields: IndexMap<String, String>,
}

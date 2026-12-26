//! The tool system: tools from any [`Source`] in one list, called one way.
//!
//! A tool, a call and a result are MCP's own (`rmcp::model`). Sources sit on
//! one side (PurePoint's operations, and the person's own tools) and what
//! delivers them on the other (the MCP server in [`crate::mcp`]). A new one of
//! either changes nothing here.

use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::ErrorData;
pub use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, InputResponses, JsonObject, Tool,
};

use pu_core::protocol::own_tools::SEPARATOR;
use pu_core::protocol::{Permission, ToolCall};
use tokio::sync::watch;

use crate::Error;
use crate::client::for_call;

/// How long a source has to list its tools.
const LIST_WITHIN: Duration = Duration::from_secs(5);

pub type Answer<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Who is calling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    /// The agent, as the daemon established it (ROLE-1), or `None` for a
    /// person or a chat outside PurePoint.
    pub agent: Option<String>,
    /// What its role lets it do, or `None` for anything.
    pub permissions: Option<BTreeSet<Permission>>,
}

impl Caller {
    /// Whether its role lets it use what takes `needs`.
    pub fn may(&self, needs: Permission) -> bool {
        self.permissions
            .as_ref()
            .is_none_or(|permissions| permissions.contains(&needs))
    }
}

/// How far a call has come.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub progress: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
}

/// Where a call reports how far it has come. Clones report to one place.
#[derive(Clone, Default)]
pub struct Progress(Option<Arc<Reporter>>);

struct Reporter {
    last: Mutex<Option<f64>>,
    to: Box<dyn Fn(Update) + Send + Sync>,
}

impl Progress {
    pub fn to(to: impl Fn(Update) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(Reporter {
            last: Mutex::new(None),
            to: Box::new(to),
        })))
    }

    /// Report `update`, unless it is no further than the last: progress only
    /// ever increases.
    pub fn report(&self, update: Update) {
        let Some(reporter) = &self.0 else { return };
        let mut last = reporter.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|last| update.progress <= last) {
            return;
        }
        *last = Some(update.progress);
        (reporter.to)(update);
    }

    /// Report one more step.
    pub fn step(&self, message: impl Into<String>) {
        let Some(reporter) = &self.0 else { return };
        let last = *reporter.last.lock().unwrap_or_else(|e| e.into_inner());
        self.report(Update {
            progress: last.unwrap_or_default() + 1.0,
            total: None,
            message: Some(message.into()),
        });
    }
}

/// One call of a tool. Dropping the future that answers it cancels it.
#[derive(Clone, Default)]
pub struct Call {
    pub name: String,
    pub arguments: JsonObject,
    /// The harness's own ID for this call, when it sent one.
    pub id: Option<String>,
    pub caller: Caller,
    pub progress: Progress,
    /// The person's answers, when an earlier result asked for them, and the
    /// state that result came with.
    pub answers: Option<InputResponses>,
    pub state: Option<String>,
    /// Whether the caller can put a question to the person.
    pub can_ask: bool,
}

/// Something that has tools.
pub trait Source: Send + Sync {
    /// Its tools for `caller`: the same ones each time while nothing about
    /// the caller or the source changes.
    fn tools<'a>(&'a self, caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>>;

    /// Run one of its tools, by the name it listed. A mistake the caller can
    /// correct is a result that says so; an [`ErrorData`] is a call that
    /// could not be made at all.
    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>>;

    /// Counts how often its tools have changed, if they ever do.
    fn changes(&self) -> Option<watch::Receiver<u64>> {
        None
    }
}

/// A source without tools.
struct Nothing;

impl Source for Nothing {
    fn tools<'a>(&'a self, _caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move { Err(unknown_tool(&call.name)) })
    }
}

/// Every tool there is.
#[derive(Clone)]
pub struct Toolbox {
    /// PurePoint's tools. None has [`SEPARATOR`] in its name.
    purepoint: Arc<dyn Source>,
    /// The person's own. All have, so none can pass for one of PurePoint's.
    own: Arc<dyn Source>,
}

impl Toolbox {
    /// No tools at all, for a chat that has them from elsewhere.
    pub fn empty() -> Self {
        Self::new(Arc::new(Nothing), Arc::new(Nothing))
    }

    pub fn new(purepoint: Arc<dyn Source>, own: Arc<dyn Source>) -> Self {
        Self { purepoint, own }
    }

    /// Every tool `caller` has: PurePoint's, then the person's by name. A
    /// source that fails or takes too long is left out and logged.
    pub async fn tools(&self, caller: &Caller) -> Vec<Tool> {
        let (mut all, own) =
            tokio::join!(listed(&self.purepoint, caller), listed(&self.own, caller));
        all.retain(|tool| !tool.name.contains(SEPARATOR));
        let mut own: Vec<_> = own
            .into_iter()
            .filter(|tool| tool.name.contains(SEPARATOR))
            .collect();
        own.sort_by(|a, b| a.name.cmp(&b.name));
        own.dedup_by(|a, b| a.name == b.name);
        all.append(&mut own);
        all
    }

    /// Run a tool by its name in [`Toolbox::tools`]. What it asks of the
    /// daemon is recorded as this call's.
    pub async fn call(&self, call: Call) -> Result<CallToolResponse, ErrorData> {
        let named = ToolCall {
            tool: call.name.clone(),
            id: call.id.clone(),
        };
        let source = match call.name.contains(SEPARATOR) {
            false => &self.purepoint,
            true => &self.own,
        };
        for_call(named, source.call(call)).await
    }

    /// Counts how often the list has changed, if it ever does.
    pub fn changes(&self) -> Option<watch::Receiver<u64>> {
        self.own.changes()
    }
}

/// What `source` has for `caller`. In a task, so that a bug in one hides no
/// other's.
async fn listed(source: &Arc<dyn Source>, caller: &Caller) -> Vec<Tool> {
    let (source, caller) = (source.clone(), caller.clone());
    let list = tokio::spawn(async move { source.tools(&caller).await });
    match tokio::time::timeout(LIST_WITHIN, list).await {
        Ok(Ok(Ok(tools))) => return tools,
        Ok(Ok(Err(error))) => tracing::warn!(%error, "a source's tools are left out"),
        Ok(Err(error)) => tracing::error!(%error, "a source of tools failed"),
        Err(_) => tracing::warn!("a source is too slow: its tools are left out"),
    }
    Vec::new()
}

pub fn unknown_tool(name: &str) -> ErrorData {
    ErrorData::invalid_params(format!("Unknown tool: {name}"), None)
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;

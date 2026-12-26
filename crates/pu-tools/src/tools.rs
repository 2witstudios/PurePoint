//! The tool system: tools from any [`Source`] in one list, called one way.
//!
//! A tool, a call and a result are MCP's own (`rmcp::model`). Sources sit on
//! one side (PurePoint's operations, and later the person's own tools) and
//! deliveries on the other (the MCP server in [`crate::mcp`], and later the
//! daemon). A new one of either changes nothing here.

use std::collections::{BTreeSet, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::ErrorData;
pub use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, InputResponses, JsonObject, Tool,
};

use pu_core::protocol::{Permission, ToolCall};

use crate::Error;
use crate::client::for_call;

/// How long a source has to list its tools.
const LIST_WITHIN: Duration = Duration::from_secs(5);
/// Between a source's name and its tool's.
const SEPARATOR: &str = "__";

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
}

/// Something that has tools.
pub trait Source: Send + Sync {
    /// Names it in its tools' names: letters, digits, `-` and single `_`.
    fn name(&self) -> &str;

    /// Its tools for `caller`: the same ones each time while nothing about
    /// the caller or the source changes.
    fn tools<'a>(&'a self, caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>>;

    /// Run one of its tools, by the name it listed. A mistake the caller can
    /// correct is a result that says so; an [`ErrorData`] is a call that
    /// could not be made at all.
    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>>;
}

/// Two sources can't be told apart, or one's name can't be used.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("a source of tools can't be called {0:?}")]
pub struct BadName(String);

/// A source without tools.
struct Nothing;

impl Source for Nothing {
    fn name(&self) -> &str {
        "nothing"
    }

    fn tools<'a>(&'a self, _caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move { Err(unknown_tool(&call.name)) })
    }
}

/// Every tool there is, from every source.
pub struct Toolbox {
    /// PurePoint's own tools, which have plain names.
    own: Arc<dyn Source>,
    /// Their tools are `<source>__<tool>`, so none can pass for a PurePoint
    /// one or another source's.
    others: Vec<Arc<dyn Source>>,
}

impl Toolbox {
    /// No tools at all, for a chat that has them from elsewhere.
    pub fn empty() -> Self {
        Self {
            own: Arc::new(Nothing),
            others: Vec::new(),
        }
    }

    pub fn new(own: Arc<dyn Source>, others: Vec<Arc<dyn Source>>) -> Result<Self, BadName> {
        let mut names = HashSet::from([own.name()]);
        for source in &others {
            let name = source.name();
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            if name.is_empty()
                || !name.chars().all(plain)
                || name.contains(SEPARATOR)
                // `a_` + `__` + `b` would also read as `a` + `__` + `_b`.
                || name.ends_with('_')
                || !names.insert(name)
            {
                return Err(BadName(name.to_owned()));
            }
        }
        Ok(Self { own, others })
    }

    /// Every tool `caller` has: PurePoint's first, then each source's by
    /// name. A source that fails or takes too long is left out and logged.
    pub async fn tools(&self, caller: &Caller) -> Vec<Tool> {
        let mut asked = tokio::task::JoinSet::new();
        let sources = std::iter::once(&self.own).chain(&self.others);
        for (index, source) in sources.cloned().enumerate() {
            let caller = caller.clone();
            asked.spawn(async move {
                let listed = tokio::time::timeout(LIST_WITHIN, source.tools(&caller)).await;
                let tools = match listed {
                    Ok(Ok(tools)) => tools,
                    Ok(Err(error)) => {
                        tracing::warn!(source = source.name(), %error, "its tools are left out");
                        Vec::new()
                    }
                    Err(_) => {
                        tracing::warn!(source = source.name(), "too slow: its tools are left out");
                        Vec::new()
                    }
                };
                (index, tools)
            });
        }
        // One that panicked is missing here, and the rest are not.
        let mut listed = Vec::new();
        while let Some(done) = asked.join_next().await {
            match done {
                Ok(found) => listed.push(found),
                Err(error) => tracing::error!(%error, "a source of tools failed"),
            }
        }
        listed.sort_by_key(|(index, _)| *index);
        let mut all = Vec::new();
        for (index, mut tools) in listed {
            if let Some(source) = index.checked_sub(1).map(|other| &self.others[other]) {
                for tool in &mut tools {
                    tool.name = format!("{}{SEPARATOR}{}", source.name(), tool.name).into();
                }
                tools.sort_by(|a, b| a.name.cmp(&b.name));
                tools.dedup_by(|a, b| a.name == b.name);
            }
            all.append(&mut tools);
        }
        all
    }

    /// Run a tool by its name in [`Toolbox::tools`]. What it asks of the
    /// daemon is recorded as this call's.
    pub async fn call(&self, mut call: Call) -> Result<CallToolResponse, ErrorData> {
        let named = ToolCall {
            tool: call.name.clone(),
            id: call.id.clone(),
        };
        let source = match call.name.split_once(SEPARATOR) {
            None => &self.own,
            Some((source, tool)) => {
                let named = self.others.iter().find(|other| other.name() == source);
                let Some(named) = named else {
                    return Err(unknown_tool(&call.name));
                };
                call.name = tool.to_owned();
                named
            }
        };
        for_call(named, source.call(call)).await
    }
}

pub fn unknown_tool(name: &str) -> ErrorData {
    ErrorData::invalid_params(format!("Unknown tool: {name}"), None)
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;

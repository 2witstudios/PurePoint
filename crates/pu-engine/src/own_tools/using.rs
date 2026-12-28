//! What a chat shows of the apps on a computer (HAND-5.7): how much its agent
//! may do with them, and which it is using now.

use std::sync::{Arc, Weak};

use pu_core::protocol::own_tools::digest;
use pu_core::protocol::{AppInUse, ComputerLevel, OwnToolCall, Response};
use pu_core::roles::{Access, Trust, Who};
use serde_json::json;

use super::{OwnTools, clean, computer, lock};

/// The longest an app's name is shown, in bytes. The agent wrote it.
const LONGEST_NAME: usize = 120;

/// The apps in use, by who uses them, oldest first.
#[derive(Debug, Default)]
pub(super) struct Using {
    last: u64,
    now: Vec<(u64, String, AppInUse)>,
}

/// An agent uses an app until this is dropped.
#[must_use]
#[derive(Debug)]
pub(crate) struct InUse {
    tools: Weak<OwnTools>,
    id: u64,
}

impl Drop for InUse {
    fn drop(&mut self) {
        if let Some(tools) = self.tools.upgrade() {
            lock(&tools.using).now.retain(|(id, ..)| *id != self.id);
            tools.tell();
        }
    }
}

/// `app` as people are shown it.
fn shown(app: &str) -> Option<String> {
    let app = clean::text(app.trim(), LONGEST_NAME);
    (!app.is_empty()).then_some(app)
}

impl OwnTools {
    /// The app that `call` of whoever has `access` uses here, if it says one.
    pub(crate) fn app_of(&self, access: &Access, call: &OwnToolCall) -> Option<String> {
        let trust = self.trust_through(access, &call.entry)?;
        let app = call.arguments.get("app")?.as_str()?;
        shown(app).filter(|_| trust > Trust::Off)
    }

    /// `agent` uses `app`, on `machine` if that isn't this one.
    pub(crate) fn uses(&self, agent: &str, app: &str, machine: Option<&str>) -> Option<InUse> {
        let app = AppInUse {
            app: shown(app)?,
            machine: machine.map(str::to_owned),
        };
        let id = {
            let mut using = lock(&self.using);
            using.last += 1;
            let id = using.last;
            using.now.push((id, agent.to_owned(), app));
            id
        };
        self.tell();
        let tools = Weak::clone(&self.me);
        Some(InUse { tools, id })
    }

    /// What the chat of `agent` shows, once it isn't what it was `after`.
    /// `access` is what the agent may do, while its chat runs.
    pub(crate) async fn in_chat(
        &self,
        agent: &str,
        access: impl Fn() -> Option<Arc<Access>>,
        confirm_first: impl Fn() -> Option<String>,
        after: Option<&str>,
    ) -> Response {
        let read = || self.shown_in_chat(agent, access().as_deref(), confirm_first());
        match after {
            Some(after) => self.once_other(after, read).await,
            None => read(),
        }
    }

    fn shown_in_chat(
        &self,
        agent: &str,
        access: Option<&Access>,
        confirm_first: Option<String>,
    ) -> Response {
        let level = match access.map(|access| self.level_of(access)).transpose() {
            Ok(level) => level.flatten(),
            Err(refusal) => return *refusal,
        };
        let mut using: Vec<AppInUse> = Vec::new();
        for (_, by, app) in lock(&self.using).now.iter().rev() {
            if by == agent && !using.contains(app) {
                using.push(app.clone());
            }
        }
        let never_ask = self.never_asks();
        Response::ConversationComputer {
            revision: digest(&json!([level, using, never_ask, confirm_first]).to_string()),
            level,
            using,
            never_ask,
            confirm_first,
        }
    }

    /// `None` where no level can be promised.
    fn level_of(&self, access: &Access) -> Result<Option<ComputerLevel>, super::Refusal> {
        self.store(|store| {
            let tools = computer::tools_for_it(store);
            if tools.is_empty() || tools.iter().any(|tool| tool.held != Some(true)) {
                return None;
            }
            let here = store.computer().level;
            let access = access.held(&store.computer().lowered);
            let less = access.chain.iter().filter(|link| link.level < here);
            // The nearest of the strictest.
            let role = less.min_by_key(|link| link.level);
            Some(ComputerLevel {
                trust: role.map_or(here, |link| link.level),
                computer: here,
                role: role.and_then(|link| match &link.who {
                    Who::Role { name, .. } | Who::Unknown { name } => Some(name.clone()),
                    Who::NoRole | Who::NoRoleOn { .. } => None,
                }),
            })
        })
    }
}

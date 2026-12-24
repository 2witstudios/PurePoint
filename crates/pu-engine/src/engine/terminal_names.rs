//! Agents in a terminal that nobody named: named from the prompt they were
//! started with, or else the first message in their own transcript, then
//! titled as any other agent is.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pu_core::naming;
use pu_core::protocol::Response;
use pu_core::read::RecordKind;
use pu_core::types::{AgentEntry, AgentLocation, Naming};

use super::Engine;
use crate::naming::Hint;

/// How often terminals nobody named are looked at.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// The longest wait before a transcript with no message is read again: a
/// long one is costly to load.
const READ_AGAIN: Duration = Duration::from_secs(30);

/// When each agent's transcript is next read, and how long it then waits.
#[derive(Default)]
pub(super) struct Reads(HashMap<String, (Instant, Duration)>);

impl Reads {
    fn due(&mut self, agent_id: &str) -> bool {
        let now = Instant::now();
        let (next, wait) = self
            .0
            .entry(agent_id.to_owned())
            .or_insert((now, LOOK_EVERY));
        if *next > now {
            return false;
        }
        *next = now + *wait;
        *wait = (*wait * 2).min(READ_AGAIN);
        true
    }
}

impl Engine {
    pub fn start_terminal_naming(self: &Arc<Self>) {
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut reads = Reads::default();
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                for root in engine.agent_storage_roots() {
                    engine.name_terminals(&root, &mut reads).await;
                }
            }
        });
    }

    pub(super) async fn name_terminals(self: &Arc<Self>, root: &str, reads: &mut Reads) {
        let Ok(manifest) = self.read_manifest_async(root).await else {
            return;
        };
        for agent in manifest.all_agents() {
            if agent.mode.is_chat() || agent.naming != Some(Naming::Pending) {
                continue;
            }
            let Some(message) = self.first_message(root, agent, reads).await else {
                continue;
            };
            reads.0.remove(&agent.id);
            if !self
                .apply_name(root, &agent.id, Hint::Message(message.clone()))
                .await
            {
                continue;
            }
            let (engine, root, agent_id) = (Arc::clone(self), root.to_owned(), agent.id.clone());
            tokio::spawn(async move {
                if let Some(title) = engine.terminal_title(&root, &agent_id, &message).await {
                    engine
                        .apply_name(&root, &agent_id, Hint::Title(title))
                        .await;
                }
            });
        }
    }

    /// The first thing this agent was told that says what it is about.
    async fn first_message(
        &self,
        root: &str,
        agent: &AgentEntry,
        reads: &mut Reads,
    ) -> Option<String> {
        let names = |text: &str| {
            let text = Self::without_plan_ask(text);
            naming::opening_words(text).map(|_| text.to_owned())
        };
        if let Some(prompt) = agent.prompt.as_deref().and_then(names) {
            return Some(prompt);
        }
        if !agent.status.is_alive() || agent.suspended || !reads.due(&agent.id) {
            return None;
        }
        match self
            .handle_read(root, &agent.id, 200, None, None, None)
            .await
        {
            Response::ReadResult(report) => report
                .page
                .records
                .iter()
                .filter(|record| record.kind == RecordKind::User)
                .find_map(|record| names(&record.text)),
            _ => None,
        }
    }

    /// A title from the same agent, run as its chats are. `None` for one
    /// with no chat driver, or that might open a browser to sign in.
    async fn terminal_title(&self, root: &str, agent_id: &str, message: &str) -> Option<String> {
        let manifest = self.read_manifest_async(root).await.ok()?;
        let (agent, cwd, worktree) = match manifest.find_agent(agent_id)? {
            AgentLocation::Root(agent) => (agent, self.root_agent_cwd(root), None),
            AgentLocation::Worktree { agent, worktree } => {
                (agent, worktree.path.as_str(), Some(worktree.id.as_str()))
            }
        };
        let cfg = pu_core::config::load_config_strict(Path::new(root)).ok()?;
        let agent_cfg = pu_core::config::resolve_agent(&cfg, &agent.agent_type)?;
        let launch = self
            .chat_launch(root, agent_cfg, agent, cwd, worktree, &[])
            .await
            .ok()?;
        // No chat session opened first, which would show it is signed in.
        if crate::title_session::may_open_browser(&launch, &agent.agent_type) {
            return None;
        }
        crate::title_session::ask(&launch, None, message).await
    }

    /// Whether the agent took a name from `hint`. The clients are then told.
    async fn apply_name(&self, root: &str, agent_id: &str, hint: Hint) -> bool {
        let (project, id) = (root.to_owned(), agent_id.to_owned());
        let applied =
            tokio::task::spawn_blocking(move || crate::naming::apply(&project, &id, &hint)).await;
        match applied {
            Ok(Ok(applied)) if applied.changed => match self.read_manifest_async(root).await {
                Ok(manifest) => self.publish_name(root, agent_id, &manifest).await,
                Err(_) => false,
            },
            Ok(Err(error)) => {
                tracing::warn!(agent_id, %error, "could not name the agent");
                false
            }
            _ => false,
        }
    }
}

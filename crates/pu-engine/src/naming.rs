//! Names a chat nobody named: its first message's opening words, then its
//! session's title. It runs beside the chat, so a message never waits on it.
//!
//! Claude titles its own session. For any other agent a title session is
//! asked ([`crate::title_session`]).

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use pu_core::conversation::{DriverKind, ItemBody, TurnStatus};
use pu_core::types::{AgentEntry, Naming};
use tokio::sync::mpsc;

use crate::chat::ChatSession;

/// How long a chat's own session may take to open before no title is asked for.
const OPENS_WITHIN: Duration = Duration::from_secs(120);

/// Something a chat could be called.
#[derive(Debug)]
pub(crate) enum Hint {
    /// A message it accepted, as its sender wrote it.
    Message(String),
    /// The title a title session gave.
    Title(String),
    /// What the agent calls its own session.
    SessionTitle(String),
}

impl Hint {
    fn apply(&self, agent: &mut AgentEntry) -> bool {
        match self {
            Self::Message(text) => agent.name_from_message(text),
            Self::Title(text) | Self::SessionTitle(text) => agent.name_from_title(text),
        }
    }
}

/// Name `chat` from what it reports until its name is final. `title` is the
/// one its saved session has: a daemon that stopped before applying it left
/// the agent without.
pub(crate) fn watch(chat: &Arc<ChatSession>, title: Option<String>) {
    let (hints, mut hinted) = mpsc::unbounded_channel();
    if let Some(title) = title {
        let _ = hints.send(Hint::SessionTitle(title));
    }
    if chat.name_hints.set(hints).is_err() {
        return;
    }
    let project = chat.project_root.clone();
    let agent_id = chat.agent_id.clone();
    let chat = Arc::downgrade(chat);
    tokio::spawn(async move {
        let mut asking: Option<tokio::task::JoinHandle<()>> = None;
        while let Some(hint) = hinted.recv().await {
            if let Hint::SessionTitle(title) = &hint {
                let Some(chat) = chat.upgrade() else { return };
                // Claude gives one title: a short message can be the best one.
                let echoes = chat.launch().kind != DriverKind::Claude
                    && chat.snapshot().await.items.iter().any(|item| {
                        matches!(&item.body, ItemBody::UserMessage { text, .. }
                            if pu_core::naming::repeats(title, text))
                    });
                if echoes {
                    continue;
                }
            }
            let (root, id) = (project.clone(), agent_id.clone());
            let message = match &hint {
                Hint::Message(text) => Some(text.clone()),
                Hint::Title(_) | Hint::SessionTitle(_) => None,
            };
            let applied = tokio::task::spawn_blocking(move || apply(&root, &id, &hint)).await;
            let applied = match applied {
                Ok(Ok(applied)) => applied,
                Ok(Err(error)) => {
                    tracing::warn!(%agent_id, %error, "could not name the agent");
                    continue;
                }
                Err(_) => continue,
            };
            if applied.changed {
                let Some(chat) = chat.upgrade() else { return };
                chat.renamed().await;
            }
            if applied.naming.is_none() {
                return;
            }
            // One at a time: a second message seldom says it better.
            if let Some(message) = message
                && asking.as_ref().is_none_or(|task| task.is_finished())
                && let Some(chat) = chat.upgrade()
            {
                asking = ask_title(&chat, message);
            }
        }
    });
}

/// Ask a title session what the chat opening with `message` is about.
fn ask_title(chat: &Arc<ChatSession>, message: String) -> Option<tokio::task::JoinHandle<()>> {
    if chat.launch().kind == DriverKind::Claude
        || pu_core::naming::opening_words(&message).is_none()
    {
        return None;
    }
    let launch = chat.launch().clone();
    let chat = Arc::downgrade(chat);
    Some(tokio::spawn(async move {
        let Some(model) = opened(&chat).await else {
            return;
        };
        if let Some(title) = crate::title_session::ask(&launch, model, &message).await
            && let Some(chat) = chat.upgrade()
        {
            chat.hint_name(Hint::Title(title));
        }
    }))
}

/// The chat's model once its own session is open, or `None` if it does not
/// open. A signed-out agent may open a browser to sign in: the chat's own
/// session does that where the person can see why, a hidden one must not.
async fn opened(chat: &Weak<ChatSession>) -> Option<Option<String>> {
    tokio::time::timeout(OPENS_WITHIN, async {
        loop {
            let chat = chat.upgrade()?;
            if let Some(model) = chat.open_model().await {
                return Some(model);
            }
            if chat
                .snapshot()
                .await
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Failed)
            {
                return None;
            }
            drop(chat);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .ok()
    .flatten()
}

pub(crate) struct Applied {
    pub(crate) changed: bool,
    pub(crate) naming: Option<Naming>,
}

pub(crate) fn apply(
    root: &str,
    agent_id: &str,
    hint: &Hint,
) -> Result<Applied, pu_core::error::PuError> {
    let root = Path::new(root);
    // Read first: most messages change no name, and a write is an fsync.
    let mut manifest = pu_core::manifest::read_manifest(root)?;
    let Some(agent) = manifest.find_agent_mut(agent_id) else {
        // Spawning still, or gone. A spawn sends its prompt once recorded.
        return Ok(Applied {
            changed: false,
            naming: Some(Naming::Pending),
        });
    };
    if !hint.apply(agent) {
        return Ok(Applied {
            changed: false,
            naming: agent.naming,
        });
    }
    let mut applied = Applied {
        changed: false,
        naming: None,
    };
    // Decided again under the manifest's lock: a rename may have won.
    pu_core::manifest::update_manifest(root, |mut manifest| {
        if let Some(agent) = manifest.find_agent_mut(agent_id) {
            applied.changed = hint.apply(agent);
            applied.naming = agent.naming;
        }
        manifest
    })?;
    Ok(applied)
}

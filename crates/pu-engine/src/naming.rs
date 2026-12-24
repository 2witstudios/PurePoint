//! Names a chat nobody named: its first message's opening words, then its
//! session's title. It runs beside the chat, so a message never waits on it.

use std::path::Path;
use std::sync::Arc;

use pu_core::types::{AgentEntry, Naming};
use tokio::sync::mpsc;

use crate::chat::ChatSession;

/// Something a chat could be called.
#[derive(Debug)]
pub(crate) enum Hint {
    /// A message it accepted, as its sender wrote it.
    Message(String),
    /// Its session's title.
    Title(String),
}

impl Hint {
    fn apply(&self, agent: &mut AgentEntry) -> bool {
        match self {
            Self::Message(text) => agent.name_from_message(text),
            Self::Title(text) => agent.name_from_title(text),
        }
    }
}

/// Name `chat` from what it reports until its name is final. `title` is the
/// one its saved session has: a daemon that stopped before applying it left
/// the agent without.
pub(crate) fn watch(chat: &Arc<ChatSession>, title: Option<String>) {
    let (hints, mut hinted) = mpsc::unbounded_channel();
    if let Some(title) = title {
        let _ = hints.send(Hint::Title(title));
    }
    if chat.name_hints.set(hints).is_err() {
        return;
    }
    let project = chat.project_root.clone();
    let agent_id = chat.agent_id.clone();
    let chat = Arc::downgrade(chat);
    tokio::spawn(async move {
        while let Some(hint) = hinted.recv().await {
            let (root, id) = (project.clone(), agent_id.clone());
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
        }
    });
}

struct Applied {
    changed: bool,
    naming: Option<Naming>,
}

fn apply(root: &str, agent_id: &str, hint: &Hint) -> Result<Applied, pu_core::error::PuError> {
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

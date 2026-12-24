//! Agents nobody named used to get two random basketball names. Once, at the
//! first start after that ended, a chat still called one takes its saved
//! session's title, if it has one. Any other name is left alone, and so is
//! every name after that start: a person may choose one of these.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::types::Naming;

use super::Engine;
use crate::chat::StoredConversation;

const MARKER: &str = "point-guard-names-replaced";

const FIRSTS: &[&str] = &[
    "Magic", "John", "Steve", "Jason", "Stephen", "Chris", "Isiah", "Penny", "Rajon", "Damian",
    "Kyrie", "Allen", "Bob", "Walt", "Tiny", "Oscar", "Gary", "Russell", "Tony", "Derrick", "Tim",
    "Mark", "Kevin", "Chauncey", "Baron",
];
const LASTS: &[&str] = &[
    "Johnson",
    "Stockton",
    "Nash",
    "Kidd",
    "Curry",
    "Paul",
    "Thomas",
    "Hardaway",
    "Rondo",
    "Lillard",
    "Irving",
    "Iverson",
    "Cousy",
    "Frazier",
    "Archibald",
    "Robertson",
    "Payton",
    "Westbrook",
    "Parker",
    "Rose",
    "Price",
    "Billups",
    "Davis",
];

fn generated(name: &str) -> bool {
    name.split_once(' ')
        .is_some_and(|(first, last)| FIRSTS.contains(&first) && LASTS.contains(&last))
}

impl Engine {
    /// `pu_dir` is `~/.pu`: call this only from the daemon that owns it.
    pub fn start_point_guard_renaming(self: &Arc<Self>, pu_dir: &Path) {
        let marker = pu_dir.join(MARKER);
        let engine = Arc::clone(self);
        tokio::spawn(async move { engine.replace_point_guard_names(marker).await });
    }

    pub(super) async fn replace_point_guard_names(&self, marker: PathBuf) {
        if marker.exists() {
            return;
        }
        self.wait_for_registry_scan().await;
        self.restore_machine_home().await;
        let roots = self.agent_storage_roots();
        let renamed = tokio::task::spawn_blocking(move || {
            // First: a start that stops halfway must not make this run again.
            if let Err(error) = std::fs::write(&marker, "") {
                tracing::warn!(%error, "could not record that Point Guard names are replaced");
                return Vec::new();
            }
            roots
                .into_iter()
                .map(|root| {
                    let renamed = rename(&root);
                    (root, renamed)
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        for (root, agents) in renamed {
            let Ok(manifest) = self.read_manifest_async(&root).await else {
                continue;
            };
            for agent in agents {
                self.publish_name(&root, &agent, &manifest).await;
            }
        }
    }
}

/// The agents in `root` that took their title.
fn rename(root: &str) -> Vec<String> {
    let path = Path::new(root);
    let Ok(manifest) = pu_core::manifest::read_manifest(path) else {
        return Vec::new();
    };
    let titles: Vec<(String, String, String)> = manifest
        .all_agents()
        .into_iter()
        .filter(|agent| generated(&agent.name))
        .filter_map(|agent| {
            let saved = std::fs::read(Engine::chat_store(path, &agent.id)).ok()?;
            let title = StoredConversation::decode(&saved)
                .ok()?
                .snapshot
                .session
                .title?;
            // Some old titles describe the note sent beside a message.
            (!title.starts_with("PurePoint sender context"))
                .then(|| (agent.id.clone(), agent.name.clone(), title))
        })
        .collect();
    if titles.is_empty() {
        return Vec::new();
    }
    let mut renamed = Vec::new();
    let written = pu_core::manifest::update_manifest(path, |mut manifest| {
        for (id, name, title) in &titles {
            // Renamed meanwhile, it keeps that name, whatever it is.
            if let Some(agent) = manifest.find_agent_mut(id)
                && agent.name == *name
            {
                agent.naming = Some(Naming::Draft);
                if agent.name_from_title(title) {
                    renamed.push(id.clone());
                }
                agent.naming = None;
            }
        }
        manifest
    });
    if let Err(error) = written {
        tracing::warn!(root, %error, "could not replace Point Guard names");
        return Vec::new();
    }
    renamed
}

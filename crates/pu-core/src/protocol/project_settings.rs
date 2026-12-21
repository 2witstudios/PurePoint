//! Hub-side project settings (MESH-PROJ.6, D-H8, D-H13): one document per
//! mesh, kept by the hub and cached by every computer, which serves it to
//! its clients over `SubscribeMesh`. Outside a mesh, or in a mesh with no
//! hub, each computer keeps its own. Repository-tracked configuration
//! (`.pu/` in git: templates, agents, triggers, swarms) stays in the repository.
//!
//! Greenfield (owner, 2026-12-15): nothing migrates. A computer that starts
//! following a hub takes the hub's document as it is.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The most projects the document keeps settings for, and the longest order.
pub const MAX_PROJECTS: usize = 4096;
/// The longest project ID or location the document takes.
pub const MAX_VALUE_LEN: usize = 256;

/// The settings document. `version` grows with every change its `source`
/// makes; a computer caching the hub's takes a newer version from the same
/// source, or any version from a new source (the hub moved).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectSettings {
    pub version: u64,
    /// The member that keeps it: the hub, or this computer; none outside a
    /// mesh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub source: Option<String>,
    /// Project IDs in the order the sidebar shows them; a project not
    /// listed follows, by name.
    #[serde(default)]
    pub order: Vec<String>,
    /// Each project's settings, by project ID.
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectSettingsEntry>,
}

/// One project's hub-side settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProjectSettingsEntry {
    /// Where New worktree last placed one (D-H13): a mesh member ID, or a
    /// location only the client that chose it knows (an SSH computer).
    /// None is Local's default: no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last_location: Option<String>,
}

impl ProjectSettingsEntry {
    fn is_empty(&self) -> bool {
        self.last_location.is_none()
    }
}

/// One change a client asks for (`ProjectSettingsUpdate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectSettingsChange {
    /// The project's last location, or none to forget it.
    LastLocation {
        project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        location: Option<String>,
    },
    /// The whole project order.
    Order { order: Vec<String> },
}

fn check_value(what: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_VALUE_LEN || value.chars().any(char::is_control) {
        return Err(format!(
            "{what} must be 1 to {MAX_VALUE_LEN} bytes with no control characters"
        ));
    }
    Ok(())
}

impl ProjectSettingsChange {
    /// Whether the change is one the document takes.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::LastLocation {
                project_id,
                location,
            } => {
                check_value("a project ID", project_id)?;
                if let Some(location) = location {
                    check_value("a location", location)?;
                }
                Ok(())
            }
            Self::Order { order } => {
                if order.len() > MAX_PROJECTS {
                    return Err(format!("an order lists at most {MAX_PROJECTS} projects"));
                }
                let mut seen = std::collections::BTreeSet::new();
                for id in order {
                    check_value("a project ID", id)?;
                    if !seen.insert(id) {
                        return Err(format!("{id} is listed twice"));
                    }
                }
                Ok(())
            }
        }
    }
}

impl ProjectSettings {
    /// The document after `change`, made by `source`: the next version.
    /// Unchanged (and the same version) when the change changes nothing.
    pub fn applied(
        &self,
        change: &ProjectSettingsChange,
        source: Option<&str>,
    ) -> Result<Self, String> {
        change.check()?;
        let mut next = self.clone();
        match change {
            ProjectSettingsChange::LastLocation {
                project_id,
                location,
            } => {
                let entry = next.projects.entry(project_id.clone()).or_default();
                entry.last_location = location.clone();
                if entry.is_empty() {
                    next.projects.remove(project_id);
                }
                if next.projects.len() > MAX_PROJECTS {
                    return Err(format!(
                        "settings are kept for at most {MAX_PROJECTS} projects"
                    ));
                }
            }
            ProjectSettingsChange::Order { order } => next.order = order.clone(),
        }
        let source = source.map(str::to_owned);
        if next.order == self.order && next.projects == self.projects && next.source == source {
            return Ok(next);
        }
        next.source = source;
        next.version = self.version + 1;
        Ok(next)
    }

    /// The document as `me`'s own, when another source (or none) kept it
    /// last: a hub just named, or one that took over, serves what it holds
    /// under its own name so the computers that follow it take it (`takes`
    /// takes any version from a new source). None when it is `me`'s already.
    pub fn adopted(&self, me: &str) -> Option<Self> {
        if self.source.as_deref() == Some(me) {
            return None;
        }
        Some(Self {
            source: Some(me.to_owned()),
            ..self.clone()
        })
    }

    /// Whether a cache holding `self` takes `incoming` from the hub
    /// `hub`: it must be the hub's, and newer, unless the cache holds
    /// another source's (the hub moved, or this computer just joined).
    pub fn takes(&self, incoming: &ProjectSettings, hub: &str) -> bool {
        if incoming.source.as_deref() != Some(hub) {
            return false;
        }
        self.source.as_deref() != Some(hub) || incoming.version > self.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(project: &str, at: Option<&str>) -> ProjectSettingsChange {
        ProjectSettingsChange::LastLocation {
            project_id: project.into(),
            location: at.map(str::to_owned),
        }
    }

    #[test]
    fn given_a_change_should_bump_the_version_once_and_record_the_source() {
        let empty = ProjectSettings::default();
        let one = empty
            .applied(&location("p-a", Some("m-desk")), Some("m-hub"))
            .unwrap();
        assert_eq!(one.version, 1);
        assert_eq!(one.source.as_deref(), Some("m-hub"));
        assert_eq!(one.projects["p-a"].last_location.as_deref(), Some("m-desk"));
        // The same change again changes nothing.
        let same = one
            .applied(&location("p-a", Some("m-desk")), Some("m-hub"))
            .unwrap();
        assert_eq!(same, one);
        let ordered = one
            .applied(
                &ProjectSettingsChange::Order {
                    order: vec!["p-b".into(), "p-a".into()],
                },
                Some("m-hub"),
            )
            .unwrap();
        assert_eq!(ordered.version, 2);
        assert_eq!(ordered.order, ["p-b", "p-a"]);
    }

    #[test]
    fn given_a_new_hub_holding_another_sources_document_should_adopt_it_for_its_followers() {
        let old_hub = ProjectSettings::default()
            .applied(&location("p-a", Some("m-desk")), Some("m-old"))
            .unwrap();
        // The new hub cached the old hub's document; a follower holds it too.
        let adopted = old_hub.adopted("m-new").unwrap();
        assert_eq!(adopted.source.as_deref(), Some("m-new"));
        assert_eq!(
            (adopted.version, &adopted.projects, &adopted.order),
            (old_hub.version, &old_hub.projects, &old_hub.order)
        );
        // Without adopting, the follower refuses what the new hub serves; adopted, it takes it.
        assert!(!old_hub.takes(&old_hub, "m-new"));
        assert!(old_hub.takes(&adopted, "m-new"));
        // A document with no source yet (a hub named outside a mesh) is adopted too.
        assert!(ProjectSettings::default().adopted("m-new").is_some());
        // Already its own: nothing to adopt.
        assert_eq!(adopted.adopted("m-new"), None);
    }

    #[test]
    fn given_no_location_should_forget_the_project_entry() {
        let one = ProjectSettings::default()
            .applied(&location("p-a", Some("local")), None)
            .unwrap();
        let none = one.applied(&location("p-a", None), None).unwrap();
        assert!(none.projects.is_empty());
        assert_eq!(none.version, 2);
    }

    #[test]
    fn given_a_bad_change_should_refuse_it() {
        let doc = ProjectSettings::default();
        for bad in [
            location("", Some("m-a")),
            location("p-a", Some("")),
            location("p-a", Some("m\na")),
            location(&"p".repeat(MAX_VALUE_LEN + 1), None),
            ProjectSettingsChange::Order {
                order: vec!["p-a".into(), "p-a".into()],
            },
            ProjectSettingsChange::Order {
                order: (0..=MAX_PROJECTS).map(|i| format!("p-{i}")).collect(),
            },
        ] {
            assert!(doc.applied(&bad, None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn given_the_hubs_document_should_take_only_a_newer_one_or_one_from_a_new_hub() {
        let mine = ProjectSettings {
            version: 5,
            source: Some("m-hub".into()),
            ..Default::default()
        };
        let newer = ProjectSettings {
            version: 6,
            ..mine.clone()
        };
        let older = ProjectSettings {
            version: 4,
            ..mine.clone()
        };
        assert!(mine.takes(&newer, "m-hub"));
        assert!(!mine.takes(&older, "m-hub"));
        assert!(!mine.takes(&mine, "m-hub"));
        // Not the hub's: never.
        assert!(!mine.takes(&newer, "m-other"));
        // A cache of this computer's own (it just joined), or of an old hub:
        // the hub's replaces it whatever the version.
        let local = ProjectSettings {
            version: 40,
            source: Some("m-desk".into()),
            ..Default::default()
        };
        assert!(local.takes(&older, "m-hub"));
        assert!(ProjectSettings::default().takes(&older, "m-hub"));
    }

    #[test]
    fn given_the_wire_should_read_and_write_the_documents_shape() {
        let json = r#"{"version":3,"source":"m-hub","order":["p-b"],"projects":{"p-a":{"last_location":"m-desk"}}}"#;
        let doc: ProjectSettings = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&doc).unwrap(), json);
        let change: ProjectSettingsChange =
            serde_json::from_str(r#"{"kind":"last_location","project_id":"p-a"}"#).unwrap();
        assert_eq!(change, location("p-a", None));
    }
}

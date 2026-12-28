//! Trigger presets: saved lists of triggers, one YAML file each, in
//! `.pu/triggers/` (project) or `~/.pu/triggers/` (every project).

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::protocol::TriggerPreset;
use crate::types::{
    MessageDraft, TriggerAction, TriggerDraft, TriggerEvent, TriggerMessage, TriggerRepeat,
};
use crate::{commit_checks, duration, paths, trigger_migration};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    triggers: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    on: TriggerEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send: Option<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expect_exit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on_fail: Option<Message>,
    #[serde(default = "once")]
    repeat: TriggerRepeat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
}

fn once() -> TriggerRepeat {
    TriggerRepeat::Once
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    variables: HashMap<String, String>,
}

impl Message {
    fn into_draft(self) -> Result<MessageDraft, String> {
        match (self.text, self.prompt) {
            (Some(_), _) if !self.variables.is_empty() => {
                Err("variables fill in a saved prompt, not text".into())
            }
            (Some(text), prompt) => Ok(MessageDraft::Text { text, prompt }),
            (None, Some(prompt)) => Ok(MessageDraft::Prompt {
                prompt,
                variables: self.variables,
            }),
            (None, None) => Err("a message needs text or a prompt".into()),
        }
    }
}

impl From<MessageDraft> for Message {
    fn from(draft: MessageDraft) -> Self {
        match draft {
            MessageDraft::Text { text, prompt } => Self {
                text: Some(text),
                prompt,
                variables: HashMap::new(),
            },
            MessageDraft::Prompt { prompt, variables } => Self {
                text: None,
                prompt: Some(prompt),
                variables,
            },
        }
    }
}

impl Entry {
    fn into_draft(self) -> Result<TriggerDraft, String> {
        let action = match (self.send, self.run) {
            (Some(_), None)
                if self.expect_exit.is_some()
                    || self.timeout.is_some()
                    || self.on_fail.is_some() =>
            {
                return Err("expect_exit, timeout and on_fail go with run".into());
            }
            (Some(message), None) => TriggerAction::Send {
                message: message.into_draft()?,
            },
            (None, Some(command)) => TriggerAction::Run {
                command,
                expect_exit: self.expect_exit,
                timeout_secs: self
                    .timeout
                    .map(|timeout| duration::parse(&timeout).map(|limit| limit.as_secs()))
                    .transpose()?,
                on_fail: self.on_fail.map(Message::into_draft).transpose()?,
            },
            _ => return Err("needs exactly one of send or run".into()),
        };
        Ok(TriggerDraft {
            event: self.on,
            action,
            repeat: self.repeat,
            limit: self.limit,
        })
    }
}

impl From<TriggerDraft> for Entry {
    fn from(draft: TriggerDraft) -> Self {
        let mut entry = Self {
            on: draft.event,
            send: None,
            run: None,
            expect_exit: None,
            timeout: None,
            on_fail: None,
            repeat: draft.repeat,
            limit: draft.limit,
        };
        match draft.action {
            TriggerAction::Send { message } => entry.send = Some(message.into()),
            TriggerAction::Run {
                command,
                expect_exit,
                timeout_secs,
                on_fail,
            } => {
                entry.run = Some(command);
                entry.expect_exit = expect_exit;
                entry.timeout = timeout_secs.map(|secs| match secs {
                    secs if secs > 0 && secs % 60 == 0 => format!("{}m", secs / 60),
                    secs => format!("{secs}s"),
                });
                entry.on_fail = on_fail.map(Into::into);
            }
        }
        entry
    }
}

fn parse(content: &str) -> Result<PresetFile, String> {
    serde_yaml_ng::from_str(content).map_err(|error| match commit_checks::old_event(content) {
        Some(event) => commit_checks::moved(event),
        None => trigger_migration::why_left(content).unwrap_or_else(|| error.to_string()),
    })
}

fn drafts(entries: Vec<Entry>) -> Result<Vec<TriggerDraft>, String> {
    let drafts = entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            entry
                .into_draft()
                .map_err(|error| format!("trigger {}: {error}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    check(&drafts)?;
    Ok(drafts)
}

/// Whether the drafts could be added as they are, saved prompts aside: those
/// are looked up when the preset is added.
fn check(drafts: &[TriggerDraft]) -> Result<(), String> {
    if drafts.is_empty() {
        return Err("it has no triggers".into());
    }
    for (index, draft) in drafts.iter().enumerate() {
        let Ok(spec) = draft.clone().try_map(|message| {
            Ok::<_, Infallible>(match message {
                MessageDraft::Text { text, prompt } => TriggerMessage { text, prompt },
                MessageDraft::Prompt { prompt, .. } => TriggerMessage {
                    text: prompt.clone(),
                    prompt: Some(prompt),
                },
            })
        });
        spec.validate()
            .map_err(|error| format!("trigger {}: {error}", index + 1))?;
    }
    Ok(())
}

/// A file's preset, or the reason it is not one.
fn load(path: &Path, scope: &str) -> TriggerPreset {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut preset = TriggerPreset {
        name: stem,
        description: String::new(),
        scope: scope.to_owned(),
        triggers: Vec::new(),
        error: None,
    };
    let loaded = std::fs::read_to_string(path)
        .map_err(|error| error.to_string())
        .and_then(|content| parse(&content))
        .and_then(|file| {
            // Saving and deleting go by file name.
            if file.name != preset.name {
                return Err(format!(
                    "its name is '{}' but its file is '{}'",
                    file.name, preset.name
                ));
            }
            preset.description = file.description;
            drafts(file.triggers)
        });
    match loaded {
        Ok(triggers) => preset.triggers = triggers,
        Err(error) => preset.error = Some(error),
    }
    preset
}

fn scan(dir: &Path, scope: &str) -> Vec<TriggerPreset> {
    let mut presets: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yaml")
        })
        .map(|path| load(&path, scope))
        .collect();
    presets.sort_by(|a, b| a.name.cmp(&b.name));
    presets
}

/// Every preset a project's chats can use, invalid files included with the
/// reason. The project's own come first and hide a global one of that name.
pub fn list(project_root: &Path) -> Vec<TriggerPreset> {
    let mut presets = paths::of_project(project_root, paths::triggers_dir)
        .map(|dir| scan(&dir, "local"))
        .unwrap_or_default();
    let local: HashSet<String> = presets.iter().map(|preset| preset.name.clone()).collect();
    if let Ok(global) = paths::global_triggers_dir() {
        presets.extend(
            scan(&global, "global")
                .into_iter()
                .filter(|preset| !local.contains(&preset.name)),
        );
    }
    presets
}

pub fn find(project_root: &Path, name: &str) -> Option<TriggerPreset> {
    find_in(project_root, name, None)
}

/// As [`find`], or only the one kept in `scope`: `local` or `global`.
pub fn find_in(project_root: &Path, name: &str, scope: Option<&str>) -> Option<TriggerPreset> {
    let presets = match scope {
        Some("global") => scan(&paths::global_triggers_dir().ok()?, "global"),
        Some(_) => scan(
            &paths::of_project(project_root, paths::triggers_dir)?,
            "local",
        ),
        None => list(project_root),
    };
    presets.into_iter().find(|preset| preset.name == name)
}

/// Save a preset in `dir`, replacing one of the same name.
pub fn save(
    dir: &Path,
    name: &str,
    description: &str,
    triggers: Vec<TriggerDraft>,
) -> std::io::Result<()> {
    let invalid = |error: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, error);
    crate::validation::validate_name(name)?;
    check(&triggers).map_err(invalid)?;
    let yaml = serde_yaml_ng::to_string(&PresetFile {
        name: name.to_owned(),
        description: description.to_owned(),
        triggers: triggers.into_iter().map(Into::into).collect(),
    })
    .map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    crate::private_fs::write_file(&dir.join(format!("{name}.yaml")), yaml.as_bytes())
}

/// Delete a preset's file. False when there is none.
pub fn delete(dir: &Path, name: &str) -> std::io::Result<bool> {
    crate::validation::validate_name(name)?;
    let path = dir.join(format!("{name}.yaml"));
    if !path.is_file() {
        return Ok(false);
    }
    crate::fs_retry::remove_file(path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// The example in the triggers guide.
    const SHIP_IT: &str = r#"
name: ship-it
description: Tidy, prove, then look after the pull request
triggers:
  - on: turn_finished
    send: { text: "/simplify" }
    repeat: once
  - on: turn_finished
    run: "cargo test -p pu-engine"
    timeout: 15m
    on_fail: { prompt: fix, variables: { BUG: "the failing tests" } }
    repeat: until_passes
    limit: 5
  - on: checks_failed
    send: { text: "Fix the failing checks, then push." }
    repeat: every
"#;

    fn project(files: &[(&str, &str)]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        paths::set_home_override(Some(tmp.path().join("home")));
        let dir = paths::triggers_dir(tmp.path());
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            std::fs::write(dir.join(name), content).unwrap();
        }
        tmp
    }

    #[test]
    fn given_a_preset_file_should_read_its_triggers_and_save_them_unchanged() {
        let tmp = project(&[("ship-it.yaml", SHIP_IT)]);
        let preset = find(tmp.path(), "ship-it").unwrap();
        assert_eq!(preset.error, None);
        assert_eq!(preset.scope, "local");
        assert_eq!(preset.triggers.len(), 3);
        assert_eq!(
            preset.triggers[1],
            TriggerDraft {
                event: TriggerEvent::TurnFinished,
                action: TriggerAction::Run {
                    command: "cargo test -p pu-engine".into(),
                    expect_exit: None,
                    timeout_secs: Some(900),
                    on_fail: Some(MessageDraft::Prompt {
                        prompt: "fix".into(),
                        variables: HashMap::from([("BUG".into(), "the failing tests".into())]),
                    }),
                },
                repeat: TriggerRepeat::UntilPasses,
                limit: Some(5),
            }
        );

        let dir = paths::triggers_dir(tmp.path());
        save(&dir, "copy", &preset.description, preset.triggers.clone()).unwrap();
        let copy = find(tmp.path(), "copy").unwrap();
        assert_eq!(copy.triggers, preset.triggers);
        assert!(delete(&dir, "copy").unwrap());
        assert!(!delete(&dir, "copy").unwrap());
    }

    #[test]
    fn given_invalid_files_should_list_each_with_its_reason() {
        let one = |body: &str| format!("name: bad\ntriggers:\n  - {{ {body} }}\n");
        for (content, reason) in [
            ("name: [".into(), "invalid type"),
            ("name: bad\ntriggers: []\n".into(), "no triggers"),
            (one("on: turn_finished"), "exactly one of send or run"),
            (
                one("on: turn_finished, run: x, send: { text: y }"),
                "exactly one of send or run",
            ),
            (one("on: turn_finished, spawn: x"), "unknown field `spawn`"),
            (
                one("on: agent_idle, run: x"),
                "unknown variant `agent_idle`",
            ),
            (
                one("on: turn_finished, send: { txt: y }"),
                "unknown field `txt`",
            ),
            (
                one("on: turn_finished, send: { text: y }, timeout: 1m"),
                "go with run",
            ),
            (
                one("on: turn_finished, run: x, timeout: 10"),
                "trigger 1: `10` is not a time",
            ),
            (
                one("on: review, run: x, repeat: until_passes"),
                "trigger 1: until_passes needs",
            ),
            (
                "name: other\ntriggers: [{ on: review, run: x }]\n".into(),
                "its name is 'other'",
            ),
        ] {
            let tmp = project(&[("bad.yaml", &content)]);
            let presets = list(tmp.path());
            assert_eq!(presets.len(), 1, "{content}");
            assert_eq!(presets[0].name, "bad");
            let error = presets[0].error.as_deref().unwrap();
            assert!(error.contains(reason), "{content}: {error}");
        }
    }

    #[test]
    fn given_an_old_commit_trigger_should_say_where_commit_checks_live() {
        let tmp = project(&[]);
        let global = paths::global_triggers_dir().unwrap();
        std::fs::create_dir_all(&global).unwrap();
        for event in ["pre_commit", "pre_push"] {
            let content =
                format!("name: {event}\non: {event}\nsequence:\n  - gate: {{ run: x }}\n");
            let path = global.join(format!("{event}.yaml"));
            std::fs::write(&path, &content).unwrap();
            let switches = tmp.path().join("switches.json");
            crate::commit_checks::migrate_triggers(tmp.path(), &switches, &[]).unwrap();
            let left = crate::trigger_migration::migrate_global_files(&global)
                .unwrap()
                .left;

            let preset = find(tmp.path(), event).unwrap();
            assert_eq!(preset.scope, "global");
            assert_eq!(preset.triggers, []);
            let error = preset.error.unwrap();
            assert!(left.contains(&(path.display().to_string(), error.clone())));
            assert_eq!(
                error,
                format!(
                    "{event} is no longer a trigger: commit checks now live in each project's .pu/config.yaml"
                )
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }
        assert!(!paths::config_path(tmp.path()).exists());
    }

    #[test]
    fn given_a_project_preset_should_hide_the_global_one() {
        let tmp = project(&[("ship-it.yaml", SHIP_IT)]);
        let global = paths::global_triggers_dir().unwrap();
        let draft = find(tmp.path(), "ship-it").unwrap().triggers;
        save(&global, "ship-it", "global", draft.clone()).unwrap();
        save(&global, "mine", "", draft).unwrap();
        let scopes: Vec<_> = list(tmp.path())
            .into_iter()
            .map(|preset| (preset.name, preset.scope))
            .collect();
        assert_eq!(
            scopes,
            [
                ("ship-it".into(), "local".into()),
                ("mine".into(), "global".into())
            ]
        );
    }
}

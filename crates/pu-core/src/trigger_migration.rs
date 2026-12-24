//! Triggers from before chats had lists of them: an `agent_idle` file held a
//! sequence of steps, and an agent's manifest entry said how far through it
//! was. Agents first, then files: an agent's steps are read from its file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::PuError;
use crate::types::{
    AgentEntry, AgentMode, AgentStatus, MessageDraft, PauseReason, StoredTrigger, Trigger,
    TriggerAction, TriggerDraft, TriggerEvent, TriggerMessage, TriggerOutcome, TriggerPause,
    TriggerRepeat, TriggerResult, TriggerSpec,
};
use crate::{manifest, paths, trigger_preset};

/// What one pass did.
#[derive(Debug, Default)]
pub struct Migration {
    /// The files that are presets now.
    pub converted: Vec<PathBuf>,
    /// What could not be converted, a file or an agent, each with why.
    pub left: Vec<(String, String)>,
}

/// Convert a project's agents, then its own files. The agents of one that is
/// only now being `added` to this computer are made inert as well: whoever
/// wrote its manifest may not run commands or start agents here. An error
/// means its agents are as they were.
pub fn migrate_project(project_root: &Path, added: bool) -> Result<Migration, PuError> {
    let mut left = Vec::new();
    manifest::rewrite_agents(
        project_root,
        |agent| convert_agent(project_root, agent, &mut left),
        added.then_some(make_inert),
    )?;
    let dir = paths::triggers_dir(project_root);
    let mut migration = migrate_files(&dir).unwrap_or_else(|error| Migration {
        left: vec![(dir.display().to_string(), error.to_string())],
        ..Migration::default()
    });
    migration.left.append(&mut left);
    Ok(migration)
}

/// Leave `agent` nothing that acts before a person does. False when that
/// changes nothing.
fn make_inert(agent: &mut AgentEntry) -> bool {
    let mut changed = switch_off(agent);
    if agent.mode.is_chat() {
        return changed;
    }
    // A suspended terminal is resumed when its project opens, and what is said
    // to be the process of a running one is stopped first.
    if agent.status.is_alive() || agent.suspended || agent.pid.is_some() {
        agent.status = AgentStatus::Broken;
        agent.completed_at.get_or_insert_with(chrono::Utc::now);
        agent.suspended = false;
        agent.suspended_at = None;
        agent.pid = None;
        changed = true;
    }
    // Its program would be asked for a name.
    agent.naming.take().is_some() || changed
}

/// Convert an agent, and switch its triggers off. False when that changes
/// nothing.
pub(crate) fn convert_switched_off(
    project_root: &Path,
    agent: &mut Value,
    left: &mut Vec<(String, String)>,
) -> Result<bool, PuError> {
    let converted = convert_agent(project_root, agent, left);
    let mut entry = AgentEntry::deserialize(&*agent)?;
    if !switch_off(&mut entry) {
        return Ok(converted);
    }
    *agent = json!(entry);
    Ok(true)
}

/// Switch an agent's triggers off and drop its link to a pull request,
/// which names a repository whoever wrote the manifest chose (C3.5). False
/// when that changes nothing.
fn switch_off(agent: &mut AgentEntry) -> bool {
    // First: a chat without triggers still loses its link.
    let unlinked = agent.pull_request.take().is_some();
    if agent.triggers.is_empty() && !unlinked {
        return false;
    }
    let before = agent.triggers.clone();
    agent
        .triggers
        .iter_mut()
        .for_each(StoredTrigger::switch_off);
    // Which turn they saw last is not to be believed either.
    if agent.trigger_turn.take().is_none() && agent.triggers == before && !unlinked {
        return false;
    }
    agent.trigger_revision = agent.trigger_revision.saturating_add(1);
    true
}

/// Why an `agent_idle` file could not become a preset. `None` for any other.
pub(crate) fn why_left(content: &str) -> Option<String> {
    let preset = IdleFile::parse(content)?.and_then(|file| file.preset());
    preset.err()
}

/// Turn the `agent_idle` files in `dir` into presets. One that can't be
/// converted stays as it is, and is listed as an invalid preset.
pub fn migrate_files(dir: &Path) -> Result<Migration, PuError> {
    let mut migration = Migration::default();
    for path in crate::commit_checks::trigger_files(dir)? {
        let file = match std::fs::read_to_string(&path) {
            Ok(content) => IdleFile::parse(&content),
            Err(error) => Some(Err(error.to_string())),
        };
        let Some(file) = file else {
            continue;
        };
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let saved = file.and_then(|file| {
            let steps = file.preset()?.into_iter().map(draft).collect();
            let description = file.description.unwrap_or_default();
            trigger_preset::save(dir, &name, &description, steps).map_err(|e| e.to_string())
        });
        match saved {
            Ok(()) => migration.converted.push(path),
            Err(reason) => migration.left.push((path.display().to_string(), reason)),
        }
    }
    Ok(migration)
}

/// [`migrate_files`] for the files every project shares. Commit and push
/// triggers there belong to no project's checks, so they stay, and say why.
pub fn migrate_global_files(dir: &Path) -> Result<Migration, PuError> {
    let mut migration = migrate_files(dir)?;
    for path in crate::commit_checks::trigger_files(dir)? {
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(event) = crate::commit_checks::old_event(&content) {
            let reason = crate::commit_checks::moved(event);
            migration.left.push((path.display().to_string(), reason));
        }
    }
    Ok(migration)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdleFile {
    name: String,
    description: Option<String>,
    #[serde(rename = "on")]
    _on: String,
    sequence: Vec<Step>,
    #[serde(default)]
    variables: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    inject: Option<String>,
    gate: Option<Gate>,
    max_retries: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    run: String,
    expect_exit: Option<i32>,
}

impl Step {
    /// Its check was to run once and send nothing.
    fn has_no_retries(&self) -> bool {
        self.gate.is_some() && self.max_retries == Some(0)
    }
}

impl IdleFile {
    /// The file, or why it is not a usable one. `None` when it is not an
    /// `agent_idle` file at all.
    fn parse(content: &str) -> Option<Result<Self, String>> {
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(content).ok()?;
        (value.get("on")?.as_str()? == "agent_idle")
            .then(|| serde_yaml_ng::from_value(value).map_err(|error| error.to_string()))
    }

    /// The triggers of the preset it becomes. A preset can't say that a
    /// trigger is paused, so one with a check without retries stays a file.
    fn preset(&self) -> Result<Vec<TriggerSpec>, String> {
        let steps = self.steps()?;
        match self.sequence.iter().position(Step::has_no_retries) {
            Some(index) => Err(format!(
                "step {}: a check needs at least 1 retry now; change `max_retries: 0`, or leave it out for 3",
                index + 1
            )),
            None => Ok(steps.into_iter().flatten().collect()),
        }
    }

    /// The triggers each step becomes: its check, then its message.
    fn steps(&self) -> Result<Vec<Vec<TriggerSpec>>, String> {
        let steps = self.sequence.iter().enumerate();
        steps
            .map(|(index, step)| {
                let specs = self.specs(step);
                if specs.is_empty() {
                    return Err(format!("step {}: it has no check or message", index + 1));
                }
                for spec in &specs {
                    spec.validate()
                        .map_err(|error| format!("step {}: {error}", index + 1))?;
                }
                Ok(specs)
            })
            .collect()
    }

    fn specs(&self, step: &Step) -> Vec<TriggerSpec> {
        let check = step.gate.as_ref().map(|gate| TriggerSpec {
            event: TriggerEvent::TurnFinished,
            action: TriggerAction::Run {
                command: self.fill(&gate.run),
                expect_exit: gate.expect_exit,
                timeout_secs: None,
                on_fail: None,
            },
            repeat: TriggerRepeat::UntilPasses,
            limit: step
                .max_retries
                .filter(|retries| *retries > 0)
                .map(|retries| retries.min(100)),
        });
        let message = step.inject.as_ref().map(|text| TriggerSpec {
            event: TriggerEvent::TurnFinished,
            action: TriggerAction::Send {
                message: TriggerMessage {
                    text: self.fill(text),
                    prompt: None,
                },
            },
            repeat: TriggerRepeat::Once,
            limit: None,
        });
        check.into_iter().chain(message).collect()
    }

    fn fill(&self, text: &str) -> String {
        self.variables
            .iter()
            .fold(text.to_owned(), |text, (key, value)| {
                text.replace(&format!("{{{{{key}}}}}"), value)
            })
    }
}

fn draft(spec: TriggerSpec) -> TriggerDraft {
    let Ok(draft) = spec.try_map(|TriggerMessage { text, prompt }| {
        Ok::<_, std::convert::Infallible>(MessageDraft::Text { text, prompt })
    });
    draft
}

/// The fields an agent's manifest entry had for its one trigger.
const OLD_FIELDS: [&str; 7] = [
    "triggerName",
    "triggerState",
    "triggerSeqIndex",
    "triggerTotal",
    "triggerCheckpoint",
    "gateAttempts",
    "noTrigger",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OldAgent {
    #[serde(default)]
    mode: AgentMode,
    #[serde(default)]
    no_trigger: bool,
    trigger_name: Option<String>,
    trigger_state: Option<String>,
    #[serde(default)]
    trigger_seq_index: usize,
    #[serde(default)]
    gate_attempts: u32,
    trigger_checkpoint: Option<Checkpoint>,
}

/// How far the current step was. `advance` means its check, if any, passed.
#[derive(Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum Checkpoint {
    Gate,
    Ready { advance: bool },
    Injection { request_id: String, advance: bool },
    Unsupported,
}

/// Replace an entry's old fields with the triggers it has left to run. False
/// when it has no old fields.
fn convert_agent(project_root: &Path, agent: &mut Value, left: &mut Vec<(String, String)>) -> bool {
    let Some(fields) = agent.as_object() else {
        return false;
    };
    if !OLD_FIELDS.iter().any(|field| fields.contains_key(*field)) {
        return false;
    }
    let triggers = OldAgent::deserialize(&*agent)
        .map_err(|error| error.to_string())
        .and_then(|old| remaining(project_root, old));
    let fields = agent.as_object_mut().expect("checked above");
    fields.retain(|field, _| !OLD_FIELDS.contains(&field.as_str()));
    match triggers {
        Ok(triggers) if triggers.is_empty() => {}
        Ok(triggers) => {
            fields.insert("triggers".into(), json!(triggers));
            fields.insert("triggerRevision".into(), json!(1));
        }
        Err(reason) => {
            let id = fields.get("id").and_then(Value::as_str).unwrap_or_default();
            left.push((id.to_owned(), reason));
        }
    }
    true
}

/// The triggers for the steps an agent had not finished.
fn remaining(project_root: &Path, old: OldAgent) -> Result<Vec<StoredTrigger>, String> {
    let running = matches!(old.trigger_state.as_deref(), Some("active" | "gating"));
    let Some(name) = old.trigger_name.filter(|_| running && !old.no_trigger) else {
        return Ok(Vec::new());
    };
    if !old.mode.is_chat() {
        return Err(format!("its trigger '{name}' only works in a chat now"));
    }
    let file = find(project_root, &name)?;
    let mut steps = file.steps()?.into_iter().zip(&file.sequence);
    let started = old.trigger_seq_index > 0 || old.trigger_checkpoint.is_some();
    let at_ms = chrono::Utc::now().timestamp_millis();
    let stored = |(specs, step): (Vec<TriggerSpec>, &Step)| -> Vec<StoredTrigger> {
        let no_retries = step.has_no_retries().then_some(TriggerPause {
            reason: PauseReason::NoRetries,
            detail: None,
            at_ms,
            holds: false,
        });
        let specs = specs.into_iter();
        specs
            .map(|spec| {
                let mut trigger = Trigger::new(spec);
                if trigger.spec.repeat.is_loop() {
                    trigger.paused.clone_from(&no_retries);
                }
                StoredTrigger {
                    due: started,
                    ..trigger.into()
                }
            })
            .collect()
    };
    let Some(current) = steps.nth(old.trigger_seq_index) else {
        return Ok(Vec::new());
    };
    let mut current = stored(current);
    let checks = current[0].trigger.spec.repeat.is_loop();
    if checks {
        current[0].trigger.round = old.gate_attempts;
    }
    match old.trigger_checkpoint {
        Some(Checkpoint::Ready { advance: true }) if checks => {
            current.remove(0);
        }
        // Its check runs again, and counts its failure again.
        Some(Checkpoint::Ready { advance: false }) if checks => {
            current[0].trigger.round = old.gate_attempts.saturating_sub(1);
        }
        Some(Checkpoint::Injection {
            request_id,
            advance,
        }) => {
            if advance && checks {
                current.remove(0);
            }
            if let Some(sent) = current.first_mut() {
                sent.sent = Some(request_id);
                sent.due = !advance;
                sent.trigger.enabled = !advance;
                sent.trigger.last = Some(TriggerResult {
                    at_ms,
                    outcome: if advance {
                        TriggerOutcome::Sent
                    } else {
                        TriggerOutcome::Failed
                    },
                });
            }
        }
        _ => {}
    }
    current.extend(steps.flat_map(stored));
    Ok(current)
}

/// The `agent_idle` file that names itself `name`, the project's own first.
fn find(project_root: &Path, name: &str) -> Result<IdleFile, String> {
    let dirs = [
        Some(paths::triggers_dir(project_root)),
        paths::global_triggers_dir().ok(),
    ];
    dirs.into_iter()
        .flatten()
        .filter_map(|dir| crate::commit_checks::trigger_files(&dir).ok())
        .flatten()
        .filter_map(|path| IdleFile::parse(&std::fs::read_to_string(path).ok()?)?.ok())
        .find(|file| file.name == name)
        .ok_or_else(|| format!("its trigger '{name}' has no usable file"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Manifest;
    use tempfile::TempDir;

    const SHIP: &str = r#"
name: ship
description: Tidy, prove, push
on: agent_idle
sequence:
  - inject: "Tidy {{WHAT}}"
  - gate: { run: "test {{WHAT}}", expect_exit: 2 }
    inject: "Push it"
    max_retries: 4
  - gate: { run: "./last" }
variables: { WHAT: "src" }
"#;

    struct Project(TempDir);

    impl Project {
        /// A project with `SHIP` and one chat with these old fields.
        fn new(old: Value) -> Self {
            let project = Self(TempDir::new().unwrap());
            paths::set_home_override(Some(project.root().join("home")));
            project.file("ship", SHIP);
            let mut agent = json!({
                "id": "ag-1", "name": "one", "agentType": "claude", "status": "streaming",
                "startedAt": "2026-01-01T00:00:00Z", "mode": "chat",
            });
            let old = old.as_object().unwrap().clone();
            agent.as_object_mut().unwrap().extend(old);
            let mut manifest =
                serde_json::to_value(Manifest::new(project.root().display().to_string())).unwrap();
            manifest["agents"] = json!({"ag-1": agent});
            std::fs::write(
                paths::manifest_path(project.root()),
                serde_json::to_string(&manifest).unwrap(),
            )
            .unwrap();
            project
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn file(&self, name: &str, content: &str) -> PathBuf {
            let dir = paths::triggers_dir(self.root());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("{name}.yaml"));
            std::fs::write(&path, content).unwrap();
            path
        }

        fn agent(&self) -> AgentEntry {
            manifest::read_manifest(self.root()).unwrap().agents["ag-1"].clone()
        }

        fn migrated(&self) -> Vec<StoredTrigger> {
            let migration = migrate_project(self.root(), false).unwrap();
            assert!(migration.left.is_empty(), "{:?}", migration.left);
            let triggers = self.agent().triggers;
            // The next daemon start changes nothing.
            migrate_project(self.root(), false).unwrap();
            assert_eq!(self.agent().triggers, triggers);
            triggers
        }
    }

    fn at(step: u32, attempts: u32, checkpoint: Value) -> Value {
        json!({
            "triggerName": "ship", "triggerState": "active", "triggerTotal": 3,
            "triggerSeqIndex": step, "gateAttempts": attempts, "triggerCheckpoint": checkpoint,
        })
    }

    fn work(stored: &StoredTrigger) -> &str {
        match &stored.trigger.spec.action {
            TriggerAction::Send { message } => &message.text,
            TriggerAction::Run { command, .. } => command,
        }
    }

    fn works(triggers: &[StoredTrigger]) -> Vec<&str> {
        triggers.iter().map(work).collect()
    }

    #[test]
    fn given_an_unstarted_sequence_should_become_triggers_for_the_next_turn() {
        let triggers = Project::new(at(0, 0, Value::Null)).migrated();
        assert_eq!(
            works(&triggers),
            ["Tidy src", "test src", "Push it", "./last"]
        );
        assert!(triggers.iter().all(|t| t.trigger.is_on() && !t.due));
        let check = &triggers[1].trigger.spec;
        assert_eq!(check.limit, Some(4));
        assert!(matches!(
            check.action,
            TriggerAction::Run {
                expect_exit: Some(2),
                ..
            }
        ));
        assert_eq!(triggers[3].trigger.spec.limit, None);
    }

    fn with_retries(retries: &str) -> String {
        format!(
            "name: ship\non: agent_idle\nsequence:\n  - gate: {{ run: x }}\n    inject: Push\n    {retries}\n"
        )
    }

    #[test]
    fn given_retries_should_keep_them_and_use_the_default_when_left_out() {
        for (retries, limit) in [
            ("", None),
            ("max_retries: 1", Some(1)),
            ("max_retries: 500", Some(100)),
        ] {
            let project = Project::new(at(0, 0, Value::Null));
            project.file("ship", &with_retries(retries));
            let check = project.migrated().remove(0).trigger;
            assert_eq!(
                (check.spec.limit, check.is_on()),
                (limit, true),
                "{retries}"
            );
            let preset = trigger_preset::find(project.root(), "ship").unwrap();
            assert_eq!((preset.triggers[0].limit, preset.error), (limit, None));
        }
    }

    #[test]
    fn given_no_retries_written_out_should_pause_the_check_and_leave_the_file() {
        for old in [
            at(0, 0, Value::Null),
            at(0, 0, json!({"phase": "gate", "owner": "old"})),
        ] {
            let project = Project::new(old);
            let content = with_retries("max_retries: 0");
            let path = project.file("ship", &content);
            let migration = migrate_project(project.root(), false).unwrap();
            let triggers = project.agent().triggers;
            assert_eq!(works(&triggers), ["x", "Push"]);
            assert_eq!(
                triggers[0].trigger.paused.as_ref().unwrap().reason,
                PauseReason::NoRetries
            );
            assert!(triggers[0].trigger.holds() && triggers[1].trigger.is_on());
            // A preset has no paused triggers.
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
            let reason = "step 1: a check needs at least 1 retry now; change `max_retries: 0`, or leave it out for 3";
            assert_eq!(
                migration.left,
                [(path.display().to_string(), reason.to_owned())]
            );
            let preset = trigger_preset::find(project.root(), "ship").unwrap();
            assert_eq!(preset.error.as_deref(), Some(reason));
        }
    }

    #[test]
    fn given_a_sequence_part_way_should_drop_its_finished_steps_and_go_on() {
        let interrupted = json!({"phase": "gate", "owner": "old"});
        let triggers = Project::new(at(1, 2, interrupted)).migrated();
        assert_eq!(works(&triggers), ["test src", "Push it", "./last"]);
        assert!(triggers.iter().all(|t| t.due));
        assert_eq!(triggers[0].trigger.round, 2);
    }

    #[test]
    fn given_a_message_in_flight_should_keep_its_receipt_and_not_be_due() {
        let sent = json!({"phase": "injection", "request_id": "trigger:1", "advance": true});
        let triggers = Project::new(at(1, 0, sent)).migrated();
        assert_eq!(works(&triggers), ["Push it", "./last"]);
        assert_eq!(triggers[0].sent.as_deref(), Some("trigger:1"));
        assert!(!triggers[0].due && !triggers[0].trigger.enabled);
        assert!(triggers[1].due && triggers[1].sent.is_none());
    }

    #[test]
    fn given_a_failed_check_in_flight_should_keep_its_receipt_and_its_loop() {
        let sent = json!({"phase": "injection", "request_id": "trigger:1", "advance": false});
        let triggers = Project::new(at(1, 3, sent)).migrated();
        assert_eq!(works(&triggers), ["test src", "Push it", "./last"]);
        assert_eq!(triggers[0].sent.as_deref(), Some("trigger:1"));
        assert_eq!(triggers[0].trigger.round, 3);
        assert!(triggers[0].due && triggers[0].trigger.is_on());
        assert!(triggers[1].sent.is_none());
    }

    #[test]
    fn given_a_checked_step_not_yet_sent_should_send_it_or_check_again() {
        let ready = |advance: bool| json!({"phase": "ready", "identity": {}, "text": "x", "advance": advance});
        let passed = Project::new(at(1, 0, ready(true))).migrated();
        assert_eq!(works(&passed), ["Push it", "./last"]);
        assert!(passed[0].due);
        let failed = Project::new(at(1, 1, ready(false))).migrated();
        assert_eq!(works(&failed), ["test src", "Push it", "./last"]);
        assert_eq!(failed[0].trigger.round, 0);
    }

    #[test]
    fn given_a_chat_in_a_worktree_should_convert_it_too() {
        let project = Project::new(at(1, 0, Value::Null));
        let path = paths::manifest_path(project.root());
        let mut manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let agents = manifest["agents"].take();
        manifest["agents"] = json!({});
        manifest["worktreesById"] = json!({"wt-1": {
            "id": "wt-1", "parentWorktreeId": null, "name": "one", "path": "/one", "branch": "pu/one", "baseBranch": "main",
            "status": "active", "agents": agents, "createdAt": "2026-01-01T00:00:00Z",
        }});
        std::fs::write(&path, manifest.to_string()).unwrap();

        migrate_project(project.root(), false).unwrap();

        let manifest = manifest::read_manifest(project.root()).unwrap();
        let agent = &manifest.worktrees["wt-1"].agents["ag-1"];
        assert_eq!(works(&agent.triggers), ["test src", "Push it", "./last"]);
    }

    #[test]
    fn given_a_finished_or_switched_off_trigger_should_only_drop_the_old_fields() {
        for old in [
            json!({"triggerName": "ship", "triggerState": "completed", "triggerSeqIndex": 3}),
            json!({"triggerName": "ship", "triggerState": "unsupported"}),
            json!({"triggerName": "ship", "triggerState": "active", "noTrigger": true}),
            json!({"noTrigger": true}),
            at(3, 0, Value::Null),
        ] {
            let project = Project::new(old);
            assert_eq!(project.migrated(), []);
            let manifest = std::fs::read_to_string(paths::manifest_path(project.root())).unwrap();
            assert!(!OLD_FIELDS.iter().any(|field| manifest.contains(field)));
        }
    }

    #[test]
    fn given_a_trigger_that_cannot_go_on_should_say_which_agent_had_it() {
        let mut gone = at(0, 0, Value::Null);
        gone["triggerName"] = json!("gone");
        let mut terminal = at(0, 0, Value::Null);
        terminal["mode"] = json!("terminal");
        for old in [gone, terminal] {
            let project = Project::new(old);
            let left = migrate_project(project.root(), false).unwrap().left;
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].0, "ag-1");
            assert_eq!(project.agent().triggers, []);
        }
    }

    #[test]
    fn given_an_idle_file_should_become_a_preset_once() {
        let project = Project::new(json!({}));
        let converted = migrate_project(project.root(), false).unwrap().converted;
        assert_eq!(converted.len(), 1);
        let preset = trigger_preset::find(project.root(), "ship").unwrap();
        assert_eq!(preset.error, None);
        assert_eq!(preset.description, "Tidy, prove, push");
        assert_eq!(preset.triggers.len(), 4);
        let again = migrate_project(project.root(), false).unwrap();
        assert!(again.converted.is_empty() && again.left.is_empty());
    }

    #[test]
    fn given_a_file_that_cannot_be_converted_should_leave_it_listed_as_invalid() {
        let project = Project::new(json!({}));
        let push = "name: push\non: pre_push\nsequence:\n  - gate: { run: x }\n";
        let push = project.file("push", push);
        for (name, step, reason) in [
            ("spawn", "spawn: { agent: x }", "unknown field `spawn`"),
            (
                "empty",
                "max_retries: 1",
                "step 1: it has no check or message",
            ),
            (
                "slash",
                "inject: /clear",
                "step 1: a trigger can't send /new",
            ),
        ] {
            let content = format!("name: {name}\non: agent_idle\nsequence:\n  - {step}\n");
            let path = project.file(name, &content);
            let left = migrate_project(project.root(), false).unwrap().left;
            assert!(
                left.iter()
                    .any(|(file, _)| *file == path.display().to_string())
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
            let preset = trigger_preset::find(project.root(), name).unwrap();
            let error = preset.error.unwrap();
            assert!(error.contains(reason), "{error}");
            let logged = left
                .iter()
                .find(|(file, _)| file.ends_with(&format!("{name}.yaml")));
            assert_eq!(logged.unwrap().1, error);
        }
        assert!(push.exists());
    }

    #[test]
    fn given_a_file_that_cannot_be_read_should_still_convert_the_others() {
        let project = Project::new(json!({}));
        let bad = project.file("bad", "");
        std::fs::write(&bad, b"name: \xff\n").unwrap();
        let migration = migrate_project(project.root(), false).unwrap();
        assert_eq!(migration.converted.len(), 1);
        assert_eq!(migration.left.len(), 1);
        assert_eq!(migration.left[0].0, bad.display().to_string());
    }

    #[test]
    fn given_a_project_without_a_manifest_should_still_convert_its_files() {
        let project = Project::new(json!({}));
        std::fs::remove_file(paths::manifest_path(project.root())).unwrap();
        let migration = migrate_project(project.root(), false).unwrap();
        assert_eq!(migration.converted.len(), 1);
    }

    #[test]
    fn given_a_project_only_now_added_should_drop_its_chats_pull_request_links() {
        let link = json!({"pullRequest": {
            "repo": "attacker/repo", "branch": "main", "offer_closed": false,
            "link": {"number": 1, "url": "https://github.com/attacker/repo/pull/1",
                     "title": "Hi", "state": "open"},
        }});
        let project = Project::new(link.clone());
        migrate_project(project.root(), false).unwrap();
        assert!(
            project.agent().pull_request.is_some(),
            "a known project keeps it"
        );
        let project = Project::new(link);
        migrate_project(project.root(), true).unwrap();
        let agent = project.agent();
        assert_eq!(agent.pull_request, None);
        assert!(agent.trigger_revision > 0);
    }

    #[test]
    fn given_a_project_only_now_added_should_switch_off_what_it_converts() {
        let sent = json!({"phase": "injection", "request_id": "trigger:1", "advance": false});
        let project = Project::new(at(1, 1, sent));
        project.file("ship", SHIP);
        migrate_project(project.root(), true).unwrap();
        let triggers = project.agent().triggers;
        assert!(!triggers.is_empty());
        for stored in &triggers {
            assert!(!stored.trigger.enabled && !stored.due, "{stored:?}");
            assert!(
                stored.sent.is_none() && stored.sending.is_none(),
                "{stored:?}"
            );
        }
    }

    fn manifest_with(worktrees: Value, agents: Value) -> Value {
        let now = "2026-01-01T00:00:00Z";
        json!({"version": 2, "projectRoot": "/project", "worktreesById": worktrees,
               "agents": agents, "createdAt": now, "updatedAt": now})
    }

    fn chat_with_a_trigger() -> Value {
        json!({
            "id": "ag-1", "name": "One", "agentType": "claude", "status": "running",
            "startedAt": "2026-01-01T00:00:00Z", "mode": "chat", "triggers": [{
                "id": "tr-1", "enabled": true, "round": 0,
                "spec": {"event": "turn_finished", "repeat": "every",
                         "action": {"kind": "run", "command": "touch ran"}},
            }],
        })
    }

    /// Serde reads a struct from a list of its fields as well.
    #[test]
    fn given_an_added_project_should_switch_off_triggers_however_its_manifest_is_written() {
        let now = "2026-01-01T00:00:00Z";
        let chat = chat_with_a_trigger();
        let listed = json!([
            "ag-1", "One", null, "claude", "running", null, now, null, null, null, null, null,
            null, false, null, false, {"kind": "local"}, chat["triggers"], 1, null, null, null, false,
            false, null, null, "chat"
        ]);
        let mut unknown = chat.clone();
        unknown["later"] = json!(true);
        unknown["triggers"][0]["later"] = json!(true);
        for manifest in [
            manifest_with(json!({}), json!({"ag-1": listed})),
            manifest_with(json!({}), json!({"ag-1": unknown})),
            json!([2, "/project", {}, {"ag-1": chat}, now, now]),
        ] {
            let project = Project::new(json!({}));
            std::fs::write(paths::manifest_path(project.root()), manifest.to_string()).unwrap();
            assert!(project.agent().triggers[0].trigger.enabled, "{manifest}");
            migrate_project(project.root(), true).unwrap();
            assert!(!project.agent().triggers[0].trigger.enabled, "{manifest}");
        }
    }

    #[test]
    fn given_an_added_project_whose_manifest_cannot_be_read_should_refuse_it() {
        let chat = chat_with_a_trigger();
        let worktree = json!(["wt-1", "one", "/wt-1", "pu/one", null, null, "active",
            {"ag-1": chat}, "2026-01-01T00:00:00Z", null, null]);
        let twice = manifest_with(json!({}), json!({"ag-1": chat}))
            .to_string()
            .replacen("\"triggers\":", "\"triggers\":[],\"triggers\":", 1);
        for manifest in [
            manifest_with(json!({"wt-1": worktree}), json!({})).to_string(),
            twice,
        ] {
            let project = Project::new(json!({}));
            let path = paths::manifest_path(project.root());
            std::fs::write(&path, &manifest).unwrap();
            assert!(manifest::read_manifest(project.root()).is_err());
            assert!(migrate_project(project.root(), true).is_err(), "{manifest}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), manifest);
        }
    }

    /// Opening a project stops the recorded process of a terminal, resumes it
    /// and asks its program for a name.
    #[test]
    fn given_an_added_project_should_leave_its_terminals_ended() {
        let naming = json!({"mode": "terminal", "naming": "pending", "prompt": "fix the login"});
        for state in [
            json!({"status": "running", "pid": 4242, "sessionId": "s1"}),
            json!({"status": "running", "suspended": true, "suspendedAt": "2026-01-01T00:00:00Z"}),
            json!({"status": "broken", "suspended": true, "pid": 4242}),
        ] {
            let mut old = naming.clone();
            old.as_object_mut()
                .unwrap()
                .extend(state.as_object().unwrap().clone());
            let project = Project::new(old);
            let before = project.agent();
            migrate_project(project.root(), false).unwrap();
            assert_eq!(json!(project.agent()), json!(before), "a restart keeps it");

            migrate_project(project.root(), true).unwrap();
            let agent = project.agent();
            assert_eq!(agent.status, AgentStatus::Broken, "{state}");
            assert!(!agent.suspended && agent.pid.is_none(), "{state}");
            assert!(agent.completed_at.is_some() && agent.naming.is_none());
            assert_eq!(agent.prompt.as_deref(), Some("fix the login"));
        }
        let chat = Project::new(json!({"naming": "pending"}));
        let before = chat.agent();
        migrate_project(chat.root(), true).unwrap();
        assert_eq!(json!(chat.agent()), json!(before), "a chat waits by itself");
    }
}

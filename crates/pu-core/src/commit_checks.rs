//! Commit checks: the commands a project's `.pu/config.yaml` says must pass
//! before Git commits or pushes, and which of them this machine has on.
//!
//! The list travels with the project. The switches don't: they are kept by
//! project, phase and exact command, so a command that arrives or changes
//! with a pull never runs until a person turns it on here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;

use crate::canon::canonicalize;
use crate::error::PuError;
use crate::types::{CommitCheck, CommitCheckPhase};
use crate::{config, duration, paths};

mod migration;
pub use migration::{Migration, migrate_triggers};
pub(crate) use migration::{moved, old_event, trigger_files};

/// How long a check may take when it sets no `timeout`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const SECTION: &str = "commitChecks";
const PHASES: [CommitCheckPhase; 2] =
    [CommitCheckPhase::BeforeCommit, CommitCheckPhase::BeforePush];

/// The phase's list in `config.yaml`.
fn list_name(phase: CommitCheckPhase) -> &'static str {
    match phase {
        CommitCheckPhase::BeforeCommit => "beforeCommit",
        CommitCheckPhase::BeforePush => "beforePush",
    }
}

/// The project's checks in order, as this machine has them switched.
/// `switches` is the machine's switch file.
pub fn list(project_root: &Path, switches: &Path) -> Result<Vec<CommitCheck>, PuError> {
    let on = read_switches(switches)?
        .remove(&project_key(project_root)?)
        .unwrap_or_default();
    let mut checks = Vec::new();
    for entry in read(project_root) {
        match entry {
            Entry::Check(mut check) => {
                check.enabled = on.contains(&Switch::of(&check));
                checks.push(check);
            }
            // Which of its commands are still there is unknown, so those that
            // are on refuse until the list can be read.
            Entry::Unreadable(phase, error) => {
                let mut commands: Vec<_> = on
                    .iter()
                    .filter(|switch| switch.phase == phase)
                    .map(|switch| (switch.command.clone(), true))
                    .collect();
                if commands.is_empty() {
                    commands.push((String::new(), false));
                }
                checks.extend(commands.into_iter().map(|(command, enabled)| CommitCheck {
                    enabled,
                    ..invalid(phase, command, error.clone())
                }));
            }
        }
    }
    Ok(checks)
}

/// Whether this machine has moved the project's old Git triggers, or switched
/// one of its checks. Until then its hooks may still be the old ones at work.
pub fn is_migrated(project_root: &Path, switches: &Path) -> Result<bool, PuError> {
    Ok(read_switches(switches)?.contains_key(&project_key(project_root)?))
}

/// Turn one check on or off on this machine. Only a check that can run turns
/// on; anything turns off.
pub fn set(
    project_root: &Path,
    switches: &Path,
    phase: CommitCheckPhase,
    command: &str,
    enabled: bool,
) -> Result<(), PuError> {
    if enabled {
        let check = read(project_root)
            .into_iter()
            .find_map(|entry| match entry {
                Entry::Check(check) if check.phase == phase && check.command == command => {
                    Some(check)
                }
                Entry::Unreadable(broken, error) if broken == phase => {
                    Some(invalid(phase, command.into(), error))
                }
                _ => None,
            })
            .ok_or_else(|| {
                PuError::InvalidArgument(format!(
                    "`{command}` is not in {} in .pu/config.yaml",
                    list_name(phase)
                ))
            })?;
        if let Some(error) = check.error {
            return Err(PuError::InvalidArgument(error));
        }
    }
    let switch = Switch {
        phase,
        command: command.into(),
    };
    change_switches(project_root, switches, |all, project| {
        let project = all.entry(project).or_default();
        if enabled {
            project.insert(switch);
        } else {
            project.remove(&switch);
        }
    })
}

/// Change the switches of every project, given this one's key. Written only
/// when that changes something.
fn change_switches<T>(
    project_root: &Path,
    switches: &Path,
    change: impl FnOnce(&mut Switches, String) -> T,
) -> Result<T, PuError> {
    let project = project_key(project_root)?;
    let lock = std::fs::File::create(switches.with_extension("json.lock"))?;
    fs4::FileExt::lock(&lock)?;
    let mut all = read_switches(switches)?;
    let before = all.clone();
    let result = change(&mut all, project);
    if all != before {
        let json = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
        crate::private_fs::write_private_file(switches, &json)?;
    }
    Ok(result)
}

/// The longest the phase's checks can take together.
pub fn time_limit(project_root: &Path, phase: CommitCheckPhase) -> Duration {
    let seconds = read(project_root)
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Check(check) if check.phase == phase => Some(check.timeout_secs),
            _ => None,
        })
        .sum();
    Duration::from_secs(seconds)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Switch {
    phase: CommitCheckPhase,
    command: String,
}

impl Switch {
    fn of(check: &CommitCheck) -> Self {
        Self {
            phase: check.phase,
            command: check.command.clone(),
        }
    }
}

/// The checks that are on, by project root. A project with none on stays
/// listed: this machine has already moved its old Git triggers.
type Switches = BTreeMap<String, BTreeSet<Switch>>;

fn read_switches(path: &Path) -> Result<Switches, PuError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::other(format!("{}: {error}", path.display())).into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Switches::new()),
        Err(error) => Err(error.into()),
    }
}

fn project_key(project_root: &Path) -> Result<String, PuError> {
    Ok(canonicalize(project_root)?.to_string_lossy().into_owned())
}

enum Entry {
    /// `enabled` is not known yet.
    Check(CommitCheck),
    /// The phase's list can't be read, for this reason.
    Unreadable(CommitCheckPhase, String),
}

fn invalid(phase: CommitCheckPhase, command: String, error: String) -> CommitCheck {
    CommitCheck {
        phase,
        command,
        timeout_secs: DEFAULT_TIMEOUT.as_secs(),
        enabled: false,
        error: Some(error),
    }
}

fn read(project_root: &Path) -> Vec<Entry> {
    let content = match std::fs::read_to_string(paths::config_path(project_root)) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => return all_unreadable(&format!("it can't be read: {error}")),
    };
    parse(&content)
}

fn all_unreadable(error: &str) -> Vec<Entry> {
    PHASES
        .map(|phase| Entry::Unreadable(phase, error.to_owned()))
        .into()
}

fn parse(content: &str) -> Vec<Entry> {
    let section = match serde_yaml_ng::from_str::<Value>(content) {
        Ok(mut config) => config
            .get_mut(SECTION)
            .map(std::mem::take)
            .unwrap_or_default(),
        Err(error) => return all_unreadable(&format!("the file is not valid YAML: {error}")),
    };
    let mut section = match section {
        Value::Null => return Vec::new(),
        Value::Mapping(section) => section,
        _ => {
            return all_unreadable(&format!(
                "`{SECTION}` must hold a beforeCommit or beforePush list"
            ));
        }
    };
    let mut entries = Vec::new();
    for phase in PHASES {
        let name = list_name(phase);
        match section.shift_remove(name) {
            None | Some(Value::Null) => {}
            Some(Value::Sequence(items)) => {
                let mut seen = BTreeSet::new();
                for item in items {
                    let mut check = parse_check(phase, item);
                    if !seen.insert(check.command.clone()) && check.error.is_none() {
                        check.error = Some("it is listed twice".into());
                    }
                    entries.push(Entry::Check(check));
                }
            }
            Some(_) => entries.push(Entry::Unreadable(
                phase,
                format!("`{name}` must be a list of commands"),
            )),
        }
    }
    entries.extend(section.keys().map(|key| {
        Entry::Check(invalid(
            CommitCheckPhase::BeforeCommit,
            String::new(),
            format!(
                "unknown field `{}`: use beforeCommit or beforePush",
                text(key)
            ),
        ))
    }));
    entries
}

fn parse_check(phase: CommitCheckPhase, item: Value) -> CommitCheck {
    let mut timeout = DEFAULT_TIMEOUT;
    let (command, error) = match item {
        Value::String(command) => (command, None),
        Value::Mapping(mut fields) => {
            let mut error = None;
            let command = match fields.shift_remove("run") {
                Some(Value::String(command)) => command,
                _ => {
                    error = Some("`run` must name a command".to_owned());
                    String::new()
                }
            };
            match fields
                .shift_remove("timeout")
                .map(|t| duration::parse(&text(&t)))
            {
                Some(Ok(set)) => timeout = set,
                Some(Err(reason)) => error = error.or(Some(format!("timeout: {reason}"))),
                None => {}
            }
            if let Some(key) = fields.keys().next() {
                error = error.or(Some(format!(
                    "unknown field `{}`: use run and timeout",
                    text(key)
                )));
            }
            (command, error)
        }
        other => (
            String::new(),
            Some(format!("`{}` is not a command", text(&other))),
        ),
    };
    let command = command.trim().to_owned();
    let error = error.or_else(|| command.is_empty().then(|| "the command is empty".into()));
    CommitCheck {
        phase,
        command,
        timeout_secs: timeout.as_secs(),
        enabled: false,
        error,
    }
}

/// A value as one line of YAML, for a message.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_yaml_ng::to_string(other)
            .unwrap_or_default()
            .trim()
            .replace('\n', " "),
    }
}

#[cfg(test)]
mod tests;

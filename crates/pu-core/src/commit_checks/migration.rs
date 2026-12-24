//! The commit checks that used to be `pre_commit` and `pre_push` trigger
//! files, moved into `config.yaml` once. One that Git was running on this
//! machine stays on; the others arrive turned off, like any other check this
//! machine hasn't seen.

use super::*;

/// What one pass over a project's trigger files did.
#[derive(Debug, Default)]
pub struct Migration {
    /// The files whose commands are in `config.yaml` now.
    pub converted: Vec<PathBuf>,
    /// The files left in place, each with why it can't be converted.
    pub left: Vec<(PathBuf, String)>,
    /// How many checks are on now because Git was running them here.
    pub turned_on: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HookTrigger {
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "description")]
    _description: Option<String>,
    on: HookEvent,
    sequence: Vec<Step>,
    #[serde(default)]
    variables: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HookEvent {
    PreCommit,
    PrePush,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    gate: Gate,
    /// A commit check runs once.
    #[serde(rename = "max_retries")]
    _max_retries: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    run: String,
    #[serde(default)]
    expect_exit: i32,
}

/// Move the project's old hook triggers into its commit checks and delete
/// their files. A file that can't be converted stays as it is.
///
/// `enforced` are the phases Git was running these files for on this machine.
/// Their checks are turned on, but only the first time this machine moves the
/// project's files: one that arrives later was never enforced here.
///
/// The switches are saved first, then the config, then the files go. Cut
/// short anywhere, the next pass finds the files and finishes.
pub fn migrate_triggers(
    project_root: &Path,
    switches: &Path,
    enforced: &[CommitCheckPhase],
) -> Result<Migration, PuError> {
    let mut migration = Migration::default();
    let mut checks = Vec::new();
    for path in trigger_files(&paths::triggers_dir(project_root))? {
        let converted = match std::fs::read_to_string(&path) {
            Ok(content) => convert(&content),
            Err(error) => Some(Err(error.to_string())),
        };
        match converted {
            None => {}
            Some(Ok(converted)) => {
                checks.extend(converted);
                migration.converted.push(path);
            }
            Some(Err(reason)) => migration.left.push((path, reason)),
        }
    }
    let was_enforced: BTreeSet<Switch> = checks
        .iter()
        .filter(|(phase, _)| enforced.contains(phase))
        .map(|(phase, command)| Switch {
            phase: *phase,
            command: command.clone(),
        })
        .collect();
    migration.turned_on = change_switches(project_root, switches, |all, project| {
        if all.contains_key(&project) {
            return 0;
        }
        let count = was_enforced.len();
        all.insert(project, was_enforced);
        count
    })?;
    if checks.is_empty() {
        return Ok(migration);
    }
    let config_path = paths::config_path(project_root);
    let _lock = config::lock_config(project_root)?;
    let old = match std::fs::read_to_string(&config_path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    // Each goes in at the top of its list, so the last goes in first.
    let new = checks
        .iter()
        .rev()
        .try_fold(old.clone(), |content, (phase, command)| {
            with_check(&content, *phase, command)
        });
    let Some(new) = new else {
        let reason = format!("its commands could not be added to {SECTION} in .pu/config.yaml");
        migration.left.extend(
            std::mem::take(&mut migration.converted)
                .into_iter()
                .map(|path| (path, reason.clone())),
        );
        return Ok(migration);
    };
    if new != old {
        crate::private_fs::write_file(&config_path, new.as_bytes())?;
    }
    // On disk before the only other copy goes, whichever pass wrote it.
    crate::private_fs::sync_dir(&paths::pu_dir(project_root))?;
    for path in &migration.converted {
        crate::fs_retry::remove_file(path)?;
    }
    Ok(migration)
}

pub(crate) fn trigger_files(dir: &Path) -> Result<Vec<PathBuf>, PuError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "yaml") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The event of an old commit or push trigger file, `None` for any other file.
pub(crate) fn old_event(content: &str) -> Option<&'static str> {
    let value: Value = serde_yaml_ng::from_str(content).ok()?;
    let event = value.get("on")?.as_str()?;
    ["pre_commit", "pre_push"]
        .into_iter()
        .find(|old| *old == event)
}

/// Why a file with an old commit or push event does nothing any more.
pub(crate) fn moved(event: &str) -> String {
    format!(
        "{event} is no longer a trigger: commit checks now live in each project's .pu/config.yaml"
    )
}

/// The checks in a trigger file, or why it can't become checks. `None` for a
/// file that is not a commit or push trigger.
fn convert(content: &str) -> Option<Result<Vec<(CommitCheckPhase, String)>, String>> {
    old_event(content)?;
    let value: Value = serde_yaml_ng::from_str(content).ok()?;
    let trigger: HookTrigger = match serde_yaml_ng::from_value(value) {
        Ok(trigger) => trigger,
        Err(error) => return Some(Err(error.to_string())),
    };
    let phase = match trigger.on {
        HookEvent::PreCommit => CommitCheckPhase::BeforeCommit,
        HookEvent::PrePush => CommitCheckPhase::BeforePush,
    };
    if trigger.sequence.is_empty() {
        return Some(Err("it has no steps".into()));
    }
    let checks = trigger.sequence.into_iter().map(|Step { gate, .. }| {
        if gate.expect_exit != 0 {
            return Err("a commit check passes on exit code 0 only".into());
        }
        let command = trigger
            .variables
            .iter()
            .fold(gate.run, |run, (name, value)| {
                run.replace(&format!("{{{{{name}}}}}"), value)
            });
        match command.trim() {
            "" => Err("it has an empty command".into()),
            command => Ok((phase, command.to_owned())),
        }
    });
    Some(checks.collect())
}

/// `content` with `command` at the top of the phase's list and every other
/// line as the person wrote it, or `None` when it can't be added as text.
fn with_check(content: &str, phase: CommitCheckPhase, command: &str) -> Option<String> {
    let mut wanted = match serde_yaml_ng::from_str(content).ok()? {
        Value::Null => serde_yaml_ng::Mapping::new(),
        Value::Mapping(config) => config,
        _ => return None,
    };
    let was_empty = wanted.is_empty();
    let section = wanted.entry(SECTION.into()).or_insert(Value::Null);
    if section.is_null() {
        *section = Value::Mapping(serde_yaml_ng::Mapping::new());
    }
    let checks = section
        .as_mapping_mut()?
        .entry(list_name(phase).into())
        .or_insert(Value::Null);
    if checks.is_null() {
        *checks = Value::Sequence(Vec::new());
    }
    let checks = checks.as_sequence_mut()?;
    if checks
        .iter()
        .any(|check| parse_check(phase, check.clone()).command == command)
    {
        return Some(content.to_owned());
    }
    checks.insert(0, command.into());
    let added = insert_check(content, was_empty, phase, command)?;
    let parsed: Value = serde_yaml_ng::from_str(&added).ok()?;
    (parsed == Value::Mapping(wanted)).then_some(added)
}

fn insert_check(
    content: &str,
    was_empty: bool,
    phase: CommitCheckPhase,
    command: &str,
) -> Option<String> {
    let name = list_name(phase);
    // A JSON string is a YAML one, whatever the command holds.
    let item = serde_json::to_string(command).ok()?;
    let mut lines: Vec<String> = content.lines().map(str::to_owned).collect();
    let indent = |line: &str| line[..line.len() - line.trim_start().len()].to_owned();
    let is_content = |line: &String| {
        let line = line.trim_start();
        !line.is_empty() && !line.starts_with('#')
    };
    let key = format!("{name}:");
    match lines
        .iter()
        .position(|line| line.starts_with(&format!("{SECTION}:")))
    {
        None => {
            if was_empty {
                // An empty config is written `{}`.
                lines.retain(|line| line.trim() != "{}");
            } else {
                lines.push(String::new());
            }
            lines.extend([
                format!("{SECTION}:"),
                format!("  {key}"),
                format!("    - {item}"),
            ]);
        }
        Some(section) => {
            let end = lines[section + 1..]
                .iter()
                .position(|line| is_content(line) && indent(line).is_empty())
                .map_or(lines.len(), |next| section + 1 + next);
            let inside = &lines[section + 1..end];
            match inside
                .iter()
                .position(|line| line.trim_start().starts_with(&key))
                .map(|at| section + 1 + at)
            {
                None => {
                    let indent = inside
                        .iter()
                        .find(|line| is_content(line))
                        .map_or("  ".into(), |line| indent(line));
                    lines.insert(section + 1, format!("{indent}  - {item}"));
                    lines.insert(section + 1, format!("{indent}{key}"));
                }
                Some(list) if lines[list].contains('[') => {
                    let open = lines[list].find('[')? + 1;
                    let rest = lines[list][open..].trim_start();
                    let comma = if rest.starts_with(']') { "" } else { ", " };
                    lines[list].insert_str(open, &format!("{item}{comma}"));
                }
                Some(list) => {
                    let indent = lines[list + 1..end]
                        .iter()
                        .find(|line| line.trim_start().starts_with('-'))
                        .map_or(indent(&lines[list]) + "  ", |line| indent(line));
                    lines.insert(list + 1, format!("{indent}- {item}"));
                }
            }
        }
    }
    let line_end = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    Some(lines.join(line_end) + line_end)
}

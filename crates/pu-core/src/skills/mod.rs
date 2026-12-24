//! Agent skills for every harness.
//!
//! One set of skills reaches every agent, whichever harness runs it. They live
//! in the shared Agent Skills folders: `~/.agents/skills/<name>/SKILL.md` for
//! the person, `<repo>/.agents/skills/<name>/` per project. Codex and OpenCode
//! read these; Claude Code reads only its own `.claude/skills`, so each shared
//! skill gets one link there ([`link`]). PurePoint's own skills are installed
//! beside the person's ([`builtin`]). The harness folders used before are
//! merged in once ([`migrate`]).

pub mod builtin;
pub mod link;
pub mod migrate;
mod tree;

#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::{
    SKILL_BUILTIN, SKILL_CURRENT, SkillConflict, SkillCopy, SkillInfo, SkillScope,
};

/// The file in a built-in's folder that marks it as PurePoint's, holding a
/// digest of what PurePoint wrote. Only folders carrying it are ever replaced.
pub const MANAGED_MARKER: &str = ".pu-managed";
/// The file in a copy made where Windows could not link, naming its source.
pub const COPY_MARKER: &str = ".pu-copy-of";
/// The longest skill name the Agent Skills format allows.
pub const MAX_NAME_LEN: usize = 64;
/// The longest description the Agent Skills format allows.
pub const MAX_DESCRIPTION_LEN: usize = 1024;

/// The folders skills live in, for one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillHome {
    /// `~/.agents/skills`: the shared folder.
    pub agents: PathBuf,
    /// `~/.claude/skills`: Claude Code's.
    pub claude: PathBuf,
    /// `$CODEX_HOME/skills`, by default `~/.codex/skills`: Codex's own.
    pub codex: PathBuf,
    /// `~/.pu`: the merge's state and parked conflicts.
    pub pu: PathBuf,
}

impl SkillHome {
    /// The folders under `home`, with Codex's at `codex_home` when set.
    pub fn under(home: &Path, codex_home: Option<&Path>) -> Self {
        Self {
            agents: home.join(".agents").join("skills"),
            claude: home.join(".claude").join("skills"),
            codex: codex_home
                .map_or_else(|| home.join(".codex"), Path::to_path_buf)
                .join("skills"),
            pu: home.join(".pu"),
        }
    }

    /// This user's folders (`HOME`, and `CODEX_HOME` when set).
    pub fn from_env() -> io::Result<Self> {
        let home = crate::paths::home_dir()?;
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        Ok(Self::under(&home, codex_home.as_deref()))
    }

    /// Where differing copies are parked.
    pub fn conflicts(&self) -> PathBuf {
        self.pu.join("skill-conflicts")
    }

    fn state_path(&self) -> PathBuf {
        self.pu.join("skills.json")
    }
}

/// What the merge remembers between starts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// The global merge has run.
    #[serde(default)]
    pub merged: bool,
    /// Skill names the global merge could not finish: the next start retries
    /// these alone, so a skill added to a harness folder afterwards stays there.
    #[serde(default)]
    pub retry: Vec<String>,
    /// Projects whose `.claude/skills` has been merged, by root.
    #[serde(default)]
    pub merged_projects: Vec<String>,
    /// Per project root, the names its merge could not finish.
    #[serde(default)]
    pub retry_projects: std::collections::BTreeMap<String, Vec<String>>,
    /// Built-in names the person chose to keep their own skill for.
    #[serde(default)]
    pub kept: Vec<String>,
}

impl State {
    pub fn load(home: &SkillHome) -> Self {
        std::fs::read(home.state_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &SkillHome) -> io::Result<()> {
        std::fs::create_dir_all(&home.pu)?;
        let path = home.state_path();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )?;
        crate::fs_retry::rename(&tmp, &path)
    }
}

/// A project's shared and Claude skills folders.
pub fn project_dirs(project_root: &Path) -> (PathBuf, PathBuf) {
    (
        project_root.join(".agents").join("skills"),
        project_root.join(".claude").join("skills"),
    )
}

/// What a project's Claude links hold before the skill's name, so they still
/// work in any checkout of the repository.
fn project_link_prefix() -> PathBuf {
    Path::new("..").join("..").join(".agents").join("skills")
}

/// Whether `path` is a skill: a folder (or a link to one) with a `SKILL.md`.
pub fn is_skill_dir(path: &Path) -> bool {
    path.is_dir() && path.join("SKILL.md").is_file()
}

/// The skills in `dir`, by folder name, sorted. Hidden entries and anything
/// without a `SKILL.md` are not skills.
pub fn skill_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            (!name.starts_with('.') && is_skill_dir(&entry.path())).then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// Check a name for a new skill: what the Agent Skills format allows
/// (lowercase letters, digits and single hyphens between them, at most 64).
pub fn validate_name(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--");
    if valid {
        Ok(())
    } else {
        Err(format!(
            "skill names are 1 to {MAX_NAME_LEN} lowercase letters, digits and single hyphens, \
             starting and ending with a letter or digit"
        ))
    }
}

/// The `name` and `description` a `SKILL.md`'s frontmatter declares.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// Read a `SKILL.md`'s frontmatter: the YAML between a leading `---` line and
/// the next. Anything unreadable reads as empty.
pub fn frontmatter(content: &str) -> Frontmatter {
    let Some((yaml, _)) = split_frontmatter(content) else {
        return Frontmatter::default();
    };
    let Ok(serde_yaml_ng::Value::Mapping(map)) = serde_yaml_ng::from_str(yaml) else {
        return Frontmatter::default();
    };
    let text = |key: &str| {
        map.get(key)
            .and_then(serde_yaml_ng::Value::as_str)
            .map(|value| value.trim().to_owned())
    };
    Frontmatter {
        name: text("name"),
        description: text("description"),
    }
}

/// The frontmatter's YAML and the body after it.
fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let rest = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// `content` with its frontmatter's `name` set to `name` (a frontmatter is
/// added when there is none).
fn with_name(content: &str, name: &str) -> String {
    let Some((yaml, body)) = split_frontmatter(content) else {
        return format!("---\nname: {name}\n---\n\n{content}");
    };
    let mut found = false;
    let mut lines: Vec<String> = yaml
        .lines()
        .map(|line| {
            if !found && line.starts_with("name:") {
                found = true;
                format!("name: {name}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    if !found {
        lines.insert(0, format!("name: {name}"));
    }
    format!("---\n{}\n---\n{body}", lines.join("\n"))
}

/// The `SKILL.md` a new skill starts from.
fn new_skill_content(name: &str, description: &str) -> io::Result<String> {
    #[derive(Serialize)]
    struct Header<'a> {
        name: &'a str,
        description: &'a str,
    }
    let yaml = serde_yaml_ng::to_string(&Header { name, description }).map_err(io::Error::other)?;
    Ok(format!(
        "---\n{yaml}---\n\n# {name}\n\nWhat this skill is for, and the steps an agent follows.\n"
    ))
}

fn info(dir: &Path, name: &str, scope: SkillScope, project_root: Option<&Path>) -> SkillInfo {
    let path = dir.join("SKILL.md");
    let description = std::fs::read_to_string(&path)
        .ok()
        .and_then(|content| frontmatter(&content).description)
        .unwrap_or_default();
    SkillInfo {
        name: name.to_owned(),
        description,
        scope,
        dir: dir.display().to_string(),
        path: path.display().to_string(),
        read_only: scope == SkillScope::Builtin,
        project_root: project_root.map(|root| root.display().to_string()),
    }
}

/// Every skill agents get: the built-ins first, in their order, then the
/// person's, then the project's (when given), each by name.
pub fn list(home: &SkillHome, project_root: Option<&Path>) -> Vec<SkillInfo> {
    let mut skills = Vec::new();
    let names = skill_names(&home.agents);
    for builtin in builtin::BUILTINS {
        let dir = home.agents.join(builtin.name);
        if builtin::is_managed(&dir) && is_skill_dir(&dir) {
            skills.push(info(&dir, builtin.name, SkillScope::Builtin, None));
        }
    }
    for name in &names {
        let dir = home.agents.join(name);
        if !builtin::is_managed(&dir) {
            skills.push(info(&dir, name, SkillScope::User, None));
        }
    }
    if let Some(root) = project_root {
        let (shared, _) = project_dirs(root);
        for name in skill_names(&shared) {
            skills.push(info(
                &shared.join(&name),
                &name,
                SkillScope::Project,
                Some(root),
            ));
        }
    }
    skills
}

/// Where the skill `name` lives: the person's folder, or the project's.
pub fn skill_dir(home: &SkillHome, name: &str, project_root: Option<&Path>) -> PathBuf {
    match project_root {
        Some(root) => project_dirs(root).0.join(name),
        None => home.agents.join(name),
    }
}

/// Whether `name` can be the name of a skill's folder: one plain file name
/// (on Windows without a drive, a stream or a device), not a hidden one.
fn is_entry_name(name: &str) -> bool {
    let special = cfg!(windows) && crate::validation::has_windows_meaning(name);
    !special && !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// The skill `name`, with its `SKILL.md` and the other files in its folder.
pub fn read(
    home: &SkillHome,
    name: &str,
    project_root: Option<&Path>,
) -> io::Result<(SkillInfo, String, Vec<String>)> {
    let dir = skill_dir(home, name, project_root);
    if !is_entry_name(name) || !is_skill_dir(&dir) {
        return Err(not_found(name));
    }
    let scope = match (project_root, builtin::is_managed(&dir)) {
        (Some(_), _) => SkillScope::Project,
        (None, true) => SkillScope::Builtin,
        (None, false) => SkillScope::User,
    };
    let skill = info(&dir, name, scope, project_root);
    let content = std::fs::read_to_string(&skill.path)?;
    Ok((skill, content, files(&dir)))
}

/// The files in a skill folder, relative and `/`-separated, `SKILL.md` first.
fn files(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || out.len() >= 500 {
                continue;
            }
            let rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&entry.path(), &rel, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    if let Some(index) = out.iter().position(|file| file == "SKILL.md") {
        let skill = out.remove(index);
        out.insert(0, skill);
    }
    out
}

fn not_found(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("no skill named {name:?}"))
}

fn taken(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("a skill named {name:?} already exists"),
    )
}

/// Whether `name` is taken where a new skill would go: by a skill, by
/// anything else in the folder, or (for the person's) by a built-in.
fn is_taken(home: &SkillHome, name: &str, project_root: Option<&Path>) -> bool {
    skill_dir(home, name, project_root)
        .symlink_metadata()
        .is_ok()
        || (project_root.is_none() && builtin::builtin(name).is_some())
}

/// Create a skill from a blank `SKILL.md`, in the person's folder or the
/// project's, and link it for Claude.
pub fn create(
    home: &SkillHome,
    name: &str,
    description: &str,
    project_root: Option<&Path>,
) -> io::Result<SkillInfo> {
    validate_name(name).map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    if description.len() > MAX_DESCRIPTION_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("descriptions are at most {MAX_DESCRIPTION_LEN} bytes"),
        ));
    }
    if is_taken(home, name, project_root) {
        return Err(taken(name));
    }
    let dir = skill_dir(home, name, project_root);
    std::fs::create_dir_all(dir.parent().expect("skills folder"))?;
    std::fs::create_dir(&dir)?;
    std::fs::write(
        dir.join("SKILL.md"),
        new_skill_content(name, description.trim())?,
    )?;
    relink(home, project_root)?;
    Ok(info(&dir, name, scope_of(project_root), project_root))
}

fn scope_of(project_root: Option<&Path>) -> SkillScope {
    if project_root.is_some() {
        SkillScope::Project
    } else {
        SkillScope::User
    }
}

/// Copy a skill (a built-in, the person's or a project's) to a new name, in
/// the person's folder or a project's, for editing. The copy is theirs.
pub fn duplicate(
    home: &SkillHome,
    name: &str,
    from_project: Option<&Path>,
    new_name: &str,
    project_root: Option<&Path>,
) -> io::Result<SkillInfo> {
    validate_name(new_name)
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let source = skill_dir(home, name, from_project);
    if !is_entry_name(name) || !is_skill_dir(&source) {
        return Err(not_found(name));
    }
    if is_taken(home, new_name, project_root) {
        return Err(taken(new_name));
    }
    let dir = skill_dir(home, new_name, project_root);
    std::fs::create_dir_all(dir.parent().expect("skills folder"))?;
    if let Err(error) = tree::copy_tree(&source, &dir) {
        let _ = crate::fs_retry::remove_dir_all(&dir);
        return Err(error);
    }
    let skill_md = dir.join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    write_skill_md(&skill_md, &with_name(&content, new_name))?;
    relink(home, project_root)?;
    Ok(info(&dir, new_name, scope_of(project_root), project_root))
}

/// Write a copied skill's `SKILL.md`. One that is a link was copied as a
/// link: it is replaced, so the file it points at is never written.
fn write_skill_md(path: &Path, content: &str) -> io::Result<()> {
    if tree::is_link(path) {
        tree::remove_link(path)?;
    }
    std::fs::write(path, content)
}

/// What [`import`] brought in.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportReport {
    /// The skills copied in, by name.
    pub imported: Vec<String>,
    /// The skills left out: their name is taken, or is not a valid skill name.
    pub skipped: Vec<String>,
    /// The skills that could not be copied (unreadable, say), with nothing
    /// of theirs left behind.
    pub failed: Vec<String>,
}

/// Copy skills from elsewhere on this machine into the person's folder or the
/// project's, and link them for Claude. `source` is one skill's folder, or a
/// folder of skills (another harness's skills folder, say). A name already
/// taken is skipped, never overwritten.
pub fn import(
    home: &SkillHome,
    source: &Path,
    project_root: Option<&Path>,
) -> io::Result<ImportReport> {
    let source = crate::canon::canonicalize(source)?;
    let candidates: Vec<(String, PathBuf)> = if is_skill_dir(&source) {
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        vec![(name, source.clone())]
    } else if source.is_dir() {
        skill_names(&source)
            .into_iter()
            .map(|name| {
                let dir = source.join(&name);
                (name, dir)
            })
            .collect()
    } else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} is not a folder", source.display()),
        ));
    };
    if candidates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "no skills in {}: a skill is a folder holding a SKILL.md",
                source.display()
            ),
        ));
    }
    let mut report = ImportReport::default();
    for (name, from) in candidates {
        if validate_name(&name).is_err() || is_taken(home, &name, project_root) {
            report.skipped.push(name);
            continue;
        }
        let dir = skill_dir(home, &name, project_root);
        // One skill that cannot be copied leaves nothing behind and does not
        // stop the rest.
        match copy_skill(&from, &dir, &name) {
            Ok(()) => report.imported.push(name),
            Err(error) => {
                tracing::warn!(%name, %error, "skill import failed");
                if dir.symlink_metadata().is_ok() {
                    let _ = crate::fs_retry::remove_dir_all(&dir);
                }
                report.failed.push(name);
            }
        }
    }
    if !report.imported.is_empty() {
        relink(home, project_root)?;
    }
    Ok(report)
}

fn copy_skill(from: &Path, dir: &Path, name: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir.parent().expect("skills folder"))?;
    tree::copy_tree(from, dir)?;
    // Every harness knows a skill by its folder's name; its frontmatter must agree.
    let skill_md = dir.join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)?;
    if frontmatter(&content).name.as_deref() != Some(name) {
        write_skill_md(&skill_md, &with_name(&content, name))?;
    }
    Ok(())
}

/// Delete the person's or a project's skill, and its Claude link. A skill that
/// is a link of the person's own loses only the link. Built-ins cannot be
/// deleted.
pub fn delete(home: &SkillHome, name: &str, project_root: Option<&Path>) -> io::Result<()> {
    let dir = skill_dir(home, name, project_root);
    if !is_entry_name(name) {
        return Err(not_found(name));
    }
    if dir.symlink_metadata().is_err() {
        return Err(not_found(name));
    }
    if project_root.is_none() && builtin::is_managed(&dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{name:?} is built into PurePoint; duplicate it to make your own"),
        ));
    }
    // Claude's link first: whether it is PurePoint's is judged by where it
    // points, which needs the skill still there.
    let (shared, claude) = match project_root {
        Some(root) => project_dirs(root),
        None => (home.agents.clone(), home.claude.clone()),
    };
    link::unlink(&claude, &shared, name)?;
    tree::remove_entry(&dir)
}

/// Make Claude's links current for the person's skills, or a project's.
pub fn relink(home: &SkillHome, project_root: Option<&Path>) -> io::Result<link::LinkReport> {
    match project_root {
        None => link::link_all(&home.agents, &home.claude, None, &home.conflicts(), None),
        Some(root) => {
            let (shared, claude) = project_dirs(root);
            if !shared.is_dir() {
                return Ok(link::LinkReport::default());
            }
            link::link_all(
                &shared,
                &claude,
                Some(&project_link_prefix()),
                &home.conflicts(),
                Some(root),
            )
        }
    }
}

/// Whether a path is inside a built-in skill's folder (which only PurePoint
/// writes). `path` need not exist.
pub fn is_in_builtin(home: &SkillHome, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(&home.agents) else {
        return false;
    };
    rest.components().next().is_some_and(|first| {
        let dir = home.agents.join(first);
        builtin::is_managed(&dir)
    })
}

/// The conflicts waiting for the person: parked copies (the person's, and the
/// project's when given) and their skills that hold a built-in's name.
pub fn conflicts(home: &SkillHome, project_root: Option<&Path>) -> Vec<SkillConflict> {
    let mut out = Vec::new();
    let kept = State::load(home).kept;
    for builtin in builtin::BUILTINS {
        let dir = home.agents.join(builtin.name);
        if is_skill_dir(&dir)
            && !builtin::is_managed(&dir)
            && !kept.iter().any(|name| name == builtin.name)
        {
            out.push(SkillConflict {
                id: builtin.name.to_owned(),
                name: builtin.name.to_owned(),
                project_root: None,
                current: copy(SKILL_CURRENT, &dir, None),
                parked: Vec::new(),
                builtin: true,
            });
        }
    }
    let project = project_root.map(|root| root.display().to_string());
    let Ok(entries) = std::fs::read_dir(home.conflicts()) else {
        return out;
    };
    let mut records: Vec<(String, migrate::ConflictRecord)> = entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.to_owned();
            let record = migrate::read_record(&entry.path().join(migrate::CONFLICT_RECORD))?;
            Some((id, record))
        })
        .filter(|(_, record)| record.project_root.is_none() || record.project_root == project)
        .collect();
    records.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, record) in records {
        let parked: Vec<SkillCopy> = record
            .parked
            .iter()
            .filter(|parked| Path::new(&parked.path).is_dir())
            .map(|parked| {
                copy(
                    &parked.source,
                    Path::new(&parked.path),
                    Some(&parked.found_at),
                )
            })
            .collect();
        if parked.is_empty() {
            continue;
        }
        out.push(SkillConflict {
            id,
            name: record.name.clone(),
            project_root: record.project_root.clone(),
            current: copy(SKILL_CURRENT, Path::new(&record.current), None),
            parked,
            builtin: false,
        });
    }
    out
}

/// The project whose skills conflict `id` is about; `None` for the person's
/// (a built-in's name among them) and for a conflict that does not exist.
pub fn conflict_project(home: &SkillHome, id: &str) -> Option<String> {
    if !is_entry_name(id) || builtin::builtin(id).is_some() {
        return None;
    }
    migrate::read_record(&home.conflicts().join(id).join(migrate::CONFLICT_RECORD))?.project_root
}

fn copy(source: &str, dir: &Path, found_at: Option<&str>) -> SkillCopy {
    SkillCopy {
        source: source.to_owned(),
        path: dir.display().to_string(),
        found_at: found_at.map(str::to_owned),
        description: std::fs::read_to_string(dir.join("SKILL.md"))
            .ok()
            .and_then(|content| frontmatter(&content).description)
            .unwrap_or_default(),
        modified_ms: tree::newest_modified_ms(dir),
    }
}

/// Settle a conflict with the copy the person chose: [`SKILL_CURRENT`] keeps
/// the copy agents use now; a parked copy's source puts that one in its place;
/// in a built-in conflict, [`SKILL_BUILTIN`] puts PurePoint's in place. The
/// copies not chosen are deleted (a link loses only the link).
pub fn resolve_conflict(home: &SkillHome, id: &str, keep: &str) -> io::Result<()> {
    if !is_entry_name(id) {
        return Err(no_conflict(id));
    }
    if let Some(builtin) = builtin::builtin(id)
        && conflicts(home, None)
            .iter()
            .any(|c| c.builtin && c.id == id)
    {
        let dir = home.agents.join(id);
        let mut state = State::load(home);
        match keep {
            SKILL_CURRENT => {
                if !state.kept.iter().any(|name| name == id) {
                    state.kept.push(id.to_owned());
                }
                return state.save(home);
            }
            SKILL_BUILTIN => {
                link::unlink(&home.claude, &home.agents, id)?;
                tree::remove_entry(&dir)?;
                builtin::write(home, builtin, &builtin.digest())?;
                state.kept.retain(|name| name != id);
                state.save(home)?;
                relink(home, None)?;
                return Ok(());
            }
            other => return Err(no_choice(id, other)),
        }
    }
    let folder = home.conflicts().join(id);
    let record_path = folder.join(migrate::CONFLICT_RECORD);
    let record = migrate::read_record(&record_path).ok_or_else(|| no_conflict(id))?;
    let current = PathBuf::from(&record.current);
    if keep != SKILL_CURRENT {
        let chosen = record
            .parked
            .iter()
            .find(|parked| parked.source == keep)
            .ok_or_else(|| no_choice(id, keep))?;
        // The copy agents use now steps aside until the chosen one is in its
        // place, so a move that fails leaves the skill where it was.
        let aside = current.symlink_metadata().is_ok().then(|| {
            current.with_file_name(format!(
                ".{}.pu-replaced-{}",
                record.name,
                std::process::id()
            ))
        });
        if let Some(aside) = &aside {
            crate::fs_retry::rename(&current, aside)?;
        }
        if let Err(error) = tree::move_entry(Path::new(&chosen.path), &current) {
            if let Some(aside) = &aside {
                if current.symlink_metadata().is_ok() {
                    let _ = tree::remove_entry(&current);
                }
                crate::fs_retry::rename(aside, &current)?;
            }
            return Err(error);
        }
        if let Some(aside) = &aside {
            tree::remove_entry(aside)?;
        }
    }
    for parked in &record.parked {
        let path = Path::new(&parked.path);
        if parked.source != keep && path.symlink_metadata().is_ok() {
            tree::remove_entry(path)?;
        }
    }
    crate::fs_retry::remove_dir_all(&folder)?;
    let project = record.project_root.as_deref().map(Path::new);
    relink(home, project)?;
    Ok(())
}

fn no_conflict(id: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("no skill conflict {id:?}"))
}

fn no_choice(id: &str, keep: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("conflict {id:?} has no copy {keep:?}"),
    )
}

/// What the daemon does with the person's skills when it starts: merge the
/// harness folders once, install or update the built-ins, link everything for
/// Claude. Returns what it changed, for the log.
pub fn sync_global(home: &SkillHome) -> io::Result<Vec<String>> {
    let mut notes = Vec::new();
    let mut state = State::load(home);
    if !state.merged || !state.retry.is_empty() {
        let only = state.merged.then(|| state.retry.clone());
        let report = migrate::merge_global(home, only.as_deref());
        notes.push(format!("merged skills: {report:?}"));
        state.merged = true;
        state.retry = report.failed;
        state.save(home)?;
    }
    for (name, installed) in builtin::install(home)? {
        if installed != builtin::Installed::Current {
            notes.push(format!("built-in skill {name}: {installed:?}"));
        }
    }
    let links = relink(home, None)?;
    if links != link::LinkReport::default() {
        notes.push(format!("claude skill links: {links:?}"));
    }
    Ok(notes)
}

/// What the daemon does when it opens a project: merge its `.claude/skills`
/// into `.agents/skills` once, then link the project's skills for Claude. The
/// changes are left in the working tree for the person to commit.
pub fn sync_project(home: &SkillHome, project_root: &Path) -> io::Result<Vec<String>> {
    let mut notes = Vec::new();
    let root = project_root.display().to_string();
    let mut state = State::load(home);
    let merged = state.merged_projects.contains(&root);
    let retry = state.retry_projects.get(&root).cloned().unwrap_or_default();
    if !merged || !retry.is_empty() {
        let only = merged.then_some(retry.as_slice());
        let report = migrate::merge_project(home, project_root, only);
        if report != migrate::MergeReport::default() {
            notes.push(format!("merged project skills: {report:?}"));
        }
        if !merged {
            state.merged_projects.push(root.clone());
        }
        if report.failed.is_empty() {
            state.retry_projects.remove(&root);
        } else {
            state.retry_projects.insert(root, report.failed);
        }
        state.save(home)?;
    }
    let links = relink(home, Some(project_root))?;
    if links != link::LinkReport::default() {
        notes.push(format!("project skill links: {links:?}"));
    }
    Ok(notes)
}

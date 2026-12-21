//! Claude Code reads only `~/.claude/skills` and `<repo>/.claude/skills`, so
//! each shared skill gets one link there. Everything else in Claude's folder
//! (the person's own Claude-only skills, links of their own) is left alone.
//!
//! Where Windows allows neither a symlink nor a junction, the link is a marked
//! copy, which the pass keeps current. A copy edited in place (by Claude Code,
//! say) no longer matches the fingerprint in its marker: it is never replaced
//! or deleted, but parked as a conflict, or left as the person's own.

use std::io;
use std::path::{Path, PathBuf};

use super::{COPY_MARKER, is_skill_dir, migrate, skill_names, tree};

/// What one pass changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LinkReport {
    /// Links made, by skill name.
    pub linked: Vec<String>,
    /// Stale links (to a shared skill that is gone) removed.
    pub removed: Vec<String>,
    /// Names Claude's folder already uses for something of the person's.
    pub skipped: Vec<String>,
    /// Edited copies parked as conflicts (by conflict ID), or, when their
    /// shared skill is gone, left as the person's own.
    pub parked: Vec<String>,
}

/// Link every skill in `shared` into `claude`. `relative_prefix` is the text a
/// link holds before the skill's name (`../../.agents/skills` in a project, so
/// the link still works in another checkout); `None` links by absolute path.
/// Edited copies are parked under `conflicts`, for the person's skills or the
/// project's at `project_root`.
pub fn link_all(
    shared: &Path,
    claude: &Path,
    relative_prefix: Option<&Path>,
    conflicts: &Path,
    project_root: Option<&Path>,
) -> io::Result<LinkReport> {
    let mut report = LinkReport::default();
    let names = skill_names(shared);
    if !names.is_empty() {
        std::fs::create_dir_all(claude)?;
    }
    for name in &names {
        let target = shared.join(name);
        let link = claude.join(name);
        let relative = relative_prefix.map(|prefix| prefix.join(name));
        match state(&link, &target) {
            Entry::Missing => {}
            Entry::Ours => continue,
            Entry::StaleCopy | Entry::Broken => tree::remove_entry(&link)?,
            Entry::EditedCopy => {
                let id = migrate::park(conflicts, name, &link, "claude", &target, project_root)?;
                report.parked.push(id);
            }
            Entry::Theirs => {
                report.skipped.push(name.clone());
                continue;
            }
        }
        tree::link_dir(&target, &link, relative.as_deref())?;
        report.linked.push(name.clone());
    }
    // Links to a shared skill that was deleted or renamed.
    if let Ok(entries) = std::fs::read_dir(claude) {
        for entry in entries.flatten() {
            let link = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if names.contains(&name) {
                continue;
            }
            if is_copy(&link) && copy_edited(&link) {
                // Its shared skill is gone, but the copy holds edits: it stays,
                // as the person's own.
                std::fs::remove_file(link.join(COPY_MARKER))?;
                report.parked.push(name);
            } else if points_into(&link, shared) && !link.join("SKILL.md").exists()
                || is_copy(&link)
            {
                tree::remove_entry(&link)?;
                report.removed.push(name);
            }
        }
    }
    Ok(report)
}

enum Entry {
    Missing,
    /// A link (or a marked copy, current) of the shared skill.
    Ours,
    /// A marked copy that no longer matches the shared skill, unedited.
    StaleCopy,
    /// A marked copy edited since PurePoint wrote it.
    EditedCopy,
    /// A link to nothing.
    Broken,
    /// The person's own folder, or their link to somewhere else.
    Theirs,
}

fn state(link: &Path, target: &Path) -> Entry {
    if link.symlink_metadata().is_err() {
        return Entry::Missing;
    }
    if tree::is_link(link) {
        if tree::link_target(link).is_some_and(|to| same_place(&to, target)) {
            return Entry::Ours;
        }
        if !link.exists() {
            return Entry::Broken;
        }
        return Entry::Theirs;
    }
    if is_copy(link) {
        return if tree::fingerprint(link) == tree::fingerprint(target) {
            Entry::Ours
        } else if copy_edited(link) {
            Entry::EditedCopy
        } else {
            Entry::StaleCopy
        };
    }
    Entry::Theirs
}

/// A copy [`tree::link_dir`] made where it could not link.
fn is_copy(path: &Path) -> bool {
    !tree::is_link(path) && path.join(COPY_MARKER).is_file()
}

/// Whether a marked copy no longer holds what PurePoint wrote into it. A
/// marker without a readable fingerprint counts as edited: never guess a copy
/// is safe to replace.
fn copy_edited(copy: &Path) -> bool {
    tree::copy_fingerprint(copy).is_none_or(|written| tree::fingerprint(copy) != Some(written))
}

/// Whether the link at `link` points at an entry directly inside `shared`.
fn points_into(link: &Path, shared: &Path) -> bool {
    tree::is_link(link)
        && tree::link_target(link)
            .and_then(|to| to.parent().map(Path::to_path_buf))
            .is_some_and(|parent| same_place(&parent, shared))
}

/// Two paths name the same place: equal once `.`/`..` are folded, or once
/// both resolve.
pub(super) fn same_place(a: &Path, b: &Path) -> bool {
    if tree::normalize(a) == tree::normalize(b) {
        return true;
    }
    let resolve = |path: &Path| -> Option<PathBuf> { crate::canon::canonicalize(path).ok() };
    matches!((resolve(a), resolve(b)), (Some(x), Some(y)) if x == y)
}

/// Whether the entry `name` in Claude's folder is PurePoint's link to the
/// shared skill of that name (so the merge passes over it).
pub(super) fn is_our_link(claude: &Path, shared: &Path, name: &str) -> bool {
    let link = claude.join(name);
    tree::is_link(&link)
        && tree::link_target(&link).is_some_and(|to| same_place(&to, &shared.join(name)))
        || is_copy(&link) && is_skill_dir(&shared.join(name))
}

/// The link PurePoint made at `claude/<name>`, removed (a skill deleted).
pub(super) fn unlink(claude: &Path, shared: &Path, name: &str) -> io::Result<()> {
    if is_our_link(claude, shared, name) {
        tree::remove_entry(&claude.join(name))?;
    }
    Ok(())
}

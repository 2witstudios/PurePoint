//! The one-time merge of each harness's own skills folder into the shared one.
//!
//! Globally: `~/.claude/skills`, `$CODEX_HOME/skills` (Codex 0.173 still reads
//! it, beside `~/.agents/skills`) and `~/.agents/skills` merge into
//! `~/.agents/skills` by name. Per project: `.claude/skills` into
//! `.agents/skills`, when the daemon opens the project.
//!
//! Identical copies collapse into one. When copies differ, the most recently
//! modified one is kept in place and the others are parked under
//! `~/.pu/skill-conflicts/<id>/<source>/` with a `conflict.json`, for the
//! person to choose. A skill moved out of Claude's folder comes back as a link
//! ([`super::link`]); one moved out of Codex's does not need to (Codex reads
//! the shared folder), so Codex would otherwise see it twice.
//!
//! Folders are compared by where they resolve, not by their path text: a
//! source that is a link to (or a junction onto) the shared folder or to a
//! source already read is not read again, and entries that reach the same
//! folder are one copy, of which only links are ever removed.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::link::is_our_link;
use super::tree;
use super::{SkillHome, is_skill_dir};

/// The file in a conflict's folder that records it.
pub(super) const CONFLICT_RECORD: &str = "conflict.json";

/// A folder the merge reads, and what becomes of an entry it moves out.
struct Source {
    label: &'static str,
    dir: PathBuf,
}

/// What a merge did, for the daemon's log and the tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MergeReport {
    /// Skills moved into the shared folder.
    pub moved: Vec<String>,
    /// Copies removed because another identical one stays.
    pub collapsed: Vec<String>,
    /// Conflict IDs recorded.
    pub conflicts: Vec<String>,
    /// Entries that could not be merged, with why.
    pub errors: Vec<String>,
    /// The names of those entries, for the next start to retry alone.
    pub failed: Vec<String>,
    /// Links in the shared folder re-pointed at a folder the merge moved in
    /// under another name (`a -> ~/.codex/skills/z` becomes `a -> z`).
    pub relinked: Vec<String>,
}

/// The record of one conflict, in its folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ConflictRecord {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// The skill's folder in the shared folder: the copy agents use.
    pub current: String,
    pub parked: Vec<ParkedCopy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ParkedCopy {
    pub source: String,
    pub path: String,
    pub found_at: String,
}

/// Merge the global harness folders into `home.agents`: every name, or only
/// the names in `only` (those a previous merge could not finish).
pub fn merge_global(home: &SkillHome, only: Option<&[String]>) -> MergeReport {
    let sources = [
        Source {
            label: "agents",
            dir: home.agents.clone(),
        },
        Source {
            label: "claude",
            dir: home.claude.clone(),
        },
        Source {
            label: "codex",
            dir: home.codex.clone(),
        },
    ];
    merge(&sources, &home.claude, &home.conflicts(), None, only)
}

/// Merge a project's `.claude/skills` into its `.agents/skills`. The moves are
/// ordinary changes in the person's working tree, for them to commit.
pub fn merge_project(
    home: &SkillHome,
    project_root: &Path,
    only: Option<&[String]>,
) -> MergeReport {
    let (shared, claude) = super::project_dirs(project_root);
    let sources = [
        Source {
            label: "agents",
            dir: shared,
        },
        Source {
            label: "claude",
            dir: claude.clone(),
        },
    ];
    merge(
        &sources,
        &claude,
        &home.conflicts(),
        Some(project_root),
        only,
    )
}

struct Candidate {
    source: &'static str,
    path: PathBuf,
    fingerprint: Option<[u8; 32]>,
    modified_ms: i64,
    link: bool,
    /// The folder the entry reaches, links followed.
    real: Option<PathBuf>,
}

/// `sources[0]` is the shared folder everything merges into.
fn merge(
    sources: &[Source],
    claude: &Path,
    conflicts: &Path,
    project_root: Option<&Path>,
    only: Option<&[String]>,
) -> MergeReport {
    let shared = &sources[0].dir;
    let mut report = MergeReport::default();
    let mut by_name: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
    // Where each folder read resolves: a source linked to the shared folder
    // (`~/.claude/skills -> ~/.agents/skills`, `CODEX_HOME=~/.agents`, a
    // junction) or to another source holds the same entries, not copies.
    let mut read: Vec<PathBuf> = Vec::new();
    // The shared folder's own links, by where they reached before the merge.
    let mut shared_links: Vec<(PathBuf, PathBuf)> = Vec::new();
    for source in sources {
        let Ok(real) = crate::canon::canonicalize(&source.dir) else {
            continue;
        };
        if read.contains(&real) {
            continue;
        }
        read.push(real);
        let Ok(entries) = std::fs::read_dir(&source.dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if only.is_some_and(|names| !names.contains(&name)) {
                continue;
            }
            let path = entry.path();
            // Hidden entries (Codex's `.system`, a `.trash`), links PurePoint
            // already made, and anything that is not a skill (a broken link, a
            // stray file) stay where they are.
            if name.starts_with('.') || !is_skill_dir(&path) {
                continue;
            }
            if source.dir != *shared
                && (is_our_link(claude, shared, &name) || points_at(&path, &shared.join(&name)))
            {
                continue;
            }
            let link = tree::is_link(&path);
            let real = crate::canon::canonicalize(&path).ok();
            if link
                && source.dir == *shared
                && let Some(real) = &real
            {
                shared_links.push((path.clone(), real.clone()));
            }
            by_name.entry(name).or_default().push(Candidate {
                source: source.label,
                fingerprint: tree::fingerprint(&path),
                modified_ms: tree::newest_modified_ms(&path),
                link,
                real,
                path,
            });
        }
    }
    let mut relocated: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (name, candidates) in by_name {
        if let Err(error) = merge_name(
            &name,
            candidates,
            shared,
            conflicts,
            project_root,
            &mut relocated,
            &mut report,
        ) {
            report.errors.push(format!("{name}: {error}"));
            report.failed.push(name);
        }
    }
    repoint_links(&shared_links, &relocated, &mut report);
    report
}

/// A link in the shared folder whose folder the merge moved in under another
/// name (`a -> ~/.codex/skills/z`, with `z` now in the shared folder) would be
/// left dangling, and the skill would vanish from every harness: point it at
/// the folder's new place, as a sibling link.
fn repoint_links(
    shared_links: &[(PathBuf, PathBuf)],
    relocated: &[(PathBuf, PathBuf)],
    report: &mut MergeReport,
) {
    for (link, real) in shared_links {
        if link.exists() || link.symlink_metadata().is_err() {
            continue;
        }
        let Some((to, rest)) = relocated.iter().find_map(|(from, to)| {
            real.strip_prefix(from).ok().map(|rest| {
                (
                    to.join(rest),
                    to.file_name().map(|n| Path::new(n).join(rest)),
                )
            })
        }) else {
            continue;
        };
        if !to.exists() {
            continue;
        }
        let name = link.file_name().unwrap_or_default().to_string_lossy();
        let outcome =
            tree::remove_link(link).and_then(|()| tree::link_dir(&to, link, rest.as_deref()));
        match outcome {
            Ok(()) => report.relinked.push(name.into_owned()),
            Err(error) => report.errors.push(format!("{name}: {error}")),
        }
    }
}

fn points_at(path: &Path, target: &Path) -> bool {
    tree::is_link(path)
        && tree::link_target(path).is_some_and(|to| super::link::same_place(&to, target))
}

fn merge_name(
    name: &str,
    candidates: Vec<Candidate>,
    shared: &Path,
    conflicts: &Path,
    project_root: Option<&Path>,
    relocated: &mut Vec<(PathBuf, PathBuf)>,
    report: &mut MergeReport,
) -> io::Result<()> {
    let in_shared = |c: &Candidate| c.path.parent() == Some(shared);
    let candidates = drop_aliases(name, candidates, report)?;
    // Where every copy still in play resolves: none of them is ever removed
    // out from under another.
    let reals: Vec<PathBuf> = candidates.iter().filter_map(|c| c.real.clone()).collect();
    if candidates.len() == 1 {
        let only = &candidates[0];
        if !in_shared(only) {
            tree::move_entry(&only.path, &shared.join(name))?;
            if !only.link
                && let Some(real) = &only.real
            {
                relocated.push((real.clone(), shared.join(name)));
            }
            report.moved.push(name.to_owned());
        }
        return Ok(());
    }
    // Copies that cannot be compared (unreadable, too large) stand alone.
    let mut groups: Vec<Vec<Candidate>> = Vec::new();
    for candidate in candidates {
        match groups.iter_mut().find(|group| {
            candidate.fingerprint.is_some() && group[0].fingerprint == candidate.fingerprint
        }) {
            Some(group) => group.push(candidate),
            None => groups.push(vec![candidate]),
        }
    }
    // The newest copy wins; on a tie, the shared folder's, then the earlier
    // source's (candidates arrive in source order).
    let newest = |group: &[Candidate]| group.iter().map(|c| c.modified_ms).max().unwrap_or(0);
    let winner = (0..groups.len())
        .rev()
        .max_by_key(|&index| {
            let group = &groups[index];
            (newest(group), group.iter().any(in_shared))
        })
        .unwrap_or(0);
    let keep = groups.remove(winner);
    let mut parked = Vec::new();
    let id = conflict_id(name, project_root);
    for group in groups {
        // One copy of each differing version is parked; the rest are the same.
        let representative = (0..group.len())
            .max_by_key(|&index| group[index].modified_ms)
            .unwrap_or(0);
        for (index, candidate) in group.into_iter().enumerate() {
            if index == representative {
                let dest = free_path(&conflicts.join(&id).join(candidate.source));
                tree::move_entry(&candidate.path, &dest)?;
                parked.push(ParkedCopy {
                    source: candidate.source.to_owned(),
                    path: dest.display().to_string(),
                    found_at: candidate.path.display().to_string(),
                });
            } else {
                remove_copy(&candidate, &reals)?;
                report
                    .collapsed
                    .push(format!("{name} ({})", candidate.source));
            }
        }
    }
    // The copy that stays: the shared folder's own if it is one of them, else
    // a real folder over a link, else the newest.
    let canonical = keep
        .iter()
        .position(in_shared)
        .or_else(|| keep.iter().position(|c| !c.link))
        .unwrap_or_else(|| {
            (0..keep.len())
                .max_by_key(|&index| keep[index].modified_ms)
                .unwrap_or(0)
        });
    for (index, candidate) in keep.iter().enumerate() {
        if index != canonical {
            remove_copy(candidate, &reals)?;
            report
                .collapsed
                .push(format!("{name} ({})", candidate.source));
        }
    }
    let target = shared.join(name);
    if !in_shared(&keep[canonical]) {
        tree::move_entry(&keep[canonical].path, &target)?;
        if !keep[canonical].link
            && let Some(real) = &keep[canonical].real
        {
            relocated.push((real.clone(), target.clone()));
        }
        report.moved.push(name.to_owned());
    }
    if !parked.is_empty() {
        record_conflict(conflicts, &id, name, &target, project_root, parked)?;
        report.conflicts.push(id);
    }
    Ok(())
}

/// Entries that reach the same folder are one copy, not several: a per-skill
/// link from one harness's folder into another's, say. Of each such set the
/// real folder stays (else the shared folder's link, else the first); the
/// others are links, and only the links are removed. An entry that is a real
/// folder is never removed here.
fn drop_aliases(
    name: &str,
    candidates: Vec<Candidate>,
    report: &mut MergeReport,
) -> io::Result<Vec<Candidate>> {
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let same = candidate
            .real
            .as_ref()
            .and_then(|real| kept.iter().position(|k| k.real.as_ref() == Some(real)));
        let Some(index) = same else {
            kept.push(candidate);
            continue;
        };
        let dropped = if kept[index].link && !candidate.link {
            std::mem::replace(&mut kept[index], candidate)
        } else {
            candidate
        };
        if dropped.link {
            tree::remove_link(&dropped.path)?;
            report
                .collapsed
                .push(format!("{name} ({}, a link)", dropped.source));
        }
    }
    // A link in the shared folder to a real folder kept elsewhere is gone now,
    // so the real folder moves into its place.
    Ok(kept)
}

/// Remove a copy the merge does not keep: only the link when it is one. A real
/// folder that another copy still in play resolves into is left alone.
fn remove_copy(candidate: &Candidate, reals: &[PathBuf]) -> io::Result<()> {
    if !candidate.link
        && let Some(real) = &candidate.real
        && reals
            .iter()
            .any(|other| other != real && other.starts_with(real))
    {
        return Err(io::Error::other(format!(
            "{} holds another copy; left in place",
            candidate.path.display()
        )));
    }
    tree::remove_entry(&candidate.path)
}

/// The conflict ID for skill `name`: the name itself, or `name@<key>` for a
/// project's, so the same name in two places never shares a folder.
pub(super) fn conflict_id(name: &str, project_root: Option<&Path>) -> String {
    match project_root {
        None => name.to_owned(),
        Some(root) => format!("{name}@{}", project_key(root)),
    }
}

fn project_key(root: &Path) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `path`, or `path-2`, `path-3`… when it is taken.
fn free_path(path: &Path) -> PathBuf {
    let mut candidate = path.to_path_buf();
    let mut n = 2;
    while candidate.symlink_metadata().is_ok() {
        candidate = path.with_file_name(format!(
            "{}-{n}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        n += 1;
    }
    candidate
}

/// Park the copy at `from` (found in `source`'s folder) as a conflict with the
/// skill agents use at `current`. Returns the conflict's ID.
pub(super) fn park(
    conflicts: &Path,
    name: &str,
    from: &Path,
    source: &str,
    current: &Path,
    project_root: Option<&Path>,
) -> io::Result<String> {
    let id = conflict_id(name, project_root);
    let dest = free_path(&conflicts.join(&id).join(source));
    tree::move_entry(from, &dest)?;
    let parked = ParkedCopy {
        source: dest
            .file_name()
            .map_or_else(|| source.to_owned(), |n| n.to_string_lossy().into_owned()),
        path: dest.display().to_string(),
        found_at: from.display().to_string(),
    };
    record_conflict(conflicts, &id, name, current, project_root, vec![parked])?;
    Ok(id)
}

fn record_conflict(
    conflicts: &Path,
    id: &str,
    name: &str,
    current: &Path,
    project_root: Option<&Path>,
    parked: Vec<ParkedCopy>,
) -> io::Result<()> {
    let dir = conflicts.join(id);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(CONFLICT_RECORD);
    let mut record = read_record(&path).unwrap_or_else(|| ConflictRecord {
        name: name.to_owned(),
        project_root: project_root.map(|root| root.display().to_string()),
        current: current.display().to_string(),
        parked: Vec::new(),
    });
    record.parked.extend(parked);
    write_record(&path, &record)
}

pub(super) fn read_record(path: &Path) -> Option<ConflictRecord> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(super) fn write_record(path: &Path, record: &ConflictRecord) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    crate::fs_retry::rename(&tmp, path)
}

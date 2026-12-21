//! Skill folders on disk: comparing, timing, copying and moving them, and the
//! directory links that put a shared skill in Claude's folder.

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::{COPY_MARKER, MANAGED_MARKER};

/// Files that say nothing about a skill's content.
fn ignored(name: &str) -> bool {
    matches!(name, ".DS_Store" | MANAGED_MARKER | COPY_MARKER)
}

/// The most a skill folder may hold for two copies to be compared. Larger ones
/// are never taken for identical.
const MAX_FINGERPRINT_BYTES: u64 = 64 * 1024 * 1024;

/// A digest of a skill folder's files (paths and contents, in order), or
/// `None` when it cannot be read or is too large to compare. `dir` itself may
/// be a link; links inside it are compared by where they point.
pub(super) fn fingerprint(dir: &Path) -> Option<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut budget = MAX_FINGERPRINT_BYTES;
    hash_dir(dir, Path::new(""), &mut hasher, &mut budget).ok()?;
    Some(hasher.finalize().into())
}

fn hash_dir(dir: &Path, rel: &Path, hasher: &mut Sha256, budget: &mut u64) -> io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        if ignored(&name.to_string_lossy()) {
            continue;
        }
        let rel = rel.join(&name);
        let kind = entry.file_type()?;
        let key = rel.to_string_lossy().replace('\\', "/");
        if kind.is_symlink() {
            hasher.update(b"L");
            hasher.update(key.as_bytes());
            hasher.update([0]);
            hasher.update(
                std::fs::read_link(entry.path())?
                    .to_string_lossy()
                    .as_bytes(),
            );
            hasher.update([0]);
        } else if kind.is_dir() {
            hasher.update(b"D");
            hasher.update(key.as_bytes());
            hasher.update([0]);
            hash_dir(&entry.path(), &rel, hasher, budget)?;
        } else {
            let bytes = std::fs::read(entry.path())?;
            *budget = budget
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| io::Error::other("skill too large to compare"))?;
            hasher.update(b"F");
            hasher.update(key.as_bytes());
            hasher.update([0]);
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    Ok(())
}

/// The newest modification time of any file in a skill folder (following
/// `dir` itself when it is a link), in Unix milliseconds. A folder's own time
/// changes with renames, so only files count; 0 when there are none.
pub(super) fn newest_modified_ms(dir: &Path) -> i64 {
    fn walk(dir: &Path, newest: &mut i64, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if ignored(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < 16 {
                walk(&entry.path(), newest, depth + 1);
            } else if let Ok(meta) = entry.path().symlink_metadata() {
                *newest = (*newest).max(modified_ms(&meta));
            }
        }
    }
    let mut newest = 0;
    walk(dir, &mut newest, 0);
    newest
}

pub(super) fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Whether `path` itself is a link: a symlink, or on Windows a junction.
pub(super) fn is_link(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| {
        if meta.file_type().is_symlink() {
            return true;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            return meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        }
        #[allow(unreachable_code)]
        false
    })
}

/// Where the link at `link` points, made absolute against its folder.
pub(super) fn link_target(link: &Path) -> Option<PathBuf> {
    let target = std::fs::read_link(link).ok()?;
    let target = if target.is_absolute() {
        target
    } else {
        link.parent()?.join(target)
    };
    Some(normalize(&target))
}

/// `path` with `.` and `..` folded lexically (links are not resolved).
pub(super) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Remove a link itself, never what it points at.
pub(super) fn remove_link(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        // A directory symlink or junction is removed as a directory.
        crate::fs_retry::remove_dir(path).or_else(|_| crate::fs_retry::remove_file(path))
    }
    #[cfg(not(windows))]
    {
        crate::fs_retry::remove_file(path)
    }
}

/// Remove a skill entry: only the link when it is one, else the folder.
pub(super) fn remove_entry(path: &Path) -> io::Result<()> {
    if is_link(path) {
        remove_link(path)
    } else {
        crate::fs_retry::remove_dir_all(path)
    }
}

/// Make `link` show the folder at `target`. `relative` is the text a symlink
/// should hold (for links committed in a repository); junctions and copies
/// always use `target`. Where Windows allows neither a symlink nor a junction,
/// a copy marked with [`COPY_MARKER`], which the link pass keeps current.
pub(super) fn link_dir(target: &Path, link: &Path, relative: Option<&Path>) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(relative.unwrap_or(target), link)
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(relative.unwrap_or(target), link).is_ok() {
            return Ok(());
        }
        if junction::create(target, link).is_ok() {
            return Ok(());
        }
        // A failed junction call may leave an empty folder behind.
        let _ = std::fs::remove_dir(link);
        copy_tree(target, link)?;
        mark_copy(target, link)
    }
}

/// Mark the folder at `copy` as PurePoint's copy of `target`: the marker holds
/// the target and the fingerprint of what was written, so an edit to the copy
/// shows.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn mark_copy(target: &Path, copy: &Path) -> io::Result<()> {
    let written = fingerprint(copy)
        .ok_or_else(|| io::Error::other(format!("cannot read {}", copy.display())))?;
    let hex: String = written.iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::write(
        copy.join(COPY_MARKER),
        format!("{}\n{hex}\n", target.display()),
    )
}

/// The fingerprint a marked copy had when PurePoint wrote it.
pub(super) fn copy_fingerprint(copy: &Path) -> Option<[u8; 32]> {
    let marker = std::fs::read_to_string(copy.join(COPY_MARKER)).ok()?;
    let hex = marker.lines().nth(1)?.trim();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Copy the skill folder at `from` (following it when it is a link) to a new
/// folder `to`, leaving out PurePoint's markers. Links inside are copied as
/// links.
pub(super) fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_str(), Some(MANAGED_MARKER | COPY_MARKER)) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = std::fs::read_link(&src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &dst)?;
            #[cfg(windows)]
            {
                let absolute = link_target(&src).unwrap_or(target);
                if absolute.is_dir() {
                    link_dir(&absolute, &dst, None)?;
                } else {
                    std::fs::copy(&absolute, &dst)?;
                }
            }
        } else if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Move the skill entry at `from` to `to`, which must not exist. A link moves
/// as a link to the same absolute place (a relative one would break); a
/// folder is renamed, or copied and removed across file systems. Anything
/// already at `to` is an error: Windows' rename would replace it.
pub(super) fn move_entry(from: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is in the way", to.display()),
        ));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if is_link(from) {
        let target = link_target(from)
            .ok_or_else(|| io::Error::other(format!("cannot read link {}", from.display())))?;
        link_dir(&target, to, None)?;
        return remove_link(from);
    }
    if crate::fs_retry::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_tree(from, to)?;
    crate::fs_retry::remove_dir_all(from)
}

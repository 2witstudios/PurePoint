//! Daemon file and git requests (MACH-007): every path is canonicalized and
//! confined to a registered project root, one of its worktrees, or an agent
//! transcript directory under the daemon user's home.

use pu_core::canon::CanonicalPath;
use std::collections::VecDeque;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use pu_core::manifest;
use pu_core::protocol::{BATCH_BYTES, CHUNK_BYTES, DataPart, FsEntry, Request, Response, json_len};
use pu_core::worktree_layout::WorktreeLayout;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::Engine;
use crate::parts::{Gone, Parts, Room};
use crate::principal::Principal;

/// Agent transcript directories, relative to the daemon user's `$HOME`.
const TRANSCRIPT_DIRS: [&str; 3] = [
    ".claude/projects",
    ".codex/sessions",
    ".local/share/opencode",
];
/// Per-stream cap for `git_exec` stdout and stderr.
const GIT_EXEC_OUTPUT_CAP: usize = 8 * 1024 * 1024;
const GIT_EXEC_PROGRAMS: [&str; 2] = ["git", "gh"];
/// Upper bound on `fs_read`'s `max_bytes`, whatever the client asks for.
const FS_READ_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Upper bound on `fs_list`'s `max_entries`.
const FS_LIST_MAX_ENTRIES: usize = 100_000;
/// The longest JSON one `fs_list` is: past it the listing is cut short, as it
/// is past its entries.
const FS_LIST_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Upper bound on `git_exec`'s `timeout_ms`.
const GIT_EXEC_MAX_TIMEOUT_MS: u64 = 120_000;
/// How long `fs_list` waits for `git check-ignore`.
const CHECK_IGNORE_TIMEOUT: Duration = Duration::from_secs(10);
/// Prepended to every `git_exec` git command (after the client's arguments
/// are checked): repository config can't run an fsmonitor hook or hooks.
/// `safe.bareRepository=explicit`: a directory a client planted with `HEAD`,
/// `objects/`, `refs/` and a `config` is never taken for a repository.
const GIT_EXEC_PREFIX: [&str; 6] = [
    "-c",
    "core.fsmonitor=",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "safe.bareRepository=explicit",
];

/// Global options git may receive before its subcommand. Everything else that
/// redirects the repository, config or helper programs (`-C`, `--git-dir`,
/// `--work-tree`, `--exec-path`, `--namespace`, `--config-env`, …) is refused.
const GIT_GLOBAL_FLAGS: [&str; 7] = [
    "--literal-pathspecs",
    "--glob-pathspecs",
    "--noglob-pathspecs",
    "--icase-pathspecs",
    "--no-pager",
    "--no-optional-locks",
    "--no-replace-objects",
];
/// Config keys `-c` may set (lowercase): display-only settings.
const GIT_CONFIG_KEYS: [&str; 1] = ["core.quotepath"];
/// The read-only subcommands `GitService.swift` runs. A positive allowlist:
/// aliases, writers (`config`, `worktree`, `init`, `bundle`, `format-patch`,
/// …) and any subcommand git adds later are refused.
const GIT_ALLOWED_SUBCOMMANDS: [&str; 10] = [
    "status",
    "diff",
    "diff-tree",
    "log",
    "rev-parse",
    "rev-list",
    "merge-base",
    "ls-files",
    "for-each-ref",
    "symbolic-ref",
];
/// gh commands (and subcommands) the app runs (`GitService.swift`); extensions,
/// aliases and everything else are refused. Options are checked in `check_gh_args`.
const GH_ALLOWED: [(&str, &[&str]); 2] = [("pr", &["list", "diff"]), ("auth", &["status"])];

fn fs_error(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

fn not_allowed(path: &Path) -> Response {
    fs_error(
        "path_not_allowed",
        format!(
            "{} is outside registered projects, their worktrees and agent transcript directories",
            path.display()
        ),
    )
}

fn io_error(path: &Path, e: &std::io::Error) -> Response {
    match e.kind() {
        std::io::ErrorKind::NotFound => {
            fs_error("not_found", format!("{} does not exist", path.display()))
        }
        _ => fs_error("io_error", format!("{}: {e}", path.display())),
    }
}

fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Whether a manifest worktree path is one the daemon itself would have made
/// for `project_root`. `Diff` and `Pulse` run git there, and the manifest is
/// client-writable through `fs_write`.
pub(crate) async fn is_trusted_worktree(project_root: &str, path: &Path) -> bool {
    let (root, path) = (project_root.to_string(), path.to_path_buf());
    tokio::task::spawn_blocking(move || is_trusted_worktree_path(&root, &path))
        .await
        .unwrap_or(false)
}

fn is_trusted_worktree_path(project_root: &str, path: &Path) -> bool {
    let root = Path::new(project_root);
    let Ok(project) = root.canonical() else {
        return false;
    };
    let Some(worktrees) = worktree_home(root) else {
        return false;
    };
    let home = pu_core::paths::home_dir().ok();
    trusted_worktree(path, &worktrees, &project, home.as_deref()).is_some()
}

/// The project's canonical worktree home, when it exists (see
/// `WorktreeLayout`).
fn worktree_home(project_root: &Path) -> Option<PathBuf> {
    WorktreeLayout::for_project(project_root)
        .ok()?
        .canonical_home()
}

/// A manifest worktree path is trusted only where the daemon creates
/// worktrees: strictly inside the project's worktree home (canonicalized;
/// see `WorktreeLayout`), and never `/` or an ancestor of the project root
/// or `$HOME`.
fn trusted_worktree(
    worktree: &Path,
    worktree_home: &Path,
    project: &Path,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let canonical = worktree.canonical().ok()?;
    let inside = canonical.starts_with(worktree_home) && canonical != worktree_home;
    let too_broad = canonical.parent().is_none()
        || project.starts_with(&canonical)
        || home.is_some_and(|home| home.starts_with(&canonical));
    (inside && !too_broad).then_some(canonical)
}

/// Canonical directories fs requests may touch. Agent transcript
/// directories are read-only: `fs_write` and `fs_delete` use `writable`.
#[derive(Debug, Default)]
struct FsRoots {
    /// Project roots and their worktrees.
    writable: Vec<PathBuf>,
    /// `writable` plus the agent transcript directories.
    all: Vec<PathBuf>,
}

fn allowed_roots(projects: &[String], home: Option<&Path>) -> FsRoots {
    let mut roots = Vec::new();
    for project in projects {
        let root = Path::new(project);
        // However it got registered (legacy registry entry, auto-registration of a
        // directory with a PurePoint manifest such as `$HOME`), a root this broad
        // would expose the whole home directory: it is never an fs root. Nor is
        // one swapped for a link into a hidden home directory.
        let Some(canonical) = project_fs_root(root, home) else {
            continue;
        };
        if let (Some(worktrees), Ok(m)) = (worktree_home(root), manifest::read_manifest(root)) {
            roots.extend(m.worktrees.values().filter_map(|wt| {
                trusted_worktree(Path::new(&wt.path), &worktrees, &canonical, home)
            }));
        }
        roots.push(canonical);
    }
    let mut all = roots.clone();
    if let Some(home) = home {
        all.extend(
            TRANSCRIPT_DIRS
                .iter()
                .filter_map(|dir| home.join(dir).canonical().ok()),
        );
    }
    FsRoots {
        writable: roots,
        all,
    }
}

/// The person's skills folder (`~/.agents/skills`), which the Agents & skills
/// page edits, and the folder each skill in it links to (a skill can be the
/// person's link to a checkout of their own). A link target is a root only
/// when it is a skill (a folder with a `SKILL.md`), is not `$HOME` or above
/// it, does not hold the skills folder, and is not in a dot-directory of
/// `$HOME`: a link such as `notes -> ~` must not open the home directory.
fn add_skill_roots(roots: &mut FsRoots, skills: &Path, home: Option<&Path>) {
    let Ok(dir) = skills.canonical() else {
        return;
    };
    let mut found = vec![dir.clone()];
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if let Ok(target) = entry.path().canonical()
                && pu_core::skills::is_skill_dir(&target)
                && !target.starts_with(&dir)
                && !dir.starts_with(&target)
                && !is_home_or_above(&target, home)
                && !in_hidden_home_dir(&target, home)
            {
                found.push(target);
            }
        }
    }
    roots.writable.extend(found.iter().cloned());
    roots.all.extend(found);
}

/// Whether a write or delete at `path` would change one of PurePoint's
/// built-in skills, which only an update of the app changes: `path` is in one
/// or holds one.
fn touches_builtin_skill(path: &str, builtins: &[PathBuf]) -> bool {
    resolve_existing_prefix(Path::new(path)).is_ok_and(|resolved| {
        builtins
            .iter()
            .any(|dir| is_inside(&resolved, dir) || is_inside(dir, &resolved))
    })
}

/// Whether `path` is `dir` or inside it, both resolved: by its spelling, or
/// else by identity under another name (see [`file_id`]).
fn is_inside(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
        || file_id(dir).is_some_and(|id| path.ancestors().any(|at| file_id(at) == Some(id)))
}

/// Whether a request at `path` is about the person's skills folder `skills`,
/// wherever that folder is and whether or not a project contains it: `path`
/// is in it, or `removes` it (it, a folder that holds it, or its link).
pub(crate) fn in_persons_skills(path: &str, skills: &Path, removes: bool) -> bool {
    let (Some(path), Ok(real)) = (
        resolve_addressed(path, !removes),
        resolve_existing_prefix(skills),
    ) else {
        return false;
    };
    let link = || {
        let link = resolve_existing_prefix(skills.parent()?).ok()?;
        Some(link.join(skills.file_name()?))
    };
    is_inside(&path, &real)
        || removes
            && (is_inside(&real, &path) || link().is_some_and(|link| is_inside(&link, &path)))
}

/// Whether writing the file at `path` changes a skill in the person's folder
/// `skills`, by whatever path: the folder may only link to the skill or to its
/// `SKILL.md`, and to a folder that becomes a skill with this file.
pub(crate) fn changes_persons_skill(path: &str, skills: &Path) -> bool {
    if in_persons_skills(path, skills, false) {
        return true;
    }
    let (Some(path), Ok(entries)) = (resolve_addressed(path, true), std::fs::read_dir(skills))
    else {
        return false;
    };
    let is = |file: &Path| {
        file.canonicalize()
            .is_ok_and(|file| is_inside(&path, &file))
    };
    entries.flatten().any(|entry| {
        if entry.file_name().to_string_lossy().starts_with('.') {
            return false;
        }
        let dir = entry.path();
        let names_it = (path.file_name()).is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"));
        is(&dir.join("SKILL.md"))
            || pu_core::skills::is_skill_dir(&dir) && is(&dir)
            || names_it
                && dir.canonicalize().is_ok_and(|dir| {
                    let parent = path.parent();
                    parent.is_some_and(|at| is_inside(at, &dir) && is_inside(&dir, at))
                })
    })
}

/// Where the person's skills folder `skills` (`~/.agents/skills`) is for
/// another member of the mesh, or `None` when it is not theirs to reach. The
/// person may keep it elsewhere through a link, but as for a project
/// ([`project_fs_root`]) never at `$HOME`, above it, or in another of its
/// dot-directories.
fn member_skills_dir(skills: &Path) -> Option<PathBuf> {
    let agents = skills.parent()?;
    let home = agents.parent()?;
    let real = resolve_existing_prefix(skills).ok()?;
    if is_home_or_above(&real, Some(home)) {
        return None;
    }
    let linked = std::fs::symlink_metadata(agents).is_ok_and(|meta| is_link(&meta));
    let own =
        !linked && resolve_existing_prefix(agents).is_ok_and(|agents| real.starts_with(agents));
    (own || !in_hidden_home_dir(&real, Some(home))).then_some(real)
}

/// The skill folders another member of the mesh may reach: the person's, and
/// each registered project's. A link never leads out of the one asked for.
pub(crate) struct SkillReach {
    /// The person's folder, wherever it is.
    persons: Option<PathBuf>,
    /// The same, when members may reach it.
    open: Option<PathBuf>,
    projects: Vec<(String, Vec<PathBuf>)>,
}

impl SkillReach {
    pub(crate) fn new(skills: &Path, projects: &[String], home: Option<&Path>) -> Self {
        Self {
            persons: resolve_existing_prefix(skills).ok(),
            open: member_skills_dir(skills),
            projects: project_bases(projects, home),
        }
    }

    /// Whether `path` resolves inside the person's folder, or inside project
    /// `root` and not in the person's folder.
    pub(crate) fn holds(&self, path: &Path, root: Option<&Path>) -> bool {
        let Ok(path) = resolve_existing_prefix(path) else {
            return false;
        };
        let within = |dir: &Option<PathBuf>| dir.as_ref().is_some_and(|dir| is_inside(&path, dir));
        match root {
            None => within(&self.open),
            Some(root) => {
                !within(&self.persons)
                    && deepest_project(&self.projects, &path)
                        .is_some_and(|project| Path::new(project) == root)
            }
        }
    }

    /// Whether every link in the folder `dir` stays where [`Self::holds`] says.
    pub(crate) fn holds_links(&self, dir: &Path, root: Option<&Path>) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return true;
        };
        entries.flatten().all(|entry| {
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if is_link(&meta) => self.holds(&path, root),
                Ok(meta) if meta.is_dir() => self.holds_links(&path, root),
                _ => true,
            }
        })
    }
}

/// The registered project `path` is in (MACH-007's confinement, review
/// #1): the most specific project whose root, or one of whose trusted
/// worktrees, contains the canonical path. `None` outside every project.
/// With `follow_leaf == false` (matching `fs_delete`), a symlink leaf is
/// resolved in its parent directory rather than through its target.
pub(crate) fn containing_project(
    path: &str,
    projects: &[String],
    home: Option<&Path>,
    follow_leaf: bool,
) -> Option<String> {
    let resolved = resolve_addressed(path, follow_leaf)?;
    deepest_project(&project_bases(projects, home), &resolved).map(str::to_string)
}

/// Where the absolute `path` leads; without `follow_leaf` its last name is
/// kept as it is.
fn resolve_addressed(path: &str, follow_leaf: bool) -> Option<PathBuf> {
    let input = Path::new(path);
    if !input.is_absolute() {
        return None;
    }
    if follow_leaf {
        return resolve_existing_prefix(input).ok();
    }
    let Component::Normal(name) = input.components().next_back()? else {
        return None;
    };
    Some(resolve_existing_prefix(input.parent()?).ok()?.join(name))
}

/// Each project's own folders: its root and its trusted worktrees.
fn project_bases(projects: &[String], home: Option<&Path>) -> Vec<(String, Vec<PathBuf>)> {
    projects
        .iter()
        .filter_map(|project| {
            let root = Path::new(project);
            let canonical = project_fs_root(root, home)?;
            let mut bases = vec![canonical.clone()];
            if let (Some(worktrees), Ok(m)) = (worktree_home(root), manifest::read_manifest(root)) {
                bases.extend(m.worktrees.values().filter_map(|wt| {
                    trusted_worktree(Path::new(&wt.path), &worktrees, &canonical, home)
                }));
            }
            Some((project.clone(), bases))
        })
        .collect()
}

/// The project whose folder is the closest one around `resolved`.
fn deepest_project<'a>(projects: &'a [(String, Vec<PathBuf>)], resolved: &Path) -> Option<&'a str> {
    projects
        .iter()
        .filter_map(|(project, bases)| {
            let depth = bases
                .iter()
                .filter(|base| resolved.starts_with(base))
                .map(|base| base.components().count())
                .max()?;
            Some((depth, project))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, project)| project.as_str())
}

/// Whether `project_root` is too broad to register: `/`, `$HOME`, or an
/// ancestor of `$HOME` (registering it would expose the whole home directory
/// to fs requests).
pub(crate) fn is_too_broad_project_root(project_root: &Path, home: Option<&Path>) -> bool {
    let root = project_root
        .canonical()
        .unwrap_or_else(|_| project_root.to_path_buf());
    if root.parent().is_none() {
        return true;
    }
    home.is_some_and(|home| {
        let home = home.canonical().unwrap_or_else(|_| home.to_path_buf());
        home.starts_with(&root)
    })
}

/// [`is_too_broad_project_root`], with `$HOME` and its ancestors also
/// recognised under another name (see [`file_id`]). For project fs roots and
/// peer placement (ruling 9): it opens each ancestor of `$HOME`, which the
/// scope check every request runs must not pay for (MESH-ISSUE.52).
fn is_home_or_above(root: &Path, home: Option<&Path>) -> bool {
    if is_too_broad_project_root(root, home) {
        return true;
    }
    let (Some(home), Some(id)) = (home, file_id(root)) else {
        return false;
    };
    let home = home.canonical().unwrap_or_else(|_| home.to_path_buf());
    home.ancestors()
        .any(|ancestor| file_id(ancestor) == Some(id))
}

/// An existing file's identity (Unix: device and inode; Windows: volume
/// serial and file index). A canonical path does not name a folder uniquely:
/// on macOS a firmlink names it twice (`/System/Volumes/Data/Users/me` is
/// `/Users/me`) and `realpath` keeps either name; on Windows an
/// administrative share (`\\localhost\C$\Users\me`) reaches the profile by a
/// path the drive letter's never matches. So `$HOME` is recognised by
/// identity, not only by its spelling (MESH-ISSUE.67).
#[cfg(unix)]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn file_id(path: &Path) -> Option<(u32, u32, u32)> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    };
    // No access asked for: only the identity is read. Backup semantics opens
    // a directory.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    // SAFETY: the struct is plain integers, for which all zeroes is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is an open handle and `info` outlives the call.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    (ok != 0).then_some((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

/// Whether `path` lies in one of `$HOME`'s dot-directories (`~/.ssh`,
/// `~/.pu`, `~/.config`, …).
fn in_hidden_home_dir(path: &Path, home: Option<&Path>) -> bool {
    let Some(home) = home else {
        return false;
    };
    let home = home.canonical().unwrap_or_else(|_| home.to_path_buf());
    // `$HOME` by its spelling, or else by identity under another name (see
    // `file_id`).
    let rest = path.strip_prefix(&home).ok().or_else(|| {
        let id = file_id(&home)?;
        path.ancestors()
            .skip(1)
            .find(|ancestor| file_id(ancestor) == Some(id))
            .and_then(|ancestor| path.strip_prefix(ancestor).ok())
    });
    rest.and_then(|rest| rest.components().next())
        .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with('.'))
}

/// The canonical location of registered project `root`, if it may be an fs
/// root. A root too broad never is. Nor is one that now resolves into a
/// dot-directory of `$HOME` though it was registered elsewhere (roots are
/// registered canonical): its folder was replaced by a link since, and
/// following it would open that directory (MESH-ISSUE.57, ruling 9).
fn project_fs_root(root: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let canonical = root.canonical().ok()?;
    if is_home_or_above(&canonical, home) {
        return None;
    }
    if in_hidden_home_dir(&canonical, home) && !in_hidden_home_dir(root, home) {
        return None;
    }
    Some(canonical)
}

/// Where a peer asks to register a project (Rev 2.8.2 ruling 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeerPlacement {
    /// Inside the parent folder of a project already registered here (one
    /// whose parent is not `$HOME` or above it): the `projects` grant is enough.
    BesideAProject,
    /// Anywhere else a project may be registered: `machine_home` is needed.
    Elsewhere,
    /// Never for a peer: too broad (`/`, `$HOME` or an ancestor), inside a
    /// dot-directory of `$HOME` (`~/.ssh`, `~/.pu`, `~/.config`, …), or a
    /// path that cannot be resolved safely.
    Never,
}

/// Where `root` lies for a peer that asks to register it (ruling 9): a
/// `projects` grant must not become a way into the home folder.
pub(crate) fn peer_placement(
    root: &str,
    projects: &[String],
    home: Option<&Path>,
) -> PeerPlacement {
    let input = Path::new(root);
    if !input.is_absolute() {
        return PeerPlacement::Never;
    }
    let Ok(resolved) = resolve_existing_prefix(input) else {
        return PeerPlacement::Never;
    };
    if is_home_or_above(&resolved, home) {
        return PeerPlacement::Never;
    }
    if in_hidden_home_dir(&resolved, home) {
        return PeerPlacement::Never;
    }
    let beside = projects
        .iter()
        .filter_map(|project| Path::new(project).canonical().ok())
        .filter_map(|project| project.parent().map(Path::to_path_buf))
        .filter(|parent| !is_home_or_above(parent, home))
        .any(|parent| resolved != parent && resolved.starts_with(&parent));
    if beside {
        PeerPlacement::BesideAProject
    } else {
        PeerPlacement::Elsewhere
    }
}

/// Resolves `path` to a real path inside `roots`.
///
/// The existing prefix is canonicalized (resolving `..` and symlinks); a
/// missing tail may only contain plain names. With `follow_leaf == false`
/// the final component is kept as-is so a symlink itself can be removed.
#[allow(clippy::result_large_err)]
fn resolve_confined(path: &str, roots: &[PathBuf], follow_leaf: bool) -> Result<PathBuf, Response> {
    let input = Path::new(path);
    if !input.is_absolute() {
        return Err(fs_error(
            "path_not_allowed",
            format!("{path} is not an absolute path"),
        ));
    }
    let resolved = if follow_leaf {
        resolve_existing_prefix(input)?
    } else {
        let name = match input.components().next_back() {
            Some(Component::Normal(name)) if is_plain_name(name) => name.to_owned(),
            _ => return Err(not_allowed(input)),
        };
        let parent = input.parent().ok_or_else(|| not_allowed(input))?;
        resolve_existing_prefix(parent)?.join(name)
    };
    if roots.iter().any(|root| resolved.starts_with(root)) {
        Ok(resolved)
    } else {
        Err(not_allowed(&resolved))
    }
}

#[allow(clippy::result_large_err)]
fn resolve_existing_prefix(input: &Path) -> Result<PathBuf, Response> {
    resolve_existing_prefix_with(input, |path| path.canonical())
}

/// [`resolve_existing_prefix`], with the canonicalization it uses given.
#[allow(clippy::result_large_err)]
fn resolve_existing_prefix_with(
    input: &Path,
    canonical: impl Fn(&Path) -> std::io::Result<PathBuf>,
) -> Result<PathBuf, Response> {
    for ancestor in input.ancestors() {
        let Ok(canonical) = canonical(ancestor) else {
            continue;
        };
        let tail = input
            .strip_prefix(ancestor)
            .map_err(|_| not_allowed(input))?;
        let names = tail.components().count();
        let mut resolved = canonical;
        for (i, component) in tail.components().enumerate() {
            match component {
                Component::Normal(name) if is_plain_name(name) => resolved.push(name),
                Component::CurDir => {}
                _ => return Err(not_allowed(input)),
            }
            // Below the deepest resolvable ancestor an entry that exists is a
            // dangling link, whose target could be anywhere, or a file or
            // directory that could not be opened just then (on Windows, one
            // another writer is creating or deleting, MESH-ISSUE.44). Only a
            // plain last name is safe to take as is: it names itself.
            if i == 0
                && let Ok(meta) = std::fs::symlink_metadata(&resolved)
                && (is_link(&meta) || names > 1)
            {
                return Err(not_allowed(input));
            }
        }
        return Ok(resolved);
    }
    Err(not_allowed(input))
}

/// Whether `name` names a file and nothing more: on Windows not a stream of
/// one (`a:b`) or a device.
fn is_plain_name(name: &std::ffi::OsStr) -> bool {
    let special =
        cfg!(windows) && pu_core::validation::has_windows_meaning(&name.to_string_lossy());
    !special
}

/// A symlink, or on Windows any reparse point (a junction, a mount point).
fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Paths (of `candidates`) that git ignores in the repository containing `dir`.
/// Non-repositories and git failures report nothing as ignored.
fn git_ignored(
    dir: &Path,
    roots: &[PathBuf],
    candidates: &[String],
) -> std::collections::HashSet<String> {
    let mut ignored = std::collections::HashSet::new();
    if candidates.is_empty() {
        return ignored;
    }
    #[cfg(unix)]
    use std::os::unix::process::CommandExt as _;
    // The same hardening as `git_exec`: a listing must not run what a planted
    // or cloned bare repository configures (fsmonitor, hooks, ...).
    let mut command = pu_core::git_env::git();
    command
        .args(global_excludes_args())
        .args(exec_args(
            "git",
            strings_of(&["check-ignore", "--stdin", "-z"]),
        ))
        .envs(exec_env("git"));
    if let Some(ceiling) = git_ceiling(dir, roots) {
        command.env("GIT_CEILING_DIRECTORIES", ceiling);
    }
    command
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Own process group, so a timeout also stops anything git spawned. On
    // Windows: no console window, and a timeout kills the whole tree
    // (`kill_process_group`).
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn();
    let Ok(mut child) = child else {
        return ignored;
    };
    let mut input = Vec::new();
    for path in candidates {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return ignored;
    };
    // Write from a separate thread so a full stdout pipe can't deadlock us.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let reader = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut output = Vec::new();
            let _ = stdout.read_to_end(&mut output);
            output
        })
    });
    let deadline = std::time::Instant::now() + CHECK_IGNORE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                // Timed out (or can't wait): report nothing as ignored.
                kill_process_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                if let Some(reader) = reader {
                    let _ = reader.join();
                }
                return ignored;
            }
        }
    }
    let _ = writer.join();
    let output = reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    for path in output.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        ignored.insert(String::from_utf8_lossy(path).into_owned());
    }
    ignored
}

fn fs_list(
    path: &str,
    roots: &[PathBuf],
    recursive: bool,
    include_hidden: bool,
    max_entries: usize,
    most: usize,
) -> Response {
    let dir = match resolve_confined(path, roots, true) {
        Ok(dir) => dir,
        Err(e) => return e,
    };
    match std::fs::metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return fs_error(
                "not_a_directory",
                format!("{} is not a directory", dir.display()),
            );
        }
        Err(e) => return io_error(&dir, &e),
    }

    let mut entries = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    let mut queue = VecDeque::from([dir.clone()]);
    'walk: while let Some(current) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(&current) else {
            // Unreadable subdirectories are skipped; only the requested one must open.
            if current == dir {
                return fs_error("io_error", format!("cannot read {}", dir.display()));
            }
            continue;
        };
        let mut children: Vec<_> = read.filter_map(Result::ok).collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let name = child.file_name().to_string_lossy().into_owned();
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            let child_path = child.path();
            if entries.len() >= max_entries {
                truncated = true;
                break 'walk;
            }
            let Ok(link_meta) = std::fs::symlink_metadata(&child_path) else {
                continue;
            };
            let is_symlink = link_meta.file_type().is_symlink();
            let meta = if is_symlink {
                std::fs::metadata(&child_path).unwrap_or(link_meta)
            } else {
                link_meta
            };
            let is_dir = meta.is_dir();
            // Never descend through symlinks (cycles, escapes) or into `.git`.
            if recursive && is_dir && !is_symlink && name != ".git" {
                queue.push_back(child_path.clone());
            }
            let entry = FsEntry {
                name,
                path: path_string(&child_path),
                is_dir,
                is_symlink,
                size: if is_dir { 0 } else { meta.len() },
                modified_ms: modified_ms(&meta),
                ignored: false,
            };
            bytes += json_len(&entry) + 1;
            if bytes > most {
                truncated = true;
                break 'walk;
            }
            entries.push(entry);
        }
    }

    let candidates: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    let ignored = git_ignored(&dir, roots, &candidates);
    if !ignored.is_empty() {
        for entry in &mut entries {
            entry.ignored = ignored.contains(&entry.path);
        }
    }
    Response::FsListResult {
        path: path_string(&dir),
        entries,
        truncated,
    }
}

/// Lists the subdirectories of `path` so a client can choose a folder to
/// register as a project. Unlike `fs_list` it is not confined to registered
/// roots — there is no root yet — so it never reports files, sizes or ignore
/// state: only directory names, which the socket's owner can already reach.
/// `~` (alone or as a `~/` prefix) names `home`.
fn fs_browse(
    path: &str,
    include_hidden: bool,
    max_entries: usize,
    most: usize,
    home: Option<&Path>,
) -> Response {
    let expanded = match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    };
    if !expanded.is_absolute() {
        return fs_error(
            "path_not_allowed",
            format!("{path} is not an absolute path"),
        );
    }
    let dir = match expanded.canonical() {
        Ok(dir) => dir,
        Err(e) => return io_error(&expanded, &e),
    };
    if !dir.is_dir() {
        return fs_error(
            "not_a_directory",
            format!("{} is not a directory", dir.display()),
        );
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return fs_error("io_error", format!("cannot read {}", dir.display()));
    };
    let mut children: Vec<_> = read.filter_map(Result::ok).collect();
    children.sort_by_key(|e| e.file_name());
    let mut entries = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let child_path = child.path();
        let Ok(link_meta) = std::fs::symlink_metadata(&child_path) else {
            continue;
        };
        let is_symlink = link_meta.file_type().is_symlink();
        // A symlink to a directory is a folder the user can open, as in a file dialog.
        if !(link_meta.is_dir() || is_symlink && child_path.is_dir()) {
            continue;
        }
        let entry = FsEntry {
            name,
            path: path_string(&child_path),
            is_dir: true,
            is_symlink,
            size: 0,
            modified_ms: 0,
            ignored: false,
        };
        bytes += json_len(&entry) + 1;
        if entries.len() >= max_entries || bytes > most {
            truncated = true;
            break;
        }
        entries.push(entry);
    }
    Response::FsListResult {
        path: path_string(&dir),
        entries,
        truncated,
    }
}

fn fs_stat(path: &str, roots: &[PathBuf]) -> Response {
    let resolved = match resolve_confined(path, roots, true) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match std::fs::metadata(&resolved) {
        Ok(meta) => Response::FsStatResult {
            path: path_string(&resolved),
            exists: true,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_ms: modified_ms(&meta),
            supports_exclusive_create: Some(true),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Response::FsStatResult {
            path: path_string(&resolved),
            exists: false,
            is_dir: false,
            size: 0,
            modified_ms: 0,
            supports_exclusive_create: Some(true),
        },
        Err(e) => io_error(&resolved, &e),
    }
}

/// A file being read for `fs_read`, a chunk at a time.
struct OpenRead {
    file: std::fs::File,
    path: PathBuf,
    /// As the read began: what the reply says of the file.
    meta: std::fs::Metadata,
    read: u64,
    max_bytes: u64,
}

impl OpenRead {
    /// The next [`CHUNK_BYTES`], or fewer at the end, and whether it is.
    fn next(&mut self) -> std::io::Result<(Vec<u8>, bool)> {
        let left = self.max_bytes - self.read;
        let mut data = Vec::new();
        (&mut self.file)
            .take(left.min(CHUNK_BYTES as u64))
            .read_to_end(&mut data)?;
        self.read += data.len() as u64;
        let short = data.len() < CHUNK_BYTES;
        let end = short || self.read == self.max_bytes || self.read == self.meta.len();
        Ok((data, end))
    }

    fn close(&self, last: &[u8]) -> Response {
        Response::FsReadResult {
            path: path_string(&self.path),
            data_base64: BASE64_STANDARD.encode(last),
            size: self.meta.len(),
            modified_ms: modified_ms(&self.meta),
            truncated: self.meta.len() > self.read,
        }
    }
}

#[allow(clippy::result_large_err)]
fn open_read(path: &str, roots: &[PathBuf], max_bytes: u64) -> Result<OpenRead, Response> {
    let resolved = resolve_confined(path, roots, true)?;
    // Check before opening: opening a FIFO blocks until a writer appears.
    let meta = std::fs::metadata(&resolved).map_err(|e| io_error(&resolved, &e))?;
    check_regular_file(&resolved, &meta)?;
    // O_NONBLOCK too, in case the path was swapped for a FIFO since. Windows
    // has no FIFOs in the file system (pipes live under `\\.\pipe\`, which
    // confinement never resolves to), and `resolved` is already canonical, so
    // a plain open is enough; the regular-file check below still applies.
    #[cfg(unix)]
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&resolved);
    #[cfg(windows)]
    let opened = std::fs::OpenOptions::new().read(true).open(&resolved);
    let file = opened.map_err(|e| io_error(&resolved, &e))?;
    let meta = file.metadata().map_err(|e| io_error(&resolved, &e))?;
    check_regular_file(&resolved, &meta)?;
    Ok(OpenRead {
        file,
        path: resolved,
        meta,
        read: 0,
        max_bytes: max_bytes.min(FS_READ_MAX_BYTES),
    })
}

/// Run `f` off the async runtime.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| fs_error("INTERNAL_ERROR", format!("task join error: {e}")))
}

/// [`blocking`] for a peer's `walk` through a folder, in turn with the others.
/// The walk keeps its turn and `room` to its end, for it can't be stopped:
/// devices that leave and ask again don't stack walks.
async fn walking<T: Send + 'static>(
    room: Room,
    walk: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Response> {
    static WALKS: tokio::sync::Semaphore =
        tokio::sync::Semaphore::const_new(pu_transport::budget::LISTING_BUILDS);
    let turn = WALKS.acquire().await.expect("never closed");
    blocking(move || {
        let _held = (turn, room);
        walk()
    })
    .await
}

/// Serve `fs_list`, `most` bytes of JSON at most.
fn list(request: &Request, roots: &[PathBuf], most: usize) -> Response {
    match *request {
        Request::FsList {
            ref path,
            include_hidden,
            max_entries,
            directories_only: true,
            ..
        } => fs_browse(
            path,
            include_hidden,
            max_entries.min(FS_LIST_MAX_ENTRIES),
            most,
            pu_core::paths::home_dir().ok().as_deref(),
        ),
        Request::FsList {
            ref path,
            recursive,
            include_hidden,
            max_entries,
            directories_only: false,
        } => fs_list(
            path,
            roots,
            recursive,
            include_hidden,
            max_entries.min(FS_LIST_MAX_ENTRIES),
            most,
        ),
        ref other => fs_error("INTERNAL_ERROR", format!("not a listing: {other:?}")),
    }
}

/// Serve `fs_read`, each chunk read once the last one was taken.
async fn fs_read(path: String, roots: Vec<PathBuf>, max_bytes: u64, parts: &Parts) -> Response {
    let run = async {
        let mut open = blocking(move || open_read(&path, &roots, max_bytes)).await??;
        let room = parts.room(BATCH_BYTES).await;
        loop {
            let (after, read) = blocking(move || {
                let read = open.next();
                (open, read)
            })
            .await?;
            open = after;
            let (data, end) = read.map_err(|e| io_error(&open.path, &e))?;
            if end {
                parts.hold(room);
                return Ok(open.close(&data));
            }
            let chunk = Response::DataChunk {
                part: DataPart::Data,
                data_base64: BASE64_STANDARD.encode(&data),
            };
            parts.send(chunk).await.map_err(|_| crate::parts::gone())?;
        }
    };
    run.await.unwrap_or_else(|response: Response| response)
}

/// `fs_read` serves regular files only (not FIFOs, sockets or devices).
#[allow(clippy::result_large_err)]
fn check_regular_file(path: &Path, meta: &std::fs::Metadata) -> Result<(), Response> {
    if meta.is_dir() {
        Err(fs_error(
            "is_directory",
            format!("{} is a directory", path.display()),
        ))
    } else if !meta.is_file() {
        Err(fs_error(
            "not_a_file",
            format!("{} is not a regular file", path.display()),
        ))
    } else {
        Ok(())
    }
}

/// Daemon definitions under `<project>/.pu/` that make it run agents or commands
/// (agents, chats, triggers, swarms, templates, the manifest). Writing them is as strong
/// as `Spawn`, so fs writes and deletes leave them to the CLI; the app only
/// writes layout files there.
fn is_executable_pu_config(path: &Path) -> bool {
    // `conversations` holds what each chat is started with.
    const DIRS: [&str; 5] = ["agents", "conversations", "triggers", "swarms", "templates"];
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    parts.windows(2).any(|w| {
        let name = w[1].to_ascii_lowercase();
        w[0].eq_ignore_ascii_case(".pu")
            && (DIRS.contains(&name.as_str())
                // Both set the command each agent type runs; `config.yaml`
                // also sets the one that prepares each new worktree.
                || name == "config.yaml"
                || name == "config.local.yaml"
                // It holds the commands chat triggers run. Every version of
                // it, its lock, backup and half-written copies.
                || name.starts_with("manifest")
                // What each pull request's watch has seen and told: changed,
                // it would replay GitHub text into chats or lift the
                // comment limit (C3.5).
                || name.starts_with("pr-watches"))
    })
}

/// [`is_executable_pu_config`], also for the real path of what a root's `.pu`,
/// or a definition in it, links to.
fn reaches_executable_pu_config(path: &Path, roots: &[PathBuf]) -> bool {
    is_executable_pu_config(path)
        || roots.iter().any(|root| {
            real_pu_dir(root).is_some_and(|pu| {
                let inside = path.strip_prefix(&pu);
                inside.is_ok_and(|rest| is_executable_pu_config(&Path::new(".pu").join(rest)))
                    || linked_pu_config(&pu)
                        .iter()
                        .any(|target| path.starts_with(target))
            })
        })
}

/// Whether deleting `path` takes a root's `.pu`, or definitions it links to,
/// with it.
fn holds_pu_config(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().filter_map(|root| real_pu_dir(root)).any(|pu| {
        pu.starts_with(path) || linked_pu_config(&pu).iter().any(|to| to.starts_with(path))
    })
}

fn real_pu_dir(root: &Path) -> Option<PathBuf> {
    pu_core::paths::pu_dir(root).canonical().ok()
}

/// What the links among the daemon definitions in the folder `pu` lead to.
fn linked_pu_config(pu: &Path) -> Vec<PathBuf> {
    // A chat's earlier sessions are the deepest: `conversations/<chat>/<session>`.
    const DEPTH: usize = 3;
    let mut targets = Vec::new();
    let mut folders = vec![pu.to_owned()];
    for depth in 0..DEPTH {
        let entries = folders.iter().filter_map(|dir| std::fs::read_dir(dir).ok());
        let mut inside = Vec::new();
        for entry in entries.flatten().flatten() {
            if depth == 0 && !is_executable_pu_config(&Path::new(".pu").join(entry.file_name())) {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_symlink() => {
                    if let Some(target) = link_target(&entry.path(), 0) {
                        inside.push(target.clone());
                        targets.push(target);
                    }
                }
                Ok(kind) if kind.is_dir() => inside.push(entry.path()),
                _ => {}
            }
        }
        folders = inside;
    }
    targets
}

/// The real path `link` leads to, even when nothing is there yet.
fn link_target(link: &Path, followed: usize) -> Option<PathBuf> {
    // As many as Linux follows.
    const MOST: usize = 40;
    if let Ok(real) = link.canonical() {
        return Some(real);
    }
    let target = link.parent()?.join(std::fs::read_link(link).ok()?);
    if target.is_symlink() && followed < MOST {
        return link_target(&target, followed + 1);
    }
    resolve_existing_prefix(&target).ok()
}

/// Whether `path` is inside git metadata (any component git would read as
/// `.git`). Writes there could plant repository config such as
/// `diff.external` that a later `git_exec` would run, so fs writes and
/// deletes refuse it.
fn is_git_metadata(path: &Path) -> bool {
    path.components()
        .any(|c| is_dot_git(&c.as_os_str().to_string_lossy()))
}

/// `.git` as macOS (case-insensitive APFS/HFS+, which also ignores some
/// zero-width code points) and git itself (`is_hfs_dotgit`) see it.
fn is_dot_git(name: &str) -> bool {
    const IGNORABLE: [char; 16] = [
        '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}',
        '\u{202D}', '\u{202E}', '\u{206A}', '\u{206B}', '\u{206C}', '\u{206D}', '\u{206E}',
        '\u{206F}', '\u{FEFF}',
    ];
    let visible: String = name.chars().filter(|c| !IGNORABLE.contains(c)).collect();
    visible.eq_ignore_ascii_case(".git")
}

fn strings_of(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// git discovery stops above the innermost root containing `cwd`, so git never
/// uses an enclosing repository (a dotfiles repo at `$HOME`, say).
fn git_ceiling(cwd: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .filter(|root| cwd.starts_with(root))
        .max_by_key(|root| root.components().count())
        .and_then(|root| root.parent().map(Path::to_path_buf))
}

fn fs_write(
    path: &str,
    roots: &[PathBuf],
    data_base64: &str,
    expected_modified_ms: Option<i64>,
    create_dirs: bool,
) -> Response {
    let resolved = match resolve_confined(path, roots, true) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Err(error) = pu_core::private_fs::validate_workspace_layout_destination(Path::new(path))
    {
        return io_error(Path::new(path), &error);
    }
    if is_git_metadata(&resolved)
        || reaches_executable_pu_config(&resolved, roots)
        || pu_core::private_fs::is_workspace_layout_lock(Path::new(path))
        || pu_core::private_fs::is_workspace_layout_lock(&resolved)
    {
        return not_allowed(&resolved);
    }
    let data = match BASE64_STANDARD.decode(data_base64) {
        Ok(d) => d,
        Err(e) => return fs_error("invalid_base64", format!("data_base64: {e}")),
    };
    let Some(parent) = resolved.parent() else {
        return not_allowed(&resolved);
    };
    let is_layout = pu_core::private_fs::is_workspace_layout(&resolved);
    // Recursive deletion already protects every registered root and ancestor.
    // Reserved workspace files can only be written beside one of those roots.
    if is_layout
        && !parent
            .parent()
            .is_some_and(|root| roots.iter().any(|entry| entry == root))
    {
        return not_allowed(&resolved);
    }
    if is_layout
        && create_dirs
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return io_error(&resolved, &e);
    }
    let _layout_lock = match pu_core::private_fs::lock_workspace_layout(&resolved) {
        Ok(lock) => lock,
        Err(e) => return io_error(&resolved, &e),
    };
    for entry in [Path::new(path), resolved.as_path()] {
        if let Err(error) = pu_core::private_fs::validate_workspace_layout_destination(entry) {
            return io_error(entry, &error);
        }
    }
    let existing = match std::fs::metadata(&resolved) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return io_error(&resolved, &e),
    };
    if existing.as_ref().is_some_and(|m| m.is_dir()) {
        return fs_error(
            "is_directory",
            format!("{} is a directory", resolved.display()),
        );
    }
    let create_exclusively = expected_modified_ms == Some(-1);
    if let Some(expected) = expected_modified_ms {
        let current = existing.as_ref().map(modified_ms);
        if current.unwrap_or(-1) != expected {
            return fs_error(
                "conflict",
                format!(
                    "{} changed since it was read (expected modified_ms {expected}, found {})",
                    resolved.display(),
                    current.map_or_else(|| "missing file".into(), |c| c.to_string())
                ),
            );
        }
    }
    if !is_layout
        && create_dirs
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return io_error(&resolved, &e);
    }
    if let Err(e) = write_atomically(
        &resolved,
        parent,
        &data,
        existing.as_ref(),
        create_exclusively,
        is_layout.then(|| existing.as_ref().map_or(0, |meta| modified_ms(meta) as u64)),
    ) {
        if create_exclusively && e.kind() == std::io::ErrorKind::AlreadyExists {
            return fs_error(
                "conflict",
                "The file appeared before the conditional create",
            );
        }
        return io_error(&resolved, &e);
    }
    match std::fs::metadata(&resolved) {
        Ok(meta) => Response::FsWriteResult {
            path: path_string(&resolved),
            size: meta.len(),
            modified_ms: modified_ms(&meta),
        },
        Err(e) => io_error(&resolved, &e),
    }
}

/// Writes through a sibling temp file and rename, so readers never see a
/// half-written file. Keeps the existing file's permissions.
fn write_atomically(
    target: &Path,
    parent: &Path,
    data: &[u8],
    existing: Option<&std::fs::Metadata>,
    create_exclusively: bool,
    layout_modified_ms: Option<u64>,
) -> std::io::Result<()> {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let nonce = pu_core::id::session_id();
    let tmp = parent.join(format!(".{name}.pu-write-{}-{nonce}", std::process::id()));
    let mut created = false;
    let result = (|| {
        // Created with the existing file's mode (narrowed by the umask), so the
        // temp file is never more readable than the file it replaces; a new
        // file gets the usual 0666 & !umask.
        #[cfg(unix)]
        let mode = existing.map_or(0o666, |meta| meta.permissions().mode() & 0o7777);
        #[cfg(unix)]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        // Windows: the temp file inherits the directory's ACL while it is
        // written; `replace_file` (ReplaceFileW) then keeps the replaced
        // file's ACL and attributes, so nothing is widened or lost.
        #[cfg(windows)]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        created = true;
        #[cfg(unix)]
        if let Some(meta) = existing {
            // Restore bits the umask dropped, before any data is written.
            file.set_permissions(meta.permissions())?;
        }
        #[cfg(windows)]
        let _ = existing;
        file.write_all(data)?;
        if let Some(previous) = layout_modified_ms {
            pu_core::private_fs::advance_workspace_modified(&file, previous)?;
        }
        file.sync_all()?;
        drop(file);
        if create_exclusively {
            // Link a complete file into the empty slot without overwriting a concurrent creator.
            publish_exclusive(&tmp, target, layout_modified_ms.is_some(), |from, to| {
                std::fs::hard_link(from, to)
            })
        } else {
            pu_core::private_fs::replace_file(&tmp, target)
        }
    })();
    if created && (create_exclusively || result.is_err()) {
        let _ = pu_core::fs_retry::remove_file(&tmp);
    }
    result
}

fn publish_exclusive(
    temporary: &Path,
    target: &Path,
    layout_locked: bool,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    match link(temporary, target) {
        Err(error)
            if layout_locked
                && matches!(
                    error.kind(),
                    ErrorKind::Unsupported | ErrorKind::PermissionDenied
                ) =>
        {
            // A filesystem without links can still rename into the empty slot.
            // The layout lock excludes cooperating writers until publication.
            match std::fs::symlink_metadata(target) {
                Err(missing) if missing.kind() == ErrorKind::NotFound => {
                    pu_core::private_fs::replace_file(temporary, target)
                }
                Ok(_) => Err(ErrorKind::AlreadyExists.into()),
                Err(stat) => Err(stat),
            }
        }
        result => result,
    }
}

fn fs_delete(path: &str, roots: &FsRoots) -> Response {
    let resolved = match resolve_confined(path, &roots.writable, false) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Err(error) = pu_core::private_fs::validate_workspace_layout_destination(Path::new(path))
    {
        return io_error(Path::new(path), &error);
    }
    // A root (project, worktree, transcript dir) or any ancestor of one, such
    // as a worktree home, is never deletable here.
    if roots.all.iter().any(|root| root.starts_with(&resolved))
        || is_git_metadata(&resolved)
        || reaches_executable_pu_config(&resolved, &roots.writable)
        || holds_pu_config(&resolved, &roots.writable)
        || pu_core::private_fs::is_workspace_layout_lock(&resolved)
        // Refuse the layout lock's parent even before its first writer.
        || resolved
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(".pu"))
    {
        return not_allowed(&resolved);
    }
    let _layout_lock = match pu_core::private_fs::lock_workspace_layout(&resolved) {
        Ok(lock) => lock,
        Err(e) => return io_error(&resolved, &e),
    };
    let meta = match std::fs::symlink_metadata(&resolved) {
        Ok(m) => m,
        Err(e) => return io_error(&resolved, &e),
    };
    let result = if meta.is_dir() {
        pu_core::fs_retry::remove_dir_all(&resolved)
    } else {
        pu_core::fs_retry::remove_file(&resolved)
    };
    match result {
        Ok(()) => Response::Ok,
        Err(e) => io_error(&resolved, &e),
    }
}

/// A relative path made only of plain names (no `..`, no root).
fn is_plain_relative(path: &str) -> bool {
    has_plain_segments(path, cfg!(windows))
}

/// Every segment is a real name: no empty segment (so no root, and no trailing
/// `/`, which makes git follow a final symlink), `.` or `..`. On Windows `\`
/// separates too, and a drive is refused. Judged on the raw text, since `Path`
/// silently drops a trailing `/` or `/.`.
fn has_plain_segments(path: &str, windows: bool) -> bool {
    let drive = matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    !(windows && drive)
        && path
            .split(|c| c == '/' || (windows && c == '\\'))
            .all(|s| !s.is_empty() && s != "." && s != "..")
}

/// Refuses `git`/`gh` arguments that could escape the confined working
/// directory or run arbitrary programs. The app's own invocations
/// (`GitService.swift`) all pass.
fn check_exec_args(program: &str, args: &[String]) -> Result<(), String> {
    match program {
        "git" => check_git_args(args),
        "gh" => check_gh_args(args),
        _ => Err(format!("git_exec runs only git or gh, not {program:?}")),
    }
}

fn check_git_args(args: &[String]) -> Result<(), String> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if !arg.starts_with('-') {
            break;
        }
        if arg == "-c" {
            let setting = args.get(i + 1).map(String::as_str).unwrap_or_default();
            let key = setting.split_once('=').map_or(setting, |(k, _)| k);
            if !GIT_CONFIG_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                return Err(format!("git -c {setting:?} is not allowed"));
            }
            i += 2;
            continue;
        }
        if !GIT_GLOBAL_FLAGS.contains(&arg.as_str()) {
            return Err(format!("git global option {arg:?} is not allowed"));
        }
        i += 1;
    }
    let Some(subcommand) = args.get(i) else {
        return Err("git_exec needs a git subcommand".into());
    };
    if !GIT_ALLOWED_SUBCOMMANDS.contains(&subcommand.as_str()) {
        return Err(format!("git {subcommand} is not allowed"));
    }
    let rest = &args[i + 1..];
    if subcommand == "symbolic-ref" {
        check_symbolic_ref_read(rest)?;
    }
    let separator = rest.iter().position(|a| a == "--");
    let options = &rest[..separator.unwrap_or(rest.len())];
    // A positive allowlist per subcommand of exactly the options the app sends:
    // any other option (bundled short flags such as `-RO<file>`, `ls-files
    // -X<file>`, `--output`, ...) could read or write outside the roots.
    let mut no_index = false;
    let mut operands_before: Vec<&String> = Vec::new();
    let mut end_of_options = false;
    let mut j = 0;
    while let Some(arg) = options.get(j) {
        j += 1;
        if end_of_options || !arg.starts_with('-') {
            operands_before.push(arg);
            continue;
        }
        if subcommand == "rev-parse" && arg == "--end-of-options" {
            end_of_options = true;
            continue;
        }
        match git_option_rule(subcommand, arg) {
            Some(GitOption::Flag) => {}
            Some(GitOption::Count) => {
                let value = options.get(j).map(String::as_str).unwrap_or_default();
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("git {subcommand} {arg} needs a number"));
                }
                j += 1;
            }
            None => return Err(format!("git {subcommand} option {arg:?} is not allowed")),
        }
        if arg == "--no-index" {
            no_index = true;
        }
    }
    // Paths name files inside the repository. An absolute or `..` path would read
    // outside it (git even switches `diff` to no-index mode on its own for a path
    // outside the work tree), so only `/dev/null` and plain relative paths pass.
    let after_separator = separator.map_or(&rest[rest.len()..], |s| &rest[s + 1..]);
    let operands = operands_before.into_iter().chain(after_separator);
    for arg in operands {
        if arg != "/dev/null" && !is_plain_relative(arg) {
            return Err(format!("git path {arg:?} is outside the repository"));
        }
    }
    if no_index {
        // `diff --no-index` compares arbitrary files; allow only the app's
        // "new file" form: options, `--`, then /dev/null or plain relative paths.
        let paths = separator.map(|s| &rest[s + 1..]);
        let ok = subcommand == "diff"
            && options.iter().all(|a| a.starts_with('-'))
            && paths.is_some_and(|paths| {
                paths.len() == 2
                    && paths
                        .iter()
                        .all(|p| p == "/dev/null" || is_plain_relative(p))
            });
        if !ok {
            return Err(
                "git diff --no-index is allowed only as `-- /dev/null <relative path>`".into(),
            );
        }
    }
    Ok(())
}

/// How an allowed option is used.
enum GitOption {
    Flag,
    /// Takes a separate numeric value (`-n 1`).
    Count,
}

/// Options shared by the app's `diff` and `diff-tree` calls.
const GIT_DIFF_OPTIONS: [&str; 13] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--find-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--name-status",
    "-z",
    "--raw",
    "--no-abbrev",
    "--numstat",
    "--patch",
    "--no-renames",
];

/// The options `subcommand` may take — exactly those `GitService.swift` sends.
fn git_option_rule(subcommand: &str, arg: &str) -> Option<GitOption> {
    let flags: &[&str] = match subcommand {
        "status" => &[
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
        "diff" if ["--cached", "--ours", "--no-index"].contains(&arg) => {
            return Some(GitOption::Flag);
        }
        "diff" => &GIT_DIFF_OPTIONS,
        "diff-tree" if ["--root", "--no-commit-id", "-r"].contains(&arg) => {
            return Some(GitOption::Flag);
        }
        "diff-tree" => &GIT_DIFF_OPTIONS,
        // Format placeholders only render commit and ref data.
        "log" | "for-each-ref" if arg.starts_with("--format=") => return Some(GitOption::Flag),
        "rev-parse" => &["--abbrev-ref", "--symbolic-full-name", "--verify"],
        "rev-list" if arg == "-n" => return Some(GitOption::Count),
        "rev-list" => &["--count", "--parents"],
        "ls-files" => &["--others", "--exclude-standard", "-z", "--unmerged"],
        "symbolic-ref" => &["--short"],
        _ => &[],
    };
    flags.contains(&arg).then_some(GitOption::Flag)
}

/// Path operands that exist must stay inside the roots once symlinks are
/// resolved: `diff --no-index` (explicit, or implicit outside a repository)
/// reads operands straight from the filesystem.
fn check_operand_targets(cwd: &Path, args: &[String], roots: &[PathBuf]) -> Result<(), String> {
    // Skip the (already checked) global options and the subcommand name: only
    // the subcommand's own arguments can name paths.
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if !arg.starts_with('-') {
            break;
        }
        i += if arg == "-c" { 2 } else { 1 };
    }
    let rest = args.get(i + 1..).unwrap_or_default();
    // Every argument after the first `--` is a path, whatever it starts with
    // (a file may be named `-dir`); before it, non-option arguments may be.
    let separator = rest.iter().position(|a| a == "--");
    let before = rest[..separator.unwrap_or(rest.len())]
        .iter()
        .filter(|a| !a.starts_with('-'));
    let after = separator.map_or(&rest[rest.len()..], |s| &rest[s + 1..]);
    for arg in before.chain(after).filter(|a| a.as_str() != "/dev/null") {
        let candidate = cwd.join(arg);
        let Ok(meta) = std::fs::symlink_metadata(&candidate) else {
            continue; // a revision, or a path that doesn't exist
        };
        // git diffs a final symlink to a file (or a dangling one) as its link
        // text, so then only the directories leading to it must stay inside.
        // A symlink to a directory is followed (`diff --no-index` reads
        // `<link>/<name>`), and anything else is read directly: those must
        // resolve inside entirely. (Operands have plain segments: no trailing `/`.)
        let links_to_dir = meta.file_type().is_symlink()
            && std::fs::metadata(&candidate).is_ok_and(|target| target.is_dir());
        let resolved = if meta.file_type().is_symlink() && !links_to_dir {
            candidate.parent().unwrap_or(cwd).canonical()
        } else {
            candidate.canonical()
        };
        let inside = resolved.is_ok_and(|real| roots.iter().any(|root| real.starts_with(root)));
        if !inside {
            return Err(format!("git path {arg:?} resolves outside the project"));
        }
    }
    Ok(())
}

/// `symbolic-ref` only in its read form, `[--short] <name>`: a second
/// name would repoint the ref and `-d` would delete it.
fn check_symbolic_ref_read(rest: &[String]) -> Result<(), String> {
    let mut names = 0;
    for arg in rest {
        match arg.as_str() {
            "--short" => {}
            a if a.starts_with('-') => {
                return Err(format!("git symbolic-ref option {a:?} is not allowed"));
            }
            _ => names += 1,
        }
    }
    if names == 1 {
        Ok(())
    } else {
        Err("git symbolic-ref is allowed only to read one ref".into())
    }
}

fn check_gh_args(args: &[String]) -> Result<(), String> {
    let command = args.first().map(String::as_str).unwrap_or_default();
    let subcommand = args.get(1).map(String::as_str).unwrap_or_default();
    let allowed = GH_ALLOWED
        .iter()
        .any(|(c, subs)| *c == command && subs.contains(&subcommand));
    if !allowed {
        return Err(format!("gh {command} {subcommand} is not allowed"));
    }
    // Options are limited to the ones the app sends: `-R/--repo`, `--web` and
    // the like would reach other repositories or open a browser on the host.
    let valued: &[&str] = match (command, subcommand) {
        ("pr", "list") => &["--json", "--limit", "--head"],
        _ => &[],
    };
    let mut positionals = Vec::new();
    let mut rest = args[2..].iter();
    while let Some(arg) = rest.next() {
        if !arg.starts_with('-') {
            positionals.push(arg);
            continue;
        }
        if !valued.contains(&arg.as_str()) || rest.next().is_none() {
            return Err(format!(
                "gh {command} {subcommand} option {arg:?} is not allowed"
            ));
        }
    }
    // Only `pr diff` takes an argument, and only a PR number (a URL could name
    // another repository).
    let positionals_ok = match (command, subcommand) {
        ("pr", "diff") => {
            positionals.len() == 1 && positionals[0].bytes().all(|b| b.is_ascii_digit())
        }
        _ => positionals.is_empty(),
    };
    if !positionals_ok {
        return Err(format!(
            "gh {command} {subcommand} arguments are not allowed"
        ));
    }
    Ok(())
}

/// The argv `git_exec` runs for already-checked `args`: git also gets
/// [`GIT_EXEC_PREFIX`].
fn exec_args(program: &str, args: Vec<String>) -> Vec<String> {
    if program != "git" {
        return args;
    }
    let mut out: Vec<String> = GIT_EXEC_PREFIX.iter().map(|a| a.to_string()).collect();
    let mut args = args.into_iter().peekable();
    // Global options (already checked) come before the subcommand.
    while let Some(arg) = args.next_if(|a| a.starts_with('-')) {
        let takes_value = arg == "-c";
        out.push(arg);
        if takes_value && let Some(value) = args.next() {
            out.push(value);
        }
    }
    if let Some(subcommand) = args.next() {
        // Never run an external diff or textconv driver a repository's own
        // config or attributes name.
        let no_drivers = matches!(subcommand.as_str(), "diff" | "diff-tree" | "log");
        out.push(subcommand);
        if no_drivers {
            out.push("--no-ext-diff".into());
            out.push("--no-textconv".into());
        }
    }
    out.extend(args);
    out
}

/// The daemon user's own global ignore file (`core.excludesFile`), read once.
/// Git runs with the global config disabled, so without this the remote view
/// would list files the user ignores everywhere (`.DS_Store`, `.idea/`, ...).
/// Only this one setting is passed through; it names an ignore list, never a
/// program. As a `-c` value it takes precedence over a repository's own
/// `core.excludesFile` (rare); the repository's `.gitignore` files still apply.
fn global_excludes_args() -> Vec<String> {
    static EXCLUDES: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    EXCLUDES
        .get_or_init(|| {
            let mut command = pu_core::git_env::git();
            command
                .args(["config", "--global", "--path", "--get", "core.excludesFile"])
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            let output = command.output().ok()?;
            let path = String::from_utf8(output.stdout).ok()?.trim().to_string();
            (output.status.success() && !path.is_empty()).then_some(path)
        })
        .iter()
        .flat_map(|path| ["-c".to_string(), format!("core.excludesFile={path}")])
        .collect()
}

/// Extra environment for `git_exec`: git ignores the user's global and the
/// system config, so neither can configure helpers (fsmonitor, pager, ...).
/// `/dev/null` is right on Windows too: Git for Windows maps it to `nul`
/// (tested in `given_windows_git_should_honor_dev_null_guards_and_no_index_diff`).
fn exec_env(program: &str) -> Vec<(&'static str, &'static str)> {
    if program == "git" {
        vec![
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ]
    } else {
        // gh runs git internally; those calls get the same repository guards
        // (its own auth lives in gh's config, not git's, so that config stays).
        vec![(
            "GIT_CONFIG_PARAMETERS",
            "'safe.bareRepository=explicit' 'core.fsmonitor=' 'core.hooksPath=/dev/null'",
        )]
    }
}

/// Kill the process tree rooted at `pid` (`taskkill /T /F`), so helpers git
/// or gh spawned (credential helpers, hooks, pagers) stop with it. Runs before
/// the root itself is killed, while its children still name it as parent.
#[cfg(windows)]
fn kill_process_group(pid: u32) {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let _ = pu_core::process::command(Path::new(&system).join(r"System32\taskkill.exe"))
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// [`kill_process_group`] from async code. On Windows it runs and waits for
/// `taskkill`, so it goes to the blocking pool; it still finishes before the
/// caller kills the root.
async fn kill_process_group_async(pid: u32) {
    #[cfg(windows)]
    let _ = tokio::task::spawn_blocking(move || kill_process_group(pid)).await;
    #[cfg(unix)]
    kill_process_group(pid);
}

/// SIGKILL the process group led by `pid` (git_exec children lead their own).
#[cfg(unix)]
fn kill_process_group(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pid > 0 {
        // SAFETY: plain signal delivery to a group this daemon created.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

/// Send a stream to its end as `part`, at most `cap` bytes of it, in the room
/// the caller has for a chunk of it. Returns what is left for the closing
/// reply, and whether any of it was cut.
async fn send_stream<R: AsyncRead + Unpin>(
    reader: Option<R>,
    part: DataPart,
    cap: usize,
    parts: &Parts,
) -> Result<(Vec<u8>, bool), Gone> {
    let Some(mut reader) = reader else {
        return Ok((Vec::new(), false));
    };
    let mut left = cap;
    let mut chunk = Vec::new();
    loop {
        let want = left.min(CHUNK_BYTES - chunk.len()) as u64;
        let read = (&mut reader).take(want).read_buf(&mut chunk).await;
        match read {
            Ok(n @ 1..) => left -= n,
            _ => break,
        }
        if chunk.len() == CHUNK_BYTES && left > 0 {
            let data_base64 = BASE64_STANDARD.encode(&chunk);
            chunk.clear();
            parts
                .send(Response::DataChunk { part, data_base64 })
                .await?;
        }
    }
    // Past the cap: read on, so the program can finish.
    let cut = left == 0
        && tokio::io::copy(&mut reader, &mut tokio::io::sink())
            .await
            .is_ok_and(|n| n > 0);
    Ok((chunk, cut))
}

impl Engine {
    /// Directories `principal`'s fs and git requests may touch right now. A
    /// mesh member reaches the person's skills folder itself, never the
    /// folders its links lead to.
    async fn fs_roots(&self, principal: &Principal) -> FsRoots {
        let member = principal.is_peer();
        let projects = self.registered_projects();
        let skills = self.skill_home.get().map(|home| home.agents.clone());
        tokio::task::spawn_blocking(move || {
            let home = pu_core::paths::home_dir().ok();
            let mut roots = allowed_roots(&projects, home.as_deref());
            match skills {
                Some(skills) if member => {
                    let dir = member_skills_dir(&skills);
                    roots.writable.extend(dir.clone());
                    roots.all.extend(dir);
                }
                Some(skills) => add_skill_roots(&mut roots, &skills, home.as_deref()),
                None => {}
            }
            roots
        })
        .await
        .unwrap_or_default()
    }

    /// Canonical, confined, existing directory for `subscribe_fs` and `git_exec`.
    pub(crate) async fn resolve_fs_dir(
        &self,
        principal: &Principal,
        path: &str,
    ) -> Result<PathBuf, Response> {
        let roots = self.fs_roots(principal).await;
        Self::resolve_fs_dir_in(roots, path).await
    }

    /// `resolve_fs_dir` against roots the caller already computed.
    async fn resolve_fs_dir_in(roots: FsRoots, path: &str) -> Result<PathBuf, Response> {
        let path = path.to_string();
        tokio::task::spawn_blocking(move || {
            let dir = resolve_confined(&path, &roots.all, true)?;
            match std::fs::metadata(&dir) {
                Ok(meta) if meta.is_dir() => Ok(dir),
                Ok(_) => Err(fs_error(
                    "not_a_directory",
                    format!("{} is not a directory", dir.display()),
                )),
                Err(e) => Err(io_error(&dir, &e)),
            }
        })
        .await
        .unwrap_or_else(|e| Err(fs_error("INTERNAL_ERROR", format!("task join error: {e}"))))
    }

    pub(super) async fn handle_fs_request(
        &self,
        principal: &Principal,
        request: Request,
        parts: &Parts,
    ) -> Response {
        match request {
            Request::SubscribeFs { root, .. } => {
                return match self.resolve_fs_dir(principal, &root).await {
                    Ok(_) => Response::FsSubscribed,
                    Err(e) => e,
                };
            }
            Request::GitExec {
                cwd,
                program,
                args,
                stdin_base64,
                timeout_ms,
            } => {
                return self
                    .handle_git_exec(
                        principal,
                        &cwd,
                        &program,
                        args,
                        stdin_base64,
                        timeout_ms.min(GIT_EXEC_MAX_TIMEOUT_MS),
                        parts,
                    )
                    .await;
            }
            _ => {}
        }
        let mut roots = self.fs_roots(principal).await;
        if let Some(layout) = self.machine_home_layout()
            && matches!(&request, Request::FsRead { path, .. } | Request::FsWrite { path, .. }
                | Request::FsStat { path } if Path::new(path) == layout)
        {
            // A remote client can persist the Home layout. Only this exact file is
            // writable through FS RPCs; the Home directory and agent store stay private.
            roots.all.push(layout.clone());
            roots.writable.push(layout);
        }
        let builtins: Vec<PathBuf> = match (&request, self.skill_home.get()) {
            (Request::FsWrite { .. } | Request::FsDelete { .. }, Some(home)) => {
                pu_core::skills::builtin::BUILTINS
                    .iter()
                    .map(|builtin| home.agents.join(builtin.name))
                    .filter(|dir| pu_core::skills::builtin::is_managed(dir))
                    .filter_map(|dir| dir.canonical().ok())
                    .collect()
            }
            _ => Vec::new(),
        };
        let request = match request {
            Request::FsRead { path, max_bytes } => {
                return fs_read(path, roots.all, max_bytes, parts).await;
            }
            request => request,
        };
        if matches!(request, Request::FsList { .. }) {
            let asked = Arc::new((request, roots.all));
            let most = parts.most_line().min(FS_LIST_MAX_BYTES);
            let make = || {
                let asked = Arc::clone(&asked);
                async move {
                    let walk = move || list(&asked.0, &asked.1, most);
                    let listed = match parts.room_in_use() {
                        Some(room) => walking(room, walk).await,
                        None => blocking(walk).await,
                    };
                    listed.unwrap_or_else(|response| response)
                }
            };
            return parts.listing(make).await.unwrap_or_else(|too_large| {
                too_large.tell("the listing", "list a folder inside it")
            });
        }
        blocking(move || match request {
            Request::FsWrite { ref path, .. } | Request::FsDelete { ref path }
                if touches_builtin_skill(path, &builtins) =>
            {
                fs_error(
                    "read_only",
                    "this skill is built into PurePoint and updates with the app; duplicate it to edit",
                )
            }
            Request::FsStat { path } => fs_stat(&path, &roots.all),
            Request::FsWrite {
                path,
                data_base64,
                expected_modified_ms,
                create_dirs,
            } => fs_write(
                &path,
                &roots.writable,
                &data_base64,
                expected_modified_ms,
                create_dirs,
            ),
            Request::FsDelete { path } => fs_delete(&path, &roots),
            other => fs_error("INTERNAL_ERROR", format!("not a file request: {other:?}")),
        })
        .await
        .unwrap_or_else(|response| response)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_git_exec(
        &self,
        principal: &Principal,
        cwd: &str,
        program: &str,
        args: Vec<String>,
        stdin_base64: Option<String>,
        timeout_ms: u64,
        parts: &Parts,
    ) -> Response {
        if !GIT_EXEC_PROGRAMS.contains(&program) {
            return fs_error(
                "program_not_allowed",
                format!("git_exec runs only git or gh, not {program:?}"),
            );
        }
        if let Err(message) = check_exec_args(program, &args) {
            return fs_error("args_not_allowed", message);
        }
        let stdin_data = match stdin_base64.as_deref().map(|s| BASE64_STANDARD.decode(s)) {
            Some(Ok(data)) => Some(data),
            Some(Err(e)) => return fs_error("invalid_base64", format!("stdin_base64: {e}")),
            None => None,
        };
        // Computed once: each computation re-reads every project's manifest.
        let roots = self.fs_roots(principal).await;
        let all_roots = roots.all.clone();
        let cwd = match Self::resolve_fs_dir_in(roots, cwd).await {
            Ok(dir) => dir,
            Err(e) => return e,
        };
        // git must not walk up out of the confined root into an enclosing
        // repository (a dotfiles repo at `$HOME`, say): stop discovery at the
        // innermost root containing `cwd`.
        let is_git = program == "git";
        let (ceiling, operands, excludes) = {
            let (cwd, args) = (cwd.clone(), args.clone());
            tokio::task::spawn_blocking(move || {
                let ceiling = git_ceiling(&cwd, &all_roots);
                let operands = if is_git {
                    check_operand_targets(&cwd, &args, &all_roots)
                } else {
                    Ok(())
                };
                // The first call reads git config: keep it off the async runtime.
                let excludes = if is_git {
                    global_excludes_args()
                } else {
                    Vec::new()
                };
                (ceiling, operands, excludes)
            })
            .await
            .unwrap_or_else(|e| (None, Err(format!("task join error: {e}")), Vec::new()))
        };
        if let Err(message) = operands {
            return fs_error("args_not_allowed", message);
        }
        // The daemon may run under launchd with a minimal PATH; agents get the
        // login shell's, and so does gh/git here.
        let login_path = self
            .login_env
            .get_or_init(Self::resolve_login_env)
            .await
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone());

        let mut command = tokio::process::Command::from(pu_core::process::command(program));
        // The request's `cwd` names the repository, never a calling Git
        // process's GIT_DIR or index (a daemon started from a hook).
        crate::git::clear_hook_git_env(&mut command);
        command.args(excludes);
        command
            .args(exec_args(program, args))
            .current_dir(&cwd)
            .envs(exec_env(program))
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(if stdin_data.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group, so a timeout also stops helpers git or gh
        // spawned (pagers, credential helpers, hooks). Windows: no console
        // window; a timeout kills the tree (`kill_process_group`).
        #[cfg(unix)]
        command.process_group(0);
        if let Some(path) = login_path {
            command.env("PATH", path);
        }
        if let Some(ceiling) = ceiling {
            command.env("GIT_CEILING_DIRECTORIES", ceiling);
        }
        // A batch of each stream, asked for as one: a call that held one while
        // it waited for the other could wait for good.
        parts.hold(parts.room(2 * BATCH_BYTES).await);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return fs_error("io_error", format!("failed to run {program}: {e}")),
        };
        let pgid = child.id();
        if let (Some(data), Some(mut stdin)) = (stdin_data, child.stdin.take()) {
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
            });
        }
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let run = async {
            tokio::try_join!(
                send_stream(stdout, DataPart::Stdout, GIT_EXEC_OUTPUT_CAP, parts),
                send_stream(stderr, DataPart::Stderr, GIT_EXEC_OUTPUT_CAP, parts),
                async { Ok(child.wait().await) },
            )
        };
        let failed = match within(Duration::from_millis(timeout_ms), parts, run).await {
            Some(Ok(((stdout, out_cut), (stderr, err_cut), Ok(status)))) => {
                return Response::GitExecResult {
                    exit_code: status.code().unwrap_or(-1),
                    stdout_base64: BASE64_STANDARD.encode(stdout),
                    stderr_base64: BASE64_STANDARD.encode(stderr),
                    truncated: out_cut || err_cut,
                };
            }
            Some(Ok((_, _, Err(e)))) => {
                return fs_error("io_error", format!("{program} failed: {e}"));
            }
            Some(Err(Gone)) => crate::parts::gone(),
            None => fs_error(
                "timeout",
                format!("{program} did not finish within {timeout_ms} ms"),
            ),
        };
        if let Some(pgid) = pgid {
            kill_process_group_async(pgid).await;
        }
        let _ = child.start_kill();
        failed
    }
}

/// `run`, or `None` when it takes longer than `limit`, not counting the time
/// it waited on the client.
async fn within<T>(limit: Duration, parts: &Parts, run: impl Future<Output = T>) -> Option<T> {
    let started = tokio::time::Instant::now();
    let before = parts.waited();
    let mut run = std::pin::pin!(run);
    loop {
        let deadline = started + limit + (parts.waited() - before);
        tokio::select! {
            biased;
            done = &mut run => return Some(done),
            () = tokio::time::sleep_until(deadline) => {
                if started + limit + (parts.waited() - before) <= deadline {
                    return None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

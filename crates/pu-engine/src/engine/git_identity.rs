//! Each registered project's git identity (MESH-PROJ.1).
//!
//! Read straight from `.git` (config, HEAD, refs, packed-refs) once on
//! registration, then cached per root and refreshed when a watched
//! `.git/config`, `HEAD`, ref or `FETCH_HEAD` changes (debounced). The only
//! git processes are two local-ref reads for the upstream status (C16), and
//! only on a branch that has a commit. A change that alters the identity is
//! pushed to project-registry subscribers like any registry change, at most
//! once per root per second. Inventory reads only the cache. A read that ran
//! out of time is tried again without waiting for a change.
//!
//! Raw remote URLs may carry credentials (D-H21): they never leave
//! [`read_identity`], which keeps only the stripped URL and the key, and no
//! log line or error here quotes a URL or config text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::canon::CanonicalPath;
use pu_core::git_identity::{self as gid, GitConfig};
use pu_core::protocol::{ProjectGitIdentity, UpstreamStatus};

use super::Engine;

/// How long a burst of `.git` changes (a checkout, a fetch) settles before
/// the identity is read again.
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(200);

/// The longest wait before a read that ran out of time is tried again.
const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);

/// Symbolic refs followed before giving up (a loop or a broken chain).
const MAX_SYMREF_DEPTH: usize = 5;

/// Cached identities by canonical project root.
#[derive(Default)]
pub(super) struct GitIdentities {
    entries: Mutex<HashMap<String, Cached>>,
    /// One read of a root at a time, so a registration and a client's
    /// cache miss share a read instead of racing two.
    reading: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Counts reads; a [`Cached`] records the one it came from.
    generation: std::sync::atomic::AtomicU64,
}

struct Cached {
    identity: ProjectGitIdentity,
    /// The [`GitIdentities::generation`] its read started at.
    read: u64,
    /// Dropping it stops the watch and ends the refresh task.
    _watcher: Option<Box<dyn notify::Watcher + Send>>,
}

/// Where a checkout keeps its git state.
struct GitDirs {
    /// Per-checkout: `HEAD` (`.git`, or `.git/worktrees/<name>` for a worktree).
    git_dir: PathBuf,
    /// Shared: `config`, `refs`, `packed-refs`.
    common_dir: PathBuf,
}

/// What the identity was read from, to watch.
#[derive(Default, Clone)]
struct WatchSet {
    dirs: Vec<(PathBuf, notify::RecursiveMode)>,
    /// The upstream count ran out of time: the identity has no `upstream`
    /// only for that, so it is read again without waiting for a change.
    upstream_late: bool,
}

/// Reads `root`'s identity from disk. Never fails: what cannot be read is
/// `None` with the reason in `git_identity_error`, and the project ID falls
/// back to the local-only ID.
fn read_identity(
    root: &Path,
    install_id: &str,
    global_config: Option<&GitConfig>,
    home: Option<&Path>,
) -> (ProjectGitIdentity, WatchSet) {
    let canonical_root = root.to_string_lossy().into_owned();
    let mut identity = ProjectGitIdentity::default();
    // The root itself, so a `.git` that appears (git init) or changes is seen.
    let mut watch = WatchSet {
        dirs: vec![(root.to_path_buf(), notify::RecursiveMode::NonRecursive)],
        upstream_late: false,
    };
    let mut errors: Vec<String> = Vec::new();
    match git_dirs(root) {
        Err(error) => errors.push(error),
        Ok(dirs) => {
            watch
                .dirs
                .push((dirs.git_dir.clone(), notify::RecursiveMode::NonRecursive));
            if dirs.common_dir != dirs.git_dir {
                watch
                    .dirs
                    .push((dirs.common_dir.clone(), notify::RecursiveMode::NonRecursive));
            }
            // `refs` itself, so a first fetch creating `refs/remotes` re-arms.
            let refs = dirs.common_dir.join("refs");
            if refs.is_dir() {
                watch
                    .dirs
                    .push((refs.clone(), notify::RecursiveMode::NonRecursive));
            }
            for branches in ["heads", "remotes"] {
                let dir = refs.join(branches);
                if dir.is_dir() {
                    watch.dirs.push((dir, notify::RecursiveMode::Recursive));
                }
            }
            read_head(&dirs, &mut identity, &mut errors);
            // Global entries first, then the repository's, as git reads them:
            // an `insteadOf` shorthand in ~/.gitconfig must key a remote the
            // same way on every computer (D-H15).
            let config = match std::fs::read_to_string(dirs.common_dir.join("config")) {
                Ok(text) => GitConfig::parse(&text)
                    .map(|repository| {
                        let mut merged = global_config.cloned().unwrap_or_default();
                        let config_dir = dirs.common_dir.clone();
                        merged
                            .entries
                            .extend(with_includes(repository, &config_dir, home, 0).entries);
                        merged
                    })
                    .map_err(|e| e.to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err("git config is missing".to_owned())
                }
                Err(e) => Err(format!("git config could not be read: {}", e.kind())),
            };
            // `init.defaultBranch` names a new repository's first branch; it is
            // this repository's default only when it has that branch.
            let init_default = |config: Option<&GitConfig>| {
                config
                    .and_then(|c| c.get("init", None, "defaultbranch"))
                    .or_else(|| global_config?.get("init", None, "defaultbranch"))
                    .filter(|name| resolve_ref(&dirs, &format!("refs/heads/{name}"), 0).is_some())
                    .map(str::to_owned)
            };
            match config {
                Err(error) => {
                    errors.push(error);
                    identity.default_branch =
                        init_default(None).or_else(|| identity.current_branch.clone());
                }
                Ok(config) => {
                    let local_default =
                        init_default(Some(&config)).or_else(|| identity.current_branch.clone());
                    let remote = gid::identifying_remote(&config, local_default.as_deref());
                    if let Some(remote) = remote {
                        read_remote(root, home, remote, &config, &mut identity, &mut errors);
                        identity.default_branch = remote_default_branch(&dirs, remote);
                    }
                    if identity.default_branch.is_none() {
                        identity.default_branch = local_default;
                    }
                    let deadline = std::time::Instant::now() + UPSTREAM_READ_TIMEOUT;
                    identity.upstream = read_upstream(root, &dirs, &config, &identity, deadline);
                    watch.upstream_late =
                        identity.upstream.is_none() && std::time::Instant::now() >= deadline;
                }
            }
        }
    }
    identity.project_id = Some(match &identity.remote_key {
        // A path names a repository on this computer only: the same path on
        // another computer may hold another repository (D-H16), so the ID is
        // scoped to this install. Checkouts of it here still share one ID.
        Some(key) if is_local_key(key) => gid::local_project_id(install_id, key),
        Some(key) => gid::project_id(key),
        None => gid::local_project_id(install_id, &canonical_root),
    });
    if !errors.is_empty() {
        identity.git_identity_error = Some(errors.join("; "));
    }
    (identity, watch)
}

/// The current branch against its upstream (C16 Rev 2.3.1), from local refs
/// only: the daemon never fetches for it. The upstream is resolved from the
/// parsed config and refs, with no git process. `rev-list` counts ahead and
/// behind only when the `(HEAD, upstream)` commits changed since `root`'s
/// last read, and only until `deadline`, its child killed past it. A
/// configured upstream whose tracking ref was pruned is `gone`, with no
/// counts (Rev 2.3.2). `None` on a detached HEAD, an unborn branch, a branch
/// with no upstream, or a count that failed or ran out of time: an upstream
/// problem never fails the identity read.
fn read_upstream(
    root: &Path,
    dirs: &GitDirs,
    config: &GitConfig,
    identity: &ProjectGitIdentity,
    deadline: std::time::Instant,
) -> Option<UpstreamStatus> {
    let branch = identity.current_branch.as_deref()?;
    let head = identity.head.as_deref()?;
    let (tracking, upstream_ref) = upstream_of(config, branch)?;
    let Some(upstream) = resolve_ref(dirs, &tracking, 0) else {
        // Configured, but its tracking ref was pruned (Rev 2.3.2).
        return Some(UpstreamStatus {
            upstream_ref,
            ahead: 0,
            behind: 0,
            fetched_at_ms: fetched_at_ms(dirs),
            gone: true,
        });
    };
    let (ahead, behind) = upstream_counts(root, head, &upstream, deadline)?;
    Some(UpstreamStatus {
        upstream_ref,
        ahead,
        behind,
        fetched_at_ms: fetched_at_ms(dirs),
        gone: false,
    })
}

/// `branch`'s upstream as git resolves `@{upstream}`: the full tracking ref
/// (`refs/remotes/origin/main`, or `refs/heads/…` for a local upstream) and
/// its short name (`origin/main`). `None` with no `branch.<name>.remote` and
/// `.merge`, or when no fetch refspec of the remote maps the merge ref.
fn upstream_of(config: &GitConfig, branch: &str) -> Option<(String, String)> {
    let remote = config.get("branch", Some(branch), "remote")?;
    let merge = config.get("branch", Some(branch), "merge")?;
    let merge = if merge.starts_with("refs/") {
        merge.to_owned()
    } else {
        format!("refs/heads/{merge}")
    };
    let tracking = if remote == "." {
        merge
    } else {
        config
            .entries
            .iter()
            .filter(|e| {
                e.section == "remote" && e.subsection.as_deref() == Some(remote) && e.key == "fetch"
            })
            .filter_map(|e| e.value.as_deref())
            .find_map(|refspec| map_refspec(refspec, &merge))?
    };
    let short = ["refs/remotes/", "refs/heads/"]
        .iter()
        .find_map(|prefix| tracking.strip_prefix(prefix))
        .unwrap_or(&tracking)
        .to_owned();
    Some((tracking, short))
}

/// Where fetch `refspec` stores `source`: `+refs/heads/*:refs/remotes/o/*`
/// maps `refs/heads/main` to `refs/remotes/o/main`. `None` when it does not
/// match, is a negative refspec, or stores nothing.
fn map_refspec(refspec: &str, source: &str) -> Option<String> {
    let refspec = refspec.trim().trim_start_matches('+');
    if refspec.starts_with('^') {
        return None;
    }
    let (src, dst) = refspec.split_once(':')?;
    if dst.is_empty() {
        return None;
    }
    match (src.split_once('*'), dst.split_once('*')) {
        (Some((src_pre, src_post)), Some((dst_pre, dst_post))) => {
            let middle = source.strip_prefix(src_pre)?.strip_suffix(src_post)?;
            Some(format!("{dst_pre}{middle}{dst_post}"))
        }
        (None, None) => (src == source).then(|| dst.to_owned()),
        _ => None,
    }
}

/// `root`'s last counted `(HEAD, upstream)` commits and their counts. A
/// pair's counts never change (commits are content-addressed), so a read
/// that finds the same pair reuses them instead of running `rev-list`.
type CountsCache = HashMap<String, (String, String, u32, u32)>;
static UPSTREAM_COUNTS: std::sync::LazyLock<Mutex<CountsCache>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Roots whose counts are kept; past it the cache starts over (one-off
/// reads of unregistered folders must not grow it for ever).
const UPSTREAM_COUNTS_ROOTS: usize = 1024;

/// Commits on `head` not on `upstream`, and on `upstream` not on `head`.
fn upstream_counts(
    root: &Path,
    head: &str,
    upstream: &str,
    deadline: std::time::Instant,
) -> Option<(u32, u32)> {
    if head == upstream {
        return Some((0, 0));
    }
    let key = root.to_string_lossy().into_owned();
    if let Some((h, u, ahead, behind)) = UPSTREAM_COUNTS.lock().unwrap().get(&key)
        && h == head
        && u == upstream
    {
        return Some((*ahead, *behind));
    }
    let range = format!("{head}...{upstream}");
    let counts = crate::git::local_git_blocking(
        &["rev-list", "--left-right", "--count", &range],
        root,
        deadline,
    )?;
    let (ahead, behind) = counts.split_once(char::is_whitespace)?;
    let (ahead, behind) = (ahead.trim().parse().ok()?, behind.trim().parse().ok()?);
    let mut cache = UPSTREAM_COUNTS.lock().unwrap();
    if cache.len() >= UPSTREAM_COUNTS_ROOTS && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, (head.to_owned(), upstream.to_owned(), ahead, behind));
    Some((ahead, behind))
}

/// When the remote view was last fetched: the newest `FETCH_HEAD`. A fetch
/// writes it to the git directory of the checkout it ran in, while the
/// remote-tracking refs it updates are shared, so a fetch in the main
/// checkout counts for its worktrees too.
fn fetched_at_ms(dirs: &GitDirs) -> Option<u64> {
    [&dirs.git_dir, &dirs.common_dir]
        .into_iter()
        .filter_map(|dir| {
            std::fs::metadata(dir.join("FETCH_HEAD"))
                .ok()?
                .modified()
                .ok()
        })
        .max()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|since| u64::try_from(since.as_millis()).ok())
}

/// The identifying remote's key and credential-free URL.
fn read_remote(
    root: &Path,
    home: Option<&Path>,
    remote: &str,
    config: &GitConfig,
    identity: &mut ProjectGitIdentity,
    errors: &mut Vec<String>,
) {
    let Some(url) = config.remote_url(remote) else {
        return;
    };
    identity.remote_url = gid::strip_credentials(&url);
    identity.remote_key = match gid::local_remote_path(&url) {
        // A local remote keys by where it really is, so two spellings of
        // one folder agree. Relative paths are relative to the checkout;
        // `~/` is the home folder, as git expands it.
        Some(path) => {
            let joined = match (path.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => root.join(&path),
            };
            Some(match joined.canonical() {
                Ok(canonical) => gid::local_remote_key(&canonical.to_string_lossy()),
                Err(_) => gid::local_remote_key(&joined.to_string_lossy()),
            })
        }
        None => gid::remote_key(&url),
    };
    if identity.remote_key.is_none() {
        identity.remote_url = None;
        errors.push(format!("the URL of remote {remote:?} could not be parsed"));
    } else {
        // In its original case: the key lowercases paths on some hosts.
        identity.repo_name = gid::repository_name(&url);
    }
}

/// `root/.git` as a directory, or a `gitdir:` file (worktrees, submodules),
/// and its `commondir`.
fn git_dirs(root: &Path) -> Result<GitDirs, String> {
    let dot_git = root.join(".git");
    let git_dir = match std::fs::metadata(&dot_git) {
        Ok(meta) if meta.is_dir() => dot_git,
        Ok(_) => {
            let text = std::fs::read_to_string(&dot_git)
                .map_err(|e| format!(".git file could not be read: {}", e.kind()))?;
            let target = text
                .lines()
                .find_map(|line| line.strip_prefix("gitdir:"))
                .map(str::trim)
                .filter(|target| !target.is_empty())
                .ok_or(".git file has no gitdir line")?;
            let dir = root.join(target);
            if !dir.is_dir() {
                return Err(".git file points at a missing git directory".to_owned());
            }
            dir
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("not a git repository".to_owned());
        }
        Err(e) => return Err(format!(".git could not be read: {}", e.kind())),
    };
    let common_dir = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) if !text.trim().is_empty() => git_dir.join(text.trim()),
        _ => git_dir.clone(),
    };
    Ok(GitDirs {
        git_dir,
        common_dir,
    })
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// A remote key naming a path on this computer (`file:…`, or a helper's
/// `<transport>::file:…`).
fn is_local_key(key: &str) -> bool {
    key.starts_with("file:") || key.contains("::file:")
}

/// How long one root's identity read may take before inventory and the
/// project push report it as unreadable rather than wait.
const IDENTITY_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// The upstream count's own deadline (C16 Rev 2.3.1): past it the identity
/// is reported without `upstream`, well before the whole read would time out
/// and lose the project ID. The watch then reads it again ([`retry_wait`]).
const UPSTREAM_READ_TIMEOUT: Duration = Duration::from_secs(1);

/// The identity of a root whose read timed out or panicked: `reason` and no
/// `project_id` (C1 Rev 2.1.2). A substitute local ID would move a checkout
/// of a remote repository into a project of its own; with none, clients
/// keep the last identity they had. Also a watch on the root, so a later
/// change reads it again.
fn fallback_identity(root: &str, reason: &str) -> (ProjectGitIdentity, WatchSet) {
    let identity = ProjectGitIdentity {
        git_identity_error: Some(reason.to_owned()),
        ..Default::default()
    };
    let watch = WatchSet {
        dirs: vec![(PathBuf::from(root), notify::RecursiveMode::NonRecursive)],
        upstream_late: false,
    };
    (identity, watch)
}

/// How long until a root's read that ran out of time is tried again: 1 s,
/// doubling to [`LONGEST_RETRY`].
fn retry_wait(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(16)).min(LONGEST_RETRY)
}

/// Where reftable keeps `HEAD`, which `.git/HEAD` then only points at.
const REFTABLE_PLACEHOLDER: &str = "refs/heads/.invalid";

/// Current branch (None when detached) and head commit.
fn read_head(dirs: &GitDirs, identity: &mut ProjectGitIdentity, errors: &mut Vec<String>) {
    let head = match std::fs::read_to_string(dirs.git_dir.join("HEAD")) {
        Ok(head) => head,
        Err(e) => {
            errors.push(format!("HEAD could not be read: {}", e.kind()));
            return;
        }
    };
    let head = head.trim();
    if let Some(target) = head.strip_prefix("ref:") {
        let target = target.trim();
        if target == REFTABLE_PLACEHOLDER {
            errors.push("reftable refs are not read".to_owned());
            return;
        }
        identity.current_branch = target.strip_prefix("refs/heads/").map(str::to_owned);
        // An unborn branch has no commit yet: head stays None.
        identity.head = resolve_ref(dirs, target, 0);
    } else if is_object_id(head) {
        identity.head = Some(head.to_ascii_lowercase());
    } else {
        errors.push("HEAD is not a ref or commit".to_owned());
    }
}

/// The commit `refname` points at: a loose ref, else `packed-refs`.
fn resolve_ref(dirs: &GitDirs, refname: &str, depth: usize) -> Option<String> {
    // A ref is a relative name inside the git directory: never `..`, an
    // absolute path, a drive or a backslash.
    if depth > MAX_SYMREF_DEPTH
        || refname.is_empty()
        || refname.starts_with('/')
        || refname.contains(['\\', ':'])
        || refname
            .split('/')
            .any(|part| part == ".." || part.is_empty())
    {
        return None;
    }
    // Per-checkout refs (HEAD-like) live in git_dir, shared refs in common_dir.
    let loose = if refname.starts_with("refs/") {
        dirs.common_dir.join(refname)
    } else {
        dirs.git_dir.join(refname)
    };
    if let Ok(text) = std::fs::read_to_string(&loose) {
        let text = text.trim();
        if let Some(target) = text.strip_prefix("ref:") {
            return resolve_ref(dirs, target.trim(), depth + 1);
        }
        if is_object_id(text) {
            return Some(text.to_ascii_lowercase());
        }
    }
    let packed = std::fs::read_to_string(dirs.common_dir.join("packed-refs")).ok()?;
    packed
        .lines()
        .filter(|line| !line.starts_with(['#', '^']))
        .find_map(|line| {
            let (id, name) = line.split_once(' ')?;
            (name.trim() == refname && is_object_id(id)).then(|| id.to_ascii_lowercase())
        })
}

/// The branch `refs/remotes/<remote>/HEAD` names.
fn remote_default_branch(dirs: &GitDirs, remote: &str) -> Option<String> {
    if remote.split('/').any(|part| part == "..") {
        return None;
    }
    let text = std::fs::read_to_string(
        dirs.common_dir
            .join("refs/remotes")
            .join(remote)
            .join("HEAD"),
    )
    .ok()?;
    let prefix = format!("refs/remotes/{remote}/");
    text.trim()
        .strip_prefix("ref:")?
        .trim()
        .strip_prefix(&prefix)
        .filter(|branch| !branch.is_empty())
        .map(str::to_owned)
}

/// Where Apple, Homebrew, distribution and Git for Windows builds keep the
/// system config. A given git reads only its own; reading all of them can
/// apply a stale file's `insteadOf` (documented).
#[cfg(not(windows))]
const SYSTEM_CONFIGS: &[&str] = &[
    "/etc/gitconfig",
    "/opt/homebrew/etc/gitconfig",
    "/usr/local/etc/gitconfig",
];
#[cfg(windows)]
const SYSTEM_CONFIGS: &[&str] = &[
    r"C:\Program Files\Git\etc\gitconfig",
    r"C:\ProgramData\Git\config",
];

/// How deep `include.path` is followed, as git's own limit.
const MAX_INCLUDE_DEPTH: usize = 10;

/// The system and user git config, in git's order: system
/// (`$GIT_CONFIG_SYSTEM`, else the usual system files, unless
/// `$GIT_CONFIG_NOSYSTEM`), then global (`$GIT_CONFIG_GLOBAL`, else
/// `$XDG_CONFIG_HOME/git/config` and `~/.gitconfig`). `include.path` is
/// followed; `includeIf` is not. Unreadable or unparseable files are skipped.
fn global_config(home: Option<&Path>) -> Option<GitConfig> {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let mut files: Vec<PathBuf> = Vec::new();
    // A git boolean: unset, empty, 0, false, no or off read the system file.
    let no_system = env("GIT_CONFIG_NOSYSTEM").is_some_and(|value| {
        !matches!(
            value.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    });
    if !no_system {
        match env("GIT_CONFIG_SYSTEM") {
            Some(path) => files.push(path.into()),
            None => files.extend(SYSTEM_CONFIGS.iter().map(PathBuf::from)),
        }
    }
    match env("GIT_CONFIG_GLOBAL") {
        Some(path) => files.push(path.into()),
        None => {
            let xdg = env("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| home.map(|h| h.join(".config")));
            files.extend(xdg.map(|dir| dir.join("git").join("config")));
            files.extend(home.map(|h| h.join(".gitconfig")));
        }
    }
    let mut merged = GitConfig::default();
    for path in files {
        if let Some(config) = read_config_file(&path, home, 0) {
            merged.entries.extend(config.entries);
        }
    }
    Some(merged)
}

fn read_config_file(path: &Path, home: Option<&Path>, depth: usize) -> Option<GitConfig> {
    let config = GitConfig::parse(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(with_includes(config, path.parent()?, home, depth))
}

/// `config` with each `include.path` replaced, in place, by the file it
/// names (relative to `dir`, or `~/` to `home`).
fn with_includes(config: GitConfig, dir: &Path, home: Option<&Path>, depth: usize) -> GitConfig {
    let mut out = GitConfig::default();
    for entry in config.entries {
        let include =
            (entry.section == "include" && entry.subsection.is_none() && entry.key == "path")
                .then(|| entry.value.clone())
                .flatten();
        out.entries.push(entry);
        let Some(target) = include else { continue };
        if depth >= MAX_INCLUDE_DEPTH {
            continue;
        }
        let path = match target.strip_prefix("~/") {
            Some(rest) => match home {
                Some(home) => home.join(rest),
                None => continue,
            },
            None => dir.join(&target),
        };
        if let Some(included) = read_config_file(&path, home, depth + 1) {
            out.entries.extend(included.entries);
        }
    }
    out
}

/// Whether `a` and `b` differ in `head` alone, which is kept but not pushed
/// (point guard ruling). Everything else pushes: what groups or labels a
/// checkout, and its upstream status, `fetched_at_ms` included (C16 Rev
/// 2.3.1), at most once per root per second.
pub(super) fn same_except_head(a: &ProjectGitIdentity, b: &ProjectGitIdentity) -> bool {
    let unpushed = |identity: &ProjectGitIdentity| ProjectGitIdentity {
        head: None,
        ..identity.clone()
    };
    unpushed(a) == unpushed(b)
}

/// Whether a change at `path` can change the identity. Judged relative to
/// the watched directory it is in (`dirs`), so a folder named `refs` in the
/// project's own location does not count; outside them, by its name.
fn is_identity_change(path: &Path, dirs: &[(PathBuf, notify::RecursiveMode)]) -> bool {
    let within = dirs
        .iter()
        .filter_map(|(dir, _)| Some((dir, path.strip_prefix(dir).ok()?)))
        // A watched directory itself is judged as an entry of its parent.
        .filter(|(_, relative)| !relative.as_os_str().is_empty())
        .max_by_key(|(dir, _)| dir.as_os_str().len());
    match within {
        // Under `refs`: every change is a branch, remote or remote HEAD.
        Some((dir, _)) if is_refs_dir(dir) => true,
        // The project root (always watched first): only its `.git` counts,
        // never a project file that happens to be named `config` or `HEAD`.
        Some((dir, relative)) if dirs.first().is_some_and(|(root, _)| root == dir) => {
            relative == Path::new(".git")
        }
        Some((_, relative)) => relative.components().count() == 1 && is_identity_path(relative),
        None => is_identity_path(path),
    }
}

/// `refs`, `refs/heads` or `refs/remotes` of a git directory.
fn is_refs_dir(dir: &Path) -> bool {
    fn name(dir: Option<&Path>) -> Option<&str> {
        dir?.file_name()?.to_str()
    }
    match name(Some(dir)) {
        Some("refs") => true,
        Some("heads" | "remotes") => name(dir.parent()) == Some("refs"),
        _ => false,
    }
}

fn is_identity_path(path: &Path) -> bool {
    let relevant_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            let name = name.strip_suffix(".lock").unwrap_or(name);
            matches!(
                name,
                "HEAD" | "FETCH_HEAD" | "config" | "packed-refs" | "commondir" | "gitdir" | ".git"
            )
        });
    relevant_name || path.components().any(|c| c.as_os_str() == "refs")
}

impl Engine {
    /// This daemon's install ID (see `pu_core::install_id`).
    pub(super) fn install_id(&self) -> &str {
        self.install_id.get_or_init(|| {
            let Some(path) = &self.install_id_path else {
                return pu_core::install_id::generate();
            };
            pu_core::install_id::load_or_create(path).unwrap_or_else(|error| {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "could not read or create the install id; local-only project IDs will change on restart"
                );
                pu_core::install_id::generate()
            })
        })
    }

    /// Reads `root` off the async workers, for at most
    /// [`IDENTITY_READ_TIMEOUT`]. A read that fails or stalls (a sleeping
    /// disk, a dead network mount) or panics gives [`fallback_identity`];
    /// `false` then says it is not to be cached as the root's settled
    /// identity, so the next caller reads again.
    async fn read_identity_blocking(&self, root: &str) -> (ProjectGitIdentity, WatchSet, bool) {
        let path = PathBuf::from(root);
        let install_id = self.install_id().to_owned();
        let home = self.home.clone();
        let read = tokio::task::spawn_blocking(move || {
            let global = global_config(home.as_deref());
            read_identity(&path, &install_id, global.as_ref(), home.as_deref())
        });
        match tokio::time::timeout(IDENTITY_READ_TIMEOUT, read).await {
            Ok(Ok((identity, watch))) => (identity, watch, true),
            Ok(Err(_)) => {
                let (identity, watch) = fallback_identity(root, "git identity read failed");
                (identity, watch, false)
            }
            Err(_) => {
                let (identity, watch) = fallback_identity(root, "git identity read timed out");
                (identity, watch, false)
            }
        }
    }

    /// The cached identity of `root`, if it has been read.
    pub(super) fn cached_git_identity(&self, root: &str) -> Option<ProjectGitIdentity> {
        self.git_identities
            .entries
            .lock()
            .unwrap()
            .get(root)
            .map(|cached| cached.identity.clone())
    }

    /// The identity of `root`, from the cache when it is a registered
    /// project. A registered root missing from the cache is read and watched
    /// now; any other root is read once and not kept.
    pub(super) async fn git_identity(&self, root: &str) -> ProjectGitIdentity {
        if let Some(cached) = self.git_identities.entries.lock().unwrap().get(root) {
            return cached.identity.clone();
        }
        let registered = self.registered_projects().iter().any(|r| r == root);
        if !registered {
            return self.read_identity_blocking(root).await.0;
        }
        // Waiting on another reader of this root is bounded too.
        // Any read, even one that finished while this waited, will do.
        match tokio::time::timeout(
            IDENTITY_READ_TIMEOUT,
            self.refresh_git_identity_since(root, 0),
        )
        .await
        {
            Ok((_, identity)) => identity,
            Err(_) => fallback_identity(root, "git identity read timed out").0,
        }
    }

    /// Pushes an identity change of `root` (a registration that changed
    /// it), through the daemon's coalesced push like every other change.
    pub(super) fn push_identity_change(&self, root: &str) {
        tracing::debug!(root, "git identity changed on registration");
        self.projects_changed.notify();
    }

    /// The generation to pass to [`Self::refresh_git_identity_since`] for
    /// "a read that starts after now".
    pub(super) fn git_identity_generation(&self) -> u64 {
        self.git_identities
            .generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `root`'s identity from a read that started at generation `since` or
    /// later, reading (and re-arming its watch) only when there is none.
    /// Returns the identity cached before, when this read replaced it.
    pub(super) async fn refresh_git_identity_since(
        &self,
        root: &str,
        since: u64,
    ) -> (Option<ProjectGitIdentity>, ProjectGitIdentity) {
        let lock = self
            .git_identities
            .reading
            .lock()
            .unwrap()
            .entry(root.to_owned())
            .or_default()
            .clone();
        let _reading = lock.lock().await;
        let before = match self.git_identities.entries.lock().unwrap().get(root) {
            Some(cached) if cached.read >= since => return (None, cached.identity.clone()),
            Some(cached) => Some(cached.identity.clone()),
            None => None,
        };
        let read = self
            .git_identities
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (identity, watch, settled) = self.read_identity_blocking(root).await;
        // A stalled read is reported, not kept: the next caller reads again.
        // A root unregistered while this read ran stays forgotten.
        if !settled || !self.registered_projects().iter().any(|r| r == root) {
            return (before, identity);
        }
        let watcher = arm_watch(self.watch_context(), root.to_owned(), watch)
            .await
            .map(|a| a.watcher);
        let (identity, replaced) = {
            let mut entries = self.git_identities.entries.lock().unwrap();
            // A watch read that started after this one and finished first is
            // newer: keep its identity, and take over with this watch.
            let identity = match entries.get(root) {
                Some(cached) if cached.read > read => cached.identity.clone(),
                _ => identity,
            };
            let read = entries
                .get(root)
                .map_or(read, |cached| cached.read.max(read));
            let replaced = entries.insert(
                root.to_owned(),
                Cached {
                    identity: identity.clone(),
                    read,
                    _watcher: watcher,
                },
            );
            (identity, replaced)
        };
        // The old watcher is dropped outside the lock.
        drop_watchers(replaced);
        (before, identity)
    }

    /// Drops the cached identity, and with it the watch, of every root not
    /// in `registered`.
    pub(super) fn forget_unregistered_git_identities(&self, registered: &[String]) {
        let dropped: Vec<_> = {
            let mut entries = self.git_identities.entries.lock().unwrap();
            let gone: Vec<_> = entries
                .keys()
                .filter(|root| !registered.contains(root))
                .cloned()
                .collect();
            gone.iter()
                .filter_map(|root| entries.remove(root))
                .collect()
        };
        drop_watchers(dropped);
        self.git_identities
            .reading
            .lock()
            .unwrap()
            .retain(|root, _| registered.contains(root));
    }

    /// Drops the cached identities (and watches) of `roots`.
    pub(super) fn forget_git_identities(&self, roots: &[String]) {
        let dropped: Vec<_> = {
            let mut entries = self.git_identities.entries.lock().unwrap();
            roots
                .iter()
                .filter_map(|root| entries.remove(root))
                .collect()
        };
        drop_watchers(dropped);
        let mut reading = self.git_identities.reading.lock().unwrap();
        for root in roots {
            reading.remove(root);
        }
    }

    fn watch_context(&self) -> WatchContext {
        WatchContext {
            identities: Arc::downgrade(&self.git_identities),
            changed: self.projects_changed.clone(),
            install_id: self.install_id().to_owned(),
            home: self.home.clone(),
        }
    }
}

/// What a watch needs to refresh and push without the engine.
#[derive(Clone)]
struct WatchContext {
    identities: std::sync::Weak<GitIdentities>,
    changed: super::projects_push::ProjectsPush,
    install_id: String,
    home: Option<PathBuf>,
}

impl WatchContext {
    fn read(&self, root: &str) -> impl FnOnce() -> (ProjectGitIdentity, WatchSet) + Send + 'static {
        let (install_id, home, path) = (
            self.install_id.clone(),
            self.home.clone(),
            PathBuf::from(root),
        );
        move || {
            let global = global_config(home.as_deref());
            read_identity(&path, &install_id, global.as_ref(), home.as_deref())
        }
    }
}

/// Watches what `root`'s identity was read from (`watch`). A relevant change
/// re-reads it after `REFRESH_DEBOUNCE` and, if it changed other than in
/// `head` alone, pushes the project list. When the re-read finds new places
/// to watch (`git init`, a first fetch creating `refs/remotes`), the watch is
/// re-armed. `None` when nothing could be watched.
///
/// A read that ran out of time, or whose upstream count did, is tried again
/// after [`retry_wait`]: nothing in `.git` need change again, so waiting for
/// that would leave the root without its ahead and behind counts.
///
/// Runs on the blocking pool: FSEvents starts each stream on a thread of its
/// own and waits for it, which under load takes seconds to minutes. On a
/// runtime thread that stalls every task scheduled there (MESH-ISSUE.73).
async fn arm_watch(context: WatchContext, root: String, watch: WatchSet) -> Option<Armed> {
    tokio::task::spawn_blocking(move || arm_watch_blocking(context, root, watch))
        .await
        .ok()
        .flatten()
}

/// Drops `watchers` on the blocking pool: stopping an FSEvents watcher joins
/// its thread, which blocks like starting one (see `arm_watch`).
fn drop_watchers<T: Send + 'static>(watchers: T) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn_blocking(move || drop(watchers));
        }
        Err(_) => drop(watchers),
    }
}

fn arm_watch_blocking(context: WatchContext, root: String, watch: WatchSet) -> Option<Armed> {
    use notify::Watcher;
    if watch.dirs.is_empty() {
        return None;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let kick = tx.clone();
    let watched = watch.dirs.clone();
    let handler = move |event: notify::Result<notify::Event>| {
        let relevant = match &event {
            Ok(event) => {
                !matches!(event.kind, notify::EventKind::Access(_))
                    && (event.need_rescan()
                        || event.paths.iter().any(|p| is_identity_change(p, &watched)))
            }
            Err(_) => true,
        };
        if relevant {
            // Full means a refresh is already queued.
            let _ = tx.try_send(());
        }
    };
    let config = notify::Config::default().with_follow_symlinks(false);
    let mut watcher = match notify::RecommendedWatcher::new(handler, config) {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::warn!(root, %error, "git identity watch failed; identity refreshes on registration only");
            return None;
        }
    };
    for (dir, mode) in &watch.dirs {
        if let Err(error) = watcher.watch(dir, *mode) {
            tracing::debug!(root, dir = %dir.display(), %error, "git identity watch skipped a directory");
        }
    }
    tokio::spawn(async move {
        let mut late = watch.upstream_late;
        let mut attempt = 0;
        // Ends when the watcher (and with it `tx`) is dropped or replaced.
        loop {
            let changed = if late {
                tokio::time::timeout(retry_wait(attempt), rx.recv()).await
            } else {
                Ok(rx.recv().await)
            };
            match changed {
                Ok(None) => break,
                Ok(Some(())) => {
                    attempt = 0;
                    tokio::time::sleep(REFRESH_DEBOUNCE).await;
                    while rx.try_recv().is_ok() {}
                }
                Err(_) => attempt += 1,
            }
            // The read's place in line: a newer read (a registration's)
            // that lands first is never overwritten by this one.
            let Some(read) = context.identities.upgrade().map(|ids| {
                ids.generation
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            }) else {
                break;
            };
            let Ok(Ok((identity, next_watch))) = tokio::time::timeout(
                IDENTITY_READ_TIMEOUT,
                tokio::task::spawn_blocking(context.read(&root)),
            )
            .await
            else {
                late = true;
                continue;
            };
            late = next_watch.upstream_late;
            let Some(identities) = context.identities.upgrade() else {
                break;
            };
            // A failed re-arm keeps the working watch and tries again on the
            // next change.
            let replacement = if next_watch.dirs != watch.dirs {
                arm_watch(context.clone(), root.clone(), next_watch).await
            } else {
                None
            }
            .map(|armed| {
                // A change made while this read ran (queued on this
                // watch, now being replaced) is re-read on the new one.
                if rx.try_recv().is_ok() {
                    let _ = armed.kick.try_send(());
                }
                armed.watcher
            });
            let rearm = replacement.is_some();
            let (pushed, old_watcher) = {
                let mut entries = identities.entries.lock().unwrap();
                let Some(cached) = entries.get_mut(&root) else {
                    break;
                };
                if cached.read > read {
                    // Replaced by a newer read (and watch); this task's
                    // watcher is gone or going.
                    break;
                }
                cached.read = read;
                // A new commit on the same branch is kept but not pushed
                // (point guard ruling) unless it moves the upstream status
                // (C16), its fetch time included (Rev 2.3.1).
                let pushed =
                    cached.identity != identity && !same_except_head(&cached.identity, &identity);
                cached.identity = identity;
                let old = replacement.and_then(|new| cached._watcher.replace(new));
                (pushed, old)
            };
            // Dropped outside the lock; dropping this task's own watcher
            // ends this loop, and the new watch carries on.
            drop_watchers(old_watcher);
            drop(identities);
            if pushed {
                // Coalesced per daemon (MESH-ISSUE.25): at most one push a
                // second across every root, so at most one per root too (C16).
                tracing::debug!(root, "git identity changed");
                context.changed.notify();
            }
            if rearm {
                break;
            }
        }
    });
    Some(Armed {
        watcher: Box::new(watcher),
        kick,
    })
}

/// A started watch: its watcher, and a way to queue one refresh on it. Drop
/// `kick` once used, or the watch's task outlives its watcher.
struct Armed {
    watcher: Box<dyn notify::Watcher + Send>,
    kick: tokio::sync::mpsc::Sender<()>,
}

#[cfg(test)]
impl Engine {
    /// Pin `root`'s project ID, as a registered project's read would.
    pub(crate) fn set_project_id_for_test(&self, root: &str, project_id: &str) {
        self.git_identities.entries.lock().unwrap().insert(
            root.to_string(),
            Cached {
                identity: ProjectGitIdentity {
                    project_id: Some(project_id.to_string()),
                    ..ProjectGitIdentity::default()
                },
                read: 0,
                _watcher: None,
            },
        );
    }
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;

//! Each registered project's git identity (MESH-PROJ.1).
//!
//! Read straight from `.git` (config, HEAD, refs, packed-refs) — no git
//! process — once on registration, then cached per root and refreshed when a
//! watched `.git/config`, `HEAD` or ref changes (debounced). A change that
//! alters the identity is pushed to project-registry subscribers like any
//! registry change. Inventory reads only the cache.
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
use pu_core::protocol::ProjectGitIdentity;

use super::Engine;

/// How long a burst of `.git` changes (a checkout, a fetch) settles before
/// the identity is read again.
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(200);

/// Symbolic refs followed before giving up (a loop or a broken chain).
const MAX_SYMREF_DEPTH: usize = 5;

/// Cached identities by canonical project root.
#[derive(Default)]
pub(super) struct GitIdentities {
    entries: Mutex<HashMap<String, Cached>>,
}

struct Cached {
    identity: ProjectGitIdentity,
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
#[derive(Default, PartialEq)]
struct WatchSet {
    dirs: Vec<(PathBuf, notify::RecursiveMode)>,
}

/// Reads `root`'s identity from disk. Never fails: what cannot be read is
/// `None` with the reason in `git_identity_error`, and the project ID falls
/// back to the local-only ID.
fn read_identity(
    root: &Path,
    install_id: &str,
    global_config: Option<&GitConfig>,
) -> (ProjectGitIdentity, WatchSet) {
    let canonical_root = root.to_string_lossy().into_owned();
    let mut identity = ProjectGitIdentity::default();
    // The root itself, so a `.git` that appears (git init) or changes is seen.
    let mut watch = WatchSet {
        dirs: vec![(root.to_path_buf(), notify::RecursiveMode::NonRecursive)],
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
            for refs in ["refs/heads", "refs/remotes"] {
                let dir = dirs.common_dir.join(refs);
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
                        merged.entries.extend(repository.entries);
                        merged
                    })
                    .map_err(|e| e.to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err("git config is missing".to_owned())
                }
                Err(e) => Err(format!("git config could not be read: {}", e.kind())),
            };
            let init_default = |config: Option<&GitConfig>| {
                config
                    .and_then(|c| c.get("init", None, "defaultbranch"))
                    .or_else(|| global_config?.get("init", None, "defaultbranch"))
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
                        read_remote(root, remote, &config, &mut identity, &mut errors);
                        identity.default_branch = remote_default_branch(&dirs, remote);
                    }
                    if identity.default_branch.is_none() {
                        identity.default_branch = local_default;
                    }
                }
            }
        }
    }
    identity.project_id = Some(match &identity.remote_key {
        Some(key) => gid::project_id(key),
        None => gid::local_project_id(install_id, &canonical_root),
    });
    if !errors.is_empty() {
        identity.git_identity_error = Some(errors.join("; "));
    }
    (identity, watch)
}

/// The identifying remote's key and credential-free URL.
fn read_remote(
    root: &Path,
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
        // one folder agree. Relative paths are relative to the checkout.
        Some(path) => {
            let joined = root.join(&path);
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

/// The user's global git config (`~/.gitconfig`, then the XDG one), read
/// for `init.defaultBranch` only.
fn global_config(home: Option<&Path>) -> Option<GitConfig> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".config")))
        .map(|dir| dir.join("git").join("config"));
    let mut merged = GitConfig::default();
    for path in [xdg, home.map(|h| h.join(".gitconfig"))]
        .into_iter()
        .flatten()
    {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(config) = GitConfig::parse(&text)
        {
            merged.entries.extend(config.entries);
        }
    }
    Some(merged)
}

/// Whether two identities differ only in `head`: a commit on the same
/// branch, or a move while detached (a rebase step). Neither is pushed.
fn same_except_head(a: &ProjectGitIdentity, b: &ProjectGitIdentity) -> bool {
    ProjectGitIdentity {
        head: None,
        ..a.clone()
    } == ProjectGitIdentity {
        head: None,
        ..b.clone()
    }
}

/// Whether a changed path can change the identity: HEAD, config,
/// packed-refs, gitdir links or anything under `refs/`.
fn is_identity_path(path: &Path) -> bool {
    let relevant_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            let name = name.strip_suffix(".lock").unwrap_or(name);
            matches!(
                name,
                "HEAD" | "config" | "packed-refs" | "commondir" | "gitdir" | ".git"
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

    async fn read_identity_blocking(&self, root: &str) -> (ProjectGitIdentity, WatchSet) {
        let root = PathBuf::from(root);
        let install_id = self.install_id().to_owned();
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || {
            let global = global_config(home.as_deref());
            read_identity(&root, &install_id, global.as_ref())
        })
        .await
        .unwrap_or_else(|_| {
            let identity = ProjectGitIdentity {
                git_identity_error: Some("git identity read failed".into()),
                ..Default::default()
            };
            (identity, WatchSet::default())
        })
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
        self.refresh_git_identity(root).await
    }

    /// Reads `root` again, caches it and (re)starts its watch. Returns the
    /// identity.
    pub(super) async fn refresh_git_identity(&self, root: &str) -> ProjectGitIdentity {
        let (identity, watch) = self.read_identity_blocking(root).await;
        let watcher = arm_watch(self.watch_context(), root.to_owned(), watch);
        self.git_identities.entries.lock().unwrap().insert(
            root.to_owned(),
            Cached {
                identity: identity.clone(),
                _watcher: watcher,
            },
        );
        identity
    }

    /// Drops the cached identity, and with it the watch, of every root not
    /// in `registered`.
    pub(super) fn forget_unregistered_git_identities(&self, registered: &[String]) {
        self.git_identities
            .entries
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
        drop(dropped);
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
    changed: tokio::sync::broadcast::Sender<()>,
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
            read_identity(&path, &install_id, global.as_ref())
        }
    }
}

/// Watches what `root`'s identity was read from (`watch`). A relevant change
/// re-reads it after `REFRESH_DEBOUNCE` and, if it changed other than in
/// `head` alone, pushes the project list. When the re-read finds new places
/// to watch (`git init`, a first fetch creating `refs/remotes`), the watch is
/// re-armed. `None` when nothing could be watched.
fn arm_watch(
    context: WatchContext,
    root: String,
    watch: WatchSet,
) -> Option<Box<dyn notify::Watcher + Send>> {
    use notify::Watcher;
    if watch.dirs.is_empty() {
        return None;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let handler = move |event: notify::Result<notify::Event>| {
        let relevant = match &event {
            Ok(event) => {
                !matches!(event.kind, notify::EventKind::Access(_))
                    && (event.need_rescan() || event.paths.iter().any(|p| is_identity_path(p)))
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
        // Ends when the watcher (and with it `tx`) is dropped or replaced.
        while rx.recv().await.is_some() {
            tokio::time::sleep(REFRESH_DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            let Ok((identity, next_watch)) = tokio::task::spawn_blocking(context.read(&root)).await
            else {
                continue;
            };
            let Some(identities) = context.identities.upgrade() else {
                break;
            };
            let rearm = next_watch != watch;
            let replacement = rearm
                .then(|| arm_watch(context.clone(), root.clone(), next_watch))
                .flatten();
            let (pushed, old_watcher) = {
                let mut entries = identities.entries.lock().unwrap();
                let Some(cached) = entries.get_mut(&root) else {
                    break;
                };
                // A new commit on the same branch is kept but not pushed
                // (point guard ruling): only what groups or labels a
                // checkout is.
                let pushed =
                    cached.identity != identity && !same_except_head(&cached.identity, &identity);
                cached.identity = identity;
                let old = rearm.then(|| std::mem::replace(&mut cached._watcher, replacement));
                (pushed, old)
            };
            // Dropped outside the lock; dropping this task's own watcher
            // ends this loop, and the new watch carries on.
            drop(old_watcher);
            if pushed {
                tracing::debug!(root, "git identity changed");
                let _ = context.changed.send(());
            }
            if rearm {
                break;
            }
        }
    });
    Some(Box::new(watcher))
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;

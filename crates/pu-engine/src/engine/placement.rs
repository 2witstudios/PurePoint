//! Placing a project (plan §9 C4, C5): publish a local-only project to a
//! remote, and clone a project onto this computer. Both run git, which is how
//! a remote is contacted; the identity that results is read from `.git` as
//! always.

use pu_core::git_identity::{redact_credentials, repository_name, strip_credentials};
use pu_core::protocol::{self as protocol, ClonePhase, Response};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, watch};

use super::Engine;
use crate::git::{local_git, remote_git_command, remote_git_output};
use crate::principal::Principal;

/// Clones in flight by request ID, each with the sender that cancels it.
pub(super) type Clones = Arc<Mutex<HashMap<String, CloneHandle>>>;

/// A clone in flight: how to cancel it and who started it (C5 Rev 2.1.2).
pub(super) struct CloneHandle {
    cancel: watch::Sender<bool>,
    /// The starting principal's key (`local` or `peer:<member>`).
    starter: String,
}

/// Where a clone sends its `CloneProgress` replies as it runs.
pub type CloneProgressSink = mpsc::UnboundedSender<Response>;

/// A remote name git accepts and no option parser can mistake for a flag.
fn valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.', '/'])
        && !name.ends_with(['.', '/'])
        && !name.contains("..")
        && !name.contains("//")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
}

/// A URL git can be handed as a remote: one the identity parser reads, and
/// never one an option parser could take for a flag.
fn valid_remote_url(url: &str) -> bool {
    !url.is_empty() && !url.starts_with('-') && strip_credentials(url).is_some()
}

impl Engine {
    /// `PublishProject`: add `remote_url` as `remote_name` (default `origin`)
    /// once `git ls-remote` reads it, optionally push the current branch,
    /// then report and push the new identity.
    pub(super) async fn handle_publish_project(
        &self,
        project_root: &str,
        remote_url: &str,
        remote_name: Option<String>,
        push: bool,
    ) -> Response {
        if !self.registered_projects().iter().any(|r| r == project_root) {
            return Self::inventory_error(
                "NOT_FOUND",
                format!("{project_root} is not a registered project"),
            );
        }
        let name = remote_name.unwrap_or_else(|| "origin".into());
        if !valid_remote_name(&name) {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                format!("{name:?} is not a valid remote name"),
            );
        }
        let url = remote_url.trim();
        if let Some(refusal) = remote_url_refusal(url) {
            return refusal;
        }
        let root = Path::new(project_root);
        let redact = |text: &str| redact_credentials(text.trim(), url);

        match local_git(&["remote"], root).await {
            Ok(names) if names.lines().any(|line| line.trim() == name) => {
                return Self::inventory_error(
                    protocol::REMOTE_EXISTS,
                    format!("this project already has a remote named {name}"),
                );
            }
            Ok(_) => {}
            Err(error) => return Self::inventory_error("IO_ERROR", redact(&error.to_string())),
        }
        // Checked before anything changes: a push needs a branch.
        let branch = if push {
            match local_git(&["symbolic-ref", "--short", "-q", "HEAD"], root).await {
                Ok(branch) if !branch.is_empty() => Some(branch),
                _ => {
                    return Self::inventory_error(
                        protocol::PUSH_FAILED,
                        "HEAD is detached: check out a branch to push it".into(),
                    );
                }
            }
        } else {
            None
        };

        match remote_git_output(&["ls-remote", "--", url], root).await {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                return Self::inventory_error(
                    protocol::INVALID_REMOTE,
                    redact(&String::from_utf8_lossy(&output.stderr)),
                );
            }
            Err(error) => {
                return Self::inventory_error(protocol::INVALID_REMOTE, redact(&error.to_string()));
            }
        }
        if let Err(error) = local_git(&["remote", "add", "--", &name, url], root).await {
            // Another publish may have added it meanwhile.
            let exists = local_git(&["remote"], root)
                .await
                .is_ok_and(|names| names.lines().any(|line| line.trim() == name));
            let code = if exists {
                protocol::REMOTE_EXISTS
            } else {
                "IO_ERROR"
            };
            return Self::inventory_error(code, redact(&error.to_string()));
        }
        if let Some(branch) = &branch {
            let refspec = format!("HEAD:refs/heads/{branch}");
            let pushed =
                remote_git_output(&["push", "--set-upstream", "--", &name, &refspec], root).await;
            let failure = match pushed {
                Ok(output) if output.status.success() => None,
                Ok(output) => Some(String::from_utf8_lossy(&output.stderr).into_owned()),
                Err(error) => Some(error.to_string()),
            };
            if let Some(failure) = failure {
                // The remote stays: the project is published, not pushed.
                self.refresh_identity_after_change(project_root).await;
                return Self::inventory_error(
                    protocol::PUSH_FAILED,
                    format!(
                        "added remote {name}, but pushing {branch} failed: {}",
                        redact(&failure)
                    ),
                );
            }
        }
        let identity = self.refresh_identity_after_change(project_root).await;
        Response::PublishProjectResult {
            project_root: project_root.to_owned(),
            identity,
            pushed_branch: branch,
        }
    }

    /// Re-reads `root`'s identity after this daemon changed its `.git`, and
    /// pushes the project list. Only a read that starts now can see the
    /// change, so the watch's own read (if it started earlier) is not reused.
    async fn refresh_identity_after_change(
        &self,
        root: &str,
    ) -> pu_core::protocol::ProjectGitIdentity {
        let since = self.git_identity_generation();
        let (_, identity) = self.refresh_git_identity_since(root, since).await;
        self.projects_changed.notify();
        identity
    }
}

impl Engine {
    /// `SuggestCloneDir`: the parent folder of the most recently registered
    /// project (still registered), else Home, joined with the repository's
    /// name.
    pub(super) fn suggest_clone_dir(&self, remote_url: &str) -> Response {
        let Some(name) = repository_name(remote_url) else {
            return Self::inventory_error(
                protocol::INVALID_REMOTE,
                "cannot tell the repository's name from this URL".into(),
            );
        };
        let parent = {
            let registry = self.project_registry.lock().unwrap();
            registry
                .last_registered
                .as_ref()
                .filter(|root| registry.registered.contains(root))
                .or(registry.registered.last())
                .and_then(|root| Path::new(root).parent().map(Path::to_path_buf))
        };
        let Some(parent) = parent.or_else(|| self.home.clone()) else {
            return Self::inventory_error("NOT_FOUND", "no Home folder to clone into".into());
        };
        Response::SuggestedCloneDir {
            path: parent.join(name).to_string_lossy().into_owned(),
        }
    }

    /// `CancelClone` on behalf of `principal`, at once (C5 Rev 2.1.2). An
    /// unknown or finished clone: `Ok`, idempotent. One in flight is cancelled
    /// (it ends with `CANCELLED`) when `principal` started it or is this
    /// computer's owner (local); for anyone else the reply is `not_granted`
    /// and the clone keeps running (MESH-ISSUE.18).
    pub(super) fn cancel_clone(&self, principal: &Principal, request_id: &str) -> Response {
        let clones = self.clones.lock().unwrap();
        let Some(handle) = clones.get(request_id) else {
            return Response::Ok;
        };
        if !matches!(principal, Principal::Local | Principal::Terminal)
            && handle.starter != principal.key()
        {
            return Response::Error {
                code: crate::principal::NOT_GRANTED.into(),
                message: format!("clone {request_id} was started by another principal"),
                detail: None,
            };
        }
        let _ = handle.cancel.send(true);
        Response::Ok
    }

    /// Cancels the clone `request_id` for `principal` if one is running (a
    /// client that hung up), by the same rule as [`Self::cancel_clone`].
    pub fn cancel_clone_by_id(&self, principal: &Principal, request_id: &str) {
        let _ = self.cancel_clone(principal, request_id);
    }

    /// `CloneProject`: clone `remote_url` into `dest_dir` with this
    /// computer's credentials, sending `CloneProgress` to `progress`, then
    /// register it like `AddProject`. Answers the final reply:
    /// `CloneProjectResult` or `Error`. Nothing is registered unless the clone
    /// completed, and on failure the folder is removed only if this clone
    /// created it (an empty folder it was given is emptied again).
    pub async fn clone_project(
        &self,
        principal: &Principal,
        request_id: &str,
        remote_url: &str,
        dest_dir: &str,
        progress: Option<CloneProgressSink>,
    ) -> Response {
        let url = remote_url.trim();
        if let Some(refusal) = remote_url_refusal(url) {
            return refusal;
        }
        let dest = PathBuf::from(dest_dir);
        if !dest.is_absolute() {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                "choose an absolute destination folder".into(),
            );
        }
        let (cancel_tx, cancel) = watch::channel(false);
        {
            let mut clones = self.clones.lock().unwrap();
            if clones.contains_key(request_id) {
                return Self::inventory_error(
                    "INVALID_ARGUMENT",
                    format!("a clone with request ID {request_id} is already running"),
                );
            }
            clones.insert(
                request_id.to_owned(),
                CloneHandle {
                    cancel: cancel_tx,
                    starter: principal.key(),
                },
            );
        }
        let _registered = CloneEntry {
            clones: self.clones.clone(),
            request_id: request_id.to_owned(),
        };
        let place = match Placement::prepare(&dest).await {
            Ok(place) => place,
            Err(response) => return response,
        };
        let send = |phase, percent| {
            if let Some(progress) = &progress {
                let _ = progress.send(Response::CloneProgress {
                    request_id: request_id.to_owned(),
                    phase,
                    percent,
                });
            }
        };
        send(ClonePhase::Connecting, None);

        let outcome = run_clone(url, &dest, cancel.clone(), &send).await;
        let cancelled = || *cancel.borrow();
        let failure = match outcome {
            CloneOutcome::Done if cancelled() => Some(cancelled_error()),
            CloneOutcome::Done => None,
            CloneOutcome::Cancelled => Some(cancelled_error()),
            CloneOutcome::Failed(code, message) => Some(Self::inventory_error(
                code,
                redact_credentials(&message, url),
            )),
        };
        if let Some(error) = failure {
            place.undo().await;
            return error;
        }
        // From here the clone completes: a late cancel no longer stops it.
        let root = match tokio::task::spawn_blocking({
            let dest = dest.clone();
            move || {
                use pu_core::canon::CanonicalPath as _;
                dest.canonical()
            }
        })
        .await
        {
            Ok(Ok(root)) => root.to_string_lossy().into_owned(),
            _ => dest.to_string_lossy().into_owned(),
        };
        let registered = self.open_project_with_git(&root, true, false).await;
        if !matches!(registered, Response::InitResult { .. }) {
            place.undo().await;
            return registered;
        }
        if !self.registered_projects().iter().any(|r| r == &root) {
            place.undo().await;
            return Self::inventory_error(
                "INVALID_PROJECT_FOLDER",
                format!("{root} cannot be a project"),
            );
        }
        Response::CloneProjectResult {
            request_id: request_id.to_owned(),
            project_root: root.clone(),
            identity: self.git_identity(&root).await,
        }
    }
}

impl Engine {
    /// C6: fetch `base` from the project's identifying remote and return the
    /// remote-tracking ref to branch from. On failure, the
    /// `WorktreeFetchFailed` reply (nothing has been created), with the
    /// local base's commit for the explicit "Use local" retry.
    pub(super) async fn fetch_worktree_base(
        &self,
        project_root: &str,
        base: &str,
    ) -> Result<String, Response> {
        let root = Path::new(project_root);
        let branch = base.strip_prefix("refs/heads/").unwrap_or(base);
        let local_tip = local_git(
            &["rev-parse", "--verify", "-q", &format!("{base}^{{commit}}")],
            root,
        )
        .await
        .ok()
        .filter(|tip| !tip.is_empty());
        let failed = |reason: String| Response::WorktreeFetchFailed {
            project_root: project_root.to_owned(),
            base: base.to_owned(),
            reason: redact_credentials(reason.trim(), ""),
            local_tip: local_tip.clone(),
        };
        let is_commit = branch.len() >= 40 && branch.bytes().all(|b| b.is_ascii_hexdigit());
        if is_commit {
            return Err(failed(format!(
                "{branch} is a commit, not a branch: there is nothing to fetch"
            )));
        }
        let valid = !branch.starts_with('-')
            && local_git(&["check-ref-format", "--branch", branch], root)
                .await
                .is_ok();
        if !valid {
            return Err(failed(format!("{branch} is not a branch name")));
        }
        let Some(remote) = self.identifying_remote_name(project_root).await else {
            return Err(failed("this project has no remote to fetch from".into()));
        };
        let tracking = format!("refs/remotes/{remote}/{branch}");
        let refspec = format!("+refs/heads/{branch}:{tracking}");
        let args = ["fetch", "--no-tags", "--", &remote, &refspec];
        // Our own fetches of this repository take turns (gate review #2).
        let _fetching = self.lock_repository_fetch(root).await;
        let mut output = remote_git_output(&args, root).await;
        // A fetch outside PurePoint (an agent's own) can hold the ref lock
        // for a moment: once, wait and try again.
        // Git 2.51 to 2.53 call a held lock "reference already exists".
        let ref_locked = |o: &std::process::Output| {
            let stderr = String::from_utf8_lossy(&o.stderr);
            !o.status.success()
                && ["cannot lock ref", "reference already exists"]
                    .iter()
                    .any(|wording| stderr.contains(wording))
        };
        if matches!(&output, Ok(o) if ref_locked(o)) {
            tokio::time::sleep(FETCH_LOCK_RETRY).await;
            output = remote_git_output(&args, root).await;
        }
        match output {
            Ok(output) if output.status.success() => Ok(tracking),
            Ok(output) => Err(failed(String::from_utf8_lossy(&output.stderr).into_owned())),
            Err(error) => Err(failed(error.to_string())),
        }
    }

    /// Serializes PurePoint's base fetches of the repository at `root`,
    /// keyed by its git common dir so linked checkouts of one repository
    /// share the lock (their remote-tracking refs are shared).
    pub(super) async fn lock_repository_fetch(
        &self,
        root: &Path,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let key = local_git(
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            root,
        )
        .await
        .ok()
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| root.to_string_lossy().into_owned());
        let lock = {
            let mut locks = self.worktree_fetch.lock().unwrap();
            locks.retain(|_, lock| lock.strong_count() > 0);
            let slot = locks.entry(key).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
                *slot = std::sync::Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    /// The identifying remote's name (D-H17), as git reads the config:
    /// `origin`, else the only remote, else the remote the default branch
    /// tracks.
    pub(super) async fn identifying_remote_name(&self, project_root: &str) -> Option<String> {
        let root = Path::new(project_root);
        let names = local_git(&["remote"], root).await.ok()?;
        let names: Vec<&str> = names
            .lines()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        if names.contains(&"origin") {
            return Some("origin".into());
        }
        if let [only] = names.as_slice() {
            return Some((*only).to_owned());
        }
        let default = self.git_identity(project_root).await.default_branch?;
        let tracked = local_git(&["config", &format!("branch.{default}.remote")], root)
            .await
            .ok()?;
        names.contains(&tracked.as_str()).then_some(tracked)
    }
}

fn cancelled_error() -> Response {
    Engine::inventory_error(protocol::CANCELLED, "clone cancelled".into())
}

/// Removes a clone's request ID when the clone ends, however it ends.
struct CloneEntry {
    clones: Clones,
    request_id: String,
}

impl Drop for CloneEntry {
    fn drop(&mut self) {
        self.clones.lock().unwrap().remove(&self.request_id);
    }
}

/// Why publish or clone must not hand `url` to git, if it must not: git
/// cannot parse it, or it carries a password or token (D-H29), which would
/// reach `.git/config` and the process table. This computer's own
/// credential helper signs in instead.
fn remote_url_refusal(url: &str) -> Option<Response> {
    if !valid_remote_url(url) {
        return Some(Engine::inventory_error(
            protocol::INVALID_REMOTE,
            format!("{} is not a git remote URL", redact_credentials(url, url)),
        ));
    }
    pu_core::git_identity::carries_credentials(url).then(|| {
        Engine::inventory_error(
            protocol::INVALID_REMOTE,
            "remove the credentials from the URL; this machine's git credential helper is used"
                .into(),
        )
    })
}

/// What a clone may undo: `dest` and the missing ancestors it created
/// (`created`, `dest`'s parent first), or the contents of an empty folder it
/// was given (`created` empty and `given_empty`).
struct Placement {
    dest: PathBuf,
    /// Whether `dest` itself was made by this clone.
    made_dest: bool,
    /// Ancestors of `dest` that were missing, nearest first. Another
    /// operation may be using them by the time the clone fails: they are
    /// only ever removed while empty.
    created_ancestors: Vec<PathBuf>,
}

impl Placement {
    /// Checks `dest` is missing or empty, creating it (and missing parents)
    /// when missing.
    async fn prepare(dest: &Path) -> Result<Self, Response> {
        let dest = dest.to_path_buf();
        tokio::task::spawn_blocking(move || {
            match std::fs::read_dir(&dest) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        return Err(Engine::inventory_error(
                            protocol::DEST_EXISTS,
                            format!("{} exists and is not empty", dest.display()),
                        ));
                    }
                    return Ok(Self {
                        dest,
                        made_dest: false,
                        created_ancestors: Vec::new(),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) if dest.exists() => {
                    return Err(Engine::inventory_error(
                        protocol::DEST_EXISTS,
                        format!("{} exists and is not an empty folder", dest.display()),
                    ));
                }
                Err(error) => return Err(io_error(&error)),
            }
            let created_ancestors = dest
                .ancestors()
                .skip(1)
                .take_while(|ancestor| !ancestor.exists())
                .map(Path::to_path_buf)
                .collect();
            std::fs::create_dir_all(&dest).map_err(|error| io_error(&error))?;
            Ok(Self {
                dest,
                made_dest: true,
                created_ancestors,
            })
        })
        .await
        .unwrap_or_else(|error| Err(Engine::inventory_error("INTERNAL_ERROR", error.to_string())))
    }

    /// Removes what the clone made: `dest` (it was missing or empty, so all
    /// in it is the clone's), then each created ancestor, bottom-up, while it
    /// is empty. Never a recursive removal above `dest`: a concurrent clone
    /// or the person may have put something beside it meanwhile.
    async fn undo(self) {
        let _ = tokio::task::spawn_blocking(move || match self.made_dest {
            true => {
                let _ = std::fs::remove_dir_all(&self.dest);
                for ancestor in &self.created_ancestors {
                    // Fails, and stops, at the first one that is not empty.
                    if std::fs::remove_dir(ancestor).is_err() {
                        break;
                    }
                }
            }
            false => {
                if let Ok(entries) = std::fs::read_dir(&self.dest) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let _ = if path.is_dir() && !path.is_symlink() {
                            std::fs::remove_dir_all(&path)
                        } else {
                            std::fs::remove_file(&path)
                        };
                    }
                }
            }
        })
        .await;
    }
}

fn io_error(error: &std::io::Error) -> Response {
    let code = if error.kind() == std::io::ErrorKind::StorageFull {
        protocol::NO_SPACE
    } else {
        "IO_ERROR"
    };
    Engine::inventory_error(code, error.to_string())
}

/// How long a base fetch waits before its one retry when another git
/// process held a ref lock.
const FETCH_LOCK_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// The longest a running clone goes without a `CloneProgress` frame. git
/// can stay quiet for minutes (a server counting a large repository, 1% of
/// a big pack on a slow link), and a client that times the stream out would
/// cancel a healthy clone.
const CLONE_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(30);

enum CloneOutcome {
    Done,
    Cancelled,
    Failed(&'static str, String),
}

/// Runs `git clone --progress`, turning its progress lines into
/// `send(phase, percent)` calls, until it exits or `cancel` is set.
async fn run_clone(
    url: &str,
    dest: &Path,
    mut cancel: watch::Receiver<bool>,
    send: &impl Fn(ClonePhase, Option<u8>),
) -> CloneOutcome {
    let dest_arg = dest.to_string_lossy();
    let cwd = dest.parent().unwrap_or(dest);
    let mut command = remote_git_command(&["clone", "--progress", "--", url, &dest_arg], cwd);
    command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return CloneOutcome::Failed("IO_ERROR", error.to_string()),
    };
    let stderr = child.stderr.take().expect("stderr is piped");
    let mut parser = ProgressParser::default();
    if let Pumped::Cancelled = pump_progress(stderr, &mut parser, &mut cancel, send).await {
        kill_clone(&mut child).await;
        return CloneOutcome::Cancelled;
    }
    let status = tokio::select! {
        status = child.wait() => status,
        () = async {
            // The guard `wait_for` returns is not Send: drop it here.
            let _ = cancel.wait_for(|cancelled| *cancelled).await.is_ok();
        } => {
            kill_clone(&mut child).await;
            return CloneOutcome::Cancelled;
        }
    };
    match status {
        Ok(status) if status.success() => CloneOutcome::Done,
        Ok(_) => {
            let message = parser.message();
            CloneOutcome::Failed(classify_clone_failure(&message), message)
        }
        Err(error) => CloneOutcome::Failed("IO_ERROR", error.to_string()),
    }
}

/// How [`pump_progress`] ended.
#[derive(Debug, PartialEq, Eq)]
enum Pumped {
    /// git closed its stderr (it is exiting).
    Closed,
    Cancelled,
}

/// Feeds git's `--progress` stderr to `parser`, sending each change, and
/// re-sends the latest progress (Connecting before any) whenever
/// [`CLONE_KEEPALIVE`] passes without one, until the stream closes or
/// `cancel` is set. Generic over the stream so the keep-alive is tested
/// without a git process: on Windows a child's pipe is read on a blocking
/// thread, which stops paused test time from advancing.
async fn pump_progress(
    mut stderr: impl tokio::io::AsyncRead + Unpin,
    parser: &mut ProgressParser,
    cancel: &mut watch::Receiver<bool>,
    send: &impl Fn(ClonePhase, Option<u8>),
) -> Pumped {
    let mut buffer = [0u8; 4096];
    let mut quiet_until = tokio::time::Instant::now() + CLONE_KEEPALIVE;
    loop {
        tokio::select! {
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return Pumped::Cancelled;
                }
            }
            read = stderr.read(&mut buffer) => match read {
                Ok(0) | Err(_) => return Pumped::Closed,
                Ok(n) => {
                    for (phase, percent) in parser.feed(&buffer[..n]) {
                        send(phase, percent);
                        quiet_until = tokio::time::Instant::now() + CLONE_KEEPALIVE;
                    }
                }
            },
            () = tokio::time::sleep_until(quiet_until) => {
                let (phase, percent) = parser.last.unwrap_or((ClonePhase::Connecting, None));
                send(phase, percent);
                quiet_until = tokio::time::Instant::now() + CLONE_KEEPALIVE;
            }
        }
    }
}

/// Ends a cancelled clone. On Windows git may run behind a launcher
/// (Git for Windows' `cmd\git.exe`) and start helpers of its own, so the
/// whole process tree is stopped; killing only the child would leave
/// `git.exe` writing into a folder being removed.
async fn kill_clone(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ =
            tokio::task::spawn_blocking(move || crate::pty_manager::stop_process_tree(pid)).await;
    }
    let _ = child.kill().await;
}

/// Reads `git clone --progress` stderr: lines end in `\r` (a progress
/// update) or `\n`.
#[derive(Default)]
struct ProgressParser {
    partial: Vec<u8>,
    last: Option<(ClonePhase, Option<u8>)>,
    /// The lines that are not progress, for the error message.
    lines: Vec<String>,
}

impl ProgressParser {
    /// The progress changes in `bytes`, deduplicated.
    fn feed(&mut self, bytes: &[u8]) -> Vec<(ClonePhase, Option<u8>)> {
        let mut changes = Vec::new();
        for &byte in bytes {
            if byte != b'\r' && byte != b'\n' {
                self.partial.push(byte);
                continue;
            }
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned();
            match progress_of(&line) {
                Some(update) => {
                    if self.last != Some(update) {
                        self.last = Some(update);
                        changes.push(update);
                    }
                }
                None if !line.trim().is_empty() => {
                    self.lines.push(line.trim().to_owned());
                    if self.lines.len() > 20 {
                        self.lines.remove(0);
                    }
                }
                None => {}
            }
        }
        changes
    }

    /// git's own words, without the progress lines.
    fn message(&mut self) -> String {
        if !self.partial.is_empty() {
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned();
            if progress_of(&line).is_none() && !line.trim().is_empty() {
                self.lines.push(line.trim().to_owned());
            }
        }
        let message = self.lines.join("\n");
        if message.is_empty() {
            "git clone failed".into()
        } else {
            message
        }
    }
}

/// The phase and percentage a progress line reports, if it is one.
fn progress_of(line: &str) -> Option<(ClonePhase, Option<u8>)> {
    let line = line.trim_start_matches("remote: ").trim();
    let phase = if line.starts_with("Cloning into") {
        return Some((ClonePhase::Connecting, None));
    } else if line.starts_with("Receiving objects:") {
        ClonePhase::Receiving
    } else if line.starts_with("Resolving deltas:") {
        ClonePhase::Resolving
    } else if line.starts_with("Updating files:") || line.starts_with("Checking out files:") {
        ClonePhase::Checkout
    } else if line.starts_with("Enumerating objects:")
        || line.starts_with("Counting objects:")
        || line.starts_with("Compressing objects:")
        || line.starts_with("Total ")
    {
        // The remote preparing the pack: still connecting, as far as the
        // person is concerned.
        return Some((ClonePhase::Connecting, None));
    } else {
        return None;
    };
    let percent = line.find('%').and_then(|end| {
        let start = line[..end]
            .rfind(|c: char| !c.is_ascii_digit())
            .map_or(0, |i| i + 1);
        line[start..end].parse::<u8>().ok().filter(|p| *p <= 100)
    });
    Some((phase, percent))
}

/// The contract's error code for git's failure message (plan §9 C5).
fn classify_clone_failure(message: &str) -> &'static str {
    let text = message.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));
    if any(&["no space left on device", "disk quota exceeded"]) {
        protocol::NO_SPACE
    } else if any(&[
        "host key verification failed",
        "remote host identification has changed",
        "no matching host key",
    ]) {
        protocol::HOST_KEY
    } else if any(&[
        "authentication failed",
        "could not read username",
        "could not read password",
        "permission denied",
        "terminal prompts disabled",
        "access denied",
        "repository not found",
        "the requested url returned error: 401",
        "the requested url returned error: 403",
    ]) {
        protocol::AUTH_FAILED
    } else {
        // Unreachable hosts, refused or reset connections, timeouts, and a
        // remote that is not a repository.
        protocol::NETWORK
    }
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;

use std::collections::{BTreeSet, HashSet};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use pu_core::protocol::{ChangedFile, HostBranch, SubmoduleWork, WorktreeChanges};
use pu_core::types::{CommitCheckPhase, CommitHooks};

#[cfg(windows)]
pub(crate) use pu_core::process::HELPER_CREATION_FLAGS;

/// Longest any single git command may run. Worktree checkouts of large repos
/// are the slow case; a held index.lock or a credential prompt is the hang case.
const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// The most one `diff` reply holds of git's output, over all its worktrees.
pub const MAX_DIFF: usize = 16 * 1024 * 1024;

/// Paths in a worktree can exceed Windows' 260-character MAX_PATH, which Git
/// for Windows only crosses with `core.longpaths`.
const LONGPATHS: &[&str] = if cfg!(windows) {
    &["-c", "core.longpaths=true"]
} else {
    &[]
};

/// Run git with no stdin (it can never stop to prompt) and a timeout, killing
/// it if the timeout fires so it cannot pin a request forever.
async fn git_output(args: &[&str], cwd: &Path) -> Result<std::process::Output, std::io::Error> {
    let command = async {
        let mut git = noninteractive_git(args, cwd);
        git.stdout(std::process::Stdio::piped());
        git.stderr(std::process::Stdio::piped());
        let git = git.spawn()?;
        // The hooks it runs may use PurePoint.
        let _registered = git.id().and_then(crate::callers::started_for_the_caller);
        git.wait_with_output().await
    };
    tokio::time::timeout(GIT_TIMEOUT, command)
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("git {} timed out", args.join(" ")),
            )
        })?
}

/// A read-only git command on the calling thread, for callers already on
/// a blocking thread (the git identity read). Its trimmed stdout, or `None`
/// when git is missing, fails, or is still running at `deadline`. A git
/// that hangs (a dead network mount, a stuck lock) is killed with every
/// process it started, and its output reader ends with it: nothing outlives
/// the call.
pub(crate) fn local_git_blocking(
    args: &[&str],
    cwd: &Path,
    deadline: std::time::Instant,
) -> Option<String> {
    use std::io::Read as _;
    let mut command = noninteractive_git(args, cwd);
    let command = command
        .as_std_mut()
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    // Its own process group, so a deadline kill reaches whatever it started
    // (an alias, a hook) and the stdout pipe closes.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            out
        });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                _ => {
                    kill_tree(&mut child);
                    break None;
                }
            }
        };
        let out = reader.join().unwrap_or_default();
        status
            .filter(std::process::ExitStatus::success)
            .map(|_| String::from_utf8_lossy(&out).trim().to_owned())
    })
}

/// Stops `child` and everything it started, then reaps it.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    #[cfg(windows)]
    crate::pty_manager::stop_process_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// git that can never stop to prompt: no stdin, no askpass, no terminal
/// prompt, killed when dropped. The caller chooses how to run it.
fn noninteractive_git(args: &[&str], cwd: &Path) -> tokio::process::Command {
    let mut command = scoped_git_command(cwd);
    command
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        // An empty GIT_ASKPASS makes git skip core.askPass and SSH_ASKPASS,
        // so an inherited credential helper cannot prompt either.
        .env("GIT_ASKPASS", "");
    // Hooks git runs need the agent tool directories; git_path joins them in
    // the platform's own PATH syntax (`:` on Unix, `;` on Windows).
    command.env(
        "PATH",
        git_path(
            std::env::var("PATH").ok().as_deref(),
            pu_core::paths::home_dir()
                .ok()
                .map(|p| p.display().to_string())
                .as_deref(),
        ),
    );
    command
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

fn scoped_git_command(cwd: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::from(pu_core::process::command("git"));
    clear_hook_git_env(&mut command);
    command.args(LONGPATHS).current_dir(cwd);
    command
}

/// The daemon may run under launchd with a minimal PATH, so hooks git runs
/// (e.g. Git LFS's post-checkout calling `git-lfs`) cannot find Homebrew
/// tools. Append the same fallback dirs agents get.
#[cfg(unix)]
fn git_path(current: Option<&str>, home: Option<&str>) -> String {
    let mut dirs: Vec<String> = current
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .map(String::from)
        .collect();
    let home_dirs = home
        .filter(|h| !h.is_empty())
        .map(|h| [format!("{h}/.local/bin"), format!("{h}/.cargo/bin")])
        .into_iter()
        .flatten();
    let fallbacks = home_dirs
        .chain(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/bin"].map(String::from));
    for dir in fallbacks {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

/// Windows: the current PATH, then the Windows tool directories agents get
/// (git hooks such as Git LFS's call tools installed there).
#[cfg(windows)]
fn git_path(current: Option<&str>, home: Option<&str>) -> String {
    let current = current
        .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
        .unwrap_or_default();
    let tools = home
        .filter(|h| !h.is_empty())
        .map(|h| pu_core::env_path::windows_tool_dirs(Path::new(h), |k| std::env::var_os(k)))
        .unwrap_or_default();
    pu_core::env_path::join_unique(current.into_iter().chain(tools))
}

async fn run_git(args: &[&str], cwd: &Path) -> Result<String, std::io::Error> {
    let output = git_output(args, cwd).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(std::io::Error::other(format!(
            "git {} failed: {stderr}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Never let a remote URL a client supplied run a command (`ext::`) or
/// reach a file descriptor (`fd::`).
const REMOTE_GUARD: &[&str] = &[
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.fd.allow=never",
];

/// Run a git command that contacts a client-supplied remote: no prompts,
/// the usual timeout, and the `ext::`/`fd::` transports refused. The caller
/// reads the exit status and redacts stderr before showing it.
pub(crate) async fn remote_git_output(
    args: &[&str],
    cwd: &Path,
) -> Result<std::process::Output, std::io::Error> {
    let mut full = REMOTE_GUARD.to_vec();
    full.extend_from_slice(args);
    git_output(&full, cwd).await
}

/// A git command against a client-supplied remote, for a caller that reads
/// its output as it runs (a clone's progress): the same guards as
/// [`remote_git_output`] and no timeout; the caller kills it by dropping it.
pub(crate) fn remote_git_command(args: &[&str], cwd: &Path) -> tokio::process::Command {
    let mut full = REMOTE_GUARD.to_vec();
    full.extend_from_slice(args);
    noninteractive_git(&full, cwd)
}

/// Run a local git command, returning trimmed stdout or the stderr as the error.
pub(crate) async fn local_git(args: &[&str], cwd: &Path) -> Result<String, std::io::Error> {
    run_git(args, cwd).await
}

/// Prepare a selected folder for its first worktree without touching the index.
pub(crate) async fn initialize_project(root: &Path) -> std::io::Result<()> {
    match run_git(&["rev-parse", "--show-toplevel"], root).await {
        Ok(existing) if !pu_core::canon::same_path(&existing, root) => {
            return Err(std::io::Error::other(
                "choose the root of the existing Git repository",
            ));
        }
        Ok(_) => {}
        Err(error) if root.join(".git").symlink_metadata().is_ok() => return Err(error),
        Err(_) => {
            run_git(&["init", "--"], root).await?;
        }
    }
    if run_git(&["rev-parse", "--verify", "HEAD"], root)
        .await
        .is_ok()
    {
        return Ok(());
    }
    let branch = run_git(&["symbolic-ref", "HEAD"], root).await?;
    let tree = run_git(&["mktree"], root).await?;
    let commit = run_git(
        &[
            "-c",
            "user.name=PurePoint",
            "-c",
            "user.email=purepoint@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            &tree,
            "-m",
            "Initialize repository",
        ],
        root,
    )
    .await?;
    // Update only an unborn branch. External Git activity may have created it.
    if let Err(error) = run_git(
        &["-c", "core.hooksPath=", "update-ref", &branch, &commit, ""],
        root,
    )
    .await
        && run_git(&["rev-parse", "--verify", "HEAD"], root)
            .await
            .is_err()
    {
        return Err(error);
    }
    Ok(())
}

pub async fn create_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    branch: &str,
    base: &str,
) -> Result<(), std::io::Error> {
    let wt_str = worktree_path.to_string_lossy();
    // A managed branch never tracks its base: from a remote-tracking start
    // point (C6 fetch-first) git's default `branch.autoSetupMerge` would make
    // `origin/main` its upstream, and `git push`/`pull`/`gh pr create` would
    // then aim at the base branch.
    let add = ["worktree", "add", "--no-track", "-b", branch, &wt_str, base];
    if run_git(&add, repo_root).await.is_ok() {
        return Ok(());
    }
    // Usually a branch left over from a previous managed worktree whose
    // directory was deleted: unregister that worktree alone so the branch is
    // no longer checked out, delete the branch (ignoring errors, as it may not
    // exist), and try once more. Never a repo-wide `git worktree prune`: it
    // would also forget the user's own worktrees that are missing for now
    // (an unmounted disk) and leave their branches unprotected.
    if let Ok(admin_dirs) = admin_dirs(repo_root).await {
        unregister_stale_managed(&admin_dirs, worktree_path, Some(branch));
    }
    // A leftover branch may hold an earlier worktree's work. Delete it only
    // when git proves every commit on it is already on `base`; if that cannot
    // be shown (`base` does not resolve, say), refuse the name instead.
    let full = format!("refs/heads/{branch}");
    let exists = run_git(&["show-ref", "--verify", "--quiet", &full], repo_root)
        .await
        .is_ok();
    if exists {
        let ahead = run_git(
            &["rev-list", "--count", &format!("{base}..{full}")],
            repo_root,
        )
        .await
        .map_err(|e| e.to_string())
        .and_then(|n| n.parse::<usize>().map_err(|e| e.to_string()));
        match ahead {
            Ok(0) => {
                let _ = run_git(&["branch", "-D", branch], repo_root).await;
            }
            Ok(n) => {
                return Err(std::io::Error::other(format!(
                    "branch {branch} already exists with {n} commit(s) not on {base}; \
                     choose another name, or merge or delete that branch"
                )));
            }
            Err(why) => {
                return Err(std::io::Error::other(format!(
                    "branch {branch} already exists and cannot be compared with {base} \
                     ({why}); choose another name, or merge or delete that branch"
                )));
            }
        }
    }
    run_git(&add, repo_root).await?;
    Ok(())
}

/// Unregisters the worktree at `worktree_path` if git still registers it but
/// its directory is gone, as `git worktree prune` would for it alone.
pub(crate) async fn unregister_missing_worktree(
    repo_root: &Path,
    worktree_path: &Path,
) -> std::io::Result<()> {
    let admin_dirs = admin_dirs(repo_root).await?;
    unregister_stale_managed(&admin_dirs, worktree_path, None);
    Ok(())
}

/// Every linked worktree git registers, as `(path, branch)`; the branch is
/// `None` for a detached checkout.
pub(crate) async fn linked_worktrees(
    repo_root: &Path,
) -> std::io::Result<Vec<(PathBuf, Option<String>)>> {
    let listed = worktree_entries(repo_root).await?;
    let mut found = Vec::new();
    let mut current: Option<(PathBuf, Option<String>)> = None;
    for field in listed.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            found.extend(current.take());
            current = Some((PathBuf::from(path), None));
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/")
            && let Some((_, b)) = current.as_mut()
        {
            *b = Some(branch.to_owned());
        }
    }
    found.extend(current);
    // The first entry is the main worktree.
    Ok(found.into_iter().skip(1).collect())
}

/// Whether every commit on `branch` is also on another branch, a tag or a
/// remote-tracking ref, so deleting it loses no commit.
pub(crate) async fn branch_is_contained(repo_root: &Path, branch: &str) -> std::io::Result<bool> {
    let full = format!("refs/heads/{branch}");
    // With `--branches`, the pattern is the name without `refs/heads/`.
    let exclude = format!("--exclude={branch}");
    let unique = run_git(
        &[
            "rev-list",
            "-n",
            "1",
            &full,
            "--not",
            &exclude,
            "--branches",
            "--tags",
            "--remotes",
        ],
        repo_root,
    )
    .await?;
    Ok(unique.is_empty())
}

/// Directories whose ignored contents are rebuilt, not work: build output
/// and installed dependencies.
const BUILD_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".build",
    "DerivedData",
    "dist",
    "build",
];

/// Whether the checkout at `worktree` holds nothing a user could lose: no
/// changes, no untracked files, and no ignored files outside the usual
/// build directories ([`BUILD_DIRS`]), such as a local `.env` or notes.
pub(crate) async fn holds_no_work(worktree: &Path) -> std::io::Result<bool> {
    // Without the explicit mode, `status.showUntrackedFiles=no` hides untracked files.
    let status = run_git(
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored=matching",
        ],
        worktree,
    )
    .await?;
    Ok(status.lines().all(|line| {
        line.strip_prefix("!! ").is_some_and(|path| {
            // Git quotes unusual paths.
            is_rebuilt(path.trim_matches('"'))
        })
    }))
}

/// Whether the ignored `path` is in a folder of [`BUILD_DIRS`], or is one.
/// Git ends a folder's path with `/`: whatever follows the last `/` is a file,
/// which no name makes safe to lose.
fn is_rebuilt(path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(folders, _file)| {
        folders
            .split('/')
            .any(|folder| BUILD_DIRS.contains(&folder))
    })
}

/// The repository's `.git/worktrees` directory.
async fn admin_dirs(repo_root: &Path) -> std::io::Result<PathBuf> {
    let common = PathBuf::from(run_git(&["rev-parse", "--git-common-dir"], repo_root).await?);
    let common = if common.is_absolute() {
        common
    } else {
        repo_root.join(common)
    };
    Ok(common.join("worktrees"))
}

/// Removes the admin dir of each worktree git still registers that is a
/// missing, unlocked checkout in the same managed directory as
/// `worktree_path`, and is either at that path or has `branch` checked out.
/// What `git worktree prune` would do for those entries alone; worktrees
/// outside the managed directory are never touched.
fn unregister_stale_managed(admin_dirs: &Path, worktree_path: &Path, branch: Option<&str>) {
    let canonical = |p: &Path| pu_core::canon::canonicalize(p).ok();
    let Some(managed) = worktree_path.parent().and_then(canonical) else {
        return;
    };
    let head = branch.map(|b| format!("ref: refs/heads/{b}"));
    let Ok(entries) = std::fs::read_dir(admin_dirs) else {
        return;
    };
    for admin in entries.flatten().map(|e| e.path()) {
        let Ok(gitdir) = std::fs::read_to_string(admin.join("gitdir")) else {
            continue;
        };
        // `gitdir` names the checkout's `.git` file.
        let Some(checkout) = Path::new(gitdir.trim()).parent() else {
            continue;
        };
        let in_managed = checkout.parent().and_then(canonical).as_ref() == Some(&managed);
        if !in_managed || checkout.exists() || admin.join("locked").exists() {
            continue;
        }
        let same_path = checkout.file_name() == worktree_path.file_name();
        let holds_branch = head.as_deref().is_some_and(|head| {
            std::fs::read_to_string(admin.join("HEAD")).is_ok_and(|h| h.trim() == head)
        });
        if (same_path || holds_branch)
            && let Err(e) = std::fs::remove_dir_all(&admin)
        {
            tracing::warn!("cannot unregister stale worktree {}: {e}", admin.display());
        }
    }
}

/// Verify a linked checkout against the repository and return the commit of
/// the exact expected branch, even when a tag shares its short name.
pub(crate) async fn worktree_branch_tip(
    root: &Path,
    path: &Path,
    branch: &str,
) -> std::io::Result<String> {
    let path = linked_checkout(root, path).await?;
    let expected = format!("refs/heads/{branch}");
    if read_worktree_ref(&["symbolic-ref", "HEAD"], &path).await? != expected {
        return Err(std::io::Error::other(format!(
            "worktree no longer checks out {branch}"
        )));
    }
    read_worktree_ref(
        &["rev-parse", "--verify", &format!("{expected}^{{commit}}")],
        &path,
    )
    .await
}

async fn linked_checkout(root: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let (top, dir, common) = hook_location(path).await?;
    let (_, _, root_common) = hook_location(root).await?;
    let path = pu_core::canon::canonicalize(path)?;
    if !pu_core::canon::same_path(top, &path)
        || !pu_core::canon::same_path(&common, root_common)
        || pu_core::canon::same_path(dir, common)
    {
        return Err(std::io::Error::other(
            "worktree is not a linked checkout of the project",
        ));
    }

    Ok(path)
}

async fn read_worktree_ref(args: &[&str], path: &Path) -> std::io::Result<String> {
    let output =
        tokio::time::timeout(GIT_TIMEOUT, hook_git_command(path).args(args).output()).await??;
    if !output.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Creating a child must not delete an existing local branch. The caller has
/// already checked the parent and pinned the starting commit.
pub(crate) async fn create_child_worktree(
    root: &Path,
    path: &Path,
    branch: &str,
    commit: &str,
) -> std::io::Result<()> {
    if path_present(path).await? || registered_checkout(root, path).await? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("worktree destination already exists: {}", path.display()),
        ));
    }
    // Reserve the branch first. This fails atomically if that branch already
    // exists, so a later checkout failure cannot roll back someone else's ref.
    if let Err(error) = run_git(&["branch", "--no-track", branch, commit], root).await {
        let taken = format!("refs/heads/{branch}");
        let taken = run_git(&["show-ref", "--verify", "--quiet", &taken], root).await;
        return Err(match taken {
            Ok(_) => std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("the branch {branch} already exists; choose another name"),
            ),
            Err(_) => error,
        });
    }
    let path_arg = path.to_string_lossy();
    let result = match run_git(
        &["worktree", "add", "--no-guess-remote", &path_arg, branch],
        root,
    )
    .await
    {
        Ok(_) => match worktree_branch_tip(root, path, branch).await {
            Ok(tip) if tip == commit => Ok(()),
            Ok(_) => Err(std::io::Error::other(
                "child branch changed during checkout",
            )),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        return match rollback_child_worktree(root, path, branch, commit).await {
            Ok(()) => Err(error),
            Err(rollback) => Err(std::io::Error::other(format!(
                "{error}. Could not finish rolling back {branch} at {}: {rollback}",
                path.display()
            ))),
        };
    }
    Ok(())
}

async fn rollback_child_worktree(
    root: &Path,
    path: &Path,
    branch: &str,
    commit: &str,
) -> std::io::Result<()> {
    // Worktree add can leave a registered checkout behind after a failing
    // post-checkout hook. Verify that checkout even if the hook detached HEAD.
    if registered_checkout(root, path).await? {
        linked_checkout(root, path).await?;
        remove_worktree(root, path).await?;
    } else if path_present(path).await? {
        return Err(std::io::Error::other("unregistered checkout path remains"));
    }
    let reference = format!("refs/heads/{branch}");
    let entries = worktree_entries(root).await?;
    if entries
        .split('\0')
        .any(|field| field.strip_prefix("branch ") == Some(reference.as_str()))
    {
        return Err(std::io::Error::other("child branch is still checked out"));
    }
    // Only undo the exact branch tip this attempt created.
    run_git(
        &["update-ref", "--no-deref", "-d", &reference, commit],
        root,
    )
    .await?;
    Ok(())
}

async fn registered_checkout(root: &Path, path: &Path) -> std::io::Result<bool> {
    let path = pu_core::canon::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let entries = worktree_entries(root).await?;
    Ok(entries
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
        .any(|registered| pu_core::canon::same_path(registered, &path)))
}

async fn worktree_entries(root: &Path) -> std::io::Result<String> {
    run_git(&["worktree", "list", "--porcelain", "-z"], root).await
}

async fn path_present(path: &Path) -> std::io::Result<bool> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Install into Git's default hooks folder. Linked worktrees share it, so the
/// daemon checks managed ownership before running a check.
pub async fn install_hooks(worktree: &Path, project_root: &Path) -> std::io::Result<CommitHooks> {
    let admin = PathBuf::from(run_git(&["rev-parse", "--absolute-git-dir"], worktree).await?);
    let pu_bin = hook_cli();
    // Existing installations wrote hooks under the per-worktree admin dir.
    // Preserve custom hooks there and refresh our own.
    refresh_owned_hooks(&admin.join("hooks"), &pu_bin, project_root).await?;
    let hooks = match hooks_folder(worktree, project_root).await? {
        HooksFolder::Default(hooks) => hooks,
        HooksFolder::RelativeDefault(hooks) => {
            // Git resolves a relative path in the worktree it runs in, and a
            // linked worktree has no `.git` folder: name the same one in full.
            run_git(
                &["config", "core.hooksPath", &hooks.to_string_lossy()],
                worktree,
            )
            .await?;
            hooks
        }
        HooksFolder::Custom(hooks) => {
            // Honor user hook managers, including an intentional empty directory.
            refresh_owned_hooks(&hooks, &pu_bin, project_root).await?;
            return Ok(CommitHooks::CustomHooksPath);
        }
    };
    write_hooks(&hooks, &pu_bin, project_root).await?;
    Ok(installed_state(&hooks, project_root).await)
}

/// Take PurePoint's hooks out of the project. A person's own hooks and
/// `core.hooksPath` stay as they are.
pub(crate) async fn remove_hooks(worktree: &Path, project_root: &Path) -> std::io::Result<()> {
    let admin = PathBuf::from(run_git(&["rev-parse", "--absolute-git-dir"], worktree).await?);
    let folder = match hooks_folder(worktree, project_root).await? {
        HooksFolder::Default(hooks)
        | HooksFolder::RelativeDefault(hooks)
        | HooksFolder::Custom(hooks) => hooks,
    };
    for hooks in [admin.join("hooks"), folder] {
        for event in MANAGED_HOOKS {
            let path = hooks.join(event);
            if owned_hook_at(&path, project_root, event).await.is_some() {
                tokio::fs::remove_file(&path).await?;
            }
        }
    }
    Ok(())
}

/// The phases Git runs the project's gate for through hooks PurePoint wrote.
/// A hook in a folder of the person's own doesn't count: it may have come
/// with the repository.
pub(crate) async fn enforced_phases(project_root: &Path) -> std::io::Result<Vec<CommitCheckPhase>> {
    if !project_root.join(".git").try_exists()? {
        return Ok(Vec::new());
    }
    let hooks = match hooks_folder(project_root, project_root).await? {
        HooksFolder::Default(hooks) | HooksFolder::RelativeDefault(hooks) => hooks,
        HooksFolder::Custom(_) => return Ok(Vec::new()),
    };
    let mut phases = Vec::new();
    for (event, phase) in MANAGED_HOOKS
        .into_iter()
        .zip([CommitCheckPhase::BeforeCommit, CommitCheckPhase::BeforePush])
    {
        let path = hooks.join(event);
        if owned_hook_at(&path, project_root, event).await.is_some() && runs(&path).await? {
            phases.push(phase);
        }
    }
    Ok(phases)
}

/// Whether any of `files`, by their paths from the project, is in its
/// repository, so that a checkout can write it. Whatever the case of its name:
/// some file systems don't tell them apart. So is one in a folder that is
/// itself a link there.
pub(crate) async fn any_tracked(project_root: &Path, files: &[&str]) -> std::io::Result<bool> {
    // Outside Git, nothing is.
    if !project_root
        .ancestors()
        .any(|folder| folder.join(".git").exists())
    {
        return Ok(false);
    }
    let tracked = run_git(&["ls-files", "-z", "--", ":(icase).pu"], project_root).await?;
    let files: Vec<String> = files.iter().map(|file| file.to_uppercase()).collect();
    Ok(tracked.split('\0').any(|entry| {
        let entry = entry.to_uppercase();
        files.iter().any(|file| {
            let rest = file.strip_prefix(&entry);
            !entry.is_empty() && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }))
}

/// Git skips a hook that isn't executable.
async fn runs(hook: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    return Ok(tokio::fs::metadata(hook).await?.permissions().mode() & 0o111 != 0);
    #[cfg(not(unix))]
    {
        let _ = hook;
        Ok(true)
    }
}

/// Whether Git runs this project's commit checks.
pub(crate) async fn hooks_state(project_root: &Path) -> std::io::Result<CommitHooks> {
    Ok(match hooks_folder(project_root, project_root).await? {
        HooksFolder::Default(hooks) => installed_state(&hooks, project_root).await,
        // Until it is written in full, linked worktrees run no hooks.
        HooksFolder::RelativeDefault(_) => CommitHooks::NotInstalled,
        HooksFolder::Custom(_) => CommitHooks::CustomHooksPath,
    })
}

/// Installed when every managed hook runs this project's gate, ours or a
/// person's own that calls it.
async fn installed_state(hooks: &Path, project_root: &Path) -> CommitHooks {
    for event in MANAGED_HOOKS {
        let gate = gate_arguments(project_root, event);
        if !tokio::fs::read_to_string(hooks.join(event))
            .await
            .is_ok_and(|script| script.contains(&gate))
        {
            return CommitHooks::NotInstalled;
        }
    }
    CommitHooks::Installed
}

enum HooksFolder {
    Default(PathBuf),
    /// The default, by a relative `core.hooksPath` only the main checkout resolves.
    RelativeDefault(PathBuf),
    Custom(PathBuf),
}

/// The hooks folder in the repository of `folder` itself, whatever its
/// settings name instead: a checkout can't write there.
pub(crate) async fn own_hooks(folder: &Path) -> String {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    match run_git(&args, folder).await {
        Ok(common) => Path::new(&common).join("hooks").display().to_string(),
        Err(_) => "/dev/null".into(),
    }
}

async fn hooks_folder(worktree: &Path, project_root: &Path) -> std::io::Result<HooksFolder> {
    let common = run_git(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        worktree,
    )
    .await?;
    let default = Path::new(&common).join("hooks");
    let Ok(configured) = run_git(&["config", "--path", "core.hooksPath"], worktree).await else {
        return Ok(HooksFolder::Default(default));
    };
    let is_default = |path: &Path| pu_core::canon::same_path(real_path(path), real_path(&default));
    let configured = Path::new(&configured);
    Ok(
        if configured.is_relative() && is_default(&project_root.join(configured)) {
            HooksFolder::RelativeDefault(default)
        } else if is_default(&worktree.join(configured)) {
            HooksFolder::Default(default)
        } else {
            HooksFolder::Custom(worktree.join(configured))
        },
    )
}

/// `path` with its symlinks resolved; its last component may not exist yet.
fn real_path(path: &Path) -> PathBuf {
    use pu_core::canon::canonicalize;
    canonicalize(path)
        .or_else(|error| match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => Ok(canonicalize(parent)?.join(name)),
            _ => Err(error),
        })
        .unwrap_or_else(|_| path.to_path_buf())
}

fn hook_cli() -> String {
    let file = if cfg!(windows) { "pu.exe" } else { "pu" };
    std::env::current_exe()
        .ok()
        .into_iter()
        .map(|engine| engine.with_file_name(file))
        .chain(
            pu_core::paths::home_dir()
                .ok()
                .into_iter()
                .flat_map(|home| {
                    [
                        home.join(".pu/bin").join(file),
                        home.join(".cargo/bin").join(file),
                    ]
                }),
        )
        .find(|path| path.is_file())
        .or_else(|| which::which(file).ok())
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| "pu".into())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn gate_arguments(project_root: &Path, event: &str) -> String {
    let root = shell_quote(&project_root.to_string_lossy());
    format!(" gate {event} --project-root {root} --git-hook")
}

fn hook_script(pu_bin: &str, project_root: &Path, event: &str) -> String {
    #[cfg(windows)]
    let pu_bin = &pu_bin.replace('\\', "/");
    let pu = shell_quote(pu_bin);
    let command = format!("{pu}{}", gate_arguments(project_root, event));
    let found = if pu_bin.contains('/') {
        format!("[ -x {pu} ]")
    } else {
        format!("command -v {pu} >/dev/null 2>&1")
    };
    // An uninstall must not leave a repository unable to commit.
    let guard = format!(
        "if ! {found}; then\n  echo \"Commit checks were skipped: PurePoint isn't installed. To stop this message, delete $0\" >&2\n  exit 0\nfi\n"
    );
    if event == "pre-push" {
        // Git repeats the URL in argv[1] for a direct destination. Do not
        // forward either URL, and keep stdin connected for the ref updates.
        format!(
            "#!/bin/sh\n{guard}if [ \"$1\" != \"$2\" ]; then\n  exec {command} --remote-name=\"$1\"\nfi\nexec {command}\n"
        )
    } else {
        format!("#!/bin/sh\n{guard}exec {command}\n")
    }
}

const MANAGED_HOOKS: [&str; 2] = ["pre-commit", "pre-push"];

/// Whether PurePoint wrote `script`: byte for byte what some `pu` gets now,
/// or got from an older version, which left out the check that `pu` is there
/// and, before that, the hook flag.
fn owned_hook(script: &str, project: &Path, event: &str) -> bool {
    let Some(executable) = script
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("exec '"))
        .and_then(|rest| rest.split_once(&format!("' gate {event} ")))
        .map(|(executable, _)| executable.replace("'\\''", "'"))
    else {
        return false;
    };
    let path = Path::new(&executable);
    let is_pu = executable == "pu"
        || (path.is_absolute()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    matches!(name, "pu" | "pu.exe" | "pu-engine" | "pu-engine.exe")
                }));
    let root = shell_quote(&project.to_string_lossy());
    let quoted = shell_quote(&executable);
    let current = hook_script(&executable, project, event);
    let unguarded = current
        .split_once("\nfi\n")
        .map(|(_, rest)| format!("#!/bin/sh\n{rest}"));
    is_pu
        && (script == current
            || unguarded.is_some_and(|old| script == old)
            || script == format!("#!/bin/sh\nexec {quoted} gate {event} --project-root {root}\n"))
}

/// The hook at `path`, if it is a file PurePoint wrote.
async fn owned_hook_at(path: &Path, root: &Path, event: &str) -> Option<String> {
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let script = tokio::fs::read_to_string(path).await.ok()?;
    owned_hook(&script, root, event).then_some(script)
}

/// Bring the hooks PurePoint wrote up to date: the script, and where `pu` is.
async fn refresh_owned_hooks(hooks: &Path, pu_bin: &str, root: &Path) -> std::io::Result<()> {
    for event in MANAGED_HOOKS {
        let path = hooks.join(event);
        let current = hook_script(pu_bin, root, event);
        if let Some(old) = owned_hook_at(&path, root, event).await
            && old != current
        {
            let meta = tokio::fs::metadata(&path).await?;
            let replacement = tempfile::NamedTempFile::new_in(hooks)?;
            std::fs::write(replacement.path(), current)?;
            std::fs::set_permissions(replacement.path(), meta.permissions())?;
            if std::fs::read(&path)? == old.as_bytes() {
                replacement.persist(&path)?;
            }
        }
    }
    Ok(())
}

async fn write_hooks(hooks: &Path, pu_bin: &str, root: &Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(hooks).await?;
    refresh_owned_hooks(hooks, pu_bin, root).await?;
    for event in MANAGED_HOOKS {
        let path = hooks.join(event);
        let replacement = tempfile::NamedTempFile::new_in(hooks)?;
        std::fs::write(replacement.path(), hook_script(pu_bin, root, event))?;
        #[cfg(unix)]
        std::fs::set_permissions(replacement.path(), std::fs::Permissions::from_mode(0o755))?;
        if let Err(error) = replacement.persist_noclobber(&path)
            && error.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(error.error);
        }
    }
    Ok(())
}

/// Identify the exact Git repository and worktree without inherited Git overrides.
pub(crate) async fn hook_location(cwd: &Path) -> std::io::Result<(PathBuf, PathBuf, PathBuf)> {
    let output = hook_git_command(cwd)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), output).await??;
    if !output.status.success() {
        return Err(std::io::Error::other(
            "Git hook worktree could not be identified",
        ));
    }
    let text = std::str::from_utf8(&output.stdout).map_err(std::io::Error::other)?;
    let mut paths = text.lines().map(pu_core::canon::canonicalize);
    let invalid = || std::io::Error::other("invalid Git hook worktree identity");
    let result = (
        paths.next().ok_or_else(invalid)??,
        paths.next().ok_or_else(invalid)??,
        paths.next().ok_or_else(invalid)??,
    );
    if paths.next().is_some() {
        return Err(invalid());
    }
    Ok(result)
}

pub(crate) async fn hook_index_entries(cwd: &Path, index: &Path) -> std::io::Result<Vec<u8>> {
    let command = hook_git_command(cwd)
        .env("GIT_INDEX_FILE", index)
        .args(["ls-files", "--stage", "-v", "-z"])
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(5), command).await??;
    if !output.status.success() {
        return Err(std::io::Error::other(
            "Git could not read the captured hook index",
        ));
    }
    Ok(output.stdout)
}

fn hook_git_command(cwd: &Path) -> tokio::process::Command {
    let mut command = scoped_git_command(cwd);
    command
        .args(GUARD)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

/// The daemon may have been started by a hook in a different Git process.
pub(crate) fn clear_hook_git_env(command: &mut tokio::process::Command) {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_QUARANTINE_PATH",
        "GIT_REPLACE_REF_BASE",
        "GIT_GRAFT_FILE",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(name);
    }
}

pub async fn remove_worktree(repo_root: &Path, worktree_path: &Path) -> Result<(), std::io::Error> {
    let wt_str = worktree_path.to_string_lossy();
    run_git(&["worktree", "remove", "--force", &wt_str], repo_root).await?;
    Ok(())
}

/// Resolve a symbolic ref (like "HEAD") to a branch name (like "main").
/// Falls back to a commit SHA if HEAD is detached.
pub async fn resolve_base_ref(repo_root: &Path, refspec: &str) -> Result<String, std::io::Error> {
    if refspec == "HEAD" {
        // Try to get the branch name HEAD points to
        if let Ok(branch) = run_git(&["symbolic-ref", "--short", "HEAD"], repo_root).await
            && !branch.is_empty()
        {
            return Ok(branch);
        }
        // Detached HEAD — fall back to SHA
        run_git(&["rev-parse", "HEAD"], repo_root).await
    } else {
        Ok(refspec.to_string())
    }
}

pub async fn delete_local_branch(repo_root: &Path, branch: &str) -> Result<(), std::io::Error> {
    run_git(&["branch", "-D", branch], repo_root).await?;
    Ok(())
}

/// Result of running `git diff` against a worktree.
#[derive(Debug)]
pub struct DiffOutput {
    pub diff: String,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

/// Diff requests reach worktree paths from the project manifest, which a client
/// can write: never use a bare repository planted there, or its fsmonitor.
const GUARD: &[&str] = &[
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.fsmonitor=",
];

/// Compute the diff for a worktree against its base branch.
///
/// When `base` is provided, computes the merge-base between HEAD and `base` so
/// the diff shows only the worktree's own changes (not upstream commits that
/// landed on base after the worktree was created). When `base` is `None`, diffs
/// uncommitted changes against HEAD. Untracked files are not included.
///
/// When `stat` is true, returns `--stat` summary instead of full diff.
pub async fn diff_worktree(
    worktree_path: &Path,
    base: Option<&str>,
    stat: bool,
    most: usize,
) -> Result<DiffOutput, std::io::Error> {
    // Resolve the comparison target: use merge-base when a base branch is given
    // so we only see the worktree's own changes, not upstream commits.
    let merge_base: Option<String> = match base {
        Some(b) => {
            let mb =
                run_git_allow_empty(&[GUARD, &["merge-base", "HEAD", b]].concat(), worktree_path)
                    .await?;
            let mb = mb.trim().to_string();
            if mb.is_empty() { None } else { Some(mb) }
        }
        None => None,
    };

    let target = merge_base.as_deref().unwrap_or("HEAD");

    // Get the stat summary (always needed for counts)
    let stat_output = run_git_up_to(
        &[GUARD, &["diff", "--stat", target]].concat(),
        worktree_path,
        most,
    )
    .await?;
    let (files_changed, insertions, deletions) = parse_diff_stat(&stat_output);

    let diff = if stat {
        stat_output
    } else {
        run_git_up_to(&[GUARD, &["diff", target]].concat(), worktree_path, most).await?
    };

    Ok(DiffOutput {
        diff,
        files_changed,
        insertions,
        deletions,
    })
}

/// What the worktree at `worktree_path` holds that `base` does not, and with
/// `file` the patch of that one. The caller names the worktree. `project` is
/// the folder whose ignored files it was given copies of.
///
/// The person's own Git filters run, as in any `git status` of theirs: without
/// them every file of Git LFS would count as changed.
pub async fn worktree_changes(
    worktree_path: &Path,
    project: &Path,
    branch: &str,
    base: Option<&str>,
    file: Option<&str>,
) -> Result<WorktreeChanges, std::io::Error> {
    // No diff programs of the repository's settings, and names as they are.
    const PLAIN: &[&str] = &[
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--ignore-submodules=none",
    ];
    let commit = async |name: &str| {
        let name = format!("{name}^{{commit}}");
        git_succeeds(&["rev-parse", "--verify", "--quiet", &name], worktree_path).await
    };
    let born = commit("HEAD").await?;
    let head = if born.is_some() { "HEAD" } else { EMPTY_TREE };
    let base = base.filter(|base| born.is_some() && !base.is_empty() && !base.starts_with('-'));
    let shared = match base {
        Some(base) => git_succeeds(&["merge-base", "HEAD", base], worktree_path).await?,
        None => None,
    };
    let from = shared.as_deref().map_or(head, str::trim);

    let numstat_args = [GUARD, &["diff", "--numstat", "-z"], PLAIN, &[from]].concat();
    let all = run_git_up_to(&numstat_args, worktree_path, MAX_DIFF).await?;
    let unsaved = Unsaved::of(worktree_path).await?;
    let mut files: Vec<ChangedFile> = numstat(&all)
        .map(|(path, added, removed)| ChangedFile {
            path: path.into(),
            added,
            removed,
            uncommitted: unsaved.changed.contains(path),
            untracked: false,
        })
        .collect();
    // The same as the base, and not committed: undone since the last commit,
    // or staged and undone after that.
    let listed: HashSet<&str> = numstat(&all).map(|(path, ..)| path).collect();
    files.extend(
        unsaved
            .changed
            .iter()
            .filter(|path| !listed.contains(&***path))
            .map(|path| ChangedFile {
                path: path.clone(),
                added: Some(0),
                removed: Some(0),
                uncommitted: true,
                untracked: false,
            }),
    );
    let (folder, project) = (worktree_path.to_path_buf(), project.to_path_buf());
    let Unsaved {
        untracked, ignored, ..
    } = unsaved.clone();
    let looked = tokio::task::spawn_blocking(move || {
        let mut left = MAX_COUNTED;
        let new: Vec<_> = untracked
            .into_iter()
            .map(|path| {
                let lines = lines_of(&folder.join(&path), &mut left);
                ChangedFile {
                    path,
                    added: lines,
                    removed: lines.map(|_| 0),
                    uncommitted: true,
                    untracked: true,
                }
            })
            .collect();
        let copied = |path: &String| is_copy(&folder.join(path), &project.join(path));
        let ignored: Vec<_> = ignored.into_iter().filter(|path| !copied(path)).collect();
        (new, ignored)
    });
    let (new, ignored) = looked.await.map_err(std::io::Error::other)?;
    files.extend(new);
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let patch = match file {
        None => None,
        Some(file) => {
            let found = files.iter().find(|changed| changed.path == file);
            let Some(changed) = found else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{file} is not one of the changed files"),
                ));
            };
            let diff = ["--literal-pathspecs", "diff"];
            let whole = ["--no-index", "--", "/dev/null", file];
            let since = [from, "--", file];
            let which: &[&str] = if changed.untracked { &whole } else { &since };
            let args = [GUARD, &diff, PLAIN, which].concat();
            // `--no-index` says with 1 that there is a difference.
            let differs = changed.untracked.then_some(1);
            Some(run_git_ending(&args, worktree_path, MAX_DIFF, differs).await?)
        }
    };

    let own = format!("refs/heads/{branch}");
    let except = format!("--exclude={branch}");
    let tip = commit(&own).await?;
    let mut only = vec!["rev-list", "--count"];
    if born.is_some() {
        only.push("HEAD");
    }
    if tip.is_some() {
        only.push(&own);
    }
    let commits_only_here = if only.len() > 2 {
        only.extend(["--not", &except, "--branches", "--remotes"]);
        count(&only, worktree_path).await?
    } else {
        0
    };
    let mut submodules = Vec::new();
    let mut within = Vec::new();
    for path in submodules_of(worktree_path).await? {
        let folder = worktree_path.join(&path);
        let unsaved = Unsaved::of(&folder).await?;
        let head = git_succeeds(&["rev-parse", "HEAD"], &folder).await?;
        // Its repository is the worktree's own, and goes with it.
        let commits = [
            "rev-list",
            "--count",
            "HEAD",
            "--branches",
            "--not",
            "--remotes",
        ];
        let work = SubmoduleWork {
            path,
            commits_only_here: match head {
                Some(_) => count(&commits, &folder).await?,
                None => 0,
            },
            uncommitted_files: unsaved.len(),
        };
        within.push((folder, unsaved, head));
        if work.commits_only_here > 0 || work.uncommitted_files > 0 {
            submodules.push(work);
        }
    }

    within.push((worktree_path.to_path_buf(), unsaved, born));
    let seen = format!("{tip:?} {commits_only_here} {submodules:?}");
    let state = tokio::task::spawn_blocking(move || {
        let mut text = seen;
        for (folder, unsaved, head) in &within {
            text.push_str(&format!("\0{head:?}\0{}", unsaved.raw));
            unsaved.stamp(folder, &mut text);
        }
        crate::roles::digest(&text)
    });
    Ok(WorktreeChanges {
        worktree_id: String::new(),
        branch: branch.into(),
        base_branch: base
            .filter(|_| shared.is_some())
            .map(|base| base.trim_start_matches("refs/heads/").into()),
        files,
        ignored,
        submodules,
        commits_only_here,
        state: state.await.map_err(std::io::Error::other)?,
        patch,
    })
}

async fn count(args: &[&str], cwd: &Path) -> std::io::Result<u32> {
    let count = run_git(&[GUARD, args].concat(), cwd).await?;
    count.trim().parse().map_err(std::io::Error::other)
}

/// What a checkout holds that is in no commit.
#[derive(Debug, Clone, Default)]
struct Unsaved {
    /// Git's own words, with the contents of what is staged.
    raw: String,
    changed: BTreeSet<String>,
    untracked: Vec<String>,
    /// Outside [`BUILD_DIRS`]. A folder that is ignored whole ends with `/`.
    ignored: Vec<String>,
}

impl Unsaved {
    async fn of(checkout: &Path) -> std::io::Result<Self> {
        let status = [
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            // Whatever the repository's settings hide.
            "--untracked-files=all",
            "--ignored=matching",
            "--ignore-submodules=none",
        ];
        let raw = run_git_up_to(&[GUARD, &status].concat(), checkout, MAX_DIFF).await?;
        let mut unsaved = Self::default();
        for record in raw.split('\0').filter(|record| !record.is_empty()) {
            // `<kind> <fields> <path>`, where only the path may hold spaces.
            let fields = match record.as_bytes()[0] {
                b'1' => 9,
                b'u' => 11,
                b'?' | b'!' => 2,
                _ => return Err(std::io::Error::other("can't read git's status")),
            };
            let path = record.splitn(fields, ' ').nth(fields - 1);
            let path = path.ok_or_else(|| std::io::Error::other("can't read git's status"))?;
            match record.as_bytes()[0] {
                b'?' => unsaved.untracked.push(path.into()),
                b'!' if is_rebuilt(path) => {}
                b'!' => unsaved.ignored.push(path.into()),
                _ => {
                    unsaved.changed.insert(path.into());
                }
            }
        }
        unsaved.raw = raw;
        Ok(unsaved)
    }

    fn len(&self) -> usize {
        self.changed.len() + self.untracked.len() + self.ignored.len()
    }

    /// Add when each file was last written, and its size.
    fn stamp(&self, folder: &Path, text: &mut String) {
        /// How many files of ignored folders are looked at.
        const MOST: usize = 20_000;
        let mut waiting: Vec<_> = [&self.untracked, &self.ignored]
            .into_iter()
            .flatten()
            .chain(&self.changed)
            .map(|path| folder.join(path))
            .collect();
        let mut within = 0;
        while let Some(path) = waiting.pop() {
            let Ok(found) = path.symlink_metadata() else {
                continue;
            };
            let written = found.modified().ok();
            text.push_str(&format!("\0{path:?} {} {written:?}", found.len()));
            if found.is_dir() && within < MOST {
                let entries = std::fs::read_dir(&path).into_iter().flatten().flatten();
                let mut entries: Vec<_> = entries.map(|entry| entry.path()).collect();
                entries.sort();
                within += entries.len();
                waiting.extend(entries);
            }
        }
    }
}

/// The submodules that are checked out in `checkout`.
async fn submodules_of(checkout: &Path) -> std::io::Result<Vec<String>> {
    if !checkout.join(".gitmodules").exists() {
        return Ok(Vec::new());
    }
    let index =
        run_git_allow_empty(&[GUARD, &["ls-files", "--stage", "-z"]].concat(), checkout).await?;
    let paths = index.split('\0').filter_map(|entry| {
        let (about, path) = entry.split_once('\t')?;
        (about.starts_with("160000 ") && checkout.join(path).join(".git").exists())
            .then(|| path.to_owned())
    });
    Ok(paths.collect())
}

/// Whether `here` is a small file that `there` is the same as.
fn is_copy(here: &Path, there: &Path) -> bool {
    const MOST: u64 = 1024 * 1024;
    let size = |path: &Path| {
        let found = path.symlink_metadata().ok()?;
        (found.is_file() && found.len() <= MOST).then_some(found.len())
    };
    size(here).is_some()
        && size(here) == size(there)
        && matches!((std::fs::read(here), std::fs::read(there)), (Ok(a), Ok(b)) if a == b)
}

/// The most read to count the lines of files git doesn't know, in bytes.
const MAX_COUNTED: u64 = 16 * 1024 * 1024;

/// The lines of the text file at `path`, while `left` allows reading it. Not
/// where a link leads: that may be outside the worktree.
fn lines_of(path: &Path, left: &mut u64) -> Option<u64> {
    use std::io::Read as _;

    let size = path
        .symlink_metadata()
        .ok()
        .filter(|it| it.is_file())?
        .len();
    *left = left.checked_sub(size)?;
    let mut text = Vec::new();
    // It may have grown.
    let mut file = std::fs::File::open(path).ok()?.take(size);
    file.read_to_end(&mut text).ok()?;
    if text.contains(&0) {
        return None;
    }
    let ends = text.iter().filter(|byte| **byte == b'\n').count();
    Some((ends + usize::from(text.last().is_some_and(|last| *last != b'\n'))) as u64)
}

/// `git diff --numstat -z`, without renames: each path with the lines added
/// and removed, which a binary file has none of.
fn numstat(text: &str) -> impl Iterator<Item = (&str, Option<u64>, Option<u64>)> {
    text.split('\0').filter_map(|record| {
        let mut fields = record.splitn(3, '\t');
        let (added, removed, path) = (fields.next()?, fields.next()?, fields.next()?);
        Some((path, added.parse().ok(), removed.parse().ok()))
    })
}

/// The empty tree: what a branch with no commits yet is compared against.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// What a review of `worktree_path` can target: its uncommitted changes, its
/// recorded `base` branch (when it still exists), the other local branches,
/// and this branch's own commits since `base` (the latest ones without it).
pub async fn review_sources(
    worktree_path: &Path,
    base: Option<&str>,
) -> Result<pu_core::protocol::ReviewSources, std::io::Error> {
    use pu_core::protocol::{
        REVIEW_BRANCHES, REVIEW_COMMITS, ReviewCommit, ReviewSources, UncommittedChanges,
    };
    let born = git_succeeds(
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        worktree_path,
    )
    .await?
    .is_some();
    // `HEAD` (a worktree made from wherever the checkout was) names no branch.
    let base = match base.filter(|b| !b.is_empty() && !b.starts_with('-') && *b != "HEAD") {
        Some(branch) => {
            let spec = format!("{branch}^{{commit}}");
            git_succeeds(&["rev-parse", "--verify", "--quiet", &spec], worktree_path)
                .await?
                .map(|_| branch)
        }
        None => None,
    };

    // Tracked changes against HEAD (staged and unstaged), then untracked files.
    let against = if born { "HEAD" } else { EMPTY_TREE };
    let numstat = run_git_allow_empty(
        &[GUARD, &["diff", "--numstat", "-z", against]].concat(),
        worktree_path,
    )
    .await?;
    let mut uncommitted = UncommittedChanges::default();
    for record in numstat.split('\0').filter(|r| !r.is_empty()) {
        let mut fields = record.split('\t');
        let (Some(added), Some(removed)) = (fields.next(), fields.next()) else {
            continue;
        };
        uncommitted.files += 1;
        uncommitted.added += added.parse::<u64>().unwrap_or(0);
        uncommitted.removed += removed.parse::<u64>().unwrap_or(0);
    }
    let untracked = run_git_allow_empty(
        &[GUARD, &["ls-files", "-z", "--others", "--exclude-standard"]].concat(),
        worktree_path,
    )
    .await?;
    uncommitted.files += untracked.split('\0').filter(|p| !p.is_empty()).count() as u64;

    let current = git_succeeds(&["symbolic-ref", "--short", "-q", "HEAD"], worktree_path)
        .await?
        .map(|name| name.trim().to_owned())
        .unwrap_or_default();
    // Local branches, then the remotes' (a remote's `HEAD` alias left out),
    // each most recently committed first.
    let mut branches: Vec<String> = Vec::new();
    for (refs, prefix) in [
        ("refs/heads", "refs/heads/"),
        ("refs/remotes", "refs/remotes/"),
    ] {
        let listed = run_git_allow_empty(
            &[
                GUARD,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(refname)",
                    refs,
                ],
            ]
            .concat(),
            worktree_path,
        )
        .await?;
        branches.extend(
            listed
                .lines()
                .filter_map(|name| name.trim().strip_prefix(prefix))
                .filter(|name| !name.is_empty() && *name != current && !name.ends_with("/HEAD"))
                .map(str::to_owned),
        );
    }
    branches.truncate(REVIEW_BRANCHES);

    let mut commits = Vec::new();
    if born {
        let range = base.map_or_else(|| "HEAD".to_owned(), |b| format!("{b}..HEAD"));
        let limit = format!("--max-count={REVIEW_COMMITS}");
        let log = run_git_allow_empty(
            &[
                GUARD,
                &[
                    "log",
                    &limit,
                    "--format=%H%x1f%s%x1f%an%x1f%ct%x1e",
                    &range,
                    "--",
                ],
            ]
            .concat(),
            worktree_path,
        )
        .await?;
        for record in log.split('\x1e').map(str::trim).filter(|r| !r.is_empty()) {
            let fields: Vec<&str> = record.split('\x1f').collect();
            if let [sha, title, author, at] = fields[..] {
                commits.push(ReviewCommit {
                    sha: sha.to_owned(),
                    title: title.to_owned(),
                    author: author.to_owned(),
                    at_ms: at.parse::<i64>().unwrap_or(0).saturating_mul(1000),
                });
            }
        }
    }

    Ok(ReviewSources {
        uncommitted,
        base_branch: base.map(str::to_owned),
        branches,
        commits,
    })
}

/// Git's output when it succeeds, `None` when it exits with an error (a
/// missing ref, a detached HEAD).
async fn git_succeeds(args: &[&str], cwd: &Path) -> Result<Option<String>, std::io::Error> {
    let output = git_output(&[GUARD, args].concat(), cwd).await?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// Like run_git but treats empty output as success (no changes = no error).
async fn run_git_allow_empty(args: &[&str], cwd: &Path) -> Result<String, std::io::Error> {
    let output = git_output(args, cwd).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(std::io::Error::other(format!(
            "git {} failed: {stderr}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Like [`run_git_allow_empty`], but git is stopped, and it is an error, once
/// it wrote more than `most` bytes.
async fn run_git_up_to(args: &[&str], cwd: &Path, most: usize) -> Result<String, std::io::Error> {
    run_git_ending(args, cwd, most, None).await
}

/// [`run_git_up_to`], where ending with `or` is no failure either.
async fn run_git_ending(
    args: &[&str],
    cwd: &Path,
    most: usize,
    or: Option<i32>,
) -> Result<String, std::io::Error> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt as _;
    let mut child = noninteractive_git(args, cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let read = async {
        let out = async {
            let mut out = Vec::new();
            stdout.take(most as u64 + 1).read_to_end(&mut out).await?;
            if out.len() > most {
                return Err(std::io::Error::other(format!(
                    "the diff is over {} MiB; ask for its summary (--stat), or for one worktree",
                    MAX_DIFF / (1024 * 1024)
                )));
            }
            Ok(out)
        };
        let err = async {
            let mut err = Vec::new();
            stderr.read_to_end(&mut err).await?;
            Ok::<_, std::io::Error>(err)
        };
        let (out, err) = tokio::try_join!(out, err)?;
        Ok::<_, std::io::Error>((child.wait().await?, out, err))
    };
    let (status, out, err) = tokio::time::timeout(GIT_TIMEOUT, read)
        .await
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("git {} timed out", args.join(" ")),
            )
        })??;
    if !status.success() && (or.is_none() || status.code() != or) {
        return Err(std::io::Error::other(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&err)
        )));
    }
    Ok(String::from_utf8(out)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Parse the summary line of `git diff --stat` to extract counts.
/// Example: " 3 files changed, 10 insertions(+), 2 deletions(-)"
fn parse_diff_stat(stat: &str) -> (usize, usize, usize) {
    let Some(summary) = stat.lines().last() else {
        return (0, 0, 0);
    };
    let mut files = 0;
    let mut ins = 0;
    let mut del = 0;
    for part in summary.split(',') {
        let part = part.trim();
        if part.contains("file") {
            files = part
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if part.contains("insertion") {
            ins = part
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if part.contains("deletion") {
            del = part
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        }
    }
    (files, ins, del)
}

/// Delete `branch` on the git host. With `tip`, only while it is at that
/// commit: the host itself refuses otherwise.
pub async fn delete_remote_branch(
    repo_root: &Path,
    branch: &str,
    tip: Option<&str>,
) -> Result<(), std::io::Error> {
    let lease = tip.map(|tip| format!("--force-with-lease=refs/heads/{branch}:{tip}"));
    let mut args = vec!["push"];
    args.extend(lease.as_deref());
    args.extend(["origin", "--delete", branch]);
    run_git(&args, repo_root).await?;
    Ok(())
}

/// `branch` on the git host as it is now, not as it was last fetched.
pub async fn host_branch(repo_root: &Path, branch: &str) -> Result<HostBranch, std::io::Error> {
    let origin = git_succeeds(&["remote", "get-url", "origin"], repo_root).await?;
    if origin.is_none() {
        return Ok(HostBranch::default());
    }
    let name = format!("refs/heads/{branch}");
    let listed = run_git(&["ls-remote", "origin", &name], repo_root).await?;
    // It lists every ref that ends like this one.
    let mut refs = listed.lines().filter_map(|line| line.split_once('\t'));
    let Some((tip, _)) = refs.find(|(_, listed)| *listed == name) else {
        return Ok(HostBranch::default());
    };
    let commit = format!("{tip}^{{commit}}");
    let known = ["rev-parse", "--verify", "--quiet", &commit];
    let commits_only_there = match git_succeeds(&known, repo_root).await? {
        None => None,
        Some(_) => {
            let here = format!("--exclude={branch}");
            let there = format!("--exclude=origin/{branch}");
            let only = [
                "rev-list",
                "--count",
                tip,
                "--not",
                &here,
                "--branches",
                &there,
                "--remotes",
            ];
            Some(count(&only, repo_root).await?)
        }
    };
    Ok(HostBranch {
        tip: Some(tip.into()),
        commits_only_there,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[cfg(windows)]
    #[test]
    fn given_windows_path_with_spaces_should_append_tool_dirs_once() {
        let path = git_path(
            Some(r"C:\Program Files\Git\cmd;C:\Users\me\.cargo\bin;C:\WINDOWS\system32"),
            Some(r"C:\Users\me"),
        );
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(dirs[0], Path::new(r"C:\Program Files\Git\cmd"));
        assert_eq!(dirs[1], Path::new(r"C:\Users\me\.cargo\bin"));
        assert_eq!(dirs[3], Path::new(r"C:\Users\me\.pu\bin"));
        assert!(dirs.contains(&Path::new(r"C:\Users\me\.local\bin").to_path_buf()));
        assert_eq!(
            dirs.iter().filter(|d| d.ends_with(r".cargo\bin")).count(),
            1,
            "{path}"
        );
        assert!(!git_path(None, None).contains(":/"));
    }

    #[cfg(unix)]
    #[test]
    fn given_launchd_path_should_append_homebrew_and_user_bins() {
        let path = git_path(Some("/usr/bin:/bin:/usr/sbin:/sbin"), Some("/Users/me"));
        assert_eq!(
            path,
            "/usr/bin:/bin:/usr/sbin:/sbin:/Users/me/.local/bin:/Users/me/.cargo/bin:/usr/local/bin:/opt/homebrew/bin"
        );
    }

    #[cfg(unix)]
    #[test]
    fn given_path_with_homebrew_should_keep_order_without_duplicates() {
        let path = git_path(Some("/opt/homebrew/bin:/usr/bin:/bin"), None);
        assert_eq!(path, "/opt/homebrew/bin:/usr/bin:/bin:/usr/local/bin");
    }

    #[cfg(unix)]
    #[test]
    fn given_no_path_should_use_fallbacks() {
        assert_eq!(
            git_path(None, None),
            "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin"
        );
    }

    fn init_git_repo(dir: &std::path::Path) {
        pu_core::git_env::git()
            .args(["init"])
            .current_dir(dir)
            .output()
            .unwrap();
        let output = pu_core::git_env::git()
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@test.com",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git init commit failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_git_repo_should_create_worktree() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-test");
        let result = create_worktree(tmp.path(), &wt_path, "pu/test-branch", "HEAD").await;
        assert!(result.is_ok(), "create_worktree failed: {result:?}");
        assert!(wt_path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_failing_post_checkout_hook_should_roll_back_a_detached_child() {
        let fixture = TempDir::new().unwrap();
        let root = fixture.path().join("project");
        let hooks = fixture.path().join("hooks");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&hooks).unwrap();
        init_git_repo(&root);
        run_git(
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
            &root,
        )
        .await
        .unwrap();
        let hook = hooks.join("post-checkout");
        std::fs::write(
            &hook,
            "#!/bin/sh\ngit -c core.hooksPath=/dev/null checkout --detach --quiet HEAD || exit 39\nprintf 'detached then failed\\n' >&2\nexit 37\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let prior = worktree_entries(&root).await.unwrap();
        let commit = run_git(&["rev-parse", "HEAD"], &root).await.unwrap();
        let path = root.join("failed-child");

        let error = create_child_worktree(&root, &path, "pu/will-fail", &commit)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("detached then failed"),
            "{error}"
        );
        assert!(
            !error.to_string().contains("Could not finish rolling back"),
            "{error}"
        );
        assert!(!path.exists());
        assert_eq!(worktree_entries(&root).await.unwrap(), prior);
        assert_eq!(
            run_git(&["branch", "--list", "pu/will-fail"], &root)
                .await
                .unwrap(),
            ""
        );
        assert_eq!(run_git(&["status", "--short"], &root).await.unwrap(), "");
    }

    #[tokio::test]
    async fn given_inherited_git_overrides_should_create_and_remove_child_in_the_requested_repository()
     {
        const FIXTURE: &str = "PU_TEST_NESTED_GIT_SCOPE";
        if let Some(fixture) = std::env::var_os(FIXTURE) {
            let fixture = PathBuf::from(fixture);
            let root = fixture.join("project");
            let other = fixture.join("other");
            let path = root.join("child");
            let branch = "pu/scope-child";
            let commit = run_git(&["rev-parse", "HEAD"], &root).await.unwrap();

            create_child_worktree(&root, &path, branch, &commit)
                .await
                .unwrap();
            let registered = run_git(&["worktree", "list", "--porcelain"], &other)
                .await
                .unwrap();
            assert!(
                !registered.contains("refs/heads/pu/scope-child"),
                "{registered}"
            );
            let verified = worktree_branch_tip(&root, &path, branch).await.unwrap();
            assert_eq!(verified, commit);

            remove_worktree(&root, &path).await.unwrap();
            delete_local_branch(&root, branch).await.unwrap();
            assert!(!path.exists());
            return;
        }

        let fixture = TempDir::new().unwrap();
        let root = fixture.path().join("project");
        let other = fixture.path().join("other");
        std::fs::create_dir(&root).unwrap();
        init_git_repo(&root);
        run_git(
            &[
                "clone",
                "--quiet",
                root.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
            fixture.path(),
        )
        .await
        .unwrap();
        // Give the subprocess genuine foreign repository overrides without
        // changing the environment shared by the other test threads.
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git::tests::given_inherited_git_overrides_should_create_and_remove_child_in_the_requested_repository",
                "--nocapture",
            ])
            .env(FIXTURE, fixture.path())
            .env("GIT_DIR", other.join(".git"))
            .env("GIT_WORK_TREE", &other)
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "current_thread")]
    async fn given_worktree_path_over_max_path_should_create_use_and_remove_it() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        // Git keeps $GIT_DIR under MAX_PATH, so the long part is the checked-out
        // files, as in a deep repository under a deep worktree path.
        let nested = ["d".repeat(50), "e".repeat(50), "f".repeat(50)].join("/");
        let file = tmp
            .path()
            .join(&nested)
            .join(format!("{}.txt", "f".repeat(60)));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "long\n").unwrap();
        run_git(&["add", "."], tmp.path()).await.unwrap();
        run_git(
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@t",
                "commit",
                "-m",
                "long",
            ],
            tmp.path(),
        )
        .await
        .unwrap();

        crate::test_helpers::isolate_user_dirs();
        let wt_path =
            pu_core::worktree_layout::new_worktree_path(tmp.path(), &"w".repeat(40)).unwrap();
        let checked_out = wt_path.join(&nested).join(file.file_name().unwrap());
        assert!(
            checked_out.as_os_str().len() > 260,
            "{}",
            checked_out.display()
        );
        create_worktree(tmp.path(), &wt_path, "pu/long-path", "HEAD")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&checked_out).unwrap().trim_end(),
            "long"
        );
        let status = run_git(&["status", "--porcelain"], &wt_path).await.unwrap();
        assert!(status.is_empty(), "{status}");

        remove_worktree(tmp.path(), &wt_path).await.unwrap();
        assert!(!wt_path.exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_existing_worktree_should_remove_it() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-remove");
        create_worktree(tmp.path(), &wt_path, "pu/remove-branch", "HEAD")
            .await
            .unwrap();
        assert!(wt_path.exists());

        let result = remove_worktree(tmp.path(), &wt_path).await;
        assert!(result.is_ok(), "remove_worktree failed: {result:?}");
        assert!(!wt_path.exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_git_set_to_hide_untracked_files_should_still_count_them_as_work() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        std::fs::write(tmp.path().join(".git/info/exclude"), "/data/\n/target/\n").unwrap();
        run_git(&["config", "status.showUntrackedFiles", "no"], tmp.path())
            .await
            .unwrap();
        let wt_path = tmp.path().join("wt-untracked");
        create_worktree(tmp.path(), &wt_path, "pu/untracked-branch", "HEAD")
            .await
            .unwrap();
        std::fs::create_dir_all(wt_path.join("target/debug")).unwrap();
        std::fs::write(wt_path.join("target/debug/out"), "x").unwrap();
        assert!(holds_no_work(&wt_path).await.unwrap());

        std::fs::write(wt_path.join("notes.txt"), "keep me").unwrap();
        assert!(!holds_no_work(&wt_path).await.unwrap());
        std::fs::remove_file(wt_path.join("notes.txt")).unwrap();

        // An ignored folder is judged by its own name, not by a `build` in it.
        std::fs::create_dir_all(wt_path.join("data/build")).unwrap();
        std::fs::write(wt_path.join("data/build/results"), "keep me").unwrap();
        assert!(!holds_no_work(&wt_path).await.unwrap());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_an_ignored_file_named_like_a_build_folder_should_count_it_as_work() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        std::fs::write(tmp.path().join(".git/info/exclude"), "build\n*.log\n").unwrap();
        let wt_path = tmp.path().join("wt-build-file");
        create_worktree(tmp.path(), &wt_path, "pu/build-file-branch", "HEAD")
            .await
            .unwrap();

        // Git quotes the second and third: a space, and characters outside ASCII.
        for parent in ["", "my scripts", "caf\u{e9}"] {
            let parent = wt_path.join(parent);
            std::fs::create_dir_all(&parent).unwrap();
            let build = parent.join("build");

            std::fs::write(&build, "keep me").unwrap();
            assert!(!holds_no_work(&wt_path).await.unwrap(), "file {build:?}");
            std::fs::remove_file(&build).unwrap();

            std::fs::create_dir(&build).unwrap();
            std::fs::write(build.join("out"), "x").unwrap();
            assert!(holds_no_work(&wt_path).await.unwrap(), "folder {build:?}");
        }

        // A file ignored by its own name is still build output inside a build folder.
        std::fs::create_dir(wt_path.join("dist")).unwrap();
        std::fs::write(wt_path.join("dist/my out.log"), "x").unwrap();
        assert!(holds_no_work(&wt_path).await.unwrap());
        std::fs::write(wt_path.join("my out.log"), "keep me").unwrap();
        assert!(!holds_no_work(&wt_path).await.unwrap());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_worktree_with_build_cache_should_remove_cache_with_worktree() {
        // given — worktree agents build into <worktree>/target (untracked)
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let wt_path = tmp.path().join("wt-cache");
        create_worktree(tmp.path(), &wt_path, "pu/cache-branch", "HEAD")
            .await
            .unwrap();
        let target = crate::build_cache::worktree_target_dir(&wt_path);
        std::fs::create_dir_all(target.join("debug/deps")).unwrap();
        std::fs::write(target.join("debug/deps/libfoo.rlib"), b"x").unwrap();

        // when
        remove_worktree(tmp.path(), &wt_path).await.unwrap();

        // then
        assert!(!target.exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_non_git_dir_should_fail() {
        let tmp = TempDir::new().unwrap();
        let wt_path = tmp.path().join("wt-fail");
        let result = create_worktree(tmp.path(), &wt_path, "pu/fail", "HEAD").await;
        assert!(result.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_branch_should_delete_locally() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        // Create a branch via worktree, then remove worktree to leave the branch
        let wt_path = tmp.path().join("wt-del");
        create_worktree(tmp.path(), &wt_path, "pu/del-branch", "HEAD")
            .await
            .unwrap();
        remove_worktree(tmp.path(), &wt_path).await.unwrap();

        let result = delete_local_branch(tmp.path(), "pu/del-branch").await;
        assert!(result.is_ok(), "delete_local_branch failed: {result:?}");

        // Verify branch is gone
        let output = pu_core::git_env::git()
            .args(["branch", "--list", "pu/del-branch"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&output.stdout);
        assert!(branches.trim().is_empty(), "branch should be deleted");
    }

    #[test]
    fn given_stat_summary_should_parse_counts() {
        let stat = " src/main.rs | 10 ++++------\n src/lib.rs  |  5 ++---\n 2 files changed, 6 insertions(+), 9 deletions(-)\n";
        let (files, ins, del) = super::parse_diff_stat(stat);
        assert_eq!(files, 2);
        assert_eq!(ins, 6);
        assert_eq!(del, 9);
    }

    #[test]
    fn given_empty_stat_should_return_zeros() {
        let (files, ins, del) = super::parse_diff_stat("");
        assert_eq!(files, 0);
        assert_eq!(ins, 0);
        assert_eq!(del, 0);
    }

    #[test]
    fn given_insertions_only_should_parse() {
        let stat = " 1 file changed, 3 insertions(+)\n";
        let (files, ins, del) = super::parse_diff_stat(stat);
        assert_eq!(files, 1);
        assert_eq!(ins, 3);
        assert_eq!(del, 0);
    }

    #[test]
    fn given_deletions_only_should_parse() {
        let stat = " 1 file changed, 2 deletions(-)\n";
        let (files, ins, del) = super::parse_diff_stat(stat);
        assert_eq!(files, 1);
        assert_eq!(ins, 0);
        assert_eq!(del, 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_worktree_with_changes_should_diff() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-diff");
        create_worktree(tmp.path(), &wt_path, "pu/diff-test", "HEAD")
            .await
            .unwrap();

        // Make a change in the worktree
        std::fs::write(wt_path.join("test.txt"), "hello\n").unwrap();
        pu_core::git_env::git()
            .args(["add", "test.txt"])
            .current_dir(&wt_path)
            .output()
            .unwrap();
        pu_core::git_env::git()
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@test.com",
                "commit",
                "-m",
                "add test file",
            ])
            .current_dir(&wt_path)
            .output()
            .unwrap();

        // Diff against base (HEAD of main)
        let result = diff_worktree(&wt_path, Some("HEAD~1"), false, MAX_DIFF).await;
        assert!(result.is_ok(), "diff_worktree failed: {result:?}");
        let output = result.unwrap();
        assert!(output.diff.contains("hello"));
        assert_eq!(output.files_changed, 1);
        assert!(output.insertions > 0);
    }

    fn commit_as(dir: &std::path::Path, author: &str, message: &str, at: &str) {
        let output = pu_core::git_env::git()
            .args([
                "-c",
                &format!("user.name={author}"),
                "-c",
                "user.email=test@test.com",
                "commit",
                "-am",
                message,
            ])
            .env("GIT_AUTHOR_DATE", at)
            .env("GIT_COMMITTER_DATE", at)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn given_a_worktree_should_list_what_a_review_can_target() {
        // given: a branch with two commits of its own, a sibling branch, and
        // uncommitted changes (one edit, one new file)
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let base = run_git(&["symbolic-ref", "--short", "HEAD"], tmp.path())
            .await
            .unwrap();
        run_git(&["branch", "pu/other"], tmp.path()).await.unwrap();
        // A remote's branch, and the remote's HEAD alias, which is no branch.
        run_git(
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
            tmp.path(),
        )
        .await
        .unwrap();
        run_git(
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
            tmp.path(),
        )
        .await
        .unwrap();
        let wt = tmp.path().join("wt-review");
        create_worktree(tmp.path(), &wt, "pu/review-me", "HEAD")
            .await
            .unwrap();
        std::fs::write(wt.join("a.txt"), "one\n").unwrap();
        run_git(&["add", "a.txt"], &wt).await.unwrap();
        commit_as(&wt, "Ada", "Add a", "2026-12-01T10:00:00Z");
        std::fs::write(wt.join("a.txt"), "one\ntwo\n").unwrap();
        commit_as(&wt, "Grace", "Grow a", "2026-12-02T10:00:00Z");
        std::fs::write(wt.join("a.txt"), "uno\ntwo\nthree\n").unwrap();
        std::fs::write(wt.join("new.txt"), "fresh\n").unwrap();

        // when
        let sources = review_sources(&wt, Some(&base)).await.unwrap();

        // then
        assert_eq!(
            sources.uncommitted,
            pu_core::protocol::UncommittedChanges {
                files: 2,
                added: 2,
                removed: 1,
            }
        );
        assert_eq!(sources.base_branch.as_deref(), Some(base.as_str()));
        assert!(sources.branches.contains(&base));
        assert!(sources.branches.contains(&"pu/other".to_owned()));
        assert!(!sources.branches.contains(&"pu/review-me".to_owned()));
        // Remote branches come after the local ones.
        assert_eq!(
            sources.branches.last().map(String::as_str),
            Some("origin/main")
        );
        assert!(
            !sources
                .branches
                .iter()
                .any(|b| b == "origin" || b == "origin/HEAD")
        );
        let commits: Vec<(&str, &str)> = sources
            .commits
            .iter()
            .map(|c| (c.title.as_str(), c.author.as_str()))
            .collect();
        assert_eq!(commits, [("Grow a", "Grace"), ("Add a", "Ada")]);
        assert_eq!(sources.commits[0].sha.len(), 40);
        assert_eq!(sources.commits[0].at_ms, 1_796_205_600_000);
    }

    #[tokio::test]
    async fn given_a_base_that_no_longer_exists_should_offer_the_latest_commits_without_it() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let sources = review_sources(tmp.path(), Some("pu/gone")).await.unwrap();
        let from_head = review_sources(tmp.path(), Some("HEAD")).await.unwrap();

        assert_eq!(sources.base_branch, None);
        assert_eq!(from_head, sources);
        assert_eq!(sources.uncommitted.files, 0);
        let titles: Vec<&str> = sources.commits.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["init"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_diff_over_the_limit_should_stop_git_and_say_so() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let wt_path = tmp.path().join("wt-long");
        create_worktree(tmp.path(), &wt_path, "pu/long-test", "HEAD")
            .await
            .unwrap();
        std::fs::write(wt_path.join("long"), "0123456789\n".repeat(200_000)).unwrap();
        run_git(&["add", "long"], &wt_path).await.unwrap();

        let over = diff_worktree(&wt_path, None, false, 1_000_000).await;
        let whole = diff_worktree(&wt_path, None, false, MAX_DIFF).await;

        let Err(over) = over else {
            panic!("it is cut");
        };
        assert!(over.to_string().contains("--stat"), "{over}");
        assert!(whole.unwrap().diff.len() > 2_000_000);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_worktree_with_no_changes_should_return_empty_diff() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-nodiff");
        create_worktree(tmp.path(), &wt_path, "pu/nodiff-test", "HEAD")
            .await
            .unwrap();

        let result = diff_worktree(&wt_path, None, false, MAX_DIFF).await;
        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.diff.trim().is_empty());
        assert_eq!(output.files_changed, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_stat_flag_should_return_stat_output() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-stat");
        create_worktree(tmp.path(), &wt_path, "pu/stat-test", "HEAD")
            .await
            .unwrap();

        std::fs::write(wt_path.join("file.txt"), "content\n").unwrap();
        pu_core::git_env::git()
            .args(["add", "file.txt"])
            .current_dir(&wt_path)
            .output()
            .unwrap();
        pu_core::git_env::git()
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@test.com",
                "commit",
                "-m",
                "add file",
            ])
            .current_dir(&wt_path)
            .output()
            .unwrap();

        let result = diff_worktree(&wt_path, Some("HEAD~1"), true, MAX_DIFF).await;
        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.diff.contains("file.txt"));
        assert!(output.diff.contains("file changed") || output.diff.contains("files changed"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_worktree_should_install_hooks() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-hooks");
        create_worktree(tmp.path(), &wt_path, "pu/hooks-test", "HEAD")
            .await
            .unwrap();

        install_hooks(&wt_path, tmp.path()).await.unwrap();

        let hooks_dir = tmp.path().join(".git/hooks");

        let pre_commit = hooks_dir.join("pre-commit");
        let pre_push = hooks_dir.join("pre-push");

        assert!(pre_commit.exists(), "pre-commit hook should exist");
        assert!(pre_push.exists(), "pre-push hook should exist");

        // Check content — hook uses absolute path to pu binary in single quotes
        let content = std::fs::read_to_string(&pre_commit).unwrap();
        assert!(content.contains("gate pre-commit"));
        assert!(content.contains("--project-root"));

        let content = std::fs::read_to_string(&pre_push).unwrap();
        assert!(content.contains("gate pre-push"));

        // Check executable permission
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::metadata(&pre_commit).unwrap().permissions();
            assert!(perms.mode() & 0o111 != 0, "pre-commit should be executable");
        }
    }

    /// A real `git commit` on Windows runs the installed `#!/bin/sh` hook
    /// through Git's sh, with both paths (spaces included) arriving intact,
    /// and the gate's exit status decides the commit.
    #[cfg(windows)]
    #[tokio::test(flavor = "current_thread")]
    async fn given_windows_paths_with_spaces_should_run_pre_commit_gate_in_real_commit() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo with space");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo);
        // A stand-in `pu` (an sh script) that records its argv and exits
        // with the status in its sibling `status` file.
        let bin = tmp.path().join("Pure Point bin");
        std::fs::create_dir(&bin).unwrap();
        let record = bin.join("argv.txt");
        let stub = bin.join("pu");
        std::fs::write(
            &stub,
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$(dirname \"$0\")/argv.txt\"\nexit \"$(cat \"$(dirname \"$0\")/status\")\"\n",
        )
        .unwrap();
        let hooks = repo.join(".git").join("hooks");
        write_hooks(&hooks, stub.to_str().unwrap(), &repo)
            .await
            .unwrap();
        let commit = |message: &str| {
            std::fs::write(repo.join("f.txt"), message).unwrap();
            git(&repo, &["add", "f.txt"]);
            // Pin hooksPath so a user-level core.hooksPath cannot bypass the hook.
            pu_core::git_env::git()
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@test.com",
                    "-c",
                ])
                .arg(format!("core.hooksPath={}", hooks.display()))
                .args(["commit", "-m", message])
                .current_dir(&repo)
                .output()
                .unwrap()
        };

        std::fs::write(bin.join("status"), "1").unwrap();
        let refused = commit("refused");
        assert!(
            !refused.status.success(),
            "a failing gate must block the commit"
        );
        let argv = std::fs::read_to_string(&record).unwrap();
        assert_eq!(
            argv.lines().collect::<Vec<_>>(),
            [
                "gate",
                "pre-commit",
                "--project-root",
                repo.to_str().unwrap(),
                "--git-hook",
            ]
        );

        std::fs::write(bin.join("status"), "0").unwrap();
        let accepted = commit("accepted");
        assert!(
            accepted.status.success(),
            "{}",
            String::from_utf8_lossy(&accepted.stderr)
        );
    }

    #[cfg(windows)]
    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = pu_core::git_env::git()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn given_exact_owned_legacy_hook_should_migrate_it_without_touching_user_hooks() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo with 'quote'");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo);
        let hooks = repo.join(".git/hooks");
        let old = format!(
            "#!/bin/sh\nexec 'pu' gate pre-commit --project-root {}\n",
            shell_quote(&repo.to_string_lossy())
        );
        std::fs::write(hooks.join("pre-commit"), &old).unwrap();
        let user = b"#!/bin/sh\n# installed by user\nexec 'pu' gate pre-push\n";
        std::fs::write(hooks.join("pre-push"), user).unwrap();
        write_hooks(&hooks, "pu", &repo).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(hooks.join("pre-commit")).unwrap(),
            hook_script("pu", &repo, "pre-commit")
        );
        assert_eq!(std::fs::read(hooks.join("pre-push")).unwrap(), user);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_branch_left_by_a_deleted_worktree_should_create_a_worktree_on_it() {
        // given: a worktree whose directory was deleted without git knowing
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let gone = tmp.path().join("wt-gone");
        create_worktree(tmp.path(), &gone, "pu/reused", "HEAD")
            .await
            .unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        // when: a new worktree reuses the branch name
        let again = tmp.path().join("wt-again");
        let result = create_worktree(tmp.path(), &again, "pu/reused", "HEAD").await;

        // then
        assert!(result.is_ok(), "{result:?}");
        assert!(again.join(".git").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_failed_add_should_leave_other_missing_worktrees_registered() {
        // given: a managed worktree on another branch and a user's worktree
        // outside the managed directory, both missing for now (an unmounted
        // disk), and a stale managed worktree holding the wanted branch
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let managed = tmp.path().join("worktrees");
        std::fs::create_dir_all(&managed).unwrap();
        let elsewhere = tmp.path().join("disk");
        std::fs::create_dir_all(&elsewhere).unwrap();
        for (path, branch) in [
            (managed.join("wt-other"), "pu/other"),
            (elsewhere.join("mine"), "feature"),
            (managed.join("wt-gone"), "pu/reused"),
        ] {
            create_worktree(&repo, &path, branch, "HEAD").await.unwrap();
            std::fs::remove_dir_all(&path).unwrap();
        }

        // when: the wanted branch is reused, so the first add fails
        let again = managed.join("wt-again");
        let result = create_worktree(&repo, &again, "pu/reused", "HEAD").await;

        // then: only the stale holder of `pu/reused` was unregistered
        assert!(result.is_ok(), "{result:?}");
        let listed = run_git(&["worktree", "list", "--porcelain"], &repo)
            .await
            .unwrap();
        assert!(listed.contains("refs/heads/pu/other"), "{listed}");
        assert!(listed.contains("refs/heads/feature"), "{listed}");
        assert_eq!(
            listed.matches("refs/heads/pu/reused").count(),
            1,
            "{listed}"
        );
        assert!(!listed.contains("wt-gone"), "{listed}");
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let ok = pu_core::git_env::git()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// Everything an agent did, committed or not, and only what it did.
    #[tokio::test]
    async fn given_a_worktree_should_list_all_it_holds_that_its_base_does_not() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        git_in(dir, &["init", "-q", "-b", "main"]);
        let write = |name: &str, text: &[u8]| std::fs::write(dir.join(name), text).unwrap();
        for name in ["same", "committed", "undone", "deleted", "logo.png", "[a]b"] {
            write(name, b"one\ntwo\n");
        }
        git_in(dir, &["add", "."]);
        git_in(dir, &["commit", "-qm", "base"]);
        git_in(dir, &["checkout", "-qb", "pu/work"]);
        write("committed", b"one\n2\nthree\n");
        write("undone", b"changed\n");
        write("logo.png", b"\0\x01\x02");
        git_in(dir, &["commit", "-qam", "work"]);
        // The base goes on without it.
        git_in(dir, &["checkout", "-q", "main"]);
        write("same", b"the base's own change\n");
        git_in(dir, &["commit", "-qam", "later"]);
        git_in(dir, &["checkout", "-q", "pu/work"]);
        write("undone", b"one\ntwo\n");
        std::fs::remove_file(dir.join("deleted")).unwrap();
        write("[a]b", b"one\n");
        write("new \u{e9}.txt", b"hello\n");
        write("new.bin", b"\0");
        write(".gitignore", b"ignored\n");
        write("ignored", b"x");

        let changes = async |file: Option<&str>| {
            worktree_changes(
                dir,
                Path::new("elsewhere"),
                "pu/work",
                Some("refs/heads/main"),
                file,
            )
            .await
        };
        let all = changes(None).await.unwrap();
        let files: Vec<_> = all
            .files
            .iter()
            .map(|f| (&*f.path, f.added, f.removed, f.uncommitted, f.untracked))
            .collect();
        assert_eq!(
            files,
            [
                (".gitignore", Some(1), Some(0), true, true),
                ("[a]b", Some(0), Some(1), true, false),
                ("committed", Some(2), Some(1), false, false),
                ("deleted", Some(0), Some(2), true, false),
                ("logo.png", None, None, false, false),
                ("new \u{e9}.txt", Some(1), Some(0), true, true),
                ("new.bin", None, None, true, true),
                ("undone", Some(0), Some(0), true, false),
            ]
        );
        assert_eq!((all.commits_only_here, all.patch), (1, None));
        assert_eq!(all.base_branch.as_deref(), Some("main"));

        for (file, expected) in [
            ("committed", "+three"),
            ("deleted", "-two"),
            ("[a]b", "-two"),
            ("new \u{e9}.txt", "+hello"),
        ] {
            let patch = changes(Some(file)).await.unwrap().patch.unwrap();
            assert!(patch.contains(expected), "{file}: {patch}");
            assert_eq!(patch.matches("diff --git").count(), 1, "{patch}");
        }
        for not_changed in ["same", "ignored", "../outside", "--output=x"] {
            let error = changes(Some(not_changed)).await.unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{not_changed}");
        }

        assert_eq!(all.ignored, ["ignored"]);

        // Another branch has the commits, so they aren't lost with this one.
        git_in(dir, &["branch", "copy"]);
        assert_eq!(changes(None).await.unwrap().commits_only_here, 0);
    }

    /// All that goes with a worktree counts, whatever the repository's own
    /// settings hide, and any change to it is another state.
    #[tokio::test]
    async fn given_work_git_does_not_show_should_list_it_and_tell_each_state_apart() {
        let tmp = TempDir::new().unwrap();
        let (project, dir) = (&tmp.path().join("project"), &tmp.path().join("work"));
        let library = &tmp.path().join("library");
        for repo in [project, library] {
            std::fs::create_dir_all(repo).unwrap();
            git_in(repo, &["init", "-q", "-b", "main"]);
            std::fs::write(repo.join("a"), "one\n").unwrap();
            git_in(repo, &["add", "."]);
            git_in(repo, &["commit", "-qm", "first"]);
        }
        std::fs::write(project.join(".gitignore"), ".env*\ndata\ntarget\n").unwrap();
        std::fs::write(project.join(".env"), "copied").unwrap();
        let from = library.to_str().unwrap();
        let file = ["-c", "protocol.file.allow=always"];
        git_in(
            project,
            &[&file[..], &["submodule", "add", "-q", from, "lib"]].concat(),
        );
        git_in(
            project,
            &["config", "-f", ".gitmodules", "submodule.lib.ignore", "all"],
        );
        git_in(project, &["add", "."]);
        git_in(project, &["commit", "-qm", "second"]);
        git_in(project, &["config", "status.showUntrackedFiles", "no"]);
        git_in(
            project,
            &["worktree", "add", "-q", "-b", "pu/w", dir.to_str().unwrap()],
        );
        git_in(
            dir,
            &[&file[..], &["submodule", "update", "-q", "--init"]].concat(),
        );

        let mut seen = HashSet::new();
        let mut now = async |what: &str| {
            let changes = worktree_changes(dir, project, "pu/w", Some("main"), None)
                .await
                .unwrap();
            assert!(
                seen.insert(changes.state.clone()),
                "not a new state: {what}"
            );
            changes
        };
        let write = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(".env", "copied");
        write("target/out", "built");
        let clean = now("nothing").await;
        assert!(clean.files.is_empty() && clean.ignored.is_empty() && clean.submodules.is_empty());
        assert_eq!(clean.commits_only_here, 0);

        write(".env.local", "secret");
        write("data/db", "rows");
        assert_eq!(now("ignored files").await.ignored, [".env.local", "data/"]);
        write("data/db", "more rows");
        now("within an ignored folder").await;

        write("a", "staged\n");
        git_in(dir, &["add", "a"]);
        write("a", "one\n");
        let undone = now("staged, and undone in the file").await;
        assert!(
            undone
                .files
                .iter()
                .any(|file| file.path == "a" && file.uncommitted)
        );
        write("a", "staged again\n");
        git_in(dir, &["add", "a"]);
        write("a", "one\n");
        now("other contents staged").await;

        write("new", "1\n");
        now("a new file").await;
        write("new", "1\n2\n");
        now("more in it").await;

        write("lib/new", "x");
        let within = now("a new file in a submodule").await;
        assert_eq!(within.submodules[0].uncommitted_files, 1, "{within:?}");
        git_in(&dir.join("lib"), &["add", "."]);
        git_in(&dir.join("lib"), &["commit", "-qm", "only here"]);
        let within = now("a commit in a submodule").await;
        assert_eq!(within.submodules[0].commits_only_here, 1, "{within:?}");
    }

    /// No diff program that the repository configures runs, and nothing it lacks
    /// fails.
    #[tokio::test]
    async fn given_an_unborn_branch_or_a_lost_base_should_still_list_files() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        git_in(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a"), "one\n").unwrap();
        git_in(dir, &["add", "a"]);
        let unborn = worktree_changes(dir, Path::new("elsewhere"), "main", None, Some("a"))
            .await
            .unwrap();
        assert_eq!((unborn.files.len(), unborn.commits_only_here), (1, 0));
        assert!(unborn.patch.unwrap().contains("+one"));

        git_in(dir, &["commit", "-qm", "first"]);
        git_in(dir, &["config", "diff.external", "false"]);
        std::fs::write(dir.join("a"), "two\n").unwrap();
        for base in [Some("gone"), Some("--output=x"), Some("")] {
            let changes = worktree_changes(dir, Path::new("elsewhere"), "main", base, Some("a"))
                .await
                .unwrap();
            assert_eq!(changes.files.len(), 1, "{base:?}");
            assert_eq!(changes.base_branch, None, "compared with its own commit");
            assert!(changes.patch.unwrap().contains("+two"));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_leftover_branch_with_unmerged_commits_should_refuse_the_name_and_keep_them() {
        // given: an earlier managed worktree committed on `pu/work`, then its
        // directory was deleted
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let managed = tmp.path().join("worktrees");
        std::fs::create_dir_all(&managed).unwrap();
        let gone = managed.join("wt-gone");
        create_worktree(&repo, &gone, "pu/work", "HEAD")
            .await
            .unwrap();
        git_in(
            &gone,
            &["commit", "-q", "--allow-empty", "-m", "work in progress"],
        );
        let tip = run_git(&["rev-parse", "pu/work"], &repo).await.unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        // when: a new worktree asks for the same name
        let result = create_worktree(&repo, &managed.join("wt-new"), "pu/work", "HEAD").await;

        // then: refused, and the commit is still on its branch
        let error = result.unwrap_err().to_string();
        assert!(error.contains("1 commit(s) not on HEAD"), "{error}");
        assert_eq!(
            run_git(&["rev-parse", "pu/work"], &repo).await.unwrap(),
            tip
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_leftover_branch_and_a_base_that_does_not_resolve_should_keep_the_branch() {
        // given: a leftover `pu/work` holding a commit, and a mistyped base
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let managed = tmp.path().join("worktrees");
        std::fs::create_dir_all(&managed).unwrap();
        let gone = managed.join("wt-gone");
        create_worktree(&repo, &gone, "pu/work", "HEAD")
            .await
            .unwrap();
        git_in(
            &gone,
            &["commit", "-q", "--allow-empty", "-m", "unpushed work"],
        );
        let tip = run_git(&["rev-parse", "pu/work"], &repo).await.unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        // when
        let result =
            create_worktree(&repo, &managed.join("wt-new"), "pu/work", "origin/no-such").await;

        // then: refused, and the branch and its commit survive
        let error = result.unwrap_err().to_string();
        assert!(error.contains("cannot be compared"), "{error}");
        assert_eq!(
            run_git(&["rev-parse", "pu/work"], &repo).await.unwrap(),
            tip
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_one_missing_worktree_to_unregister_should_leave_other_missing_ones_registered() {
        // given: three managed worktrees and a user's elsewhere, all missing
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let managed = tmp.path().join("worktrees");
        std::fs::create_dir_all(&managed).unwrap();
        let elsewhere = tmp.path().join("disk");
        std::fs::create_dir_all(&elsewhere).unwrap();
        for (path, branch) in [
            (managed.join("wt-gone"), "pu/gone"),
            (managed.join("wt-other"), "pu/other"),
            (elsewhere.join("mine"), "feature"),
        ] {
            create_worktree(&repo, &path, branch, "HEAD").await.unwrap();
            std::fs::remove_dir_all(&path).unwrap();
        }

        // when
        unregister_missing_worktree(&repo, &managed.join("wt-gone"))
            .await
            .unwrap();

        // then
        let listed = run_git(&["worktree", "list", "--porcelain"], &repo)
            .await
            .unwrap();
        assert!(!listed.contains("refs/heads/pu/gone"), "{listed}");
        assert!(listed.contains("refs/heads/pu/other"), "{listed}");
        assert!(listed.contains("refs/heads/feature"), "{listed}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_existing_hooks_should_not_overwrite() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        let wt_path = tmp.path().join("wt-hooks-exist");
        create_worktree(tmp.path(), &wt_path, "pu/hooks-exist", "HEAD")
            .await
            .unwrap();

        let hooks_dir = tmp.path().join(".git/hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        let pre_commit = hooks_dir.join("pre-commit");
        std::fs::write(&pre_commit, "#!/bin/sh\necho custom\n").unwrap();

        // install_hooks should skip the existing pre-commit but still create pre-push
        install_hooks(&wt_path, tmp.path()).await.unwrap();

        let content = std::fs::read_to_string(&pre_commit).unwrap();
        assert!(
            content.contains("echo custom"),
            "existing hook should not be overwritten"
        );
        assert!(
            !content.contains("gate pre-commit"),
            "existing hook should not contain pu gate"
        );

        let pre_push = hooks_dir.join("pre-push");
        assert!(pre_push.exists(), "pre-push should be created");
        let push_content = std::fs::read_to_string(&pre_push).unwrap();
        assert!(push_content.contains("gate pre-push"));
    }

    /// A repository whose `core.hooksPath` is `configured`, and a linked worktree.
    async fn repo_with_hooks_path(
        configured: impl FnOnce(&Path) -> String,
    ) -> (TempDir, PathBuf, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo);
        let worktree = tmp.path().join("wt");
        create_worktree(&repo, &worktree, "pu/wt", "HEAD")
            .await
            .unwrap();
        let configured = configured(&repo);
        run_git(&["config", "core.hooksPath", &configured], &repo)
            .await
            .unwrap();
        (tmp, repo, worktree)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_hooks_path_naming_the_default_folder_should_install_from_any_worktree() {
        type Configured = fn(&Path) -> String;
        let spellings: [(&str, Configured); 4] = [
            ("absolute", |repo| {
                repo.join(".git/hooks").to_string_lossy().into_owned()
            }),
            ("relative", |_| ".git/hooks".into()),
            ("dotted", |_| "./.git/../.git/hooks/".into()),
            #[cfg(unix)]
            ("symlink", |repo| {
                let link = repo.with_file_name("link");
                std::os::unix::fs::symlink(repo, &link).unwrap();
                link.join(".git/hooks").to_string_lossy().into_owned()
            }),
            #[cfg(windows)]
            ("backslashes", |repo| {
                repo.join(".git\\hooks").to_string_lossy().into_owned()
            }),
        ];
        for (name, configured) in spellings {
            let (_tmp, repo, worktree) = repo_with_hooks_path(configured).await;
            // The folder itself may be gone.
            std::fs::remove_dir_all(repo.join(".git/hooks")).unwrap();

            let state = install_hooks(&worktree, &repo).await.unwrap();

            assert_eq!(state, CommitHooks::Installed, "{name}");
            assert_eq!(hooks_state(&repo).await.unwrap(), state, "{name}");
            for event in MANAGED_HOOKS {
                let hook = std::fs::read_to_string(repo.join(".git/hooks").join(event)).unwrap();
                assert!(hook.contains(&gate_arguments(&repo, event)), "{name}");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_relative_default_hooks_path_should_have_git_run_hooks_in_a_linked_worktree() {
        let (_tmp, repo, worktree) = repo_with_hooks_path(|_| ".git/hooks".into()).await;
        install_hooks(&worktree, &repo).await.unwrap();
        let hook = repo.join(".git/hooks/pre-commit");
        // By another process, as a file of its own: Linux runs none that is open
        // for writing, and what another test starts can have ours open so.
        let write = r#"printf '#!/bin/sh\ntouch ran\n' > "$0.new" && chmod +x "$0.new" && mv "$0.new" "$0""#;
        let mut sh = std::process::Command::new("/bin/sh");
        let wrote = sh.args(["-c", write]).arg(&hook).status().unwrap();
        assert!(wrote.success());
        pu_core::git_env::git()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["commit", "-q", "--allow-empty", "-m", "x"])
            .current_dir(&worktree)
            .status()
            .unwrap();
        assert!(worktree.join("ran").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_custom_hooks_path_should_leave_it_and_the_default_folder_alone() {
        let (_tmp, repo, worktree) = repo_with_hooks_path(|_| ".husky".into()).await;
        std::fs::create_dir(worktree.join(".husky")).unwrap();

        let state = install_hooks(&worktree, &repo).await.unwrap();

        assert_eq!(state, CommitHooks::CustomHooksPath);
        assert_eq!(hooks_state(&repo).await.unwrap(), state);
        assert_eq!(
            std::fs::read_dir(worktree.join(".husky")).unwrap().count(),
            0
        );
        assert!(!repo.join(".git/hooks/pre-commit").exists());
        let configured = run_git(&["config", "core.hooksPath"], &repo).await.unwrap();
        assert_eq!(configured, ".husky");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_persons_own_hook_should_count_as_installed_only_when_it_runs_the_gate() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let hook = tmp.path().join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nmake lint\n").unwrap();
        assert_eq!(
            hooks_state(tmp.path()).await.unwrap(),
            CommitHooks::NotInstalled
        );
        let state = install_hooks(tmp.path(), tmp.path()).await.unwrap();
        assert_eq!(state, CommitHooks::NotInstalled);

        let own = format!(
            "#!/bin/sh\nmake lint && pu{}\n",
            gate_arguments(tmp.path(), "pre-commit")
        );
        std::fs::write(&hook, &own).unwrap();
        let state = install_hooks(tmp.path(), tmp.path()).await.unwrap();
        assert_eq!(state, CommitHooks::Installed);
        assert_eq!(std::fs::read_to_string(&hook).unwrap(), own);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_hooks_to_remove_should_take_only_ours_and_leave_the_hooks_path() {
        let (_tmp, repo, worktree) =
            repo_with_hooks_path(|repo| repo.join(".git/hooks").to_string_lossy().into_owned())
                .await;
        let hooks = repo.join(".git/hooks");
        install_hooks(&worktree, &repo).await.unwrap();
        // As an earlier release wrote it, before it looked for `pu`.
        let root = shell_quote(&repo.to_string_lossy());
        let released =
            format!("#!/bin/sh\nexec 'pu' gate pre-commit --project-root {root} --git-hook\n");
        std::fs::write(hooks.join("pre-commit"), released).unwrap();
        let own = "#!/bin/sh\nmake lint\n";
        std::fs::write(hooks.join("post-commit"), own).unwrap();
        let configured = run_git(&["config", "core.hooksPath"], &repo).await.unwrap();

        remove_hooks(&worktree, &repo).await.unwrap();

        assert!(
            MANAGED_HOOKS
                .iter()
                .all(|event| !hooks.join(event).exists())
        );
        assert!(hooks.join("post-commit").exists());
        assert_eq!(
            run_git(&["config", "core.hooksPath"], &repo).await.unwrap(),
            configured
        );

        std::fs::write(hooks.join("pre-commit"), own).unwrap();
        remove_hooks(&worktree, &repo).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(hooks.join("pre-commit")).unwrap(),
            own
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_hook_whose_pu_is_gone_should_say_so_and_let_git_commit() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let hooks = tmp.path().join(".git/hooks");
        let pu = tmp.path().join("pu");
        write_hooks(&hooks, &pu.to_string_lossy(), tmp.path())
            .await
            .unwrap();
        let git = || {
            let mut git = pu_core::git_env::git();
            git.args(["-c", "user.name=t", "-c", "user.email=t@t", "-c"])
                .arg(format!("core.hooksPath={}", hooks.display()))
                .args(["commit", "--allow-empty", "-m", "x"])
                .current_dir(tmp.path());
            let commit = git.output().unwrap();
            let stderr = String::from_utf8_lossy(&commit.stderr).into_owned();
            (commit, stderr)
        };
        let commit = || {
            let (mut commit, mut stderr) = git();
            // Linux runs no file that is open for writing, and a process that
            // another test starts at that moment has it open until it runs.
            for _ in 0..100 {
                if !stderr.contains("Text file busy") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
                (commit, stderr) = git();
            }
            assert!(commit.status.success(), "{stderr}");
            assert!(stderr.contains("Commit checks were skipped"), "{stderr}");
        };
        commit();
        // There, but not a program.
        #[cfg(unix)]
        {
            std::fs::write(&pu, "").unwrap();
            commit();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_our_hooks_for_a_pu_that_moved_should_point_them_at_the_current_one() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());
        let hooks = tmp.path().join(".git/hooks");
        let gone = if cfg!(windows) {
            "C:/gone/pu.exe"
        } else {
            "/gone/pu"
        };
        write_hooks(&hooks, gone, tmp.path()).await.unwrap();
        write_hooks(&hooks, "pu", tmp.path()).await.unwrap();
        for event in MANAGED_HOOKS {
            assert_eq!(
                std::fs::read_to_string(hooks.join(event)).unwrap(),
                hook_script("pu", tmp.path(), event)
            );
        }
    }

    #[tokio::test]
    async fn given_a_push_since_it_was_looked_at_should_keep_the_branch_on_the_host() {
        let (host, here) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let git = async |args: &[&str]| run_git(args, here.path()).await.unwrap();
        run_git(&["init", "-q", "--bare"], host.path())
            .await
            .unwrap();
        git(&["init", "-q", "-b", "main"]).await;
        let looked = async || host_branch(here.path(), "pu/one").await.unwrap();
        assert_eq!(looked().await, HostBranch::default(), "no git host at all");
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ];
        git(&commit).await;
        git(&["remote", "add", "origin", host.path().to_str().unwrap()]).await;
        assert_eq!(looked().await, HostBranch::default(), "never pushed");
        git(&["checkout", "-q", "-b", "pu/one"]).await;
        git(&commit).await;
        git(&["push", "-q", "origin", "pu/one"]).await;
        // Its own branch here and as last fetched are no other place.
        let seen = looked().await;
        assert_eq!(seen.commits_only_there, Some(1));

        // From another computer, so this one never saw the commit.
        let tree = run_git(&["rev-parse", "pu/one^{tree}"], host.path()).await;
        let other = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit-tree",
            "-p",
            "pu/one",
            "-m",
            "two",
            &tree.unwrap(),
        ];
        let newer = run_git(&other, host.path()).await.unwrap();
        run_git(&["update-ref", "refs/heads/pu/one", &newer], host.path())
            .await
            .unwrap();
        let now = looked().await;
        assert_eq!(
            (now.tip.as_deref(), now.commits_only_there),
            (Some(&*newer), None)
        );

        let delete = async |tip: &Option<String>| {
            delete_remote_branch(here.path(), "pu/one", tip.as_deref()).await
        };
        delete(&seen.tip).await.unwrap_err();
        assert_eq!(looked().await, now);
        delete(&now.tip).await.unwrap();
        assert_eq!(looked().await, HostBranch::default());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_no_remote_should_fail_delete_remote_branch() {
        let tmp = TempDir::new().unwrap();
        init_git_repo(tmp.path());

        // No remote configured, so this should fail
        let result = delete_remote_branch(tmp.path(), "pu/no-remote", None).await;
        assert!(result.is_err());
    }

    #[test]
    fn given_git_answers_local_git_blocking_should_return_its_trimmed_stdout() {
        let tmp = TempDir::new().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let out = local_git_blocking(&["--version"], tmp.path(), deadline);
        assert!(out.is_some_and(|v| v.starts_with("git version")));
    }

    #[cfg(unix)]
    #[test]
    fn given_a_git_that_hangs_local_git_blocking_should_return_none_at_the_deadline_and_leave_nothing_running()
     {
        // Gate review #3: a hung git (here an alias that sleeps, a process
        // git starts) is killed with everything it started, and the call
        // returns at its deadline instead of holding a thread.
        let tmp = TempDir::new().unwrap();
        let marker = format!("37.{}", std::process::id());
        let alias = format!("alias.hang=!sleep {marker}");
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_millis(300);

        let out = local_git_blocking(&["-c", &alias, "hang"], tmp.path(), deadline);

        assert_eq!(out, None);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
        let pattern = format!("sleep {marker}");
        let mut left = true;
        for _ in 0..50 {
            let found = std::process::Command::new("pgrep")
                .args(["-f", &pattern])
                .output()
                .unwrap();
            left = found.status.success();
            if !left {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!left, "the hung git's child is still running");
    }
}

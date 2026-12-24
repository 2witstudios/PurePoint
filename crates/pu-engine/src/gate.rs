//! Runs the commands that must pass: a chat trigger's checks, and the commit
//! checks Git waits for in a hook.

use std::ffi::OsStr;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pu_core::git_hook::{self, GitHookInput};
use pu_core::types::CommitCheck;

/// How much of a check's output is kept: the end, where commands say what
/// went wrong.
const OUTPUT_KEPT: u64 = 64 * 1024;

/// How a check ended.
#[derive(Debug)]
pub struct CheckRun {
    /// `None` when it was killed, by its time limit or by something else.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// What it printed, both streams in the order written; the end of it when
    /// it is long.
    pub output: String,
}

/// Run `command` in the machine's check shell with exactly `env`. At `timeout`,
/// or when the caller stops waiting, everything it started is killed.
pub async fn run_check(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
) -> io::Result<CheckRun> {
    run_in(gate_shell(), command, cwd, timeout, env, &[]).await
}

/// Whether the commit checks passed, and what to tell the person if not.
#[derive(Debug)]
pub(crate) struct CommitCheckReport {
    pub(crate) passed: bool,
    pub(crate) output: String,
}

/// Run `checks` one after another, up to the first that fails.
pub(crate) async fn run_commit_checks(
    checks: &[CommitCheck],
    cwd: &Path,
    env: &[(String, String)],
    hook: Option<&HookSnapshot>,
) -> io::Result<CommitCheckReport> {
    let hook_env = hook.map_or_else(Vec::new, HookSnapshot::env);
    for check in checks {
        let limit = Duration::from_secs(check.timeout_secs);
        let run = run_in(gate_shell(), &check.command, cwd, limit, env, &hook_env).await?;
        if let Some(hook) = hook
            && !hook.unchanged(cwd).await?
        {
            return Err(io::Error::other(
                "Git hook state changed while commit checks were running",
            ));
        }
        let ended = match run.exit_code {
            Some(0) => continue,
            _ if run.timed_out => format!("timed out after {}", in_words(check.timeout_secs)),
            Some(code) => format!("exited {code}"),
            None => "was killed".into(),
        };
        return Ok(CommitCheckReport {
            passed: false,
            output: format!("commit check `{}` {ended}\n{}", check.command, run.output),
        });
    }
    Ok(CommitCheckReport {
        passed: true,
        output: String::new(),
    })
}

fn in_words(seconds: u64) -> String {
    if seconds.is_multiple_of(60) {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

async fn run_in(
    shell: &GateShell,
    command: &str,
    cwd: &Path,
    timeout: Duration,
    env: &[(String, String)],
    hook_env: &[(&str, &OsStr)],
) -> io::Result<CheckRun> {
    // A file, not a pipe: something the command leaves running can't hold it
    // open.
    let mut output = tempfile::tempfile()?;
    let mut child = shell.command(command);
    child
        .current_dir(cwd)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .kill_on_drop(true);
    crate::git::clear_hook_git_env(&mut child);
    for name in [
        "PU_GIT_HOOK",
        "PU_GIT_PUSH_UPDATES_FILE",
        "PU_GIT_REMOTE_NAME",
    ] {
        child.env_remove(name);
    }
    if !hook_env.is_empty() {
        child.env("GIT_OPTIONAL_LOCKS", "0");
        child.envs(hook_env.iter().copied());
    }
    // Its own session, so killing its group reaches everything it started.
    #[cfg(unix)]
    // SAFETY: setsid(2) is async-signal-safe.
    unsafe {
        child.pre_exec(|| nix::unistd::setsid().map(drop).map_err(io::Error::from));
    }
    let mut child = child.spawn()?;
    // Declared after the child, so on a drop it kills the tree while the
    // child still holds its process ID.
    let mut tree = ProcessTree(child.id());
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(status) => {
            tree.0 = None;
            Some(status?)
        }
        Err(_) => {
            drop(tree);
            child.wait().await?;
            None
        }
    };
    Ok(CheckRun {
        exit_code: status.and_then(|status| status.code()),
        timed_out: status.is_none(),
        output: end_of(&mut output)?,
    })
}

/// A running command and everything it started, killed on drop unless its ID
/// was taken out.
struct ProcessTree(Option<u32>);

impl Drop for ProcessTree {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            let group = nix::unistd::Pid::from_raw(pid);
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        }
        // It blocks, and this may run on the runtime.
        #[cfg(windows)]
        std::thread::spawn(move || crate::pty_manager::stop_process_tree(pid));
    }
}

fn end_of(output: &mut std::fs::File) -> io::Result<String> {
    let start = output.metadata()?.len().saturating_sub(OUTPUT_KEPT);
    output.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    output.take(OUTPUT_KEPT).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(if start == 0 {
        text.into_owned()
    } else {
        let whole_lines = text.split_once('\n').map_or(&*text, |(_, rest)| rest);
        format!("[earlier output left out]\n{whole_lines}")
    })
}

/// The trigger executor's old entry point.
pub const DEFAULT_GATE_MAX_RETRIES: u32 = 0;

pub async fn run_gate_command(
    command: &str,
    cwd: &Path,
) -> Result<(i32, String, String), Box<dyn std::error::Error + Send + Sync>> {
    let env: Vec<_> = std::env::vars().collect();
    let run = run_check(command, cwd, Duration::from_secs(60), &env).await?;
    if run.timed_out {
        return Err(format!("gate command timed out after 60s: {command}").into());
    }
    Ok((run.exit_code.unwrap_or(-1), run.output, String::new()))
}

/// How gate commands run: `sh -c` everywhere it exists. On Windows that is
/// Git for Windows' `sh.exe` (the same shell git runs hooks with); without
/// it, `pwsh -NoProfile -Command`, then Windows PowerShell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateShell {
    pub name: &'static str,
    program: std::path::PathBuf,
}

impl GateShell {
    fn command(&self, script: &str) -> tokio::process::Command {
        let mut command = tokio::process::Command::from(pu_core::process::command(&self.program));
        if self.name == "sh" {
            command.arg("-c");
        } else {
            command.args(["-NoProfile", "-NonInteractive", "-Command"]);
        }
        command.arg(script);
        command
    }
}

/// The shell gates use on this machine, resolved once.
pub fn gate_shell() -> &'static GateShell {
    static SHELL: std::sync::OnceLock<GateShell> = std::sync::OnceLock::new();
    SHELL.get_or_init(|| {
        resolve_gate_shell(
            std::env::var_os("PATH").unwrap_or_default(),
            std::env::var_os("ProgramFiles"),
        )
    })
}

#[cfg(unix)]
fn resolve_gate_shell(
    _path: std::ffi::OsString,
    _program_files: Option<std::ffi::OsString>,
) -> GateShell {
    GateShell {
        name: "sh",
        program: "sh".into(),
    }
}

/// `sh.exe` on PATH, else beside the `git.exe` on PATH (`<Git>\cmd\git.exe`
/// → `<Git>\bin\sh.exe` or `<Git>\usr\bin\sh.exe`), else the default Git
/// install; then `pwsh.exe` on PATH, then Windows PowerShell.
#[cfg(windows)]
fn resolve_gate_shell(
    path: std::ffi::OsString,
    program_files: Option<std::ffi::OsString>,
) -> GateShell {
    use std::path::PathBuf;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let on_path = |exe: &str| dirs.iter().map(|d| d.join(exe)).find(|p| p.is_file());
    let beside_git = || {
        let git = on_path("git.exe")?;
        git.ancestors()
            .skip(2)
            .take(2)
            .flat_map(|root| [root.join("bin").join("sh.exe"), root.join("usr/bin/sh.exe")])
            .find(|p| p.is_file())
    };
    let program_files = || {
        let root = program_files.clone()?;
        let sh = PathBuf::from(root).join("Git").join("bin").join("sh.exe");
        sh.is_file().then_some(sh)
    };
    if let Some(program) = on_path("sh.exe").or_else(beside_git).or_else(program_files) {
        return GateShell {
            name: "sh",
            program,
        };
    }
    if let Some(program) = on_path("pwsh.exe") {
        return GateShell {
            name: "pwsh",
            program,
        };
    }
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    GateShell {
        name: "powershell",
        program: PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    }
}

pub(crate) struct HookSnapshot {
    // Each request owns its files. Commands in another hook cannot inherit this context.
    _storage: tempfile::TempDir,
    input: GitHookInput,
    file: PathBuf,
    staged: Option<Vec<u8>>,
}

impl HookSnapshot {
    pub(crate) async fn capture(input: GitHookInput, cwd: &Path) -> io::Result<Self> {
        let mut snapshot = tokio::task::spawn_blocking(move || {
            let storage = tempfile::tempdir()?;
            let file = storage.path().join("input");
            match &input {
                GitHookInput::PreCommit {
                    index_path,
                    index_digest,
                } => {
                    let index = Path::new(index_path);
                    if !index.is_absolute() {
                        return Err(io::Error::other("Git hook index path must be absolute"));
                    }
                    let captured = git_hook::capture_index(index, std::fs::File::create(&file)?)?;
                    if captured != *index_digest {
                        return Err(io::Error::other(
                            "Git hook index changed before gate evaluation",
                        ));
                    }
                    if captured.is_none() {
                        std::fs::remove_file(&file)?;
                    }
                }
                GitHookInput::PrePush {
                    remote_name,
                    updates,
                } => {
                    git_hook::push_updates(updates)?;
                    if remote_name
                        .as_ref()
                        .is_some_and(|name| !git_hook::safe_remote_name(name))
                    {
                        return Err(io::Error::other("invalid Git hook remote name"));
                    }
                    std::fs::write(&file, updates)?;
                }
            }
            Ok(Self {
                _storage: storage,
                input,
                file,
                staged: None,
            })
        })
        .await
        .map_err(io::Error::other)??;
        if matches!(snapshot.input, GitHookInput::PreCommit { .. }) {
            snapshot.staged = Some(crate::git::hook_index_entries(cwd, &snapshot.file).await?);
        }
        Ok(snapshot)
    }

    fn env(&self) -> Vec<(&str, &OsStr)> {
        match &self.input {
            GitHookInput::PreCommit { .. } => vec![
                ("PU_GIT_HOOK", OsStr::new("pre-commit")),
                ("GIT_INDEX_FILE", self.file.as_os_str()),
            ],
            GitHookInput::PrePush { remote_name, .. } => {
                let mut env = vec![
                    ("PU_GIT_HOOK", OsStr::new("pre-push")),
                    ("PU_GIT_PUSH_UPDATES_FILE", self.file.as_os_str()),
                ];
                if let Some(name) = remote_name {
                    env.push(("PU_GIT_REMOTE_NAME", OsStr::new(name)));
                }
                env
            }
        }
    }

    pub(crate) async fn unchanged(&self, cwd: &Path) -> io::Result<bool> {
        match &self.input {
            GitHookInput::PreCommit {
                index_path,
                index_digest,
            } => {
                let index_path = index_path.clone();
                let original = tokio::task::spawn_blocking(move || {
                    git_hook::capture_index(Path::new(&index_path), io::sink())
                })
                .await
                .map_err(io::Error::other)??;
                Ok(original == *index_digest
                    && Some(crate::git::hook_index_entries(cwd, &self.file).await?) == self.staged)
            }
            GitHookInput::PrePush { updates, .. } => {
                Ok(tokio::fs::read(&self.file).await? == updates.as_bytes())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::CommitCheckPhase;

    fn env() -> Vec<(String, String)> {
        std::env::vars().collect()
    }

    async fn run(command: &str, timeout: Duration) -> CheckRun {
        run_check(command, &std::env::temp_dir(), timeout, &env())
            .await
            .unwrap()
    }

    const LONG: Duration = Duration::from_secs(60);

    fn check(command: &str, timeout_secs: u64) -> CommitCheck {
        CommitCheck {
            phase: CommitCheckPhase::BeforeCommit,
            command: command.into(),
            timeout_secs,
            enabled: true,
            error: None,
        }
    }

    async fn report(checks: &[CommitCheck]) -> CommitCheckReport {
        run_commit_checks(checks, &std::env::temp_dir(), &env(), None)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn given_a_command_should_give_its_exit_code_and_both_streams_in_order() {
        let run = run("echo one; echo two >&2; echo three; exit 4", LONG).await;
        assert_eq!(run.exit_code, Some(4));
        assert!(!run.timed_out);
        assert_eq!(run.output.replace('\r', ""), "one\ntwo\nthree\n");
        // Unix always has sh; Windows CI and dev machines have Git's sh.exe.
        assert_eq!(gate_shell().name, "sh");
    }

    #[tokio::test]
    async fn given_only_the_env_it_is_passed_a_command_should_see_nothing_else() {
        let mut env = env();
        env.push(("CHECK_ENV".into(), "passed".into()));
        env.push(("GIT_DIR".into(), "/elsewhere".into()));
        env.retain(|(name, _)| name != "CARGO_MANIFEST_DIR");
        let run = run_check(
            "echo \"$CHECK_ENV,$GIT_DIR,$CARGO_MANIFEST_DIR\"",
            &std::env::temp_dir(),
            LONG,
            &env,
        )
        .await
        .unwrap();
        assert_eq!(run.output.trim(), "passed,,");
    }

    #[tokio::test]
    async fn given_long_output_should_keep_the_end_from_a_whole_line() {
        let run = run(
            "i=0; while [ $i -lt 9000 ]; do echo \"line $i\"; i=$((i+1)); done",
            LONG,
        )
        .await;
        let mut lines = run.output.lines();
        assert_eq!(lines.next(), Some("[earlier output left out]"));
        assert!(lines.next().unwrap().starts_with("line "));
        assert_eq!(lines.last(), Some("line 8999"));
        assert!(run.output.len() as u64 <= OUTPUT_KEPT + 64);
    }

    #[tokio::test]
    async fn given_something_left_running_should_not_wait_for_it() {
        let started = std::time::Instant::now();
        let run = run("sleep 20 & echo done", LONG).await;
        assert_eq!(run.output.trim(), "done");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Runs a command whose background child would create a file two seconds
    /// after it started, and tells whether it did.
    #[cfg(unix)]
    async fn child_outlived(stop: impl AsyncFnOnce(&str, &Path)) -> bool {
        let dir = tempfile::tempdir().unwrap();
        stop(
            "echo started; touch started; (sleep 2; touch outlived) & wait",
            dir.path(),
        )
        .await;
        assert!(dir.path().join("started").exists());
        tokio::time::sleep(Duration::from_millis(2500)).await;
        dir.path().join("outlived").exists()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_timeout_should_kill_the_whole_tree_and_keep_the_output_so_far() {
        let outlived = child_outlived(async |command, dir| {
            let run = run_check(command, dir, Duration::from_secs(1), &env())
                .await
                .unwrap();
            assert!(run.timed_out);
            assert_eq!(run.exit_code, None);
            assert_eq!(run.output, "started\n");
        })
        .await;
        assert!(!outlived);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_caller_that_stops_waiting_should_kill_the_whole_tree() {
        let outlived = child_outlived(async |command, dir| {
            let env = env();
            let run = run_check(command, dir, LONG, &env);
            assert!(
                tokio::time::timeout(Duration::from_secs(1), run)
                    .await
                    .is_err()
            );
        })
        .await;
        assert!(!outlived);
    }

    #[tokio::test]
    async fn given_commit_checks_should_stop_at_the_first_that_fails() {
        let dir = tempfile::tempdir().unwrap();
        let checks = [
            check("touch first", 60),
            check("echo why; exit 3", 60),
            check("touch third", 60),
        ];
        let report = run_commit_checks(&checks, dir.path(), &env(), None)
            .await
            .unwrap();
        assert!(!report.passed);
        assert_eq!(
            report.output.replace('\r', ""),
            "commit check `echo why; exit 3` exited 3\nwhy\n"
        );
        assert!(dir.path().join("first").exists());
        assert!(!dir.path().join("third").exists());
    }

    #[tokio::test]
    async fn given_commit_checks_that_pass_should_say_nothing() {
        let report = report(&[check("echo fine", 60), check("true", 60)]).await;
        assert!(report.passed);
        assert_eq!(report.output, "");
    }

    #[tokio::test]
    async fn given_a_commit_check_past_its_own_limit_should_fail_with_the_output_so_far() {
        let report = report(&[check("echo started; sleep 20", 1)]).await;
        assert!(!report.passed);
        assert_eq!(
            report.output.replace('\r', ""),
            "commit check `echo started; sleep 20` timed out after 1s\nstarted\n"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn given_no_git_sh_should_fall_back_to_powershell() {
        let empty = tempfile::tempdir().unwrap();
        let shell = resolve_gate_shell(empty.path().as_os_str().to_owned(), None);
        assert_eq!(shell.name, "powershell");
        let run = run_in(&shell, "exit 3", &std::env::temp_dir(), LONG, &env(), &[])
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(3));
    }

    #[cfg(windows)]
    #[test]
    fn given_git_on_path_should_find_its_sh() {
        let Some(git) = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|d| d.join("git.exe"))
            .find(|p| p.is_file())
        else {
            return;
        };
        let dir = git.parent().unwrap().as_os_str().to_owned();
        let shell = resolve_gate_shell(dir, None);
        assert_eq!(shell.name, "sh", "{shell:?}");
        assert!(shell.program.is_file());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn given_pwsh_should_run_gate_with_no_profile_command() {
        let shell = GateShell {
            name: "pwsh",
            program: "pwsh.exe".into(),
        };
        if std::process::Command::new("pwsh.exe")
            .args(["-NoProfile", "-Command", "exit 0"])
            .status()
            .is_err()
        {
            eprintln!("pwsh not installed; skipping");
            return;
        }
        let command = "Write-Output ok; exit 4";
        let run = run_in(&shell, command, &std::env::temp_dir(), LONG, &env(), &[])
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(4));
        assert_eq!(run.output.trim(), "ok");
    }
}

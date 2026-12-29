#[cfg(unix)]
use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use nix::sys::signal::{self, Signal};
#[cfg(unix)]
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
#[cfg(unix)]
use nix::unistd::{self, ForkResult, Pid};
use tokio::sync::watch;

#[cfg(unix)]
use crate::engine_state::ProcessIdentity;
use crate::output_buffer::OutputBuffer;

#[cfg(windows)]
mod conpty;

/// The agent's terminal: a Unix PTY master or a Windows pseudoconsole.
///
/// Every method blocks, so async callers run them on the blocking pool. No
/// code outside this module touches the underlying fd or handle.
pub trait PtyHandle: Send + Sync {
    /// Write all of `data` to the terminal's input.
    fn write(&self, data: &[u8]) -> std::io::Result<()>;
    /// Set the terminal size.
    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()>;
    /// The current `(cols, rows)`, if it can be read.
    fn size(&self) -> Option<(u16, u16)>;
    /// A reader over the terminal's output. It returns `Ok(0)` at EOF.
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>>;
    /// Process id of the terminal's root process.
    fn pid(&self) -> u32;
    /// Wait until every write and resize queued before this call has
    /// finished (C13 takeover barrier). True when the queue drained in time.
    fn barrier(&self) -> bool {
        true
    }
    /// Write `data` only while `fence` is the terminal's current run and
    /// control epoch (C13). A chunk for an older one is refused with
    /// [`StaleChunk`]. Terminals without a command boundary just write.
    fn write_fenced(&self, data: &[u8], fence: &ChunkFence) -> std::io::Result<()> {
        let _ = fence;
        self.write(data)
    }
    /// Make `(run_id, control_epoch)` current once everything queued before
    /// it has landed (C13 takeover). True when the queue drained in time.
    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        let _ = (run_id, control_epoch);
        self.barrier()
    }
    /// Every write to the terminal and what became of it, for a test that
    /// waits for one in vain. Only a ConPTY says.
    #[cfg(all(test, windows))]
    fn writes(&self) -> String {
        String::new()
    }
}

/// Shared handle to an agent's terminal, cheap to clone out of the session lock.
pub type Pty = Arc<dyn PtyHandle>;

mod command_boundary;
pub use command_boundary::{ChunkFence, FencedPty, PartialWrite, RevocablePty, StaleChunk};

/// Unix PTY master.
#[cfg(unix)]
struct UnixPty {
    master: Arc<OwnedFd>,
    pid: u32,
}

#[cfg(unix)]
impl PtyHandle for UnixPty {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        let fd = self.master.as_raw_fd();
        let mut offset = 0;
        while offset < data.len() {
            let n = unsafe {
                libc::write(fd, data[offset..].as_ptr() as *const _, data.len() - offset)
            };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue; // EINTR — retry
                }
                return Err(err);
            }
            offset += n as usize;
        }
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        let winsize = nix::pty::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let ret = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize) };
        if ret < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn size(&self) -> Option<(u16, u16)> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } == 0;
        ok.then_some((ws.ws_col, ws.ws_row))
    }

    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        // Holding the Arc keeps the master open for the reader's lifetime.
        Ok(Box::new(FdReader(self.master.clone())))
    }

    fn pid(&self) -> u32 {
        self.pid
    }
}

#[cfg(unix)]
struct FdReader(Arc<OwnedFd>);

#[cfg(unix)]
impl std::io::Read for FdReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
        if n < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

/// A new PTY pair whose two fds are close-on-exec from the moment they exist.
#[cfg(unix)]
struct PtyPair {
    master: OwnedFd,
    slave: OwnedFd,
}

/// Opens a PTY pair with both fds close-on-exec, atomically.
///
/// `openpty(3)` returns fds without `FD_CLOEXEC`. A child that another thread
/// starts with `std::process::Command` (git, a hook, a test's `sleep`) between
/// the open and the parent's drop of the slave then inherits the slave and
/// keeps the terminal open after the agent exits, so the output pump never
/// sees EOF and whatever waits on it hangs; it also inherits the master for
/// its whole life. Opening each fd with `O_CLOEXEC` leaves no such window.
/// The agent itself still gets the slave as fds 0–2: `dup2` clears the flag.
///
/// On Linux the slave is opened from the master with `TIOCGPTPEER`, as
/// glibc's `openpty` does: by path, `/dev/pts/N` can name another devpts
/// instance (or nothing) in a container whose `/dev/ptmx` and `/dev/pts` are
/// separate mounts. A kernel without it (before 4.13) opens it by path.
#[cfg(unix)]
fn open_pty() -> std::io::Result<PtyPair> {
    use std::os::fd::FromRawFd;

    let raw = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw` is a new fd that nothing else owns.
    let master = unsafe { OwnedFd::from_raw_fd(raw) };
    if unsafe { libc::grantpt(raw) } != 0 || unsafe { libc::unlockpt(raw) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[cfg(target_os = "linux")]
    {
        let peer = unsafe {
            libc::ioctl(
                raw,
                libc::TIOCGPTPEER,
                libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
            )
        };
        if peer >= 0 {
            // SAFETY: the ioctl returned a new fd that nothing else owns.
            let slave = unsafe { OwnedFd::from_raw_fd(peer) };
            return Ok(PtyPair { master, slave });
        }
    }
    let slave = open_slave_by_name(raw)?;
    Ok(PtyPair { master, slave })
}

/// Opens the slave of `master` by its `/dev/pts` path, close-on-exec (std
/// opens every file with `O_CLOEXEC`).
#[cfg(unix)]
fn open_slave_by_name(master: libc::c_int) -> std::io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    unsafe extern "C" {
        // glibc, musl and macOS (10.13.4+) all export it; the libc crate
        // declares it only for Linux.
        fn ptsname_r(fd: libc::c_int, buf: *mut libc::c_char, len: libc::size_t) -> libc::c_int;
    }

    let mut name = [0 as libc::c_char; 128];
    let failed = unsafe { ptsname_r(master, name.as_mut_ptr(), name.len()) };
    if failed != 0 {
        // glibc and musl return the error; macOS returns -1 and sets errno.
        return Err(if failed > 0 {
            std::io::Error::from_raw_os_error(failed)
        } else {
            std::io::Error::last_os_error()
        });
    }
    // SAFETY: ptsname_r wrote a NUL-terminated name into `name`.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(std::ffi::OsStr::from_bytes(name.to_bytes()))?;
    Ok(slave.into())
}

/// Drain `reader` into `buffer` until EOF or a read error (EINTR is retried).
fn pump_output(mut reader: Box<dyn std::io::Read + Send>, buffer: &OutputBuffer) {
    let mut tmp = [0u8; 4096];
    loop {
        match reader.read(&mut tmp) {
            Ok(0) => break, // EOF
            Ok(n) => buffer.write(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue, // EINTR — retry
            Err(_) => break,                                                   // Real error
        }
    }
}

/// Snapshot the system process tree as a parent→children map by running
/// `ps -ax -o pid,ppid`. Returns an empty map on failure (graceful
/// degradation — callers fall back to killpg-only behaviour).
///
/// Separating the snapshot from the walk allows multiple callers (e.g.
/// kill_all_sessions with N handles) to share a single `ps` invocation.
#[cfg(unix)]
pub(crate) async fn snapshot_process_tree() -> HashMap<i32, Vec<i32>> {
    // Linux: read /proc directly; busybox and minimal images lack BSD `ps -ax`.
    if let Ok(Some(tree)) = tokio::task::spawn_blocking(crate::os::proc_process_tree).await {
        return tree;
    }
    let output = tokio::process::Command::from(pu_core::process::command("ps"))
        .args(["-ax", "-o", "pid,ppid"])
        .output()
        .await;
    let Ok(output) = output else {
        return HashMap::new();
    };
    let Ok(stdout) = std::str::from_utf8(&output.stdout) else {
        return HashMap::new();
    };
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for line in stdout.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let pid = parts.next().and_then(|p| p.parse::<i32>().ok());
        let ppid = parts.next().and_then(|p| p.parse::<i32>().ok());
        if let (Some(pid), Some(ppid)) = (pid, ppid)
            && pid > 0
        {
            children.entry(ppid).or_default().push(pid);
        }
    }
    children
}

/// Walk `tree` (parent→children map) from `root_pid` and return all
/// descendant PIDs, excluding `root_pid` itself.
///
/// `killpg` only reaches processes whose PGID matches the session leader —
/// any process that called `setsid()` or `setpgid()` (e.g. an npm dev
/// server spawned with `detached: true`) creates its own process group and
/// escapes it. Traversing by PPID finds those processes so they can be
/// killed by PID directly. (Windows walks its own Toolhelp32 table, with
/// creation times, in `conpty`.)
#[cfg(unix)]
pub(crate) fn descendants_from_tree(tree: &HashMap<i32, Vec<i32>>, root_pid: i32) -> Vec<i32> {
    let mut result = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    while let Some(pid) = queue.pop_front() {
        if let Some(kids) = tree.get(&pid) {
            for &kid in kids {
                result.push(kid);
                queue.push_back(kid);
            }
        }
    }
    result
}

/// Fallback fd upper bound when sysconf(_SC_OPEN_MAX) fails or overflows i32.
#[cfg(unix)]
const FD_CLOSE_UPPER_BOUND: i32 = 10240;

/// Stop sequence: the longest the agent's quit keystrokes may take.
#[cfg(windows)]
const STOP_KEYSTROKE_BUDGET: Duration = Duration::from_secs(1);
/// Stop sequence: pause between Claude's two ^C (WIN-1.1 section 6).
#[cfg(windows)]
const CLAUDE_INTERRUPT_GAP: Duration = Duration::from_millis(300);
/// Stop sequence: how long to wait for the exit report after the job kill.
#[cfg(windows)]
const STOP_EXIT_REPORT_WAIT: Duration = Duration::from_millis(500);

/// A running agent to stop: its process group and its descendants, which may
/// have left the group or outlive the agent.
#[cfg(unix)]
type KillTarget = (Pid, Vec<ProcessIdentity>);

/// Whether `process` is still running: not ended, nor its pid reused.
#[cfg(unix)]
fn is_running(process: &ProcessIdentity) -> bool {
    process.is_alive() && !crate::os::is_zombie(process.pid() as i32)
}

/// Unix stop sequence: after SIGKILL, how long to wait for the exit report.
#[cfg(unix)]
const KILL_REPORT_WAIT: Duration = Duration::from_millis(100);

/// Unix stop sequence: how often to check on descendants that outlive their
/// agent during the grace period.
#[cfg(unix)]
const DESCENDANT_POLL: Duration = Duration::from_millis(20);

/// Wait until the agent's exit is reported or `deadline` passes. Returns
/// whether it exited.
pub(crate) async fn wait_for_exit(handle: &AgentHandle, deadline: tokio::time::Instant) -> bool {
    let mut rx = handle.exit_rx.clone();
    let _ = tokio::time::timeout_at(deadline, async {
        while rx.borrow_and_update().is_none() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    handle.exit_rx.borrow().is_some()
}

/// Stop a process tree known only by its root pid (an agent that outlived its
/// daemon). Blocks.
#[cfg(windows)]
pub(crate) fn stop_process_tree(pid: u32) {
    conpty::stop_process_tree(pid);
}

/// Stop what a process that has ended left running, given when it was
/// created. Blocks.
#[cfg(windows)]
pub(crate) fn stop_descendants(pid: u32, created: u64) {
    conpty::stop_descendants(pid, created);
}

#[cfg(windows)]
pub(crate) fn process_creation_time(process: std::os::windows::io::RawHandle) -> Option<u64> {
    conpty::creation_time(process as _)
}

/// The program and the rest of the command line for an agent started without
/// a pseudoconsole, quoted as the PTY host quotes it (`.cmd` shims included).
#[cfg(windows)]
pub(crate) fn windows_launch(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: &std::path::Path,
) -> std::io::Result<(std::path::PathBuf, String)> {
    conpty::launch_parts(command, args, env, cwd)
}

/// Locate a configured agent without executing it.
#[cfg(windows)]
pub(crate) fn windows_agent_program(
    command: &str,
    env: &[(String, String)],
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    conpty::resolve_program(command, env, Some(cwd)).ok()
}

/// A descendant held open, so its pid cannot be reused while it is watched.
#[cfg(windows)]
pub(crate) struct DescendantProbe {
    pub(crate) pid: u32,
    pub(crate) name: String,
    process: conpty::Process,
}

#[cfg(windows)]
impl DescendantProbe {
    pub(crate) fn is_alive(&self) -> bool {
        self.process.is_alive()
    }

    /// Whether the process is in `job`, or in any job when `job` is `None`.
    #[cfg(test)]
    pub(crate) fn is_in_job(&self, job: Option<std::os::windows::io::RawHandle>) -> Option<bool> {
        self.process
            .is_in_job(job.unwrap_or(std::ptr::null_mut()) as _)
    }
}

/// The live descendants of a process known by pid and creation time, which
/// may have exited already (Toolhelp32, by parent chain).
#[cfg(windows)]
pub(crate) fn descendants_of(pid: u32, created: Option<u64>) -> Vec<DescendantProbe> {
    conpty::named_descendants_of(pid, created)
        .into_iter()
        .map(|(process, name)| DescendantProbe {
            pid: process.pid,
            name,
            process,
        })
        .collect()
}

/// When a process was created (a FILETIME), to tell it from a later process
/// that reuses its pid.
#[cfg(windows)]
pub(crate) fn creation_time(process: std::os::windows::io::RawHandle) -> Option<u64> {
    conpty::creation_time(process as _)
}

/// The live descendants of `pid` (Toolhelp32, by parent chain).
#[cfg(all(test, windows))]
pub(crate) fn descendant_probes(pid: u32) -> Vec<DescendantProbe> {
    conpty::named_descendants(pid)
        .into_iter()
        .map(|(process, name)| DescendantProbe {
            pid: process.pid,
            name,
            process,
        })
        .collect()
}

/// Chunked-submit tuning: bytes per write (small enough to avoid TUI paste-mode).
const CHUNK_SIZE: usize = 8;
/// Chunked-submit tuning: delay between chunks to simulate typing (ms).
const CHUNK_DELAY_MS: u64 = 6;
/// Chunked-submit tuning: delay before sending Enter so the input widget can
/// process all buffered bytes (ms).
const PRE_SUBMIT_DELAY_MS: u64 = 180;

pub struct SpawnConfig {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    /// A run's cgroup leaf (`cgroup.procs`, open for writing): the child
    /// joins it before exec (C14, Linux). `None` everywhere else.
    pub cgroup_procs: Option<std::sync::Arc<std::fs::File>>,
    /// macOS: start the process responsible for itself, so the guardian
    /// follows everything it starts (C14 Rev 2.2.6): see
    /// [`crate::run_responsibility::disclaims`]. A spawn that asks for it
    /// fails rather than start without it. Ignored elsewhere.
    pub disclaim: bool,
    /// Give way to the rest of the machine: an agent, or a command one runs.
    /// A person's own shell keeps the normal priority.
    pub low_priority: bool,
}

/// Variables an agent never inherits from the daemon. A daemon started
/// inside a Claude Code shell carries its `NO_COLOR=1`, which strips the dim
/// placeholder the screen heuristics read, and its `CLAUDECODE` nesting
/// marker. Windows also strips more (WINAPP-007).
pub(crate) const AGENT_STRIPPED_ENV: [&str; 2] = ["NO_COLOR", "CLAUDECODE"];

impl SpawnConfig {
    /// A spawned session's PTY. The child forks from the daemon, so an
    /// agent's inherited markers must be unset, not just left out of `env`;
    /// a user terminal only drops the nesting marker. Whether it disclaims
    /// macOS responsibility follows who it is launched for, so no launch
    /// path can leave it at this computer's own default. `plain_shell`: a
    /// terminal with no command of its own, for a person to type in.
    pub(crate) fn for_launch(
        launch_type: &str,
        command: String,
        args: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
        launched_by: &pu_core::types::LaunchedBy,
        plain_shell: bool,
    ) -> Self {
        let env_remove = if launch_type == "terminal" {
            vec!["CLAUDECODE".into()]
        } else {
            AGENT_STRIPPED_ENV.map(String::from).to_vec()
        };
        Self {
            command,
            args,
            cwd,
            env,
            env_remove,
            cols: 120,
            rows: 40,
            cgroup_procs: None,
            disclaim: crate::run_responsibility::disclaims(launched_by),
            low_priority: !plain_shell,
        }
    }
}

pub struct AgentHandle {
    /// Owning initialized project, absent for standalone shells.
    pub project_root: Option<String>,
    pub cwd: String,
    pub name: String,
    pub agent_type: String,
    pub worktree_id: Option<String>,
    pub(crate) signal_launch_id: Option<String>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub pid: u32,
    pub output_buffer: Arc<OutputBuffer>,
    pub exit_rx: watch::Receiver<Option<i32>>,
    /// The agent draws a Claude-style input box, so text sent to it goes
    /// through screen-confirmed delivery (`crate::delivery`).
    pub screen_aware: bool,
    pty: Pty,
    /// The same terminal as `pty`, for the job and console stop steps.
    #[cfg(windows)]
    conpty: Arc<conpty::ConPty>,
}

impl AgentHandle {
    /// Clone the terminal handle for use outside the session lock.
    pub fn pty(&self) -> Pty {
        self.pty.clone()
    }

    /// Put `pty` in front of the agent's terminal (tests that watch writes).
    #[cfg(test)]
    pub(crate) fn set_pty(&mut self, pty: Pty) {
        self.pty = pty;
    }
}

pub struct ProcessState {
    pub exit_code: Option<i32>,
}

pub struct NativePtyHost;

impl Default for NativePtyHost {
    fn default() -> Self {
        Self::new()
    }
}

impl NativePtyHost {
    pub fn new() -> Self {
        Self
    }

    #[cfg(windows)]
    pub async fn spawn(&self, config: SpawnConfig) -> Result<AgentHandle, std::io::Error> {
        self.spawn_conpty(config, conpty::ProgramLookup::Agent)
            .await
    }

    /// Launch a user terminal with its normal command search rules.
    pub(crate) async fn spawn_terminal(
        &self,
        config: SpawnConfig,
    ) -> Result<AgentHandle, std::io::Error> {
        #[cfg(windows)]
        return self
            .spawn_conpty(config, conpty::ProgramLookup::Terminal)
            .await;
        #[cfg(unix)]
        self.spawn(config).await
    }

    #[cfg(windows)]
    async fn spawn_conpty(
        &self,
        config: SpawnConfig,
        lookup: conpty::ProgramLookup,
    ) -> Result<AgentHandle, std::io::Error> {
        let buffer = Arc::new(OutputBuffer::new());
        buffer.resize_terminal(config.rows, config.cols);
        let (exit_tx, exit_rx) = watch::channel(None);
        let cwd = config.cwd.clone();
        let read_buf = buffer.clone();
        let conpty =
            tokio::task::spawn_blocking(move || conpty::spawn(&config, read_buf, exit_tx, lookup))
                .await
                .map_err(std::io::Error::other)??;
        let pty = command_boundary::SerializedPty::wrap(conpty.clone())?;
        Ok(AgentHandle {
            project_root: None,
            cwd,
            name: "shell".into(),
            agent_type: "terminal".into(),
            worktree_id: None,
            signal_launch_id: None,
            started_at: chrono::Utc::now(),
            pid: pty.pid(),
            output_buffer: buffer,
            pty,
            conpty,
            exit_rx,
            screen_aware: false,
        })
    }

    #[cfg(unix)]
    pub async fn spawn(&self, config: SpawnConfig) -> Result<AgentHandle, std::io::Error> {
        let pty = open_pty()?;

        // Set initial window size
        let winsize = nix::pty::Winsize {
            ws_row: config.rows,
            ws_col: config.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let ret = unsafe { libc::ioctl(pty.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize) };
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }

        // Pre-allocate all CStrings BEFORE fork — child must not allocate
        // (another tokio worker thread may hold the allocator lock)
        let c_cmd = CString::new(config.command.as_str())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        let mut c_args: Vec<CString> = vec![c_cmd.clone()];
        for arg in &config.args {
            c_args.push(
                CString::new(arg.as_str())
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?,
            );
        }
        let c_cwd = CString::new(config.cwd.as_str())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        let c_env: Vec<(CString, CString)> = config
            .env
            .iter()
            .map(|(k, v)| {
                Ok((
                    CString::new(k.as_str())
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?,
                    CString::new(v.as_str())
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?,
                ))
            })
            .collect::<Result<Vec<_>, std::io::Error>>()?;
        let c_env_remove: Vec<CString> = config
            .env_remove
            .iter()
            .map(|k| {
                CString::new(k.as_str())
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
            })
            .collect::<Result<Vec<_>, std::io::Error>>()?;

        let cgroup_fd = config.cgroup_procs.as_ref().map(|file| file.as_raw_fd());
        // macOS: the agent replaces the child in place responsible for itself,
        // so the guardian can follow everything it starts (C14 Rev 2.2.6).
        // Prepared before the fork: the child allocates nothing.
        #[cfg(target_os = "macos")]
        let disclaim = if config.disclaim {
            let exec =
                crate::guardian::responsibility::DisclaimingExec::new().ok_or_else(|| {
                    std::io::Error::other(
                        "this macOS refused a spawn that disclaims responsibility, so the run \
                     could outlive the daemon",
                    )
                })?;
            Some((exec, crate::guardian::responsibility::Argv::new(&c_args)))
        } else {
            None
        };
        let (exit_tx, exit_rx) = watch::channel(None);

        let low_priority = config.low_priority;

        // Fork — safe because:
        // 1. All allocations (CStrings, env) are done above, before fork.
        // 2. Child only calls async-signal-safe libc functions before execvp.
        // 3. Child calls _exit(127) on exec failure (no unwinding).
        // posix_spawn cannot be used here because it doesn't support setsid,
        // TIOCSCTTY, or closing all fds > 2.
        match unsafe { unistd::fork() } {
            Ok(ForkResult::Child) => {
                // Child: only async-signal-safe operations from here.
                // No allocations, no drop of heap types, no Rust std::env calls.
                let slave_fd = pty.slave.as_raw_fd();

                unsafe {
                    // New session + controlling terminal
                    if libc::setsid() < 0 {
                        libc::_exit(1);
                    }
                    if libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0) < 0 {
                        libc::_exit(1);
                    }

                    // Join the run's cgroup leaf ("0" is the writer itself)
                    // before anything else can be started (C14).
                    if let Some(fd) = cgroup_fd
                        && libc::write(fd, b"0".as_ptr().cast(), 1) != 1
                    {
                        libc::_exit(125);
                    }
                    if low_priority {
                        crate::os::lower_priority();
                    }

                    // Dup slave fd to stdin/stdout/stderr
                    if libc::dup2(slave_fd, 0) < 0
                        || libc::dup2(slave_fd, 1) < 0
                        || libc::dup2(slave_fd, 2) < 0
                    {
                        libc::_exit(126);
                    }

                    // Close ALL fds >= 3 — prevents leaking master fd, epoll fds,
                    // other PTY fds, and tokio internals into the child.
                    let max_fd = libc::sysconf(libc::_SC_OPEN_MAX);
                    let upper = if max_fd > 3 && max_fd <= i32::MAX as libc::c_long {
                        core::cmp::min(max_fd as i32, FD_CLOSE_UPPER_BOUND)
                    } else {
                        FD_CLOSE_UPPER_BOUND
                    };
                    for fd in 3..upper {
                        libc::close(fd);
                    }

                    // Set cwd
                    if libc::chdir(c_cwd.as_ptr()) < 0 {
                        libc::_exit(1);
                    }

                    // Remove env vars (e.g. CLAUDECODE to avoid nested-session detection)
                    for k in &c_env_remove {
                        libc::unsetenv(k.as_ptr());
                    }

                    // Set env
                    for (k, v) in &c_env {
                        libc::setenv(k.as_ptr(), v.as_ptr(), 1);
                    }
                }

                // Become the agent, responsible for itself, in place; if the
                // spawn is refused, exec as before.
                #[cfg(target_os = "macos")]
                if let Some((exec, argv)) = &disclaim {
                    // SAFETY: `argv` is null-terminated over `c_args`, alive here.
                    unsafe { exec.exec(&c_cmd, argv.as_ptr()) };
                }
                // Exec (execvp is async-signal-safe)
                unistd::execvp(&c_cmd, &c_args).ok();
                unsafe { libc::_exit(127) };
            }
            Ok(ForkResult::Parent { child }) => {
                drop(pty.slave);
                let pid = child.as_raw() as u32;
                let buffer = Arc::new(OutputBuffer::new());
                buffer.resize_terminal(config.rows, config.cols);
                let master: Pty = Arc::new(UnixPty {
                    master: Arc::new(pty.master),
                    pid,
                });

                // Spawn reader task: master fd → output buffer
                let read_buf = buffer.clone();
                let reader = master.reader()?;
                tokio::task::spawn_blocking(move || pump_output(reader, &read_buf));
                // Every write and resize from here on goes through the agent's
                // command boundary (C13).
                let master = command_boundary::SerializedPty::wrap(master)?;

                // Spawn wait task: waitpid → exit channel
                let child_pid = child;
                tokio::spawn(async move {
                    let status = tokio::task::spawn_blocking(move || {
                        loop {
                            match waitpid(child_pid, Some(WaitPidFlag::WUNTRACED)) {
                                Ok(WaitStatus::Exited(_, code)) => return Some(code),
                                Ok(WaitStatus::Signaled(_, sig, _)) => {
                                    return Some(128 + sig as i32);
                                }
                                Ok(_) => continue,
                                Err(_) => return None,
                            }
                        }
                    })
                    .await
                    .ok()
                    .flatten();
                    exit_tx.send(status).ok();
                });

                Ok(AgentHandle {
                    project_root: None,
                    cwd: config.cwd.clone(),
                    name: "shell".into(),
                    agent_type: "terminal".into(),
                    worktree_id: None,
                    signal_launch_id: None,
                    started_at: chrono::Utc::now(),
                    pid,
                    output_buffer: buffer,
                    pty: master,
                    exit_rx,
                    screen_aware: false,
                })
            }
            Err(e) => Err(std::io::Error::other(e)),
        }
    }

    pub async fn check(&self, handle: &AgentHandle) -> Result<ProcessState, std::io::Error> {
        let exit_code = *handle.exit_rx.borrow();
        Ok(ProcessState { exit_code })
    }

    /// Stop an agent's whole tree: [`Self::kill_many`] of one.
    pub async fn kill(
        &self,
        handle: &AgentHandle,
        grace_period: Duration,
    ) -> Result<ProcessState, std::io::Error> {
        self.kill_many(&[handle], grace_period)
            .await
            .pop()
            .expect("one result per handle")
    }

    /// Stop several agents as one batch (PERF-AG-6): one process-tree
    /// snapshot for all of them, then every stop sequence at once, sharing
    /// one grace period. Results are in `handles` order.
    #[cfg(windows)]
    pub async fn kill_many(
        &self,
        handles: &[&AgentHandle],
        grace_period: Duration,
    ) -> Vec<Result<ProcessState, std::io::Error>> {
        let deadline = tokio::time::Instant::now() + grace_period;
        let consoles: Vec<_> = handles.iter().map(|h| h.conpty.clone()).collect();
        let snapshots = tokio::task::spawn_blocking(move || {
            let table = conpty::process_table();
            consoles
                .iter()
                .map(|c| c.descendants_in(&table))
                .collect::<Vec<_>>()
        })
        .await;
        let snapshots = match snapshots {
            Ok(snapshots) => snapshots,
            Err(e) => {
                return handles
                    .iter()
                    .map(|_| Err(std::io::Error::other(e.to_string())))
                    .collect();
            }
        };
        futures_util::future::join_all(
            handles
                .iter()
                .zip(snapshots)
                .map(|(handle, snapshot)| self.stop_tree(handle, snapshot, deadline)),
        )
        .await
    }

    /// One agent's stop sequence (PTY host contract): the agent's own quit
    /// keystrokes, then `ClosePseudoConsole` and a wait until `deadline`, then
    /// `TerminateJobObject(137)`, then a sweep of the descendants in
    /// `snapshot` that escaped the job. Console control events are never
    /// used: they leave a `.cmd` wrapper asking `Terminate batch job (Y/N)?`.
    #[cfg(windows)]
    async fn stop_tree(
        &self,
        handle: &AgentHandle,
        snapshot: Vec<conpty::Process>,
        deadline: tokio::time::Instant,
    ) -> Result<ProcessState, std::io::Error> {
        // 1. Keystrokes, at most 1 s. Claude needs two ^C (the first only shows
        // its exit hint); Codex gets exactly one, because a second reaches a
        // `.cmd` wrapper's cmd.exe and leaves it at a prompt.
        let keys_deadline = tokio::time::Instant::now() + STOP_KEYSTROKE_BUDGET;
        let interrupts = match handle.agent_type.as_str() {
            "claude" => 2,
            "codex" => 1,
            _ => 0,
        };
        for n in 0..interrupts {
            if handle.exit_rx.borrow().is_some() {
                break;
            }
            if n > 0 {
                let pause = tokio::time::Instant::now() + CLAUDE_INTERRUPT_GAP;
                if wait_for_exit(handle, pause.min(keys_deadline)).await {
                    break;
                }
            }
            self.write_to_pty(&handle.pty, b"\x03").await.ok();
        }
        if interrupts > 0 {
            wait_for_exit(handle, keys_deadline).await;
        }

        // 2. Close the pseudoconsole and give the tree the rest of the grace.
        let conpty = handle.conpty.clone();
        tokio::task::spawn_blocking(move || conpty.close_console())
            .await
            .map_err(std::io::Error::other)?;
        wait_for_exit(handle, deadline).await;

        // 3 and 4. End whatever is left, in the job and out of it.
        let conpty = handle.conpty.clone();
        tokio::task::spawn_blocking(move || {
            conpty.terminate_job();
            conpty.sweep(snapshot);
        })
        .await
        .map_err(std::io::Error::other)?;
        wait_for_exit(handle, tokio::time::Instant::now() + STOP_EXIT_REPORT_WAIT).await;
        self.check(handle).await
    }

    /// Hard-kill an agent's tree at once (`Engine::drop`, which cannot await):
    /// `TerminateJobObject(137)`, then `ClosePseudoConsole`.
    #[cfg(windows)]
    pub fn kill_now(&self, handle: &AgentHandle) {
        handle.conpty.terminate_job();
        handle.conpty.close_console();
    }

    /// Stop several agents as one batch (PERF-AG-6): one process-tree
    /// snapshot for all of them, then SIGTERM to every tree, one grace period
    /// shared by all, and SIGKILL for whatever is still running. Results are
    /// in `handles` order.
    #[cfg(unix)]
    pub async fn kill_many(
        &self,
        handles: &[&AgentHandle],
        grace_period: Duration,
    ) -> Vec<Result<ProcessState, std::io::Error>> {
        // Snapshot the full descendant trees before signalling. Any process
        // that called setsid()/setpgid() (e.g. an npm dev server) has a
        // different PGID and would escape killpg — those are killed by PID.
        let tree = snapshot_process_tree().await;
        let deadline = tokio::time::Instant::now() + grace_period;
        // An agent whose exit is already reported is left alone: its pid may
        // be reused by now, and must never lead to another process tree.
        let targets: Vec<std::io::Result<Option<KillTarget>>> = handles
            .iter()
            .map(|handle| {
                if handle.exit_rx.borrow().is_some() {
                    return Ok(None);
                }
                let raw_pid: i32 = handle.pid.try_into().map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, "PID out of i32 range")
                })?;
                let descendants = descendants_from_tree(&tree, raw_pid)
                    .into_iter()
                    .filter_map(|pid| ProcessIdentity::capture(pid as u32))
                    .collect();
                Ok(Some((Pid::from_raw(raw_pid), descendants)))
            })
            .collect();

        for (pid, descendants) in targets.iter().flatten().flatten() {
            // SIGTERM the whole process group (graceful shutdown). The child
            // setsid()'d at spawn, so its PID is also its PGID. Targeting the
            // group reaps grandchildren (e.g. vitest worker forks under a user
            // shell) that would otherwise be reparented to launchd and leak.
            signal::killpg(*pid, Signal::SIGTERM).ok();
            // SIGTERM any escaped descendants (separate process groups).
            for desc in descendants {
                unsafe {
                    libc::kill(desc.pid() as i32, libc::SIGTERM);
                }
            }
        }

        // Every tree is exiting at once; wait for their reports together, then
        // for descendants still shutting down after their agent.
        futures_util::future::join_all(handles.iter().map(|h| wait_for_exit(h, deadline))).await;
        while tokio::time::Instant::now() < deadline
            && targets
                .iter()
                .flatten()
                .flatten()
                .any(|(_, descendants)| descendants.iter().any(is_running))
        {
            tokio::time::sleep(DESCENDANT_POLL).await;
        }

        let mut forced = false;
        for (handle, target) in handles.iter().zip(&targets) {
            let Ok(Some((pid, descendants))) = target else {
                continue;
            };
            // Force kill the whole group, unless the agent has exited: its pid
            // may name another group by now.
            if handle.exit_rx.borrow().is_none() {
                forced = true;
                signal::killpg(*pid, Signal::SIGKILL).ok();
            }
            // Force kill the descendants left, also those that outlived their
            // agent, but never a process that reused a pid during the grace.
            for desc in descendants.iter().filter(|desc| is_running(desc)) {
                unsafe {
                    libc::kill(desc.pid() as i32, libc::SIGKILL);
                }
            }
        }
        if forced {
            let report = tokio::time::Instant::now() + KILL_REPORT_WAIT;
            futures_util::future::join_all(handles.iter().map(|h| wait_for_exit(h, report))).await;
        }

        handles
            .iter()
            .zip(targets)
            .map(|(handle, target)| {
                target.map(|_| ProcessState {
                    exit_code: *handle.exit_rx.borrow(),
                })
            })
            .collect()
    }

    pub async fn write_input(
        &self,
        handle: &AgentHandle,
        data: &[u8],
    ) -> Result<(), std::io::Error> {
        self.write_to_pty(&handle.pty, data).await
    }

    /// Write to a PTY directly (for use without holding a session lock).
    pub async fn write_to_pty(&self, pty: &Pty, data: &[u8]) -> Result<(), std::io::Error> {
        let pty = pty.clone();
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || pty.write(&data))
            .await
            .map_err(std::io::Error::other)?
    }

    /// Write data to a PTY in small chunks (simulating typing), without
    /// pressing Enter. Chunking avoids triggering TUI paste-mode detection.
    pub async fn write_chunked(&self, pty: &Pty, data: &[u8]) -> Result<(), std::io::Error> {
        let _perf = crate::perf::span("pty_type");
        for chunk in data.chunks(CHUNK_SIZE) {
            self.write_to_pty(pty, chunk).await?;
            tokio::time::sleep(Duration::from_millis(CHUNK_DELAY_MS)).await;
        }
        Ok(())
    }

    /// Write data in small chunks then submit with Enter (`\r`) after a fixed
    /// delay. Unconfirmed: it never checks what the TUI did with the bytes, so
    /// agents with a readable input box use `crate::delivery::deliver_prompt`.
    pub async fn write_chunked_submit(&self, pty: &Pty, data: &[u8]) -> Result<(), std::io::Error> {
        self.write_chunked(pty, data).await?;
        // Give the input widget time to process buffered bytes before submit.
        tokio::time::sleep(Duration::from_millis(PRE_SUBMIT_DELAY_MS)).await;
        self.write_to_pty(pty, b"\r").await
    }

    pub async fn resize(
        &self,
        handle: &AgentHandle,
        cols: u16,
        rows: u16,
    ) -> Result<(), std::io::Error> {
        self.resize_pty(&handle.pty, cols, rows).await
    }

    /// Resize a PTY directly (for use without holding a session lock).
    pub async fn resize_pty(&self, pty: &Pty, cols: u16, rows: u16) -> Result<(), std::io::Error> {
        let pty = pty.clone();
        tokio::task::spawn_blocking(move || pty.resize(cols, rows))
            .await
            .map_err(std::io::Error::other)?
    }
}

// These spawn real /bin binaries under a Unix PTY.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A child another thread starts while an agent's terminal is being set
    /// up must not inherit it: both ends are close-on-exec (the master's flag
    /// depends on the platform's `posix_openpt`), and once the agent side is
    /// closed, the terminal reports hang-up at once, so the output pump ends
    /// instead of reading forever (a 35-minute full-suite hang on macOS in
    /// `given_no_engine_state_should_spawn_as_before_without_run_fields`).
    #[test]
    fn given_a_child_started_while_a_terminal_opens_should_not_keep_it_open() {
        let pty = open_pty().unwrap();
        for (end, fd) in [("master", &pty.master), ("slave", &pty.slave)] {
            let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
            assert!(
                flags >= 0 && flags & libc::FD_CLOEXEC != 0,
                "the {end} is not close-on-exec"
            );
        }
        // The other thread's child lands between the open and the drop.
        let mut bystander = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        drop(pty.slave);

        let mut poll = libc::pollfd {
            fd: pty.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, 2000) };
        bystander.kill().ok();
        bystander.wait().ok();
        assert_eq!(ready, 1, "the terminal stayed open in the bystander");
        let mut byte = [0u8; 1];
        let n = unsafe { libc::read(poll.fd, byte.as_mut_ptr().cast(), 1) };
        assert!(n <= 0, "a closed terminal reads EOF or EIO, read {n}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawn_should_return_handle_with_pid() {
        // given
        let host = NativePtyHost::new();

        // when
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/echo".into(),
                args: vec!["hello".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // then
        assert!(handle.pid > 0);
        // Wait for process to complete
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    /// MESH-RUN.9: an agent and what it runs give way to the machine; the
    /// person's own shell doesn't.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_low_priority_spawn_should_raise_the_niceness_of_all_it_starts() {
        let host = NativePtyHost::new();
        let nice_of_a_child = |plain_shell| {
            let mut config = SpawnConfig::for_launch(
                "terminal",
                "/bin/sh".into(),
                vec!["-c".into(), "ps -o nice= -p $$; exit".into()],
                "/tmp".into(),
                vec![("PATH".into(), "/usr/bin:/bin".into())],
                &Default::default(),
                plain_shell,
            );
            config.disclaim = false;
            let host = &host;
            async move {
                let mut handle = host.spawn(config).await.unwrap();
                handle.exit_rx.wait_for(Option::is_some).await.unwrap();
                // The exit can be known before the last output is read.
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut output = String::new();
                while !output.ends_with('\n') && std::time::Instant::now() < deadline {
                    output = String::from_utf8(handle.output_buffer.read_all()).unwrap();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                output.trim().parse::<i32>().expect(&output)
            }
        };
        // SAFETY: a plain system call.
        let ours = unsafe { libc::getpriority(libc::PRIO_PROCESS as _, 0) };
        assert_eq!(nice_of_a_child(true).await, ours);
        assert_eq!(nice_of_a_child(false).await, ours.max(10));
    }

    #[test]
    fn given_an_agent_spawn_should_unset_the_markers_a_launching_claude_shell_leaks() {
        // given / when
        let spawn = |launch_type| {
            SpawnConfig::for_launch(
                launch_type,
                "claude".into(),
                vec![],
                "/tmp".into(),
                vec![],
                &Default::default(),
                false,
            )
            .env_remove
        };

        // then: agents lose both markers; a terminal keeps NO_COLOR
        assert_eq!(spawn("claude"), vec!["NO_COLOR", "CLAUDECODE"]);
        assert_eq!(spawn("terminal"), vec!["CLAUDECODE"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_env_remove_should_unset_a_variable_the_child_would_inherit() {
        // given: HOME is inherited from this process, never set by the config
        let host = NativePtyHost::new();

        // when
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "echo \"home=${HOME:-unset}\"".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec!["HOME".into()],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;

        // then
        let text = String::from_utf8_lossy(&handle.output_buffer.read_all()).into_owned();
        assert!(text.contains("home=unset"), "got: {text}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawned_echo_should_capture_output() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/echo".into(),
                args: vec!["hello_pty_test".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // Wait for output to be captured
        tokio::time::sleep(Duration::from_millis(500)).await;

        let output = handle.output_buffer.read_all();
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("hello_pty_test"),
            "expected output to contain 'hello_pty_test', got: {text}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawned_process_should_detect_exit() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/echo".into(),
                args: vec!["done".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // Wait for exit
        tokio::time::sleep(Duration::from_millis(500)).await;

        let state = host.check(&handle).await.unwrap();
        assert!(
            state.exit_code.is_some(),
            "expected exit code, process still running"
        );
        assert_eq!(state.exit_code.unwrap(), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_failing_command_should_capture_nonzero_exit() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "exit 42".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(500)).await;

        let state = host.check(&handle).await.unwrap();
        assert_eq!(state.exit_code, Some(42));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_running_process_should_kill_with_signal() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sleep".into(),
                args: vec!["60".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // Verify it's running
        tokio::time::sleep(Duration::from_millis(100)).await;
        let state = host.check(&handle).await.unwrap();
        assert!(state.exit_code.is_none(), "should still be running");

        // Kill it
        let exit = host.kill(&handle, Duration::from_secs(2)).await.unwrap();
        assert!(exit.exit_code.is_some(), "should have exited after kill");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawned_process_should_write_input() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/cat".into(),
                args: vec![],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // Write input to cat, which should echo it back
        host.write_input(&handle, b"test_input\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let output = handle.output_buffer.read_all();
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("test_input"),
            "expected echoed input, got: {text}"
        );

        // Clean up
        host.kill(&handle, Duration::from_secs(1)).await.ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_spawned_process_should_resize() {
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sleep".into(),
                args: vec!["5".into()],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // Resize should not error
        let result = host.resize(&handle, 120, 40).await;
        assert!(result.is_ok());

        host.kill(&handle, Duration::from_secs(1)).await.ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_chunked_submit_should_deliver_text_and_enter() {
        // given — a cat process that echoes input
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/cat".into(),
                args: vec![],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // when — send text via chunked submit (simulates `pu send agent "text"`)
        host.write_chunked_submit(&handle.pty, b"hello_chunked")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;

        // then — output should contain the text (echoed by cat)
        let output = handle.output_buffer.read_all();
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("hello_chunked"),
            "expected echoed text, got: {text}"
        );
        // The Enter (\r) should also have been delivered (cat echoes it as \r\n)
        assert!(
            text.contains('\r') || text.contains('\n'),
            "expected newline from Enter submission, got: {text}"
        );

        host.kill(&handle, Duration::from_secs(1)).await.ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_chunked_submit_with_empty_data_should_send_only_enter() {
        // given — a cat process
        let host = NativePtyHost::new();
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/cat".into(),
                args: vec![],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        // when — chunked submit with empty data (just Enter)
        host.write_chunked_submit(&handle.pty, b"").await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;

        // then — should not error (Enter is still sent)
        let output = handle.output_buffer.read_all();
        let text = String::from_utf8_lossy(&output);
        // cat echoes the \r as a newline
        assert!(
            text.contains('\r') || text.contains('\n'),
            "expected newline from Enter, got bytes: {output:?}"
        );

        host.kill(&handle, Duration::from_secs(1)).await.ok();
    }

    fn shell(script: &str) -> SpawnConfig {
        SpawnConfig {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: "/tmp".into(),
            env: vec![],
            env_remove: vec![],
            cols: 80,
            rows: 24,
            cgroup_procs: None,
            disclaim: false,
            low_priority: false,
        }
    }

    async fn wait_for_output(handle: &AgentHandle, marker: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !String::from_utf8_lossy(&handle.output_buffer.read_all()).contains(marker) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("agent printed its marker");
    }

    /// PERF-AG-6: five agents stop and report together, not one after another.
    #[tokio::test(flavor = "current_thread")]
    async fn given_five_agents_to_kill_should_have_all_exited_and_reported_quickly() {
        let host = NativePtyHost::new();
        let mut handles = Vec::new();
        for _ in 0..5 {
            let handle = host
                .spawn(shell("echo ready; exec /bin/sleep 60"))
                .await
                .unwrap();
            wait_for_output(&handle, "ready").await;
            handles.push(handle);
        }
        let started = std::time::Instant::now();
        let states = host
            .kill_many(&handles.iter().collect::<Vec<_>>(), Duration::from_secs(5))
            .await;
        let elapsed = started.elapsed();
        assert_eq!(states.len(), 5);
        for state in states {
            assert!(state.unwrap().exit_code.is_some());
        }
        assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    }

    /// An agent whose exit was already reported is not signalled again (its
    /// pid may belong to another process by now); it reports its own exit.
    #[tokio::test(flavor = "current_thread")]
    async fn given_an_agent_that_already_exited_should_report_its_exit_without_signalling() {
        let host = NativePtyHost::new();
        let exited = host.spawn(shell("exit 7")).await.unwrap();
        assert!(
            wait_for_exit(
                &exited,
                tokio::time::Instant::now() + Duration::from_secs(10)
            )
            .await
        );
        let running = host
            .spawn(shell("echo ready; exec /bin/sleep 60"))
            .await
            .unwrap();
        wait_for_output(&running, "ready").await;

        let states = host
            .kill_many(&[&exited, &running], Duration::from_secs(5))
            .await;

        assert_eq!(states[0].as_ref().unwrap().exit_code, Some(7));
        assert!(states[1].as_ref().unwrap().exit_code.is_some());
    }

    /// Agents that ignore SIGTERM share one grace period, then get SIGKILL.
    #[tokio::test(flavor = "current_thread")]
    async fn given_five_agents_ignoring_sigterm_should_force_kill_them_after_one_shared_grace() {
        let host = NativePtyHost::new();
        let mut handles = Vec::new();
        for _ in 0..5 {
            let handle = host
                .spawn(shell("trap '' TERM; echo ready; while :; do sleep 1; done"))
                .await
                .unwrap();
            wait_for_output(&handle, "ready").await;
            handles.push(handle);
        }
        let grace = Duration::from_millis(500);
        let started = std::time::Instant::now();
        let states = host
            .kill_many(&handles.iter().collect::<Vec<_>>(), grace)
            .await;
        let elapsed = started.elapsed();
        for state in states {
            assert!(state.unwrap().exit_code.is_some());
        }
        // Still alive through the grace, then force-killed together.
        assert!(elapsed >= grace, "{elapsed:?}");
        assert!(elapsed < grace * 3, "{elapsed:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_a_batch_kill_should_reap_each_agents_setsid_escaped_descendants() {
        let host = NativePtyHost::new();
        let dir = tempfile::tempdir().unwrap();
        let mut handles = Vec::new();
        let mut files = Vec::new();
        for n in 0..2 {
            let path = dir.path().join(format!("escaped-{n}"));
            let handle = host
                .spawn(shell(&format!(
                    r#"perl -MPOSIX -e 'POSIX::setsid(); open my $f, q(>), q({}); print $f $$; close $f; sleep 300' & wait"#,
                    path.display()
                )))
                .await
                .unwrap();
            handles.push(handle);
            files.push(path);
        }
        let mut escaped = Vec::new();
        for path in &files {
            let pid = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(pid) = std::fs::read_to_string(path)
                        .unwrap_or_default()
                        .trim()
                        .parse::<i32>()
                    {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("escaped child recorded its pid");
            assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
            escaped.push(pid);
        }

        host.kill_many(&handles.iter().collect::<Vec<_>>(), Duration::from_secs(2))
            .await;
        tokio::time::sleep(Duration::from_millis(200)).await;

        for pid in escaped {
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "escaped {pid} survived");
        }
    }

    /// Start an agent that exits on SIGTERM with one perl child per script in
    /// the background. Returns it and the children's pids, each recorded once
    /// its script has run.
    async fn agent_with_children(
        host: &NativePtyHost,
        dir: &std::path::Path,
        scripts: &[&str],
    ) -> (AgentHandle, Vec<i32>) {
        let files: Vec<_> = (0..scripts.len())
            .map(|n| dir.join(format!("pid-{n}")))
            .collect();
        let children: String = scripts
            .iter()
            .zip(&files)
            .map(|(script, file)| {
                format!(
                    "perl -MPOSIX -e '$SIG{{HUP}} = q(IGNORE); {script}; open my $f, q(>), q({}); print $f $$; close $f; sleep 60' & ",
                    file.display()
                )
            })
            .collect();
        let handle = host
            .spawn(shell(&format!("{children} wait")))
            .await
            .unwrap();
        let mut pids = Vec::new();
        for file in &files {
            let pid = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let text = std::fs::read_to_string(file).unwrap_or_default();
                    if let Ok(pid) = text.parse::<i32>() {
                        return pid;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("child recorded its pid");
            pids.push(pid);
        }
        (handle, pids)
    }

    /// The agent exits at once on SIGTERM; its children, in its process group
    /// and out of it, ignore the signal.
    #[tokio::test(flavor = "current_thread")]
    async fn given_descendants_that_outlive_their_agent_should_force_kill_them_after_the_grace() {
        let host = NativePtyHost::new();
        let dir = tempfile::tempdir().unwrap();
        let (handle, pids) = agent_with_children(
            &host,
            dir.path(),
            &[
                "$SIG{TERM} = q(IGNORE)",
                "$SIG{TERM} = q(IGNORE); POSIX::setsid()",
            ],
        )
        .await;

        let state = host
            .kill(&handle, Duration::from_millis(500))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert!(state.exit_code.is_some());
        let survivors: Vec<i32> = pids
            .into_iter()
            .filter(|&pid| unsafe { libc::kill(pid, 0) } == 0)
            .collect();
        for &pid in &survivors {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(survivors.is_empty(), "{survivors:?} survived");
    }

    /// What the daemon starts because an agent asked, such as the simulator
    /// engines behind `pu sim open`, is the daemon's child, not the agent's.
    #[tokio::test(flavor = "current_thread")]
    async fn given_an_engine_the_daemon_started_should_outlive_the_agent_that_asked_for_it() {
        let host = NativePtyHost::new();
        let dir = tempfile::tempdir().unwrap();
        let asked = dir.path().join("asked");
        let handle = host
            .spawn(shell(&format!(
                "touch '{}'; sleep 60 & wait",
                asked.display()
            )))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !asked.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the agent asked");
        let mut engine = tokio::process::Command::from(pu_core::process::command("/bin/sleep"))
            .arg("60")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        host.kill(&handle, Duration::from_millis(500))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        assert!(handle.exit_rx.borrow().is_some());
        assert!(
            engine.try_wait().unwrap().is_none(),
            "the engine was killed"
        );
    }

    /// A child that is still shutting down when its agent has exited keeps the
    /// rest of the grace period.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_descendant_that_shuts_down_after_its_agent_should_let_it_finish() {
        let host = NativePtyHost::new();
        let dir = tempfile::tempdir().unwrap();
        let done = dir.path().join("done");
        let script = format!(
            "$SIG{{TERM}} = sub {{ select(undef, undef, undef, 0.3); open my $d, q(>), q({}); close $d; exit }}",
            done.display()
        );
        let (handle, _) = agent_with_children(&host, dir.path(), &[&script]).await;

        let started = std::time::Instant::now();
        host.kill(&handle, Duration::from_secs(10)).await.unwrap();

        assert!(done.exists(), "the child was cut off");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_killed_agent_should_reap_grandchildren() {
        let host = NativePtyHost::new();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let path = tmp.path().to_string_lossy().into_owned();

        // Shell that backgrounds a long sleep, records its PID, then waits.
        // The sleep is a grandchild of the kill target — under the old single-PID
        // kill it would orphan to launchd; under killpg it should be reaped.
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), format!("sleep 300 & echo $! > {path}; wait")],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        let mut grandchild_pid: i32 = 0;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Ok(s) = std::fs::read_to_string(&path)
                && let Ok(pid) = s.trim().parse::<i32>()
                && pid > 0
            {
                grandchild_pid = pid;
                break;
            }
        }
        assert!(grandchild_pid > 0, "grandchild PID was not recorded");

        let alive_before = unsafe { libc::kill(grandchild_pid, 0) };
        assert_eq!(alive_before, 0, "grandchild should be alive before kill");

        host.kill(&handle, Duration::from_secs(2)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        let alive_after = unsafe { libc::kill(grandchild_pid, 0) };
        assert_ne!(
            alive_after, 0,
            "grandchild PID {grandchild_pid} should be dead after group kill"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_killed_agent_should_reap_setsid_escaped_descendants() {
        // Simulates an npm dev server: a descendant that called setsid() and is
        // therefore in its own process group, escaping killpg. The tree-walk kill
        // should still find and terminate it by PID.
        let host = NativePtyHost::new();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let path = tmp.path().to_string_lossy().into_owned();

        // Shell that backgrounds a perl process which immediately calls setsid()
        // (escaping the agent's process group), records its PID, then sleeps.
        // The shell stays alive via `wait` so perl remains its child in the ppid
        // tree long enough for the kill's snapshot to find it.
        let handle = host
            .spawn(SpawnConfig {
                command: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        r#"perl -MPOSIX -e 'POSIX::setsid(); open my $f, q(>), q({path}); print $f $$; close $f; sleep 300' & wait"#,
                        path = path
                    ),
                ],
                cwd: "/tmp".into(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();

        let mut escaped_pid: i32 = 0;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Ok(s) = std::fs::read_to_string(&path)
                && let Ok(pid) = s.trim().parse::<i32>()
                && pid > 0
            {
                escaped_pid = pid;
                break;
            }
        }
        assert!(escaped_pid > 0, "escaped child PID was not recorded");

        // Confirm it escaped to its own process group.
        let escaped_pgid = unsafe { libc::getpgid(escaped_pid) };
        assert_ne!(
            escaped_pgid, handle.pid as libc::pid_t,
            "escaped child should be in a different process group than the agent"
        );

        let alive_before = unsafe { libc::kill(escaped_pid, 0) };
        assert_eq!(alive_before, 0, "escaped child should be alive before kill");

        host.kill(&handle, Duration::from_secs(2)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        let alive_after = unsafe { libc::kill(escaped_pid, 0) };
        assert_ne!(
            alive_after, 0,
            "escaped child PID {escaped_pid} should be dead after tree-walk kill"
        );
    }
}

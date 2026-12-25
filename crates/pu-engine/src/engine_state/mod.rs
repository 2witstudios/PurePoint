//! Durable engine state (MESH-STATE, contract C11; D-H28).
//!
//! One SQLite database per daemon socket, `<socket dir>/state/<socket
//! name>/engine.db` ([`state_dir_for_socket`]), in WAL mode with
//! `synchronous=FULL`, held under an exclusive lock for the daemon's life, so
//! two daemons never share or reconcile each other's runs (C15 Rev 2.2.7). The
//! file is `0600` in a `0700` directory, and both are checked for owner, mode
//! and type before use. Every read and write goes
//! through one state task (a dedicated thread that owns the connection), so
//! reserving capacity, recording an operation and recording its run always
//! commit together or not at all. Migrations only move forward.
//!
//! Project manifests stay the source of truth for project-visible agent
//! metadata; this database is the source of truth for control, runs and
//! operations.

mod operations;
mod owned;
pub mod process_identity;
mod reconcile;
mod runs;
mod schema;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

pub use operations::{OpBegin, OpState, Operation};
pub use process_identity::ProcessIdentity;
pub use reconcile::{ReconcileReport, RunSweeper, SweepOutcome, WorktreeOutcome};
pub use runs::{AgentControl, CurrentRun, Launch, LaunchAccepted, RunRecord, RunStage};

/// Every process of a run inherits its run ID (C14).
pub const RUN_ID_ENV: &str = "PU_RUN_ID";

/// `Error` codes for the new failure modes (C15). Strings, no protocol bump.
pub mod codes {
    pub const CAPACITY: &str = "CAPACITY";
    pub const OP_CONFLICT: &str = "OP_CONFLICT";
    /// A write in an operation window that is closed or unknown (Rev 2.2.1).
    pub const OP_WINDOW_CLOSED: &str = "OP_WINDOW_CLOSED";
    pub const STALE_EPOCH: &str = "STALE_EPOCH";
    pub const STALE_RUN: &str = "STALE_RUN";
    pub const STALE_WRITER: &str = "STALE_WRITER";
    pub const STALE_REVISION: &str = "STALE_REVISION";
    pub const SEQ_GAP: &str = "SEQ_GAP";
    pub const SEQ_CONFLICT: &str = "SEQ_CONFLICT";
    pub const GUARDIAN_DOWN: &str = "GUARDIAN_DOWN";
    /// The caller's mesh certificate is revoked (C20).
    pub const REVOKED: &str = "REVOKED";
    /// No common peer protocol version (C25).
    pub const PEER_VERSION: &str = "PEER_VERSION";
    /// A mesh limit was hit; retry after a backoff (C25).
    pub const PEER_BUSY: &str = "PEER_BUSY";
    /// No candidate address completed a handshake (C25).
    pub const PEER_UNREACHABLE: &str = "PEER_UNREACHABLE";
    /// The connection to a peer was lost after a request went out and before
    /// its answer came: the peer may have carried it out (MESH-ISSUE.106).
    pub const ANSWER_LOST: &str = "ANSWER_LOST";
    /// The peer is not the member expected (C25).
    pub const PEER_IDENTITY: &str = "PEER_IDENTITY";
    /// The machine called has no policy that lists the caller yet (V9).
    pub const NOT_IN_ROSTER: &str = "NOT_IN_ROSTER";
    /// A mesh certificate expired (C25).
    pub const CERT_EXPIRED: &str = "CERT_EXPIRED";
    /// This computer is not in a mesh: no listener, no route (C25).
    pub const NOT_IN_MESH: &str = "NOT_IN_MESH";
    /// No link to the hub; only hub-directed requests answer it (C37 Rev
    /// 2.7 ruling 8).
    pub const HUB_UNREACHABLE: &str = "HUB_UNREACHABLE";
    /// Hub traffic at a computer the policy in force doesn't name (C37).
    pub const NOT_THE_HUB: &str = "NOT_THE_HUB";
    /// A `MeshUngrant { exact }` whose grant is not in the policy (Rev
    /// 2.8.4 ruling 19): the client refreshes.
    pub const MESH_GRANT_NOT_FOUND: &str = "MESH_GRANT_NOT_FOUND";
    /// A wake for a member that never published an interface (C51).
    pub const NO_WAKE_ADDRESS: &str = "NO_WAKE_ADDRESS";
    /// No online computer (or not the one named) is on the member's
    /// network (C51).
    pub const NOT_ON_LAN: &str = "NOT_ON_LAN";
    /// Neither a desktop app nor the release installer can update this
    /// daemon, or not to the version asked for (C51).
    pub const UPDATE_UNSUPPORTED: &str = "UPDATE_UNSUPPORTED";
    /// The desktop app reported an update that isn't running (C51): it
    /// stops installing it.
    pub const UPDATE_OVER: &str = "UPDATE_OVER";
    /// Removing an admin takes the paper recovery key (MESH-ISSUE.23).
    pub const RECOVERY_KEY_NEEDED: &str = "RECOVERY_KEY_NEEDED";
    // Making a machine an admin (plan A27).
    /// Only a founding admin adds one.
    pub const FOUNDING_ADMIN_NEEDED: &str = "FOUNDING_ADMIN_NEEDED";
    /// Machines too old to read added admins.
    pub const MACHINES_NEED_UPDATE: &str = "MACHINES_NEED_UPDATE";
    /// Machines that didn't say in time whether they can.
    pub const MACHINES_UNREACHABLE: &str = "MACHINES_UNREACHABLE";
    /// The joining machine or device is too old for this mesh.
    pub const JOINER_NEEDS_UPDATE: &str = "JOINER_NEEDS_UPDATE";
    /// The recovery key was given without saying, for exactly the other
    /// admins, whether each stays one (plan A26).
    pub const CONFIRM_ADMINS: &str = "CONFIRM_ADMINS";
    /// This admin still waits for the root key.
    pub const NO_ROOT_KEY: &str = "NO_ROOT_KEY";
    /// As many admins were added as may be.
    pub const ADMIN_LIMIT: &str = "ADMIN_LIMIT";
    /// A founding admin has to sign the next policy.
    pub const POLICY_TOO_LARGE: &str = "POLICY_TOO_LARGE";
    /// What was given is no recovery key: a typo, most likely.
    pub const RECOVERY_KEY_INVALID: &str = "RECOVERY_KEY_INVALID";
    /// A recovery key, but another mesh's.
    pub const RECOVERY_KEY_OTHER_MESH: &str = "RECOVERY_KEY_OTHER_MESH";
    /// The hub has newer changes to the mesh, which haven't arrived here.
    pub const RECOVERY_KEY_BEHIND: &str = "RECOVERY_KEY_BEHIND";
    /// The same, for making a machine an admin: no recovery key is involved.
    pub const HUB_AHEAD: &str = "HUB_AHEAD";
    /// The wake packets could not be sent from this computer (C51).
    pub const WAKE_FAILED: &str = "WAKE_FAILED";
}

/// Limits from C15 that the state layer enforces, read from daemon config
/// ([`Limits::configured`], C15 Rev 2.2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Live runs per worker; a launch beyond this gets `CAPACITY`.
    pub max_runs: u32,
    /// How long an operation window stays open.
    pub op_window: Duration,
    /// How long a finished operation's receipt is kept.
    pub receipt_ttl: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_runs: 32,
            op_window: Duration::from_secs(24 * 60 * 60),
            receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

impl Limits {
    /// The limits this daemon starts with: the machine's `daemonLimits`
    /// setting over the defaults (C15 Rev 2.2.7).
    pub fn configured() -> Self {
        match pu_core::config::load_global_agent_settings() {
            Ok(settings) => Self::from_settings(&settings.daemon_limits),
            Err(error) => {
                tracing::warn!(%error, "could not read daemon limits; using the defaults");
                Self::default()
            }
        }
    }

    /// `settings` over the defaults; a zero is ignored.
    pub fn from_settings(settings: &pu_core::config::DaemonLimits) -> Self {
        let defaults = Self::default();
        let secs = |value: Option<u64>, default: Duration| {
            value
                .filter(|&secs| secs > 0)
                .map_or(default, Duration::from_secs)
        };
        Self {
            max_runs: settings
                .max_runs
                .filter(|&runs| runs > 0)
                .unwrap_or(defaults.max_runs),
            op_window: secs(settings.op_window_secs, defaults.op_window),
            receipt_ttl: secs(settings.receipt_ttl_secs, defaults.receipt_ttl),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("engine state: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine state database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("engine state database: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "engine state database {path} has schema {found}, newer than this daemon's {known}; \
         run a newer pu-engine"
    )]
    NewerSchema {
        path: PathBuf,
        found: i64,
        known: i64,
    },
    #[error("engine state {0} is held by another daemon")]
    Locked(PathBuf),
    #[error("no capacity: {live} of {max} runs are live")]
    Capacity { live: u32, max: u32 },
    #[error("operation {op_id} was already used with a different request")]
    OpConflict { op_id: String },
    #[error("operation window {window_id} is closed or unknown")]
    WindowClosed { window_id: String },
    #[error("unknown run {0}")]
    UnknownRun(String),
    #[error("run {run_id} is {from}; it cannot become {to}")]
    Transition {
        run_id: String,
        from: RunStage,
        to: RunStage,
    },
    #[error("engine state task stopped")]
    Closed,
}

impl StateError {
    /// The wire `Error` code for failures a caller can act on, if any.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Capacity { .. } => Some(codes::CAPACITY),
            // A write in a closed window is a conflict with the receiver's
            // record, whether or not its receipt is still kept.
            Self::OpConflict { .. } => Some(codes::OP_CONFLICT),
            Self::WindowClosed { .. } => Some(codes::OP_WINDOW_CLOSED),
            _ => None,
        }
    }
}

/// The daemon start this database row describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incarnation {
    /// `i-` + 16 lowercase base32 characters, new on every start.
    pub incarnation_id: String,
    pub started_at: i64,
    pub pid: u32,
    pub guardian_pid: Option<u32>,
    pub lifetime_mechanism: String,
}

/// A fresh random ID: `prefix` + `-` + 16 lowercase base32 characters (80 bits).
pub fn new_id(prefix: &str) -> String {
    let bytes: [u8; 10] = rand::random();
    format!("{prefix}-{}", pu_core::identity::base32_lower(&bytes))
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// The handle to the state task. Clones share the one task and connection.
#[derive(Clone)]
pub struct EngineState {
    /// Failures a test asks for.
    #[cfg(test)]
    pub(crate) faults: std::sync::Arc<Faults>,
    jobs: mpsc::Sender<Job>,
    incarnation: std::sync::Arc<Incarnation>,
    limits: Limits,
    path: std::sync::Arc<PathBuf>,
    /// The exclusive lock on `engine.db.lock`, released with the last handle.
    lock: std::sync::Arc<StateLock>,
}

/// The held `engine.db.lock`. Dropping it unlocks explicitly: a child forked
/// elsewhere in the process and not yet exec'd shares the open file, and
/// closing our descriptor alone would leave the lock held through it.
struct StateLock(std::fs::File);

impl StateLock {
    fn unlock(&self) {
        if let Err(error) = fs4::FileExt::unlock(&self.0) {
            tracing::warn!("can't release the engine state lock: {error}");
        }
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        self.unlock();
    }
}

impl std::fmt::Debug for EngineState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineState")
            .field("path", &self.path)
            .field("incarnation", &self.incarnation.incarnation_id)
            .finish_non_exhaustive()
    }
}

/// Failures tests inject into the state layer.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Faults {
    /// The next `mark_running` fails as if the disk were full.
    pub(crate) mark_running: std::sync::atomic::AtomicBool,
    /// The next `begin_delivery` fails.
    pub(crate) begin_delivery: std::sync::atomic::AtomicBool,
    /// The next sequenced input stops after this many bytes.
    pub(crate) partial_input: std::sync::Mutex<Option<usize>>,
}

/// The engine state directory of the daemon on `socket`: `<socket
/// dir>/state/<socket file name>`. Each socket has its own (P0 gate C2).
pub fn state_dir_for_socket(socket: &Path) -> PathBuf {
    let dir = socket
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = socket
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "daemon".into());
    dir.join("state").join(name)
}

/// `<state dir>/engine.db`.
pub fn database_path(state_dir: &Path) -> PathBuf {
    state_dir.join("engine.db")
}

impl EngineState {
    /// Open (creating if needed) the database in `state_dir`, take its
    /// exclusive lock, migrate it forward and record a new incarnation for
    /// this daemon start. A database another live handle holds is refused
    /// with [`StateError::Locked`].
    pub fn open(
        state_dir: &Path,
        lifetime_mechanism: &str,
        guardian_pid: Option<u32>,
        limits: Limits,
    ) -> Result<Self, StateError> {
        Self::open_as(
            state_dir,
            new_id("i"),
            lifetime_mechanism,
            guardian_pid,
            limits,
        )
    }

    /// [`Self::open`] for an incarnation whose ID was chosen beforehand, so
    /// its lifetime mechanism can be set up before it is recorded (P0 gate C5).
    pub fn open_as(
        state_dir: &Path,
        incarnation_id: String,
        lifetime_mechanism: &str,
        guardian_pid: Option<u32>,
        limits: Limits,
    ) -> Result<Self, StateError> {
        let path = database_path(state_dir);
        let (mut conn, lock) = open_connection(&path)?;
        schema::migrate(&mut conn, &path)?;
        let incarnation = Incarnation {
            incarnation_id,
            started_at: now_ms(),
            pid: std::process::id(),
            guardian_pid,
            lifetime_mechanism: lifetime_mechanism.to_string(),
        };
        conn.execute(
            "INSERT INTO incarnations
                 (incarnation_id, started_at, pid, guardian_pid, lifetime_mechanism)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                incarnation.incarnation_id,
                incarnation.started_at,
                incarnation.pid,
                incarnation.guardian_pid,
                incarnation.lifetime_mechanism,
            ],
        )?;
        // Retention (C15): expired receipts and closed windows go at startup
        // and then daily, on the state thread between jobs (P0 gate C3).
        compact_logged(&conn);
        let (jobs, inbox) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("pu-engine-state".into())
            .spawn(move || {
                let mut next = std::time::Instant::now() + COMPACT_EVERY;
                loop {
                    let wait = next.saturating_duration_since(std::time::Instant::now());
                    match inbox.recv_timeout(wait) {
                        Ok(job) => job(&mut conn),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            compact_logged(&conn);
                            next = std::time::Instant::now() + COMPACT_EVERY;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;
        Ok(Self {
            #[cfg(test)]
            faults: Default::default(),
            jobs,
            incarnation: std::sync::Arc::new(incarnation),
            limits,
            path: std::sync::Arc::new(path),
            lock: std::sync::Arc::new(lock),
        })
    }

    /// Record the guardian watching this incarnation (C14).
    pub async fn set_guardian_pid(&self, pid: u32) -> Result<(), StateError> {
        let incarnation_id = self.incarnation.incarnation_id.clone();
        self.call(move |conn| {
            conn.execute(
                "UPDATE incarnations SET guardian_pid = ?2 WHERE incarnation_id = ?1",
                rusqlite::params![incarnation_id, pid],
            )?;
            Ok(())
        })
        .await
    }

    /// Every incarnation this state has recorded.
    pub async fn incarnation_ids(&self) -> Result<Vec<String>, StateError> {
        self.call(|conn| {
            let mut statement = conn.prepare("SELECT incarnation_id FROM incarnations")?;
            let ids = statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            Ok(ids)
        })
        .await
    }

    pub fn incarnation(&self) -> &Incarnation {
        &self.incarnation
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Let the next daemon open this state while handles to it remain. Only
    /// for a daemon about to exit or replace itself.
    pub fn release(&self) {
        self.lock.unlock();
    }

    /// Run `f` on the state task and wait for it without blocking the runtime.
    pub async fn call<R, F>(&self, f: F) -> Result<R, StateError>
    where
        R: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<R, StateError> + Send + 'static,
    {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.jobs
            .send(Box::new(move |conn| {
                let _ = reply.send(f(conn));
            }))
            .map_err(|_| StateError::Closed)?;
        answer.await.map_err(|_| StateError::Closed)?
    }

    /// Run `f` on the state task from synchronous code (startup, tests).
    /// Never call it from an async task: it blocks the thread until done.
    pub fn call_blocking<R, F>(&self, f: F) -> Result<R, StateError>
    where
        R: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<R, StateError> + Send + 'static,
    {
        let (reply, answer) = mpsc::sync_channel(1);
        self.jobs
            .send(Box::new(move |conn| {
                let _ = reply.send(f(conn));
            }))
            .map_err(|_| StateError::Closed)?;
        answer.recv().map_err(|_| StateError::Closed)?
    }
}

/// Open the database file, enforcing the C11 placement: a private `state`
/// directory owned by this user, and a private regular file (never a link).
/// How often the state thread compacts after startup.
const COMPACT_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

fn compact_logged(conn: &Connection) {
    match operations::compact(conn, now_ms()) {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "compacted expired operation receipts"),
        Err(error) => tracing::warn!(%error, "could not compact operation receipts"),
    }
}

fn open_connection(path: &Path) -> Result<(Connection, StateLock), StateError> {
    let dir = path.parent().expect("database path has a parent");
    pu_core::private_fs::create_private_dir(dir)?;
    // Refuses a directory another user owns or can reach.
    pu_core::private_fs::check_private(dir)?;
    // SQLite's NOFOLLOW refuses a link anywhere in the path (macOS `/var`,
    // a linked home), so resolve the checked directory once and refuse links
    // only from there on.
    let dir = pu_core::canon::canonicalize(dir)?;
    let path = &dir.join(path.file_name().expect("database path has a file name"));
    let lock_path = dir.join("engine.db.lock");
    let lock = match std::fs::symlink_metadata(&lock_path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not a regular file", lock_path.display()),
            )
            .into());
        }
        _ => pu_core::private_fs::open_private_file(&lock_path)?,
    };
    pu_core::private_fs::check_private_file(&lock, &lock_path)?;
    let lock = match fs4::FileExt::try_lock(&lock) {
        Ok(()) => StateLock(lock),
        Err(fs4::TryLockError::WouldBlock) => return Err(StateError::Locked(path.clone())),
        Err(fs4::TryLockError::Error(error)) => return Err(error.into()),
    };
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {}
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not a regular file", path.display()),
            )
            .into());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Created 0600 here so SQLite opens a private file; its `-wal` and
            // `-shm` companions take the database file's mode.
            match pu_core::private_fs::create_new_private_file(path) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    }
    let file = pu_core::private_fs::open_no_follow(path)?;
    pu_core::private_fs::check_private_file(&file, path)?;
    drop(file);
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(std::io::Error::other(format!(
            "{} refused WAL mode (got {mode})",
            path.display()
        ))
        .into());
    }
    conn.execute_batch(
        "PRAGMA synchronous=FULL;
         PRAGMA foreign_keys=ON;
         PRAGMA busy_timeout=5000;",
    )?;
    Ok((conn, lock))
}

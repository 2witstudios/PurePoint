//! One multiplexed relay per machine (MACH-013, WINAPP-013a): a long-lived
//! `ssh.exe … pu daemon proxy --mux` whose stdio carries every daemon connection to the
//! machine as a channel ([`pu_transport::mux`]). Without it each connection is its own SSH
//! login, and a network blip makes every stream log in at once, which trips sshd
//! `MaxStartups`, fail2ban and `ufw limit`.
//!
//! - [`registry`] holds one [`MuxSlot`] per machine id, shared by every connector for that
//!   machine (the daemon client's and the git host's), so the machine has one `ssh.exe`.
//! - A slot establishes its session on first use, one attempt at a time: callers that arrive
//!   while it is logging in wait for that attempt instead of starting their own.
//! - A session that ends (the relay's ping went unanswered, ssh exited, the link dropped) is
//!   dropped; the next use establishes a new one. The machine's probe is such a use, so the
//!   supervisor is what reconnects, and streams wait at the machine's gate meanwhile (MACH-014).
//! - A slot is for one SSH target: asked for a session to another host (the machine's
//!   `ssh_host` was edited), it ends the session it has and forgets what it learned, and an
//!   attempt still logging in to the old host is discarded when it finishes (MACH-013).
//! - A machine whose `pu` predates `--mux` (it exits 2 on the unknown flag before writing the
//!   hello) is remembered as [`RelayMode::PerConnection`] for [`UNSUPPORTED_RETRY`], and its
//!   connections fall back to one `ssh.exe` each (REQ-WINAPP-053).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use pu_transport::mux::{ClientConfig, HandshakeError, MuxClient};
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Child;

use super::client::DaemonError;

/// How long establishing a session may take: the ssh login plus the relay's hello.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a machine without `--mux` keeps the per-connection relay before `--mux` is tried
/// again (the user may have upgraded PurePoint there meanwhile).
pub const UNSUPPORTED_RETRY: Duration = Duration::from_secs(600);
/// How much of ssh's stderr a session keeps: enough for its reason to fail.
const STDERR_KEEP: usize = 16 * 1024;
/// How long a relay that failed its handshake gets to report its exit status.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// How long the stderr reader gets to finish after the relay exited.
const STDERR_WAIT: Duration = Duration::from_millis(500);

/// How a machine's daemon connections travel, as far as the app knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayMode {
    /// No session has been tried yet.
    Unknown,
    /// One `ssh.exe` per machine, every connection a channel.
    Mux,
    /// The machine's `pu` lacks `--mux`: one `ssh.exe` per connection.
    PerConnection,
}

/// A relay that could not complete the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeFailure {
    /// ssh's exit status, if it exited.
    pub code: Option<i32>,
    /// What it wrote to stderr (the last [`STDERR_KEEP`] bytes).
    pub stderr: String,
    /// No hello within [`HANDSHAKE_TIMEOUT`].
    pub timed_out: bool,
}

/// What asking a slot for its session gave.
#[derive(Clone)]
pub enum Session {
    /// A live session.
    Ready(MuxClient),
    /// The machine's `pu` has no `--mux`: use the per-connection relay.
    Unsupported,
    /// ssh or the relay failed before the hello: the machine is unreachable, `pu` is missing,
    /// or the login was refused. Classified by the caller from `code` and `stderr`.
    Failed(HandshakeFailure),
}

/// Whether a relay that never sent its hello is an old `pu` (fall back) rather than a failure.
/// An old `pu` rejects `--mux` as a usage error (clap exits 2, naming the argument); a relay
/// that started but spoke something else (exit 0 or 1 after a non-`PUMUX` line) is no mux
/// either. ssh failing (255), `pu` missing (127, 9009), a kill or a timeout are failures.
pub fn is_unsupported(handshake_said_unsupported: bool, code: Option<i32>, stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let rejected_flag = lower.contains("--mux")
        && (lower.contains("unexpected argument")
            || lower.contains("unrecognized")
            || lower.contains("found argument"));
    match code {
        Some(2) => true,
        // An early exit is an old `pu` only when it rejected the flag; a relay that started and
        // printed something other than the hello is one too. A shell that could not run `pu`
        // at all (PowerShell exits 1, "not recognized") is a failure the user must see.
        Some(0 | 1) => {
            rejected_flag || (handshake_said_unsupported && !stderr_says_missing(&lower))
        }
        _ => false,
    }
}

/// How long a failed attempt answers `open` callers that arrive after it, instead of each of
/// them logging in again; the supervisor's probe (`fresh`) ignores it.
pub const FAILURE_HOLD: Duration = Duration::from_secs(5);

/// The outcome of one attempt, shared by every caller that waited for it.
type Outcome = Result<Session, DaemonError>;

/// What waiters of an attempt get once the slot was invalidated under it.
fn stale_attempt() -> DaemonError {
    DaemonError::NotRunning("The machine's SSH host changed while connecting; try again".into())
}

/// stderr of a shell that found no `pu` to run.
fn stderr_says_missing(lower: &str) -> bool {
    lower.contains("not recognized")
        || lower.contains("not found")
        || lower.contains("no such file")
}

#[derive(Default)]
struct SlotState {
    client: Option<MuxClient>,
    unsupported_at: Option<Instant>,
    /// The last failed attempt and when it ended.
    failure: Option<(Instant, Outcome)>,
    /// The attempt in progress, if any: every caller waits on it.
    pending: Option<tokio::sync::watch::Receiver<Option<Outcome>>>,
    /// The SSH target everything above was learned from.
    host: Option<String>,
    /// Bumped whenever what the slot knows is thrown away: an attempt that began under an
    /// older generation is stale, and its outcome is neither stored nor handed out.
    generation: u64,
}

impl SlotState {
    /// Forget the session, the verdicts and the attempt in progress; the session to close.
    fn invalidate(&mut self) -> Option<MuxClient> {
        self.generation += 1;
        self.pending = None;
        self.unsupported_at = None;
        self.failure = None;
        self.client.take()
    }
}

/// One machine's multiplexed session.
#[derive(Default)]
pub struct MuxSlot {
    state: Mutex<SlotState>,
}

impl MuxSlot {
    /// How this machine's connections travel now.
    pub fn mode(&self) -> RelayMode {
        self.mode_at(Instant::now())
    }

    fn mode_at(&self, now: Instant) -> RelayMode {
        let state = self.lock();
        if state.client.as_ref().is_some_and(|c| !c.is_closed()) {
            RelayMode::Mux
        } else if state
            .unsupported_at
            .is_some_and(|at| now.duration_since(at) < UNSUPPORTED_RETRY)
        {
            RelayMode::PerConnection
        } else if state.unsupported_at.is_some() || state.client.is_some() {
            // A session existed (or the fallback expired): the next use tries `--mux` again.
            RelayMode::Mux
        } else {
            RelayMode::Unknown
        }
    }

    /// End the session and forget what was learned (the machine was removed). An attempt in
    /// progress is discarded when it finishes.
    pub fn reset(&self) {
        let client = {
            let mut state = self.lock();
            state.host = None;
            state.invalidate()
        };
        if let Some(client) = client {
            client.close();
        }
    }

    /// The live session to `host`, or the outcome of establishing one with `spawn` (which
    /// starts `ssh.exe` to `host` running the mux relay with stdin, stdout and stderr piped).
    ///
    /// A slot whose session (or attempt, or verdict) is for another host forgets it first: the
    /// machine's `ssh_host` changed, and nothing learned from the old host applies.
    ///
    /// The attempt runs on its own task, so a caller that stops waiting (a connect timeout)
    /// does not kill an ssh login halfway: the login finishes and the next caller finds its
    /// session. Callers that arrive while an attempt runs wait for that attempt and share its
    /// outcome. Unless `fresh`, a failed attempt also answers callers for [`FAILURE_HOLD`]
    /// after it ended, so a burst of opens behind a refused login makes no logins of its own.
    pub async fn session<F, Fut>(self: &Arc<Self>, host: &str, fresh: bool, spawn: F) -> Outcome
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Child, DaemonError>> + Send + 'static,
    {
        self.session_with(host, fresh, async move {
            match spawn().await {
                Ok(child) => establish(child).await,
                Err(error) => Err(error),
            }
        })
        .await
    }

    /// [`session`](Self::session) with the attempt as a future (tests supply their own).
    async fn session_with<A>(self: &Arc<Self>, host: &str, fresh: bool, attempt: A) -> Outcome
    where
        A: std::future::Future<Output = Outcome> + Send + 'static,
    {
        let mut stale = None;
        let generation;
        let pending = {
            let mut state = self.lock();
            if state.host.as_deref() != Some(host) {
                stale = state.invalidate();
                state.host = Some(host.to_owned());
            }
            generation = state.generation;
            match Self::known(&mut state, fresh, Instant::now()) {
                Some(known) => Err(known),
                None => Ok(match &state.pending {
                    Some(pending) => pending.clone(),
                    None => {
                        let (done, pending) = tokio::sync::watch::channel(None);
                        state.pending = Some(pending.clone());
                        let slot = Arc::clone(self);
                        tokio::spawn(async move {
                            let outcome = slot.record(generation, attempt.await);
                            let _ = done.send(Some(outcome));
                        });
                        pending
                    }
                }),
            }
        };
        if let Some(client) = stale {
            client.close();
        }
        let mut pending = match pending {
            Ok(pending) => pending,
            Err(known) => return known,
        };
        loop {
            // The slot may have been reset (or its host changed) after the attempt stored its
            // outcome but before this waiter took it: that outcome is for what the slot no
            // longer is, and a session in it was closed by the invalidation. The check and the
            // take happen under the slot's lock, so no reset falls between them; a reset after
            // this returns closes the session, whose next channel open fails and is retried.
            let taken = {
                let state = self.lock();
                pending.borrow_and_update().clone().map(|outcome| {
                    if state.generation == generation {
                        outcome
                    } else {
                        Err(stale_attempt())
                    }
                })
            };
            if let Some(outcome) = taken {
                return outcome;
            }
            if pending.changed().await.is_err() {
                // The attempt's task ended without an outcome (the runtime is shutting down).
                return Err(DaemonError::Io(
                    "The SSH session attempt was abandoned".into(),
                ));
            }
        }
    }

    /// Store the outcome of the attempt begun under `generation` and end the attempt; returns
    /// what its waiters get. A stale attempt (the slot was reset or its host changed meanwhile)
    /// stores nothing, and its session is closed rather than handed out: it is to the old host.
    fn record(&self, generation: u64, outcome: Outcome) -> Outcome {
        let mut state = self.lock();
        if state.generation != generation {
            drop(state);
            if let Ok(Session::Ready(client)) = &outcome {
                client.close();
            }
            return Err(stale_attempt());
        }
        state.pending = None;
        match &outcome {
            Ok(Session::Ready(client)) => {
                state.client = Some(client.clone());
                state.unsupported_at = None;
                state.failure = None;
            }
            Ok(Session::Unsupported) => {
                state.client = None;
                state.unsupported_at = Some(Instant::now());
                state.failure = None;
            }
            Ok(Session::Failed(_)) | Err(_) => {
                state.client = None;
                state.failure = Some((Instant::now(), outcome.clone()));
            }
        }
        outcome
    }

    /// A live session, a recent "unsupported" verdict or (unless `fresh`) a recent failure;
    /// `None` when an attempt must be made.
    fn known(state: &mut SlotState, fresh: bool, now: Instant) -> Option<Outcome> {
        if let Some(client) = &state.client {
            if !client.is_closed() {
                return Some(Ok(Session::Ready(client.clone())));
            }
            state.client = None;
        }
        if state
            .unsupported_at
            .is_some_and(|at| now.duration_since(at) < UNSUPPORTED_RETRY)
        {
            return Some(Ok(Session::Unsupported));
        }
        if !fresh
            && let Some((at, outcome)) = &state.failure
            && now.duration_since(*at) < FAILURE_HOLD
        {
            return Some(outcome.clone());
        }
        None
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Run the handshake over a freshly spawned relay. On success a task owns the `ssh.exe`
/// process from then on: it ends the process when the session ends, and ends the session
/// when the process exits.
async fn establish(mut child: Child) -> Outcome {
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.start_kill();
        return Err(DaemonError::Io("ssh has no stdio".into()));
    };
    // ssh's stderr is read for the session's whole life (a pipe nobody reads would block ssh)
    // and its tail kept: it is why a session failed.
    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let reader_tail = Arc::clone(&tail);
    let stderr_task = tokio::spawn(async move {
        let mut stderr = stderr;
        let mut chunk = [0u8; 4096];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut tail = reader_tail.lock().unwrap_or_else(|p| p.into_inner());
                    tail.extend_from_slice(&chunk[..n]);
                    let excess = tail.len().saturating_sub(STDERR_KEEP);
                    tail.drain(..excess);
                }
            }
        }
    });
    let handshake = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        MuxClient::handshake(stdout, stdin, ClientConfig::default()),
    )
    .await;
    let (said_unsupported, timed_out) = match handshake {
        Ok(Ok(client)) => {
            supervise(child, client.clone());
            return Ok(Session::Ready(client));
        }
        Ok(Err(HandshakeError::Unsupported(_))) => (true, false),
        Ok(Err(HandshakeError::Io(_))) => (false, false),
        Err(_) => {
            let _ = child.start_kill();
            (false, true)
        }
    };
    let code = match tokio::time::timeout(EXIT_WAIT, child.wait()).await {
        Ok(Ok(status)) => status.code(),
        _ => {
            let _ = child.start_kill();
            None
        }
    };
    let _ = tokio::time::timeout(STDERR_WAIT, stderr_task).await;
    let stderr = {
        let tail = tail.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&tail).into_owned()
    };
    if !timed_out && is_unsupported(said_unsupported, code, &stderr) {
        return Ok(Session::Unsupported);
    }
    Ok(Session::Failed(HandshakeFailure {
        code,
        stderr,
        timed_out,
    }))
}

/// Tie the session's life to the `ssh.exe` that carries it.
fn supervise(mut child: Child, client: MuxClient) {
    tokio::spawn(async move {
        tokio::select! {
            _ = client.closed() => {
                let _ = child.start_kill();
            }
            _ = child.wait() => {
                client.close();
            }
        }
        // Reap it either way.
        let _ = child.wait().await;
    });
}

/// Every machine's slot, by lowercased machine id.
#[derive(Default)]
pub struct MuxSlots {
    slots: Mutex<HashMap<String, Arc<MuxSlot>>>,
}

impl MuxSlots {
    /// The slot for `machine_id`, created on first use.
    pub fn slot(&self, machine_id: &str) -> Arc<MuxSlot> {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(slots.entry(machine_id.to_ascii_lowercase()).or_default())
    }
}

/// The process-wide slots.
pub fn registry() -> &'static MuxSlots {
    static SLOTS: OnceLock<MuxSlots> = OnceLock::new();
    SLOTS.get_or_init(MuxSlots::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "studio-mac";

    #[test]
    fn given_old_pu_usage_error_should_fall_back() {
        // given: clap's reply to an unknown flag
        let stderr =
            "error: unexpected argument '--mux' found\n\nUsage: pu daemon proxy [OPTIONS]\n";

        // when / then
        assert!(is_unsupported(true, Some(2), stderr));
        assert!(is_unsupported(true, Some(2), ""));
        assert!(is_unsupported(false, Some(1), stderr));
    }

    #[test]
    fn given_relay_speaking_something_else_should_fall_back() {
        assert!(is_unsupported(true, Some(0), ""));
        assert!(is_unsupported(
            true,
            Some(1),
            "pu daemon proxy --mux: unsupported version"
        ));
    }

    #[test]
    fn given_ssh_or_pu_failures_should_not_fall_back() {
        // given: ssh failing, `pu` missing, a kill
        let cases = [
            (
                Some(255),
                "ssh: connect to host studio port 22: Connection timed out",
            ),
            (
                Some(255),
                "kex_exchange_identification: Connection closed by remote host",
            ),
            (Some(127), "sh: 1: exec: pu: not found"),
            (
                Some(9009),
                "'pu' is not recognized as an internal or external command",
            ),
            (Some(69), "error: cannot connect to the daemon"),
            (None, ""),
        ];

        // when / then
        for (code, stderr) in cases {
            assert!(!is_unsupported(true, code, stderr), "{code:?} {stderr}");
        }
    }

    #[test]
    fn given_fresh_slot_should_report_unknown_mode() {
        assert_eq!(MuxSlot::default().mode(), RelayMode::Unknown);
    }

    #[test]
    fn given_unsupported_verdict_should_report_per_connection_until_it_expires() {
        // given
        let slot = Arc::new(MuxSlot::default());
        let then = Instant::now();
        slot.lock().unsupported_at = Some(then);

        // when / then
        assert_eq!(slot.mode_at(then), RelayMode::PerConnection);
        assert!(matches!(
            MuxSlot::known(&mut slot.lock(), false, Instant::now()),
            Some(Ok(Session::Unsupported))
        ));
        assert_eq!(
            slot.mode_at(then + UNSUPPORTED_RETRY + Duration::from_secs(1)),
            RelayMode::Mux
        );
    }

    #[test]
    fn given_reset_should_forget_the_fallback() {
        // given
        let slot = Arc::new(MuxSlot::default());
        slot.lock().unsupported_at = Some(Instant::now());

        // when
        slot.reset();

        // then
        assert_eq!(slot.mode(), RelayMode::Unknown);
        assert!(MuxSlot::known(&mut slot.lock(), false, Instant::now()).is_none());
    }

    /// A child with every stdio piped, running `cmd /C <script>` (these tests run on Windows).
    fn cmd(script: &str) -> Result<Child, DaemonError> {
        let mut command = tokio::process::Command::new("cmd");
        command
            .args(["/C", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        command.spawn().map_err(|e| DaemonError::Io(e.to_string()))
    }

    #[tokio::test]
    async fn given_relay_rejecting_mux_should_fall_back_and_remember_it() {
        // given: an old `pu`, which exits 2 on the unknown flag before writing anything
        let slot = Arc::new(MuxSlot::default());

        // when
        let session = slot
            .session(HOST, false, || async {
                cmd("echo error: unexpected argument '--mux' found 1>&2 & exit 2")
            })
            .await
            .unwrap();

        // then
        assert!(matches!(session, Session::Unsupported));
        assert_eq!(slot.mode(), RelayMode::PerConnection);
        // the next use falls back without starting anything
        let again = slot
            .session(HOST, false, || async {
                panic!("must not spawn while the fallback holds")
            })
            .await
            .unwrap();
        assert!(matches!(again, Session::Unsupported));
    }

    #[tokio::test]
    async fn given_ssh_refused_should_fail_with_its_status_and_stderr() {
        // given: ssh failing before authentication
        let slot = Arc::new(MuxSlot::default());

        // when
        let session = slot
            .session(HOST, false, || async {
                cmd("echo kex_exchange_identification: Connection closed by remote host 1>&2 & exit 255")
            })
            .await
            .unwrap();

        // then
        let Session::Failed(failure) = session else {
            panic!("expected a failed handshake");
        };
        assert_eq!(failure.code, Some(255));
        assert!(
            failure.stderr.contains("kex_exchange_identification"),
            "{}",
            failure.stderr
        );
        assert!(!failure.timed_out);
        // opens just after share the failure; the probe, and anything after the hold, try again
        assert!(matches!(
            MuxSlot::known(&mut slot.lock(), false, Instant::now()),
            Some(Ok(Session::Failed(_)))
        ));
        assert!(MuxSlot::known(&mut slot.lock(), true, Instant::now()).is_none());
        assert!(
            MuxSlot::known(
                &mut slot.lock(),
                false,
                Instant::now() + FAILURE_HOLD + Duration::from_secs(1)
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn given_spawn_error_should_return_it_and_keep_the_mode_unknown() {
        // given
        let slot = Arc::new(MuxSlot::default());

        // when
        let result = slot
            .session(HOST, false, || async {
                Err(DaemonError::NotRunning("Unknown machine m1".into()))
            })
            .await;

        // then
        assert!(matches!(result, Err(DaemonError::NotRunning(_))));
        assert_eq!(slot.mode(), RelayMode::Unknown);
    }

    /// A spawn that counts its calls and, after `delay`, fails like an unknown machine.
    fn failing_spawn(
        calls: &Arc<std::sync::atomic::AtomicUsize>,
        delay: Duration,
    ) -> impl FnOnce() -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Child, DaemonError>> + Send>,
    > + Send
    + 'static {
        let calls = Arc::clone(calls);
        move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Err(DaemonError::NotRunning("Unknown machine m1".into()))
            })
        }
    }

    #[tokio::test]
    async fn given_concurrent_callers_should_share_one_attempt() {
        // given: ten opens arriving while one login runs
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        // when
        let waiters: Vec<_> = (0..10)
            .map(|_| {
                let slot = Arc::clone(&slot);
                let spawn = failing_spawn(&calls, Duration::from_millis(100));
                tokio::spawn(async move { slot.session(HOST, false, spawn).await })
            })
            .collect();
        let mut outcomes = Vec::new();
        for waiter in waiters {
            outcomes.push(waiter.await.unwrap());
        }

        // then: one login, and every caller got its outcome
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            outcomes
                .iter()
                .all(|o| matches!(o, Err(DaemonError::NotRunning(_))))
        );
    }

    #[tokio::test]
    async fn given_recent_failure_should_answer_opens_but_not_the_probe() {
        // given: a failed attempt
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _ = slot
            .session(HOST, false, failing_spawn(&calls, Duration::ZERO))
            .await;

        // when: an open right after, then the supervisor's probe
        let open = slot
            .session(HOST, false, failing_spawn(&calls, Duration::ZERO))
            .await;
        let after_open = calls.load(std::sync::atomic::Ordering::SeqCst);
        let probe = slot
            .session(HOST, true, failing_spawn(&calls, Duration::ZERO))
            .await;

        // then: the open shared the failure, the probe tried again
        assert!(matches!(open, Err(DaemonError::NotRunning(_))));
        assert_eq!(after_open, 1);
        assert!(matches!(probe, Err(DaemonError::NotRunning(_))));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn given_caller_giving_up_should_let_the_attempt_finish() {
        // given: a login slower than the caller's connect timeout
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        // when
        let gave_up = tokio::time::timeout(
            Duration::from_millis(20),
            slot.session(
                HOST,
                false,
                failing_spawn(&calls, Duration::from_millis(150)),
            ),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let later = slot
            .session(HOST, false, failing_spawn(&calls, Duration::ZERO))
            .await;

        // then: the attempt ran to its end on its own, and its outcome is what came next
        assert!(gave_up.is_err());
        assert!(matches!(later, Err(DaemonError::NotRunning(_))));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn given_powershell_without_pu_should_not_fall_back() {
        assert!(!is_unsupported(
            true,
            Some(1),
            "pu : The term 'pu' is not recognized as the name of a cmdlet, function, script file"
        ));
    }

    #[test]
    fn given_same_machine_in_any_case_should_share_one_slot() {
        // given
        let slots = MuxSlots::default();

        // when
        let a = slots.slot("ABC-123");
        let b = slots.slot("abc-123");

        // then
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &slots.slot("other")));
    }

    /// A live session over an in-memory relay that only says hello.
    async fn live_client() -> MuxClient {
        let (client_io, relay_io) = tokio::io::duplex(64 * 1024);
        let (relay_read, mut relay_write) = tokio::io::split(relay_io);
        tokio::io::AsyncWriteExt::write_all(&mut relay_write, pu_transport::mux::HELLO)
            .await
            .unwrap();
        // The relay end stays open (and unread) for the session's life.
        std::mem::forget((relay_read, relay_write));
        let (read, write) = tokio::io::split(client_io);
        MuxClient::handshake(read, write, ClientConfig::default())
            .await
            .unwrap()
    }

    /// An attempt that counts itself and gives `outcome` after `delay`.
    fn attempt(
        calls: &Arc<std::sync::atomic::AtomicUsize>,
        delay: Duration,
        outcome: Outcome,
    ) -> impl std::future::Future<Output = Outcome> + Send + 'static {
        let calls = Arc::clone(calls);
        async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            outcome
        }
    }

    #[tokio::test]
    async fn given_host_change_should_end_the_session_and_forget_the_fallback() {
        // given: a live session to the old host
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let old = live_client().await;
        let first = slot
            .session_with(
                "old-host",
                false,
                attempt(&calls, Duration::ZERO, Ok(Session::Ready(old.clone()))),
            )
            .await;
        assert!(matches!(first, Ok(Session::Ready(_))));

        // when: the machine's ssh_host changed
        let new = slot
            .session_with(
                "new-host",
                false,
                attempt(&calls, Duration::ZERO, Ok(Session::Unsupported)),
            )
            .await;

        // then: the old session is closed and a new attempt reached the new host
        assert!(old.is_closed());
        assert!(matches!(new, Ok(Session::Unsupported)));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // and back on the old host, the new host's verdict does not apply
        let back = slot
            .session_with(
                "old-host",
                false,
                attempt(&calls, Duration::ZERO, Err(DaemonError::Eof)),
            )
            .await;
        assert!(matches!(back, Err(DaemonError::Eof)));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn given_reset_during_an_attempt_should_close_and_discard_its_session() {
        // given: a login to the old host still running
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stale = live_client().await;
        let waiter = {
            let slot = Arc::clone(&slot);
            let attempt = attempt(
                &calls,
                Duration::from_millis(150),
                Ok(Session::Ready(stale.clone())),
            );
            tokio::spawn(async move { slot.session_with(HOST, false, attempt).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;

        // when
        slot.reset();
        let outcome = waiter.await.unwrap();

        // then: its waiter is not handed the session, the session is closed, nothing is kept
        assert!(matches!(outcome, Err(DaemonError::NotRunning(_))));
        assert!(stale.is_closed());
        assert_eq!(slot.mode(), RelayMode::Unknown);
        assert!(MuxSlot::known(&mut slot.lock(), false, Instant::now()).is_none());
        // the next use makes an attempt of its own
        let fresh = live_client().await;
        let next = slot
            .session_with(
                HOST,
                false,
                attempt(&calls, Duration::ZERO, Ok(Session::Ready(fresh.clone()))),
            )
            .await;
        assert!(matches!(next, Ok(Session::Ready(ref c)) if !c.is_closed()));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(slot.mode(), RelayMode::Mux);
    }

    #[tokio::test]
    async fn given_host_change_during_an_attempt_should_not_wait_for_the_old_login() {
        // given: a login to the old host still running
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stale = live_client().await;
        let old_waiter = {
            let slot = Arc::clone(&slot);
            let attempt = attempt(
                &calls,
                Duration::from_millis(150),
                Ok(Session::Ready(stale.clone())),
            );
            tokio::spawn(async move { slot.session_with("old-host", false, attempt).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;

        // when: a caller asks for the new host
        let new = slot
            .session_with(
                "new-host",
                false,
                attempt(&calls, Duration::ZERO, Err(DaemonError::Eof)),
            )
            .await;
        let old = old_waiter.await.unwrap();

        // then: it got its own attempt, and the old login's session went nowhere
        assert!(matches!(new, Err(DaemonError::Eof)));
        assert!(matches!(old, Err(DaemonError::NotRunning(_))));
        assert!(stale.is_closed());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // the new host's failure is what the slot holds
        assert!(matches!(
            MuxSlot::known(&mut slot.lock(), false, Instant::now()),
            Some(Err(DaemonError::Eof))
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_reset_after_an_outcome_was_stored_should_not_hand_it_to_a_waiter() {
        // given: a waiter on an attempt that has stored its outcome, but has not run since
        let slot = Arc::new(MuxSlot::default());
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let mut waiter = Box::pin(slot.session_with(HOST, false, async move {
            let _ = finished.await;
            Ok(Session::Unsupported)
        }));
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(waiter.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        finish.send(()).unwrap();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            slot.mode(),
            RelayMode::PerConnection,
            "the outcome is stored"
        );

        // when: the machine is reset before the waiter takes the outcome
        slot.reset();
        let outcome = waiter.await;

        // then: the waiter does not fall back on the old host's verdict
        assert!(matches!(outcome, Err(DaemonError::NotRunning(_))));
        assert_eq!(slot.mode(), RelayMode::Unknown);
    }

    #[tokio::test]
    async fn given_reset_after_a_waiter_took_its_session_should_close_it_for_a_fresh_attempt() {
        // given: a caller holding the session it was handed
        let slot = Arc::new(MuxSlot::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let old = live_client().await;
        let Ok(Session::Ready(taken)) = slot
            .session_with(
                HOST,
                false,
                attempt(&calls, Duration::ZERO, Ok(Session::Ready(old.clone()))),
            )
            .await
        else {
            panic!("expected the session");
        };

        // when: the machine is reset before the caller opens its channel
        slot.reset();

        // then: the open fails as a closed session (the connector retries once), and the
        // retry makes a fresh attempt rather than reusing the old session
        assert!(matches!(
            taken.open().await,
            Err(pu_transport::mux::OpenError::SessionClosed(_))
        ));
        let fresh = live_client().await;
        let retry = slot
            .session_with(
                HOST,
                false,
                attempt(&calls, Duration::ZERO, Ok(Session::Ready(fresh.clone()))),
            )
            .await;
        assert!(matches!(retry, Ok(Session::Ready(ref c)) if !c.is_closed()));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}

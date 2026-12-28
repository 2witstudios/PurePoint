//! The per-agent command boundary (Hub mesh C13, first part).
//!
//! Every agent terminal is wrapped at creation in a [`SerializedPty`]: one
//! thread per agent owns the terminal's writer and is the only code that writes
//! to it or resizes it. Raw input, attach-stream input, prompt delivery,
//! triggers and the stop sequence's keystrokes all reach it through the same
//! bounded queue, so they land in the order they were sent and never
//! interleave inside a write. Output draining and exit observation read their
//! own handles and never wait behind the queue.
//!
//! A write goes out in chunks of at most [`CHUNK_BYTES`], each with a
//! [`CHUNK_TIMEOUT`]. A chunk that times out before the boundary starts it is
//! withdrawn and never written later; a chunk already being written finishes,
//! and the caller is told how many bytes went out before it
//! ([`PartialWrite`]). Nothing is retried or replayed.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use super::{Pty, PtyHandle};

/// Commands waiting per agent (C15).
pub(crate) const QUEUE_DEPTH: usize = 64;
/// The largest single terminal write (C15).
pub(crate) const CHUNK_BYTES: usize = 4096;
/// How long a caller waits for one chunk, queueing included (C15).
pub(crate) const CHUNK_TIMEOUT: Duration = Duration::from_secs(2);

const QUEUED: u8 = 0;
const STARTED: u8 = 1;
const WITHDRAWN: u8 = 2;

/// A command's claim: the boundary starts it, or its caller withdraws it.
#[derive(Default)]
struct Claim(AtomicU8);

impl Claim {
    fn start(&self) -> bool {
        self.0
            .compare_exchange(QUEUED, STARTED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Withdraw a command that has not started. False if it already has.
    fn withdraw(&self) -> bool {
        self.0
            .compare_exchange(QUEUED, WITHDRAWN, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

enum Command {
    Write {
        chunk: Vec<u8>,
        /// A delivery's chunk names the run and epoch it was sent for; raw
        /// keys carry none and always land.
        fence: Option<ChunkFence>,
        claim: Arc<Claim>,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
    /// A takeover: from here on, fenced chunks must name this run and epoch.
    Fence {
        run_id: String,
        control_epoch: i64,
        claim: Arc<Claim>,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
    Resize {
        cols: u16,
        rows: u16,
        claim: Arc<Claim>,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
    Barrier {
        claim: Arc<Claim>,
        reply: mpsc::SyncSender<io::Result<()>>,
    },
}

/// What a delivery's chunk was sent for (C13): the run, the control epoch,
/// and the delivery's writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkFence {
    pub run_id: String,
    pub control_epoch: i64,
    pub writer_id: String,
}

/// A fenced write refused because control moved on (`STALE_EPOCH`), the
/// run changed (`STALE_RUN`) or the sender was revoked (`REVOKED`); `written`
/// bytes of it went out before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleChunk {
    pub code: &'static str,
    pub written: usize,
}

impl std::fmt::Display for StaleChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: control of the agent moved on after {} bytes",
            self.code, self.written
        )
    }
}

impl std::error::Error for StaleChunk {}

/// A write that stopped part-way: `written` bytes went out first. When
/// `in_flight`, the next chunk was being written and may still land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialWrite {
    pub written: usize,
    pub in_flight: bool,
}

impl std::fmt::Display for PartialWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "terminal write timed out after {} bytes{}",
            self.written,
            if self.in_flight {
                "; the next chunk is still being written"
            } else {
                ""
            }
        )
    }
}

impl std::error::Error for PartialWrite {}

/// An agent terminal whose writes and resizes go through its command boundary.
pub(crate) struct SerializedPty {
    commands: mpsc::SyncSender<Command>,
    /// Read-only uses: size, output reader, pid. Writes never go through it.
    inner: Pty,
}

impl SerializedPty {
    /// Start `inner`'s command boundary and return the handle every other
    /// part of the daemon uses. The boundary stops when the last handle drops.
    pub(crate) fn wrap(inner: Pty) -> io::Result<Pty> {
        let (commands, queue) = mpsc::sync_channel::<Command>(QUEUE_DEPTH);
        let writer = Arc::clone(&inner);
        std::thread::Builder::new()
            .name(format!("pu-agent-input-{}", inner.pid()))
            .spawn(move || {
                // The run and epoch set by the last takeover, if any.
                let mut current: Option<(String, i64)> = None;
                for command in queue {
                    match command {
                        Command::Write {
                            chunk,
                            fence,
                            claim,
                            reply,
                        } => {
                            if claim.start() {
                                let stale = stale_code(current.as_ref(), fence.as_ref());
                                let _ = reply.send(match stale {
                                    Some(code) => {
                                        Err(io::Error::other(StaleChunk { code, written: 0 }))
                                    }
                                    None => writer.write(&chunk),
                                });
                            }
                        }
                        // A fence is never withdrawn (C13): a takeover whose
                        // barrier timed out is still acknowledged, so its fence
                        // must still apply. Only the reply may be late.
                        Command::Fence {
                            run_id,
                            control_epoch,
                            claim,
                            reply,
                        } => {
                            claim.start();
                            current = Some((run_id, control_epoch));
                            let _ = reply.send(Ok(()));
                        }
                        Command::Resize {
                            cols,
                            rows,
                            claim,
                            reply,
                        } => {
                            if claim.start() {
                                let _ = reply.send(writer.resize(cols, rows));
                            }
                        }
                        Command::Barrier { claim, reply } => {
                            if claim.start() {
                                let _ = reply.send(Ok(()));
                            }
                        }
                    }
                }
            })?;
        Ok(Arc::new(Self { commands, inner }))
    }

    /// Queue a command (waiting while the queue is full) and wait for it.
    fn run(
        &self,
        make: impl FnOnce(Arc<Claim>, mpsc::SyncSender<io::Result<()>>) -> Command,
    ) -> Result<io::Result<()>, bool> {
        let claim = Arc::new(Claim::default());
        let (reply, answer) = mpsc::sync_channel(1);
        if self.commands.send(make(Arc::clone(&claim), reply)).is_err() {
            return Ok(Err(stopped()));
        }
        match answer.recv_timeout(CHUNK_TIMEOUT) {
            Ok(result) => Ok(result),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Err(stopped())),
            // Withdrawn: it will never run. Otherwise it is running now.
            Err(mpsc::RecvTimeoutError::Timeout) => Err(!claim.withdraw()),
        }
    }
}

/// Why a chunk sent for `fence` may not land now, if it may not.
fn stale_code(current: Option<&(String, i64)>, fence: Option<&ChunkFence>) -> Option<&'static str> {
    let ((run_id, epoch), fence) = (current?, fence?);
    if *run_id != fence.run_id {
        Some(crate::engine_state::codes::STALE_RUN)
    } else if *epoch != fence.control_epoch {
        Some(crate::engine_state::codes::STALE_EPOCH)
    } else {
        None
    }
}

fn stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the agent's command boundary has stopped",
    )
}

impl SerializedPty {
    fn write_chunks(&self, data: &[u8], fence: Option<&ChunkFence>) -> io::Result<()> {
        let mut written = 0;
        for chunk in data.chunks(CHUNK_BYTES) {
            let chunk = chunk.to_vec();
            let len = chunk.len();
            match self.run(|claim, reply| Command::Write {
                chunk,
                fence: fence.cloned(),
                claim,
                reply,
            }) {
                Ok(Ok(())) => written += len,
                Ok(Err(error)) if stale(&error).is_some() => {
                    let code = stale(&error).map_or("", |stale| stale.code);
                    return Err(io::Error::other(StaleChunk { code, written }));
                }
                Ok(Err(error)) if written == 0 => return Err(error),
                Ok(Err(error)) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("{error} (after {written} bytes)"),
                    ));
                }
                Err(in_flight) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        PartialWrite { written, in_flight },
                    ));
                }
            }
        }
        Ok(())
    }
}

/// The [`StaleChunk`] inside `error`, if that is what it is.
fn stale(error: &io::Error) -> Option<&StaleChunk> {
    error.get_ref()?.downcast_ref::<StaleChunk>()
}

impl PtyHandle for SerializedPty {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        self.write_chunks(data, None)
    }

    fn write_fenced(&self, data: &[u8], fence: &ChunkFence) -> io::Result<()> {
        self.write_chunks(data, Some(fence))
    }

    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        let run_id = run_id.to_string();
        matches!(
            self.run(|claim, reply| Command::Fence {
                run_id,
                control_epoch,
                claim,
                reply,
            }),
            Ok(Ok(()))
        )
    }

    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        match self.run(|claim, reply| Command::Resize {
            cols,
            rows,
            claim,
            reply,
        }) {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "terminal resize timed out behind earlier input",
            )),
        }
    }

    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }

    #[cfg(all(test, windows))]
    fn writes(&self) -> String {
        self.inner.writes()
    }

    fn barrier(&self) -> bool {
        matches!(
            self.run(|claim, reply| Command::Barrier { claim, reply }),
            Ok(Ok(()))
        )
    }

    fn reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
        self.inner.reader()
    }

    fn pid(&self) -> u32 {
        self.inner.pid()
    }
}

/// A delivery's view of an agent terminal (C13): every chunk it writes is
/// fenced with the delivery's run, epoch and writer, and the bytes it wrote
/// are counted across all its writes, so a refused chunk reports the whole
/// delivery as `partial{written_bytes}`.
pub struct FencedPty {
    inner: Pty,
    fence: ChunkFence,
    written: std::sync::atomic::AtomicUsize,
}

impl FencedPty {
    pub fn wrap(inner: Pty, fence: ChunkFence) -> Pty {
        Arc::new(Self {
            inner,
            fence,
            written: Default::default(),
        })
    }
}

impl PtyHandle for FencedPty {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        let before = self.written.load(Ordering::Acquire);
        match self.inner.write_fenced(data, &self.fence) {
            Ok(()) => {
                self.written.fetch_add(data.len(), Ordering::AcqRel);
                Ok(())
            }
            Err(error) => {
                let total = |part: usize| before + part;
                if let Some(refused) = stale(&error) {
                    return Err(io::Error::other(StaleChunk {
                        code: refused.code,
                        written: total(refused.written),
                    }));
                }
                match error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<PartialWrite>())
                {
                    Some(partial) => Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        PartialWrite {
                            written: total(partial.written),
                            in_flight: partial.in_flight,
                        },
                    )),
                    None => Err(error),
                }
            }
        }
    }

    fn write_fenced(&self, data: &[u8], _fence: &ChunkFence) -> io::Result<()> {
        self.write(data)
    }

    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.inner.resize(cols, rows)
    }

    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }

    fn reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
        self.inner.reader()
    }

    fn pid(&self) -> u32 {
        self.inner.pid()
    }

    fn barrier(&self) -> bool {
        self.inner.barrier()
    }

    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        self.inner.fence(run_id, control_epoch)
    }
}

/// A delivery's view of an agent terminal that stops at its next write once
/// its sender is revoked (C20): the write is refused with [`StaleChunk`]
/// (`REVOKED`) carrying the bytes already written, so the delivery is
/// recorded as `partial{written_bytes}`, what was actually typed.
pub struct RevocablePty {
    inner: Pty,
    revoked: Arc<dyn Fn() -> bool + Send + Sync>,
    written: std::sync::atomic::AtomicUsize,
}

impl RevocablePty {
    pub fn wrap(inner: Pty, revoked: Arc<dyn Fn() -> bool + Send + Sync>) -> Pty {
        Arc::new(Self {
            inner,
            revoked,
            written: Default::default(),
        })
    }
}

impl PtyHandle for RevocablePty {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        if (self.revoked)() {
            return Err(io::Error::other(StaleChunk {
                code: crate::engine_state::codes::REVOKED,
                written: self.written.load(Ordering::Acquire),
            }));
        }
        self.inner.write(data)?;
        self.written.fetch_add(data.len(), Ordering::AcqRel);
        Ok(())
    }

    fn write_fenced(&self, data: &[u8], _fence: &ChunkFence) -> io::Result<()> {
        self.write(data)
    }

    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.inner.resize(cols, rows)
    }

    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }

    fn reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
        self.inner.reader()
    }

    fn pid(&self) -> u32 {
        self.inner.pid()
    }

    fn barrier(&self) -> bool {
        self.inner.barrier()
    }

    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        self.inner.fence(run_id, control_epoch)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;

    /// A terminal that records what reaches it, optionally slowly.
    #[derive(Default)]
    struct Recorder {
        writes: Mutex<Vec<Vec<u8>>>,
        resizes: Mutex<Vec<(u16, u16)>>,
        delay: Mutex<Option<Duration>>,
        /// Writes that have reached the terminal, finished or not.
        started: AtomicUsize,
    }

    impl Recorder {
        /// Wait until a write has reached the terminal: whatever is sent
        /// after this is queued behind it.
        fn wait_for_a_write(&self) {
            let deadline = Instant::now() + Duration::from_secs(30);
            while self.started.load(Ordering::Acquire) == 0 {
                assert!(Instant::now() < deadline, "no write reached the terminal");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl PtyHandle for Recorder {
        fn write(&self, data: &[u8]) -> io::Result<()> {
            self.started.fetch_add(1, Ordering::AcqRel);
            if let Some(delay) = *self.delay.lock().unwrap() {
                std::thread::sleep(delay);
            }
            self.writes.lock().unwrap().push(data.to_vec());
            Ok(())
        }
        fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
            self.resizes.lock().unwrap().push((cols, rows));
            Ok(())
        }
        fn size(&self) -> Option<(u16, u16)> {
            Some((80, 24))
        }
        fn reader(&self) -> io::Result<Box<dyn io::Read + Send>> {
            Ok(Box::new(io::empty()))
        }
        fn pid(&self) -> u32 {
            42
        }
    }

    fn boundary() -> (Arc<Recorder>, Pty) {
        let recorder = Arc::new(Recorder::default());
        let pty = SerializedPty::wrap(recorder.clone() as Pty).unwrap();
        (recorder, pty)
    }

    #[test]
    fn given_large_write_should_reach_the_terminal_in_4_kib_chunks_in_order() {
        let (recorder, pty) = boundary();
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        pty.write(&data).unwrap();
        let writes = recorder.writes.lock().unwrap().clone();
        assert_eq!(
            writes.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![4096, 4096, 1808]
        );
        assert_eq!(writes.concat(), data);
    }

    #[test]
    fn given_concurrent_writers_should_never_interleave_inside_a_chunk() {
        let (recorder, pty) = boundary();
        let threads: Vec<_> = (0..8u8)
            .map(|n| {
                let pty = Arc::clone(&pty);
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        pty.write(&[b'a' + n; 64]).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let writes = recorder.writes.lock().unwrap().clone();
        assert_eq!(writes.len(), 160);
        assert!(
            writes.iter().all(|w| w.iter().all(|b| *b == w[0])),
            "each write lands whole"
        );
    }

    #[test]
    fn given_resize_after_input_should_apply_in_queue_order() {
        let (recorder, pty) = boundary();
        *recorder.delay.lock().unwrap() = Some(Duration::from_millis(100));
        let writer = {
            let pty = Arc::clone(&pty);
            std::thread::spawn(move || pty.write(b"first").unwrap())
        };
        recorder.wait_for_a_write();
        pty.resize(100, 40).unwrap();
        // The resize waited for the write queued before it.
        assert_eq!(recorder.writes.lock().unwrap().len(), 1);
        writer.join().unwrap();
        assert_eq!(*recorder.resizes.lock().unwrap(), vec![(100, 40)]);
        assert_eq!(pty.size(), Some((80, 24)));
        assert_eq!(pty.pid(), 42);
    }

    #[test]
    fn given_chunk_stuck_behind_a_slow_write_should_time_out_and_never_land_later() {
        let (recorder, pty) = boundary();
        *recorder.delay.lock().unwrap() = Some(CHUNK_TIMEOUT + Duration::from_millis(800));
        let slow = {
            let pty = Arc::clone(&pty);
            std::thread::spawn(move || pty.write(b"slow"))
        };
        recorder.wait_for_a_write();
        let started = Instant::now();
        let error = pty.write(b"queued").unwrap_err();
        assert!(started.elapsed() < CHUNK_TIMEOUT + Duration::from_millis(500));
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let partial = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<PartialWrite>())
            .copied()
            .expect("a partial-write report");
        assert_eq!(
            partial,
            PartialWrite {
                written: 0,
                in_flight: false
            }
        );

        // The slow chunk was already being written: it finishes, reported partial.
        let slow = slow.join().unwrap().unwrap_err();
        let partial = slow
            .get_ref()
            .and_then(|e| e.downcast_ref::<PartialWrite>())
            .copied()
            .unwrap();
        assert_eq!(
            partial,
            PartialWrite {
                written: 0,
                in_flight: true
            }
        );
        *recorder.delay.lock().unwrap() = None;
        pty.write(b"after").unwrap();
        let writes = recorder.writes.lock().unwrap().clone();
        assert_eq!(
            writes,
            vec![b"slow".to_vec(), b"after".to_vec()],
            "the withdrawn chunk never landed"
        );
    }

    /// C13 (P0 gate A1): a takeover whose barrier times out behind a
    /// blocked write still fences: a later chunk for the old epoch is
    /// refused `STALE_EPOCH`, never written.
    #[test]
    fn given_a_fence_that_times_out_should_still_refuse_a_later_old_epoch_chunk() {
        let (recorder, pty) = boundary();
        let old = ChunkFence {
            run_id: "r-1".into(),
            control_epoch: 1,
            writer_id: "w-old".into(),
        };
        assert!(pty.fence("r-1", 1));
        *recorder.delay.lock().unwrap() = Some(CHUNK_TIMEOUT + Duration::from_millis(800));
        let blocked = {
            let (pty, old) = (Arc::clone(&pty), old.clone());
            std::thread::spawn(move || pty.write_fenced(b"blocked", &old))
        };
        recorder.wait_for_a_write();
        // The takeover's barrier times out behind the blocked write.
        assert!(!pty.fence("r-1", 2), "the barrier timed out");
        let _ = blocked.join().unwrap();
        *recorder.delay.lock().unwrap() = None;
        let error = pty.write_fenced(b"old-epoch", &old).unwrap_err();
        let stale = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<StaleChunk>())
            .copied()
            .expect("a stale-chunk refusal");
        assert_eq!(stale.code, crate::engine_state::codes::STALE_EPOCH);
        let new = ChunkFence {
            control_epoch: 2,
            writer_id: "w-new".into(),
            ..old
        };
        pty.write_fenced(b"new-epoch", &new).unwrap();
        assert_eq!(
            *recorder.writes.lock().unwrap(),
            vec![b"blocked".to_vec(), b"new-epoch".to_vec()]
        );
    }

    #[test]
    fn given_barrier_should_wait_for_input_queued_before_it() {
        let (recorder, pty) = boundary();
        *recorder.delay.lock().unwrap() = Some(Duration::from_millis(150));
        let writer = {
            let pty = Arc::clone(&pty);
            std::thread::spawn(move || pty.write(b"before").unwrap())
        };
        recorder.wait_for_a_write();
        assert!(pty.barrier());
        assert_eq!(recorder.writes.lock().unwrap().len(), 1, "drained first");
        writer.join().unwrap();
    }

    #[test]
    fn given_last_handle_dropped_should_stop_the_boundary() {
        let (recorder, pty) = boundary();
        pty.write(b"x").unwrap();
        drop(pty);
        // The boundary thread released its writer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&recorder) > 1 {
            assert!(Instant::now() < deadline, "boundary never stopped");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// C20 / P1 gate C5: a delivery whose sender is revoked mid-way stops at
    /// its next write and reports the bytes it already typed.
    #[test]
    fn given_a_revocation_mid_delivery_should_refuse_the_next_write_with_what_was_typed() {
        let recorder = Arc::new(Recorder::default());
        let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = revoked.clone();
        let pty = RevocablePty::wrap(
            recorder.clone(),
            Arc::new(move || flag.load(Ordering::SeqCst)),
        );
        pty.write(b"abc").unwrap();
        revoked.store(true, Ordering::SeqCst);
        let error = pty.write(b"def").unwrap_err();
        let refused = stale(&error).copied().unwrap();
        assert_eq!(refused.code, crate::engine_state::codes::REVOKED);
        assert_eq!(refused.written, 3);
        assert_eq!(*recorder.writes.lock().unwrap(), vec![b"abc".to_vec()]);
    }
}

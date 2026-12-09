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
                for command in queue {
                    match command {
                        Command::Write {
                            chunk,
                            claim,
                            reply,
                        } => {
                            if claim.start() {
                                let _ = reply.send(writer.write(&chunk));
                            }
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

fn stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the agent's command boundary has stopped",
    )
}

impl PtyHandle for SerializedPty {
    fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut written = 0;
        for chunk in data.chunks(CHUNK_BYTES) {
            let chunk = chunk.to_vec();
            let len = chunk.len();
            match self.run(|claim, reply| Command::Write {
                chunk,
                claim,
                reply,
            }) {
                Ok(Ok(())) => written += len,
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    /// A terminal that records what reaches it, optionally slowly.
    #[derive(Default)]
    struct Recorder {
        writes: Mutex<Vec<Vec<u8>>>,
        resizes: Mutex<Vec<(u16, u16)>>,
        delay: Mutex<Option<Duration>>,
    }

    impl PtyHandle for Recorder {
        fn write(&self, data: &[u8]) -> io::Result<()> {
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
        std::thread::sleep(Duration::from_millis(20));
        pty.resize(100, 40).unwrap();
        writer.join().unwrap();
        // The resize waited for the write queued before it.
        assert_eq!(recorder.writes.lock().unwrap().len(), 1);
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
        std::thread::sleep(Duration::from_millis(50));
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

    #[test]
    fn given_barrier_should_wait_for_input_queued_before_it() {
        let (recorder, pty) = boundary();
        *recorder.delay.lock().unwrap() = Some(Duration::from_millis(150));
        let writer = {
            let pty = Arc::clone(&pty);
            std::thread::spawn(move || pty.write(b"before").unwrap())
        };
        std::thread::sleep(Duration::from_millis(20));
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
}

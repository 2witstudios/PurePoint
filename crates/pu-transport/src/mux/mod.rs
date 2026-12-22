//! Multiplexed relay: many daemon connections as channels over one byte
//! stream (`pu daemon proxy --mux` over one long-lived `ssh.exe`).
//!
//! The wire contract is `docs/product/machines.md`, "Multiplexed relay
//! (MACH-013)". In short:
//!
//! - **Handshake.** The relay writes `PUMUX 1\n`; the client checks it and
//!   writes `PUMUX 1\n` back. Frames follow in both directions.
//! - **Frames.** 4-byte big-endian length, 1-byte type, 4-byte big-endian
//!   channel id, payload ([`frame`]).
//! - **Channels.** The client opens channels with increasing nonzero ids;
//!   each is one daemon connection on the relay side.
//! - **Flow control.** 256 KiB of credit per channel and direction, granted
//!   back with `window` frames as the receiver delivers bytes onward.
//! - **Liveness.** The client pings every 5 s and treats two pings in a row
//!   unanswered within 10 s each as a dead session; the relay exits after
//!   60 s with nothing received.
//!
//! [`serve`] is the relay side, [`MuxClient`] the client side. Both are
//! generic over any `AsyncRead`/`AsyncWrite` pair and platform-independent.

mod client;
pub mod frame;
mod server;

#[cfg(test)]
mod tests;

pub use client::{
    ClientConfig, CloseReason, HandshakeError, MuxClient, MuxReader, MuxWriter, OpenError,
};
pub use server::{OpenRefusal, ServeError, ServerConfig, serve, serve_until};

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;

use frame::Frame;

/// The protocol version this implementation speaks.
pub const VERSION: u32 = 1;
/// The hello line each side writes (`PUMUX 1\n`).
pub const HELLO: &[u8] = b"PUMUX 1\n";
/// Credit each side starts with, per channel and direction (256 KiB).
pub const DEFAULT_WINDOW: u32 = 256 * 1024;
/// Most channels a session holds open at once (the daemon's own connection
/// limit, IPC-001).
pub const MAX_CHANNELS: usize = 1024;

/// Longest hello line read before giving up on it.
const MAX_HELLO_LINE: usize = 64;

/// Read the first line, byte by byte so nothing past it is consumed.
/// `Ok(None)` when the stream ends before a newline. A line longer than
/// [`MAX_HELLO_LINE`] is returned cut short (it cannot be a hello).
async fn read_hello_line<R: AsyncRead + Unpin>(read: &mut R) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        if read.read(&mut byte).await? == 0 {
            return Ok(None);
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() >= MAX_HELLO_LINE {
            break;
        }
    }
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// The version in a `PUMUX <n>` line (decimal digits only), if it is one.
fn parse_hello(line: &str) -> Option<u32> {
    let digits = line.strip_prefix("PUMUX ")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The sending side of a session's single writer. `ping`, `pong` and
/// `window` jump the queue (they carry no channel data, so reordering them is
/// safe), which keeps liveness and credit moving behind bulk data. Everything
/// else is sent in order within its channel, so a channel's `eof` and `close`
/// follow its data, and channels take turns ([`Turns`]).
#[derive(Clone)]
struct Outbox {
    urgent: mpsc::UnboundedSender<Frame>,
    normal: mpsc::UnboundedSender<Frame>,
}

struct OutboxRx {
    urgent: mpsc::UnboundedReceiver<Frame>,
    normal: mpsc::UnboundedReceiver<Frame>,
}

impl Outbox {
    fn new() -> (Outbox, OutboxRx) {
        let (urgent_tx, urgent_rx) = mpsc::unbounded_channel();
        let (normal_tx, normal_rx) = mpsc::unbounded_channel();
        (
            Outbox {
                urgent: urgent_tx,
                normal: normal_tx,
            },
            OutboxRx {
                urgent: urgent_rx,
                normal: normal_rx,
            },
        )
    }

    /// Queue a frame. Never blocks: `data` is bounded by the peer's window,
    /// and control frames are small.
    fn send(&self, frame: Frame) {
        let queue = match frame {
            Frame::Ping { .. } | Frame::Pong { .. } | Frame::Window { .. } => &self.urgent,
            _ => &self.normal,
        };
        // Fails only once the writer is gone, when the session is over.
        let _ = queue.send(frame);
    }
}

/// Frames waiting for the writer, one queue per channel, written a frame
/// from each channel in turn. One channel's bulk data (an attach streaming
/// a full window) can't hold back a small reply on another channel by more
/// than a frame, where one queue for all held it behind the whole window.
/// Each channel's own frames keep their order.
#[derive(Default)]
struct Turns {
    queues: std::collections::HashMap<u32, std::collections::VecDeque<Frame>>,
    /// The channels with a frame waiting, each once, next turn first.
    order: std::collections::VecDeque<u32>,
}

impl Turns {
    fn push(&mut self, frame: Frame) {
        let id = frame.channel();
        let queue = self.queues.entry(id).or_default();
        if queue.is_empty() {
            self.order.push_back(id);
        }
        queue.push_back(frame);
    }

    fn pop(&mut self) -> Option<Frame> {
        let id = self.order.pop_front()?;
        let queue = self.queues.get_mut(&id)?;
        let frame = queue.pop_front();
        if queue.is_empty() {
            self.queues.remove(&id);
        } else {
            self.order.push_back(id);
        }
        frame
    }
}

/// Write queued frames until every sender is gone or the output fails,
/// flushing whenever the queues run dry. Urgent frames go first; the rest
/// take turns by channel ([`Turns`]).
async fn write_loop<W: AsyncWrite + Unpin>(rx: OutboxRx, output: W) -> io::Result<()> {
    write_loop_until(rx, output, std::future::pending()).await
}

/// [`write_loop`], which also returns once `finish` has resolved and every
/// frame queued so far is written and flushed.
async fn write_loop_until<W, F>(mut rx: OutboxRx, output: W, finish: F) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    F: std::future::Future<Output = ()>,
{
    tokio::pin!(finish);
    let mut finished = false;
    // Every sender gone from a queue: it can't fill again.
    let (mut urgent_done, mut normal_done) = (false, false);
    let mut output = BufWriter::with_capacity(frame::MAX_LEN as usize + 4, output);
    let mut buf = Vec::with_capacity(frame::MAX_LEN as usize + 4);
    let mut turns = Turns::default();
    loop {
        while let Ok(frame) = rx.normal.try_recv() {
            turns.push(frame);
        }
        let next = rx.urgent.try_recv().ok().or_else(|| turns.pop());
        let frame = match next {
            Some(frame) => frame,
            None => {
                output.flush().await?;
                if finished || (urgent_done && normal_done) {
                    return Ok(());
                }
                tokio::select! {
                    biased;
                    frame = rx.urgent.recv(), if !urgent_done => match frame {
                        Some(frame) => frame,
                        None => {
                            urgent_done = true;
                            continue;
                        }
                    },
                    frame = rx.normal.recv(), if !normal_done => {
                        match frame {
                            Some(frame) => turns.push(frame),
                            None => normal_done = true,
                        }
                        continue;
                    }
                    () = &mut finish => {
                        // Write what is queued, then stop.
                        finished = true;
                        continue;
                    }
                }
            }
        };
        buf.clear();
        frame.encode(&mut buf);
        output.write_all(&buf).await?;
    }
}

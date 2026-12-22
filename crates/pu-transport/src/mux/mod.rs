//! Multiplexed sessions: many daemon connections as channels over one byte
//! stream (a mesh or device session's TLS).
//!
//! The wire contract is `docs/product/machines.md`, "Multiplexed sessions
//! (MACH-013)". In short:
//!
//! - **Handshake.** The server writes `PUMUX 2\n`; the client checks it and
//!   writes `PUMUX 2\n` back. Frames follow in both directions.
//! - **Frames.** 4-byte big-endian length, 1-byte type, 4-byte big-endian
//!   channel id, payload ([`frame`]).
//! - **Channels.** The client opens channels with increasing nonzero ids;
//!   each is one daemon connection on the server.
//! - **Flow control.** Each side sends on a channel only what the other has
//!   granted. A channel starts with a small window that doubles while its
//!   sender runs out and its reader keeps up, and shrinks back when idle or
//!   when memory is short. Every byte of it is charged to the member's
//!   budget ([`crate::budget`]).
//! - **Turns.** Frames are at most 16 KiB, and channels take turns, quiet
//!   ones first.
//! - **Liveness.** The client pings every 5 s and treats two pings in a row
//!   unanswered within 10 s each as a dead session; the server ends one
//!   with nothing received for 60 s.
//!
//! [`serve`] is the server side, [`MuxClient`] the client side. Both are
//! generic over any `AsyncRead`/`AsyncWrite` pair and platform-independent.

mod client;
mod core;
pub mod frame;
mod server;

#[cfg(test)]
mod tests;

pub use self::core::{ChannelAccount, LinePlace, MuxReader, MuxStream, MuxWriter};
pub use client::{ClientConfig, CloseReason, HandshakeError, MuxClient, OpenError};
pub use server::{OpenRefusal, ServeError, ServerConfig, serve, serve_until};

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use self::core::Core;

/// The protocol version this implementation speaks.
pub const VERSION: u32 = 2;
/// The hello line each side writes (`PUMUX 2\n`).
pub const HELLO: &[u8] = b"PUMUX 2\n";
/// A channel's window when it opens (8 KiB): most requests fit, and an idle
/// channel holds no more.
pub const FLOOR_WINDOW: usize = 8 * 1024;
/// The widest a window grows (8 MiB): 1 Gbit/s over 60 ms.
pub const MAX_WINDOW: usize = 8 * 1024 * 1024;
/// What a channel costs besides its window: its state here and its task,
/// with their buffers, in whatever serves it.
pub const CHANNEL_COST: usize = 16 * 1024;

/// How wide a channel's window may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowConfig {
    pub floor: usize,
    pub max: usize,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            floor: FLOOR_WINDOW,
            max: MAX_WINDOW,
        }
    }
}

/// Longest hello line read before giving up on it.
const MAX_HELLO_LINE: usize = 64;
/// How much is written at once.
const WRITE_BATCH: usize = 64 * 1024;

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

/// Write frames as they come until the output fails, or until `finish` has
/// resolved and nothing is left to write.
async fn write_loop<W, F>(core: &Core, mut output: W, finish: F) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    F: Future<Output = ()>,
{
    tokio::pin!(finish);
    let mut finished = false;
    let mut out = Vec::new();
    loop {
        out.clear();
        core.fill(&mut out, WRITE_BATCH);
        if !out.is_empty() {
            output.write_all(&out).await?;
            output.flush().await?;
            continue;
        }
        if finished {
            return Ok(());
        }
        // An idle session keeps no buffer.
        out = Vec::new();
        tokio::select! {
            () = core.work.notified() => {}
            () = &mut finish => finished = true,
        }
    }
}

/// Shrink idle windows for as long as the session lasts.
async fn sweep_loop(core: &Core) {
    let mut tick = tokio::time::interval(self::core::SWEEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        core.sweep();
    }
}

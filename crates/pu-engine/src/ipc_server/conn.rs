//! One IPC connection's two halves, whatever carries them: the daemon's
//! local socket or pipe, or a mesh peer's request channel (C24), which
//! arrives as an in-process stream from the session's mux. Every request
//! handler reads and writes through these, so a peer's request takes
//! exactly the local path (C26: no proxy, no second dispatcher).

use std::io;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};

/// The read half of an IPC connection.
pub(crate) enum ConnReader {
    Local(pu_transport::ReadHalf),
    Peer(PeerReader),
}

/// The write half of an IPC connection.
pub(crate) enum ConnWriter {
    Local(pu_transport::WriteHalf),
    Peer(PeerWriter),
    /// A virtual machine socket's client (C41): local, and it records the
    /// last byte written, so a connection ended mid-line can finish the
    /// line before its closing `Error`.
    Machine {
        half: pu_transport::WriteHalf,
        last: u8,
    },
    /// A connection bound to a device session (C45): local, it records the
    /// last byte written (a session that ends mid-line finishes the line
    /// before its `REVOKED`) and the start of each request's first
    /// response line, for the audit's outcome.
    Device {
        half: pu_transport::WriteHalf,
        last: u8,
        head: Head,
    },
    /// A channel of a device's `pu-device/2` session (C1): as [`Self::Device`],
    /// over the session's mux.
    DeviceChannel {
        half: WriteHalf<DuplexStream>,
        last: u8,
        head: Head,
    },
}

/// The write half of a peer's request channel. It keeps the start of the
/// first response line, which the audit reads for the outcome (C26).
pub(crate) struct PeerWriter {
    half: WriteHalf<DuplexStream>,
    head: Head,
}

/// The most of a first response line kept for the audit.
const HEAD_LIMIT: usize = 4096;

/// The start of a first response line, as written.
#[derive(Default)]
pub(crate) struct Head {
    bytes: Vec<u8>,
    done: bool,
}

impl Head {
    fn record(&mut self, written: &[u8]) {
        if self.done {
            return;
        }
        let line = match written.iter().position(|&b| b == b'\n') {
            Some(end) => {
                self.done = true;
                &written[..end]
            }
            None => written,
        };
        let room = HEAD_LIMIT.saturating_sub(self.bytes.len());
        self.bytes.extend_from_slice(&line[..line.len().min(room)]);
        if self.bytes.len() >= HEAD_LIMIT {
            self.done = true;
        }
    }

    fn line(&self) -> Option<&[u8]> {
        (!self.bytes.is_empty()).then_some(self.bytes.as_slice())
    }
}

/// The read half of a peer's request channel. `peer_sent_or_closed` must
/// answer without waiting, so it polls once and keeps any byte it took.
pub(crate) struct PeerReader {
    inner: Mutex<PeerRead>,
}

struct PeerRead {
    half: ReadHalf<DuplexStream>,
    peeked: Option<u8>,
    /// The poll that found the stream ended or failed; reads report it.
    ended: bool,
}

impl ConnReader {
    pub(crate) fn peer(half: ReadHalf<DuplexStream>) -> Self {
        Self::Peer(PeerReader {
            inner: Mutex::new(PeerRead {
                half,
                peeked: None,
                ended: false,
            }),
        })
    }

    /// Whether the client sent more or hung up, without waiting.
    pub(crate) fn peer_sent_or_closed(&self) -> bool {
        match self {
            Self::Local(half) => half.peer_sent_or_closed(),
            Self::Peer(reader) => {
                let mut read = reader.inner.lock().unwrap_or_else(|e| e.into_inner());
                if read.peeked.is_some() || read.ended {
                    return true;
                }
                let mut byte = [0u8; 1];
                let mut buf = ReadBuf::new(&mut byte);
                let mut cx = Context::from_waker(Waker::noop());
                match Pin::new(&mut read.half).poll_read(&mut cx, &mut buf) {
                    Poll::Ready(Ok(())) if buf.filled().len() == 1 => {
                        read.peeked = Some(byte[0]);
                        true
                    }
                    Poll::Ready(_) => {
                        read.ended = true;
                        true
                    }
                    Poll::Pending => false,
                }
            }
        }
    }
}

impl ConnWriter {
    pub(crate) fn peer(half: WriteHalf<DuplexStream>) -> Self {
        Self::Peer(PeerWriter {
            half,
            head: Head::default(),
        })
    }

    /// This local connection, now bound to a device session (C45).
    pub(crate) fn into_device(self) -> Self {
        match self {
            Self::Local(half) | Self::Machine { half, .. } => Self::Device {
                half,
                last: b'\n',
                head: Head::default(),
            },
            other => other,
        }
    }

    /// A channel of a device's `pu-device/2` session (C1).
    pub(crate) fn device_channel(half: WriteHalf<DuplexStream>) -> Self {
        Self::DeviceChannel {
            half,
            last: b'\n',
            head: Head::default(),
        }
    }

    /// Start recording the next request's first response line (a bound
    /// device connection serves many requests).
    pub(crate) fn restart_head(&mut self) {
        if let Self::Device { head, .. } | Self::DeviceChannel { head, .. } = self {
            *head = Head::default();
        }
    }

    /// A virtual machine socket's writer (C41).
    pub(crate) fn machine(half: pu_transport::WriteHalf) -> Self {
        Self::Machine { half, last: b'\n' }
    }

    /// Whether the last byte written ended a line (always, but for a
    /// virtual machine socket whose write stopped mid-line).
    pub(crate) fn at_line_start(&self) -> bool {
        match self {
            Self::Machine { last, .. }
            | Self::Device { last, .. }
            | Self::DeviceChannel { last, .. } => *last == b'\n',
            _ => true,
        }
    }

    /// The start of the first line written (at most 4 KiB), for a peer, or
    /// since [`Self::restart_head`] for a device connection.
    pub(crate) fn first_line(&self) -> Option<&[u8]> {
        match self {
            Self::Local(_) | Self::Machine { .. } => None,
            Self::Peer(writer) => writer.head.line(),
            Self::Device { head, .. } | Self::DeviceChannel { head, .. } => head.line(),
        }
    }
}

impl AsyncRead for ConnReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(half) => Pin::new(half).poll_read(cx, buf),
            Self::Peer(reader) => {
                let read = reader.inner.get_mut().unwrap_or_else(|e| e.into_inner());
                if let Some(byte) = read.peeked.take() {
                    buf.put_slice(&[byte]);
                    return Poll::Ready(Ok(()));
                }
                if read.ended {
                    // The poll that saw the end may have seen an error; the
                    // next read reports the end again (EOF or the error).
                    read.ended = false;
                }
                Pin::new(&mut read.half).poll_read(cx, buf)
            }
        }
    }
}

impl AsyncWrite for ConnWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Local(half) => Pin::new(half).poll_write(cx, buf),
            Self::Machine { half, last } => {
                let written = Pin::new(half).poll_write(cx, buf);
                if let Poll::Ready(Ok(n @ 1..)) = written {
                    *last = buf[n - 1];
                }
                written
            }
            Self::Device { half, last, head } => {
                let written = Pin::new(half).poll_write(cx, buf);
                if let Poll::Ready(Ok(n @ 1..)) = written {
                    *last = buf[n - 1];
                    head.record(&buf[..n]);
                }
                written
            }
            Self::DeviceChannel { half, last, head } => {
                let written = Pin::new(half).poll_write(cx, buf);
                if let Poll::Ready(Ok(n @ 1..)) = written {
                    *last = buf[n - 1];
                    head.record(&buf[..n]);
                }
                written
            }
            Self::Peer(writer) => {
                let written = Pin::new(&mut writer.half).poll_write(cx, buf);
                if let Poll::Ready(Ok(n)) = written {
                    writer.head.record(&buf[..n]);
                }
                written
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(half) | Self::Machine { half, .. } | Self::Device { half, .. } => {
                Pin::new(half).poll_flush(cx)
            }
            Self::DeviceChannel { half, .. } => Pin::new(half).poll_flush(cx),
            Self::Peer(writer) => Pin::new(&mut writer.half).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(half) | Self::Machine { half, .. } | Self::Device { half, .. } => {
                Pin::new(half).poll_shutdown(cx)
            }
            Self::DeviceChannel { half, .. } => Pin::new(half).poll_shutdown(cx),
            Self::Peer(writer) => Pin::new(&mut writer.half).poll_shutdown(cx),
        }
    }
}

/// Tests split a local stream straight into connection halves.
#[cfg(test)]
pub(crate) trait IntoConn {
    fn into_conn(self) -> (ConnReader, ConnWriter);
}

#[cfg(test)]
impl IntoConn for pu_transport::Stream {
    fn into_conn(self) -> (ConnReader, ConnWriter) {
        let (read, write) = self.into_split();
        (ConnReader::Local(read), ConnWriter::Local(write))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn given_a_peer_channel_should_see_sent_bytes_and_hangups_without_losing_a_byte() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let (read, _write) = tokio::io::split(ours);
        let mut reader = ConnReader::peer(read);

        assert!(!reader.peer_sent_or_closed());
        theirs.write_all(b"ab").await.unwrap();
        assert!(reader.peer_sent_or_closed());
        assert!(reader.peer_sent_or_closed(), "asking twice keeps the byte");
        let mut got = [0u8; 2];
        reader.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ab");

        assert!(!reader.peer_sent_or_closed());
        drop(theirs);
        assert!(reader.peer_sent_or_closed());
        assert_eq!(reader.read(&mut got).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn given_a_peer_channel_should_keep_only_the_first_response_line() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let (_read, write) = tokio::io::split(ours);
        let mut writer = ConnWriter::peer(write);
        assert_eq!(writer.first_line(), None);

        writer.write_all(b"{\"type\":").await.unwrap();
        writer.write_all(b"\"ok\"}\nmore\n").await.unwrap();

        assert_eq!(writer.first_line(), Some(&b"{\"type\":\"ok\"}"[..]));
        let mut got = vec![0u8; 19];
        theirs.read_exact(&mut got).await.unwrap();
        assert_eq!(got, b"{\"type\":\"ok\"}\nmore\n");
    }
}

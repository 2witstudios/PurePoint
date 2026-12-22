//! One IPC connection's two halves, whatever carries them: the daemon's
//! local socket or pipe, or a mesh peer's request channel (C24), which
//! arrives as an in-process stream from the session's mux. Every request
//! handler reads and writes through these, so a peer's request takes
//! exactly the local path (C26: no proxy, no second dispatcher).

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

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
    /// A channel of a device's session (C1): it records the last byte
    /// written (a session that ends mid-line finishes the line before its
    /// closing `Error`) and the start of each request's first response
    /// line, for the audit's outcome.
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
    /// The bound on long lines, for a device's channel (V3.2).
    lines: Option<LongLines>,
}

/// Waiting for a place, across polls: the wait keeps its turn.
type PlaceWait = Pin<Box<dyn Future<Output = Result<OwnedSemaphorePermit, AcquireError>> + Send>>;

/// The bound on what a device's channels hold of unfinished request lines
/// (V3.2). A line is read freely up to `free` bytes; past that the channel
/// needs one of the device's shared places, and until it has one it reads
/// nothing more, so the mux gives the sender no more credit. Nothing is
/// refused. The place a line took is [`ConnReader::take_line_place`]'s
/// caller's once the line is whole, to keep as long as the line; a line no
/// caller claims (a stream's input) gives it back at the next read.
struct LongLines {
    places: Arc<Semaphore>,
    free: usize,
    /// Bytes read of the line not yet ended.
    unended: usize,
    /// The unended line's place.
    place: Option<OwnedSemaphorePermit>,
    waiting: Option<PlaceWait>,
    /// The place of the line that ended last.
    ended: Option<OwnedSemaphorePermit>,
}

impl LongLines {
    /// Ready when the line may be read on: how many bytes, at most.
    fn poll_room(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        self.ended = None;
        if self.place.is_some() {
            return Poll::Ready(Ok(usize::MAX));
        }
        if self.unended < self.free {
            return Poll::Ready(Ok(self.free - self.unended));
        }
        let waiting = self
            .waiting
            .get_or_insert_with(|| Box::pin(self.places.clone().acquire_owned()));
        let place = std::task::ready!(waiting.as_mut().poll(cx));
        self.waiting = None;
        self.place = Some(place.map_err(io::Error::other)?);
        Poll::Ready(Ok(usize::MAX))
    }

    /// Count the bytes just read.
    fn read(&mut self, bytes: &[u8]) {
        match bytes.iter().rposition(|&b| b == b'\n') {
            Some(end) => {
                self.unended = bytes.len() - end - 1;
                self.ended = self.place.take();
            }
            None => self.unended += bytes.len(),
        }
    }
}

impl ConnReader {
    pub(crate) fn peer(half: ReadHalf<DuplexStream>) -> Self {
        Self::peer_with(half, None)
    }

    /// A channel of a device's session (C1): a request line past `free`
    /// bytes takes one of `places` (V3.2).
    pub(crate) fn device_channel(
        half: ReadHalf<DuplexStream>,
        places: Arc<Semaphore>,
        free: usize,
    ) -> Self {
        Self::peer_with(
            half,
            Some(LongLines {
                places,
                free,
                unended: 0,
                place: None,
                waiting: None,
                ended: None,
            }),
        )
    }

    fn peer_with(half: ReadHalf<DuplexStream>, lines: Option<LongLines>) -> Self {
        Self::Peer(PeerReader {
            inner: Mutex::new(PeerRead {
                half,
                peeked: None,
                ended: false,
                lines,
            }),
        })
    }

    /// The place the line just read whole took, if it was a long one (V3.2):
    /// the caller drops it with the line.
    pub(crate) fn take_line_place(&mut self) -> Option<OwnedSemaphorePermit> {
        let Self::Peer(reader) = self else {
            return None;
        };
        let read = reader.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        read.lines.as_mut()?.ended.take()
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

    /// A channel of a device's `pu-device/2` session (C1).
    pub(crate) fn device_channel(half: WriteHalf<DuplexStream>) -> Self {
        Self::DeviceChannel {
            half,
            last: b'\n',
            head: Head::default(),
        }
    }

    /// Start recording the next request's first response line (a
    /// device channel serves many requests).
    pub(crate) fn restart_head(&mut self) {
        if let Self::DeviceChannel { head, .. } = self {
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
            Self::Machine { last, .. } | Self::DeviceChannel { last, .. } => *last == b'\n',
            _ => true,
        }
    }

    /// The start of the first line written (at most 4 KiB), for a peer, or
    /// since [`Self::restart_head`] for a device channel.
    pub(crate) fn first_line(&self) -> Option<&[u8]> {
        match self {
            Self::Local(_) | Self::Machine { .. } => None,
            Self::Peer(writer) => writer.head.line(),
            Self::DeviceChannel { head, .. } => head.line(),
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
                let room = match &mut read.lines {
                    Some(lines) => std::task::ready!(lines.poll_room(cx))?,
                    None => usize::MAX,
                };
                if let Some(byte) = read.peeked.take() {
                    buf.put_slice(&[byte]);
                    if let Some(lines) = &mut read.lines {
                        lines.read(&[byte]);
                    }
                    return Poll::Ready(Ok(()));
                }
                if read.ended {
                    // The poll that saw the end may have seen an error; the
                    // next read reports the end again (EOF or the error).
                    read.ended = false;
                }
                let Some(lines) = &mut read.lines else {
                    return Pin::new(&mut read.half).poll_read(cx, buf);
                };
                let room = room.min(buf.remaining());
                let mut limited = ReadBuf::new(buf.initialize_unfilled_to(room));
                std::task::ready!(Pin::new(&mut read.half).poll_read(cx, &mut limited))?;
                let got = limited.filled().len();
                lines.read(limited.filled());
                buf.advance(got);
                Poll::Ready(Ok(()))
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
            Self::Local(half) | Self::Machine { half, .. } => Pin::new(half).poll_flush(cx),
            Self::DeviceChannel { half, .. } => Pin::new(half).poll_flush(cx),
            Self::Peer(writer) => Pin::new(&mut writer.half).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local(half) | Self::Machine { half, .. } => Pin::new(half).poll_shutdown(cx),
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

    /// V3.2: past the free length a line needs a place, and nothing more of
    /// it is read without one; its reader keeps the place it claims, and an
    /// unclaimed one goes back at the next read.
    #[tokio::test]
    async fn given_a_long_line_should_read_on_only_with_a_place() {
        use tokio::io::{AsyncBufReadExt as _, BufReader};
        let places = Arc::new(Semaphore::new(1));
        let elsewhere = places.clone().try_acquire_owned().unwrap();
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let (read, _write) = tokio::io::split(ours);
        let mut reader = BufReader::new(ConnReader::device_channel(read, places.clone(), 8));
        let mut line = Vec::new();

        // Short lines count from their own newline, several in one read.
        theirs.write_all(b"1234567\n1234567\n").await.unwrap();
        for _ in 0..2 {
            line.clear();
            reader.read_until(b'\n', &mut line).await.unwrap();
            assert_eq!(line, b"1234567\n");
            assert!(reader.get_mut().take_line_place().is_none());
        }

        theirs.write_all(b"12345678, a long line\n").await.unwrap();
        line.clear();
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            reader.read_until(b'\n', &mut line),
        )
        .await;
        assert!(waited.is_err(), "{line:?}");
        assert_eq!(line, b"12345678", "only the free part is read");

        drop(elsewhere);
        reader.read_until(b'\n', &mut line).await.unwrap();
        assert_eq!(line, b"12345678, a long line\n");
        assert_eq!(places.available_permits(), 0, "held by the line");
        let claimed = reader.get_mut().take_line_place();
        assert!(claimed.is_some());
        drop(claimed);
        assert_eq!(places.available_permits(), 1);

        // Nobody claims a stream's input: the next read gives it back.
        theirs.write_all(b"another long line\n").await.unwrap();
        reader.read_until(b'\n', &mut Vec::new()).await.unwrap();
        assert_eq!(places.available_permits(), 0);
        theirs.write_all(b"x").await.unwrap();
        assert_eq!(reader.read_u8().await.unwrap(), b'x');
        assert_eq!(places.available_permits(), 1);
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

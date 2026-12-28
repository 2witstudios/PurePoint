//! One IPC connection's two halves, whatever carries them: the daemon's
//! local socket or pipe, or a mesh peer's request channel (C24), which
//! arrives as a channel of the session's mux. Every request
//! handler reads and writes through these, so a peer's request takes
//! exactly the local path (C26: no proxy, no second dispatcher).

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use pu_transport::budget::Charge;
use pu_transport::mux::{ChannelAccount, LinePlace, MuxReader, MuxWriter};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The read half of an IPC connection.
pub(crate) enum ConnReader {
    Local(LocalReader),
    Peer(PeerReader),
}

/// The write half of an IPC connection.
pub(crate) enum ConnWriter {
    /// It keeps the last byte written, so a connection ended mid-line can
    /// finish the line before its closing `Error` (C41).
    Local {
        half: pu_transport::WriteHalf,
        last: u8,
        /// The audit's line for the request being answered, written with
        /// the first line of the answer.
        asked: Option<Box<Asked>>,
    },
    Peer(PeerWriter),
    /// A channel of a device's session (C1): it records the last byte
    /// written (a session that ends mid-line finishes the line before its
    /// closing `Error`) and the start of each request's first response
    /// line, for the audit's outcome.
    DeviceChannel {
        half: MuxWriter,
        last: u8,
        head: Head,
    },
}

/// The write half of a peer's request channel. It keeps the start of the
/// first response line, which the audit reads for the outcome (C26).
pub(crate) struct PeerWriter {
    half: MuxWriter,
    head: Head,
    last: u8,
    used: String,
}

/// A request the audit records ([`crate::audit`]).
pub(crate) struct Asked {
    head: Head,
    entry: crate::audit::Entry,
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

/// The read half of a local connection. It ends with the client, and while a
/// request of an agent is served also with that agent's run: whatever
/// survives the run reads no more of a stream and sends no more into one.
pub(crate) struct LocalReader {
    half: pu_transport::ReadHalf,
    over: Option<Over>,
}

enum Over {
    When(Pin<Box<dyn Future<Output = ()> + Send + Sync>>),
    Now,
}

/// The read half of a peer's request channel. A long line has its memory
/// set aside in the member's budget before it is read in.
pub(crate) struct PeerReader {
    half: MuxReader,
    long: LongLine,
}

enum LongLine {
    None,
    /// Waiting for room; kept here so an interrupted read keeps its turn.
    Waiting(Pin<Box<dyn Future<Output = LinePlace> + Send + Sync>>),
    Held(LinePlace),
    /// Read: what it takes.
    Read(#[allow(dead_code)] Charge),
}

impl ConnReader {
    pub(crate) fn local(half: pu_transport::ReadHalf) -> Self {
        Self::Local(LocalReader { half, over: None })
    }

    /// End a local connection once `over` completes, if it does before
    /// [`Self::is_over`].
    pub(crate) fn ends_with(
        &mut self,
        over: Option<impl Future<Output = ()> + Send + Sync + 'static>,
    ) {
        if let Self::Local(reader) = self {
            reader.over = over.map(|over| Over::When(Box::pin(over)));
        }
    }

    /// Whether [`Self::ends_with`] ended it already. If not, only the client
    /// ends it from here on.
    pub(crate) fn is_over(&mut self) -> bool {
        match self {
            Self::Local(reader) => matches!(reader.over.take(), Some(Over::Now)),
            Self::Peer(_) => false,
        }
    }

    pub(crate) fn peer(half: MuxReader) -> Self {
        Self::Peer(PeerReader {
            half,
            long: LongLine::None,
        })
    }

    /// Whether the client sent more or hung up, without waiting.
    pub(crate) fn peer_sent_or_closed(&self) -> bool {
        match self {
            Self::Local(reader) => reader.half.peer_sent_or_closed(),
            Self::Peer(reader) => reader.half.is_ready(),
        }
    }

    /// A request on this connection was authorized: from now on what it
    /// holds counts as the member's own.
    pub(crate) fn prove(&self) {
        if let Some(account) = self.account() {
            account.prove();
        }
    }

    /// What a peer's connection is charged to; `None` for a local one.
    pub(crate) fn account(&self) -> Option<ChannelAccount> {
        match self {
            Self::Local(_) => None,
            Self::Peer(reader) => Some(reader.half.account()),
        }
    }

    /// Wait for the memory a line of up to `bytes` needs, then hold it until
    /// [`Self::release_line`]. Cancel-safe: asked again, it keeps its place
    /// in the queue.
    pub(crate) async fn line_room(&mut self, bytes: usize) {
        let Self::Peer(reader) = self else { return };
        if matches!(reader.long, LongLine::None) {
            reader.long = LongLine::Waiting(Box::pin(reader.half.reserve_line(bytes)));
        }
        std::future::poll_fn(|cx| {
            if let LongLine::Waiting(room) = &mut reader.long {
                reader.long = LongLine::Held(ready!(room.as_mut().poll(cx)));
            }
            Poll::Ready(())
        })
        .await;
    }

    /// The long line was read, and is `bytes` long.
    pub(crate) fn line_read(&mut self, bytes: usize) {
        let Self::Peer(reader) = self else { return };
        reader.long = match std::mem::replace(&mut reader.long, LongLine::None) {
            LongLine::Held(place) => LongLine::Read(place.read(bytes)),
            other => other,
        };
    }

    /// The last line is done with.
    pub(crate) fn release_line(&mut self) {
        if let Self::Peer(reader) = self {
            reader.long = LongLine::None;
        }
    }
}

impl ConnWriter {
    pub(crate) fn peer(half: MuxWriter) -> Self {
        Self::Peer(PeerWriter {
            half,
            head: Head::default(),
            last: b'\n',
            used: String::new(),
        })
    }

    /// A channel of a device's session (C1).
    pub(crate) fn device_channel(half: MuxWriter) -> Self {
        Self::DeviceChannel {
            half,
            last: b'\n',
            head: Head::default(),
        }
    }

    /// What a peer's connection is charged to; `None` for a local one.
    pub(crate) fn account(&self) -> Option<ChannelAccount> {
        match self {
            Self::Local { .. } => None,
            Self::Peer(writer) => Some(writer.half.account()),
            Self::DeviceChannel { half, .. } => Some(half.account()),
        }
    }

    /// Start recording the next request's first response line (a
    /// device channel serves many requests).
    pub(crate) fn restart_head(&mut self) {
        if let Self::DeviceChannel { head, .. } = self {
            *head = Head::default();
        }
    }

    pub(crate) fn local(half: pu_transport::WriteHalf) -> Self {
        Self::Local {
            half,
            last: b'\n',
            asked: None,
        }
    }

    /// The next line answers the request that `entry` records. A request
    /// before it that got no answer is recorded as that.
    pub(crate) fn answers(&mut self, entry: Option<crate::audit::Entry>) {
        if let Self::Local { asked, .. } = self {
            *asked = entry.map(|entry| {
                Box::new(Asked {
                    head: Head::default(),
                    entry,
                })
            });
        }
    }

    /// The call that is answered next went by the rules `used`, for the audit.
    pub(crate) fn went_by(&mut self, used: String) {
        match self {
            Self::Local { asked, .. } => {
                if let Some(asked) = asked {
                    asked.entry.went_by(used);
                }
            }
            Self::Peer(writer) => writer.used = used,
            Self::DeviceChannel { .. } => {}
        }
    }

    /// What a peer's call went by.
    pub(crate) fn used(&self) -> String {
        match self {
            Self::Peer(writer) => writer.used.clone(),
            Self::Local { .. } | Self::DeviceChannel { .. } => String::new(),
        }
    }

    /// Whether the last byte written ended a line (always, but for a write
    /// that stopped mid-line).
    pub(crate) fn at_line_start(&self) -> bool {
        match self {
            Self::Local { last, .. } | Self::DeviceChannel { last, .. } => *last == b'\n',
            Self::Peer(writer) => writer.last == b'\n',
        }
    }

    /// The start of the first line written (at most 4 KiB), for a peer, or
    /// since [`Self::restart_head`] for a device channel.
    pub(crate) fn first_line(&self) -> Option<&[u8]> {
        match self {
            Self::Local { .. } => None,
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
            Self::Local(reader) => {
                if let Some(Over::When(over)) = &mut reader.over
                    && over.as_mut().poll(cx).is_ready()
                {
                    reader.over = Some(Over::Now);
                }
                match reader.over {
                    Some(Over::Now) => Poll::Ready(Ok(())),
                    _ => Pin::new(&mut reader.half).poll_read(cx, buf),
                }
            }
            Self::Peer(reader) => Pin::new(&mut reader.half).poll_read(cx, buf),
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
            Self::Local { half, last, asked } => {
                let written = Pin::new(half).poll_write(cx, buf);
                if let Poll::Ready(Ok(n @ 1..)) = written {
                    *last = buf[n - 1];
                    if let Some(request) = asked {
                        request.head.record(&buf[..n]);
                    }
                    if let Some(request) = asked.take_if(|request| request.head.done) {
                        request.entry.answered(&request.head.bytes);
                    }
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
                if let Poll::Ready(Ok(n @ 1..)) = written {
                    writer.last = buf[n - 1];
                    writer.head.record(&buf[..n]);
                }
                written
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local { half, .. } => Pin::new(half).poll_flush(cx),
            Self::DeviceChannel { half, .. } => Pin::new(half).poll_flush(cx),
            Self::Peer(writer) => Pin::new(&mut writer.half).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Local { half, .. } => Pin::new(half).poll_shutdown(cx),
            Self::DeviceChannel { half, .. } => Pin::new(half).poll_shutdown(cx),
            Self::Peer(writer) => Pin::new(&mut writer.half).poll_shutdown(cx),
        }
    }
}

/// One channel of a mux session in memory, as the daemon serves it and as
/// the client holds it.
#[cfg(test)]
pub(crate) async fn channel() -> (pu_transport::mux::MuxStream, ClientEnd) {
    channel_for(pu_transport::budget::Member::standalone(64 * 1024 * 1024)).await
}

/// [`channel`], what it holds charged to `member`.
#[cfg(test)]
pub(crate) async fn channel_for(
    member: pu_transport::budget::Member,
) -> (pu_transport::mux::MuxStream, ClientEnd) {
    use pu_transport::mux::{self, ClientConfig, MuxClient, ServerConfig};
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (opened, mut channels) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (read, write) = tokio::io::split(near);
        let accept = |stream| {
            let _ = opened.send(stream);
            Ok(())
        };
        let _ = mux::serve(read, write, accept, ServerConfig::new(member)).await;
    });
    let (read, write) = tokio::io::split(far);
    let session = MuxClient::handshake(read, write, ClientConfig::default())
        .await
        .expect("a mux session");
    let (read, write) = session.open().await.expect("a channel");
    let end = ClientEnd {
        half: tokio::io::join(read, write),
        _session: session,
    };
    (channels.recv().await.expect("the channel"), end)
}

/// The client's end of a [`channel`], with the session it belongs to.
#[cfg(test)]
pub(crate) struct ClientEnd {
    half: tokio::io::Join<MuxReader, MuxWriter>,
    _session: pu_transport::mux::MuxClient,
}

#[cfg(test)]
impl AsyncRead for ClientEnd {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.half).poll_read(cx, buf)
    }
}

#[cfg(test)]
impl AsyncWrite for ClientEnd {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.half).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.half).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.half).poll_shutdown(cx)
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
        (ConnReader::local(read), ConnWriter::local(write))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// Until what the client did has crossed the session.
    async fn sent_or_closed(reader: &ConnReader) {
        let crossed = async {
            while !reader.peer_sent_or_closed() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), crossed)
            .await
            .expect("the client's bytes or end");
    }

    #[tokio::test]
    async fn given_a_peer_channel_should_see_sent_bytes_and_hangups_without_losing_a_byte() {
        let (ours, mut theirs) = channel().await;
        let mut reader = ConnReader::peer(ours.reader);

        assert!(!reader.peer_sent_or_closed());
        theirs.write_all(b"ab").await.unwrap();
        sent_or_closed(&reader).await;
        assert!(reader.peer_sent_or_closed(), "asking twice keeps the byte");
        let mut got = [0u8; 2];
        reader.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ab");

        assert!(!reader.peer_sent_or_closed());
        theirs.shutdown().await.unwrap();
        sent_or_closed(&reader).await;
        assert_eq!(reader.read(&mut got).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn given_a_peer_channel_should_keep_only_the_first_response_line() {
        let (ours, mut theirs) = channel().await;
        let mut writer = ConnWriter::peer(ours.writer);
        assert_eq!(writer.first_line(), None);

        writer.write_all(b"{\"type\":").await.unwrap();
        writer.write_all(b"\"ok\"}\nmore\n").await.unwrap();

        assert_eq!(writer.first_line(), Some(&b"{\"type\":\"ok\"}"[..]));
        let mut got = vec![0u8; 19];
        theirs.read_exact(&mut got).await.unwrap();
        assert_eq!(got, b"{\"type\":\"ok\"}\nmore\n");
    }

    /// V7: the part of a line over 8 KiB is read in only with room in the
    /// member's budget, given back when the next line is asked for.
    #[tokio::test]
    async fn given_a_long_line_should_wait_for_room_then_give_it_back() {
        use super::super::{Frame, MAX_MESSAGE_SIZE, SHORT_LINE, read_frame};
        let member = pu_transport::budget::Member::standalone(4 * 1024 * 1024);
        let (ours, mut theirs) = channel_for(member.clone()).await;
        let idle = member.used();
        let taken = member.charge(member.free() - SHORT_LINE, false).await;
        let mut reader = tokio::io::BufReader::new(ConnReader::peer(ours.reader));
        let mut pending = Vec::new();
        let long = "x".repeat(100 * 1024);
        let line_len = long.len() + 1;
        let sent = format!("short\n{long}\nnext\n");
        let sending = tokio::spawn(async move {
            theirs.write_all(sent.as_bytes()).await.unwrap();
            theirs
        });

        let short = read_frame(&mut reader, &mut pending).await.unwrap();
        let wait = std::time::Duration::from_millis(100);
        // Interrupted, it holds only the short part, and keeps its turn.
        for _ in 0..2 {
            let waited = tokio::time::timeout(wait, read_frame(&mut reader, &mut pending)).await;
            assert!(waited.is_err());
            assert_eq!(pending.len(), SHORT_LINE);
        }
        drop(taken);
        let line = read_frame(&mut reader, &mut pending).await.unwrap();
        let held = member.used();
        let next = read_frame(&mut reader, &mut pending).await.unwrap();

        assert_eq!(short, Frame::Line("short\n".into()));
        assert_eq!(line, Frame::Line(format!("{long}\n")));
        // What the line didn't take of its place is given back at once.
        let place = idle + MAX_MESSAGE_SIZE as usize;
        assert!((idle + line_len..place).contains(&held), "{held}");
        assert_eq!(next, Frame::Line("next\n".into()));
        assert!(member.used() < held);
        drop(sending.await.unwrap());
    }
}

//! Unix domain sockets: the daemon's original transport, unchanged.
use std::io;
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};

use crate::{Endpoint, PeerIdentity};

pub struct Stream(UnixStream);
pub struct ReadHalf(OwnedReadHalf);
pub struct WriteHalf(OwnedWriteHalf);

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Clears the way to bind `path`: a stale socket this user owns is removed;
/// anything else there (a regular file, a directory, a symlink, another user's
/// socket) is refused and left exactly as it is (MESH-LOCAL). Callers hold the
/// daemon lock, so a socket of ours at `path` is stale.
pub(crate) fn remove_stale_socket(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("refusing to replace {}: it is not a socket", path.display()),
        ));
    }
    if meta.uid() != euid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to replace {}: the socket belongs to another user",
                path.display()
            ),
        ));
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

impl Stream {
    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        let (r, w) = self.0.into_split();
        (ReadHalf(r), WriteHalf(w))
    }
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_write(buf)
    }
}

impl ReadHalf {
    // Tokio may not yet have registered a readiness event for an
    // already-visible EOF, so ask the kernel.
    pub fn peer_sent_or_closed(&self) -> bool {
        let mut byte = 0u8;
        // SAFETY: valid fd, one-byte buffer, non-blocking peek.
        let result = unsafe {
            libc::recv(
                self.0.as_ref().as_raw_fd(),
                (&mut byte as *mut u8).cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        result >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock
    }
}

impl WriteHalf {
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_write(buf)
    }
}

/// How long `connect` keeps retrying a full listen backlog before giving up, as long as
/// Windows waits for a busy pipe.
const BACKLOG_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
const FIRST_PAUSE: std::time::Duration = std::time::Duration::from_millis(2);
const MAX_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// Connects to the daemon. A daemon that is alive can still refuse: its listen backlog is
/// capped by the OS (`kern.ipc.somaxconn`, 128 on macOS; the listener already asks for the
/// most the OS allows), and a burst of more local connects than that, such as a swarm
/// opening mux channels (MESH-ISSUE.27), finds it full. macOS refuses those with
/// ECONNREFUSED and Linux with EAGAIN. While the pid file names a live process, both are
/// retried with backoff for up to [`BACKLOG_WAIT`]. With no pid file, or one naming a dead
/// process, a refusal means no daemon and is returned at once, so a dead daemon's socket
/// still starts a new one without delay.
pub async fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
    let deadline = tokio::time::Instant::now() + BACKLOG_WAIT;
    let mut pause = FIRST_PAUSE;
    loop {
        match UnixStream::connect(endpoint.socket_path()).await {
            Ok(stream) => return Ok(Stream(stream)),
            Err(e)
                if backlog_full(&e)
                    && tokio::time::Instant::now() < deadline
                    && daemon_alive(endpoint) =>
            {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(MAX_PAUSE);
            }
            Err(e) => return Err(e),
        }
    }
}

/// How a live listener with a full backlog refuses a connect: ECONNREFUSED on macOS,
/// EAGAIN on Linux.
fn backlog_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::WouldBlock
    )
}

/// Whether the endpoint's pid file names a process that is running.
fn daemon_alive(endpoint: &Endpoint) -> bool {
    let Some(pid) = std::fs::read_to_string(endpoint.pid_path())
        .ok()
        .and_then(|text| text.trim().parse::<libc::pid_t>().ok())
        .filter(|pid| *pid > 0)
    else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub struct Listener(UnixListener);

impl Listener {
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let path = endpoint.socket_path();
        remove_stale_socket(path)?;
        let listener = UnixListener::bind(path)?;
        // Owner-only whatever the umask. Connections accepted before this are
        // still held to the peer check in `accept`.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self(listener))
    }

    pub async fn accept(&mut self) -> io::Result<(Stream, PeerIdentity)> {
        let (stream, _addr) = self.0.accept().await?;
        let cred = stream.peer_cred().ok();
        let peer = PeerIdentity {
            pid: cred
                .as_ref()
                .and_then(|c| c.pid())
                .and_then(|p| u32::try_from(p).ok()),
            user: if crate::same_user(cred.map(|c| c.uid()), euid()) {
                crate::PeerUser::Same
            } else {
                crate::PeerUser::Other
            },
        };
        Ok((Stream(stream), peer))
    }
}

macro_rules! fwd_read {
    ($t:ty) => {
        impl AsyncRead for $t {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_read(cx, buf)
            }
        }
    };
}
macro_rules! fwd_write {
    ($t:ty) => {
        impl AsyncWrite for $t {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Pin::new(&mut self.0).poll_write(cx, buf)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_flush(cx)
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }
    };
}
fwd_read!(Stream);
fwd_write!(Stream);
fwd_read!(ReadHalf);
fwd_write!(WriteHalf);

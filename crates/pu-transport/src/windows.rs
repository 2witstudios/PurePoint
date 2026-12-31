//! Private named pipes (WIN-1.2, `docs/research/windows-ipc.md`).
use std::io;
use std::os::windows::io::AsRawHandle;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer};

use crate::win_sys::{self, PeerState, PipeSecurity, Sid};
use crate::{Endpoint, PeerIdentity};

const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;
/// How long `connect` waits for a free instance before giving up.
const BUSY_WAIT: Duration = Duration::from_secs(2);

enum Pipe {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

impl Pipe {
    fn poll_read_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self {
            Pipe::Server(p) => p.poll_read_ready(cx),
            Pipe::Client(p) => p.poll_read_ready(cx),
        }
    }
    fn poll_write_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self {
            Pipe::Server(p) => p.poll_write_ready(cx),
            Pipe::Client(p) => p.poll_write_ready(cx),
        }
    }
    fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Pipe::Server(p) => p.try_read(buf),
            Pipe::Client(p) => p.try_read(buf),
        }
    }
    fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Pipe::Server(p) => p.try_write(buf),
            Pipe::Client(p) => p.try_write(buf),
        }
    }
    fn raw(&self) -> std::os::windows::io::RawHandle {
        match self {
            Pipe::Server(p) => p.as_raw_handle(),
            Pipe::Client(p) => p.as_raw_handle(),
        }
    }
}

/// Bytes (or EOF) pulled forward by a disconnect probe, served to the next read.
#[derive(Default)]
struct Stash {
    bytes: Vec<u8>,
    eof: bool,
}

struct Shared {
    pipe: Pipe,
    stash: Mutex<Stash>,
}

pub struct Stream(Arc<Shared>);
pub struct ReadHalf(Arc<Shared>);
pub struct WriteHalf(Arc<Shared>);

impl Stream {
    fn new(pipe: Pipe) -> Self {
        Stream(Arc::new(Shared {
            pipe,
            stash: Mutex::new(Stash::default()),
        }))
    }
    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        (ReadHalf(self.0.clone()), WriteHalf(self.0))
    }
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.pipe.try_write(buf)
    }

    /// The client's user from the connection's own security context.
    /// Impersonation needs a completed read: readiness means tokio's
    /// read-ahead has done one, and the bytes stay in its buffer for the
    /// next read.
    pub(crate) async fn confirm_peer(&self) -> crate::PeerUser {
        let Pipe::Server(pipe) = &self.0.pipe else {
            return crate::PeerUser::Other;
        };
        let token_user = match pipe.readable().await {
            Ok(()) => win_sys::pipe_client_token_sid(pipe.as_raw_handle()).ok(),
            Err(_) => None,
        };
        match win_sys::current_user_sid() {
            Ok(me) => crate::connection_peer_user(token_user, &me),
            Err(_) => crate::PeerUser::Other,
        }
    }
}

impl Stream {
    /// The program of the process that serves this pipe, which is the same
    /// user's and may serve this one, as is the pipe.
    pub fn served_by(&self) -> io::Result<std::path::PathBuf> {
        let refused = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
        let Pipe::Client(pipe) = &self.0.pipe else {
            return Err(io::Error::other("this end serves the pipe itself"));
        };
        let pipe = pipe.as_raw_handle();
        let me = win_sys::current_user_sid()?;
        let owner = win_sys::pipe_owner(pipe)?;
        if owner != me {
            return Err(refused(format!("the pipe belongs to {owner}")));
        }
        let pid = win_sys::pipe_server_pid(pipe)?;
        // Until all is looked at, so that the number stays this process's.
        let _held = win_sys::open_process(pid)?;
        verify_user(pid, &me)?.map_err(refused)?;
        let program = win_sys::process_image(pid)?;
        if !win_sys::process_alive(pid) || win_sys::pipe_server_pid(pipe)? != pid {
            return Err(refused(format!("its process has just ended (pid {pid})")));
        }
        Ok(program)
    }
}

impl ReadHalf {
    pub fn peer_sent_or_closed(&self) -> bool {
        self.0.peer_sent_or_closed()
    }
}

impl WriteHalf {
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.pipe.try_write(buf)
    }
}

impl Shared {
    fn peer_sent_or_closed(&self) -> bool {
        let mut stash = self.stash.lock().unwrap_or_else(|e| e.into_inner());
        if stash.eof || !stash.bytes.is_empty() {
            return true;
        }
        match win_sys::peek(self.pipe.raw()) {
            PeerState::Gone(_) | PeerState::Pending(_) => return true,
            PeerState::Idle => {}
        }
        // Tokio reads ahead into its own buffer, which PeekNamedPipe cannot
        // see: pull anything already there into the stash.
        let mut buf = [0u8; 4096];
        match self.pipe.try_read(&mut buf) {
            Ok(0) => {
                stash.eof = true;
                true
            }
            Ok(n) => {
                stash.bytes.extend_from_slice(&buf[..n]);
                true
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => false,
            Err(_) => true,
        }
    }

    fn poll_read(&self, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        {
            let mut stash = self.stash.lock().unwrap_or_else(|e| e.into_inner());
            if !stash.bytes.is_empty() {
                let n = stash.bytes.len().min(buf.remaining());
                buf.put_slice(&stash.bytes[..n]);
                stash.bytes.drain(..n);
                return Poll::Ready(Ok(()));
            }
            if stash.eof {
                return Poll::Ready(Ok(()));
            }
        }
        loop {
            ready!(self.pipe.poll_read_ready(cx))?;
            match self.pipe.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                // A closed peer is end-of-stream, as on a socket.
                Err(e) if e.raw_os_error() == Some(109) => return Poll::Ready(Ok(())),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }

    fn poll_write(&self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        loop {
            ready!(self.pipe.poll_write_ready(cx))?;
            match self.pipe.try_write(buf) {
                Ok(n) => return Poll::Ready(Ok(n)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

macro_rules! pipe_io {
    ($t:ty) => {
        impl AsyncRead for $t {
            fn poll_read(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                self.0.poll_read(cx, buf)
            }
        }
        impl AsyncWrite for $t {
            fn poll_write(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                self.0.poll_write(cx, buf)
            }
            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            // Pipes have no half-close; the connection ends when both halves drop.
            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }
    };
}
pipe_io!(Stream);
pipe_io!(ReadHalf);
pipe_io!(WriteHalf);

/// Verify who owns the pipe before sending anything (pipe names are global).
fn verify_server(client: &NamedPipeClient, endpoint: &Endpoint, me: &Sid) -> io::Result<()> {
    let refused = |why: String| {
        let why = format!("refusing {}: {why}", endpoint.display());
        io::Error::new(io::ErrorKind::PermissionDenied, why)
    };
    let pid = win_sys::pipe_server_pid(client.as_raw_handle())?;
    verify_user(pid, me)?.map_err(refused)?;
    // A same-user impostor passes the SID check; the daemon's pid file
    // names the real server. A pid file whose process is gone is stale.
    if let Some(expected) = std::fs::read_to_string(endpoint.pid_path())
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        && expected != pid
        && win_sys::process_alive(expected)
    {
        return Err(refused(format!(
            "served by pid {pid}, but the daemon is pid {expected}"
        )));
    }
    Ok(())
}

/// Whether the process `pid` may serve this one: it is the same user's, and
/// not a sandboxed or lower-integrity one, which has that user too but must
/// not serve a more trusted client. Why not, if it can be told.
fn verify_user(pid: u32, me: &Sid) -> io::Result<Result<(), String>> {
    let sid = win_sys::process_user_sid(pid)?;
    if &sid != me {
        return Ok(Err(format!("served by another user ({sid}, pid {pid})")));
    }
    let client_integrity = win_sys::current_token_trust()?.integrity;
    let server = win_sys::process_trust(pid)?;
    Ok(
        match win_sys::untrusted_server_reason(server, client_integrity) {
            Some(reason) => Err(format!("{reason} (pid {pid})")),
            None => Ok(()),
        },
    )
}

async fn open(name: &str) -> io::Result<NamedPipeClient> {
    let deadline = Instant::now() + BUSY_WAIT;
    loop {
        match ClientOptions::new().open(name) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            opened => return opened,
        }
    }
}

/// The pipe `name` of another program than the daemon. Whoever serves it is
/// not looked at yet: [`Stream::served_by`].
pub async fn open_pipe(name: &str) -> io::Result<Stream> {
    Ok(Stream::new(Pipe::Client(open(name).await?)))
}

/// One instance of the pipe `name`, for this user alone, as the daemon's.
pub fn serve_pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    PipeSecurity::current_user()?.create(name, first)
}

/// The user this process runs as, as `S-1-…`.
pub fn current_user() -> io::Result<String> {
    Ok(win_sys::current_user_sid()?.to_string())
}

pub async fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
    let me = win_sys::current_user_sid()?;
    let client = open(endpoint.pipe_name()).await?;
    verify_server(&client, endpoint, &me)?;
    Ok(Stream::new(Pipe::Client(client)))
}

pub struct Listener {
    name: String,
    security: PipeSecurity,
    me: Sid,
    next: NamedPipeServer,
}

impl Listener {
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        // Only the server creates the socket's directory (it holds the pid
        // file); naming it never does. The name is the same either way.
        if let Some(parent) = endpoint
            .socket_path()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let security = PipeSecurity::current_user()?;
        let next = security.create(endpoint.pipe_name(), true).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("{} is already owned by another process", endpoint.display()),
                )
            } else {
                e
            }
        })?;
        Ok(Self {
            name: endpoint.pipe_name().to_owned(),
            security,
            me: win_sys::current_user_sid()?,
            next,
        })
    }

    pub async fn accept(&mut self) -> io::Result<(Stream, PeerIdentity)> {
        let result = self.next.connect().await;
        // Always have a listening instance before handing one off: with none,
        // clients see "not found" instead of a retryable busy pipe.
        let fresh = self.security.create(&self.name, false)?;
        let connected = std::mem::replace(&mut self.next, fresh);
        result?;
        let pid = win_sys::pipe_client_pid(connected.as_raw_handle()).ok();
        // A medium-integrity daemon cannot open the token of an elevated
        // client (an administrator's SSH session): its DACL grants only
        // Administrators and SYSTEM. That leaves the identity pending.
        let process_user = pid.and_then(|p| win_sys::process_user_sid(p).ok());
        Ok((
            Stream::new(Pipe::Server(connected)),
            PeerIdentity {
                pid,
                user: crate::process_peer_user(process_user, &self.me),
            },
        ))
    }
}

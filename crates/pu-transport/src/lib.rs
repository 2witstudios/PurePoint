//! Daemon IPC endpoints for every platform.
//!
//! The daemon protocol (newline-delimited JSON, see `docs/reference/ipc-api.md`)
//! is transport-agnostic. This crate supplies the byte streams:
//!
//! - **Unix**: a Unix domain socket at the socket path (`~/.pu/daemon.sock`),
//!   mode 0600, peers checked by uid.
//! - **Windows**: a named pipe whose name is derived from the normalized socket
//!   path (DEC-2), created with an owner-only DACL, peers checked by user SID,
//!   and servers verified by clients (user SID, plus the PID recorded in the
//!   socket's `.pid` file) because pipe names are global.
//!
//! The socket path stays the stem of the pid, lock and `.projects.json` files
//! on every platform; only the stream changes.

#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub mod budget;
pub mod mux;
pub mod sign_in;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as imp;

#[cfg(windows)]
pub mod naming;
#[cfg(windows)]
pub mod signal;
#[cfg(windows)]
mod win_sys;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;
#[cfg(windows)]
pub use windows::current_user;
/// For tests that stand in for another program.
#[cfg(windows)]
#[doc(hidden)]
pub use windows::serve_pipe;

/// The pipe `name` of another program than the daemon. Ask
/// [`Stream::served_by`] before anything is sent.
#[cfg(windows)]
pub async fn open_pipe(name: &str) -> io::Result<Stream> {
    windows::open_pipe(name).await.map(Stream)
}

/// Where a daemon listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    socket_path: PathBuf,
    #[cfg(windows)]
    pipe_name: String,
}

impl Endpoint {
    /// The endpoint for a daemon whose socket path is `socket_path`.
    ///
    /// On Windows the pipe name hashes the socket's canonical path; this
    /// never creates anything (see `naming`); only [`Listener::bind`] does.
    pub fn for_socket(socket_path: &Path) -> io::Result<Self> {
        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            #[cfg(windows)]
            pipe_name: naming::pipe_name_for_socket(socket_path)?,
        })
    }

    /// The socket path this endpoint was derived from.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The `<socket>.pid` file the daemon writes.
    pub fn pid_path(&self) -> PathBuf {
        let mut p = self.socket_path.as_os_str().to_os_string();
        p.push(".pid");
        PathBuf::from(p)
    }

    /// The Windows pipe name (`\\.\pipe\purepoint-<hash>-daemon`).
    #[cfg(windows)]
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    /// Human-readable address for logs and errors.
    pub fn display(&self) -> String {
        #[cfg(windows)]
        return format!("{} ({})", self.pipe_name, self.socket_path.display());
        #[cfg(not(windows))]
        return self.socket_path.display().to_string();
    }
}

/// The endpoint of the user's default daemon (`~/.pu/daemon.sock`).
pub fn daemon_endpoint() -> io::Result<Endpoint> {
    Endpoint::for_socket(&pu_core::paths::daemon_socket_path()?)
}

/// Who is on the other end of an accepted connection.
#[derive(Debug, Clone)]
pub struct PeerIdentity {
    /// The peer's process id, when the platform reports it.
    pub pid: Option<u32>,
    user: PeerUser,
}

/// Whether a peer runs as the daemon's user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeerUser {
    Same,
    Other,
    /// Windows: the client's process token could not be opened, as happens
    /// when it is elevated (an administrator's SSH session) or in another
    /// logon session; [`Stream::confirm_peer`] settles it from the
    /// connection's own security context once the client has written.
    Pending,
}

impl PeerIdentity {
    /// True when the peer runs as the same user as this process (Unix uid,
    /// Windows user SID). Unknown identities are never the same user: call
    /// [`Stream::confirm_peer`] first where the client writes first.
    pub fn is_same_user(&self) -> bool {
        self.user == PeerUser::Same
    }
}

/// The Unix peer rule: a peer is the daemon's own user only when its uid is
/// known and equals the daemon's effective uid. Root peers are not exempt.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn same_user(peer_uid: Option<u32>, euid: u32) -> bool {
    peer_uid == Some(euid)
}

/// The Windows rule at accept, from the user SID of the client process's
/// token (`None` when that token cannot be opened). Only the token's user
/// counts: its owner (BUILTIN\Administrators when elevated), integrity
/// level and logon session do not.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn process_peer_user<S: PartialEq>(process_user: Option<S>, me: &S) -> PeerUser {
    match process_user {
        Some(sid) if &sid == me => PeerUser::Same,
        Some(_) => PeerUser::Other,
        None => PeerUser::Pending,
    }
}

/// The Windows rule once the client has written, from the user SID of the
/// connection's impersonation token (`None` when impersonation failed). An
/// identity still unknown here is refused.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn connection_peer_user<S: PartialEq>(token_user: Option<S>, me: &S) -> PeerUser {
    match token_user {
        Some(sid) if &sid == me => PeerUser::Same,
        _ => PeerUser::Other,
    }
}

/// Who serves the client end `pipe` of a named pipe: its process id and
/// whether it runs as this user. Pipe names are global, so a client checks
/// this before sending a credential to a pipe it did not create.
#[cfg(windows)]
pub fn pipe_server_identity(pipe: std::os::windows::io::RawHandle) -> io::Result<PeerIdentity> {
    let pid = win_sys::pipe_server_pid(pipe)?;
    let same_user = win_sys::process_user_sid(pid)? == win_sys::current_user_sid()?;
    Ok(PeerIdentity {
        pid: Some(pid),
        user: if same_user {
            PeerUser::Same
        } else {
            PeerUser::Other
        },
    })
}

/// A connected duplex byte stream to or from a daemon.
pub struct Stream(imp::Stream);

/// Read half of a [`Stream`].
pub struct ReadHalf(imp::ReadHalf);

/// Write half of a [`Stream`].
pub struct WriteHalf(imp::WriteHalf);

impl Stream {
    /// Split into independently owned halves.
    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        let (r, w) = self.0.into_split();
        (ReadHalf(r), WriteHalf(w))
    }

    /// Write without waiting; `WouldBlock` when the peer is not ready.
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_write(buf)
    }

    /// The program that serves this pipe. The pipe and its process are the
    /// same user's, or this fails.
    /// Pipe names are global: anyone can take one that is free.
    #[cfg(windows)]
    pub fn served_by(&self) -> io::Result<PathBuf> {
        self.0.served_by()
    }

    /// Settle `peer`, as [`Listener::accept`] reported it for this stream,
    /// for protocols where the client writes first. Unix identities are
    /// already settled. On Windows an identity accept could not read (an
    /// elevated or other-session client) waits for the client's first bytes,
    /// which stay unread, then takes the user from the connection's security
    /// context. Bound it with a timeout: a client that never writes never
    /// settles.
    pub async fn confirm_peer(&self, peer: PeerIdentity) -> PeerIdentity {
        if peer.user != PeerUser::Pending {
            return peer;
        }
        #[cfg(windows)]
        let user = self.0.confirm_peer().await;
        // Unix identities are never pending.
        #[cfg(not(windows))]
        let user = PeerUser::Other;
        PeerIdentity { user, ..peer }
    }
}

impl ReadHalf {
    /// True when the peer has sent more bytes or hung up, without consuming
    /// anything: the Unix `recv(MSG_PEEK)` check, `PeekNamedPipe` plus a
    /// readiness probe on Windows.
    pub fn peer_sent_or_closed(&self) -> bool {
        self.0.peer_sent_or_closed()
    }
}

impl WriteHalf {
    /// Write without waiting; `WouldBlock` when the peer is not ready.
    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_write(buf)
    }
}

/// Connect to a running daemon. Never starts one.
///
/// On Windows the server is verified before any byte is sent: its user SID
/// must equal ours and, when the endpoint's `.pid` file names a live
/// process, its PID must match.
pub async fn connect(endpoint: &Endpoint) -> io::Result<Stream> {
    imp::connect(endpoint).await.map(Stream)
}

/// Accepts daemon connections.
pub struct Listener(imp::Listener);

impl Listener {
    /// Bind the endpoint, replacing a stale Unix socket file. On Windows,
    /// fails with `AddrInUse` if another process already owns the pipe name.
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        imp::Listener::bind(endpoint).map(Listener)
    }

    /// Wait for the next client. Transient failures are returned as errors;
    /// callers keep accepting.
    pub async fn accept(&mut self) -> io::Result<(Stream, PeerIdentity)> {
        let (s, p) = self.0.accept().await?;
        Ok((Stream(s), p))
    }
}

macro_rules! delegate_read {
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
macro_rules! delegate_write {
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
delegate_read!(Stream);
delegate_write!(Stream);
delegate_read!(ReadHalf);
delegate_write!(WriteHalf);

#[cfg(test)]
mod tests;

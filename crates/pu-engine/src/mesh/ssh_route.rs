//! The mesh's SSH route (MESH-SSH, §3.4, C38 candidate 5): `ssh <host>
//! pu mesh relay`, whose stdin and stdout carry a session to that
//! computer's edge. The SSH login only carries bytes: the session is the
//! same end-to-end TLS handshake with the expected member as on any route,
//! and the far end runs it under the mesh policy, never the owner socket.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::Duration;

use pu_core::ssh::{self, RemoteOs};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout};

/// ssh's own failure status (connection, auth, host key), as opposed to the
/// remote command's.
const SSH_FAILED: i32 = 255;

/// The `uname -s` probe, ssh's handshake included.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// What each host's sshd runs commands under, probed once per daemon run.
static REMOTE_OS: Mutex<Option<HashMap<String, RemoteOs>>> = Mutex::new(None);

/// A running relay: the ssh child (killed when this drops) and its pipes.
pub struct Relay {
    _child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

/// Start `ssh <host> pu mesh relay`.
pub async fn open(host: &str) -> io::Result<Relay> {
    run(host, "mesh relay").await
}

/// Start `ssh <host> pu <args>`, its stdin and stdout this stream. `args`
/// are fixed words, never user text.
pub async fn run(host: &str, args: &str) -> io::Result<Relay> {
    let os = remote_os(host).await?;
    let mut child = tokio::process::Command::from(pu_core::process::command(ssh::ssh_program()))
        .args(ssh::stream_args(host, &ssh::remote_pu(os, args)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("ssh started without pipes"));
    };
    Ok(Relay {
        _child: child,
        stdin,
        stdout,
    })
}

async fn remote_os(host: &str) -> io::Result<RemoteOs> {
    if let Some(os) = REMOTE_OS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|known| known.get(host).copied())
    {
        return Ok(os);
    }
    let probe = tokio::process::Command::from(pu_core::process::command(ssh::ssh_program()))
        .args(ssh::batch_args(host, ssh::OS_PROBE_COMMAND))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(PROBE_TIMEOUT, probe)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ssh did not answer within 15 s"))??;
    if out.status.code() == Some(SSH_FAILED) {
        return Err(io::Error::other("ssh could not log in"));
    }
    let os = ssh::remote_os_from_probe(out.status.success(), &String::from_utf8_lossy(&out.stdout));
    REMOTE_OS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(host.to_string(), os);
    Ok(os)
}

impl AsyncRead for Relay {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for Relay {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

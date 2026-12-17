use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn endpoint(dir: &tempfile::TempDir) -> Endpoint {
    Endpoint::for_socket(&dir.path().join("daemon.sock")).unwrap()
}

/// Serve one NDJSON echo connection per accept, reporting each peer.
fn spawn_echo(mut listener: Listener) -> tokio::sync::mpsc::UnboundedReceiver<PeerIdentity> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            let _ = tx.send(peer);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = w.write_all(format!("echo:{line}\n").as_bytes()).await;
                }
            });
        }
    });
    rx
}

#[tokio::test]
async fn given_listener_should_round_trip_a_line_and_report_same_user_peer() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut peers = spawn_echo(Listener::bind(&ep).unwrap());

    let stream = connect(&ep).await.unwrap();
    let (r, mut w) = stream.into_split();
    w.write_all(b"{\"type\":\"health\"}\n").await.unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    assert_eq!(line, "echo:{\"type\":\"health\"}\n");

    let peer = peers.recv().await.unwrap();
    assert!(peer.is_same_user());
}

#[tokio::test]
async fn given_many_sequential_clients_should_serve_each() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _peers = spawn_echo(Listener::bind(&ep).unwrap());
    for i in 0..20 {
        let (r, mut w) = connect(&ep).await.unwrap().into_split();
        w.write_all(format!("{i}\n").as_bytes()).await.unwrap();
        let mut line = String::new();
        BufReader::new(r).read_line(&mut line).await.unwrap();
        assert_eq!(line, format!("echo:{i}\n"));
    }
}

#[tokio::test]
async fn given_no_daemon_should_fail_to_connect() {
    let dir = tempfile::tempdir().unwrap();
    assert!(connect(&endpoint(&dir)).await.is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn given_missing_home_connect_should_not_create_it_but_bind_should() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("absent").join(".pu");
    let ep = Endpoint::for_socket(&home.join("daemon.sock")).unwrap();
    assert!(connect(&ep).await.is_err());
    assert!(!dir.path().join("absent").exists(), "client created a dir");
    let _peers = spawn_echo(Listener::bind(&ep).unwrap());
    assert!(home.is_dir());
    // The name computed before the directory existed is the bound one.
    let again = Endpoint::for_socket(&home.join("daemon.sock")).unwrap();
    assert_eq!(again, ep);
    connect(&again).await.unwrap();
}

#[tokio::test]
async fn given_peer_hangs_up_should_report_closed_without_consuming() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut listener = Listener::bind(&ep).unwrap();
    let client = tokio::spawn({
        let ep = ep.clone();
        async move { connect(&ep).await.unwrap() }
    });
    let (server, _) = listener.accept().await.unwrap();
    let client = client.await.unwrap();
    let (r, _w) = server.into_split();
    assert!(!r.peer_sent_or_closed(), "idle connection reported closed");
    drop(client);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !r.peer_sent_or_closed() {
        assert!(std::time::Instant::now() < deadline, "hang-up never seen");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn given_peer_sends_bytes_should_report_them_and_still_deliver_them() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut listener = Listener::bind(&ep).unwrap();
    let client = tokio::spawn({
        let ep = ep.clone();
        async move { connect(&ep).await.unwrap() }
    });
    let (server, _) = listener.accept().await.unwrap();
    let mut client = client.await.unwrap();
    client.write_all(b"abc").await.unwrap();
    let (mut r, _w) = server.into_split();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !r.peer_sent_or_closed() {
        assert!(std::time::Instant::now() < deadline, "bytes never seen");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut buf = [0u8; 3];
    r.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"abc");
}

#[cfg(windows)]
#[tokio::test]
async fn given_pipe_name_already_owned_should_refuse_to_bind() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _first = Listener::bind(&ep).unwrap();
    let err = Listener::bind(&ep).err().expect("second bind must fail");
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
}

#[cfg(windows)]
#[tokio::test]
async fn given_pid_file_naming_another_live_process_should_refuse_the_server() {
    // A same-user impostor passes the SID check; the daemon pid file must
    // catch it. Here our own listener plays the impostor and the pid file
    // names a different live process (a child we spawn).
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _peers = spawn_echo(Listener::bind(&ep).unwrap());
    let mut child = std::process::Command::new("cmd")
        .args(["/c", "ping", "-n", "5", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::fs::write(ep.pid_path(), child.id().to_string()).unwrap();
    let err = connect(&ep).await.err().expect("impostor must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    let _ = child.kill();
    let _ = child.wait();
    // A stale pid file (process gone) does not block the real daemon.
    connect(&ep).await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn given_pid_file_naming_this_process_should_connect() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _peers = spawn_echo(Listener::bind(&ep).unwrap());
    std::fs::write(ep.pid_path(), std::process::id().to_string()).unwrap();
    connect(&ep).await.unwrap();
}

#[test]
fn given_peer_uid_should_allow_only_the_daemon_user() {
    assert!(same_user(Some(501), 501));
    assert!(!same_user(Some(502), 501));
    assert!(!same_user(Some(0), 501), "root is not the daemon user");
    assert!(!same_user(None, 501), "unknown peer");
}

const ME: &str = "S-1-5-21-1499427193-3664944137-787066775-1001";
const OTHER: &str = "S-1-5-21-1499427193-3664944137-787066775-1002";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const SYSTEM: &str = "S-1-5-18";

#[test]
fn given_client_process_user_sid_should_accept_only_the_daemon_user() {
    assert_eq!(process_peer_user(Some(ME), &ME), PeerUser::Same);
    assert_eq!(process_peer_user(Some(OTHER), &ME), PeerUser::Other);
    assert_eq!(process_peer_user(Some(SYSTEM), &ME), PeerUser::Other);
    assert_eq!(
        process_peer_user(Some(ADMINISTRATORS), &ME),
        PeerUser::Other,
        "an elevated token's owner is not its user"
    );
}

#[test]
fn given_unreadable_client_token_should_leave_the_identity_pending_not_refused() {
    // An elevated SSH client's token denies a medium daemon (MESH Dec 16):
    // that is no evidence of another user.
    assert_eq!(process_peer_user(None, &ME), PeerUser::Pending);
    assert!(
        !PeerIdentity {
            pid: Some(1),
            user: PeerUser::Pending
        }
        .is_same_user(),
        "a pending identity is not yet the same user"
    );
}

#[test]
fn given_connection_token_user_sid_should_accept_the_same_user_whatever_its_elevation() {
    // The impersonation token of an elevated, other-logon-session client
    // still carries the user's own SID as its user.
    assert_eq!(connection_peer_user(Some(ME), &ME), PeerUser::Same);
    assert_eq!(connection_peer_user(Some(OTHER), &ME), PeerUser::Other);
    assert_eq!(connection_peer_user(Some(SYSTEM), &ME), PeerUser::Other);
    assert_eq!(
        connection_peer_user(None, &ME),
        PeerUser::Other,
        "still unknown after the client wrote: refused"
    );
}

#[tokio::test]
async fn given_a_settled_peer_confirm_should_keep_it() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut listener = Listener::bind(&ep).unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.unwrap() });
    let _client = connect(&ep).await.unwrap();
    let (stream, peer) = accept.await.unwrap();
    assert!(stream.confirm_peer(peer).await.is_same_user());
}

/// A peer accept could not identify, as for an elevated client.
#[cfg(windows)]
async fn accept_pending(ep: &Endpoint) -> (Stream, PeerIdentity, Stream) {
    let mut listener = Listener::bind(ep).unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.unwrap() });
    let client = connect(ep).await.unwrap();
    let (stream, peer) = accept.await.unwrap();
    let pending = PeerIdentity {
        user: PeerUser::Pending,
        ..peer
    };
    (stream, pending, client)
}

#[cfg(windows)]
#[tokio::test]
async fn given_pending_peer_that_writes_should_confirm_same_user_and_keep_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let (stream, pending, client) = accept_pending(&ep).await;
    let (_cr, mut cw) = client.into_split();
    cw.write_all(b"{\"type\":\"health\"}\n").await.unwrap();

    let peer = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.confirm_peer(pending),
    )
    .await
    .unwrap();
    assert!(peer.is_same_user());

    let (r, _w) = stream.into_split();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    assert_eq!(
        line, "{\"type\":\"health\"}\n",
        "confirming consumed nothing"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn given_pending_peer_that_hangs_up_without_writing_should_still_settle() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let (stream, pending, client) = accept_pending(&ep).await;
    drop(client);
    // The hang-up completes the read-ahead; the security context captured
    // when the client opened the pipe is still its own, so this settles
    // (as this same user) instead of waiting for bytes that never come.
    let peer = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.confirm_peer(pending),
    )
    .await
    .expect("confirming a hung-up peer must not wait forever");
    assert!(peer.is_same_user());
}

#[cfg(windows)]
#[test]
fn given_server_token_trust_should_refuse_lower_integrity_and_sandboxed_servers() {
    use win_sys::{TokenTrust, untrusted_server_reason};
    const LOW: u32 = 0x1000;
    const MEDIUM: u32 = 0x2000;
    const HIGH: u32 = 0x3000;
    let plain = |integrity| TokenTrust {
        integrity,
        app_container: false,
        restricted: false,
    };
    assert_eq!(untrusted_server_reason(plain(MEDIUM), MEDIUM), None);
    assert_eq!(untrusted_server_reason(plain(HIGH), MEDIUM), None);
    assert!(untrusted_server_reason(plain(LOW), MEDIUM).is_some());
    // An elevated client (admin terminal) trusts the user's normal daemon...
    assert_eq!(untrusted_server_reason(plain(MEDIUM), HIGH), None);
    // ...but never one below Medium.
    assert!(untrusted_server_reason(plain(LOW), HIGH).is_some());
    let sandboxed = TokenTrust {
        app_container: true,
        ..plain(HIGH)
    };
    assert!(untrusted_server_reason(sandboxed, MEDIUM).is_some());
    let restricted = TokenTrust {
        restricted: true,
        ..plain(HIGH)
    };
    assert!(untrusted_server_reason(restricted, MEDIUM).is_some());
}

#[cfg(windows)]
#[test]
fn given_own_process_should_pass_server_trust_check() {
    let me = win_sys::current_token_trust().unwrap();
    let same = win_sys::process_trust(std::process::id()).unwrap();
    assert_eq!(me, same);
    assert!(!me.app_container && !me.restricted, "{me:?}");
    assert!(me.integrity >= 0x2000, "{me:?}");
    assert_eq!(win_sys::untrusted_server_reason(same, me.integrity), None);
}

#[tokio::test]
async fn given_try_write_should_send_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut listener = Listener::bind(&ep).unwrap();
    let client = tokio::spawn({
        let ep = ep.clone();
        async move { connect(&ep).await.unwrap() }
    });
    let (server, _) = listener.accept().await.unwrap();
    let client = client.await.unwrap();
    // A freshly accepted pipe may not be writable yet (WIN-1.2): retry briefly.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match server.try_write(b"BUSY\n") {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < deadline);
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Err(e) => panic!("{e}"),
        }
    }
    let mut line = String::new();
    BufReader::new(client).read_line(&mut line).await.unwrap();
    assert_eq!(line, "BUSY\n");
}

// --- MESH-LOCAL: bind replaces only this user's stale socket -----------------

#[cfg(unix)]
#[tokio::test]
async fn given_a_stale_socket_of_ours_should_replace_it() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    drop(std::os::unix::net::UnixListener::bind(ep.socket_path()).unwrap());
    assert!(ep.socket_path().exists(), "the stale socket file remains");
    let _listener = Listener::bind(&ep).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_regular_file_at_the_socket_path_should_refuse_and_keep_it() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    std::fs::write(ep.socket_path(), b"not a socket").unwrap();
    let err = Listener::bind(&ep).err().expect("must refuse");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(ep.socket_path()).unwrap(), b"not a socket");
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_symlink_at_the_socket_path_should_refuse_and_touch_neither_end() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, b"keep me").unwrap();
    std::os::unix::fs::symlink(&target, ep.socket_path()).unwrap();
    assert!(Listener::bind(&ep).is_err());
    assert!(
        std::fs::symlink_metadata(ep.socket_path())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"keep me");
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_directory_at_the_socket_path_should_refuse_and_keep_it() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    std::fs::create_dir(ep.socket_path()).unwrap();
    std::fs::write(ep.socket_path().join("inside"), b"x").unwrap();
    assert!(Listener::bind(&ep).is_err());
    assert!(ep.socket_path().join("inside").exists());
}

/// A socket file at `endpoint` that is bound but not listening, so every connect is
/// refused, as a live daemon's full backlog refuses one. Returns its descriptor: calling
/// `listen` on it later lets connects through.
#[cfg(unix)]
fn bind_refusing(endpoint: &Endpoint) -> std::os::fd::OwnedFd {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let bytes = endpoint.socket_path().as_os_str().as_bytes();
    // SAFETY: plain socket calls on a zeroed `sockaddr_un` whose path is bounds-checked;
    // the descriptor is owned by the returned OwnedFd.
    unsafe {
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        assert!(bytes.len() < addr.sun_path.len());
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (dst, src) in addr.sun_path.iter_mut().zip(bytes) {
            *dst = *src as libc::c_char;
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let owned = std::os::fd::OwnedFd::from_raw_fd(fd);
        let bound = libc::bind(
            fd,
            (&raw const addr).cast(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        );
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        owned
    }
}

#[cfg(unix)]
#[tokio::test]
async fn given_refused_with_no_pid_file_should_fail_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _socket = bind_refusing(&ep);
    let started = std::time::Instant::now();
    let err = connect(&ep).await.err().expect("nothing listens");
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

#[cfg(unix)]
#[tokio::test]
async fn given_refused_with_a_dead_daemon_pid_should_fail_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _socket = bind_refusing(&ep);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    std::fs::write(ep.pid_path(), dead.to_string()).unwrap();
    let started = std::time::Instant::now();
    let err = connect(&ep).await.err().expect("the daemon is gone");
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

/// MESH-ISSUE.27: a live daemon whose backlog is full refuses; the client waits for room.
#[cfg(unix)]
#[tokio::test]
async fn given_refused_by_a_live_daemon_should_retry_until_it_accepts() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let socket = bind_refusing(&ep);
    std::fs::write(ep.pid_path(), std::process::id().to_string()).unwrap();
    // An OS thread: the test runtime has one thread, which the client's retry needs.
    let opens = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        // SAFETY: a valid, bound socket descriptor.
        assert_eq!(unsafe { libc::listen(socket.as_raw_fd(), 16) }, 0);
        let listener = std::os::unix::net::UnixListener::from(socket);
        listener.accept().unwrap()
    });
    connect(&ep)
        .await
        .expect("the daemon made room within the budget");
    opens.join().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_live_daemon_that_keeps_refusing_should_give_up_after_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let _socket = bind_refusing(&ep);
    std::fs::write(ep.pid_path(), std::process::id().to_string()).unwrap();
    let started = std::time::Instant::now();
    let err = connect(&ep).await.err().expect("never accepts");
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
    let waited = started.elapsed();
    assert!(
        waited >= std::time::Duration::from_millis(1900),
        "{waited:?}"
    );
    assert!(waited < std::time::Duration::from_secs(4), "{waited:?}");
}

//! Session tests: a real client and server over in-memory pipes, against
//! fake daemons on the platform transport or in memory, plus fault
//! injection (blackholed and dropped links, idle input, protocol abuse).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, DuplexStream,
};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::frame::{self, Frame};
use super::*;
use crate::{Endpoint, Listener};

const PIPE: usize = 64 * 1024;

type ServeHandle = JoinHandle<Result<(), ServeError>>;

/// A fake daemon on the platform transport. Each connection's first line
/// picks its behaviour:
/// - `echo`: echo every later byte until EOF,
/// - `bye`: write `bye\n` and close,
/// - `flood`: write bytes until the write fails,
/// - `eat`: read to EOF, then reply `got <n>\n` (needs a half-close),
/// - `hold`: keep the connection open and never read.
fn spawn_daemon(dir: &tempfile::TempDir) -> Endpoint {
    let endpoint = Endpoint::for_socket(&dir.path().join("d.sock")).unwrap();
    let mut listener = Listener::bind(&endpoint).unwrap();
    // As the real daemon does: clients wait out a full backlog only for a live daemon.
    std::fs::write(endpoint.pid_path(), std::process::id().to_string()).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            tokio::spawn(daemon_connection(stream));
        }
    });
    endpoint
}

async fn daemon_connection<S: AsyncRead + AsyncWrite + Unpin>(stream: S) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut command = String::new();
    if reader.read_line(&mut command).await.unwrap_or(0) == 0 {
        return;
    }
    match command.trim_end() {
        "echo" => {
            let _ = tokio::io::copy(&mut reader, &mut writer).await;
        }
        "bye" => {
            let _ = writer.write_all(b"bye\n").await;
            let _ = writer.shutdown().await;
        }
        "flood" => {
            let chunk = vec![b'f'; 32 * 1024];
            while writer.write_all(&chunk).await.is_ok() {}
        }
        "eat" => {
            let mut all = Vec::new();
            let _ = reader.read_to_end(&mut all).await;
            let _ = writer
                .write_all(format!("got {}\n", all.len()).as_bytes())
                .await;
            let _ = writer.shutdown().await;
        }
        "hold" => std::future::pending::<()>().await,
        other => panic!("unknown daemon command {other:?}"),
    }
}

fn socket_connect(
    endpoint: Endpoint,
) -> impl FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<crate::Stream>> + Send>>
{
    move || {
        let endpoint = endpoint.clone();
        Box::pin(async move { crate::connect(&endpoint).await })
    }
}

/// In-memory daemon connections with the same commands, for paused-time tests.
fn memory_connect() -> impl FnMut() -> std::future::Ready<io::Result<DuplexStream>> {
    || {
        let (ours, theirs) = tokio::io::duplex(PIPE);
        tokio::spawn(daemon_connection(theirs));
        std::future::ready(Ok(ours))
    }
}

/// A server task and a connected client over in-memory pipes.
async fn session<C, Fut, S>(
    connect: C,
    server: ServerConfig,
    client: ClientConfig,
) -> (MuxClient, ServeHandle)
where
    C: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (client_io, server_io) = tokio::io::duplex(PIPE);
    let (server_read, server_write) = tokio::io::split(server_io);
    let serve = tokio::spawn(serve(server_read, server_write, connect, server));
    let (client_read, client_write) = tokio::io::split(client_io);
    let client = MuxClient::handshake(client_read, client_write, client)
        .await
        .unwrap();
    (client, serve)
}

/// A link between client and server that can stop delivering (both ways)
/// or be cut.
struct Link {
    blackhole: Arc<AtomicBool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Link {
    fn blackhole(&self) {
        self.blackhole.store(true, Ordering::SeqCst);
    }

    fn cut(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn forward<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut from: R,
    mut to: W,
    blackhole: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if blackhole.load(Ordering::SeqCst) {
            continue;
        }
        if to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
    let _ = to.shutdown().await;
}

async fn linked_session<C, Fut, S>(
    connect: C,
    server: ServerConfig,
    client: ClientConfig,
) -> (MuxClient, ServeHandle, Link)
where
    C: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (client_io, client_far) = tokio::io::duplex(PIPE);
    let (server_far, server_io) = tokio::io::duplex(PIPE);
    let blackhole = Arc::new(AtomicBool::new(false));
    let (cf_read, cf_write) = tokio::io::split(client_far);
    let (sf_read, sf_write) = tokio::io::split(server_far);
    let tasks = vec![
        tokio::spawn(forward(cf_read, sf_write, Arc::clone(&blackhole))),
        tokio::spawn(forward(sf_read, cf_write, Arc::clone(&blackhole))),
    ];
    let (server_read, server_write) = tokio::io::split(server_io);
    let serve = tokio::spawn(serve(server_read, server_write, connect, server));
    let (client_read, client_write) = tokio::io::split(client_io);
    let client = MuxClient::handshake(client_read, client_write, client)
        .await
        .unwrap();
    (client, serve, Link { blackhole, tasks })
}

async fn open_command(client: &MuxClient, command: &str) -> (MuxReader, MuxWriter) {
    let (reader, mut writer) = client.open().await.unwrap();
    writer
        .write_all(format!("{command}\n").as_bytes())
        .await
        .unwrap();
    (reader, writer)
}

async fn echo_once(client: &MuxClient, line: &str) -> String {
    let (reader, mut writer) = open_command(client, "echo").await;
    writer
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await.unwrap();
    reply
}

/// The test plays the client by hand: returns its read and write ends after
/// the handshake.
async fn raw_client<C, Fut, S>(
    connect: C,
    server: ServerConfig,
) -> (
    tokio::io::ReadHalf<DuplexStream>,
    tokio::io::WriteHalf<DuplexStream>,
    ServeHandle,
)
where
    C: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (client_io, server_io) = tokio::io::duplex(PIPE);
    let (server_read, server_write) = tokio::io::split(server_io);
    let serve = tokio::spawn(serve(server_read, server_write, connect, server));
    let (mut read, mut write) = tokio::io::split(client_io);
    let mut hello = [0u8; 8];
    read.read_exact(&mut hello).await.unwrap();
    assert_eq!(&hello, HELLO);
    write.write_all(HELLO).await.unwrap();
    (read, write, serve)
}

async fn send(write: &mut (impl AsyncWrite + Unpin), frame: Frame) {
    write.write_all(&frame.to_bytes()).await.unwrap();
}

async fn next_frame(read: &mut (impl AsyncRead + Unpin)) -> Frame {
    frame::read_frame(read).await.unwrap().unwrap()
}

fn small_window_server(window: u32) -> ServerConfig {
    ServerConfig {
        initial_window: window,
        ..ServerConfig::default()
    }
}

fn small_window_client(window: u32) -> ClientConfig {
    ClientConfig {
        initial_window: window,
        ..ClientConfig::default()
    }
}

// --- channels -------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_200_concurrent_channels_should_echo_each_distinct_payload() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;

    // when
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..200 {
        let client = client.clone();
        tasks.spawn(async move {
            let line = format!("payload-{i}-{}", "x".repeat(i * 37));
            let reply = echo_once(&client, &line).await;
            (line, reply)
        });
    }

    // then
    let mut done = 0;
    while let Some(result) = tasks.join_next().await {
        let (line, reply) = result.unwrap();
        assert_eq!(reply, format!("{line}\n"));
        done += 1;
    }
    assert_eq!(done, 200);
    assert!(!client.is_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_multi_mib_payload_should_round_trip_byte_for_byte() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let payload: Vec<u8> = (0..8 * 1024 * 1024u32)
        .map(|i| (i ^ (i >> 8) ^ (i >> 16)) as u8)
        .collect();
    let (mut reader, mut writer) = open_command(&client, "echo").await;

    // when
    let sent = payload.clone();
    let upload = tokio::spawn(async move {
        writer.write_all(&sent).await.unwrap();
        writer
    });
    let mut echoed = vec![0u8; payload.len()];
    reader.read_exact(&mut echoed).await.unwrap();

    // then
    let _writer = upload.await.unwrap();
    assert!(echoed == payload, "echoed bytes differ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_unread_channel_should_not_block_another_channel() {
    // given: a channel whose daemon floods it and whose reader is never read
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut flooded, _flood_writer) = open_command(&client, "flood").await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // when: another channel moves 2 MiB both ways
    let busy = client.clone();
    let echoed = tokio::time::timeout(Duration::from_secs(20), async move {
        let (mut reader, mut writer) = open_command(&busy, "echo").await;
        let payload = vec![b'e'; 2 * 1024 * 1024];
        let sent = payload.clone();
        let upload = tokio::spawn(async move { writer.write_all(&sent).await.unwrap() });
        let mut got = vec![0u8; payload.len()];
        reader.read_exact(&mut got).await.unwrap();
        upload.await.unwrap();
        got == payload
    })
    .await;

    // then
    assert_eq!(echoed, Ok(true), "the echo channel stalled");
    let mut some = vec![0u8; 1024 * 1024];
    flooded.read_exact(&mut some).await.unwrap();
    assert!(some.iter().all(|&b| b == b'f'));
}

#[tokio::test(flavor = "current_thread")]
async fn given_no_daemon_open_should_fail_with_no_daemon_and_keep_session() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let missing = Endpoint::for_socket(&dir.path().join("missing.sock")).unwrap();
    let (client, _serve) = session(
        socket_connect(missing),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;

    // when
    let first = client.open().await;
    let second = client.open().await;

    // then
    assert!(
        matches!(first, Err(OpenError::NoDaemon(ref m)) if m.contains("cannot connect")),
        "{:?}",
        first.err()
    );
    assert!(matches!(second, Err(OpenError::NoDaemon(_))));
    assert!(!client.is_closed());
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_connect_refusal_should_fail_the_open_with_its_reason_and_keep_session() {
    // given: a relay whose connect refuses every channel as over a limit
    let connect = || async {
        Err::<DuplexStream, _>(io::Error::other(OpenRefusal {
            reason: frame::REASON_TOO_MANY_CHANNELS,
            message: "32 requests in flight".into(),
        }))
    };
    let (client, _serve) = session(connect, ServerConfig::default(), ClientConfig::default()).await;

    // when
    let opened = client.open().await;

    // then
    assert!(
        matches!(opened, Err(OpenError::TooManyChannels(ref m)) if m == "32 requests in flight"),
        "{:?}",
        opened.err()
    );
    assert!(!client.is_closed());
}

/// A daemon that answers, then stops reading while the client is still
/// sending (a refused oversized line): the answer still reaches the client
/// before the channel closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_daemon_answers_then_stops_reading_should_still_deliver_the_answer() {
    // given: each channel's daemon side writes its answer, then drops both
    // halves without reading what the client sends
    let connect = || async {
        let (ours, theirs) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let (mut read, mut write) = tokio::io::split(ours);
            let mut first = vec![0u8; 4096];
            read.read_exact(&mut first).await.unwrap();
            drop(read);
            // The upload goes on meanwhile and meets the dropped reader.
            tokio::time::sleep(Duration::from_millis(20)).await;
            write.write_all(b"too large\n").await.unwrap();
            write.shutdown().await.unwrap();
        });
        Ok::<_, io::Error>(theirs)
    };
    let (client, _serve) = session(connect, ServerConfig::default(), ClientConfig::default()).await;

    for _ in 0..10 {
        let (mut reader, mut writer) = client.open().await.unwrap();
        // when: the client keeps uploading while it reads
        let upload = tokio::spawn(async move {
            let chunk = vec![b'x'; 64 * 1024];
            for _ in 0..32 {
                if writer.write_all(&chunk).await.is_err() {
                    return;
                }
            }
        });
        let mut answer = Vec::new();
        let read = reader.read_to_end(&mut answer).await;
        upload.abort();

        // then
        assert!(read.is_ok(), "{read:?}");
        assert_eq!(answer, b"too large\n");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_daemon_closes_should_give_reader_eof_and_leave_others_unaffected() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut echo_reader, mut echo_writer) = open_command(&client, "echo").await;
    let (mut bye_reader, mut bye_writer) = open_command(&client, "bye").await;

    // when
    let mut bye = Vec::new();
    bye_reader.read_to_end(&mut bye).await.unwrap();

    // then
    assert_eq!(bye, b"bye\n");
    // the closed channel refuses writes once the close has arrived
    let mut refused = false;
    for _ in 0..50 {
        if bye_writer.write_all(b"x").await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(refused, "writes to a closed channel kept succeeding");
    echo_writer.write_all(b"still here\n").await.unwrap();
    let mut line = vec![0u8; 11];
    echo_reader.read_exact(&mut line).await.unwrap();
    assert_eq!(line, b"still here\n");
    assert_eq!(echo_once(&client, "new").await, "new\n");
}

// Needs a half-close, which named pipes do not have.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn given_client_shutdown_should_half_close_daemon_and_still_get_reply() {
    // given: a daemon that replies only after its peer half-closes
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut reader, mut writer) = open_command(&client, "eat").await;
    writer.write_all(&[7u8; 100_000]).await.unwrap();

    // when
    writer.shutdown().await.unwrap();

    // then
    let mut reply = String::new();
    reader.read_to_string(&mut reply).await.unwrap();
    assert_eq!(reply, "got 100000\n");
    assert!(writer.write_all(b"late").await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn given_channel_limit_should_refuse_with_too_many_channels_until_one_closes() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let config = ServerConfig {
        max_channels: 3,
        ..ServerConfig::default()
    };
    let (client, _serve) = session(socket_connect(endpoint), config, ClientConfig::default()).await;
    let mut open = Vec::new();
    for _ in 0..3 {
        open.push(open_command(&client, "hold").await);
    }

    // when
    let refused = client.open().await;
    drop(open.pop());
    let after_close = client.open().await;

    // then
    assert!(
        matches!(refused, Err(OpenError::TooManyChannels(_))),
        "{:?}",
        refused.err()
    );
    assert!(after_close.is_ok(), "{:?}", after_close.err());
    assert!(!client.is_closed());
}

#[tokio::test(flavor = "current_thread")]
async fn given_channel_ids_should_be_nonzero_and_never_reused() {
    // given
    let (client, _serve) = session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;

    // when
    let mut ids = Vec::new();
    for _ in 0..5 {
        let (reader, writer) = client.open().await.unwrap();
        ids.push(reader.id());
        assert_eq!(reader.id(), writer.id());
    }

    // then
    assert_eq!(ids, vec![1, 2, 3, 4, 5]);
}

#[tokio::test(flavor = "current_thread")]
async fn given_both_halves_dropped_should_close_the_daemon_connection() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (client, _serve) = session(
        socket_connect(endpoint),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    // The daemon's echo ends only when its connection is dropped.
    let (reader, writer) = open_command(&client, "echo").await;

    // when
    drop(reader);
    drop(writer);

    // then: the session keeps working and the channel is gone
    assert_eq!(echo_once(&client, "after").await, "after\n");
}

#[tokio::test(flavor = "current_thread")]
async fn given_client_close_should_end_session_and_serve_should_return_ok() {
    // given
    let (client, serve) = session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut reader, mut writer) = open_command(&client, "hold").await;

    // when
    client.close();

    // then
    assert_eq!(client.closed().await, CloseReason::Closed);
    assert!(client.is_closed());
    assert!(reader.read(&mut [0u8; 8]).await.is_err());
    assert!(writer.write_all(b"x").await.is_err());
    assert!(matches!(
        client.open().await,
        Err(OpenError::SessionClosed(CloseReason::Closed))
    ));
    let served = tokio::time::timeout(Duration::from_secs(5), serve)
        .await
        .unwrap()
        .unwrap();
    assert!(served.is_ok(), "{served:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn given_last_handle_dropped_should_end_session() {
    // given
    let (client, serve) = session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut reader, _writer) = open_command(&client, "hold").await;

    // when
    drop(client);

    // then
    assert!(reader.read(&mut [0u8; 8]).await.is_err());
    let served = tokio::time::timeout(Duration::from_secs(5), serve)
        .await
        .unwrap()
        .unwrap();
    assert!(served.is_ok(), "{served:?}");
}

// --- flow control ---------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn given_client_sending_beyond_window_should_end_session_with_protocol_error() {
    // given: a daemon connection that never reads, so no credit comes back
    let held = || {
        let (ours, theirs) = tokio::io::duplex(1);
        tokio::spawn(async move {
            let _theirs = theirs;
            std::future::pending::<()>().await
        });
        std::future::ready(Ok::<_, io::Error>(ours))
    };
    let (mut read, mut write, serve) = raw_client(held, small_window_server(1024)).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });

    // when: the whole window, then one byte more
    send(
        &mut write,
        Frame::Data {
            id: 1,
            bytes: vec![1; 1024],
        },
    )
    .await;
    send(
        &mut write,
        Frame::Data {
            id: 1,
            bytes: vec![1],
        },
    )
    .await;

    // then
    let served = tokio::time::timeout(Duration::from_secs(5), serve)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(served, Err(ServeError::Protocol(ref m)) if m.contains("window")),
        "{served:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_relay_sending_beyond_window_should_end_client_session_with_protocol_error() {
    // given: a hand-played relay
    let (client_io, relay_io) = tokio::io::duplex(PIPE);
    let relay = tokio::spawn(async move {
        let (mut read, mut write) = tokio::io::split(relay_io);
        write.write_all(HELLO).await.unwrap();
        let mut hello = [0u8; 8];
        read.read_exact(&mut hello).await.unwrap();
        let Frame::Open { id } = next_frame(&mut read).await else {
            panic!("expected open");
        };
        send(&mut write, Frame::OpenOk { id }).await;
        send(
            &mut write,
            Frame::Data {
                id,
                bytes: vec![2; 1024],
            },
        )
        .await;
        send(&mut write, Frame::Data { id, bytes: vec![2] }).await;
        // keep the pipe open
        let _ = read.read_to_end(&mut Vec::new()).await;
    });
    let (r, w) = tokio::io::split(client_io);
    let client = MuxClient::handshake(r, w, small_window_client(1024))
        .await
        .unwrap();
    let (mut reader, _writer) = client.open().await.unwrap();

    // when
    let reason = tokio::time::timeout(Duration::from_secs(5), client.closed())
        .await
        .unwrap();

    // then
    assert!(
        matches!(reason, CloseReason::Protocol(ref m) if m.contains("window")),
        "{reason:?}"
    );
    // bytes received in order are still readable, then the error
    let mut buf = vec![0u8; 1024];
    reader.read_exact(&mut buf).await.unwrap();
    assert!(reader.read(&mut [0u8; 1]).await.is_err());
    relay.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn given_small_window_should_still_move_large_payload() {
    // given: credit has to come back many times over
    let (client, _serve) = session(
        memory_connect(),
        small_window_server(1000),
        small_window_client(1000),
    )
    .await;
    let (mut reader, mut writer) = open_command(&client, "echo").await;
    let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();

    // when
    let sent = payload.clone();
    let upload = tokio::spawn(async move {
        writer.write_all(&sent).await.unwrap();
        writer
    });
    let mut got = vec![0u8; payload.len()];
    reader.read_exact(&mut got).await.unwrap();

    // then
    let _writer = upload.await.unwrap();
    assert!(got == payload);
}

// --- protocol abuse (relay side) ------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn given_reused_channel_id_should_end_serve_with_protocol_error() {
    // given
    let (mut read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 5 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 5 });

    // when
    send(&mut write, Frame::Open { id: 5 }).await;

    // then
    let served = serve.await.unwrap();
    assert!(matches!(served, Err(ServeError::Protocol(_))), "{served:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn given_frame_for_never_opened_channel_should_end_serve_with_protocol_error() {
    // given
    let (_read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;

    // when
    send(
        &mut write,
        Frame::Data {
            id: 9,
            bytes: vec![1],
        },
    )
    .await;

    // then
    let served = serve.await.unwrap();
    assert!(matches!(served, Err(ServeError::Protocol(_))), "{served:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn given_late_frames_for_closed_channel_should_be_ignored() {
    // given
    let (mut read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });
    send(&mut write, Frame::Close { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::Close { id: 1 });

    // when
    send(
        &mut write,
        Frame::Data {
            id: 1,
            bytes: vec![1],
        },
    )
    .await;
    send(&mut write, Frame::Window { id: 1, credit: 10 }).await;
    send(&mut write, Frame::Close { id: 1 }).await;
    send(&mut write, Frame::Ping { data: [4; 8] }).await;

    // then: the session is alive and answers
    assert_eq!(next_frame(&mut read).await, Frame::Pong { data: [4; 8] });
    assert!(!serve.is_finished());
}

#[tokio::test(flavor = "current_thread")]
async fn given_garbage_frame_should_end_serve_with_protocol_error() {
    // given
    let (_read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;

    // when: a frame length of 3
    write.write_all(&[0, 0, 0, 3, 1, 2, 3]).await.unwrap();

    // then
    let served = serve.await.unwrap();
    assert!(matches!(served, Err(ServeError::Protocol(_))), "{served:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn given_daemon_closing_should_send_eof_then_close() {
    // given
    let (mut read, mut write, _serve) = raw_client(memory_connect(), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });

    // when
    send(
        &mut write,
        Frame::Data {
            id: 1,
            bytes: b"bye\n".to_vec(),
        },
    )
    .await;

    // then
    let mut frames = Vec::new();
    loop {
        let frame = next_frame(&mut read).await;
        let done = frame == Frame::Close { id: 1 };
        if !matches!(frame, Frame::Window { .. }) {
            frames.push(frame);
        }
        if done {
            break;
        }
    }
    assert_eq!(
        frames,
        vec![
            Frame::Data {
                id: 1,
                bytes: b"bye\n".to_vec()
            },
            Frame::Eof { id: 1 },
            Frame::Close { id: 1 },
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_stdin_eof_serve_should_return_ok_and_drop_daemon_connections() {
    // given: an open channel to an echo daemon
    let dir = tempfile::tempdir().unwrap();
    let endpoint = spawn_daemon(&dir);
    let (mut read, mut write, serve) =
        raw_client(socket_connect(endpoint), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });

    // when: stdin closes (a split half needs shutdown to signal EOF)
    write.shutdown().await.unwrap();

    // then
    let served = tokio::time::timeout(Duration::from_secs(5), serve)
        .await
        .unwrap()
        .unwrap();
    assert!(served.is_ok(), "{served:?}");
    let mut rest = Vec::new();
    read.read_to_end(&mut rest).await.unwrap();
}

// --- handshake ------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn given_eof_before_hello_handshake_should_be_unsupported() {
    // given: what an old `pu` writes to stdout before exiting 2
    let read: &[u8] = b"";

    // when
    let result = MuxClient::handshake(read, tokio::io::sink(), ClientConfig::default()).await;

    // then
    assert!(
        matches!(result, Err(HandshakeError::Unsupported(_))),
        "{result:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_garbage_first_line_handshake_should_be_unsupported() {
    for first in [
        &b"error: unexpected argument '--mux' found\n"[..],
        b"PUMUX\n",
        b"PUMUX x\n",
        b"PUMUX 1 \n",
        b"PUMUX 2\n",
        b"pumux 1\n",
        &[b'A'; 200][..],
    ] {
        // given
        let (mut far, near) = tokio::io::duplex(PIPE);
        far.write_all(first).await.unwrap();
        let (r, w) = tokio::io::split(near);

        // when
        let result = MuxClient::handshake(r, w, ClientConfig::default()).await;

        // then
        assert!(
            matches!(result, Err(HandshakeError::Unsupported(_))),
            "{:?}: {result:?}",
            String::from_utf8_lossy(first)
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_relay_hello_handshake_should_answer_with_own_hello() {
    // given
    let (mut far, near) = tokio::io::duplex(PIPE);
    far.write_all(HELLO).await.unwrap();
    let (r, w) = tokio::io::split(near);

    // when
    let client = MuxClient::handshake(r, w, ClientConfig::default())
        .await
        .unwrap();

    // then
    let mut hello = [0u8; 8];
    far.read_exact(&mut hello).await.unwrap();
    assert_eq!(&hello, HELLO);
    assert!(!client.is_closed());
}

#[tokio::test(flavor = "current_thread")]
async fn given_client_version_2_serve_should_fail_with_version_error() {
    for line in [&b"PUMUX 2\n"[..], b"hello\n"] {
        // given
        let (client_io, server_io) = tokio::io::duplex(PIPE);
        let (sr, sw) = tokio::io::split(server_io);
        let (mut read, mut write) = tokio::io::split(client_io);

        // when
        write.write_all(line).await.unwrap();
        let served = serve(sr, sw, memory_connect(), ServerConfig::default()).await;

        // then
        assert!(matches!(served, Err(ServeError::Version(_))), "{served:?}");
        let mut out = Vec::new();
        read.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, HELLO, "the relay wrote more than its hello");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_input_closed_before_client_hello_serve_should_return_ok() {
    // given
    let (sr, sw) = (tokio::io::empty(), tokio::io::sink());

    // when
    let served = serve(sr, sw, memory_connect(), ServerConfig::default()).await;

    // then
    assert!(served.is_ok(), "{served:?}");
}

// --- liveness and link faults (virtual time) -------------------------------

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_blackholed_link_should_end_with_ping_timeout_and_fail_channels() {
    // given
    let (client, _serve, link) = linked_session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let (mut reader, mut writer) = open_command(&client, "echo").await;
    writer.write_all(b"ok\n").await.unwrap();
    let mut ok = [0u8; 3];
    reader.read_exact(&mut ok).await.unwrap();

    // when
    link.blackhole();
    let start = Instant::now();
    let reason = client.closed().await;

    // then
    let elapsed = start.elapsed();
    assert_eq!(reason, CloseReason::PingTimeout);
    assert!(
        elapsed >= Duration::from_secs(15) && elapsed <= Duration::from_secs(21),
        "took {elapsed:?}"
    );
    let read = reader.read(&mut [0u8; 8]).await;
    assert!(
        matches!(&read, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted),
        "{read:?}"
    );
    assert!(writer.write_all(b"x").await.is_err());
    assert!(matches!(
        client.open().await,
        Err(OpenError::SessionClosed(CloseReason::PingTimeout))
    ));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_blackholed_link_should_fail_a_pending_open() {
    // given
    let (client, _serve, link) = linked_session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    link.blackhole();

    // when
    let result = client.open().await;

    // then
    assert!(
        matches!(
            result,
            Err(OpenError::SessionClosed(CloseReason::PingTimeout))
        ),
        "{:?}",
        result.err()
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_answered_pings_should_keep_session_open_past_relay_idle_timeout() {
    // given
    let (client, serve) = session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;

    // when: three minutes with no channel traffic at all
    tokio::time::sleep(Duration::from_secs(180)).await;

    // then
    assert!(!client.is_closed());
    assert!(!serve.is_finished());
    assert_eq!(echo_once(&client, "alive").await, "alive\n");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_cut_link_should_fail_all_channels_and_resolve_closed() {
    // given
    let (client, _serve, link) = linked_session(
        memory_connect(),
        ServerConfig::default(),
        ClientConfig::default(),
    )
    .await;
    let mut channels = Vec::new();
    for _ in 0..3 {
        channels.push(open_command(&client, "hold").await);
    }

    // when
    link.cut();
    let reason = tokio::time::timeout(Duration::from_secs(1), client.closed())
        .await
        .expect("closed() did not resolve");

    // then
    assert!(
        matches!(reason, CloseReason::Eof | CloseReason::Io(_)),
        "{reason:?}"
    );
    for (reader, writer) in &mut channels {
        assert!(reader.read(&mut [0u8; 8]).await.is_err());
        assert!(writer.write_all(b"x").await.is_err());
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_nothing_received_serve_should_exit_after_60s() {
    // given: a client that handshakes, opens a channel, then goes silent
    let (mut read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });
    let start = Instant::now();

    // when
    let served = serve.await.unwrap();

    // then
    let elapsed = start.elapsed();
    assert!(matches!(served, Err(ServeError::IdleTimeout)), "{served:?}");
    assert!(
        elapsed >= Duration::from_secs(60) && elapsed < Duration::from_secs(61),
        "took {elapsed:?}"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_traffic_serve_idle_timer_should_restart() {
    // given
    let (mut read, mut write, serve) = raw_client(memory_connect(), ServerConfig::default()).await;
    let start = Instant::now();

    // when: a ping every 50 s keeps it alive past 60 s
    for i in 0..3u8 {
        tokio::time::sleep(Duration::from_secs(50)).await;
        send(&mut write, Frame::Ping { data: [i; 8] }).await;
        assert_eq!(next_frame(&mut read).await, Frame::Pong { data: [i; 8] });
    }
    let served = serve.await.unwrap();

    // then
    assert!(matches!(served, Err(ServeError::IdleTimeout)));
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_secs(210) && elapsed < Duration::from_secs(211),
        "took {elapsed:?}"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_client_should_ping_every_5s() {
    // given: a hand-played relay that records pings and answers none
    let (client_io, relay_io) = tokio::io::duplex(PIPE);
    let (mut read, mut write) = tokio::io::split(relay_io);
    write.write_all(HELLO).await.unwrap();
    let (r, w) = tokio::io::split(client_io);
    let client = MuxClient::handshake(r, w, ClientConfig::default())
        .await
        .unwrap();
    let mut hello = [0u8; 8];
    read.read_exact(&mut hello).await.unwrap();
    let start = Instant::now();

    // when
    let mut at = Vec::new();
    while at.len() < 3 {
        if let Ok(Some(Frame::Ping { .. })) = frame::read_frame(&mut read).await {
            at.push(start.elapsed().as_secs());
        } else {
            break;
        }
    }

    // then
    assert_eq!(at, vec![5, 10, 15]);
    assert_eq!(client.closed().await, CloseReason::PingTimeout);
    // the second unanswered ping was due at 20 s; the reader then gets one grace period
    assert_eq!(
        start.elapsed(),
        Duration::from_secs(20) + super::client::PONG_GRACE
    );
}

/// A relay's output after an executor stall: the hello, then the pong for
/// ping 0, readable from `pong_at` on but announced to no one (the wake that
/// would have read it in time never ran). Pending forever after.
struct StalledRelay {
    pending: Vec<u8>,
    hello_len: usize,
    pong_at: Instant,
    /// Model Windows stdout: the first read after `pong_at` goes to a
    /// blocking thread and returns `Pending`, completing after this long.
    blocking: Option<Duration>,
    read_done_at: Option<Instant>,
}

impl AsyncRead for StalledRelay {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        let now = Instant::now();
        if self.hello_len == 0
            && now >= self.pong_at
            && let Some(delay) = self.blocking
        {
            match self.read_done_at {
                None => {
                    let done = now + delay;
                    self.read_done_at = Some(done);
                    let waker = cx.waker().clone();
                    tokio::spawn(async move {
                        tokio::time::sleep_until(done).await;
                        waker.wake();
                    });
                    return std::task::Poll::Pending;
                }
                Some(done) if now < done => return std::task::Poll::Pending,
                Some(_) => {}
            }
        }
        let available = if self.hello_len > 0 {
            self.hello_len
        } else if Instant::now() >= self.pong_at {
            self.pending.len()
        } else {
            0
        };
        if available == 0 {
            return std::task::Poll::Pending;
        }
        let n = available.min(buf.remaining());
        buf.put_slice(&self.pending[..n]);
        self.pending.drain(..n);
        self.hello_len = self.hello_len.saturating_sub(n);
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_pong_readable_when_the_ping_deadline_wakes_should_keep_the_session() {
    // The reader and the ping deadline become ready in the same poll; the
    // pong arrived in time, so whatever order `select!` polls them in, the
    // session must survive. Repeated so every order is tried.
    for _ in 0..32 {
        // given: ping 0 goes out at 5 s and is due by 15 s; its pong is
        // readable from 14 s, but only noticed when the deadline wakes the driver
        let start = Instant::now();
        let mut pending = HELLO.to_vec();
        pending.extend_from_slice(
            &Frame::Pong {
                data: 0u64.to_be_bytes(),
            }
            .to_bytes(),
        );
        let relay = StalledRelay {
            pending,
            hello_len: HELLO.len(),
            pong_at: start + Duration::from_secs(14),
            blocking: None,
            read_done_at: None,
        };
        let config = ClientConfig {
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(10),
            missed_pings_allowed: 1,
            ..ClientConfig::default()
        };
        let client = MuxClient::handshake(relay, tokio::io::sink(), config)
            .await
            .unwrap();

        // when: past ping 0's deadline
        tokio::time::sleep_until(start + Duration::from_millis(15_500)).await;

        // then
        assert!(!client.is_closed(), "{:?}", client.closed().await);
        client.close();
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_pong_in_a_blocking_read_when_the_deadline_wakes_should_keep_the_session() {
    // Windows: the relay's stdout read runs on a blocking thread, so the
    // reader can return `Pending` with the pong already in the pipe, and a
    // single yield is not enough for it to arrive. Repeated for every order.
    for _ in 0..32 {
        // given: ping 0 is due by 15 s; its pong is in the pipe from 14 s, but
        // the read that returns it completes 50 ms after the reader first asks
        let start = Instant::now();
        let mut pending = HELLO.to_vec();
        pending.extend_from_slice(
            &Frame::Pong {
                data: 0u64.to_be_bytes(),
            }
            .to_bytes(),
        );
        let relay = StalledRelay {
            pending,
            hello_len: HELLO.len(),
            pong_at: start + Duration::from_secs(14),
            blocking: Some(Duration::from_millis(50)),
            read_done_at: None,
        };
        let config = ClientConfig {
            ping_interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(10),
            missed_pings_allowed: 1,
            ..ClientConfig::default()
        };
        let client = MuxClient::handshake(relay, tokio::io::sink(), config)
            .await
            .unwrap();

        // when: past ping 0's deadline
        tokio::time::sleep_until(start + Duration::from_millis(15_500)).await;

        // then
        assert!(!client.is_closed(), "{:?}", client.closed().await);
        client.close();
    }
}

/// A channel with a full window queued doesn't hold back a reply on another
/// channel: the writer takes a frame from each channel in turn, and each
/// channel's frames keep their order.
#[tokio::test]
async fn given_a_channel_with_a_window_queued_should_write_another_channels_reply_next() {
    let (out, rx) = Outbox::new();
    for n in 0..4u8 {
        out.send(Frame::Data {
            id: 1,
            bytes: vec![n; frame::MAX_PAYLOAD],
        });
    }
    out.send(Frame::Eof { id: 1 });
    out.send(Frame::Data {
        id: 2,
        bytes: b"reply".to_vec(),
    });
    out.send(Frame::Close { id: 2 });
    drop(out);
    let mut written = Vec::new();
    write_loop(rx, &mut written).await.unwrap();

    let mut read = written.as_slice();
    let mut frames = Vec::new();
    while let Some(frame) = frame::read_frame(&mut read).await.unwrap() {
        frames.push(match frame {
            Frame::Data { id, bytes } => format!("data {id} {}", bytes[0]),
            Frame::Eof { id } => format!("eof {id}"),
            Frame::Close { id } => format!("close {id}"),
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(
        frames,
        [
            "data 1 0",
            "data 2 114",
            "data 1 1",
            "close 2",
            "data 1 2",
            "data 1 3",
            "eof 1"
        ]
    );
}

// --- closing from the relay side ------------------------------------------

/// Daemon connections whose far ends the test keeps, in open order.
type Kept = Arc<std::sync::Mutex<Vec<DuplexStream>>>;

fn kept_connect(kept: Kept) -> impl FnMut() -> std::future::Ready<io::Result<DuplexStream>> {
    move || {
        let (ours, theirs) = tokio::io::duplex(PIPE);
        kept.lock().unwrap().push(theirs);
        std::future::ready(Ok(ours))
    }
}

/// Whether the relay's end of a kept connection is gone (EOF within 2 s).
async fn ended(theirs: &mut DuplexStream) -> bool {
    let mut byte = [0u8; 1];
    matches!(
        tokio::time::timeout(Duration::from_secs(2), theirs.read(&mut byte)).await,
        Ok(Ok(0) | Err(_))
    )
}

/// A relay dropped mid-session (its owner gave up on it) leaves no channel
/// task holding a daemon connection.
#[tokio::test(flavor = "current_thread")]
async fn given_serve_dropped_should_end_every_daemon_connection() {
    let kept = Kept::default();
    let (mut read, mut write, serve) =
        raw_client(kept_connect(kept.clone()), ServerConfig::default()).await;
    send(&mut write, Frame::Open { id: 1 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });

    serve.abort();
    let _ = serve.await;

    let mut theirs = kept.lock().unwrap().remove(0);
    assert!(ended(&mut theirs).await, "a channel task outlived serve");
}

/// `serve_until`: once told to close, no new channel opens; a channel that
/// ends within the grace has its last bytes delivered and flushed; one with
/// no credit to send is aborted; then it returns.
#[tokio::test(flavor = "current_thread")]
async fn given_shutdown_should_refuse_opens_deliver_last_bytes_and_abort_the_stuck() {
    let kept = Kept::default();
    let (client_io, server_io) = tokio::io::duplex(PIPE);
    let (server_read, server_write) = tokio::io::split(server_io);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serve = tokio::spawn(serve_until(
        server_read,
        server_write,
        kept_connect(kept.clone()),
        small_window_server(1024),
        async {
            let _ = stopped.await;
        },
        Duration::from_millis(300),
    ));
    let (mut read, mut write) = tokio::io::split(client_io);
    let mut hello = [0u8; 8];
    read.read_exact(&mut hello).await.unwrap();
    write.write_all(HELLO).await.unwrap();
    send(&mut write, Frame::Open { id: 1 }).await;
    send(&mut write, Frame::Open { id: 2 }).await;
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 1 });
    assert_eq!(next_frame(&mut read).await, Frame::OpenOk { id: 2 });
    let (mut stuck, mut finishing) = {
        let mut kept = kept.lock().unwrap();
        let first = kept.remove(0);
        (first, kept.remove(0))
    };
    // Channel 1 has more to send than its window, and the client grants none.
    stuck.write_all(&[b's'; 4096]).await.unwrap();

    stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    send(&mut write, Frame::Open { id: 3 }).await;
    finishing.write_all(b"last\n").await.unwrap();
    drop(finishing);
    let mut frames = Vec::new();
    while let Ok(Some(frame)) =
        tokio::time::timeout(Duration::from_secs(3), frame::read_frame(&mut read))
            .await
            .expect("the relay finishes")
    {
        frames.push(frame);
    }
    let served = tokio::time::timeout(Duration::from_secs(1), serve)
        .await
        .expect("serve_until returns")
        .unwrap();

    assert!(served.is_ok(), "{served:?}");
    assert!(
        frames
            .iter()
            .any(|f| matches!(f, Frame::OpenFail { id: 3, .. })),
        "{frames:?}"
    );
    assert!(frames.contains(&Frame::Data {
        id: 2,
        bytes: b"last\n".to_vec()
    }));
    assert!(frames.contains(&Frame::Close { id: 2 }), "{frames:?}");
    assert!(ended(&mut stuck).await, "the stuck channel's task was left");
}

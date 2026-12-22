use std::path::PathBuf;

use pu_core::protocol::{BrowserDriver, BrowserHistory};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

struct TestSink(mpsc::UnboundedSender<BrowserEvent>);

impl BrowserSink for TestSink {
    fn event(&self, event: BrowserEvent) {
        let _ = self.0.send(event);
    }
}

fn sink() -> (Arc<dyn BrowserSink>, mpsc::UnboundedReceiver<BrowserEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(TestSink(tx)), rx)
}

async fn next(seen: &mut mpsc::UnboundedReceiver<BrowserEvent>) -> BrowserEvent {
    timeout(WAIT, seen.recv())
        .await
        .expect("timed out waiting for the session")
        .expect("session sink closed")
}

/// One accepted connection on the fake daemon: the requests it sent and its write half.
struct ServerConn {
    requests: mpsc::UnboundedReceiver<Request>,
    writer: pu_transport::WriteHalf,
    _reader: TaskGuard,
}

impl ServerConn {
    async fn request(&mut self) -> Request {
        timeout(WAIT, self.requests.recv())
            .await
            .expect("timed out waiting for a request")
            .expect("client closed the connection")
    }

    async fn send(&mut self, response: &Response) {
        let mut line = serde_json::to_vec(response).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
        self.writer.flush().await.unwrap();
    }
}

/// A fake daemon on a `pu_transport::Listener` handing each connection to the test.
struct FakeDaemon {
    connections: mpsc::UnboundedReceiver<ServerConn>,
    task: tokio::task::JoinHandle<()>,
    _home: tempfile::TempDir,
    socket: PathBuf,
}

impl FakeDaemon {
    fn start() -> Self {
        let home = tempfile::TempDir::new().unwrap();
        let socket = home.path().join("d.sock");
        let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
        let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
        let (tx, connections) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    continue;
                };
                let (read, writer) = stream.into_split();
                let (requests_tx, requests) = mpsc::unbounded_channel();
                let reader = tokio::spawn(async move {
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if requests_tx
                            .send(serde_json::from_str(&line).unwrap())
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                if tx
                    .send(ServerConn {
                        requests,
                        writer,
                        _reader: TaskGuard(reader),
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        Self {
            connections,
            task,
            _home: home,
            socket,
        }
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::local(&self.socket).unwrap()
    }

    async fn accept(&mut self) -> ServerConn {
        timeout(WAIT, self.connections.recv())
            .await
            .expect("timed out waiting for a connection")
            .unwrap()
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `Request` has no `PartialEq`; compare the wire form.
fn assert_request(got: Request, want: serde_json::Value) {
    assert_eq!(serde_json::to_value(got).unwrap(), want);
}

fn tab(id: &str, url: &str) -> BrowserTabInfo {
    BrowserTabInfo {
        tab_id: id.into(),
        url: url.into(),
        title: String::new(),
        loading: false,
        driver: BrowserDriver::Agent,
        can_go_back: false,
        can_go_forward: false,
        width: 1280,
        height: 800,
        opener: None,
        sign_in: false,
        sign_in_owner: false,
        sign_in_needed: None,
    }
}

fn options(tab_id: Option<&str>, url: Option<&str>) -> BrowserOptions {
    let mut options = BrowserOptions::new("/p", tab_id.map(Into::into), url.map(Into::into));
    options.fast_delay = Duration::from_millis(10);
    options.slow_delay = Duration::from_millis(40);
    options
}

#[test]
fn given_swift_schedule_should_retry_three_times_fast_then_slow() {
    let (fast, slow) = (Duration::from_millis(300), Duration::from_secs(2));
    let delays: Vec<_> = (1..=5).map(|n| retry_delay(n, fast, slow)).collect();
    assert_eq!(delays, vec![fast, fast, fast, slow, slow]);
    assert!(is_lost_tab("BROWSER_TAB_NOT_FOUND") && is_lost_tab("BROWSER_NO_TAB"));
    assert!(!is_lost_tab("BROWSER_NOT_FOUND"));
    assert!(describe("BROWSER_NOT_FOUND", "x").contains("Chrome"));
    assert!(
        describe("BROWSER_UNSUPPORTED", "old platform message")
            .contains("Update PurePoint on the project’s machine")
    );
    assert_eq!(describe("OTHER", "why"), "why");
}

#[tokio::test]
async fn given_no_tab_should_open_one_on_the_last_page_then_attach_and_stream() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = BrowserSession::start(
        daemon.client(),
        options(None, Some("http://localhost:3000/")),
        sink,
    );

    let mut open = daemon.accept().await;
    assert_request(
        open.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "open", "url": "http://localhost:3000/"}}),
    );
    open.send(&Response::BrowserTab {
        tab: tab("t1", "http://localhost:3000/"),
        reused: false,
    })
    .await;
    assert_eq!(
        next(&mut seen).await,
        BrowserEvent::Tab {
            tab: tab("t1", "http://localhost:3000/")
        }
    );

    let mut stream = daemon.accept().await;
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser_attach", "project_root": "/p", "tab_id": "t1"}),
    );
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost:3000/"),
        })
        .await;
    assert!(matches!(next(&mut seen).await, BrowserEvent::Tab { .. }));
    assert_eq!(next(&mut seen).await, BrowserEvent::Live);

    stream
        .send(&Response::BrowserFrame {
            tab_id: "t1".into(),
            seq: 1,
            data: "/9j/".into(),
            width: 1280.0,
            height: 800.0,
        })
        .await;
    assert_eq!(
        next(&mut seen).await,
        BrowserEvent::Frame {
            seq: 1,
            data: "/9j/".into(),
            width: 1280.0,
            height: 800.0
        }
    );

    // Ops go out on the stream, defaulting to its tab.
    session.send(BrowserOp::FrameAck {
        tab_id: None,
        seq: 1,
    });
    session.send(BrowserOp::History {
        tab_id: None,
        direction: BrowserHistory::Back,
    });
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "frame_ack", "tab_id": null, "seq": 1}}),
    );
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "history", "tab_id": null, "direction": "back"}}),
    );

    stream
        .send(&Response::Error {
            code: "BROWSER_NAVIGATION_FAILED".into(),
            message: "net::ERR".into(),
            detail: None,
        })
        .await;
    assert_eq!(
        next(&mut seen).await,
        BrowserEvent::Notice {
            code: "BROWSER_NAVIGATION_FAILED".into(),
            message: "net::ERR".into()
        }
    );

    stream
        .send(&Response::BrowserTabClosed {
            tab_id: "t1".into(),
        })
        .await;
    assert_eq!(next(&mut seen).await, BrowserEvent::Closed);
}

#[tokio::test]
async fn given_a_lost_tab_should_open_a_new_one_on_its_last_page() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = BrowserSession::start(
        daemon.client(),
        options(Some("old"), Some("http://localhost:5173/a")),
        sink,
    );

    let mut stream = daemon.accept().await;
    assert!(matches!(
        stream.request().await,
        Request::BrowserAttach { tab_id: Some(id), .. } if id == "old"
    ));
    stream
        .send(&Response::Error {
            code: "BROWSER_TAB_NOT_FOUND".into(),
            message: "no tab old".into(),
            detail: None,
        })
        .await;
    assert!(matches!(
        next(&mut seen).await,
        BrowserEvent::Retrying { attempt: 1, .. }
    ));

    let mut open = daemon.accept().await;
    assert_request(
        open.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "open", "url": "http://localhost:5173/a"}}),
    );
    open.send(&Response::BrowserTab {
        tab: tab("new", "about:blank"),
        reused: false,
    })
    .await;
    assert!(matches!(next(&mut seen).await, BrowserEvent::Tab { .. }));
    let mut stream = daemon.accept().await;
    assert!(matches!(
        stream.request().await,
        Request::BrowserAttach { tab_id: Some(id), .. } if id == "new"
    ));
}

#[tokio::test]
async fn given_a_final_daemon_error_should_fail_with_its_description() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = BrowserSession::start(daemon.client(), options(None, None), sink);
    let mut open = daemon.accept().await;
    let _ = open.request().await;
    open.send(&Response::Error {
        code: "BROWSER_NOT_FOUND".into(),
        message: "no chrome".into(),
        detail: None,
    })
    .await;
    match next(&mut seen).await {
        BrowserEvent::Failed { code, message } => {
            assert_eq!(code, "BROWSER_NOT_FOUND");
            assert!(message.contains("PU_BROWSER"));
        }
        other => panic!("expected failed, got {other:?}"),
    }
}

#[tokio::test]
async fn given_a_dropped_stream_should_reattach_and_replay_the_last_resize() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = BrowserSession::start(daemon.client(), options(Some("t1"), None), sink);

    let mut stream = daemon.accept().await;
    let _ = stream.request().await;
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost/"),
        })
        .await;
    assert!(matches!(next(&mut seen).await, BrowserEvent::Tab { .. }));
    assert_eq!(next(&mut seen).await, BrowserEvent::Live);
    session.send(BrowserOp::Resize {
        tab_id: None,
        width: 640,
        height: 480,
        scale: 2.0,
    });
    let _ = stream.request().await;
    drop(stream);
    assert!(matches!(
        next(&mut seen).await,
        BrowserEvent::Retrying { attempt: 1, .. }
    ));

    let mut stream = daemon.accept().await;
    let _ = stream.request().await;
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost/"),
        })
        .await;
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "resize", "tab_id": null, "width": 640, "height": 480, "scale": 2.0}}),
    );
}

#[tokio::test]
async fn given_a_daemon_that_never_answers_the_attach_should_retry() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    // Only this test withholds the reply, so only it shortens the attach deadline.
    let mut options = options(Some("t1"), None);
    options.attach_timeout = Duration::from_millis(200);
    let _session = BrowserSession::start(daemon.client(), options, sink);
    let mut silent = daemon.accept().await;
    let _ = silent.request().await;
    // No reply: the session gives up on this connection and reconnects.
    match next(&mut seen).await {
        BrowserEvent::Retrying { message, .. } => assert!(message.contains("attach"), "{message}"),
        other => panic!("expected a retry, got {other:?}"),
    }
    let mut again = daemon.accept().await;
    assert_request(
        again.request().await,
        serde_json::json!({"type": "browser_attach", "project_root": "/p", "tab_id": "t1"}),
    );
    drop(silent);
}

#[tokio::test]
async fn given_input_sent_before_the_attach_answers_should_drop_it_and_keep_the_resize() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = BrowserSession::start(daemon.client(), options(Some("t1"), None), sink);
    let mut stream = daemon.accept().await;
    let _ = stream.request().await; // the attach
    // The pane clicks and resizes while the attach is still unanswered.
    session.send(BrowserOp::Input {
        tab_id: None,
        event: pu_core::protocol::BrowserInputEvent::Text {
            text: "stale".into(),
        },
    });
    session.send(BrowserOp::Resize {
        tab_id: None,
        width: 640,
        height: 480,
        scale: 2.0,
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost/"),
        })
        .await;
    assert!(matches!(next(&mut seen).await, BrowserEvent::Tab { .. }));
    assert_eq!(next(&mut seen).await, BrowserEvent::Live);
    // Only the resize reaches the live stream; the text belonged to no stream.
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "resize", "tab_id": null, "width": 640, "height": 480, "scale": 2.0}}),
    );
    session.send(BrowserOp::History {
        tab_id: None,
        direction: BrowserHistory::Reload,
    });
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "history", "tab_id": null, "direction": "reload"}}),
    );
}

/// A connection whose writes never complete: a relay that stopped taking bytes.
struct StalledConnector;

struct NeverWrites;

impl tokio::io::AsyncWrite for NeverWrites {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Pending
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

impl crate::daemon::client::Connector for StalledConnector {
    fn open(&self) -> crate::daemon::client::OpenFuture<'_> {
        Box::pin(async {
            let (_ours, theirs) = tokio::io::duplex(64);
            Ok((
                Box::new(theirs) as crate::daemon::client::BoxRead,
                Box::new(NeverWrites) as crate::daemon::client::BoxWrite,
            ))
        })
    }
    fn describe(&self) -> String {
        "a stalled relay".into()
    }
}

#[tokio::test]
async fn given_a_relay_that_stops_taking_bytes_should_give_up_the_write_and_retry() {
    let (sink, mut seen) = sink();
    let mut options = options(Some("t1"), None);
    options.write_timeout = Duration::from_millis(100);
    let _session =
        BrowserSession::start(DaemonClient::new(Arc::new(StalledConnector)), options, sink);
    // The attach write never completes: the session drops the connection and retries
    // instead of waiting forever.
    match next(&mut seen).await {
        BrowserEvent::Retrying {
            attempt: 1,
            message,
            ..
        } => {
            assert!(message.contains("stopped taking data"), "{message}")
        }
        other => panic!("expected a first retry, got {other:?}"),
    }
    // ...and then really tries again, on a new connection.
    match next(&mut seen).await {
        BrowserEvent::Retrying {
            attempt: 2,
            message,
            ..
        } => {
            assert!(message.contains("stopped taking data"), "{message}")
        }
        other => panic!("expected a second attempt, got {other:?}"),
    }
}

/// Attaches on a fresh connection, goes live, then drops it; returns the retry's attempt.
async fn attach_then_drop(
    daemon: &mut FakeDaemon,
    seen: &mut mpsc::UnboundedReceiver<BrowserEvent>,
) -> u32 {
    let mut stream = daemon.accept().await;
    let _ = stream.request().await;
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost/"),
        })
        .await;
    assert!(matches!(next(seen).await, BrowserEvent::Tab { .. }));
    assert_eq!(next(seen).await, BrowserEvent::Live);
    drop(stream);
    match next(seen).await {
        BrowserEvent::Retrying { attempt, .. } => attempt,
        other => panic!("expected a retry, got {other:?}"),
    }
}

#[tokio::test]
async fn given_a_stream_that_drops_right_after_attaching_should_keep_backing_off() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let _session = BrowserSession::start(daemon.client(), options(Some("t1"), None), sink);
    let attempts = [
        attach_then_drop(&mut daemon, &mut seen).await,
        attach_then_drop(&mut daemon, &mut seen).await,
        attach_then_drop(&mut daemon, &mut seen).await,
    ];
    assert_eq!(attempts, [1, 2, 3]);
}

#[tokio::test]
async fn given_a_stream_that_stayed_up_should_start_the_retry_schedule_over() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let mut options = options(Some("t1"), None);
    options.stable_after = Duration::ZERO;
    let _session = BrowserSession::start(daemon.client(), options, sink);
    let attempts = [
        attach_then_drop(&mut daemon, &mut seen).await,
        attach_then_drop(&mut daemon, &mut seen).await,
    ];
    assert_eq!(attempts, [1, 1]);
}

#[tokio::test]
async fn given_an_op_made_for_an_earlier_stream_should_drop_it_but_keep_a_resize() {
    let mut daemon = FakeDaemon::start();
    let (sink, mut seen) = sink();
    let session = BrowserSession::start(daemon.client(), options(Some("t1"), None), sink);
    assert_eq!(attach_then_drop(&mut daemon, &mut seen).await, 1);

    // The second stream goes live.
    let mut stream = daemon.accept().await;
    let _ = stream.request().await;
    stream
        .send(&Response::BrowserAttached {
            tab: tab("t1", "http://localhost/"),
        })
        .await;
    assert!(matches!(next(&mut seen).await, BrowserEvent::Tab { .. }));
    assert_eq!(next(&mut seen).await, BrowserEvent::Live);

    // An ack the pane made for the first stream arrives late: it never reaches this one.
    session.send_on(
        BrowserOp::FrameAck {
            tab_id: None,
            seq: 9,
        },
        1,
    );
    // A late resize still applies (only the newest size matters)...
    session.send_on(
        BrowserOp::Resize {
            tab_id: None,
            width: 640,
            height: 480,
            scale: 1.0,
        },
        1,
    );
    // ...and an op made for this stream goes through.
    session.send_on(
        BrowserOp::FrameAck {
            tab_id: None,
            seq: 2,
        },
        2,
    );
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "resize", "tab_id": null, "width": 640, "height": 480, "scale": 1.0}}),
    );
    assert_request(
        stream.request().await,
        serde_json::json!({"type": "browser", "project_root": "/p", "op": {"action": "frame_ack", "tab_id": null, "seq": 2}}),
    );
}

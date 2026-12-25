//! A fake daemon for the live panes' session tests: a `pu_transport::Listener` handing each
//! connection to the test, which reads the requests the session wrote and answers them.

use std::path::PathBuf;

use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::stream::TaskGuard;
use crate::daemon::client::DaemonClient;

pub const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// One accepted connection on the fake daemon: the requests it sent and its write half.
pub struct ServerConn {
    requests: mpsc::UnboundedReceiver<Request>,
    writer: pu_transport::WriteHalf,
    _reader: TaskGuard,
}

impl ServerConn {
    pub async fn request(&mut self) -> Request {
        timeout(WAIT, self.requests.recv())
            .await
            .expect("timed out waiting for a request")
            .expect("client closed the connection")
    }

    pub async fn send(&mut self, response: &Response) {
        let mut line = serde_json::to_vec(response).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
        self.writer.flush().await.unwrap();
    }
}

/// A fake daemon on a `pu_transport::Listener` handing each connection to the test.
pub struct FakeDaemon {
    connections: mpsc::UnboundedReceiver<ServerConn>,
    task: tokio::task::JoinHandle<()>,
    _home: tempfile::TempDir,
    socket: PathBuf,
}

impl FakeDaemon {
    pub fn start() -> Self {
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

    pub fn client(&self) -> DaemonClient {
        DaemonClient::local(&self.socket).unwrap()
    }

    pub async fn accept(&mut self) -> ServerConn {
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
pub fn assert_request(got: Request, want: serde_json::Value) {
    assert_eq!(serde_json::to_value(got).unwrap(), want);
}

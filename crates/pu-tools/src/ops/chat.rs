//! A chat, followed live.

use std::time::Duration;

use pu_core::conversation::{Conversation, Event, Snapshot};
use pu_core::protocol::{Batches, Request, Response};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::{Daemon, Error, client};

/// A chat, followed as it changes.
pub struct Stream {
    reader: BufReader<pu_transport::ReadHalf>,
    _writer: pu_transport::WriteHalf,
    mirror: Conversation,
    batches: Batches,
}

/// How long the daemon may take over each line of the first snapshot.
const FIRST_REPLY: Duration = Duration::from_secs(30);

impl Stream {
    pub async fn open(daemon: &Daemon, agent_id: &str) -> Result<Self, Error> {
        let request = Request::ConversationSubscribe {
            limit: Default::default(),
            agent_id: agent_id.to_owned(),
        };
        let (mut reader, writer) = daemon.open(&request).await?;
        let reply = client::read_reply(&mut reader, &mut Batches::default(), FIRST_REPLY).await?;
        match reply.ok_or_else(|| Error::Other("the daemon closed the stream".into()))? {
            Response::ConversationSubscribed { snapshot, .. } => Ok(Self {
                reader,
                _writer: writer,
                batches: Batches::default(),
                mirror: Conversation::mirror(*snapshot),
            }),
            Response::Error {
                code,
                message,
                detail,
            } => Err(Error::DaemonError {
                code,
                message,
                detail,
            }),
            other => Err(Error::Other(format!("unexpected reply: {other:?}"))),
        }
    }

    /// The next change, applied to the local copy. `None` when the daemon
    /// closes the stream. The line it came in is returned with it.
    pub async fn next(&mut self) -> Result<Option<(Event, String)>, Error> {
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line).await? == 0 {
                return Ok(None);
            }
            let Some(response) = self.batches.take(serde_json::from_str(line.trim())?) else {
                continue;
            };
            match response {
                Response::ConversationUpdate { event, .. } => {
                    self.mirror
                        .apply(&event, chrono::Utc::now().timestamp_millis());
                    return Ok(Some((*event, line)));
                }
                // The daemon starts over with a full snapshot if this client fell
                // behind. Returned as a change so the caller looks at the new state.
                whole @ Response::ConversationSubscribed { .. } => {
                    // One line, however many batches it came in.
                    let line = serde_json::to_string(&whole)? + "\n";
                    let Response::ConversationSubscribed { snapshot, .. } = whole else {
                        unreachable!("matched above");
                    };
                    let thread = snapshot.thread.clone();
                    self.mirror = Conversation::mirror(*snapshot);
                    return Ok(Some((Event::Thread { thread }, line)));
                }
                // The agent was killed.
                Response::Error { .. } => return Ok(None),
                _ => {}
            }
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        self.mirror.snapshot()
    }
}

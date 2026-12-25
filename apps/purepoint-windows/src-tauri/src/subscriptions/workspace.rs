//! A project's `subscribe_workspace` stream: the daemon hands each workspace command an
//! agent sends (`pu workspace`, `pu pane`, `pu tab`, `pu browser show`) to the app as a
//! `workspace_event`; the front end applies it (`WorkspaceRegistry.applyCommand`) and its
//! answer is written back on this same connection as `answer_workspace` (no reply).
//!
//! Every failure, including an `error` reply, is retried with backoff until the retries
//! run out; there is no `daemon_lost` (the status stream reports it).
//!
//! On a machine's daemon the loop follows the machine's gate (MACH-014): it waits while the
//! machine is down, failures then do not count, and a stream that subscribed starts its retry
//! count again, so a long-running app is not worn down by outages.

use std::sync::Arc;

use pu_core::protocol::{Request, Response, TabContent, WorkspaceAnswer, WorkspaceOutcome};

use super::{
    Emit, Gated, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState,
};
use super::{emit_state, next_reply};
use crate::daemon::client::{BoxWrite, DaemonClient, DaemonError, parse, write_request};

/// The first protocol whose daemon knows a simulator tab.
pub const SIMULATOR_PROTOCOL: u32 = 27;

/// The write half of the current workspace connection, shared with [`AnswerWriter::answer`],
/// and what the app knows of the daemon on the other end.
#[derive(Clone, Default)]
pub struct AnswerWriter {
    write: Arc<tokio::sync::Mutex<Option<BoxWrite>>>,
    /// The daemon the connection is to, asked its protocol when an answer names a simulator.
    client: Arc<std::sync::Mutex<Option<DaemonClient>>>,
    /// Whether that daemon can read a simulator tab; asked once per connection, when needed.
    knows_simulators: Arc<tokio::sync::Mutex<Option<bool>>>,
}

/// Whether `answer` names a simulator tab.
fn names_simulator(answer: &WorkspaceAnswer) -> bool {
    answer.snapshot.as_ref().is_some_and(|snapshot| {
        snapshot.panes.iter().any(|pane| {
            pane.tabs
                .iter()
                .any(|tab| tab.content == TabContent::Simulator)
        })
    })
}

/// The same answer without the one word a daemon older than [`SIMULATOR_PROTOCOL`] can't read,
/// which would end the project's workspace stream: a simulator tab is a page to it, under its
/// own name (as Apple's `WorkspaceAnswer.withoutSimulators`).
fn without_simulators(mut answer: WorkspaceAnswer) -> WorkspaceAnswer {
    if let Some(snapshot) = answer.snapshot.as_mut() {
        for tab in snapshot
            .panes
            .iter_mut()
            .flat_map(|pane| pane.tabs.iter_mut())
        {
            if tab.content == TabContent::Simulator {
                tab.content = TabContent::Page;
                tab.sim_id = None;
            }
        }
    }
    answer
}

impl AnswerWriter {
    fn set_client(&self, client: DaemonClient) {
        *self.client.lock().unwrap_or_else(|e| e.into_inner()) = Some(client);
    }

    /// Whether the daemon reads simulator tabs, asked once per connection. A daemon that
    /// cannot say is treated as an older one: a page is always readable.
    async fn daemon_knows_simulators(&self) -> bool {
        let mut known = self.knows_simulators.lock().await;
        if let Some(knows) = *known {
            return knows;
        }
        let client = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let knows = match client {
            Some(client) => matches!(
                client.request(&Request::Health).await,
                Ok(Response::HealthReport { protocol_version, .. })
                    if protocol_version >= SIMULATOR_PROTOCOL
            ),
            None => false,
        };
        *known = Some(knows);
        knows
    }

    /// Write the app's answer to `request_id` on the current connection; false when there is
    /// none or the write failed (the daemon then reports that no app answered).
    pub async fn answer(
        &self,
        project_root: &str,
        request_id: &str,
        answer: WorkspaceAnswer,
    ) -> bool {
        let answer = if names_simulator(&answer) && !self.daemon_knows_simulators().await {
            without_simulators(answer)
        } else {
            answer
        };
        let mut slot = self.write.lock().await;
        let Some(writer) = slot.as_mut() else {
            return false;
        };
        let request = Request::AnswerWorkspace {
            project_root: project_root.to_owned(),
            request_id: request_id.to_owned(),
            answer,
        };
        write_request(writer, &request).await.is_ok()
    }
}

/// Runs until the retries run out (`failed`) or the task is aborted.
pub async fn run(
    client: DaemonClient,
    project_root: String,
    policy: RetryPolicy,
    emit: Emit,
    writer: AnswerWriter,
) {
    let report = |state| {
        emit_state(
            &emit,
            SubscriptionKind::Workspace,
            Some(&project_root),
            state,
        )
    };
    writer.set_client(client.clone());
    let mut retries = Retries::new(policy);
    let mut gated = Gated::new(&client);
    loop {
        gated.before_attempt().await;
        let mut subscribed = false;
        let error = stream(&client, &project_root, &emit, &writer, &mut subscribed).await;
        *writer.write.lock().await = None;
        // The daemon may come back updated: ask again what it reads.
        *writer.knows_simulators.lock().await = None;
        // A remote stream that subscribed starts its count again, also when it then failed
        // because the machine went down (that failure is not counted below either).
        if subscribed && gated.is_remote() {
            retries = Retries::new(policy);
        }
        if !gated.failure_counts() {
            continue;
        }
        if !retries.fail() {
            return report(SubscriptionState::Failed {
                message: error.to_string(),
            });
        }
        report(retries.retrying(&error));
        retries.sleep().await;
    }
}

/// One connection: subscribe, then forward events until the stream ends.
async fn stream(
    client: &DaemonClient,
    project_root: &str,
    emit: &Emit,
    writer: &AnswerWriter,
    subscribed: &mut bool,
) -> DaemonError {
    let (mut reader, write) = match client.connect().await {
        Ok(connection) => connection,
        Err(error) => return error,
    };
    {
        let mut slot = writer.write.lock().await;
        let write = slot.insert(write);
        let request = Request::SubscribeWorkspace {
            project_root: project_root.to_owned(),
        };
        if let Err(error) = write_request(write, &request).await {
            return error;
        }
    }
    match next_reply(&mut reader).await {
        Ok(Ok(Response::WorkspaceSubscribed)) => {}
        Ok(Ok(Response::Error { message, .. })) => {
            return DaemonError::Io(format!("Workspace subscribe failed: {message}"));
        }
        Ok(Err(error)) | Err(error) => return error,
        Ok(Ok(_)) => {
            return DaemonError::Io("Unexpected response during workspace subscribe".into());
        }
    }
    *subscribed = true;
    emit_state(
        emit,
        SubscriptionKind::Workspace,
        Some(project_root),
        SubscriptionState::Subscribed,
    );
    loop {
        let line = match reader.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => return DaemonError::Eof,
            Err(e) => return DaemonError::Io(format!("Reading from the daemon failed: {e}")),
        };
        match parse(line) {
            Ok(Response::WorkspaceEvent {
                request_id,
                caller,
                workspace,
                command,
                ..
            }) => emit(SubscriptionEvent::Workspace {
                project_root: project_root.to_owned(),
                request_id,
                caller,
                workspace,
                command,
            }),
            Ok(Response::Error { message, .. }) => {
                return DaemonError::Io(format!("Workspace subscribe failed: {message}"));
            }
            Err(error @ DaemonError::Busy(_)) => return error,
            Err(DaemonError::Malformed { .. }) => {
                // A command this app cannot read still gets an answer, so the agent is not left
                // waiting for the daemon's timeout.
                if let Some(request_id) = unreadable_request_id(line) {
                    writer
                        .answer(project_root, &request_id, not_understood())
                        .await;
                }
            }
            _ => {}
        }
    }
}

/// The request id of a `workspace_event` line whose command this app cannot decode.
fn unreadable_request_id(line: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    if value.get("type")?.as_str()? != "workspace_event" {
        return None;
    }
    Some(value.get("request_id")?.as_str()?.to_owned())
}

fn not_understood() -> WorkspaceAnswer {
    WorkspaceAnswer {
        outcome: WorkspaceOutcome::NotFound,
        message: "This PurePoint app does not understand that command; update the app.".into(),
        snapshot: None,
        others: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_workspace_command_is_answered_by_its_request_id() {
        let line = format!(
            r#"{{"type":"workspace_event","project_root":"/p","request_id":"rq-1","command":{{"kind":"teleport","note":"{}"}}}}"#,
            "x".repeat(400)
        );
        assert!(matches!(
            parse(line.as_bytes()),
            Err(DaemonError::Malformed { .. })
        ));
        assert_eq!(
            unreadable_request_id(line.as_bytes()).as_deref(),
            Some("rq-1")
        );
        assert_eq!(
            unreadable_request_id(br#"{"type":"status_event","request_id":"rq-1"}"#),
            None
        );
        assert_eq!(unreadable_request_id(b"not json"), None);
        assert_eq!(not_understood().outcome, WorkspaceOutcome::NotFound);
    }
}

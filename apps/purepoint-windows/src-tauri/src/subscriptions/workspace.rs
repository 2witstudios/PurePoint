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

use pu_core::protocol::{Request, Response, WorkspaceAnswer};

use super::{
    Emit, Gated, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState,
};
use super::{emit_state, next_reply};
use crate::daemon::client::{BoxWrite, DaemonClient, DaemonError, write_request};

/// The write half of the current workspace connection, shared with [`AnswerWriter::answer`].
#[derive(Clone, Default)]
pub struct AnswerWriter(Arc<tokio::sync::Mutex<Option<BoxWrite>>>);

impl AnswerWriter {
    /// Write the app's answer to `request_id` on the current connection; false when there is
    /// none or the write failed (the daemon then reports that no app answered).
    pub async fn answer(&self, project_root: &str, request_id: &str, answer: WorkspaceAnswer) -> bool {
        let mut slot = self.0.lock().await;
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
    let report = |state| emit_state(&emit, SubscriptionKind::Workspace, Some(&project_root), state);
    let mut retries = Retries::new(policy);
    let mut gated = Gated::new(&client);
    loop {
        gated.before_attempt().await;
        let mut subscribed = false;
        let error = stream(&client, &project_root, &emit, &writer, &mut subscribed).await;
        *writer.0.lock().await = None;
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
        let mut slot = writer.0.lock().await;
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
        match next_reply(&mut reader).await {
            Ok(Ok(Response::WorkspaceEvent {
                request_id,
                caller,
                workspace,
                command,
                ..
            })) => emit(SubscriptionEvent::Workspace {
                project_root: project_root.to_owned(),
                request_id,
                caller,
                workspace,
                command,
            }),
            Ok(Ok(Response::Error { message, .. })) => {
                return DaemonError::Io(format!("Workspace subscribe failed: {message}"));
            }
            Ok(Err(error @ DaemonError::Busy(_))) | Err(error) => return error,
            Ok(_) => {}
        }
    }
}

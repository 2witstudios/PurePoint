//! Port of `Services/DaemonProjectsSubscription.swift`: the daemon's registered projects
//! (protocol 13). The daemon sends the full list of roots when the stream opens and again
//! after every add, remove or reorder, so a project added or removed anywhere shows up
//! without polling. Unlike the status stream it never gives up: a restarted daemon is
//! simply subscribed to again.

use pu_core::protocol::{Request, Response};

use super::{Emit, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState};
use super::{emit_state, next_reply};
use crate::daemon::client::{DaemonClient, DaemonError, parse, write_request};

/// Runs until the task is aborted.
pub async fn run(client: DaemonClient, policy: RetryPolicy, emit: Emit) {
    let mut retries = Retries::new(policy);
    loop {
        let error = stream(&client, &emit).await;
        // `max_retries` is `None` for this stream, so `fail` never ends it.
        if !retries.fail() {
            return emit_state(
                &emit,
                SubscriptionKind::Projects,
                None,
                SubscriptionState::Failed {
                    message: error.to_string(),
                },
            );
        }
        emit_state(
            &emit,
            SubscriptionKind::Projects,
            None,
            retries.retrying(&error),
        );
        retries.sleep().await;
    }
}

async fn stream(client: &DaemonClient, emit: &Emit) -> DaemonError {
    let (mut reader, mut writer) = match client.connect().await {
        Ok(connection) => connection,
        Err(error) => return error,
    };
    if let Err(error) = write_request(&mut writer, &Request::SubscribeProjects).await {
        return error;
    }
    match next_reply(&mut reader).await {
        Ok(Ok(Response::ProjectsSubscribed)) => {}
        Ok(Err(error)) | Err(error) => return error,
        Ok(Ok(_)) => {
            return DaemonError::Io("Unexpected response during projects subscribe".into());
        }
    }
    emit_state(
        emit,
        SubscriptionKind::Projects,
        None,
        SubscriptionState::Subscribed,
    );
    loop {
        let line = match reader.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => return DaemonError::Eof,
            Err(e) => return DaemonError::Io(format!("Reading from the daemon failed: {e}")),
        };
        let identities = identities(line);
        if let Ok(Response::ProjectsChanged { projects, .. }) = parse(line) {
            // Before the front end hears of them, so its first reads are allowed.
            crate::files::roots::global().set_daemon_projects(&projects);
            emit(SubscriptionEvent::Projects {
                projects,
                identities,
            });
        }
    }
}

/// The push's per-root git identities (MESH-PROJ.1), read from the raw line so they reach the
/// front end before this build's protocol types name the field. A push without them (an older
/// daemon) gives `None`.
pub(super) fn identities(line: &[u8]) -> Option<Vec<serde_json::Value>> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    value.get("identities")?.as_array().cloned()
}

//! Port of `Services/DaemonProjectsSubscription.swift`: the daemon's registered projects
//! (protocol 13). The daemon sends the full list of roots when the stream opens and again
//! after every add, remove or reorder, and with each root's git identity (MESH-PROJ.1) after
//! an identity change, upstream divergence (C16) included, at most once per root per second.
//! So a project added or removed anywhere, or a checkout that moved ahead or behind, shows up
//! without polling. Unlike the status stream it never gives up: a restarted daemon is simply
//! subscribed to again.
//!
//! On a machine's daemon (the Mac's per-machine `DaemonProjectsSubscription`) the loop follows
//! the machine's gate (MACH-014): it waits while the machine is down. Every dropped stream backs
//! off before the next attempt, also when the machine went down with it, and the backoff only
//! starts over once a stream stayed subscribed for [`STABLE_AFTER`]: a flapping SSH link (each
//! drop followed at once by a reconnect) waits longer each time instead of spinning.

use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};

use super::{
    Emit, Gated, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState,
};
use super::{emit_state, next_reply};
use crate::daemon::client::{DaemonClient, DaemonError, parse, write_request};

/// How long a stream must stay subscribed before its next drop starts the backoff over.
pub const STABLE_AFTER: Duration = Duration::from_secs(30);

/// Runs until the task is aborted.
pub async fn run(client: DaemonClient, policy: RetryPolicy, emit: Emit) {
    let mut retries = Retries::new(policy);
    let mut gated = Gated::new(&client);
    let local = !gated.is_remote();
    loop {
        gated.before_attempt().await;
        let mut subscribed_at = None;
        let error = stream(&client, &emit, local, &mut subscribed_at).await;
        if subscribed_at.is_some_and(|at: Instant| at.elapsed() >= STABLE_AFTER) {
            retries = Retries::new(policy);
        }
        if gated.failure_counts() {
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
        }
        // Then wait for the machine as well (`before_attempt`) when it went down.
        retries.sleep().await;
    }
}

async fn stream(
    client: &DaemonClient,
    emit: &Emit,
    local: bool,
    subscribed_at: &mut Option<Instant>,
) -> DaemonError {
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
    *subscribed_at = Some(Instant::now());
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
        if let Ok(Response::ProjectsChanged {
            projects,
            identities,
        }) = parse(line)
        {
            // Before the front end hears of them, so its first reads are allowed. A machine's
            // roots are not this computer's files.
            if local {
                crate::files::roots::global().set_daemon_projects(&projects);
            }
            emit(SubscriptionEvent::Projects {
                projects,
                identities,
            });
        }
    }
}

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
//!
//! A machine's daemon that refuses the subscribe (an `error` reply other than `BUSY`, as an older
//! daemon that does not know `subscribe_projects` gives, an unparseable line, or any other reply)
//! ends the loop as `failed` without retrying; the front end's inventory poll carries on. The
//! local stream retries those with its backoff instead, as the Mac's does.

use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};

use super::{
    Emit, Failure, Gated, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind,
    SubscriptionState,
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
        let error = match stream(&client, &emit, local, &mut subscribed_at).await {
            Failure::Fatal(message) => {
                return emit_state(
                    &emit,
                    SubscriptionKind::Projects,
                    None,
                    SubscriptionState::Failed { message },
                );
            }
            Failure::Retry(error) => error,
        };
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
) -> Failure {
    let (mut reader, mut writer) = match client.connect().await {
        Ok(connection) => connection,
        Err(error) => return Failure::Retry(error),
    };
    if let Err(error) = write_request(&mut writer, &Request::SubscribeProjects).await {
        return Failure::Retry(error);
    }
    match next_reply(&mut reader).await {
        Ok(Ok(Response::ProjectsSubscribed)) => {}
        // At its connection limit the daemon is alive: retry, don't give up.
        Ok(Err(error @ DaemonError::Busy(_))) => return Failure::Retry(error),
        // Refused (an error reply, an unparseable line or another reply): a machine's stream
        // stops (e.g. an older daemon without `subscribe_projects`; its poll carries on); the
        // local one retries, as the Mac's `DaemonProjectsSubscription` does.
        Ok(Ok(Response::Error { message, .. })) => {
            return refused(local, format!("Projects subscribe failed: {message}"));
        }
        Ok(Err(error)) => return refused(local, format!("Projects subscribe failed: {error}")),
        Ok(Ok(_)) => {
            return refused(
                local,
                "Unexpected response during projects subscribe".into(),
            );
        }
        Err(error) => return Failure::Retry(error),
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
            Ok(None) => return Failure::Retry(DaemonError::Eof),
            Err(e) => {
                return Failure::Retry(DaemonError::Io(format!(
                    "Reading from the daemon failed: {e}"
                )));
            }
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

/// A refused subscribe: the local stream retries, a machine's stream gives up.
fn refused(local: bool, message: String) -> Failure {
    if local {
        Failure::Retry(DaemonError::Io(message))
    } else {
        Failure::Fatal(message)
    }
}

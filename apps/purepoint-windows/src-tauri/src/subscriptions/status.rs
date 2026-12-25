//! Port of `Services/DaemonStatusSubscription.swift`: a project's `subscribe_status` stream.
//!
//! Losing an established stream means the daemon went away; even if the endpoint answers
//! again it may be a replacement that has never initialized this project or resumed its
//! agents, so the loop reports `daemon_lost` and ends instead of reconnecting. So does a
//! daemon that never answered within [`RetryPolicy::daemon_lost_after`] attempts.
//!
//! An `error` reply, to the subscribe or in place of a status, comes from a daemon that is
//! there (at its connection limit, or relaying for a machine it can't reach just now): the
//! stream is opened again with [`RetryPolicy::STATUS_REFUSED`]'s backoff for as long as the
//! project is followed, and never counts toward `daemon_lost`.
//!
//! On a machine's daemon the loop follows the machine's gate (MACH-014): it waits while the
//! machine is down, and failures then count toward neither `daemon_lost` nor the retry limit.
//!
//! Agent models are built from the raw payload by the front end (`DaemonWorkspaceService`).

use pu_core::protocol::{Request, Response};

use super::{
    Emit, Gated, Retries, RetryPolicy, SubscriptionEvent, SubscriptionKind, SubscriptionState,
};
use super::{emit_state, next_reply};
use crate::daemon::client::{DaemonClient, DaemonError, write_request};

/// Why one connection's stream ended.
enum Failure {
    /// The daemon can't be reached, or closed the connection.
    Retry(DaemonError),
    /// The daemon answered with something other than the stream.
    Refused(String),
}

/// Runs until the daemon is lost or the task is aborted. `policy` spaces the tries at a daemon
/// that can't be reached, `refused` those at one that refuses the stream.
pub async fn run(
    client: DaemonClient,
    project_root: String,
    policy: RetryPolicy,
    refused: RetryPolicy,
    emit: Emit,
) {
    let report = |state| emit_state(&emit, SubscriptionKind::Status, Some(&project_root), state);
    let mut subscribed = false;
    let mut retries = Retries::new(policy);
    let mut refusals = Retries::new(refused);
    let mut gated = Gated::new(&client);
    loop {
        gated.before_attempt().await;
        let mut delivered = false;
        let ended = stream(
            &client,
            &project_root,
            &emit,
            &mut subscribed,
            &mut delivered,
        )
        .await;
        if delivered {
            refusals = Retries::new(refused);
        }
        let error = match ended {
            Failure::Refused(message) => {
                retries = Retries::new(policy);
                gated.failure_counts();
                refusals.fail();
                report(refusals.retrying(&message));
                refusals.sleep().await;
                continue;
            }
            Failure::Retry(error) => error,
        };
        if !gated.failure_counts() {
            // The machine is down: wait for it. An established stream is still lost.
            if subscribed {
                return report(SubscriptionState::DaemonLost);
            }
            continue;
        }
        retries.fail();
        if subscribed || retries.daemon_lost() {
            return report(SubscriptionState::DaemonLost);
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
    subscribed: &mut bool,
    delivered: &mut bool,
) -> Failure {
    let (mut reader, mut writer) = match client.connect().await {
        Ok(connection) => connection,
        Err(error) => return Failure::Retry(error),
    };
    let request = Request::SubscribeStatus {
        project_root: project_root.to_owned(),
    };
    if let Err(error) = write_request(&mut writer, &request).await {
        return Failure::Retry(error);
    }
    match next_reply(&mut reader).await {
        Ok(Ok(Response::StatusSubscribed)) => {}
        Ok(reply) => return Failure::Refused(refusal(reply)),
        Err(error) => return Failure::Retry(error),
    }
    *subscribed = true;
    emit_state(
        emit,
        SubscriptionKind::Status,
        Some(project_root),
        SubscriptionState::Subscribed,
    );
    // The write half stays open: closing it would end the daemon's stream.
    loop {
        match next_reply(&mut reader).await {
            Ok(Ok(Response::StatusEvent { worktrees, agents })) => {
                *delivered = true;
                emit(SubscriptionEvent::Status {
                    project_root: project_root.to_owned(),
                    worktrees,
                    agents,
                })
            }
            // The daemon ended the stream but leaves the connection open, so waiting for the
            // next line would wait forever.
            Ok(reply @ (Ok(Response::Error { .. }) | Err(DaemonError::Busy(_)))) => {
                return Failure::Refused(refusal(reply));
            }
            Ok(_) => {}
            Err(error) => return Failure::Retry(error),
        }
    }
}

/// What a reply that is not the stream says.
fn refusal(reply: Result<Response, DaemonError>) -> String {
    match reply {
        Ok(Response::Error { message, .. }) => format!("Status stream refused: {message}"),
        Ok(_) => "Unexpected response during status subscribe".into(),
        Err(error) => error.to_string(),
    }
}

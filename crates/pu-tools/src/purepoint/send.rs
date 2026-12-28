//! `agent_send`.

use pu_core::conversation::{Delivery, DeliveryState, SteerOutcome};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Failure, Found, Outcome, PATIENCE, Session};
use crate::Error;
use crate::ops::send::{self, How, Message, Sent};

/// Message an agent.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Send {
    /// Agent ID.
    agent: String,
    message: String,
    /// When an agent that is working gets it. `now` (default): as soon as it
    /// can take a message, and nothing it does is cut off. `steer`: into its
    /// current turn, ahead of what waits. On Claude it is the same as `now`
    /// and cuts nothing off: for work that must stop at once, use
    /// agent_interrupt, then send the message. `queue`: after its current turn.
    #[serde(default)]
    when: When,
}

#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum When {
    #[default]
    Now,
    Steer,
    Queue,
}

pub async fn send(session: Session, args: Send) -> Outcome {
    if args.message.trim().is_empty() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "the message is empty",
            "Say something in `message`.",
        ));
    }
    let found = session.find_agent(&args.agent, None, true).await?;
    if session.is_caller(&found) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "that agent is you",
            "agent_list shows the other agents.",
        ));
    }
    let address = found.address();
    let request_id = pu_core::id::message_id();
    // One ID that says both which agent and which message.
    let message_id = format!("{address}/{request_id}");
    let message = Message {
        text: Some(args.message),
        how: match args.when {
            When::Now => How::FollowUp,
            When::Steer => How::Steer,
            When::Queue => How::Queue,
        },
        request_id: Some(request_id),
        ..Default::default()
    };
    // On its own, so that it ends the same way whether or not the call lasts:
    // typing into a terminal can take minutes.
    let sending = tokio::spawn(crate::client::same_call(deliver(found, message, args.when)));
    match tokio::time::timeout(PATIENCE, sending).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => Err(Error::Other(error.to_string()).into()),
        Err(_) => Ok(json!({
            "agent": address,
            "message_id": message_id,
            "state": "sending",
            "next": "It goes on without this call, so don't send it again. agent_wait on message_id waits for the reply. For a terminal, agent_read shows whether it arrived.",
        })),
    }
}

async fn deliver(found: Found, mut message: Message, when: When) -> Outcome {
    let address = found.address();
    let message_id = format!(
        "{address}/{}",
        message.request_id.as_deref().unwrap_or_default()
    );
    let project = found.project.as_deref();
    let mut sent = send::send(&found.route, project, &found.id, message.clone()).await;
    if let Err(Error::DaemonError { code, .. }) = &sent
        && matches!(code.as_str(), "NOT_A_CHAT" | "AGENT_NOT_FOUND")
    {
        // Refused, so nothing was sent. A terminal is typed into, and keeps
        // no receipts to ask for by ID.
        if !matches!(when, When::Now) && code == "NOT_A_CHAT" {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                format!("{address} runs in a terminal, which has no turns to steer or queue for"),
                "Leave `when` out.",
            ));
        }
        message.request_id = None;
        message.how = How::FollowUp;
        sent = send::send(&found.route, project, &found.id, message).await;
    }
    match sent {
        Ok(Sent::Receipt(delivery)) => {
            let state = state(&delivery);
            let mut value = json!({
                "agent": address,
                "message_id": message_id,
                "state": state,
            });
            if state == "uncertain" {
                value["next"] = json!(UNCERTAIN);
            }
            Ok(value)
        }
        // A terminal: what it types back is read, not waited for.
        Ok(Sent::Untracked { .. } | Sent::Written) => Ok(json!({
            "agent": address,
            "state": "typed_into_terminal",
            "next": "Terminals give no receipt. Use agent_read to see what came of it.",
        })),
        Err(error @ Error::DeliveryUnknown { .. }) => {
            let Error::DeliveryUnknown { error, .. } = &error else {
                unreachable!("matched above");
            };
            Err(Failure::new(
                "DELIVERY_UNKNOWN",
                format!("{address} may or may not have got the message: {error}"),
                "Don't send it again yet: agent_wait on this message_id says whether it arrived.",
            )
            .with("message_id", message_id))
        }
        Err(error) => Err(error.into()),
    }
}

/// What an uncertain message means for whoever sent it.
pub(super) const UNCERTAIN: &str = "Nobody knows whether the agent got it, and it isn't sent again by itself. agent_read shows whether it is in its chat. Send it again only if it isn't.";

/// Where the message is now, for the sender.
fn state(delivery: &Delivery) -> &'static str {
    match (delivery.state, delivery.steer_outcome) {
        // How it ended comes before how it got there.
        (DeliveryState::Failed, _) => "failed",
        (DeliveryState::Interrupted, _) => "interrupted",
        (DeliveryState::Withdrawn, _) => "withdrawn",
        (DeliveryState::Completed, _) => "completed",
        (_, Some(SteerOutcome::JoinedRunningTurn)) => "joined_current_turn",
        (_, Some(SteerOutcome::InterruptedAndSentNext)) => "interrupted_and_delivered",
        (_, Some(SteerOutcome::QueuedForNextTurn)) | (DeliveryState::Queued, _) => "queued",
        (DeliveryState::Uncertain, _) | (_, Some(SteerOutcome::Uncertain)) => "uncertain",
        // Handed over, and not begun: a running tool call may have to end.
        (DeliveryState::Starting, Some(SteerOutcome::Pending)) => "queued",
        (DeliveryState::Starting | DeliveryState::Accepted, _) => "delivered",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_steered_message_should_say_how_it_ended_once_it_has() {
        for (now, steer, said) in [
            ("completed", "queued_for_next_turn", "completed"),
            ("failed", "joined_running_turn", "failed"),
            ("accepted", "joined_running_turn", "joined_current_turn"),
            ("queued", "queued_for_next_turn", "queued"),
            ("starting", "pending", "queued"),
            ("uncertain", "uncertain", "uncertain"),
        ] {
            let delivery = serde_json::from_value(json!({
                "request_id": "r", "message_id": "m", "turn_id": "t",
                "state": now, "steer_outcome": steer,
            }));
            assert_eq!(state(&delivery.unwrap()), said, "{now}");
        }
    }
}

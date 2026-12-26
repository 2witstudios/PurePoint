use std::path::Path;

use pu_tools::ops::send::{How, Message, Sent, send};
use serde_json::json;

use crate::error::CliError;
use crate::{address, daemon_ctrl, output};

pub async fn run(
    socket: &Path,
    agent_id: &str,
    message: Message,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let route = address::route(socket);
    let project = super::explicit_project();
    let sent = send(&route, project.as_deref(), agent_id, message)
        .await
        .map_err(|error| unknown_or_refused(agent_id, error, json))?;
    match sent {
        Sent::Receipt(delivery) if json => {
            let mut receipt = serde_json::to_value(delivery)?;
            receipt["status"] = json!("ok");
            receipt["agent_id"] = json!(agent_id);
            output::print_json(receipt);
        }
        Sent::Receipt(delivery) => println!(
            "{}",
            output::conversation::format_delivery(&route.label(agent_id), &delivery)
        ),
        Sent::Untracked { turn_id } if json => output::print_json(json!({
            "status": "ok", "state": "untracked",
            "agent_id": agent_id, "turn_id": turn_id,
        })),
        Sent::Untracked { turn_id } => {
            println!("Submitted to {agent_id} (untracked legacy chat delivery, turn {turn_id})")
        }
        Sent::Written if json => {
            output::print_json(json!({"status": "ok", "agent_id": agent_id}));
        }
        Sent::Written => println!("Sent to {}", route.label(agent_id)),
    }
    Ok(())
}

/// The error for the caller to return, printed first when JSON was asked for.
fn unknown_or_refused(agent_id: &str, error: CliError, json: bool) -> CliError {
    match &error {
        CliError::DeliveryUnknown {
            request_id, error, ..
        } if json => output::print_json(json!({
            "status": "unknown", "state": "uncertain",
            "agent_id": agent_id, "request_id": request_id,
            "error": error,
        })),
        _ => return output::refused(error, json),
    }
    error
}

/// `--steer` and `--queue` as one choice; clap refuses both together.
pub fn how(steer: bool, queue: bool) -> How {
    match (steer, queue) {
        (true, _) => How::Steer,
        (_, true) => How::Queue,
        _ => How::FollowUp,
    }
}

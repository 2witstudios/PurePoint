//! Commands for a chat agent's controls: reasoning effort, mode (its
//! permission mode among them), the agent's own settings, and conversation
//! actions (sessions, fork, rewind, redo and the rest through `pu action`).

use std::path::Path;

use pu_core::conversation::{ConversationAction, Snapshot};
use pu_core::protocol::{Request, Response};

use super::conversation::request;
use crate::error::CliError;
use crate::output::controls::{
    format_action_result, format_efforts, format_modes, format_settings, mode_id,
};

async fn snapshot(socket: &Path, agent_id: &str, json: bool) -> Result<Snapshot, CliError> {
    match request(
        socket,
        &Request::ConversationGet {
            queue_preview: false,
            before_item_id: None,
            limit: Default::default(),
            agent_id: agent_id.to_owned(),
        },
        json,
    )
    .await?
    {
        Response::Conversation { snapshot, .. } => Ok(*snapshot),
        other => Err(CliError::Other(format!("unexpected response: {other:?}"))),
    }
}

fn done(agent_id: &str, json: bool, field: &str, value: &str, text: String) {
    if json {
        println!(
            "{}",
            serde_json::json!({"status": "ok", "agent_id": agent_id, field: value})
        );
    } else {
        println!("{text}");
    }
}

/// `pu effort <agent> [level]`: show the efforts offered, or choose one.
pub async fn effort(
    socket: &Path,
    agent_id: &str,
    level: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let Some(level) = level else {
        let session = snapshot(socket, agent_id, json).await?.session;
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "agent_id": agent_id,
                    "efforts": session.efforts,
                    "current_effort": session.current_effort,
                })
            );
        } else {
            println!("{}", format_efforts(&session));
        }
        return Ok(());
    };
    crate::daemon_ctrl::ensure_protocol(
        socket,
        crate::daemon_ctrl::CHAT_CONTROLS_PROTOCOL,
        "chat controls",
    )
    .await?;
    request(
        socket,
        &Request::ConversationSetEffort {
            agent_id: agent_id.to_owned(),
            effort: level.clone(),
        },
        json,
    )
    .await?;
    done(
        agent_id,
        json,
        "effort",
        &level,
        format!("Reasoning effort for {agent_id}: {level}"),
    );
    Ok(())
}

/// `pu mode <agent> [mode]`: show the modes offered, or choose one. The
/// daemon asks the same grant of it as of the apps' mode picker
/// (`conversation_set_mode`), whichever machine it is on.
pub async fn mode(
    socket: &Path,
    agent_id: &str,
    mode: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let session = snapshot(socket, agent_id, json).await?.session;
    let Some(mode) = mode else {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "agent_id": agent_id,
                    "modes": session.modes,
                    "current_mode": session.current_mode,
                })
            );
        } else {
            println!("{}", format_modes(&session));
        }
        return Ok(());
    };
    let mode = mode_id(&session, &mode).map_err(CliError::Other)?;
    request(
        socket,
        &Request::ConversationSetMode {
            agent_id: agent_id.to_owned(),
            mode: mode.clone(),
        },
        json,
    )
    .await?;
    done(
        agent_id,
        json,
        "mode",
        &mode,
        format!("Mode for {agent_id}: {mode}"),
    );
    Ok(())
}

/// `pu setting <agent> [id value]`: list the agent's settings, or change one.
pub async fn setting(
    socket: &Path,
    agent_id: &str,
    change: Option<(String, String)>,
    json: bool,
) -> Result<(), CliError> {
    let Some((setting_id, value)) = change else {
        let settings = snapshot(socket, agent_id, json).await?.session.settings;
        if json {
            println!(
                "{}",
                serde_json::json!({"agent_id": agent_id, "settings": settings})
            );
        } else {
            println!("{}", format_settings(&settings));
        }
        return Ok(());
    };
    crate::daemon_ctrl::ensure_protocol(
        socket,
        crate::daemon_ctrl::CHAT_CONTROLS_PROTOCOL,
        "chat controls",
    )
    .await?;
    request(
        socket,
        &Request::ConversationSetSetting {
            agent_id: agent_id.to_owned(),
            setting_id: setting_id.clone(),
            value: value.clone(),
        },
        json,
    )
    .await?;
    done(
        agent_id,
        json,
        "setting_id",
        &setting_id,
        format!("{setting_id} for {agent_id}: {value}"),
    );
    Ok(())
}

/// The action `pu action` was given, as the daemon reads it. An action this
/// CLI does not know is refused here rather than sent.
pub fn parse_action(text: &str) -> Result<ConversationAction, CliError> {
    let action: ConversationAction = serde_json::from_str(text)
        .map_err(|error| CliError::Other(format!("not an action: {error}")))?;
    if action == ConversationAction::Unknown {
        return Err(CliError::Other(
            "unknown action type; see docs/product/conversation.md for the actions".into(),
        ));
    }
    Ok(action)
}

/// Run one conversation action and print what it answered.
pub async fn action(
    socket: &Path,
    agent_id: &str,
    action: ConversationAction,
    json: bool,
) -> Result<(), CliError> {
    crate::daemon_ctrl::ensure_protocol(
        socket,
        crate::daemon_ctrl::CHAT_CONTROLS_PROTOCOL,
        "chat controls",
    )
    .await?;
    match request(
        socket,
        &Request::ConversationAction {
            agent_id: agent_id.to_owned(),
            action,
        },
        json,
    )
    .await?
    {
        Response::ConversationActionResult { agent_id, result } => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"agent_id": agent_id, "result": result})
                );
            } else {
                println!("{}", format_action_result(&agent_id, &result));
            }
            Ok(())
        }
        other => Err(CliError::Other(format!("unexpected response: {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_action_json_should_read_known_actions_and_refuse_others() {
        assert_eq!(
            parse_action(r#"{"type":"share"}"#).unwrap(),
            ConversationAction::Share
        );
        assert!(parse_action(r#"{"type":"teleport"}"#).is_err());
        assert!(parse_action("share").is_err());
    }
}

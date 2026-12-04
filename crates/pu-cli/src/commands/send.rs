use super::conversation::{missing_receipt_route, unsupported_receipts};
use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::conversation::{Delivery, SteerOutcome};
use pu_core::protocol::{Request, Response};
use pu_core::types::AgentMode;
use std::path::Path;
use std::time::Duration;

pub struct SendOptions {
    pub no_enter: bool,
    pub keys: Option<String>,
    pub request_id: Option<String>,
    pub steer: bool,
    pub queue: bool,
    pub json: bool,
}

pub async fn run(
    socket: &Path,
    agent_id: &str,
    text: Option<String>,
    options: SendOptions,
) -> Result<(), CliError> {
    let SendOptions {
        no_enter,
        keys,
        request_id,
        steer,
        queue,
        json,
    } = options;
    daemon_ctrl::ensure_daemon(socket).await?;

    if let (Some(text), None) = (text.as_deref(), keys.as_deref()) {
        let explicit_id = request_id.is_some();
        let request_id = request_id.unwrap_or_else(pu_core::id::session_id);
        let sender_agent_id = std::env::var("PU_AGENT_ID")
            .ok()
            .filter(|id| !id.is_empty());
        let request = if steer {
            Request::ConversationSubmitSteered {
                expected_session_id: None,
                agent_id: agent_id.to_owned(),
                request_id: request_id.clone(),
                text: text.to_owned(),
                expected_turn_id: None,
                sender_agent_id,
                attachments: vec![],
                mentions: vec![],
                ui: false,
            }
        } else {
            Request::ConversationSubmit {
                expected_session_id: None,
                follow_up: !queue,
                follow_up_turn_id: None,
                agent_id: agent_id.to_owned(),
                request_id: request_id.clone(),
                text: text.to_owned(),
                sender_agent_id,
                attachments: vec![],
                mentions: vec![],
                ui: false,
            }
        };
        let result = client::send_request(socket, &request).await;
        let reconciliation_error = |error: &str| {
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "unknown", "state": "uncertain",
                        "agent_id": agent_id, "request_id": request_id,
                        "error": error,
                    })
                );
            }
            CliError::Other(format!(
                "Delivery to {agent_id} unknown: {error}. Reconcile chat request {request_id} with `pu wait {agent_id} --request-id {request_id}`."
            ))
        };
        let result = result.map_err(|error| reconciliation_error(&error.to_string()))?;
        match result {
            Response::ConversationReceipt {
                agent_id: ref target,
                delivery,
                ..
            } if target == agent_id && delivery.request_id == request_id => {
                let mut delivery = *delivery;
                if steer {
                    await_steer_outcome(socket, agent_id, &mut delivery).await;
                }
                if json {
                    let mut receipt = serde_json::to_value(&delivery)?;
                    receipt["status"] = serde_json::json!("ok");
                    receipt["agent_id"] = serde_json::json!(agent_id);
                    println!("{receipt}");
                } else {
                    println!(
                        "{}",
                        output::conversation::format_delivery(agent_id, &delivery)
                    );
                }
                return Ok(());
            }
            response
                if steer && missing_receipt_route(&response, "conversation_submit_steered") =>
            {
                return output::check_response(
                    Response::Error {
                        code: "NOT_SUPPORTED".into(),
                        message: "This daemon does not support chat steering receipts.".into(),
                    },
                    json,
                )
                .map(|_| ());
            }
            response if missing_receipt_route(&response, "conversation_submit") => {
                if explicit_id {
                    return output::check_response(unsupported_receipts(), json).map(|_| ());
                }
                // Legacy Input can return Ok for either chat or PTY. Use the
                // legacy chat route first to identify an untracked chat send.
                let request = input_request(agent_id, AgentMode::Chat, Some(text), no_enter, None)?;
                match client::send_request(socket, &request).await? {
                    Response::ConversationSent { turn_id, .. } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "status": "ok", "state": "untracked",
                                    "agent_id": agent_id, "turn_id": turn_id,
                                })
                            );
                        } else {
                            println!(
                                "Submitted to {agent_id} (untracked legacy chat delivery, turn {turn_id})"
                            );
                        }
                        return Ok(());
                    }
                    response if !queue && not_chat(&response) => {}
                    response => {
                        output::check_response(response, json)?;
                        return Err(CliError::Other(
                            "unexpected legacy chat submission reply".into(),
                        ));
                    }
                }
            }
            response if !steer && !queue && !explicit_id && not_chat(&response) => {}
            Response::Error { code, message } if code == "DELIVERY_STORE_ERROR" => {
                return Err(reconciliation_error(&message));
            }
            response @ Response::Error { .. } => {
                return output::check_response(response, json).map(|_| ());
            }
            _ => {
                return Err(reconciliation_error("unexpected chat submission reply"));
            }
        }
    }

    // The daemon can route Input straight to a live PTY without consulting
    // the manifest. It also accepts submitted text on the legacy chat route.
    let request = input_request(
        agent_id,
        AgentMode::Terminal,
        text.as_deref(),
        no_enter,
        keys.as_deref(),
    )?;
    let mut resp = client::send_request(socket, &request).await?;
    if matches!(&resp, Response::Error { code, .. } if code == "NOT_A_TERMINAL") {
        let request = input_request(
            agent_id,
            AgentMode::Chat,
            text.as_deref(),
            no_enter,
            keys.as_deref(),
        )?;
        resp = client::send_request(socket, &request).await?;
    }

    output::check_response(resp, json)?;

    if json {
        println!(
            "{}",
            serde_json::json!({"status": "ok", "agent_id": agent_id})
        );
    } else {
        println!("Sent to {agent_id}");
    }
    Ok(())
}

async fn await_steer_outcome(socket: &Path, agent_id: &str, delivery: &mut Delivery) {
    let request = Request::ConversationDelivery {
        agent_id: agent_id.to_owned(),
        request_id: Some(delivery.request_id.clone()),
        turn_id: None,
    };
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while delivery.steer_outcome == Some(SteerOutcome::Pending) && delivery.pending() {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Ok(Response::ConversationReceipt {
                agent_id: target,
                delivery: next,
                ..
            }) = client::send_request(socket, &request).await
                && target == agent_id
                && next.request_id == delivery.request_id
            {
                *delivery = *next;
            }
        }
    })
    .await;
}

fn not_chat(response: &Response) -> bool {
    matches!(response, Response::Error { code, .. }
        if matches!(code.as_str(), "NOT_A_CHAT" | "AGENT_NOT_FOUND"))
}

fn input_request(
    agent_id: &str,
    mode: AgentMode,
    text: Option<&str>,
    no_enter: bool,
    keys: Option<&str>,
) -> Result<Request, CliError> {
    let agent_id = agent_id.to_owned();
    match (mode, keys.map(str::trim), text) {
        (AgentMode::Chat, Some("C-c" | "ctrl-c"), _) => {
            Ok(Request::ConversationInterrupt { agent_id })
        }
        (AgentMode::Chat, Some(_), _) => Err(CliError::Other(
            "chat agents accept only --keys C-c; send a message as text".into(),
        )),
        (AgentMode::Chat, None, Some(text)) => Ok(Request::ConversationSend {
            expected_session_id: None,
            agent_id,
            text: text.to_owned(),
            attachments: vec![],
            mentions: vec![],
        }),
        (AgentMode::Terminal, Some(keys), _) => Ok(Request::Input {
            agent_id,
            data: translate_keys(keys)?,
            submit: false,
            cancel_on_disconnect: false,
        }),
        (AgentMode::Terminal, None, Some(text)) => Ok(Request::Input {
            agent_id,
            data: text.as_bytes().to_vec(),
            submit: !no_enter,
            cancel_on_disconnect: false,
        }),
        (_, None, None) => Err(CliError::Other("provide text or --keys".into())),
    }
}

fn translate_keys(keys: &str) -> Result<Vec<u8>, CliError> {
    let mut result = Vec::new();
    for key in keys.split_whitespace() {
        match key {
            "C-c" | "ctrl-c" => result.push(0x03),
            "C-d" | "ctrl-d" => result.push(0x04),
            "C-z" | "ctrl-z" => result.push(0x1a),
            "C-l" | "ctrl-l" => result.push(0x0c),
            "C-a" | "ctrl-a" => result.push(0x01),
            "C-e" | "ctrl-e" => result.push(0x05),
            "C-u" | "ctrl-u" => result.push(0x15),
            "C-k" | "ctrl-k" => result.push(0x0b),
            "C-w" | "ctrl-w" => result.push(0x17),
            "Enter" | "enter" | "CR" => result.push(0x0d),
            "Tab" | "tab" => result.push(0x09),
            "Escape" | "escape" | "ESC" => result.push(0x1b),
            other => {
                // C-x pattern for any letter
                if let Some(letter) = other
                    .strip_prefix("C-")
                    .or_else(|| other.strip_prefix("ctrl-"))
                    && letter.len() == 1
                {
                    let ch = letter.chars().next().unwrap();
                    if ch.is_ascii_lowercase() {
                        result.push(ch as u8 - b'a' + 1);
                        continue;
                    }
                }
                return Err(CliError::Other(format!("unknown key: {other}")));
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_chat_should_send_text_as_a_message_even_without_enter() {
        let request = input_request("ag-chat", AgentMode::Chat, Some("hello"), true, None);
        assert!(matches!(
            request.unwrap(),
            Request::ConversationSend { agent_id, text, attachments, mentions, .. }
                if agent_id == "ag-chat" && text == "hello"
                    && attachments.is_empty() && mentions.is_empty()
        ));
    }

    #[test]
    fn given_chat_keys_should_interrupt_or_report_an_unsupported_key() {
        let interrupt = input_request("ag-chat", AgentMode::Chat, None, false, Some("C-c"));
        assert!(
            matches!(interrupt.unwrap(), Request::ConversationInterrupt { agent_id } if agent_id == "ag-chat")
        );

        let unsupported = input_request("ag-chat", AgentMode::Chat, None, false, Some("Enter"));
        assert!(
            unsupported
                .unwrap_err()
                .to_string()
                .contains("only --keys C-c")
        );
    }

    #[test]
    fn given_a_terminal_should_preserve_keystrokes_and_submit_flag() {
        let keys = input_request(
            "ag-pty",
            AgentMode::Terminal,
            None,
            false,
            Some("C-c Enter"),
        );
        assert!(
            matches!(keys.unwrap(), Request::Input { data, submit: false, .. } if data == [3, 13])
        );

        let text = input_request("ag-pty", AgentMode::Terminal, Some("hello"), true, None);
        assert!(
            matches!(text.unwrap(), Request::Input { data, submit: false, .. } if data == b"hello")
        );
    }
}

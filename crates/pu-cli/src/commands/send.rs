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
    if client::mesh_member().is_some() {
        daemon_ctrl::ensure_daemon(socket).await?;
        return remote(socket, agent_id, text, options).await;
    }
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
        let request = submit_request(agent_id, &request_id, text, steer, queue);
        let result = client::send_request(socket, &request).await;
        let reconciliation_error =
            |error: &str| reconciliation_error(agent_id, &request_id, json, error);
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
                return print_receipt(agent_id, &delivery, json);
            }
            response
                if steer && missing_receipt_route(&response, "conversation_submit_steered") =>
            {
                return output::check_response(
                    Response::Error {
                        code: "NOT_SUPPORTED".into(),
                        message: "This daemon does not support chat steering receipts.".into(),
                        detail: None,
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
            Response::Error {
                code,
                message,
                detail: _,
            } if code == "DELIVERY_STORE_ERROR" => {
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

/// A chat submission whose outcome is unknown (the connection or session
/// dropped after it was sent): say how to reconcile it, never retry it (a
/// retry with a new ID could deliver twice). The agent is printed as its
/// address on another computer, so the hint works as printed (ruling 12.3).
fn reconciliation_error(agent_id: &str, request_id: &str, json: bool, error: &str) -> CliError {
    let agent = crate::address::label(agent_id);
    if json {
        let mut unknown = serde_json::json!({
            "status": "unknown", "state": "uncertain",
            "agent_id": agent_id, "request_id": request_id,
            "error": error,
        });
        crate::address::add_machine(&mut unknown);
        println!("{unknown}");
    }
    CliError::Other(format!(
        "Delivery to {agent} unknown: {error}. Reconcile chat request {request_id} with `pu wait {agent} --request-id {request_id}`."
    ))
}

/// The chat submission `pu send <text>` makes: steered, queued, or a
/// follow-up (the default).
fn submit_request(
    agent_id: &str,
    request_id: &str,
    text: &str,
    steer: bool,
    queue: bool,
) -> Request {
    let sender_agent_id = sender_agent_id(
        std::env::var("PU_AGENT_ID").ok(),
        client::mesh_member().is_some(),
    );
    submission(agent_id, request_id, text, steer, queue, sender_agent_id)
}

/// The agent a submission names as its sender: this agent (`PU_AGENT_ID`),
/// but not to another computer, which drops it anyway and names the
/// sender as this computer from the session certificate (P3 rulings 11 and
/// 12.1).
fn sender_agent_id(own: Option<String>, remote: bool) -> Option<String> {
    own.filter(|id| !id.is_empty() && !remote)
}

fn submission(
    agent_id: &str,
    request_id: &str,
    text: &str,
    steer: bool,
    queue: bool,
    sender_agent_id: Option<String>,
) -> Request {
    if steer {
        Request::ConversationSubmitSteered {
            expected_session_id: None,
            agent_id: agent_id.to_owned(),
            request_id: request_id.to_owned(),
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
            request_id: request_id.to_owned(),
            text: text.to_owned(),
            sender_agent_id,
            attachments: vec![],
            mentions: vec![],
            ui: false,
        }
    }
}

fn print_receipt(agent_id: &str, delivery: &Delivery, json: bool) -> Result<(), CliError> {
    if json {
        let mut receipt = serde_json::to_value(delivery)?;
        receipt["status"] = serde_json::json!("ok");
        receipt["agent_id"] = serde_json::json!(agent_id);
        crate::address::add_machine(&mut receipt);
        println!("{receipt}");
    } else {
        println!(
            "{}",
            output::conversation::format_delivery(&crate::address::label(agent_id), delivery)
        );
    }
    Ok(())
}

/// What `pu send` prints when a write without a receipt succeeds.
fn print_sent(agent_id: &str, json: bool) {
    if json {
        let mut sent = serde_json::json!({"status": "ok", "agent_id": agent_id});
        crate::address::add_machine(&mut sent);
        println!("{sent}");
    } else {
        println!("Sent to {}", crate::address::label(agent_id));
    }
}

/// `pu send <machine>:<agent>` to a mesh computer (C29, ruling 7): one
/// read for the agent's mode, then exactly one write chosen from it. It
/// never probes with a write, so a grant for `input` alone reaches a
/// terminal agent, and a refusal ends the command with its code.
async fn remote(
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
    let mode = match client::send_request(
        socket,
        &Request::ResolveAgent {
            agent_id: agent_id.to_owned(),
            project_root: super::explicit_project(),
        },
    )
    .await?
    {
        Response::AgentResolved {
            mode: Some(mode), ..
        } => mode,
        Response::AgentResolved { mode: None, .. } => {
            return output::check_response(mode_unknown(socket, agent_id).await, json).map(|_| ());
        }
        other => return output::check_response(other, json).map(|_| ()),
    };
    let request = match (mode, text.as_deref(), keys.as_deref()) {
        (AgentMode::Chat, Some(text), None) => {
            let request_id = request_id.unwrap_or_else(pu_core::id::session_id);
            let request = submit_request(agent_id, &request_id, text, steer, queue);
            // As locally: a lost answer is reconciled, never resent.
            let unknown = |error: &str| reconciliation_error(agent_id, &request_id, json, error);
            return match client::send_request(socket, &request)
                .await
                .map_err(|error| unknown(&error.to_string()))?
            {
                Response::ConversationReceipt {
                    agent_id: ref target,
                    delivery,
                    ..
                } if target == agent_id && delivery.request_id == request_id => {
                    let mut delivery = *delivery;
                    if steer {
                        // As locally: report the settled steer outcome.
                        await_steer_outcome(socket, agent_id, &mut delivery).await;
                    }
                    print_receipt(agent_id, &delivery, json)
                }
                Response::Error {
                    code,
                    message,
                    detail: _,
                } if code == "DELIVERY_STORE_ERROR" => Err(unknown(&message)),
                // A refusal is definite: nothing was accepted.
                refusal @ Response::Error { .. } => {
                    output::check_response(refusal, json).map(|_| ())
                }
                // Anything but the matching receipt leaves the outcome unknown
                // (review item 2): reconcile, never exit 0 silently.
                other => Err(unknown(&format!(
                    "unexpected reply: {}",
                    reply_type(&other)
                ))),
            };
        }
        (mode, text, keys) => input_request(agent_id, mode, text, no_enter, keys)?,
    };
    output::check_response(client::send_request(socket, &request).await?, json)?;
    print_sent(agent_id, json);
    Ok(())
}

/// A reply's wire type, for a message.
fn reply_type(response: &Response) -> String {
    serde_json::to_value(response)
        .ok()
        .and_then(|v| v["type"].as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

/// Why a target named no mode for `agent_id` (ruling 12.9): `PEER_VERSION`
/// only when its protocol is known to be older than this CLI's, otherwise
/// `AGENT_MODE_UNKNOWN`. Either way nothing is written.
async fn mode_unknown(socket: &Path, agent_id: &str) -> Response {
    let older = match client::send_request(socket, &Request::Health).await {
        Ok(Response::HealthReport {
            protocol_version, ..
        }) => protocol_version < pu_core::protocol::PROTOCOL_VERSION,
        _ => false,
    };
    if older {
        Response::Error {
            code: "PEER_VERSION".into(),
            message: format!(
                "that computer's daemon is older and does not say whether {agent_id} is a chat or a terminal; update PurePoint there"
            ),
            detail: None,
        }
    } else {
        Response::Error {
            code: "AGENT_MODE_UNKNOWN".into(),
            message: format!(
                "that computer could not say whether {agent_id} is a chat or a terminal, so nothing was sent"
            ),
            detail: None,
        }
    }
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

    /// A daemon that answers each request with `answer` and records every
    /// request's type, to count the writes a remote send makes (C29).
    #[cfg(unix)]
    async fn scripted_daemon(
        answer: fn(&Request) -> Response,
    ) -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                if tokio::io::BufReader::new(read)
                    .read_line(&mut line)
                    .await
                    .is_err()
                {
                    continue;
                }
                let value: serde_json::Value = serde_json::from_str(&line).unwrap();
                record
                    .lock()
                    .unwrap()
                    .push(value["type"].as_str().unwrap().to_string());
                let request: Request = serde_json::from_value(value).unwrap();
                let mut reply = serde_json::to_vec(&answer(&request)).unwrap();
                reply.push(b'\n');
                let _ = write.write_all(&reply).await;
            }
        });
        (dir, socket, seen)
    }

    #[cfg(unix)]
    fn resolved(mode: Option<AgentMode>) -> Response {
        Response::AgentResolved {
            agent_id: "ag-x".into(),
            project_root: None,
            worktree_id: None,
            mode,
        }
    }

    #[cfg(unix)]
    fn options(keys: Option<&str>) -> SendOptions {
        SendOptions {
            no_enter: false,
            keys: keys.map(str::to_string),
            request_id: None,
            steer: false,
            queue: false,
            json: false,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_remote_terminal_agent_should_read_its_mode_then_write_input_once() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Terminal)),
            _ => Response::Ok,
        })
        .await;
        remote(&socket, "ag-x", Some("hi".into()), options(None))
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), ["resolve_agent", "input"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_refused_chat_write_should_stop_without_trying_another_form() {
        // Locally a refused chat submission falls back to terminal input; on
        // the mesh that would spend a second write, so it ends here.
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Chat)),
            _ => Response::Error {
                code: "not_granted".into(),
                message: "no grant".into(),
                detail: None,
            },
        })
        .await;
        let error = remote(&socket, "ag-x", Some("hi".into()), options(None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not_granted"), "{error}");
        assert_eq!(
            *seen.lock().unwrap(),
            ["resolve_agent", "conversation_submit"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_ctrl_c_to_a_remote_chat_should_interrupt_once() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Chat)),
            _ => Response::Ok,
        })
        .await;
        remote(&socket, "ag-x", None, options(Some("C-c")))
            .await
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["resolve_agent", "conversation_interrupt"]
        );
    }

    #[test]
    fn given_a_remote_send_should_name_no_sender_and_a_local_one_its_agent() {
        assert_eq!(
            sender_agent_id(Some("ag-me".into()), false).as_deref(),
            Some("ag-me")
        );
        assert_eq!(sender_agent_id(Some("ag-me".into()), true), None);
        assert_eq!(sender_agent_id(Some(String::new()), false), None);
        assert_eq!(sender_agent_id(None, false), None);
        let request = submission("ag-x", "r1", "hi", false, false, Some("ag-me".into()));
        assert!(matches!(
            request,
            Request::ConversationSubmit { sender_agent_id: Some(id), .. } if id == "ag-me"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_reply_that_is_not_the_receipt_should_reconcile_not_exit_zero() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Chat)),
            _ => Response::Ok,
        })
        .await;
        let mut options = options(None);
        options.request_id = Some("r-2".into());
        let error = remote(&socket, "ag-x", Some("deploy".into()), options)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("pu wait ag-x --request-id r-2"), "{error}");
        assert!(error.contains("unexpected reply: ok"), "{error}");
        assert_eq!(
            *seen.lock().unwrap(),
            ["resolve_agent", "conversation_submit"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_lost_remote_chat_answer_should_say_how_to_reconcile_not_resend() {
        // Ruling 12.3: the daemon accepts the submission, then the answer is
        // lost (the scripted daemon hangs up without one).
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Chat)),
            _ => Response::Error {
                code: "DELIVERY_STORE_ERROR".into(),
                message: "the receipt store did not answer".into(),
                detail: None,
            },
        })
        .await;
        let mut options = options(None);
        options.request_id = Some("r-1".into());
        let error = remote(&socket, "ag-x", Some("deploy".into()), options)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("pu wait ag-x --request-id r-1"), "{error}");
        assert_eq!(
            *seen.lock().unwrap(),
            ["resolve_agent", "conversation_submit"]
        );
    }

    #[cfg(unix)]
    fn health(protocol_version: u32) -> Response {
        serde_json::from_value(serde_json::json!({
            "type": "health_report", "pid": 1, "uptime_seconds": 1,
            "protocol_version": protocol_version, "projects": [], "agent_count": 0
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_current_target_that_cannot_say_the_mode_should_write_nothing() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::Health => health(pu_core::protocol::PROTOCOL_VERSION),
            _ => resolved(None),
        })
        .await;
        let error = remote(&socket, "ag-x", Some("hi".into()), options(None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("AGENT_MODE_UNKNOWN"), "{error}");
        assert_eq!(*seen.lock().unwrap(), ["resolve_agent", "health"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_older_target_that_cannot_say_the_mode_should_say_peer_version() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::Health => health(pu_core::protocol::PROTOCOL_VERSION - 1),
            _ => resolved(None),
        })
        .await;
        let error = remote(&socket, "ag-x", Some("hi".into()), options(None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("PEER_VERSION"), "{error}");
        assert_eq!(*seen.lock().unwrap(), ["resolve_agent", "health"]);
    }
}

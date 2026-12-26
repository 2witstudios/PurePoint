//! Send an agent a message, or keys to a terminal.

use std::time::Duration;

use pu_core::conversation::{Delivery, SteerOutcome};
use pu_core::protocol::{Request, Response};
use pu_core::types::AgentMode;

use super::agent::reply_type;
use crate::client::accepted;
use crate::{Daemon, Error, Route};

/// When a chat that is working gets the message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum How {
    /// As the agent takes follow-ups: now if it can, else after this turn.
    #[default]
    FollowUp,
    /// Into the turn that is running.
    Steer,
    /// After the running turn, and any message already waiting.
    Queue,
}

#[derive(Debug, Clone, Default)]
pub struct Message {
    pub text: Option<String>,
    /// Keys for a terminal, or `C-c` for either.
    pub keys: Option<String>,
    /// Type the text without submitting it (a terminal).
    pub no_enter: bool,
    pub how: How,
    /// The caller's own ID for the message, to follow it with.
    pub request_id: Option<String>,
    /// The agent sending it.
    pub sender: Option<String>,
}

/// What came of a message that was accepted.
#[derive(Debug)]
pub enum Sent {
    /// A chat took it: follow it with the receipt's request ID.
    Receipt(Delivery),
    /// A chat took it, on a daemon that keeps no receipts.
    Untracked { turn_id: String },
    /// Written to a terminal, or a chat was interrupted.
    Written,
}

/// Send `message` to `agent_id` once. `project` narrows the lookup.
pub async fn send(
    route: &Route,
    project: Option<&str>,
    agent_id: &str,
    message: Message,
) -> Result<Sent, Error> {
    let daemon = route.daemon().in_project(project.map(str::to_owned));
    if route.is_remote() {
        return remote(route, &daemon, project, agent_id, message).await;
    }
    if let (Some(text), None) = (message.text.as_deref(), message.keys.as_deref()) {
        let explicit_id = message.request_id.is_some();
        let request_id = message
            .request_id
            .clone()
            .unwrap_or_else(pu_core::id::session_id);
        let sender = sender_agent_id(message.sender.clone(), false);
        let request = submission(agent_id, &request_id, text, message.how, sender);
        match submit(route, &daemon, agent_id, &request_id, message.how, &request).await? {
            Ok(delivery) => return Ok(Sent::Receipt(delivery)),
            Err(response)
                if message.how == How::Steer
                    && missing_receipt_route(&response, "conversation_submit_steered") =>
            {
                return Err(Error::DaemonError {
                    code: "NOT_SUPPORTED".into(),
                    message: "This daemon does not support chat steering receipts.".into(),
                    detail: None,
                });
            }
            Err(response) if missing_receipt_route(&response, "conversation_submit") => {
                if explicit_id {
                    accepted(unsupported_receipts())?;
                }
                // Legacy Input can return Ok for either chat or PTY. Use the
                // legacy chat route first to identify an untracked chat send.
                let request = input_request(
                    agent_id,
                    AgentMode::Chat,
                    Some(text),
                    message.no_enter,
                    None,
                )?;
                match daemon.send(&request).await? {
                    Response::ConversationSent { turn_id, .. } => {
                        return Ok(Sent::Untracked { turn_id });
                    }
                    response if message.how != How::Queue && not_chat(&response) => {}
                    response => {
                        accepted(response)?;
                        return Err(Error::Other(
                            "unexpected legacy chat submission reply".into(),
                        ));
                    }
                }
            }
            Err(response)
                if message.how == How::FollowUp && !explicit_id && not_chat(&response) => {}
            Err(response) => {
                accepted(response)?;
            }
        }
    }

    // The daemon can route Input straight to a live PTY without consulting
    // the manifest. It also accepts submitted text on the legacy chat route.
    let input = |mode| {
        input_request(
            agent_id,
            mode,
            message.text.as_deref(),
            message.no_enter,
            message.keys.as_deref(),
        )
    };
    let mut answer = daemon.send(&input(AgentMode::Terminal)?).await?;
    if matches!(&answer, Response::Error { code, .. } if code == "NOT_A_TERMINAL") {
        answer = daemon.send(&input(AgentMode::Chat)?).await?;
    }
    accepted(answer)?;
    Ok(Sent::Written)
}

/// Submit a chat message. The inner error is a refusal: nothing was accepted.
/// Anything but the matching receipt or a refusal leaves the outcome unknown.
async fn submit(
    route: &Route,
    daemon: &Daemon,
    agent_id: &str,
    request_id: &str,
    how: How,
    request: &Request,
) -> Result<Result<Delivery, Response>, Error> {
    let unknown = |error: String| Error::DeliveryUnknown {
        agent: route.label(agent_id),
        request_id: request_id.to_owned(),
        error,
    };
    let answer = daemon.send(request).await;
    match answer.map_err(|error| unknown(error.to_string()))? {
        Response::ConversationReceipt {
            agent_id: target,
            delivery,
            ..
        } if target == agent_id && delivery.request_id == request_id => {
            let mut delivery = *delivery;
            if how == How::Steer {
                await_steer_outcome(daemon, agent_id, &mut delivery).await;
            }
            Ok(Ok(delivery))
        }
        // The last three come after the request has gone to another machine:
        // its answer was lost, or the session closed over it.
        Response::Error { code, message, .. }
            if matches!(
                code.as_str(),
                "DELIVERY_STORE_ERROR" | "ANSWER_LOST" | "REVOKED" | "CERT_EXPIRED"
            ) =>
        {
            Err(unknown(message))
        }
        refusal @ Response::Error { .. } => Ok(Err(refusal)),
        other => Err(unknown(format!("unexpected reply: {}", reply_type(&other)))),
    }
}

/// To another machine (C29, ruling 7): one read for the agent's mode, then
/// exactly one write chosen from it. It never probes with a write, so a grant
/// for `input` alone reaches a terminal agent, and a refusal ends the call
/// with its code.
async fn remote(
    route: &Route,
    daemon: &Daemon,
    project: Option<&str>,
    agent_id: &str,
    message: Message,
) -> Result<Sent, Error> {
    let resolve = Request::ResolveAgent {
        agent_id: agent_id.to_owned(),
        project_root: project.map(str::to_owned),
    };
    let mode = match daemon.ask(&resolve).await? {
        Response::AgentResolved {
            mode: Some(mode), ..
        } => mode,
        Response::AgentResolved { mode: None, .. } => {
            return Err(mode_unknown(daemon, agent_id).await);
        }
        other => return Err(super::agent::unexpected("an agent lookup", &other)),
    };
    if let (AgentMode::Chat, Some(text), None) =
        (mode, message.text.as_deref(), message.keys.as_deref())
    {
        let request_id = message.request_id.unwrap_or_else(pu_core::id::session_id);
        let sender = sender_agent_id(message.sender, true);
        let request = submission(agent_id, &request_id, text, message.how, sender);
        let sent = submit(route, daemon, agent_id, &request_id, message.how, &request).await?;
        return match sent {
            Ok(delivery) => Ok(Sent::Receipt(delivery)),
            Err(refusal) => accepted(refusal).map(|_| Sent::Written),
        };
    }
    if mode != AgentMode::Chat && message.how != How::FollowUp {
        // As the agent's own machine refuses it.
        return Err(Error::DaemonError {
            code: "NOT_A_CHAT".into(),
            message: format!("agent {agent_id} is a terminal, not a chat"),
            detail: None,
        });
    }
    let request = input_request(
        agent_id,
        mode,
        message.text.as_deref(),
        message.no_enter,
        message.keys.as_deref(),
    )?;
    daemon.ask(&request).await?;
    Ok(Sent::Written)
}

/// The agent a submission names as its sender, but not to another machine,
/// which drops it anyway and names the sender as this machine from the
/// session certificate (P3 rulings 11 and 12.1).
fn sender_agent_id(own: Option<String>, remote: bool) -> Option<String> {
    own.filter(|id| !id.is_empty() && !remote)
}

fn submission(
    agent_id: &str,
    request_id: &str,
    text: &str,
    how: How,
    sender_agent_id: Option<String>,
) -> Request {
    if how == How::Steer {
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
            follow_up: how != How::Queue,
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

/// Why a target named no mode for `agent_id` (ruling 12.9): `PEER_VERSION`
/// only when its protocol is known to be older than this one's, otherwise
/// `AGENT_MODE_UNKNOWN`. Either way nothing is written.
async fn mode_unknown(daemon: &Daemon, agent_id: &str) -> Error {
    let older = match daemon.send(&Request::Health).await {
        Ok(Response::HealthReport {
            protocol_version, ..
        }) => protocol_version < pu_core::protocol::PROTOCOL_VERSION,
        _ => false,
    };
    if older {
        Error::DaemonError {
            code: "PEER_VERSION".into(),
            message: format!(
                "that machine's daemon is older and does not say whether {agent_id} is a chat or a terminal; update PurePoint there"
            ),
            detail: None,
        }
    } else {
        Error::DaemonError {
            code: "AGENT_MODE_UNKNOWN".into(),
            message: format!(
                "that machine could not say whether {agent_id} is a chat or a terminal, so nothing was sent"
            ),
            detail: None,
        }
    }
}

async fn await_steer_outcome(daemon: &Daemon, agent_id: &str, delivery: &mut Delivery) {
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
            }) = daemon.send(&request).await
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
) -> Result<Request, Error> {
    let agent_id = agent_id.to_owned();
    match (mode, keys.map(str::trim), text) {
        (AgentMode::Chat, Some("C-c" | "ctrl-c"), _) => {
            Ok(Request::ConversationInterrupt { agent_id })
        }
        (AgentMode::Chat, Some(_), _) => Err(Error::Other(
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
        (_, None, None) => Err(Error::Other("provide text or --keys".into())),
    }
}

fn translate_keys(keys: &str) -> Result<Vec<u8>, Error> {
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
                return Err(Error::Other(format!("unknown key: {other}")));
            }
        }
    }
    Ok(result)
}

// Protocol 17 predates the receipt routes. Only a parser rejection for this
// exact route proves that the daemon could not have processed the request.
pub(super) fn missing_receipt_route(response: &Response, route: &str) -> bool {
    matches!(response, Response::Error { code, message, .. }
        if code == "PARSE_ERROR"
            && message.strip_prefix("unknown variant `").and_then(|text| text.split_once('`'))
                .is_some_and(|(variant, _)| variant == route))
}

pub(super) fn unsupported_receipts() -> Response {
    Response::Error {
        code: "TRACKED_DELIVERY_UNSUPPORTED".into(),
        message: "This daemon does not support tracked chat delivery. Use a matching, updated pu and pu-engine pair for receipts.".into(),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use pu_core::mesh::machine_address::Target;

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
                let relayed: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(relayed["type"], "mesh_peer_call");
                let value = relayed["request"].clone();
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
    fn message(text: Option<&str>, keys: Option<&str>, request_id: Option<&str>) -> Message {
        Message {
            text: text.map(str::to_string),
            keys: keys.map(str::to_string),
            request_id: request_id.map(str::to_string),
            ..Default::default()
        }
    }

    /// Send as to another machine, relayed by the daemon at `socket`.
    #[cfg(unix)]
    async fn remote(socket: &std::path::Path, message: Message) -> Result<Sent, Error> {
        let route = Route::new(
            socket,
            Target::Mesh {
                member_id: "m-mini".into(),
                name: "mini".into(),
            },
        );
        send(&route, None, "ag-x", message).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_remote_terminal_agent_should_read_its_mode_then_write_input_once() {
        let (_dir, socket, seen) = scripted_daemon(|request| match request {
            Request::ResolveAgent { .. } => resolved(Some(AgentMode::Terminal)),
            _ => Response::Ok,
        })
        .await;
        remote(&socket, message(Some("hi"), None, None))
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
        let error = remote(&socket, message(Some("hi"), None, None))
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
        remote(&socket, message(None, Some("C-c"), None))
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
        let request = submission("ag-x", "r1", "hi", How::FollowUp, Some("ag-me".into()));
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
        let error = remote(&socket, message(Some("deploy"), None, Some("r-2")))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("pu wait mini:ag-x --request-id r-2"),
            "{error}"
        );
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
        let error = remote(&socket, message(Some("deploy"), None, Some("r-1")))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("pu wait mini:ag-x --request-id r-1"),
            "{error}"
        );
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
        let error = remote(&socket, message(Some("hi"), None, None))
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
        let error = remote(&socket, message(Some("hi"), None, None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("PEER_VERSION"), "{error}");
        assert_eq!(*seen.lock().unwrap(), ["resolve_agent", "health"]);
    }
}

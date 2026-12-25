//! Commands for chat agents: follow, wait, stop and answer.

use std::path::Path;
use std::time::Duration;

use pu_core::conversation::{
    Conversation, Decision, Delivery, DeliveryState, Event, ItemStatus, OptionKind, RequestKind,
    RequestOption, RuntimeRequest, Snapshot, TurnStatus,
};
use pu_core::protocol::{Batches, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::error::CliError;
use crate::output::conversation::{
    format_delivery, format_item, format_request, print_snapshot, turn_line,
};
use crate::{client, daemon_ctrl, output};

/// Exit codes for `pu wait`, so a script can branch on how the turn ended.
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_INTERRUPTED: i32 = 2;
pub const EXIT_NEEDS_INPUT: i32 = 3;
pub const EXIT_UNCERTAIN: i32 = 4;
pub const EXIT_TIMEOUT: i32 = 124;

struct Stream {
    reader: BufReader<pu_transport::ReadHalf>,
    _writer: pu_transport::WriteHalf,
    mirror: Conversation,
    batches: Batches,
}

/// How long the daemon may take over each line of the first snapshot.
const FIRST_REPLY: Duration = Duration::from_secs(30);

impl Stream {
    async fn open(socket: &Path, agent_id: &str) -> Result<Self, CliError> {
        daemon_ctrl::ensure_daemon(socket).await?;
        let stream = client::connect(socket).await.map_err(CliError::Io)?;
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let request = client::request_line(&Request::ConversationSubscribe {
            limit: Default::default(),
            agent_id: agent_id.to_owned(),
        })?;
        writer.write_all(request.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        let reply = client::read_reply(&mut reader, &mut Batches::default(), FIRST_REPLY).await?;
        match reply.ok_or_else(|| CliError::Other("the daemon closed the stream".into()))? {
            Response::ConversationSubscribed { snapshot, .. } => Ok(Self {
                reader,
                _writer: writer,
                batches: Batches::default(),
                mirror: Conversation::mirror(*snapshot),
            }),
            Response::Error {
                code,
                message,
                detail,
            } => Err(CliError::DaemonError {
                code,
                message,
                detail,
            }),
            other => Err(CliError::Other(format!("unexpected reply: {other:?}"))),
        }
    }

    /// The next change, applied to the local copy. `None` when the daemon
    /// closes the stream.
    async fn next(&mut self) -> Result<Option<(Event, String)>, CliError> {
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line).await? == 0 {
                return Ok(None);
            }
            let Some(response) = self.batches.take(serde_json::from_str(line.trim())?) else {
                continue;
            };
            match response {
                Response::ConversationUpdate { event, .. } => {
                    self.mirror
                        .apply(&event, chrono::Utc::now().timestamp_millis());
                    return Ok(Some((*event, line)));
                }
                // The daemon starts over with a full snapshot if this client fell
                // behind. Returned as a change so the caller looks at the new state.
                whole @ Response::ConversationSubscribed { .. } => {
                    // One line, however many batches it came in.
                    let line = serde_json::to_string(&whole)? + "\n";
                    let Response::ConversationSubscribed { snapshot, .. } = whole else {
                        unreachable!("matched above");
                    };
                    let thread = snapshot.thread.clone();
                    self.mirror = Conversation::mirror(*snapshot);
                    return Ok(Some((Event::Thread { thread }, line)));
                }
                // The agent was killed.
                Response::Error { .. } => return Ok(None),
                _ => {}
            }
        }
    }

    fn snapshot(&self) -> &Snapshot {
        self.mirror.snapshot()
    }
}

/// `pu read --follow`: print what is there, then each item as it finishes.
pub async fn follow(
    socket: &Path,
    agent_id: &str,
    limit: usize,
    json: bool,
) -> Result<(), CliError> {
    let mut stream = Stream::open(socket, agent_id).await?;
    if json {
        println!("{}", serde_json::to_string(stream.snapshot())?);
    } else {
        let items = &stream.snapshot().items;
        for item in &items[items.len().saturating_sub(limit)..] {
            if item.status != ItemStatus::Running
                && let Some(text) = format_item(item)
            {
                println!("{text}");
            }
        }
        for request in &stream.snapshot().requests {
            println!("{}", format_request(agent_id, request));
        }
    }
    while let Some((event, raw)) = stream.next().await? {
        if json {
            print!("{raw}");
            continue;
        }
        match &event {
            Event::Item { item } if item.status != ItemStatus::Running => {
                if let Some(text) = format_item(item) {
                    println!("{text}");
                }
            }
            Event::Request { request }
                if request.status == pu_core::conversation::RequestStatus::Pending =>
            {
                println!("{}", format_request(agent_id, request));
            }
            Event::TurnEnded { .. } => println!("{}\n", turn_line(stream.snapshot())),
            _ => {}
        }
    }
    Ok(())
}

/// `pu wait`: block until the agent's turn ends or it needs a person.
/// Returns the process exit code.
pub async fn wait(
    socket: &Path,
    agent_id: &str,
    timeout: Option<u64>,
    json: bool,
) -> Result<i32, CliError> {
    let mut stream = Stream::open(socket, agent_id).await?;
    let settled = async {
        loop {
            let snapshot = stream.snapshot();
            if !snapshot.requests.is_empty() {
                return Ok::<_, CliError>(());
            }
            if !snapshot.is_running() {
                // A queued message starts its turn right after the last one
                // ends; give that a moment before calling the agent free.
                match tokio::time::timeout(Duration::from_millis(250), stream.next()).await {
                    Ok(Ok(Some(_))) => continue,
                    Ok(Ok(None)) | Err(_) => return Ok(()),
                    Ok(Err(e)) => return Err(e),
                }
            }
            if stream.next().await?.is_none() {
                return Ok(());
            }
        }
    };
    let timed_out = match timeout {
        Some(seconds) => tokio::time::timeout(Duration::from_secs(seconds), settled)
            .await
            .map(|r| r.map(|()| false))
            .unwrap_or(Ok(true))?,
        None => {
            settled.await?;
            false
        }
    };
    let snapshot = stream.snapshot();
    let status = snapshot.turn.as_ref().map(|t| t.status);
    let (state, code) = if timed_out {
        ("timeout", EXIT_TIMEOUT)
    } else if !snapshot.requests.is_empty() {
        ("needs_input", EXIT_NEEDS_INPUT)
    } else {
        match status {
            Some(TurnStatus::Failed) => ("failed", EXIT_FAILED),
            Some(TurnStatus::Interrupted) => ("interrupted", EXIT_INTERRUPTED),
            Some(TurnStatus::Completed) => ("completed", 0),
            Some(TurnStatus::Running) => ("running", EXIT_TIMEOUT),
            None => ("idle", 0),
        }
    };
    if json {
        crate::output::print_json(serde_json::json!({
            "agent_id": agent_id,
            "state": state,
            "turn": snapshot.turn,
            "requests": snapshot.requests,
        }));
    } else if timed_out {
        println!("Timed out; the agent is still working.");
    } else {
        for request in &snapshot.requests {
            println!("{}", format_request(agent_id, request));
        }
        if snapshot.requests.is_empty() {
            println!("{}", turn_line(snapshot));
        }
    }
    Ok(code)
}

/// Follow a specific submission. Use IPC lookups so the same command works
/// through relays and can reconnect without relying on a stream's lifetime.
pub async fn wait_delivery(
    socket: &Path,
    agent_id: &str,
    request_id: Option<String>,
    turn_id: Option<String>,
    timeout: Option<u64>,
    json: bool,
) -> Result<i32, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let request = Request::ConversationDelivery {
        agent_id: agent_id.to_owned(),
        request_id: request_id.clone(),
        turn_id: turn_id.clone(),
    };
    let mut last: Option<Delivery> = None;
    let settled = async {
        let mut disconnected = None;
        loop {
            match client::send_request(socket, &request).await {
                Ok(Response::ConversationReceipt {
                    delivery, requests, ..
                }) => {
                    disconnected = None;
                    let pending = delivery.pending();
                    last = Some(*delivery);
                    if !pending || !requests.is_empty() {
                        return Ok(requests);
                    }
                }
                Ok(response) => {
                    let response = if missing_receipt_route(&response, "conversation_delivery") {
                        unsupported_receipts()
                    } else {
                        response
                    };
                    output::check_response(response, json)?;
                    return Err(CliError::Other("unexpected chat delivery reply".into()));
                }
                Err(error) => {
                    if disconnected
                        .get_or_insert_with(tokio::time::Instant::now)
                        .elapsed()
                        >= Duration::from_secs(10)
                    {
                        return Err(error);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let (timed_out, requests) = match timeout {
        Some(seconds) => match tokio::time::timeout(Duration::from_secs(seconds), settled).await {
            Ok(result) => (false, result?),
            Err(_) => (true, Vec::new()),
        },
        None => (false, settled.await?),
    };
    let (state, code) = if timed_out {
        ("timeout", EXIT_TIMEOUT)
    } else if !requests.is_empty() {
        ("needs_input", EXIT_NEEDS_INPUT)
    } else {
        match last
            .as_ref()
            .map(|delivery| (delivery.state, delivery.native_inbox_accepted))
        {
            Some((DeliveryState::Accepted, true)) => ("handed_off", 0),
            Some((DeliveryState::Completed, _)) => ("completed", 0),
            Some((DeliveryState::Failed, _)) => ("failed", EXIT_FAILED),
            Some((DeliveryState::Interrupted, _)) => ("interrupted", EXIT_INTERRUPTED),
            Some((DeliveryState::Withdrawn, _)) => ("withdrawn", EXIT_INTERRUPTED),
            Some((DeliveryState::Uncertain, _)) => ("uncertain", EXIT_UNCERTAIN),
            _ => ("timeout", EXIT_TIMEOUT),
        }
    };
    if json {
        crate::output::print_json(serde_json::json!({
            "agent_id": agent_id, "state": state, "delivery": last, "requests": requests,
            "request_id": request_id, "turn_id": turn_id,
        }));
    } else {
        println!("{state}");
        if let Some(delivery) = last.as_ref() {
            println!("Last receipt: {}", format_delivery(agent_id, delivery));
        }
        for request in &requests {
            println!("{}", format_request(agent_id, request));
        }
    }
    Ok(code)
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

pub(crate) async fn request(
    socket: &Path,
    request: &Request,
    json: bool,
) -> Result<Response, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = client::send_request(socket, request).await?;
    output::check_response(response, json)
}

/// `pu chat`: the whole conversation and anything it is waiting on.
pub async fn show(socket: &Path, agent_id: &str, json: bool) -> Result<(), CliError> {
    let response = request(
        socket,
        &Request::ConversationGet {
            queue_preview: false,
            before_item_id: None,
            limit: Default::default(),
            agent_id: agent_id.to_owned(),
        },
        json,
    )
    .await?;
    match response {
        Response::Conversation { snapshot, .. } if json => {
            let mut value = serde_json::to_value(&snapshot)?;
            crate::address::add_machine(&mut value);
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Response::Conversation { snapshot, .. } => print_snapshot(&snapshot),
        other => output::print_response(&other, json)?,
    }
    Ok(())
}

/// `pu stop`: end the running turn, keeping the agent.
pub async fn stop(socket: &Path, agent_id: &str, json: bool) -> Result<(), CliError> {
    request(
        socket,
        &Request::ConversationInterrupt {
            agent_id: agent_id.to_owned(),
        },
        json,
    )
    .await?;
    if json {
        crate::output::print_json(serde_json::json!({"status": "ok", "agent_id": agent_id}));
    } else {
        println!("Stopping {}'s turn", crate::address::label(agent_id));
    }
    Ok(())
}

async fn pending(
    socket: &Path,
    agent_id: &str,
    request_id: Option<&str>,
    wants_question: bool,
) -> Result<RuntimeRequest, CliError> {
    let response = request(
        socket,
        &Request::ConversationGet {
            queue_preview: false,
            before_item_id: None,
            limit: Default::default(),
            agent_id: agent_id.to_owned(),
        },
        false,
    )
    .await?;
    let Response::Conversation { snapshot, .. } = response else {
        return Err(CliError::Other("unexpected reply".into()));
    };
    let mut matching: Vec<RuntimeRequest> = snapshot
        .requests
        .iter()
        .filter(|r| match request_id {
            Some(id) => r.id == id,
            None => (r.kind == RequestKind::Question) == wants_question,
        })
        .cloned()
        .collect();
    match matching.len() {
        0 => Err(CliError::Other(match request_id {
            Some(id) => format!("{agent_id} has no pending request {id}"),
            None if wants_question => format!("{agent_id} is not waiting on a question"),
            None => format!("{agent_id} is not waiting on an approval"),
        })),
        1 => Ok(matching.remove(0)),
        _ => Err(CliError::Other(format!(
            "{agent_id} has several pending requests; name one with --request: {}",
            matching
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

async fn respond(
    socket: &Path,
    agent_id: &str,
    request_id: &str,
    decision: Decision,
    json: bool,
) -> Result<(), CliError> {
    request(
        socket,
        &Request::ConversationRespond {
            agent_id: agent_id.to_owned(),
            request_id: request_id.to_owned(),
            decision,
        },
        json,
    )
    .await?;
    if json {
        crate::output::print_json(
            serde_json::json!({"status": "ok", "agent_id": agent_id, "request_id": request_id}),
        );
    } else {
        println!("Answered {request_id}");
    }
    Ok(())
}

/// `pu approve` and `pu deny`: choose one of an approval's options.
#[allow(clippy::too_many_arguments)]
/// The option kinds `pu approve` may pick, best first. `--session` never
/// falls back to a permanent approval: with no session option it fails.
pub fn approval_kinds(session: bool, always: bool) -> &'static [OptionKind] {
    if always {
        &[OptionKind::AllowAlways]
    } else if session {
        &[OptionKind::AllowSession]
    } else {
        &[OptionKind::AllowOnce]
    }
}

/// The option to send: the one named, else the first offered of `wanted`.
fn choose<'a>(
    request: &'a RuntimeRequest,
    option: Option<&str>,
    wanted: &[OptionKind],
) -> Option<&'a RequestOption> {
    match option {
        Some(id) => request.options.iter().find(|o| o.id == id),
        None => wanted
            .iter()
            .find_map(|kind| request.options.iter().find(|o| o.kind == *kind)),
    }
}

pub async fn decide(
    socket: &Path,
    agent_id: &str,
    request_id: Option<String>,
    option: Option<String>,
    wanted: &[OptionKind],
    reason: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let request = pending(socket, agent_id, request_id.as_deref(), false).await?;
    let Some(chosen) = choose(&request, option.as_deref(), wanted) else {
        return Err(CliError::Other(format!(
            "request {} does not offer that; its options are: {}",
            request.id,
            request
                .options
                .iter()
                .map(|o| format!("{} ({})", o.id, o.label))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    };
    let decision = Decision {
        option_id: Some(chosen.id.clone()),
        text: reason,
        ..Decision::default()
    };
    respond(socket, agent_id, &request.id, decision, json).await
}

/// `pu answer`: one answer per question, in order.
pub async fn answer(
    socket: &Path,
    agent_id: &str,
    request_id: Option<String>,
    answers: Vec<String>,
    json: bool,
) -> Result<(), CliError> {
    let request = pending(socket, agent_id, request_id.as_deref(), true).await?;
    if answers.len() != request.questions.len() {
        return Err(CliError::Other(format!(
            "request {} asks {} question(s); give one answer for each",
            request.id,
            request.questions.len()
        )));
    }
    let mut decision = Decision::default();
    for (question, answer) in request.questions.iter().zip(answers) {
        let chosen = if question.multi_select {
            answer.split(',').map(|s| s.trim().to_owned()).collect()
        } else {
            vec![answer]
        };
        decision.answers.insert(question.id.clone(), chosen);
    }
    respond(socket, agent_id, &request.id, decision, json).await
}

/// `pu doctor`: what a quick, passive look at each agent's program finds.
pub async fn doctor(socket: &Path, json: bool) -> Result<(), CliError> {
    use crate::commands::lockfiles;
    let project_root = crate::commands::project_root_string()?;
    let response = request(
        socket,
        &Request::AgentHealth {
            project_root: project_root.clone(),
        },
        json,
    )
    .await?;
    // The lockfile check reads this machine's folders, so it is skipped when
    // the daemon is on another machine.
    let found = match &response {
        Response::AgentHealthReport { .. } if !crate::address::is_remote() => {
            Some(lockfiles::check(Path::new(&project_root)))
        }
        _ => None,
    };
    let Some(found) = found else {
        return output::print_response(&response, json);
    };
    if json {
        let mut value = serde_json::to_value(&response)?;
        if let Some(object) = value.as_object_mut() {
            object.insert("lockfiles".into(), serde_json::to_value(&found)?);
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    output::print_response(&response, false)?;
    print!(
        "\n{}",
        lockfiles::render(&found, std::io::IsTerminal::is_terminal(&std::io::stdout()))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offering(kinds: &[OptionKind]) -> RuntimeRequest {
        RuntimeRequest {
            id: "req-1".into(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::Command,
            title: "Run a command".into(),
            detail: String::new(),
            reason: None,
            options: kinds
                .iter()
                .enumerate()
                .map(|(i, kind)| RequestOption {
                    id: format!("opt-{i}"),
                    label: format!("{kind:?}"),
                    kind: *kind,
                })
                .collect(),
            questions: vec![],
            status: pu_core::conversation::RequestStatus::Pending,
            server: None,
            url: None,
        }
    }

    #[test]
    fn given_a_request_with_a_reason_should_print_why_under_the_plain_title() {
        // given: Claude's safety check asking for a command
        let mut request = offering(&[OptionKind::AllowOnce, OptionKind::Deny]);
        request.detail = "rm -rf $(cat stale.txt)".into();
        request.reason = Some(
            "Claude's safety check asks even in Bypass Permissions: Dangerous rm operation".into(),
        );

        // when
        let shown = format_request("ag-1", &request);

        // then: the title says what, the next line why, then the command
        let lines: Vec<&str> = shown.lines().collect();
        assert_eq!(lines[0], "Waiting on you: Run a command  [req-1]");
        assert_eq!(
            lines[1],
            "  why: Claude's safety check asks even in Bypass Permissions: Dangerous rm operation"
        );
        assert!(lines[2].contains("rm -rf $(cat stale.txt)"), "{shown}");

        // and: no reason, no line
        request.reason = None;
        assert!(!format_request("ag-1", &request).contains("why:"));
    }

    #[test]
    fn given_approve_session_and_no_session_option_should_not_choose_allow_always() {
        // given
        let request = offering(&[
            OptionKind::AllowOnce,
            OptionKind::AllowAlways,
            OptionKind::Deny,
        ]);

        // when
        let chosen = choose(&request, None, approval_kinds(true, false));

        // then
        assert!(chosen.is_none(), "{chosen:?}");
    }

    #[test]
    fn given_approve_session_and_a_session_option_should_choose_it() {
        // given
        let request = offering(&[OptionKind::AllowAlways, OptionKind::AllowSession]);

        // when
        let chosen = choose(&request, None, approval_kinds(true, false));

        // then
        assert_eq!(chosen.map(|o| o.kind), Some(OptionKind::AllowSession));
    }
}

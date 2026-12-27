//! Commands for chat agents: follow, stop and answer.

use std::path::Path;

use pu_core::conversation::{
    Decision, Event, ItemStatus, OptionKind, RequestKind, RequestOption, RuntimeRequest,
    is_person_only,
};
use pu_core::protocol::{Request, Response};
use pu_tools::ops::{agent, chat::Stream};

use crate::error::CliError;
use crate::output::conversation::{format_item, format_request, print_snapshot, turn_line};
use crate::{client, daemon_ctrl, output};

/// `pu read --follow`: print what is there, then each item as it finishes.
pub async fn follow(
    socket: &Path,
    agent_id: &str,
    limit: usize,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let mut stream = Stream::open(&client::selected(socket), agent_id).await?;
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
    daemon_ctrl::ensure_daemon(socket).await?;
    agent::interrupt(&client::in_project(socket), agent_id)
        .await
        .map_err(|error| output::refused(error, json))?;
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
    // The person answers it where they see all of it. An agent that tries it
    // here is refused by the daemon, so the audit has it: this answer says
    // nothing, and is none to anybody.
    if let [only] = matching.as_slice()
        && is_person_only(&only.id)
    {
        let answer = Request::ConversationRespond {
            agent_id: agent_id.to_owned(),
            request_id: only.id.clone(),
            decision: Decision::default(),
        };
        let _ = client::send_request(socket, &answer).await;
        return Err(CliError::Other(format!(
            "only you can answer this, in PurePoint or on your phone: {}",
            only.title
        )));
    }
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
        let shown = format_request("ag-1", &request);
        assert!(!shown.contains("why:"));
        assert!(shown.contains("pu approve ag-1"), "{shown}");

        // and: no command answers what only the person can
        request.id = "person:plan:rq-1".into();
        let shown = format_request("ag-1", &request);
        assert!(!shown.contains("pu approve"), "{shown}");
        assert!(shown.contains("in the PurePoint app"), "{shown}");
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

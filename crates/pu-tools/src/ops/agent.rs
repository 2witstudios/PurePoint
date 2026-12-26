//! One agent: read what it said, stop its turn, end it.

use pu_core::protocol::{KillTarget, Request, Response};
use pu_core::read::ReadReport;

use crate::{Daemon, Error};

/// Which part of an agent's transcript to read.
#[derive(Debug, Clone, Default)]
pub struct Read {
    pub agent_id: String,
    /// Records at most, 1 to 200.
    pub limit: usize,
    /// Only what came after this cursor.
    pub since: Option<String>,
    /// An earlier session of the agent.
    pub session_id: Option<String>,
}

/// Which of `offered`, each an ID and its label, `asked` names. An exact ID
/// comes before a label or another case.
pub fn named<'a>(asked: &str, offered: &[(&'a str, &str)]) -> Option<&'a str> {
    let same = |(id, label): &&(&str, &str)| {
        id.eq_ignore_ascii_case(asked) || label.eq_ignore_ascii_case(asked)
    };
    let exact = offered.iter().find(|(id, _)| *id == asked);
    let found = exact.or_else(|| offered.iter().find(same));
    found.map(|(id, _)| *id)
}

/// `project` narrows the lookup; empty looks in every project.
pub async fn read(daemon: &Daemon, project: &str, read: Read) -> Result<ReadReport, Error> {
    let request = Request::Read {
        project_root: project.into(),
        agent_id: read.agent_id,
        limit: read.limit,
        since: read.since,
        session_id: read.session_id,
    };
    match daemon.ask(&request).await? {
        Response::ReadResult(report) => Ok(report),
        other => Err(unexpected("read", &other)),
    }
}

/// End a chat's running turn and keep the agent.
pub async fn interrupt(daemon: &Daemon, agent_id: &str) -> Result<(), Error> {
    let request = Request::ConversationInterrupt {
        agent_id: agent_id.into(),
    };
    daemon.ask(&request).await.map(|_| ())
}

/// End `target`. `caller` is the agent asking, when it runs on the same
/// machine: it can't end itself, and is left out when several end.
pub async fn end(
    daemon: &Daemon,
    project: &str,
    target: KillTarget,
    caller: Option<&str>,
) -> Result<Response, Error> {
    refuse_self(&target, caller)?;
    let exclude = match (&target, caller) {
        (KillTarget::Agent(_), _) | (_, None) => vec![],
        (_, Some(caller)) => vec![caller.to_owned()],
    };
    let request = Request::Kill {
        project_root: project.into(),
        target,
        exclude,
    };
    daemon.ask(&request).await
}

pub fn refuse_self(target: &KillTarget, caller: Option<&str>) -> Result<(), Error> {
    match target {
        KillTarget::Agent(id) if Some(id.as_str()) == caller => {
            Err(Error::Other("cannot kill self".into()))
        }
        _ => Ok(()),
    }
}

/// A reply of the wrong kind, named by its wire type.
pub(crate) fn unexpected(to: &str, response: &Response) -> Error {
    Error::Other(format!(
        "unexpected reply to {to}: {}",
        reply_type(response)
    ))
}

/// A reply's wire type, for a message.
pub(crate) fn reply_type(response: &Response) -> String {
    serde_json::to_value(response)
        .ok()
        .and_then(|v| v["type"].as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

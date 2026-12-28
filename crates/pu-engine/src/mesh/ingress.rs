//! Peer ingress (C26 Rev 2.5): each request channel of an inbound session
//! is served by the local IPC dispatch on behalf of the session's peer, and
//! audited.
//!
//! - The principal comes from the session's verified certificate, never
//!   from a request field.
//! - Authorization is per request, inside the dispatch
//!   (`Engine::authorize_request`): `REVOKED` first, admin requests refused,
//!   grants read from the policy in force.
//! - One audit line per request and per session open or close: never
//!   request text, payloads, paths or output (A3 bounds the file).

use std::sync::Arc;
use std::time::Instant;

use pu_core::audit::field;
use pu_core::protocol::Response;

use crate::engine::Engine;
use crate::ipc_server::{IpcServer, PeerExchange};
use crate::principal::{NOT_GRANTED, Principal, operation_name};

/// What a session's request channels are served with.
#[derive(Clone)]
pub struct Ingress {
    engine: Arc<Engine>,
    principal: Principal,
    session: u64,
}

impl Ingress {
    pub fn new(engine: Arc<Engine>, mut principal: Principal, session: u64) -> Self {
        if let Principal::Peer(peer) = &mut principal {
            peer.session = session;
        }
        Self {
            engine,
            principal,
            session,
        }
    }

    /// Serve one request channel in a task of its own.
    pub fn serve_channel(&self, channel: pu_transport::mux::MuxStream) {
        let ingress = self.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let exchange = IpcServer::serve_peer_channel(
                channel,
                ingress.engine.clone(),
                ingress.principal.clone(),
            )
            .await;
            ingress.audit(&exchange, started.elapsed().as_millis());
        });
    }

    fn audit(&self, exchange: &PeerExchange, ms: u128) {
        if exchange.request.is_none() && exchange.response.is_none() {
            // The channel closed before a request: nothing happened.
            return;
        }
        let op = exchange
            .request
            .as_ref()
            .map(operation_name)
            .unwrap_or_else(|| "-".into());
        let outcome = outcome(exchange.response.as_deref());
        if outcome == "ok"
            && exchange
                .request
                .as_ref()
                .is_some_and(crate::audit::is_followed)
        {
            return;
        }
        // Resolved as authorization resolves it (canonical root, an agent's
        // project for an empty root), before the request ran: code review #2.
        let project = exchange.project.clone().unwrap_or_else(|| "-".into());
        let on = match &exchange.request {
            Some(request @ pu_core::protocol::Request::OwnToolCall { .. }) => {
                crate::audit::named(request)
            }
            _ => None,
        };
        let line = request_line(&RequestAudit {
            peer: self.principal_id(),
            session: self.session,
            op: &op,
            project: &project,
            agent: exchange
                .agent_id
                .as_deref()
                .filter(|id| valid_agent_id(id))
                .unwrap_or("-"),
            policy: self.engine.mesh_policy().map(|policy| policy.rank()),
            outcome: &outcome,
            ms,
            // A shell outside any project names where it starts (Rev 2.8
            // ruling 2).
            cwd: match &exchange.request {
                Some(pu_core::protocol::Request::SpawnShell { cwd }) => Some(cwd.as_str()),
                _ => None,
            },
            device: exchange.device.as_deref(),
            on: on.as_deref(),
            trust: exchange.trust,
            used: &exchange.used,
        });
        self.engine.mesh_audit(line);
    }

    fn principal_id(&self) -> &str {
        match &self.principal {
            Principal::Peer(peer) => peer.member_id(),
            Principal::Local | Principal::Terminal(_) | Principal::Agent(_) => "local",
        }
    }
}

/// The audit line of one request `principal` made outside a peer channel:
/// a device's on a session channel (C45), or a frame refused inside an
/// open stream (MESH-ISSUE.56). Nothing for a local principal.
pub(crate) fn audit_request(
    engine: &Engine,
    principal: &Principal,
    request: Option<&pu_core::protocol::Request>,
    outcome: &str,
    ms: u128,
) {
    let Principal::Peer(peer) = principal else {
        return;
    };
    let op = request.map_or_else(|| "-".into(), operation_name);
    let project = match &peer.project {
        Some(crate::principal::ResolvedProject::Id(id)) => id.as_str(),
        _ => "-",
    };
    let agent = request
        .and_then(|request| serde_json::to_value(request).ok())
        .and_then(|value| value["agent_id"].as_str().map(str::to_string));
    let line = request_line(&RequestAudit {
        peer: peer.member_id(),
        session: peer.session,
        op: &op,
        project,
        agent: agent
            .as_deref()
            .filter(|id| valid_agent_id(id))
            .unwrap_or("-"),
        policy: engine.mesh_policy().map(|policy| policy.rank()),
        outcome,
        ms,
        cwd: None,
        device: None,
        on: None,
        trust: None,
        used: "",
    });
    engine.mesh_audit(line);
}

/// The audit outcome of a response: [`outcome`] for one already parsed.
pub(crate) fn outcome_of(response: &pu_core::protocol::Response) -> String {
    match response {
        pu_core::protocol::Response::Error { code, .. } if code == NOT_GRANTED => {
            NOT_GRANTED.into()
        }
        pu_core::protocol::Response::Error { code, .. }
            if code == crate::engine_state::codes::REVOKED =>
        {
            code.clone()
        }
        pu_core::protocol::Response::Error { code, .. } => format!("error:{code}"),
        _ => "ok".into(),
    }
}

/// The fields of one request's audit line.
pub(crate) struct RequestAudit<'a> {
    pub peer: &'a str,
    pub session: u64,
    pub op: &'a str,
    pub project: &'a str,
    pub agent: &'a str,
    /// The policy in force, by rank (delta review, low: a version alone
    /// repeats across admin sets).
    pub policy: Option<pu_core::mesh::policy::Rank>,
    pub outcome: &'a str,
    pub ms: u128,
    /// A `SpawnShell`'s working directory.
    pub cwd: Option<&'a str>,
    /// The device a relaying computer (`peer`) made the request for
    /// (MESH-AGG).
    pub device: Option<&'a str>,
    /// Which of the person's tools was called.
    pub on: Option<&'a str>,
    /// What the agent there may do with the apps here, for one that uses
    /// them.
    pub trust: Option<pu_core::roles::Trust>,
    /// Which rules that call went by there.
    pub used: &'a str,
}

/// `peer=<member> session=<id> op=<op> project=<p-…|-> agent=<ag-…|->
/// policy=<e{admin_epoch}v{version}|-> outcome=<…> ms=<n>`. The log adds the time.
/// Every field is escaped ([`pu_core::audit::field`]), so nothing a peer sends can end a
/// line or forge another field.
pub(crate) fn request_line(audit: &RequestAudit<'_>) -> String {
    let mut line = format!(
        "peer={} session={} op={} project={} agent={} policy={} outcome={} ms={}",
        field(audit.peer),
        audit.session,
        field(audit.op),
        field(audit.project),
        field(audit.agent),
        audit
            .policy
            .map_or_else(|| "-".to_string(), |v| v.to_string()),
        field(audit.outcome),
        audit.ms
    );
    if let Some(cwd) = audit.cwd {
        line.push_str(" cwd=");
        line.push_str(&field(cwd));
    }
    if let Some(device) = audit.device {
        line.push_str(" device=");
        line.push_str(&field(device));
    }
    if let Some(on) = audit.on {
        line.push_str(" on=");
        line.push_str(&field(&on.chars().take(100).collect::<String>()));
    }
    if let Some(trust) = audit.trust {
        line.push_str(" trust=");
        line.push_str(trust.name());
    }
    if !audit.used.is_empty() {
        line.push_str(" used=");
        line.push_str(&field(audit.used));
    }
    line
}

/// An agent ID as the audit records it: `ag-` and lowercase letters or
/// digits; anything else is written as `-`.
pub(crate) fn valid_agent_id(id: &str) -> bool {
    id.strip_prefix("ag-").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 64
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// The audit outcome of a first response line: `ok`, `not_granted`,
/// `REVOKED` or `error:<code>`.
pub(crate) fn outcome(first_line: Option<&[u8]>) -> String {
    let Some(line) = first_line else {
        return "error:no_response".into();
    };
    match serde_json::from_slice::<Response>(line) {
        Ok(Response::Error { code, .. }) if code == NOT_GRANTED => NOT_GRANTED.into(),
        Ok(Response::Error { code, .. }) if code == crate::engine_state::codes::REVOKED => code,
        Ok(Response::Error { code, .. }) => format!("error:{code}"),
        // A line cut at the audit's 4 KiB is a large answer, not an error.
        _ => "ok".into(),
    }
}

/// A session open or close line: the peer, its address and the outcome.
pub(crate) fn audit_session(
    engine: &Engine,
    event: &str,
    member_id: &str,
    session: u64,
    address: &str,
    alpn: &str,
    outcome: &str,
) {
    engine.mesh_audit(format!(
        "session={session} event={} peer={} address={} alpn={} outcome={}",
        field(event),
        field(member_id),
        field(address),
        field(alpn),
        field(outcome)
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_responses_should_name_the_outcome() {
        assert_eq!(outcome(Some(br#"{"type":"health_report","pid":1}"#)), "ok");
        assert_eq!(
            outcome(Some(
                br#"{"type":"error","code":"not_granted","message":"no"}"#
            )),
            "not_granted"
        );
        assert_eq!(
            outcome(Some(br#"{"type":"error","code":"REVOKED","message":"no"}"#)),
            "REVOKED"
        );
        assert_eq!(
            outcome(Some(
                br#"{"type":"error","code":"FRAME_TOO_LARGE","message":"no"}"#
            )),
            "error:FRAME_TOO_LARGE"
        );
        assert_eq!(outcome(None), "error:no_response");
    }

    #[test]
    fn given_control_characters_and_separators_should_keep_each_field_one_token() {
        let audit = RequestAudit {
            cwd: None,
            device: None,
            on: None,
            trust: None,
            used: "",
            peer: "m-b\nforged=1",
            session: 7,
            op: "status op=x",
            project: "p\r\n",
            agent: "",
            policy: None,
            outcome: "ok\\\u{2028}",
            ms: 4,
        };
        let line = request_line(&audit);
        assert_eq!(
            line,
            "peer=m-b\\x0aforged\\x3d1 session=7 op=status\\x20op\\x3dx project=p\\x0d\\x0a agent=- policy=- outcome=ok\\x5c\\u{2028} ms=4"
        );
        assert_eq!(line.split(' ').count(), 8);
        assert!(!line.contains('\n'));
    }

    #[test]
    fn given_agent_ids_should_accept_only_ag_and_lowercase_alphanumerics() {
        assert!(valid_agent_id("ag-uy1mztcx"));
        for bad in ["", "ag-", "ag-X1", "ag-a b", "ag-a\n", "xx-abc", "ag-a=b"] {
            assert!(!valid_agent_id(bad), "{bad:?}");
        }
        assert!(!valid_agent_id(&format!("ag-{}", "a".repeat(65))));
    }
}

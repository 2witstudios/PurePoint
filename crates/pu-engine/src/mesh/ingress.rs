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

use pu_core::protocol::Response;

use crate::engine::Engine;
use crate::ipc_server::{IpcServer, PeerExchange};
use crate::mesh::Roster;
use crate::mesh::sessions::InFlight;
use crate::principal::{NOT_GRANTED, Principal, operation_name};

/// What a session's request channels are served with.
#[derive(Clone)]
pub struct Ingress {
    engine: Arc<Engine>,
    principal: Principal,
    session: u64,
    roster: Roster,
}

impl Ingress {
    pub fn new(engine: Arc<Engine>, principal: Principal, session: u64, roster: Roster) -> Self {
        Self {
            engine,
            principal,
            session,
            roster,
        }
    }

    /// Serve one request channel; returns the mux's end of it. The request
    /// counts against the member's in-flight limit until it ends.
    pub fn open_channel(&self, in_flight: InFlight) -> tokio::io::DuplexStream {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let ingress = self.clone();
        tokio::spawn(async move {
            let _in_flight = in_flight;
            let started = Instant::now();
            let exchange = IpcServer::serve_peer_channel(
                ours,
                ingress.engine.clone(),
                ingress.principal.clone(),
            )
            .await;
            ingress.audit(&exchange, started.elapsed().as_millis());
        });
        theirs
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
        let project = exchange
            .request
            .as_ref()
            .and_then(|request| self.engine.project_of(request))
            .unwrap_or_else(|| "-".into());
        let line = request_line(&RequestAudit {
            peer: self.principal_id(),
            session: self.session,
            op: &op,
            project: &project,
            agent: exchange.agent_id.as_deref().unwrap_or("-"),
            policy: self.engine.mesh_policy_version(),
            outcome: &outcome(exchange.response.as_deref()),
            ms,
            roster: self.roster,
        });
        self.engine.mesh_audit(line);
    }

    fn principal_id(&self) -> &str {
        match &self.principal {
            Principal::Peer(peer) => peer.member_id(),
            Principal::Local => "local",
        }
    }
}

/// The fields of one request's audit line.
pub(crate) struct RequestAudit<'a> {
    pub peer: &'a str,
    pub session: u64,
    pub op: &'a str,
    pub project: &'a str,
    pub agent: &'a str,
    pub policy: Option<u64>,
    pub outcome: &'a str,
    pub ms: u128,
    pub roster: Roster,
}

/// `peer=<member> session=<id> op=<op> project=<p-…|-> agent=<ag-…|->
/// policy=<version|-> outcome=<…> ms=<n>`, plus `roster=absent` for a peer
/// the roster in force does not list (A5). The log adds the time.
pub(crate) fn request_line(audit: &RequestAudit<'_>) -> String {
    let mut line = format!(
        "peer={} session={} op={} project={} agent={} policy={} outcome={} ms={}",
        audit.peer,
        audit.session,
        audit.op,
        audit.project,
        audit.agent,
        audit
            .policy
            .map_or_else(|| "-".to_string(), |v| v.to_string()),
        audit.outcome,
        audit.ms
    );
    if audit.roster == Roster::Absent {
        line.push_str(" roster=absent");
    }
    line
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
    outcome: &str,
) {
    engine.mesh_audit(format!(
        "session={session} event={event} peer={member_id} address={address} alpn=pu-peer/1 outcome={}",
        outcome.replace(char::is_whitespace, "_")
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
    fn given_a_peer_absent_from_the_roster_should_mark_the_line() {
        let audit = RequestAudit {
            peer: "m-b",
            session: 7,
            op: "status",
            project: "-",
            agent: "-",
            policy: Some(3),
            outcome: "ok",
            ms: 4,
            roster: Roster::Absent,
        };
        assert_eq!(
            request_line(&audit),
            "peer=m-b session=7 op=status project=- agent=- policy=3 outcome=ok ms=4 roster=absent"
        );
        let listed = RequestAudit {
            roster: Roster::Present,
            ..audit
        };
        assert!(!request_line(&listed).contains("roster"));
    }
}

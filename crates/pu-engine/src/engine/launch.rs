//! Launch requests from callers that name their own operation (MESH-BRIDGE,
//! R2 bridge contract 6): `Spawn` and `Resume` with an `op_id`.
//!
//! The receipt is keyed by the principal and its op ID and holds the answer
//! the first attempt got, so a caller that lost its connection repeats the
//! same request and gets that answer: one receipt is one agent and one run,
//! never a second launch. A repeat whose first attempt is still running is
//! `OP_IN_PROGRESS`; one a daemon restart cut short is `OP_UNKNOWN`, and is
//! never run again. A repeat is authorized like a new request before its
//! receipt is read, so a receipt never outlives a revocation.
//!
//! A launch from another computer must also name a project registered here
//! (R2 bridge contract 4): never an arbitrary folder.

use pu_core::protocol::{OP_IN_PROGRESS, OP_UNKNOWN, PROJECT_NOT_REGISTERED, Request, Response};
use pu_core::types::LaunchedBy;
use sha2::{Digest as _, Sha256};

use super::Engine;
use crate::engine_state::{OpBegin, OpState};
use crate::parts::Parts;
use crate::principal::Principal;

/// Take the caller's op ID out of a launch request, with the receipt kind
/// it is kept under; `None` for any other request or one without an ID.
pub(super) fn take_op_id(request: &mut Request) -> Option<(&'static str, String)> {
    match request {
        Request::Spawn { op_id, .. } => op_id.take().map(|id| ("launch:spawn", id)),
        Request::Resume { op_id, .. } => op_id.take().map(|id| ("launch:resume", id)),
        Request::NestedWorktree { request, .. } => match request.as_mut() {
            Request::Spawn { op_id, .. } => op_id.take().map(|id| ("launch:spawn", id)),
            _ => None,
        },
        _ => None,
    }
}

/// The digest a repeat must match: the whole request, its op ID left out.
/// Pinned to an exact `base_commit`, a spawn's `base` only labels the
/// worktree, so a repeat that names the commit (`--base <sha>`) is the same
/// launch whatever branch it names. An agent's holds for it alone, with what
/// it may do.
fn digest(principal: &Principal, request: &Request) -> String {
    let mut request = request.clone();
    if let Request::Spawn {
        base,
        base_commit: Some(_),
        ..
    } = &mut request
    {
        *base = None;
    }
    let mut bytes = serde_json::to_vec(&request).unwrap_or_default();
    if let Some(agent) = principal.agent() {
        let access = serde_json::to_vec(&*agent.access).unwrap_or_default();
        bytes.extend_from_slice(agent.agent_id.as_bytes());
        bytes.extend_from_slice(&access);
    }
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn op_error(code: &str, message: String) -> Response {
    Response::Error {
        code: code.into(),
        message,
        detail: None,
    }
}

impl Engine {
    /// Run `request` once for `principal`'s `op_id`, or answer a repeat from
    /// its receipt. Without durable state (tests), it just runs. Called by
    /// [`Engine::answer_in_parts`] after its checks
    /// (authorization, peer claims, a registered project), so it hands the
    /// request straight to [`Engine::dispatch`] rather than through them
    /// again (MESH-ISSUE.76).
    pub(super) async fn launch_once(
        &self,
        principal: &Principal,
        kind: &str,
        op_id: String,
        request: Request,
        parts: &Parts,
    ) -> Response {
        let Some(state) = self.engine_state() else {
            return self.dispatch(principal, request, parts).await;
        };
        let key = principal.key();
        match state
            .begin_launch_request(&key, &op_id, kind, &digest(principal, &request))
            .await
        {
            Ok(OpBegin::Fresh { .. }) => {}
            Ok(OpBegin::Replay(op)) => {
                return match (op.state, op.result) {
                    (OpState::Completed | OpState::Failed, Some(result)) => {
                        serde_json::from_value(result).unwrap_or_else(|error| {
                            op_error("STATE_ERROR", format!("receipt of {op_id}: {error}"))
                        })
                    }
                    (OpState::Accepted, _) => op_error(
                        OP_IN_PROGRESS,
                        format!("operation {op_id} is still running; ask again for its answer"),
                    ),
                    _ => op_error(
                        OP_UNKNOWN,
                        format!(
                            "operation {op_id} was cut short by a daemon restart and is not run \
                             again: check the agents with `pu status`"
                        ),
                    ),
                };
            }
            Err(error) => {
                return op_error(error.code().unwrap_or("STATE_ERROR"), error.to_string());
            }
        }
        let response = self.dispatch(principal, request, parts).await;
        let settled = if matches!(response, Response::Error { .. }) {
            OpState::Failed
        } else {
            OpState::Completed
        };
        let result = serde_json::to_value(&response).ok();
        if let Err(error) = state.finish_operation(&key, &op_id, settled, result).await {
            tracing::warn!(%op_id, %error, "could not record a launch's answer");
        }
        response
    }

    /// R2 source preparation: a worktree created for another computer
    /// starts at an exact commit it chose (`base_commit`), never at whatever
    /// this computer's branch happens to hold, nor at a branch tip fetched
    /// by name. A nested worktree is exempt: it starts at its parent's
    /// commit, on this computer. So is a paired device (a phone): it has no
    /// checkout, so this computer's branch is the base it means.
    pub(super) fn refuse_unpinned(
        launched_by: &LaunchedBy,
        creates_worktree: bool,
        base_commit: Option<&str>,
    ) -> Option<Response> {
        if !launched_by.is_computer() || !creates_worktree || base_commit.is_some() {
            return None;
        }
        Some(op_error(
            "INVALID_ARGUMENT",
            "base_commit is missing: a worktree created for another machine starts at the exact \
             commit it names (a full commit ID); fetch_base or this machine's branch can't stand \
             in for it"
                .into(),
        ))
    }

    /// Another computer acts only in projects registered here (R2 bridge
    /// contract 4): every peer request that names a project root must name
    /// a registered one, whatever it is, so no launch path (spawn, resume,
    /// swarm, worktrees) can be steered into a folder the owner never
    /// registered. Registering a project is the exception: that is the
    /// `projects` grant's job.
    pub(super) fn refuse_unregistered_root(
        &self,
        principal: &Principal,
        request: &Request,
    ) -> Option<Response> {
        // Nor does a confined agent choose what is set up to run there.
        let confined = principal.access().is_confined();
        if !principal.is_peer() && !confined {
            return None;
        }
        if matches!(
            request,
            Request::Init { .. } | Request::AddProject { .. } | Request::ReopenProject { .. }
        ) {
            return None;
        }
        let root = request.project_root().filter(|root| !root.is_empty())?;
        // Home's launcher answers for itself (`machine_home` grant).
        if self.is_machine_home(root) {
            return None;
        }
        let registered = self.registered_projects();
        (!registered.iter().any(|known| known == root)).then(|| {
            op_error(
                PROJECT_NOT_REGISTERED,
                format!("{root} is not a project registered on this machine"),
            )
        })
    }
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;

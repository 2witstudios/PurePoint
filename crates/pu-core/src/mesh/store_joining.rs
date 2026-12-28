//! This machine's own join, while it waits (V8): `~/.pu/mesh/joining.json`,
//! 0600. Written before the code is used and kept until the machine is in
//! the mesh, so a daemon that restarts goes on waiting: otherwise an
//! approval could list a machine that never got its certificate.

use serde::{Deserialize, Serialize};

use super::super::join::{SignedJoinRequest, fingerprint};
use super::super::join_code::JoinCode;
use super::super::root::MeshError;
use super::{MeshStore, PENDING_TTL};
use crate::protocol::{JoiningState, MeshJoining};

pub(super) const JOINING: &str = "joining.json";

/// A join by this machine: where it was asked, and what came of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joining {
    /// The mesh root's SHA-256 (hex), pinned by the code.
    pub root_sha256: String,
    /// The machine that made the code (`m-…`).
    pub via: String,
    pub endpoints: Vec<String>,
    pub hub: Vec<String>,
    /// The code's token, until the join is held: a redial then needs only
    /// `hint`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// What the join is named by in the ClientHello (ruling 32).
    pub hint: String,
    pub request: SignedJoinRequest,
    /// When the join stops waiting (Unix seconds).
    pub expires_at: i64,
    /// Set once it ended without a membership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<JoinEnded>,
    /// The agent that started it for the person (HAND-5.12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_agent: Option<ByAgent>,
}

/// An agent that does something for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByAgent {
    pub agent: String,
    /// What it is called now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
}

/// Why a join ended without a membership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinEnded {
    pub state: JoiningState,
    pub reason: String,
    pub message: String,
}

impl Joining {
    /// The join `code` starts with `request`; `None` for a code whose token
    /// has no hint (one [`JoinCode::parse`] never returns).
    pub fn new(code: &JoinCode, request: SignedJoinRequest, now: i64) -> Option<Self> {
        Some(Self {
            root_sha256: super::super::root::hex(&code.root_sha256),
            via: code.computer.clone(),
            endpoints: code.endpoints.clone(),
            hub: code.hub.clone(),
            token: Some(code.token.clone()),
            hint: super::super::invite::redial_hint(&code.token)?,
            request,
            expires_at: now + PENDING_TTL,
            ended: None,
            by_agent: None,
        })
    }

    pub fn is_waiting(&self) -> bool {
        self.ended.is_none()
    }

    /// As `MeshStatus` and `SubscribeMesh` show it.
    pub fn report(&self) -> MeshJoining {
        let member_id = self.request.request.member_id.clone();
        MeshJoining {
            fingerprint: fingerprint(&member_id),
            member_id,
            via: self.via.clone(),
            state: self
                .ended
                .as_ref()
                .map_or(JoiningState::Waiting, |ended| ended.state),
            reason: self.ended.as_ref().map(|ended| ended.reason.clone()),
            message: self.ended.as_ref().map(|ended| ended.message.clone()),
            expires_at: self.expires_at,
        }
    }
}

impl MeshStore {
    /// This machine's own join, waiting or ended.
    pub fn joining(&self) -> Result<Option<Joining>, MeshError> {
        // An unreadable record is dropped: a new code starts again.
        Ok(self
            .read(JOINING)?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    /// The membership `read` finds and, without one, this machine's own join.
    /// The join is read first: it is forgotten only once the membership is
    /// stored, so one that finishes meanwhile shows as waiting. Read last,
    /// neither would show, as for a cancelled join.
    pub fn membership_or_joining<T>(
        &self,
        read: impl FnOnce() -> Result<Option<T>, MeshError>,
    ) -> Result<(Option<T>, Option<Joining>), MeshError> {
        let joining = self.joining()?;
        let membership = read()?;
        let joining = joining.filter(|_| membership.is_none());
        Ok((membership, joining))
    }

    /// Record a new join, replacing any earlier one. Refused in a mesh.
    pub fn joining_start(&self, joining: &Joining) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        self.refuse_if_member()?;
        self.joining_write(joining)
    }

    /// Change the join named by `hint`, if it is still the one waiting:
    /// `false` when it was cancelled, replaced or ended meanwhile.
    pub fn joining_update(
        &self,
        hint: &str,
        change: impl FnOnce(&mut Joining),
    ) -> Result<bool, MeshError> {
        let _lock = self.lock()?;
        let Some(mut joining) = self
            .joining()?
            .filter(|joining| joining.hint == hint && joining.is_waiting())
        else {
            return Ok(false);
        };
        change(&mut joining);
        self.joining_write(&joining)?;
        Ok(true)
    }

    /// Forget this machine's join (cancelled, or it never got through).
    pub fn joining_clear(&self) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        self.remove(JOINING)
    }

    fn joining_write(&self, joining: &Joining) -> Result<(), MeshError> {
        let bytes =
            serde_json::to_vec_pretty(joining).map_err(|e| MeshError::Request(e.to_string()))?;
        self.write(JOINING, &bytes)
    }
}

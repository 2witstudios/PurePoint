//! Pending device joins (C46): `~/.pu/mesh/pending/<d-…>.json`, 0600 in a
//! private directory, at most [`PENDING_MAX`], each for [`PENDING_TTL`].
//!
//! A computer that received a device's join request over `pu-enroll/1`
//! holds it here until an admin approves or refuses it. The entry keeps
//! the request exactly as the device sent it, so a redial after the long
//! poll matches it byte for byte (Rev 2.8.5 ruling 22), and the outcome
//! waits here until the device redials or the entry expires.

use std::io;

use serde::{Deserialize, Serialize};

use super::super::join::{JoinBundle, SignedJoinRequest};
use super::super::root::{MemberKind, MeshError};
use super::{MeshStore, io_error};
use crate::private_fs::{create_private_dir, write_private_file};

/// At most this many joins pending per computer (C48).
pub const PENDING_MAX: usize = 16;
/// A pending join expires after a day (C46).
pub const PENDING_TTL: i64 = 24 * 60 * 60;

const PENDING_DIR: &str = "pending";

/// One device's join, held on the computer it enrolled at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingJoin {
    /// The signed request as the device sent it (its JSON text).
    pub request_json: String,
    pub member_id: String,
    pub kind: MemberKind,
    pub name: String,
    /// Unix seconds.
    pub at: i64,
    pub expires_at: i64,
    /// The computer holding it (this one).
    pub via: String,
    /// Set once an admin decided; the entry then waits for the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<PendingOutcome>,
    /// What the device's tokenless redial names this join by in its
    /// ClientHello (`pu_core::mesh::invite::redial_hint` of the token it
    /// spent; Rev 2.8.6 ruling 32). Absent from an entry held before
    /// ruling 32: that one is reached only while an invite is live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redial_hint: Option<String>,
}

/// What an admin decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PendingOutcome {
    Approved { bundle: Box<JoinBundle> },
    Refused,
}

impl PendingJoin {
    /// A new entry for `request` (already checked), sent as `request_json`.
    pub fn new(request_json: String, request: &SignedJoinRequest, via: &str, now: i64) -> Self {
        Self {
            request_json,
            member_id: request.request.member_id.clone(),
            kind: request.request.kind,
            name: request.request.name.clone(),
            at: now,
            expires_at: now + PENDING_TTL,
            via: via.to_string(),
            outcome: None,
            redial_hint: None,
        }
    }

    /// The signed request it holds.
    pub fn request(&self) -> Result<SignedJoinRequest, MeshError> {
        serde_json::from_str(&self.request_json).map_err(|e| MeshError::Request(e.to_string()))
    }

    /// Still waiting for an admin.
    pub fn is_open(&self) -> bool {
        self.outcome.is_none()
    }
}

/// Why a join can't be held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingRefusal {
    /// [`PENDING_MAX`] joins are pending already.
    Full,
    /// This member has a pending join with another request.
    Different,
}

/// A member ID's shape: `d-` or `m-` and base32, at most 64 characters.
pub fn is_member_id(member_id: &str) -> bool {
    member_id.len() <= 64
        && member_id.len() > 2
        && (member_id.starts_with("d-") || member_id.starts_with("m-"))
        && member_id[2..]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// A member ID as a file name, nothing else, so it can't name a path
/// outside the directory.
fn file_name(member_id: &str) -> Option<String> {
    is_member_id(member_id).then(|| format!("{PENDING_DIR}/{member_id}.json"))
}

impl MeshStore {
    fn pending_entries(&self) -> Result<Vec<PendingJoin>, MeshError> {
        let dir = self.path(PENDING_DIR);
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(error)),
        };
        let mut entries = Vec::new();
        for item in read {
            let item = item.map_err(io_error)?;
            let name = item.file_name().to_string_lossy().into_owned();
            let Some(member) = name.strip_suffix(".json") else {
                continue;
            };
            if file_name(member).is_none() {
                continue;
            }
            if let Some(entry) = self.pending_read(member)? {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.at.cmp(&b.at).then(a.member_id.cmp(&b.member_id)));
        Ok(entries)
    }

    fn pending_read(&self, member_id: &str) -> Result<Option<PendingJoin>, MeshError> {
        let Some(name) = file_name(member_id) else {
            return Ok(None);
        };
        let Some(bytes) = self.read(&name)? else {
            return Ok(None);
        };
        // An unreadable entry is dropped, not fatal: it is only a request.
        Ok(serde_json::from_slice(&bytes).ok())
    }

    fn pending_write(&self, entry: &PendingJoin) -> Result<(), MeshError> {
        let name = file_name(&entry.member_id)
            .ok_or_else(|| MeshError::Request("not a member ID".into()))?;
        create_private_dir(&self.dir).map_err(io_error)?;
        create_private_dir(&self.path(PENDING_DIR)).map_err(io_error)?;
        let bytes =
            serde_json::to_vec_pretty(entry).map_err(|e| MeshError::Request(e.to_string()))?;
        write_private_file(&self.path(&name), &bytes).map_err(io_error)
    }

    fn pending_delete(&self, member_id: &str) -> Result<(), MeshError> {
        let Some(name) = file_name(member_id) else {
            return Ok(());
        };
        match std::fs::remove_file(self.path(&name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
            _ => Ok(()),
        }
    }

    /// Remove expired entries.
    fn pending_sweep_locked(&self, now: i64) -> Result<(), MeshError> {
        for entry in self.pending_entries()? {
            if entry.expires_at <= now {
                self.pending_delete(&entry.member_id)?;
            }
        }
        Ok(())
    }

    /// Remove expired entries (at start and hourly).
    pub fn pending_sweep(&self, now: i64) -> Result<(), MeshError> {
        // Nothing held: no lock, which would make a mesh directory.
        if !self.path(PENDING_DIR).is_dir() {
            return Ok(());
        }
        let _lock = self.lock()?;
        self.pending_sweep_locked(now)
    }

    /// Hold `entry`, answering the join as held. The same request again
    /// keeps the join held (its expiry, any outcome), taking only a new
    /// redial hint: a re-enrolment with a new invite is redialled by that
    /// invite's (#585 review). Another request for a member already
    /// pending, or a 17th open join, is refused.
    pub fn pending_add(
        &self,
        entry: &PendingJoin,
        now: i64,
    ) -> Result<Result<PendingJoin, PendingRefusal>, MeshError> {
        let _lock = self.lock()?;
        self.pending_sweep_locked(now)?;
        if let Some(mut held) = self.pending_read(&entry.member_id)? {
            if held.request_json != entry.request_json {
                // A machine keeps its key for good, so one that starts again
                // with a new code signs a new request: it takes the old
                // one's place (V8). A device starting again has a new key.
                if entry.kind == MemberKind::Computer {
                    self.pending_write(entry)?;
                    return Ok(Ok(entry.clone()));
                }
                return Ok(Err(PendingRefusal::Different));
            }
            if entry.redial_hint.is_some() && entry.redial_hint != held.redial_hint {
                held.redial_hint = entry.redial_hint.clone();
                self.pending_write(&held)?;
            }
            return Ok(Ok(held));
        }
        let open = self
            .pending_entries()?
            .iter()
            .filter(|e| e.is_open())
            .count();
        if open >= PENDING_MAX {
            return Ok(Err(PendingRefusal::Full));
        }
        self.pending_write(entry)?;
        self.audit(
            now,
            &format!(
                "join_pending member={} name={:?}",
                entry.member_id, entry.name
            ),
        );
        Ok(Ok(entry.clone()))
    }

    /// `member_id`'s entry, unless it expired.
    pub fn pending_get(&self, member_id: &str, now: i64) -> Result<Option<PendingJoin>, MeshError> {
        Ok(self
            .pending_read(member_id)?
            .filter(|entry| entry.expires_at > now))
    }

    /// The joins still waiting for an admin, oldest first.
    pub fn pending_open(&self, now: i64) -> Result<Vec<PendingJoin>, MeshError> {
        Ok(self
            .pending_entries()?
            .into_iter()
            .filter(|entry| entry.is_open() && entry.expires_at > now)
            .collect())
    }

    /// Every unexpired entry, open or decided (decided ones wait for the
    /// device's `join_received`, Rev 2.8.6 ruling 30).
    pub fn pending_held(&self, now: i64) -> Result<Vec<PendingJoin>, MeshError> {
        Ok(self
            .pending_entries()?
            .into_iter()
            .filter(|entry| entry.expires_at > now)
            .collect())
    }

    /// Record an admin's decision on an open entry. `false` when there is
    /// none (expired, never held, or decided already: the first wins).
    pub fn pending_decide(
        &self,
        member_id: &str,
        outcome: PendingOutcome,
        now: i64,
    ) -> Result<bool, MeshError> {
        let _lock = self.lock()?;
        let Some(mut entry) = self
            .pending_read(member_id)?
            .filter(|e| e.is_open() && e.expires_at > now)
        else {
            return Ok(false);
        };
        let what = match &outcome {
            PendingOutcome::Approved { .. } => "approved",
            PendingOutcome::Refused => "refused",
        };
        entry.outcome = Some(outcome);
        self.pending_write(&entry)?;
        self.audit(now, &format!("join_{what} member={member_id}"));
        Ok(true)
    }

    /// Forget `member_id`'s entry (the device confirmed its outcome).
    pub fn pending_remove(&self, member_id: &str) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        self.pending_delete(member_id)
    }

    /// Forget every pending join (`pu mesh leave`); the caller holds the lock.
    pub(super) fn pending_clear_locked(&self) -> Result<(), MeshError> {
        match std::fs::remove_dir_all(self.path(PENDING_DIR)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
            _ => Ok(()),
        }
    }
}

//! This computer's mesh state, `~/.pu/mesh/` (0700): the pinned root
//! (`root.pem`), its member certificate (`member.pem`), the applied policy
//! (`policy.json`, which also names the mesh), local restrictions
//! (`local.json`) and, on an admin, the root key (`root.key`: 0600 PKCS#8,
//! DPAPI-protected on Windows). Every write is atomic. Audit lines go to
//! `audit.log` and never carry a key or a recovery key.
//!
//! Every read-modify-write holds [`MeshStore::lock`] (`mesh.lock`, a file
//! lock, also held while the daemon reads the policy or root for the CLI),
//! so two edits never sign the same version and neither drops the other's
//! change. A new membership is written to
//! `staging/` and moved into place with `root.pem`, the membership marker,
//! last: a crash part-way leaves no membership, and the command can run again.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::join::{JoinBundle, SignedJoinRequest};
use super::policy::{Envelope, Grant, LocalRestrictions, Policy, Revoked, RosterEntry};
use super::root::{
    MemberCert, MemberKind, MeshError, MeshRoot, fingerprint, from_pem, mesh_id_of_root, pem,
    verify_member,
};
use crate::identity::read_private;
use crate::private_fs::{
    create_private_dir, open_private_file, replace_file, sync_dir, write_private_file,
};

/// `audit.log` rotates once it reaches this size (10 MiB, A3).
pub const AUDIT_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// How many rotated audit files are kept (`audit.log.1` to `.3`, A3).
pub const AUDIT_KEEP: usize = 3;

pub fn mesh_dir(pu_dir: &Path) -> PathBuf {
    pu_dir.join("mesh")
}

/// What `pu status --json` shows of the mesh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshSummary {
    pub mesh_id: String,
    pub name: String,
    pub member_id: String,
    pub admin: bool,
    pub policy_version: u64,
    /// Unix seconds.
    pub cert_expires_at: i64,
    pub root_fingerprint: String,
}

/// What applying a policy changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub version: u64,
    /// Revocations this computer had not applied before.
    pub newly_revoked: Vec<Revoked>,
}

/// The mesh state of the computer whose `.pu` directory is `pu_dir`.
#[derive(Debug, Clone)]
pub struct MeshStore {
    dir: PathBuf,
}

fn io_error(error: io::Error) -> MeshError {
    MeshError::Key(format!("mesh state: {error}"))
}

/// The membership files; `root.pem`, the marker, is moved into place last.
const MEMBERSHIP: [&str; 4] = ["root.key", "member.pem", "policy.json", "root.pem"];

/// The mesh state lock, held until dropped.
#[derive(Debug)]
pub struct MeshLock(File);

impl Drop for MeshLock {
    fn drop(&mut self) {
        // Explicitly: a forked child that inherited the descriptor would
        // otherwise keep the lock after this process let go.
        let _ = fs4::FileExt::unlock(&self.0);
    }
}

impl MeshStore {
    pub fn new(pu_dir: &Path) -> Self {
        Self {
            dir: mesh_dir(pu_dir),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read(&self, name: &str) -> Result<Option<Vec<u8>>, MeshError> {
        read_private(&self.path(name)).map_err(io_error)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), MeshError> {
        create_private_dir(&self.dir).map_err(io_error)?;
        write_private_file(&self.path(name), bytes).map_err(io_error)
    }

    /// Wait for and take the mesh state lock. Every mutating operation takes
    /// it, and so does the daemon when it hands the policy or root to the CLI.
    pub fn lock(&self) -> Result<MeshLock, MeshError> {
        create_private_dir(&self.dir).map_err(io_error)?;
        let file = open_private_file(&self.path("mesh.lock")).map_err(io_error)?;
        fs4::FileExt::lock(&file).map_err(io_error)?;
        Ok(MeshLock(file))
    }

    /// Write a new membership: every file to `staging/`, then each moved
    /// into place, `root.pem` last; a membership file not in `files` is
    /// removed before the marker lands.
    fn commit(&self, files: &[(&str, Vec<u8>)]) -> Result<(), MeshError> {
        let staging = self.path("staging");
        match std::fs::remove_dir_all(&staging) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(io_error(error)),
            _ => {}
        }
        create_private_dir(&staging).map_err(io_error)?;
        for (name, bytes) in files {
            write_private_file(&staging.join(name), bytes).map_err(io_error)?;
        }
        for name in MEMBERSHIP {
            if files.iter().any(|(staged, _)| *staged == name) {
                replace_file(&staging.join(name), &self.path(name)).map_err(io_error)?;
            } else {
                self.remove(name)?;
            }
        }
        sync_dir(&self.dir).map_err(io_error)?;
        let _ = std::fs::remove_dir_all(&staging);
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), MeshError> {
        match std::fs::remove_file(self.path(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
            _ => Ok(()),
        }
    }

    /// One audit line (never a key, an invitation or a recovery key).
    ///
    /// `audit.log` is 0600 and rotates at [`AUDIT_ROTATE_BYTES`], keeping
    /// [`AUDIT_KEEP`] older files (`audit.log.1` newest). A failed write is
    /// logged and dropped: the audit never fails or blocks a request (C26
    /// Rev 2.5 A3).
    pub fn audit(&self, now: i64, line: &str) {
        if let Err(error) = self.append_audit(now, line) {
            tracing::warn!(%error, "could not write the mesh audit log");
        }
    }

    fn append_audit(&self, now: i64, line: &str) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        // One writer at a time in this process, so a rotation never races
        // an append.
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        create_private_dir(&self.dir)?;
        let path = self.path("audit.log");
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= AUDIT_ROTATE_BYTES) {
            for n in (1..AUDIT_KEEP).rev() {
                let from = self.path(&format!("audit.log.{n}"));
                if from.exists() {
                    std::fs::rename(&from, self.path(&format!("audit.log.{}", n + 1)))?;
                }
            }
            std::fs::rename(&path, self.path("audit.log.1"))?;
        }
        let mut file = open_private_file(&path)?;
        file.seek(SeekFrom::End(0))?;
        writeln!(file, "{now} {line}")
    }

    /// The pinned root certificate (DER), if this computer is in a mesh.
    pub fn pinned_root(&self) -> Result<Option<Vec<u8>>, MeshError> {
        self.read("root.pem")?
            .map(|text| from_pem("CERTIFICATE", &String::from_utf8_lossy(&text)))
            .transpose()
    }

    pub fn member_cert(&self) -> Result<Option<Vec<u8>>, MeshError> {
        self.read("member.pem")?
            .map(|text| from_pem("CERTIFICATE", &String::from_utf8_lossy(&text)))
            .transpose()
    }

    pub fn envelope(&self) -> Result<Option<Envelope>, MeshError> {
        self.read("policy.json")?
            .map(|bytes| {
                serde_json::from_slice(&bytes).map_err(|e| MeshError::Policy(e.to_string()))
            })
            .transpose()
    }

    /// The applied policy, re-verified against the pin.
    pub fn policy(&self) -> Result<Option<Policy>, MeshError> {
        let (Some(root), Some(envelope)) = (self.pinned_root()?, self.envelope()?) else {
            return Ok(None);
        };
        let mesh_id = mesh_id_of_root(&root)?;
        envelope.verify(&spki_of(&root)?, &mesh_id).map(Some)
    }

    pub fn local(&self) -> Result<LocalRestrictions, MeshError> {
        match self.read("local.json")? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| MeshError::Policy(format!("local.json: {e}"))),
            None => Ok(LocalRestrictions::default()),
        }
    }

    /// The root, if this computer is an admin.
    pub fn root(&self) -> Result<Option<MeshRoot>, MeshError> {
        let Some(cert) = self.pinned_root()? else {
            return Ok(None);
        };
        let Some(sealed) = self.read("root.key")? else {
            return Ok(None);
        };
        MeshRoot::load(&unseal(&sealed)?, &cert).map(Some)
    }

    fn require_root(&self) -> Result<MeshRoot, MeshError> {
        self.root()?
            .ok_or_else(|| MeshError::Key("this computer is not a mesh admin (no root key)".into()))
    }

    pub fn summary(&self, member_spki: &[u8]) -> Result<Option<MeshSummary>, MeshError> {
        let (Some(root), Some(cert)) = (self.pinned_root()?, self.member_cert()?) else {
            return Ok(None);
        };
        let mesh_id = mesh_id_of_root(&root)?;
        let policy = self.policy()?;
        let member_id = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        let expires_at = x509_parser::parse_x509_certificate(&cert)
            .map(|(_, c)| c.validity().not_after.timestamp())
            .map_err(|e| MeshError::Certificate(e.to_string()))?;
        Ok(Some(MeshSummary {
            name: policy.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
            admin: self.read("root.key")?.is_some(),
            policy_version: policy.map(|p| p.version).unwrap_or_default(),
            cert_expires_at: expires_at,
            root_fingerprint: fingerprint(&root),
            mesh_id,
            member_id,
        }))
    }

    fn refuse_if_member(&self) -> Result<(), MeshError> {
        if let Some(root) = self.pinned_root()? {
            return Err(MeshError::Key(format!(
                "this computer is already in mesh {}: run `pu mesh leave` first",
                mesh_id_of_root(&root)?
            )));
        }
        Ok(())
    }

    /// `pu mesh create`: a new root, this computer's certificate as its first
    /// admin, and the initial policy, named `mesh_name` or else after this
    /// computer. Returns the summary and the paper recovery key, which is
    /// never stored: it is derived before anything is written, and a create
    /// run again on the mesh it made (still at its first policy, with this
    /// computer its only member) returns the same mesh and key.
    pub fn create(
        &self,
        member_spki: &[u8],
        member_name: &str,
        mesh_name: Option<&str>,
        now: i64,
    ) -> Result<(MeshSummary, String), MeshError> {
        let _lock = self.lock()?;
        let mesh_name = mesh_name.unwrap_or(member_name);
        if let Some(resumed) = self.resume_create(member_spki, mesh_name)? {
            return Ok(resumed);
        }
        self.refuse_if_member()?;
        let root = MeshRoot::generate()?;
        let recovery = root.recovery_key()?;
        let cert = root.issue(MemberKind::Computer, member_spki)?;
        let member = verify_member(root.cert_der(), &cert, root.mesh_id(), now)?;
        let policy = Policy::initial(
            root.mesh_id(),
            mesh_name,
            RosterEntry {
                id: member.member_id.clone(),
                kind: MemberKind::Computer,
                name: member_name.to_string(),
                cert_serial: member.serial.clone(),
                admin: true,
            },
            now,
        );
        let envelope = policy.sign(&root)?;
        self.commit(&[
            ("root.key", seal(root.pkcs8())?),
            ("member.pem", pem("CERTIFICATE", &cert).into_bytes()),
            ("policy.json", envelope_bytes(&envelope)?),
            ("root.pem", root.cert_pem().into_bytes()),
        ])?;
        self.audit(
            now,
            &format!("create mesh={} admin={}", root.mesh_id(), member.member_id),
        );
        let summary = self
            .summary(member_spki)?
            .ok_or_else(|| MeshError::Key("the new mesh was not stored".into()))?;
        Ok((summary, recovery))
    }

    /// The mesh a create already made here, if it is untouched since.
    fn resume_create(
        &self,
        member_spki: &[u8],
        mesh_name: &str,
    ) -> Result<Option<(MeshSummary, String)>, MeshError> {
        let (Some(root), Some(policy)) = (self.root()?, self.policy()?) else {
            return Ok(None);
        };
        let me = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        let untouched = policy.version == 1
            && policy.name == mesh_name
            && policy.members.len() == 1
            && policy.members[0].id == me;
        if !untouched {
            return Ok(None);
        }
        let summary = self
            .summary(member_spki)?
            .ok_or_else(|| MeshError::Key("the mesh is not stored".into()))?;
        Ok(Some((summary, root.recovery_key()?)))
    }

    fn write_envelope(&self, envelope: &Envelope) -> Result<(), MeshError> {
        self.write("policy.json", &envelope_bytes(envelope)?)
    }

    /// `pu mesh sign` on an admin: check the request, issue the certificate,
    /// add the member to the roster and sign the next policy.
    pub fn sign_join(
        &self,
        request: &SignedJoinRequest,
        now: i64,
    ) -> Result<(JoinBundle, RosterEntry), MeshError> {
        let _lock = self.lock()?;
        let root = self.require_root()?;
        let (request, spki) = request.verify(now)?;
        let mut policy = self.current_policy()?.next(now);
        // Names pick a member for `pu mesh revoke <name>`, so one name is
        // one member.
        if let Some(holder) = policy
            .members
            .iter()
            .find(|m| m.name == request.name && m.id != request.member_id)
        {
            return Err(MeshError::Request(format!(
                "the name {:?} is taken by {}: join with another name",
                request.name, holder.id
            )));
        }
        if policy
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(request.member_id.as_str()))
        {
            return Err(MeshError::Request(format!(
                "{} is revoked; it must join with a new key",
                request.member_id
            )));
        }
        let cert = root.issue(request.kind, &spki)?;
        let member = verify_member(root.cert_der(), &cert, root.mesh_id(), now)?;
        let admin = policy
            .member(&member.member_id)
            .is_some_and(|entry| entry.admin);
        let entry = RosterEntry {
            id: member.member_id.clone(),
            kind: request.kind,
            name: request.name.clone(),
            cert_serial: member.serial.clone(),
            admin,
        };
        policy.members.retain(|existing| existing.id != entry.id);
        policy.members.push(entry.clone());
        let envelope = self.publish(&root, &policy)?;
        self.audit(
            now,
            &format!(
                "sign member={} kind={} name={:?}",
                entry.id,
                entry.kind.as_str(),
                entry.name
            ),
        );
        Ok((
            JoinBundle {
                member_cert_pem: pem("CERTIFICATE", &cert),
                root_cert_pem: root.cert_pem(),
                policy_envelope: envelope,
            },
            entry,
        ))
    }

    fn current_policy(&self) -> Result<Policy, MeshError> {
        self.policy()?
            .ok_or_else(|| MeshError::Policy("this computer has no mesh policy".into()))
    }

    /// Sign `policy` and apply it here.
    fn publish(&self, root: &MeshRoot, policy: &Policy) -> Result<Envelope, MeshError> {
        let envelope = policy.sign(root)?;
        self.write_envelope(&envelope)?;
        Ok(envelope)
    }

    /// `pu mesh join --bundle`: pin the bundle's root and store this
    /// computer's certificate and the policy, all checked first.
    pub fn join(
        &self,
        bundle: &JoinBundle,
        member_spki: &[u8],
        now: i64,
    ) -> Result<MeshSummary, MeshError> {
        let _lock = self.lock()?;
        self.refuse_if_member()?;
        let root = from_pem("CERTIFICATE", &bundle.root_cert_pem)?;
        let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem)?;
        let mesh_id = mesh_id_of_root(&root)?;
        let member = verify_member(&root, &cert, &mesh_id, now)?;
        if member.spki != member_spki {
            return Err(MeshError::Certificate(
                "the certificate is for another key".into(),
            ));
        }
        bundle.policy_envelope.verify(&spki_of(&root)?, &mesh_id)?;
        self.commit(&[
            ("member.pem", pem("CERTIFICATE", &cert).into_bytes()),
            ("policy.json", envelope_bytes(&bundle.policy_envelope)?),
            ("root.pem", pem("CERTIFICATE", &root).into_bytes()),
        ])?;
        self.audit(
            now,
            &format!("join mesh={mesh_id} member={}", member.member_id),
        );
        self.summary(member_spki)?
            .ok_or_else(|| MeshError::Key("the membership was not stored".into()))
    }

    /// `pu mesh leave`: forget the certificate, pin, policy and local
    /// restrictions; the machine key stays. A computer holding the root must
    /// say so with `forget_root`, since the mesh may have no other admin.
    pub fn leave(&self, forget_root: bool, now: i64) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        if self.read("root.key")?.is_some() && !forget_root {
            return Err(MeshError::Key(
                "this computer holds the mesh root: keep the recovery key or add another admin, then leave with --forget-root".into(),
            ));
        }
        for name in [
            "root.key",
            "member.pem",
            "policy.json",
            "local.json",
            "root.pem",
        ] {
            self.remove(name)?;
        }
        self.audit(now, "leave");
        Ok(())
    }

    /// Apply a policy from an admin: verified against the pin, newer than
    /// the cached one (a rollback is refused) and keeping every revocation
    /// it had.
    pub fn apply(&self, envelope: &Envelope) -> Result<Applied, MeshError> {
        let _lock = self.lock()?;
        let root = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this computer is not in a mesh".into()))?;
        let mesh_id = mesh_id_of_root(&root)?;
        let cached = self.policy()?;
        let policy = envelope.verify_newer(&spki_of(&root)?, &mesh_id, cached.as_ref())?;
        self.write_envelope(envelope)?;
        let before = cached.map(|p| p.revoked).unwrap_or_default();
        Ok(Applied {
            version: policy.version,
            newly_revoked: policy
                .revoked
                .into_iter()
                .filter(|entry| !before.contains(entry))
                .collect(),
        })
    }

    /// `pu mesh grant` on an admin.
    pub fn grant(&self, grant: Grant, now: i64) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let root = self.require_root()?;
        let mut policy = self.current_policy()?.next(now);
        self.audit(
            now,
            &format!(
                "grant from={} to={} ops={:?}",
                grant.from, grant.to, grant.ops
            ),
        );
        policy.grants.push(grant);
        self.publish(&root, &policy)
    }

    /// `pu mesh revoke` on an admin: the next policy, with the member's
    /// certificate revoked, applied here. Returns the envelope to distribute
    /// and the revocation. `member` is an ID or a name only one member has.
    /// An admin cannot be revoked: it holds the root key, so it could sign
    /// itself back in (MESH-ISSUE.23: root rotation, an admin-key hierarchy).
    pub fn revoke(
        &self,
        member: &str,
        reason: &str,
        now: i64,
    ) -> Result<(Envelope, Revoked), MeshError> {
        let _lock = self.lock()?;
        let root = self.require_root()?;
        let mut policy = self.current_policy()?.next(now);
        let entry = match policy.member(member) {
            Some(entry) => entry.clone(),
            None => {
                let named: Vec<&RosterEntry> =
                    policy.members.iter().filter(|m| m.name == member).collect();
                match named.as_slice() {
                    [] => return Err(MeshError::Policy(format!("no member {member}"))),
                    [entry] => (*entry).clone(),
                    several => {
                        let ids: Vec<&str> = several.iter().map(|m| m.id.as_str()).collect();
                        return Err(MeshError::Policy(format!(
                            "{} members are named {member:?}: revoke one by ID ({})",
                            ids.len(),
                            ids.join(", ")
                        )));
                    }
                }
            }
        };
        if entry.admin {
            return Err(MeshError::Policy(format!(
                "{} is an admin, and an admin holds the root key: rotate the mesh root \
                 (re-create the mesh)",
                entry.id
            )));
        }
        let revoked = Revoked {
            id: Some(entry.id.clone()),
            cert_serial: Some(entry.cert_serial.clone()),
            at: now,
            reason: reason.to_string(),
        };
        policy.members.retain(|m| m.id != entry.id);
        policy
            .grants
            .retain(|g| g.from != entry.id && g.to != entry.id);
        if policy.hub.as_deref() == Some(entry.id.as_str()) {
            policy.hub = None;
        }
        policy.revoked.push(revoked.clone());
        let envelope = self.publish(&root, &policy)?;
        self.audit(
            now,
            &format!("revoke member={} reason={reason:?}", entry.id),
        );
        Ok((envelope, revoked))
    }

    /// Mark `member_id` an admin in the next policy (after it imported the
    /// root).
    pub fn mark_admin(&self, member_id: &str, now: i64) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        self.mark_admin_locked(member_id, now)
    }

    fn mark_admin_locked(&self, member_id: &str, now: i64) -> Result<Envelope, MeshError> {
        let root = self.require_root()?;
        let mut policy = self.current_policy()?.next(now);
        let entry = policy
            .members
            .iter_mut()
            .find(|m| m.id == member_id)
            .ok_or_else(|| MeshError::Policy(format!("no member {member_id}")))?;
        entry.admin = true;
        self.audit(now, &format!("admin member={member_id}"));
        self.publish(&root, &policy)
    }

    /// `pu mesh admin import`: take the root key (PKCS#8), which must be the
    /// pinned root's.
    pub fn import_root(&self, pkcs8: &[u8], now: i64) -> Result<(), MeshError> {
        let _lock = self.lock()?;
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("join the mesh before importing its root".into()))?;
        let root = MeshRoot::load(pkcs8, &pinned)
            .map_err(|_| MeshError::Key("this key is not the mesh's root".into()))?;
        self.write("root.key", &seal(root.pkcs8())?)?;
        self.audit(now, "admin import");
        Ok(())
    }

    /// `pu mesh recover`: the root from its paper key, checked against the
    /// pin; this computer becomes an admin.
    pub fn recover(
        &self,
        recovery_key: &str,
        member_spki: &[u8],
        now: i64,
    ) -> Result<Envelope, MeshError> {
        let _lock = self.lock()?;
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("join the mesh before recovering its root".into()))?;
        let root = MeshRoot::recover(recovery_key, &pinned)?;
        self.write("root.key", &seal(root.pkcs8())?)?;
        self.audit(now, "recover");
        let member_id = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        self.mark_admin_locked(&member_id, now)
    }

    /// This computer's own certificate, checked against the pin.
    pub fn own_member(&self, now: i64) -> Result<Option<MemberCert>, MeshError> {
        let (Some(root), Some(cert)) = (self.pinned_root()?, self.member_cert()?) else {
            return Ok(None);
        };
        verify_member(&root, &cert, &mesh_id_of_root(&root)?, now).map(Some)
    }
}

fn envelope_bytes(envelope: &Envelope) -> Result<Vec<u8>, MeshError> {
    serde_json::to_vec_pretty(envelope).map_err(|e| MeshError::Policy(e.to_string()))
}

/// The SubjectPublicKeyInfo of a certificate.
pub fn spki_of(cert_der: &[u8]) -> Result<Vec<u8>, MeshError> {
    x509_parser::parse_x509_certificate(cert_der)
        .map(|(_, cert)| cert.public_key().raw.to_vec())
        .map_err(|e| MeshError::Certificate(e.to_string()))
}

/// The root key at rest: DPAPI (CurrentUser) on Windows, the PKCS#8 bytes
/// in a 0600 file elsewhere (MESH-ISSUE.16 wraps it with the machine key).
#[cfg(not(windows))]
fn seal(pkcs8: &[u8]) -> Result<Vec<u8>, MeshError> {
    Ok(pkcs8.to_vec())
}

#[cfg(not(windows))]
fn unseal(sealed: &[u8]) -> Result<Vec<u8>, MeshError> {
    Ok(sealed.to_vec())
}

#[cfg(windows)]
fn seal(pkcs8: &[u8]) -> Result<Vec<u8>, MeshError> {
    dpapi::protect(pkcs8).map_err(|e| MeshError::Key(format!("DPAPI: {e}")))
}

#[cfg(windows)]
fn unseal(sealed: &[u8]) -> Result<Vec<u8>, MeshError> {
    dpapi::unprotect(sealed).map_err(|e| MeshError::Key(format!("DPAPI: {e}")))
}

#[cfg(windows)]
mod dpapi {
    use std::io;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn run(
        input: &[u8],
        call: impl FnOnce(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32,
    ) -> io::Result<Vec<u8>> {
        let blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len()).map_err(io::Error::other)?,
            pbData: input.as_ptr().cast_mut(),
        };
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        if call(&blob, &mut out) == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success the system allocated `out` with LocalAlloc.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe { LocalFree(out.pbData.cast()) };
        Ok(bytes)
    }

    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
        run(data, |input, output| unsafe {
            CryptProtectData(
                input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        })
    }

    pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
        run(data, |input, output| unsafe {
            CryptUnprotectData(
                input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        })
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

//! This computer's mesh state, `~/.pu/mesh/` (0700): the pinned root
//! (`root.pem`), its member certificate (`member.pem`), the applied policy
//! (`policy.json`), local restrictions (`local.json`), the mesh's name
//! (`mesh.json`) and, on an admin, the root key (`root.key`: 0600 PKCS#8,
//! DPAPI-protected on Windows). Every write is atomic. Audit lines go to
//! `audit.log` and never carry a key or a recovery key.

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
use crate::private_fs::{create_private_dir, write_private_file};

pub fn mesh_dir(pu_dir: &Path) -> PathBuf {
    pu_dir.join("mesh")
}

/// What `pu status --json` shows of the mesh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MeshSummary {
    pub mesh_id: String,
    pub name: Option<String>,
    pub member_id: String,
    pub admin: bool,
    pub policy_version: u64,
    /// Unix seconds.
    pub cert_expires_at: i64,
    pub root_fingerprint: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MeshMeta {
    #[serde(default)]
    name: Option<String>,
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

    fn remove(&self, name: &str) -> Result<(), MeshError> {
        match std::fs::remove_file(self.path(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(error)),
            _ => Ok(()),
        }
    }

    /// One audit line (never a key, an invitation or a recovery key).
    pub fn audit(&self, now: i64, line: &str) {
        use std::io::Write;
        if create_private_dir(&self.dir).is_err() {
            return;
        }
        let path = self.path("audit.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path);
        if let Ok(mut file) = file {
            let _ = writeln!(file, "{now} {line}");
        }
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
        let (Some(sealed), Some(cert)) = (self.read("root.key")?, self.pinned_root()?) else {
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
            name: self.meta().name,
            admin: self.read("root.key")?.is_some(),
            policy_version: policy.map(|p| p.version).unwrap_or_default(),
            cert_expires_at: expires_at,
            root_fingerprint: fingerprint(&root),
            mesh_id,
            member_id,
        }))
    }

    fn meta(&self) -> MeshMeta {
        self.read("mesh.json")
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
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
    /// admin, and the initial policy. Returns the summary and the paper
    /// recovery key, which is shown once and never stored.
    pub fn create(
        &self,
        member_spki: &[u8],
        member_name: &str,
        mesh_name: Option<&str>,
        now: i64,
    ) -> Result<(MeshSummary, String), MeshError> {
        self.refuse_if_member()?;
        let root = MeshRoot::generate()?;
        let cert = root.issue(MemberKind::Computer, member_spki)?;
        let member = verify_member(root.cert_der(), &cert, root.mesh_id(), now)?;
        let policy = Policy::initial(
            root.mesh_id(),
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
        self.write("root.key", &seal(root.pkcs8())?)?;
        self.write_membership(&root.cert_der().to_vec(), &cert, &envelope)?;
        self.write(
            "mesh.json",
            &serde_json::to_vec(&MeshMeta {
                name: mesh_name.map(str::to_string),
            })
            .unwrap_or_default(),
        )?;
        self.audit(
            now,
            &format!("create mesh={} admin={}", root.mesh_id(), member.member_id),
        );
        let recovery = root.recovery_key()?;
        let summary = self
            .summary(member_spki)?
            .ok_or_else(|| MeshError::Key("the new mesh was not stored".into()))?;
        Ok((summary, recovery))
    }

    fn write_membership(
        &self,
        root: &[u8],
        cert: &[u8],
        envelope: &Envelope,
    ) -> Result<(), MeshError> {
        self.write("root.pem", pem("CERTIFICATE", root).as_bytes())?;
        self.write("member.pem", pem("CERTIFICATE", cert).as_bytes())?;
        self.write_envelope(envelope)
    }

    fn write_envelope(&self, envelope: &Envelope) -> Result<(), MeshError> {
        let bytes =
            serde_json::to_vec_pretty(envelope).map_err(|e| MeshError::Policy(e.to_string()))?;
        self.write("policy.json", &bytes)
    }

    /// `pu mesh sign` on an admin: check the request, issue the certificate,
    /// add the member to the roster and sign the next policy.
    pub fn sign_join(
        &self,
        request: &SignedJoinRequest,
        now: i64,
    ) -> Result<(JoinBundle, RosterEntry), MeshError> {
        let root = self.require_root()?;
        let (request, spki) = request.verify(now)?;
        let mut policy = self.current_policy()?.next(now);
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
        self.write_membership(&root, &cert, &bundle.policy_envelope)?;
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
            "mesh.json",
            "root.pem",
        ] {
            self.remove(name)?;
        }
        self.audit(now, "leave");
        Ok(())
    }

    /// Apply a policy from an admin: verified against the pin and newer than
    /// the cached one (a rollback is refused).
    pub fn apply(&self, envelope: &Envelope) -> Result<Applied, MeshError> {
        let root = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Policy("this computer is not in a mesh".into()))?;
        let mesh_id = mesh_id_of_root(&root)?;
        let cached = self.policy()?;
        let policy = envelope.verify_newer(
            &spki_of(&root)?,
            &mesh_id,
            cached.as_ref().map(|p| p.version),
        )?;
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
    /// and the revocation.
    pub fn revoke(
        &self,
        member: &str,
        reason: &str,
        now: i64,
    ) -> Result<(Envelope, Revoked), MeshError> {
        let root = self.require_root()?;
        let mut policy = self.current_policy()?.next(now);
        let entry = policy
            .member(member)
            .or_else(|| policy.members.iter().find(|m| m.name == member))
            .cloned()
            .ok_or_else(|| MeshError::Policy(format!("no member {member}")))?;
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
        let pinned = self
            .pinned_root()?
            .ok_or_else(|| MeshError::Key("join the mesh before recovering its root".into()))?;
        let root = MeshRoot::recover(recovery_key, &pinned)?;
        self.write("root.key", &seal(root.pkcs8())?)?;
        self.audit(now, "recover");
        let member_id = super::root::member_id_from_spki(MemberKind::Computer, member_spki);
        self.mark_admin(&member_id, now)
    }

    /// This computer's own certificate, checked against the pin.
    pub fn own_member(&self, now: i64) -> Result<Option<MemberCert>, MeshError> {
        let (Some(root), Some(cert)) = (self.pinned_root()?, self.member_cert()?) else {
            return Ok(None);
        };
        verify_member(&root, &cert, &mesh_id_of_root(&root)?, now).map(Some)
    }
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

//! The signed mesh policy, `grants.json` (C19), and local narrowing.
//!
//! An envelope `{format: 1, alg: "ES256", policy, sig}` carries the policy
//! and the root's signature over its RFC 8785 canonical bytes. A computer
//! applies a policy only if the signature verifies against the pinned root,
//! it names the pinned mesh, its version is above the cached one (a
//! rollback is refused), and it keeps every revocation the cached one had (a
//! policy signed from a stale copy cannot undo one). `local.json` (unsigned)
//! can only take grants away.

use base64::Engine as _;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::jcs;
use super::root::{MemberCert, MemberKind, MeshError, MeshRoot};
use crate::identity::p256_point;

pub const FORMAT: u32 = 1;
pub const ALG: &str = "ES256";

/// What every computer may do on every other: read-only metadata and
/// transcripts, never input or a change. A new mesh signs all of them into
/// its first policy, so an admin can narrow any of them by re-signing.
pub const DEFAULT_READS: &[&str] = &[
    "status",
    "read",
    "logs",
    "health",
    "inventory",
    "resolve_agent",
    "agent_health",
];

/// The reads P3 added (rulings 6 and 12.5): implicit between two roster
/// computers, so a mesh signed before P3 needs no re-signing. `status`,
/// `read` and `logs` are not here: they come only from the signed policy,
/// so an admin's narrowing of them holds. A local deny removes any read.
pub const BASELINE_READS: &[&str] = &["health", "inventory", "resolve_agent", "agent_health"];

/// Operation names that cover a group of requests (C42, Rev 2.8 ruling 2).
/// Each is granted by name only, never by a default.
///
/// `projects`: `Init`, `AddProject`, `ReopenProject`, `ReorderProjects` on
/// the target. Never project-scoped: a grant naming it with `projects` is
/// refused.
pub const OP_PROJECTS: &str = "projects";
/// `machine_home`: `OpenMachineHome`, `SpawnMachineHome`, `SpawnShell`. A
/// shell with the target owner's authority outside any project.
pub const OP_MACHINE_HOME: &str = "machine_home";
/// `push_register`: `PushRegister` and `PushUnregister` of this client's
/// notification token on the target.
pub const OP_PUSH_REGISTER: &str = "push_register";
/// The group operations: each acts on the computer, not inside a project,
/// so a grant naming one is never limited to projects.
pub const GROUP_OPS: &[&str] = &[OP_PROJECTS, OP_MACHINE_HOME, OP_PUSH_REGISTER];

/// The presets an admin grants from Devices (C42): each expands into named
/// operations in the signed policy, so no preset name is on the wire.
pub mod presets {
    /// Read everything, change nothing. An attach without `input` is
    /// read-only (one `attach` op, ruling 1).
    pub const VIEW: &[&str] = &[
        "status",
        "read",
        "logs",
        "health",
        "inventory",
        "resolve_agent",
        "agent_health",
        "subscribe_projects",
        "subscribe_status",
        "subscribe_workspace",
        "subscribe_fs",
        "attach",
        "conversation_get",
        "conversation_poll",
        "conversation_subscribe",
        "conversation_attachment_read",
        "diff",
        "pulse",
        "fs_list",
        "fs_stat",
        "fs_read",
        "channel_read",
    ];
    /// View, plus driving agents and terminals.
    pub const CONTROL: &[&str] = &[
        "input",
        "resize",
        "claim_size",
        "spawn",
        "kill",
        "suspend",
        "resume",
        "rename",
        "conversation_send",
        "conversation_submit",
        "conversation_submit_steered",
        "conversation_steer",
        "conversation_steer_tracked",
        "conversation_unqueue",
        "conversation_interrupt",
        "conversation_respond",
        "conversation_retry",
        "conversation_compact",
        "conversation_set_model",
        "conversation_set_mode",
        "conversation_set_effort",
        "conversation_set_setting",
        "conversation_action",
        "channel_send",
        "channel_edit",
        "channel_react",
    ];
    /// Control, plus changing the computer: its projects, files, git and
    /// shells (`machine_home` is here, not in Control: ruling 2).
    pub const MANAGE: &[&str] = &[
        super::OP_PROJECTS,
        super::OP_MACHINE_HOME,
        super::OP_PUSH_REGISTER,
        "fs_write",
        "fs_delete",
        "git_exec",
        "clone_project",
        "cancel_clone",
        "publish_project",
        "create_worktree",
        "nested_worktree",
        "delete_worktree",
        "delete_worktree_local",
        "attach_file",
    ];

    /// The operations preset `name` (`view`, `control` or `manage`) grants,
    /// each including the ones below it.
    pub fn ops(name: &str) -> Option<Vec<String>> {
        let layers: &[&[&str]] = match name {
            "view" => &[VIEW],
            "control" => &[VIEW, CONTROL],
            "manage" => &[VIEW, CONTROL, MANAGE],
            _ => return None,
        };
        Some(
            layers
                .iter()
                .flat_map(|layer| layer.iter().map(|op| op.to_string()))
                .collect(),
        )
    }
}

/// Grant targets for every computer or every device.
pub const ALL_COMPUTERS: &str = "*computers";
pub const ALL_DEVICES: &str = "*devices";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Envelope {
    pub format: u32,
    pub alg: String,
    pub policy: Value,
    /// Base64 of the root's ASN.1 DER ECDSA signature.
    pub sig: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Policy {
    pub mesh_id: String,
    /// The mesh's display name, the same on every member (Rev 2.4.2).
    pub name: String,
    pub version: u64,
    /// Unix seconds.
    pub issued_at: i64,
    pub hub: Option<String>,
    /// Where members link to the hub (C33, Rev 2.7 R3): `host:port`,
    /// signed so a member can't be pointed at another hub by local
    /// tampering. Absent before P4; an older member ignores it, and the
    /// signature covers the raw policy, so it still verifies there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub hub_addresses: Vec<String>,
    pub members: Vec<RosterEntry>,
    pub revoked: Vec<Revoked>,
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RosterEntry {
    pub id: String,
    pub kind: MemberKind,
    pub name: String,
    pub cert_serial: String,
    pub admin: bool,
    /// When the member's certificate expires, Unix seconds (C17 signs it;
    /// Rev 2.8.1 ruling 8). Absent from entries signed before P5; an older
    /// member ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cert_not_after: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Revoked {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub cert_serial: Option<String>,
    pub at: i64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Grant {
    /// A member ID, `*computers` or `*devices`.
    pub from: String,
    /// A member ID or `*computers`.
    pub to: String,
    /// Operation-surface names (the wire `type`, e.g. `spawn`).
    pub ops: Vec<String>,
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// `~/.pu/mesh/local.json`: deny entries only. A field left out matches
/// anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalRestrictions {
    #[serde(default)]
    pub deny: Vec<Deny>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deny {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub ops: Option<Vec<String>>,
    #[serde(default)]
    pub projects: Option<Vec<String>>,
}

fn policy_error(error: impl std::fmt::Display) -> MeshError {
    MeshError::Policy(error.to_string())
}

impl Policy {
    /// The first policy of a new mesh: its creator, an admin, and the default
    /// reads between computers (every mutation needs an explicit grant).
    pub fn initial(mesh_id: &str, name: &str, creator: RosterEntry, now: i64) -> Self {
        Self {
            mesh_id: mesh_id.to_string(),
            name: name.to_string(),
            version: 1,
            issued_at: now,
            hub: None,
            hub_addresses: Vec::new(),
            members: vec![creator],
            revoked: Vec::new(),
            grants: vec![Grant {
                from: ALL_COMPUTERS.into(),
                to: ALL_COMPUTERS.into(),
                ops: DEFAULT_READS.iter().map(|op| op.to_string()).collect(),
                projects: None,
                expires_at: None,
            }],
        }
    }

    /// Sign with the root into an envelope.
    pub fn sign(&self, root: &MeshRoot) -> Result<Envelope, MeshError> {
        if self.mesh_id != root.mesh_id() {
            return Err(MeshError::Policy("the policy names another mesh".into()));
        }
        let policy = serde_json::to_value(self).map_err(policy_error)?;
        let bytes = jcs::canonicalize(&policy).map_err(policy_error)?;
        let sig = root.sign(&bytes)?;
        Ok(Envelope {
            format: FORMAT,
            alg: ALG.into(),
            policy,
            sig: base64::engine::general_purpose::STANDARD.encode(sig),
        })
    }

    pub fn member(&self, id: &str) -> Option<&RosterEntry> {
        self.members.iter().find(|member| member.id == id)
    }

    /// The roster entry `member` names: its ID, or else its name when one
    /// member alone has it. `verb` words the error ("revoke one by ID").
    pub fn resolve_member(&self, member: &str, verb: &str) -> Result<&RosterEntry, MeshError> {
        if let Some(entry) = self.member(member) {
            return Ok(entry);
        }
        let named: Vec<&RosterEntry> = self.members.iter().filter(|m| m.name == member).collect();
        match named.as_slice() {
            [] => Err(MeshError::Policy(format!("no member {member}"))),
            [entry] => Ok(entry),
            several => {
                let ids: Vec<&str> = several.iter().map(|m| m.id.as_str()).collect();
                Err(MeshError::Policy(format!(
                    "{} members are named {member:?}: {verb} one by ID ({})",
                    ids.len(),
                    ids.join(", ")
                )))
            }
        }
    }

    /// Whether the certificate is revoked, by member ID or serial.
    pub fn is_revoked(&self, member_id: &str, serial: &str) -> bool {
        self.revoked.iter().any(|entry| {
            entry.id.as_deref() == Some(member_id) || entry.cert_serial.as_deref() == Some(serial)
        })
    }

    /// Next version of this policy (re-signed by the caller).
    pub fn next(&self, now: i64) -> Self {
        Self {
            version: self.version + 1,
            issued_at: now,
            ..self.clone()
        }
    }
}

impl Envelope {
    /// The policy, if this envelope is well formed and signed by the root
    /// with SubjectPublicKeyInfo `root_spki` for `mesh_id`. Fails closed on
    /// an unknown format or algorithm.
    pub fn verify(&self, root_spki: &[u8], mesh_id: &str) -> Result<Policy, MeshError> {
        if self.format != FORMAT {
            return Err(MeshError::Policy(format!("unknown format {}", self.format)));
        }
        if self.alg != ALG {
            return Err(MeshError::Policy(format!("unknown algorithm {}", self.alg)));
        }
        let point = p256_point(root_spki)
            .ok_or_else(|| MeshError::Policy("the pinned root is not a P-256 key".into()))?;
        let bytes = jcs::canonicalize(&self.policy).map_err(policy_error)?;
        let sig = base64::engine::general_purpose::STANDARD
            .decode(&self.sig)
            .map_err(policy_error)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
            .verify(&bytes, &sig)
            .map_err(|_| MeshError::Policy("the signature does not verify".into()))?;
        let policy: Policy = serde_json::from_value(self.policy.clone()).map_err(policy_error)?;
        if policy.mesh_id != mesh_id {
            return Err(MeshError::Policy(format!(
                "the policy is for {}, not {mesh_id}",
                policy.mesh_id
            )));
        }
        Ok(policy)
    }

    /// [`Self::verify`], newer than `cached` (a rollback is refused) and
    /// keeping every revocation `cached` has: revocations only grow, so a
    /// policy an admin signed from a stale copy cannot undo one.
    pub fn verify_newer(
        &self,
        root_spki: &[u8],
        mesh_id: &str,
        cached: Option<&Policy>,
    ) -> Result<Policy, MeshError> {
        let policy = self.verify(root_spki, mesh_id)?;
        let Some(cached) = cached else {
            return Ok(policy);
        };
        if policy.version <= cached.version {
            return Err(MeshError::Policy(format!(
                "version {} is not newer than {}: rollback refused",
                policy.version, cached.version
            )));
        }
        if !cached.revoked.iter().all(|r| policy.revoked.contains(r)) {
            return Err(MeshError::Policy(
                "this policy drops a revocation: pull the newest policy first".into(),
            ));
        }
        Ok(policy)
    }
}

/// Why a peer may or may not call an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    Revoked,
    NotGranted,
}

/// The project a request is for, as the computer it calls resolved it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectScope<'a> {
    /// The operation is about no project.
    None,
    /// It is about a project this computer cannot identify (an unregistered
    /// root, a path outside every registered project, an agent it cannot
    /// place): a project-scoped grant does not cover it, and a deny naming
    /// projects matches it (fail closed).
    Unknown,
    /// The project with this ID.
    Id(&'a str),
}

impl ProjectScope<'_> {
    /// Whether a grant or deny listing `projects` names this scope.
    /// `unknown` is the answer for [`ProjectScope::Unknown`].
    fn named_by(self, projects: &[String], unknown: bool) -> bool {
        match self {
            Self::None => false,
            Self::Unknown => unknown,
            Self::Id(id) => projects.iter().any(|p| p == id),
        }
    }
}

/// Whether `peer` (its certificate already verified) may call `op` on
/// `me` (a computer), for `project` where the op has one, at `now`: not
/// revoked; in the roster with the same certificate, or else only the
/// default reads (a certificate newer than this policy); and granted by the
/// policy without a local deny (effective = policy ∩ ¬local).
pub fn authorize(
    policy: &Policy,
    local: &LocalRestrictions,
    peer: &MemberCert,
    me: &str,
    op: &str,
    project: ProjectScope<'_>,
    now: i64,
) -> Decision {
    if policy.is_revoked(&peer.member_id, &peer.serial) {
        return Decision::Revoked;
    }
    let denied = local.deny.iter().any(|deny| {
        deny.from
            .as_deref()
            .is_none_or(|from| matches_from(from, peer))
            && deny
                .ops
                .as_ref()
                .is_none_or(|ops| ops.iter().any(|o| o == op))
            && deny
                .projects
                .as_ref()
                .is_none_or(|projects| project.named_by(projects, true))
    });
    if denied {
        return Decision::NotGranted;
    }
    let Some(entry) = policy
        .member(&peer.member_id)
        .filter(|entry| entry.cert_serial == peer.serial)
    else {
        // Not in this computer's roster (its policy may be stale): the
        // default reads between computers, nothing more.
        let read = peer.kind == MemberKind::Computer && DEFAULT_READS.contains(&op);
        return if read {
            Decision::Allowed
        } else {
            Decision::NotGranted
        };
    };
    if entry.admin {
        return Decision::Allowed;
    }
    // The P3 reads between computers (rulings 6, 12.5), whatever the grants say.
    if peer.kind == MemberKind::Computer && BASELINE_READS.contains(&op) {
        return Decision::Allowed;
    }
    let granted = policy.grants.iter().any(|grant| {
        matches_from(&grant.from, peer)
            && (grant.to == me || grant.to == ALL_COMPUTERS)
            && grant.ops.iter().any(|o| o == op)
            && grant
                .projects
                .as_ref()
                .is_none_or(|projects| project.named_by(projects, false))
            && grant.expires_at.is_none_or(|at| now < at)
    });
    if granted {
        Decision::Allowed
    } else {
        Decision::NotGranted
    }
}

/// One operation a member may call on another, as the signed policy says
/// (C43's `MeshEffectiveGrants`). `projects: None` is every project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EffectiveOp {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub projects: Option<Vec<String>>,
}

/// What `from` may call on computer `to` by the signed policy at `now`: a
/// hint for clients to grey out actions (C43). The target's `local.json`
/// may narrow it further, and the target alone decides. `None` means
/// everything (`from` is an admin); a revoked or unlisted `from` gets
/// nothing but what an unlisted computer gets.
pub fn effective_grants(
    policy: &Policy,
    from: &RosterEntry,
    to: &str,
    now: i64,
) -> Option<Vec<EffectiveOp>> {
    if policy.is_revoked(&from.id, &from.cert_serial) {
        return Some(Vec::new());
    }
    if policy.member(&from.id).is_some_and(|entry| entry.admin) {
        return None;
    }
    let peer = MemberCert {
        member_id: from.id.clone(),
        kind: from.kind,
        mesh_id: policy.mesh_id.clone(),
        serial: from.cert_serial.clone(),
        spki: Vec::new(),
        expires_at: i64::MAX,
    };
    let mut ops: Vec<EffectiveOp> = Vec::new();
    let mut add = |op: &str, projects: Option<&Vec<String>>| match ops
        .iter_mut()
        .find(|known| known.op == op)
    {
        Some(known) => match (&mut known.projects, projects) {
            (Some(_), None) => known.projects = None,
            (Some(have), Some(more)) => {
                for project in more {
                    if !have.contains(project) {
                        have.push(project.clone());
                    }
                }
            }
            (None, _) => {}
        },
        None => ops.push(EffectiveOp {
            op: op.to_string(),
            projects: projects.cloned(),
        }),
    };
    if from.kind == MemberKind::Computer {
        for op in BASELINE_READS {
            add(op, None);
        }
    }
    for grant in &policy.grants {
        if matches_from(&grant.from, &peer)
            && (grant.to == to || grant.to == ALL_COMPUTERS)
            && grant.expires_at.is_none_or(|at| now < at)
        {
            for op in &grant.ops {
                add(op, grant.projects.as_ref());
            }
        }
    }
    Some(ops)
}

/// Why a grant can't be signed as given (C42): `projects` is never scoped
/// by project.
pub fn check_grant(grant: &Grant) -> Result<(), MeshError> {
    if grant.projects.is_some() && grant.ops.iter().any(|op| op == OP_PROJECTS) {
        return Err(MeshError::Policy(format!(
            "`{OP_PROJECTS}` adds and orders projects, so it can't be limited to projects: \
             grant it without --projects"
        )));
    }
    Ok(())
}

fn matches_from(from: &str, peer: &MemberCert) -> bool {
    from == peer.member_id
        || (from == ALL_COMPUTERS && peer.kind == MemberKind::Computer)
        || (from == ALL_DEVICES && peer.kind == MemberKind::Device)
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;

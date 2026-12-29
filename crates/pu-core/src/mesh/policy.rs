//! The signed mesh policy, `grants.json` (C19), and local narrowing.
//!
//! An envelope `{format: 2, alg: "ES256", policy, signer, sig, admins}`
//! carries the policy, an admin computer's signature over its RFC 8785
//! canonical bytes with its machine key, and the admin set that names that
//! key (MESH-ISSUE.23). The admin set `{mesh_id, epoch, admins}` is signed by
//! the recovery key the pinned root certificate names, which exists only on
//! paper: adding or removing one of these founding admins takes the paper
//! key, so a removed one's copy of the root key signs nothing anyone accepts.
//! They may add admins of their own, in the policy ([`super::admins`]).
//!
//! A computer applies a policy only if the admin set verifies against the
//! pinned root, the signer is in it or added under it, the policy's
//! `admin_epoch` is the set's, the roster's admins are exactly those, and it
//! names the pinned mesh. Policies are ordered by (admin epoch, version): a
//! rollback is refused, and within an epoch no revocation is lost (a policy
//! signed from a stale copy cannot undo one). A new epoch starts from the
//! recovery key's holder, so it may drop what a removed admin added.
//! `local.json` (unsigned) can only take grants away.

use base64::Engine as _;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::admins::{Addition, Entries, FOUNDER_REVOKED, Founders, Withdrawal};
use super::jcs;
use super::root::{MemberCert, MemberKind, MeshError, RecoveryKey, member_id_from_spki};
use crate::identity::{MachineIdentity, p256_point};

pub const FORMAT: u32 = 2;
pub const ALG: &str = "ES256";

/// How far one policy may move the version past the one it replaces in the
/// same admin epoch, and the most a new epoch may start at: no admin can
/// push the count to where the next policy can't be signed (JCS caps it at
/// 2^53 − 1), so the recovery key's epoch bump always stays possible
/// (MESH-ISSUE.23).
pub const MAX_VERSION_STEP: u64 = 1 << 20;

/// Where a policy stands in the order policies supersede each other: the
/// admin epoch, then the version (MESH-ISSUE.23). Every exchange that
/// decides which side holds the newer policy compares this.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Rank {
    pub admin_epoch: u64,
    pub version: u64,
}

impl std::fmt::Display for Rank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "e{}v{}", self.admin_epoch, self.version)
    }
}

/// Where a policy stands and which policy it is, as machines tell each
/// other (V9). Two admins who sign from one version at the same time make
/// two policies of equal rank: the digest tells them apart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    #[serde(flatten)]
    pub rank: Rank,
    /// [`Envelope::digest`].
    pub digest: String,
}

impl Standing {
    /// Whether `other` is a different policy of the same rank.
    pub fn forks_from(&self, other: &Self) -> bool {
        self.rank == other.rank && self.digest != other.digest
    }
}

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
    // MESH-LOAD: the machine's own load, never a project's.
    "machine_stats",
    "subscribe_machine_stats",
];

/// The reads P3 added (rulings 6 and 12.5): implicit between two roster
/// computers, so a mesh signed before P3 needs no re-signing. `status`,
/// `read` and `logs` are not here: they come only from the signed policy,
/// so an admin's narrowing of them holds. A local deny removes any read.
/// `mesh_join_announce` (Rev 2.8.5 ruling 23) is here too: any roster
/// computer may tell an admin of a device join it holds, which only adds
/// to the admin's list of pending joins. So are the hub-side project
/// settings (MESH-PROJ.6): any roster computer reads the hub's document and
/// the hub pushes it to each one. Changing it
/// (`mesh_project_settings_update`) is not: the document is everyone's
/// project order and New-worktree default, so it comes with `projects` on
/// the hub ([`IMPLIED`]).
/// So are a machine's stats (MESH-LOAD), so every member can choose where
/// to run work in a mesh signed before them.
pub const BASELINE_READS: &[&str] = &[
    "health",
    "inventory",
    "resolve_agent",
    "agent_health",
    "machine_stats",
    "subscribe_machine_stats",
    "mesh_join_announce",
    "mesh_project_settings_get",
    "mesh_project_settings_push",
];

/// Operation names that cover a group of requests (C42, Rev 2.8 ruling 2).
/// Each is granted by name only, never by a default.
///
/// `projects`: `Init`, `AddProject`, `ReopenProject`, `MigrateWorktrees`,
/// `ReorderProjects`, `RemoveProject` on the target. Never project-scoped: a
/// grant naming it with `projects` is refused. Removing a project whose
/// agents run takes `suspend` and `kill` as well.
pub const OP_PROJECTS: &str = "projects";
/// `machine_home`: `OpenMachineHome`, `SpawnMachineHome`, `SpawnShell`. A
/// shell with the target owner's authority outside any project.
pub const OP_MACHINE_HOME: &str = "machine_home";
/// `push_register`: `PushRegister` and `PushUnregister` of this client's
/// notification token on the target, and every push to it. A client removes
/// a registration it made without it.
pub const OP_PUSH_REGISTER: &str = "push_register";
/// `mesh_join`: an admin claiming and deciding a device join another
/// computer holds (`MeshJoinClaim`, `MeshJoinDeliver`; Rev 2.8.5 ruling
/// 23). In no preset: admins hold every grant.
pub const OP_MESH_JOIN: &str = "mesh_join";
/// `daemon_restart`, `daemon_update`, `wake`: looking after the computer
/// itself (MESH-ADMIN, C51). Each is its own grant, in no preset.
pub const OP_DAEMON_RESTART: &str = "daemon_restart";
pub const OP_DAEMON_UPDATE: &str = "daemon_update";
pub const OP_WAKE: &str = "wake";
/// The group operations: each acts on the computer, not inside a project,
/// so a grant naming one is never limited to projects.
pub const GROUP_OPS: &[&str] = &[
    OP_PROJECTS,
    OP_MACHINE_HOME,
    OP_PUSH_REGISTER,
    OP_MESH_JOIN,
    OP_DAEMON_RESTART,
    OP_DAEMON_UPDATE,
    OP_WAKE,
];

/// What an action reads first, which its grant allows too, in the same
/// projects: the agents, swarms, saved prompts and skills a launch picks from, the prompt
/// templates a message is filled in from, and the branches and commits a
/// review action lists. Whoever may act learns nothing more from these (a
/// `spawn` runs any command). Decided here and not signed into a preset, so
/// it holds for every grant already in a policy, and withdrawing or denying
/// the action takes its reads away. A chat's triggers come with the chat the
/// same way: who may read it may list them, and who may send to it may change
/// them, since a trigger only sends for them later (one that runs a command
/// needs `spawn` as well, which the daemon asks for). And who may add and
/// remove projects on the hub may read and change the order it keeps for the
/// mesh (a computer reads it anyway): `projects` is never limited to
/// projects, so neither is that.
///
/// The apps leave these out of what a member's access is called: the shared
/// mesh-grants fixture's `implied`, checked against this list.
pub const IMPLIED: &[(&str, &[&str])] = &[
    (
        OP_PROJECTS,
        &["mesh_project_settings_get", "mesh_project_settings_update"],
    ),
    (
        "spawn",
        &[
            "get_config",
            "list_agent_defs",
            "get_agent_def",
            "list_swarm_defs",
            "get_swarm_def",
            // Nothing but several spawns.
            "run_swarm",
            "role_list",
            "skills_list",
            "skill_read",
            // Of the computer itself, and no more than an agent there can do.
            "own_tool_list",
            "own_tool_save",
            "own_tool_switch",
            "own_tool_remove",
            "own_tool_try",
            "own_tools_find",
            "own_tools_bring_in",
            "own_tool_sign_in",
            "own_tool_signed_in",
            "own_tool_sign_out",
            "own_tool_catalog",
            "own_tool_call",
        ],
    ),
    // The same changes, with the names of the files that aren't committed. The
    // contents of one Git doesn't track take `fs_read`, which the engine asks
    // for.
    ("diff", &["worktree_changes"]),
    // What would be lost, before it is.
    ("delete_worktree", &["host_branch"]),
    (
        "conversation_get",
        // Part of the chat: what a request in it stands in for, and the answer
        // that a phone signs, which counts by its signature alone.
        &[
            "agent_triggers_get",
            "conversation_plan",
            "conversation_signed",
            "conversation_sign",
        ],
    ),
    (
        "conversation_submit",
        &[
            "list_templates",
            "get_template",
            "agent_trigger_add",
            "agent_trigger_add_preset",
            "agent_trigger_update",
            "agent_trigger_set",
            "agent_trigger_remove",
            "agent_trigger_report",
            "agent_pr_offer_dismiss",
            "agent_pr_subscribe",
            "list_trigger_presets",
            "get_trigger_preset",
            "commit_checks_get",
        ],
    ),
    ("conversation_action", &["conversation_review_sources"]),
];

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
        "machine_stats",
        "subscribe_machine_stats",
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
        // List browser tabs and watch one; driving it is `browser` (Control).
        "browser_attach",
        // List simulators and watch one; driving it is `sim` (Control).
        "sim_attach",
    ];
    /// View, plus driving agents and terminals.
    pub const CONTROL: &[&str] = &[
        "input",
        "resize",
        "claim_size",
        "spawn",
        // A pinned commit from the hub's mirror, for a spawn (MESH-MIRROR).
        "mirror_fetch",
        "kill",
        "suspend",
        "resume",
        "rename",
        "conversation_send",
        "conversation_submit",
        "conversation_submit_steered",
        "conversation_steer",
        "conversation_steer_tracked",
        // A sent or steered message's receipt: `pu send --steer` waits on it
        // (Rev 2.8.2 ruling 10).
        "conversation_delivery",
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
        // Drive a browser tab, on a stream or not (listing is `browser_attach`).
        "browser",
        // Drive a simulator, on a stream or not (listing is `sim_attach`).
        "sim",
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
        // Where a clone lands, asked before `clone_project` (ruling 10).
        "suggest_clone_dir",
        "clone_project",
        "cancel_clone",
        "publish_project",
        "create_worktree",
        "nested_worktree",
        "delete_worktree",
        "delete_worktree_local",
        "attach_file",
        // Keeping a commit in the hub's mirror (MESH-MIRROR).
        "mirror_push",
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

/// The presets as past releases signed them, frozen for
/// [`upgrade_preset_grants`].
mod released {
    /// What View, Control and Manage each added to the one below it, and the
    /// group ops then, which a preset scoped to projects was signed without.
    pub struct Presets {
        pub view: &'static [&'static [&'static str]],
        pub control: &'static [&'static [&'static str]],
        pub manage: &'static [&'static str],
        pub group_ops: &'static [&'static str],
    }

    const VIEW: &[&str] = &[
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
        "browser_attach",
    ];
    const CONTROL: &[&str] = &[
        "input",
        "resize",
        "claim_size",
        "spawn",
        "mirror_fetch",
        "kill",
        "suspend",
        "resume",
        "rename",
        "conversation_send",
        "conversation_submit",
        "conversation_submit_steered",
        "conversation_steer",
        "conversation_steer_tracked",
        "conversation_delivery",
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
        "browser",
    ];
    const MANAGE: &[&str] = &[
        "projects",
        "machine_home",
        "push_register",
        "fs_write",
        "fs_delete",
        "git_exec",
        "suggest_clone_dir",
        "clone_project",
        "cancel_clone",
        "publish_project",
        "create_worktree",
        "nested_worktree",
        "delete_worktree",
        "delete_worktree_local",
        "attach_file",
        "mirror_push",
    ];
    const GROUP_OPS: &[&str] = &[
        "projects",
        "machine_home",
        "push_register",
        "mesh_join",
        "daemon_restart",
        "daemon_update",
        "wake",
    ];
    const POINT_GUARD: &[&str] = &["point_guard"];
    const GROUP_OPS_V017: &[&str] = &[
        "projects",
        "machine_home",
        "push_register",
        "mesh_join",
        "daemon_restart",
        "daemon_update",
        "wake",
        "point_guard",
    ];

    pub const ALL: &[Presets] = &[
        // v0.18 and v0.19: before the simulators.
        Presets {
            view: &[VIEW, &["machine_stats", "subscribe_machine_stats"]],
            control: &[CONTROL],
            manage: MANAGE,
            group_ops: GROUP_OPS,
        },
        // v0.17
        Presets {
            view: &[VIEW, POINT_GUARD],
            control: &[CONTROL],
            manage: MANAGE,
            group_ops: GROUP_OPS_V017,
        },
        // v0.16, with the project channel's operations. v0.17 kept its
        // grants as they were.
        Presets {
            view: &[VIEW, POINT_GUARD, &["channel_read"]],
            control: &[CONTROL, &["channel_send", "channel_edit", "channel_react"]],
            manage: MANAGE,
            group_ops: GROUP_OPS_V017,
        },
    ];
}

/// `grants` with every preset grant a past release signed as today's preset:
/// an op set equal to that release's View, Control or Manage (less its group
/// ops, when scoped to projects, as a preset was signed then) becomes
/// today's, so both apps name a preset by its exact ops and a new operation
/// reaches the people a preset was given to. Every other grant, such as a
/// preset an admin took an operation from, is kept as it is. `None` when no
/// grant is such a preset: nothing to sign.
pub fn upgrade_preset_grants(grants: &[Grant]) -> Option<Vec<Grant>> {
    use std::collections::BTreeSet;
    let todays = |grant: &Grant| -> Option<Vec<String>> {
        let held: BTreeSet<&str> = grant.ops.iter().map(String::as_str).collect();
        let scoped = grant.projects.is_some();
        let name = released::ALL.iter().find_map(|release| {
            let mut ops: BTreeSet<&str> = BTreeSet::new();
            let manage = [release.manage];
            [
                ("view", release.view),
                ("control", release.control),
                ("manage", &manage),
            ]
            .into_iter()
            .find_map(|(name, adds)| {
                ops.extend(adds.iter().copied().flatten().copied());
                if scoped {
                    ops.retain(|op| !release.group_ops.contains(op));
                }
                (ops == held).then_some(name)
            })
        })?;
        let mut ops = presets::ops(name).expect("a preset");
        ops.retain(|op| !scoped || !GROUP_OPS.contains(&op.as_str()));
        Some(ops)
    };
    let mut changed = false;
    let upgraded = grants
        .iter()
        .map(|grant| match todays(grant) {
            Some(ops) => {
                changed = true;
                Grant {
                    ops,
                    ..grant.clone()
                }
            }
            None => grant.clone(),
        })
        .collect();
    changed.then_some(upgraded)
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
    /// The admin computer whose machine key signed the policy.
    pub signer: String,
    /// Base64 of the signer's ASN.1 DER ECDSA signature.
    pub sig: String,
    /// The admin set in force, signed by the recovery key.
    pub admins: SignedAdminSet,
    /// What the machine that hands this on holds beside the policy: signed
    /// entries another admin made that it doesn't list yet, each checked by
    /// itself. Nothing signs that this is all of them.
    #[serde(default, skip_serializing_if = "Entries::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub beside: Entries,
}

/// The computers whose machine keys may sign policies (MESH-ISSUE.23).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminSet {
    pub mesh_id: String,
    /// Raised by every change of the set.
    pub epoch: u64,
    pub admins: Vec<AdminKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AdminKey {
    /// The admin computer's member ID, derived from `spki`.
    pub id: String,
    /// Base64 of its machine key's SubjectPublicKeyInfo, DER.
    pub spki: String,
}

/// An [`AdminSet`] and the recovery key's signature over its canonical
/// bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignedAdminSet {
    pub set: Value,
    /// Base64 of the recovery key's ASN.1 DER ECDSA signature.
    pub sig: String,
}

impl AdminKey {
    /// The admin entry for a computer's machine key.
    pub fn of(spki: &[u8]) -> Self {
        Self {
            id: member_id_from_spki(MemberKind::Computer, spki),
            spki: base64::engine::general_purpose::STANDARD.encode(spki),
        }
    }

    pub(super) fn spki_der(&self) -> Option<Vec<u8>> {
        base64::engine::general_purpose::STANDARD
            .decode(&self.spki)
            .ok()
            .filter(|spki| p256_point(spki).is_some())
            .filter(|spki| member_id_from_spki(MemberKind::Computer, spki) == self.id)
    }
}

impl AdminSet {
    pub fn contains(&self, member_id: &str) -> bool {
        self.admins.iter().any(|admin| admin.id == member_id)
    }

    /// Sign with the recovery key.
    pub fn sign(&self, recovery: &RecoveryKey) -> Result<SignedAdminSet, MeshError> {
        if self.admins.is_empty() {
            return Err(MeshError::Policy("a mesh needs an admin".into()));
        }
        let set = serde_json::to_value(self).map_err(policy_error)?;
        let bytes = jcs::canonicalize(&set).map_err(policy_error)?;
        Ok(SignedAdminSet {
            set,
            sig: base64::engine::general_purpose::STANDARD.encode(recovery.sign(&bytes)?),
        })
    }
}

impl SignedAdminSet {
    /// The set, if the recovery key `recovery_spki` signed it for `mesh_id`
    /// and every admin's ID is its key's.
    pub fn verify(&self, recovery_spki: &[u8], mesh_id: &str) -> Result<AdminSet, MeshError> {
        verify_es256(recovery_spki, &self.set, &self.sig)
            .map_err(|_| MeshError::Policy("the admin set's signature does not verify".into()))?;
        let set: AdminSet = serde_json::from_value(self.set.clone()).map_err(policy_error)?;
        if set.mesh_id != mesh_id {
            return Err(MeshError::Policy("the admin set is another mesh's".into()));
        }
        if set.admins.is_empty() || set.admins.iter().any(|admin| admin.spki_der().is_none()) {
            return Err(MeshError::Policy("the admin set is malformed".into()));
        }
        Ok(set)
    }

    /// The set without checking it: only for one this computer verified.
    pub fn unverified(&self) -> Result<AdminSet, MeshError> {
        serde_json::from_value(self.set.clone()).map_err(policy_error)
    }
}

/// Whether `sig` (base64 ASN.1 DER) by `spki` verifies over `value`'s
/// canonical bytes.
pub(super) fn verify_es256(spki: &[u8], value: &Value, sig: &str) -> Result<(), MeshError> {
    let point = p256_point(spki).ok_or_else(|| MeshError::Policy("not a P-256 key".into()))?;
    let bytes = jcs::canonicalize(value).map_err(policy_error)?;
    let sig = base64::engine::general_purpose::STANDARD
        .decode(sig)
        .map_err(policy_error)?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point)
        .verify(&bytes, &sig)
        .map_err(|_| MeshError::Policy("the signature does not verify".into()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Policy {
    pub mesh_id: String,
    /// The mesh's display name, the same on every member (Rev 2.4.2).
    pub name: String,
    pub version: u64,
    /// The epoch of the admin set this policy was signed under.
    pub admin_epoch: u64,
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
    /// The admins a founding one added ([`super::admins`]); the founding ones
    /// are in the admin set. A machine from before v0.19 refuses a policy
    /// that lists any: its roster has an admin the set doesn't.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub admins_added: Vec<Addition>,
    /// The additions undone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub admins_withdrawn: Vec<Withdrawal>,
    pub revoked: Vec<Revoked>,
    pub grants: Vec<Grant>,
    /// The founding admins' IDs, from the admin set this was verified under.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub(super) founding: std::collections::BTreeSet<String>,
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

impl RosterEntry {
    /// The member's certificate as the roster has it (no keys), to decide
    /// for a member that isn't connected as for its own session.
    pub fn as_cert(&self, mesh_id: &str, expires_at: i64) -> MemberCert {
        MemberCert {
            member_id: self.id.clone(),
            kind: self.kind,
            mesh_id: mesh_id.to_string(),
            serial: self.cert_serial.clone(),
            spki: Vec::new(),
            se_spki: None,
            expires_at,
        }
    }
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
    /// The admin that revoked it, the addition that makes it one (none for a
    /// founding admin) and its signature, base64: only in a mesh with added
    /// admins ([`super::admins`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sig: Option<String>,
}

impl Revoked {
    pub fn new(id: Option<String>, cert_serial: Option<String>, at: i64, reason: &str) -> Self {
        Self {
            id,
            cert_serial,
            at,
            reason: reason.to_string(),
            by: None,
            via: None,
            sig: None,
        }
    }

    /// Whether both say the same, whoever vouches for it.
    pub fn same(&self, other: &Self) -> bool {
        (&self.id, &self.cert_serial, self.at, &self.reason)
            == (&other.id, &other.cert_serial, other.at, &other.reason)
    }

    /// The same, vouched for by nobody.
    pub(super) fn unsigned(&self) -> Self {
        Self::new(
            self.id.clone(),
            self.cert_serial.clone(),
            self.at,
            &self.reason,
        )
    }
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

pub(super) fn policy_error(error: impl std::fmt::Display) -> MeshError {
    MeshError::Policy(error.to_string())
}

impl Policy {
    /// The first policy of a new mesh: its creator, an admin, and full use
    /// between computers.
    pub fn initial(mesh_id: &str, name: &str, creator: RosterEntry, now: i64) -> Self {
        Self {
            mesh_id: mesh_id.to_string(),
            name: name.to_string(),
            version: 1,
            admin_epoch: 1,
            issued_at: now,
            hub: None,
            hub_addresses: Vec::new(),
            founding: [creator.id.clone()].into(),
            members: vec![creator],
            admins_added: Vec::new(),
            admins_withdrawn: Vec::new(),
            revoked: Vec::new(),
            grants: vec![Self::full_use_between_computers()],
        }
    }

    /// The grant that makes membership mean use: every computer may see and
    /// drive every other (the reads plus the Manage preset). An admin narrows
    /// a member with grants and `local.json`; the default is full use.
    pub fn full_use_between_computers() -> Grant {
        let mut ops: Vec<String> = DEFAULT_READS.iter().map(|op| op.to_string()).collect();
        for op in presets::ops("manage").expect("manage is a preset") {
            if !ops.contains(&op) {
                ops.push(op);
            }
        }
        Grant {
            from: ALL_COMPUTERS.into(),
            to: ALL_COMPUTERS.into(),
            ops,
            projects: None,
            expires_at: None,
        }
    }

    /// Sign with an admin computer's machine key under `admins`.
    pub fn sign(
        &self,
        key: &dyn MachineIdentity,
        admins: &SignedAdminSet,
    ) -> Result<Envelope, MeshError> {
        let set = admins.unverified()?;
        if self.mesh_id != set.mesh_id {
            return Err(MeshError::Policy("the policy names another mesh".into()));
        }
        let signer = member_id_from_spki(MemberKind::Computer, key.public_key_spki());
        Founders::of(admins)?.check_signer(self, &signer)?;
        let policy = serde_json::to_value(self).map_err(policy_error)?;
        let sig = super::admins::sign(key, &policy)?;
        Ok(Envelope {
            format: FORMAT,
            alg: ALG.into(),
            policy,
            signer,
            sig,
            admins: admins.clone(),
            beside: Entries::default(),
        })
    }

    pub fn rank(&self) -> Rank {
        Rank {
            admin_epoch: self.admin_epoch,
            version: self.version,
        }
    }

    /// Whether any admin was ever added by another in this epoch, and not
    /// removed for good: every entry then names who made it.
    pub fn names_added_admins(&self) -> bool {
        !self.admins_added.is_empty() || !self.admins_withdrawn.is_empty()
    }

    /// Mark exactly the admin set's members as admins in the roster. A new
    /// epoch starts its versions again at 1, and with no added admins.
    pub fn set_admins(&mut self, set: &AdminSet) {
        if set.epoch != self.admin_epoch {
            self.version = 1;
        }
        self.admins_added.clear();
        self.admins_withdrawn.clear();
        self.admin_epoch = set.epoch;
        self.founding = set.admins.iter().map(|admin| admin.id.clone()).collect();
        for member in &mut self.members {
            member.admin = set.contains(&member.id);
        }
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

    /// An end of a grant as the policy has it: a wildcard, or the ID of the
    /// member that `end` names.
    pub fn resolve_end(&self, end: &str) -> Result<String, MeshError> {
        match end {
            ALL_COMPUTERS | ALL_DEVICES => Ok(end.to_owned()),
            member => Ok(self.resolve_member(member, "name")?.id.clone()),
        }
    }

    /// Whether `member_id` is an admin by the admin set itself: for the whole
    /// epoch, whatever a policy's entries and roster say.
    pub fn is_founding(&self, member_id: &str) -> bool {
        self.founding.contains(member_id)
    }

    /// Whether the roster lists `member_id` with the certificate `serial`. A
    /// founding admin's key is in the admin set, and its ID is that key's, so
    /// any certificate of the mesh for it will do.
    pub fn lists(&self, member_id: &str, serial: &str) -> bool {
        self.member(member_id)
            .is_some_and(|entry| entry.cert_serial == serial || self.is_founding(member_id))
    }

    /// Whether the certificate is revoked, by member ID or serial. A founding
    /// admin's never is: only the recovery key ends its role.
    pub fn is_revoked(&self, member_id: &str, serial: &str) -> bool {
        !self.is_founding(member_id)
            && self.revoked.iter().any(|entry| {
                entry.id.as_deref() == Some(member_id)
                    || entry.cert_serial.as_deref() == Some(serial)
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
    /// The signed policy's SHA-256 over its canonical bytes, in hex, and
    /// with it what is held beside the policy, if anything: two machines that
    /// hold different entries tell each other. The signature is left out:
    /// signing one policy twice gives one digest.
    pub fn digest(&self) -> Result<String, MeshError> {
        use sha2::Digest as _;
        let mut bytes = jcs::canonicalize(&self.policy).map_err(policy_error)?;
        if !self.beside.is_empty() {
            let beside = serde_json::to_value(self.beside.unsigned()).map_err(policy_error)?;
            bytes.extend(jcs::canonicalize(&beside).map_err(policy_error)?);
        }
        Ok(sha2::Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// Where this envelope's policy says it stands, unchecked.
    pub fn standing(&self) -> Result<Standing, MeshError> {
        let policy: Policy = serde_json::from_value(self.policy.clone()).map_err(policy_error)?;
        Ok(Standing {
            rank: policy.rank(),
            digest: self.digest()?,
        })
    }

    /// The policy, if this envelope is well formed, its admin set is
    /// signed by the recovery key the pinned root certificate `root_der`
    /// names, and its signer is an admin of that set or added under it
    /// ([`super::admins`]), for `mesh_id`. Fails closed on an unknown format
    /// or algorithm. What is beside the policy is not looked at.
    pub fn verify(&self, root_der: &[u8], mesh_id: &str) -> Result<Policy, MeshError> {
        if self.format != FORMAT {
            return Err(MeshError::Policy(format!("unknown format {}", self.format)));
        }
        if self.alg != ALG {
            return Err(MeshError::Policy(format!("unknown algorithm {}", self.alg)));
        }
        let recovery = super::root::recovery_spki(root_der)?;
        let set = self.admins.verify(&recovery, mesh_id)?;
        // What has no canonical form was signed by nobody.
        jcs::canonicalize(&self.policy).map_err(policy_error)?;
        let mut policy: Policy =
            serde_json::from_value(self.policy.clone()).map_err(policy_error)?;
        let founders = Founders::of(&self.admins)?;
        let signer = founders.signer_key(&policy, &self.signer)?;
        verify_es256(&signer, &self.policy, &self.sig)?;
        if policy.mesh_id != mesh_id {
            return Err(MeshError::Policy(format!(
                "the policy is for {}, not {mesh_id}",
                policy.mesh_id
            )));
        }
        if policy.admin_epoch != set.epoch {
            return Err(MeshError::Policy(
                "the policy was signed under another admin set".into(),
            ));
        }
        let admins = founders.check(&policy, &self.signer)?;
        // Each listed once, and as a computer.
        let entries = policy.members.iter().filter(|m| admins.contains(&m.id));
        let marked = entries
            .clone()
            .filter(|m| m.admin && m.kind == MemberKind::Computer);
        if entries.count() != admins.len()
            || marked.count() != admins.len()
            || policy.members.iter().filter(|m| m.admin).count() != admins.len()
        {
            return Err(MeshError::Policy(
                "the roster's admins are not the admin set's".into(),
            ));
        }
        // Only the recovery key removes a founding admin (a new set without
        // it): no admin may lock it out by revoking it. An added one's
        // revocation, by ID, ends its role, so it is no admin here; one by
        // certificate alone would leave it half in.
        let revokes_an_admin = |revoked: &Revoked| {
            founders.names_a_founder(revoked)
                || revoked.cert_serial.as_deref().is_some_and(|serial| {
                    let mut admins = policy.members.iter().filter(|member| member.admin);
                    admins.any(|member| member.cert_serial == serial)
                })
        };
        if policy.revoked.iter().any(revokes_an_admin) {
            return Err(MeshError::Policy(FOUNDER_REVOKED.into()));
        }
        policy.founding = set.admins.iter().map(|admin| admin.id.clone()).collect();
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

/// What the signed policy grants `peer` on computer `me` at `now`, before
/// this computer's local denies: the one source of both [`authorize`] and
/// [`effective_grants`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Granted {
    Revoked,
    /// An admin: every operation.
    Everything,
    Ops(Vec<EffectiveOp>),
}

/// Add `op` in `projects` (`None`: every one) to what `ops` allow.
fn add_effective(ops: &mut Vec<EffectiveOp>, op: &str, projects: Option<&Vec<String>>) {
    match ops.iter_mut().find(|known| known.op == op) {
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
    }
}

fn granted(policy: &Policy, peer: &MemberCert, me: &str, now: i64) -> Granted {
    if policy.is_revoked(&peer.member_id, &peer.serial) {
        return Granted::Revoked;
    }
    let mut ops: Vec<EffectiveOp> = Vec::new();
    let mut add = |op: &str, projects: Option<&Vec<String>>| add_effective(&mut ops, op, projects);
    let computer = peer.kind == MemberKind::Computer;
    let Some(entry) = policy
        .member(&peer.member_id)
        .filter(|entry| policy.lists(&entry.id, &peer.serial))
    else {
        // Not in this computer's roster with this certificate: nothing. A
        // certificate alone admits no one (MESH-ISSUE.23: an admin removed
        // from the admin set may still hold the root key that issues them).
        return Granted::Ops(ops);
    };
    if entry.admin {
        return Granted::Everything;
    }
    // The P3 reads between computers (rulings 6, 12.5), whatever the grants say.
    if computer {
        for op in BASELINE_READS {
            add(op, None);
        }
    }
    for grant in &policy.grants {
        if matches_from(&grant.from, peer)
            && (grant.to == me || grant.to == ALL_COMPUTERS)
            && grant.expires_at.is_none_or(|at| now < at)
        {
            for op in &grant.ops {
                // A group operation has no project, so a grant limiting it
                // to projects (signed before `check_grant` refused one)
                // allows nothing.
                if grant.projects.is_some() && GROUP_OPS.contains(&op.as_str()) {
                    continue;
                }
                add(op, grant.projects.as_ref());
            }
        }
    }
    Granted::Ops(ops)
}

/// Whether `peer` (its certificate already verified) may call `op` on
/// `me` (a computer), for `project` where the op has one, at `now`: not
/// revoked; in the roster with the same certificate, or else only the
/// default reads (a certificate newer than this policy); and granted by the
/// policy, itself or through an action that needs it ([`IMPLIED`]),
/// without a local deny (effective = policy ∩ ¬local).
pub fn authorize(
    policy: &Policy,
    local: &LocalRestrictions,
    peer: &MemberCert,
    me: &str,
    op: &str,
    project: ProjectScope<'_>,
    now: i64,
) -> Decision {
    let granted = granted(policy, peer, me, now);
    if granted == Granted::Revoked {
        return Decision::Revoked;
    }
    let holds = |op: &str| {
        !denied_locally(local, peer, op, project)
            && match &granted {
                Granted::Revoked => false,
                Granted::Everything => true,
                Granted::Ops(ops) => ops.iter().any(|granted| {
                    granted.op == op
                        && granted
                            .projects
                            .as_ref()
                            .is_none_or(|projects| project.named_by(projects, false))
                }),
            }
    };
    // Its own grant, or that of an action that needs it ([`IMPLIED`]).
    let allowed = holds(op)
        || (!denied_locally(local, peer, op, project)
            && IMPLIED
                .iter()
                .any(|(action, reads)| reads.contains(&op) && holds(action)));
    if allowed {
        Decision::Allowed
    } else {
        Decision::NotGranted
    }
}

/// Whether a deny in this computer's `local.json` refuses `peer` the
/// operation `op` on `project` (no grant can allow it then).
pub fn denied_locally(
    local: &LocalRestrictions,
    peer: &MemberCert,
    op: &str,
    project: ProjectScope<'_>,
) -> bool {
    local.deny.iter().any(|deny| {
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
    })
}

/// Whether a refusal may name `project` to `peer` (C43): only when the
/// policy grants it something in that project, or in every project, and no
/// local deny for it names the project. A refusal never tells a member of
/// a project it could not otherwise see.
pub fn may_name_project(
    policy: &Policy,
    local: &LocalRestrictions,
    peer: &MemberCert,
    me: &str,
    project: &str,
    now: i64,
) -> bool {
    let denied = local.deny.iter().any(|deny| {
        deny.from
            .as_deref()
            .is_none_or(|from| matches_from(from, peer))
            && deny
                .projects
                .as_ref()
                .is_some_and(|projects| projects.iter().any(|p| p == project))
    });
    !denied
        && match granted(policy, peer, me, now) {
            Granted::Revoked => false,
            Granted::Everything => true,
            Granted::Ops(ops) => ops.iter().any(|granted| {
                granted
                    .projects
                    .as_ref()
                    .is_none_or(|projects| projects.iter().any(|p| p == project))
            }),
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

/// What `from` (its own certificate) may call on computer `to` by the
/// signed policy at `now`: exactly what [`authorize`] allows on a computer
/// with no local denies, as a hint for clients to grey out actions (C43).
/// The target's `local.json` may narrow it further, and the target alone
/// decides. `None` means everything (`from` is an admin); a revoked `from`
/// gets nothing, and one whose certificate the policy does not list gets
/// the default reads between computers.
pub fn effective_grants(
    policy: &Policy,
    from: &MemberCert,
    to: &str,
    now: i64,
) -> Option<Vec<EffectiveOp>> {
    match granted(policy, from, to, now) {
        Granted::Revoked => Some(Vec::new()),
        Granted::Everything => None,
        Granted::Ops(mut ops) => {
            for (action, reads) in IMPLIED {
                let Some(held) = ops.iter().find(|granted| granted.op == *action).cloned() else {
                    continue;
                };
                for read in *reads {
                    add_effective(&mut ops, read, held.projects.as_ref());
                }
            }
            Some(ops)
        }
    }
}

/// Why a grant can't be signed as given (C42): a group operation
/// ([`GROUP_OPS`]) acts on the computer, so it is never scoped by project.
pub fn check_grant(grant: &Grant) -> Result<(), MeshError> {
    // Rev 2.8.6 ruling 29: deciding joins is an admin's, never a device's.
    if (grant.from.starts_with("d-") || grant.from == ALL_DEVICES)
        && grant.ops.iter().any(|op| op == OP_MESH_JOIN)
    {
        return Err(MeshError::Policy(format!(
            "`{OP_MESH_JOIN}` is never granted to a device: only admins decide joins"
        )));
    }
    if grant.projects.is_none() {
        return Ok(());
    }
    let groups: Vec<&str> = GROUP_OPS
        .iter()
        .copied()
        .filter(|group| grant.ops.iter().any(|op| op == group))
        .collect();
    if groups.is_empty() {
        return Ok(());
    }
    Err(MeshError::Policy(format!(
        "`{}` acts on the whole machine, not inside a project, so it can't be limited \
         to projects: grant it without --projects",
        groups.join("`, `")
    )))
}

/// `grants` without what `MeshUngrant { from, to, ops?, projects? }` names
/// (Rev 2.8.4 rulings 16 and 18). Only grants from `from` to `to` are
/// touched: of each, the ops named (every op without `ops`) go. Without
/// `projects` they go from every grant, scoped or not; with `projects: []`
/// only from unscoped grants; with a list only from those projects'
/// scoping, so an unscoped grant stays whole. What is left of a grant
/// stays, split in two when only some of its ops lose some of its
/// projects; a grant left with no ops or no projects is removed.
pub fn ungrant(
    grants: &[Grant],
    from: &str,
    to: &str,
    ops: Option<&[String]>,
    projects: Option<&[String]>,
) -> Vec<Grant> {
    let mut left = Vec::with_capacity(grants.len());
    for grant in grants {
        if grant.from != from || grant.to != to {
            left.push(grant.clone());
            continue;
        }
        let (named, kept): (Vec<String>, Vec<String>) = grant
            .ops
            .iter()
            .cloned()
            .partition(|op| ops.is_none_or(|ops| ops.contains(op)));
        if named.is_empty() {
            left.push(grant.clone());
            continue;
        }
        let still_scoped = match (projects, &grant.projects) {
            (None, _) | (Some([]), None) => None,
            (Some([]), Some(_)) | (Some(_), None) => {
                left.push(grant.clone());
                continue;
            }
            (Some(names), Some(scoped)) => {
                let rest: Vec<String> = scoped
                    .iter()
                    .filter(|project| !names.contains(project))
                    .cloned()
                    .collect();
                if rest.len() == scoped.len() {
                    left.push(grant.clone());
                    continue;
                }
                Some(rest)
            }
        };
        if !kept.is_empty() {
            left.push(Grant {
                ops: kept,
                ..grant.clone()
            });
        }
        if let Some(rest) = still_scoped.filter(|rest| !rest.is_empty()) {
            left.push(Grant {
                ops: named,
                projects: Some(rest),
                ..grant.clone()
            });
        }
    }
    left
}

fn matches_from(from: &str, peer: &MemberCert) -> bool {
    from == peer.member_id
        || (from == ALL_COMPUTERS && peer.kind == MemberKind::Computer)
        || (from == ALL_DEVICES && peer.kind == MemberKind::Device)
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;

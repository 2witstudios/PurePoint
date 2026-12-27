//! `mesh_show`, `mesh_change` and `machine_change`: which machines and phones
//! belong together, what they may do, and keeping them running.
//!
//! Making a mesh, joining one, and letting in a machine, a phone or an admin
//! have no tool: `operations.rs` says why.

use std::collections::BTreeMap;

use pu_core::mesh::policy::Grant;
use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{Request, Response};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, IdKind, Outcome, Session};
use crate::ops::agent::unexpected;
use crate::ops::mesh::{grants, waiting};
use crate::{Daemon, Route};

fn here(session: &Session) -> Daemon {
    Route::here(&session.shared.socket).daemon()
}

/// Unix seconds, as the other tools write a time.
fn iso(at: i64) -> Option<String> {
    let at = chrono::DateTime::from_timestamp(at, 0)?;
    Some(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// Show the mesh.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Show {}

pub async fn show(session: Session, _: Show) -> Outcome {
    let daemon = here(&session);
    let (status, pending, peers, phones) = tokio::join!(
        daemon.ask(&Request::MeshStatus),
        daemon.ask(&Request::MeshPending),
        daemon.ask(&Request::MeshPeers),
        daemon.ask(&Request::PushDevices),
    );
    let mut value = json!({});
    if let Response::PushDevices { devices } = phones? {
        let row = |one: &pu_core::protocol::PushDeviceSummary| json!({"id": one.device_id, "name": one.label, "last_notification": one.last_result});
        value["phones_notified_from_here"] = devices.iter().map(row).collect();
    }
    let Response::MeshResult {
        mesh,
        policy,
        hub,
        joining,
        policy_conflict,
        admins,
        ..
    } = status?
    else {
        return Ok(value);
    };
    if let Some(joining) = joining {
        value["joining"] = json!({"code": joining.fingerprint, "problem": joining.message});
    }
    let (Some(mesh), Some(policy)) = (mesh, policy) else {
        value["mesh"] = Value::Null;
        return Ok(value);
    };
    let names: BTreeMap<&str, &str> = (policy.members.iter())
        .map(|member| (member.id.as_str(), member.name.as_str()))
        .collect();
    let name = |id: &str| names.get(id).map_or(id, |name| name).to_owned();
    let is_admin = |id: &str, signed: bool| match &admins {
        Some(admins) => admins.iter().any(|admin| admin.member_id == id),
        None => signed,
    };
    let addresses: BTreeMap<_, _> = match peers? {
        Response::MeshPeersResult { peers } => peers
            .into_iter()
            .map(|peer| (peer.member_id, peer.addresses))
            .collect(),
        _ => BTreeMap::new(),
    };
    value["mesh"] = json!(mesh.name);
    value["members"] = (policy.members.iter())
        .map(|member| {
            let mut row = json!({"name": member.name, "id": member.id, "is": member.kind});
            if is_admin(&member.id, member.admin) {
                row["admin"] = json!(true);
            }
            if member.id == mesh.member_id {
                row["this_machine"] = json!(true);
            }
            if let Some(addresses) = addresses.get(&member.id) {
                row["addresses"] = json!(addresses);
            }
            row
        })
        .collect();
    value["grants"] = (policy.grants.iter())
        .map(|grant| {
            let mut row = json!({"from": name(&grant.from), "to": name(&grant.to),
                "operations": grant.ops});
            if let Some(projects) = &grant.projects {
                row["projects"] = json!(projects);
            }
            if let Some(until) = grant.expires_at {
                row["until"] = json!(iso(until));
            }
            row
        })
        .collect();
    if let Some(hub) = hub {
        let linked = hub.is_hub || hub.linked;
        value["hub"] = json!({"name": name(&hub.member_id), "linked": linked});
    }
    if let Some(conflict) = policy_conflict {
        value["problem"] = json!(conflict.message);
    }
    if let Response::MeshPendingResult { pending } = pending?
        && !pending.is_empty()
    {
        let row = |one: &pu_core::protocol::PendingMember| {
            json!({"name": one.name, "is": one.kind, "code": one.fingerprint,
                "id": one.member_id, "until": iso(one.expires_at)})
        };
        value["waiting_to_join"] = pending.iter().map(row).collect();
    }
    Ok(value)
}

/// Change the mesh.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// Whom it is about: a name or ID from mesh_show. For `refuse` also the
    /// code it shows.
    member: Option<String>,
    /// For `rename`.
    name: Option<String>,
    /// For `grant` and `ungrant`: who may do it. Also `*computers` or
    /// `*devices`.
    from: Option<String>,
    /// And on which machine. Also `*computers`.
    to: Option<String>,
    /// For `grant`: `view`, `control` or `manage`, each with what comes
    /// before it.
    level: Option<Level>,
    /// For `grant` and `ungrant`: single operations, as mesh_show names them.
    /// Default for `ungrant`: all.
    operations: Option<Vec<String>>,
    /// For `grant` and `ungrant`: only in these projects.
    projects: Option<Vec<String>>,
    /// For `hub` and `add_address`: `host` or `host:port`.
    addresses: Option<Vec<String>>,
    /// For `invite`: a phone or tablet, not a computer.
    #[serde(default)]
    phone: bool,
    /// For `leave`, on an admin: also forget the mesh's key. If no other
    /// admin has it, only the person's recovery key brings it back.
    #[serde(default)]
    forget_key: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Get a code for a new machine, or a phone's. An admin still has to let
    /// it in.
    Invite,
    /// Turn away one that waits to join.
    Refuse,
    Rename,
    /// Remove a member for good. It has to be invited again to come back.
    Remove,
    /// End a member's admin role. It stays in the mesh.
    StopAdmin,
    Grant,
    Ungrant,
    /// Make `member` the machine the others reach each other through.
    Hub,
    NoHub,
    /// Keep an address to reach a member at, on this machine.
    AddAddress,
    ForgetAddresses,
    /// Take this machine out of the mesh.
    Leave,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Level {
    View,
    Control,
    Manage,
}

impl Level {
    /// As [`pu_core::mesh::policy::presets`] calls it.
    fn preset(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
            Self::Manage => "manage",
        }
    }
}

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

fn need<T>(value: Option<T>, field: &str) -> Result<T, Failure> {
    let missing = || {
        wrong(
            format!("this action takes `{field}`"),
            "Add it and call again.",
        )
    };
    value.ok_or_else(missing)
}

impl Change {
    /// What was given that the action has no place for. Left unsaid, a grant
    /// could turn out wider than was meant.
    fn stray(&self) -> Option<&'static str> {
        use Action::*;
        let about_one = &[
            Refuse,
            Rename,
            Remove,
            StopAdmin,
            Hub,
            AddAddress,
            ForgetAddresses,
        ][..];
        let fields: [(&str, bool, &[Action]); 10] = [
            ("member", self.member.is_some(), about_one),
            ("name", self.name.is_some(), &[Rename]),
            ("from", self.from.is_some(), &[Grant, Ungrant]),
            ("to", self.to.is_some(), &[Grant, Ungrant]),
            ("level", self.level.is_some(), &[Grant]),
            ("operations", self.operations.is_some(), &[Grant, Ungrant]),
            ("projects", self.projects.is_some(), &[Grant, Ungrant]),
            ("addresses", self.addresses.is_some(), &[Hub, AddAddress]),
            ("phone", self.phone, &[Invite]),
            ("forget_key", self.forget_key, &[Leave]),
        ];
        let mut stray =
            (fields.iter()).filter(|(_, given, of)| *given && !of.contains(&self.action));
        stray.next().map(|(name, ..)| *name)
    }
}

pub async fn change(session: Session, args: Change) -> Outcome {
    if let Some(field) = args.stray() {
        return Err(wrong(
            format!("`{field}` doesn't go with this action"),
            "Leave it out.",
        ));
    }
    let daemon = here(&session);
    let member = args.member;
    let requests = match args.action {
        Action::Invite => {
            let r#for = match args.phone {
                true => MemberKind::Device,
                false => MemberKind::Computer,
            };
            return match daemon.ask(&Request::MeshInvite { r#for }).await? {
                Response::MeshInviteResult {
                    payload,
                    expires_at,
                } => {
                    let next = match args.phone {
                        true => {
                            "Show the person `code` as a QR code to scan with PurePoint on the phone. Then an admin lets it in, in PurePoint."
                        }
                        false => {
                            "On the new machine, `pu mesh join <code>`. Then an admin lets it in, in PurePoint."
                        }
                    };
                    Ok(json!({"code": payload, "until": iso(expires_at), "next": next}))
                }
                other => Err(unexpected("inviting", &other).into()),
            };
        }
        Action::Refuse => {
            let named = need(member, "member")?;
            let member = match daemon.ask(&Request::MeshPending).await? {
                Response::MeshPendingResult { pending } => {
                    waiting(&pending, named).map_err(|why| wrong(why, "mesh_show has the IDs."))?
                }
                other => return Err(unexpected("who waits", &other).into()),
            };
            vec![Request::MeshRefuse { member }]
        }
        Action::Rename => vec![Request::MeshRename {
            member: need(member, "member")?,
            name: need(args.name, "name")?.trim().to_owned(),
        }],
        Action::Remove => vec![Request::MeshRevoke {
            member: need(member, "member")?,
            reason: None,
            recovery_key: None,
            keep: Vec::new(),
            drop: Vec::new(),
        }],
        Action::StopAdmin => vec![Request::MeshStopAdmin {
            member: need(member, "member")?,
        }],
        Action::Grant => {
            if args.level.is_none() && args.operations.is_none() {
                return Err(need::<()>(None, "level").unwrap_err());
            }
            let wanted = Grant {
                from: need(args.from, "from")?,
                to: need(args.to, "to")?,
                ops: args.operations.unwrap_or_default(),
                projects: args.projects,
                expires_at: None,
            };
            let (grants, whole) = grants(wanted, args.level.map(Level::preset));
            if !whole.is_empty() {
                session.note(&format!(
                    "{} act on the whole machine, so they were granted for all projects",
                    whole.join(", ")
                ));
            }
            let grant = |grant| Request::MeshGrant { grant };
            grants.into_iter().map(grant).collect()
        }
        Action::Ungrant => vec![Request::MeshUngrant {
            from: need(args.from, "from")?,
            to: need(args.to, "to")?,
            ops: args.operations,
            projects: args.projects,
            exact: None,
        }],
        Action::Hub => vec![Request::MeshHubSet {
            member: Some(need(member, "member")?),
            addresses: args.addresses.unwrap_or_default(),
        }],
        Action::NoHub => vec![Request::MeshHubSet {
            member: None,
            addresses: Vec::new(),
        }],
        Action::AddAddress => {
            let member = need(member, "member")?;
            let addresses = need(args.addresses, "addresses")?;
            let add = |address| Request::MeshPeerAdd {
                member: member.clone(),
                address,
            };
            addresses.into_iter().map(add).collect()
        }
        Action::ForgetAddresses => vec![Request::MeshPeerRemove {
            member: need(member, "member")?,
        }],
        Action::Leave => vec![Request::MeshLeave {
            forget_root: args.forget_key,
        }],
    };
    for request in &requests {
        match daemon.ask(request).await? {
            Response::Ok
            | Response::MeshResult { .. }
            | Response::MeshPolicyResult { .. }
            | Response::MeshPendingResult { .. }
            | Response::MeshPeersResult { .. } => {}
            other => return Err(unexpected("changing the mesh", &other).into()),
        }
    }
    Ok(json!({"state": "done"}))
}

/// Look after a machine.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Machine {
    action: Care,
    /// The machine's name. For all actions but the last three.
    machine: Option<String>,
    /// For `update`: which version. Default: the newest.
    version: Option<String>,
    /// For the phone's: its `id` under `phones_notified_from_here` in
    /// mesh_show.
    phone: Option<String>,
    /// For `settle_agent`: agent ID.
    agent: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Care {
    /// Restart PurePoint there. Its agents stop. Chats can be resumed; plain
    /// terminals, and agents with no session to go back to, can't.
    Restart,
    /// Install a release of PurePoint there, then restart it.
    Update,
    /// See how the last update goes.
    UpdateStatus,
    /// Turn on a machine that sleeps.
    Wake,
    /// Send a phone a test notification.
    TestPhone,
    /// Send a phone no more notifications from here.
    RemovePhone,
    /// Look again whether an agent is gone whose end PurePoint couldn't make
    /// sure of.
    SettleAgent,
}

pub async fn care(session: Session, args: Machine) -> Outcome {
    let takes = match args.action {
        Care::TestPhone | Care::RemovePhone => "phone",
        Care::SettleAgent => "agent",
        _ => "machine",
    };
    let version = args.version.is_some() && args.action != Care::Update;
    let given = [
        ("machine", args.machine.is_some() && takes != "machine"),
        ("phone", args.phone.is_some() && takes != "phone"),
        ("agent", args.agent.is_some() && takes != "agent"),
        ("version", version),
    ];
    if let Some((field, _)) = given.iter().find(|(_, stray)| *stray) {
        return Err(wrong(
            format!("`{field}` doesn't go with this action"),
            "Leave it out.",
        ));
    }
    let daemon = here(&session);
    let request = match args.action {
        Care::SettleAgent => {
            let agent = need(args.agent, "agent")?;
            let found = session.find(&agent, IdKind::Agent, None, true).await?;
            let request = Request::RecoverRun {
                agent_id: found.id.clone(),
                mark_interrupted: false,
            };
            return match found.daemon().ask(&request).await? {
                Response::RecoverRunResult { runs, .. } => {
                    Ok(json!({"id": found.address(), "runs": runs}))
                }
                other => Err(unexpected("settling an agent", &other).into()),
            };
        }
        Care::TestPhone => Request::PushTest {
            device_id: need(args.phone, "phone")?,
        },
        Care::RemovePhone => Request::PushUnregister {
            device_id: need(args.phone, "phone")?,
        },
        Care::Restart => Request::MeshRestart {
            member: need(args.machine, "machine")?,
        },
        Care::Update => Request::MeshUpdate {
            member: need(args.machine, "machine")?,
            version: args.version,
        },
        Care::UpdateStatus => Request::MeshUpdateStatus {
            member: need(args.machine, "machine")?,
        },
        Care::Wake => Request::MeshWake {
            member: need(args.machine, "machine")?,
            via: None,
        },
    };
    match daemon.ask(&request).await? {
        // The phones that are left.
        Response::PushDevices { .. } => Ok(json!({"state": "done"})),
        Response::PushTestResult { result, reason } => {
            Ok(json!({"state": result, "problem": reason}))
        }
        Response::MeshAdminResult { .. } => {
            let (state, next) = match args.action {
                Care::Wake => (
                    "waking",
                    "It can take a minute. machine_list shows it once it is there.",
                ),
                _ => ("restarting", "machine_list shows it once it is back."),
            };
            Ok(json!({"state": state, "next": next}))
        }
        Response::UpdateStatus { update, .. } => Ok(match update {
            Some(update) => {
                let mut value = json!({"state": update.phase, "from": update.from_version,
                    "to": update.to_version, "problem": update.message});
                if !update.phase.is_over() {
                    value["next"] = json!("Look again in a minute with `update_status`.");
                }
                value
            }
            None if args.action == Care::Update => json!({"state": "started",
                "next": "It is too old to say how it goes. machine_list shows its version in a few minutes."}),
            None => json!({"state": "never_updated"}),
        }),
        other => Err(unexpected("looking after a machine", &other).into()),
    }
}

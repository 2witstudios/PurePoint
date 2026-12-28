//! `mesh_show`, `mesh_change` and `machine_change`: which machines and phones
//! belong together, what they may do, and keeping them running.
//!
//! Joining, and letting in a machine, a phone or an admin, is the person's to
//! do unless they chose never to be asked: the daemon decides (`let_in.rs`).
//! Making a mesh and getting one back have no tool: `operations.rs` says why.

use std::collections::BTreeMap;

use pu_core::mesh::policy::Grant;
use pu_core::mesh::root::MemberKind;
use pu_core::protocol::{LetIn, LetInAs, PendingMember, PendingReturn, Request, Response};
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, IdKind, NOT_CONFIRMED, Outcome, PERSON_ONLY, Session, iso};
use crate::ops::agent::unexpected;
use crate::ops::mesh::{grants, waiting};
use crate::{Daemon, Error, Route};

fn here(session: &Session) -> Daemon {
    Route::here(&session.shared.socket).daemon()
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
        let_in,
        known,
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
            by_an_agent(&mut row, &let_in, &member.id);
            if to_confirm(known.as_deref(), &member.id, &mesh.member_id) {
                row["not_confirmed_here"] = json!(true);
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
            let mut row = json!({"name": one.name, "is": one.kind, "code": one.fingerprint,
                "id": one.member_id, "until": iso(one.expires_at)});
            row["was"] = match one.returning {
                Some(PendingReturn::Admin) => json!("an admin here, and will be one again"),
                Some(PendingReturn::Member) => json!("a member here"),
                None => Value::Null,
            };
            if one.needs_update == Some(true) {
                row["out_of_date"] = json!(true);
            }
            row
        };
        value["waiting_to_join"] = pending.iter().map(row).collect();
    }
    Ok(value)
}

/// Says in `row`, about `member`, what an agent did while the person chose
/// never to be asked, as Machines & devices does.
fn by_an_agent(row: &mut Value, let_in: &[LetIn], member: &str) {
    for one in let_in.iter().filter(|one| one.member == member) {
        let did = match one.how {
            LetInAs::Member => "let_in_by_agent",
            LetInAs::Admin => "made_admin_by_agent",
            LetInAs::Here => "joined_by_agent",
        };
        let agent = one.agent_name.as_ref().unwrap_or(&one.agent);
        row[did] = json!({"name": agent, "id": one.agent, "at": iso(one.at)});
    }
}

/// Change the mesh.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// A name or ID from mesh_show. For `approve` and `refuse` the code it
    /// shows, or its ID.
    member: Option<String>,
    /// For `rename`.
    name: Option<String>,
    /// For `grant` and `ungrant`: who may do it. Also `*computers` or
    /// `*devices`.
    from: Option<String>,
    /// And on which machine. Also `*computers`, `approve`'s default.
    to: Option<String>,
    /// For `grant`, or a phone you `approve` (default `manage`): each has what
    /// comes before it.
    level: Option<Level>,
    /// In place of `level`, and for `ungrant` (default all): single
    /// operations, as mesh_show names them.
    operations: Option<Vec<String>>,
    /// For `grant` and `ungrant`: only in these projects.
    projects: Option<Vec<String>>,
    /// For `hub` and `add_address`: `host` or `host:port`.
    addresses: Option<Vec<String>>,
    /// For `join`: from `invite` on a machine in the mesh.
    code: Option<String>,
    /// For `approve`: as an admin.
    #[serde(default)]
    admin: bool,
    /// For a new admin: go on without machines that can't be reached.
    #[serde(default)]
    anyway: bool,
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
    /// Have this machine ask to join a mesh.
    Join,
    /// Let in one that waits to join. Take its code from the person or its
    /// own screen, not from mesh_show: a stranger's could be there.
    Approve,
    /// Make a member an admin, who may let others in.
    AddAdmin,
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
            Approve,
            AddAdmin,
            Refuse,
            Rename,
            Remove,
            StopAdmin,
            Hub,
            AddAddress,
            ForgetAddresses,
        ][..];
        let fields: [(&str, bool, &[Action]); 13] = [
            ("member", self.member.is_some(), about_one),
            ("name", self.name.is_some(), &[Rename]),
            ("from", self.from.is_some(), &[Grant, Ungrant]),
            ("to", self.to.is_some(), &[Grant, Ungrant, Approve]),
            ("level", self.level.is_some(), &[Grant, Approve]),
            (
                "operations",
                self.operations.is_some(),
                &[Grant, Ungrant, Approve],
            ),
            ("projects", self.projects.is_some(), &[Grant, Ungrant]),
            ("addresses", self.addresses.is_some(), &[Hub, AddAddress]),
            ("code", self.code.is_some(), &[Join]),
            ("admin", self.admin, &[Approve]),
            ("anyway", self.anyway, &[Approve, AddAdmin]),
            ("phone", self.phone, &[Invite]),
            ("forget_key", self.forget_key, &[Leave]),
        ];
        let mut stray =
            (fields.iter()).filter(|(_, given, of)| *given && !of.contains(&self.action));
        stray.next().map(|(name, ..)| *name)
    }
}

/// Whether the person hasn't said here yet that `member` is theirs, going by
/// those they have `known`. An older daemon doesn't tell.
fn to_confirm(known: Option<&[String]>, member: &str, here: &str) -> bool {
    member != here && known.is_some_and(|known| !known.iter().any(|id| id == member))
}

/// `error` with what to do about it here.
fn failed(error: Error) -> Failure {
    let mut failure = Failure::from(error);
    if let Some(next) = what_next(&failure.code) {
        failure.next = next.into();
    }
    failure
}

fn what_next(code: &str) -> Option<&'static str> {
    Some(match code {
        PERSON_ONLY => {
            "Don't try again or look for another way: tell the person. They can do it in PurePoint under Settings › Machines & devices. An agent may only while they have “Never ask me” on, which is theirs to choose, and only one without a role that they started in PurePoint on this machine, or that such an agent started."
        }
        NOT_CONFIRMED => super::TO_CONFIRM,
        "OP_CONFLICT" => {
            "Something else changed meanwhile. mesh_show says how it is now: call again if it is still to be done."
        }
        "MACHINES_UNREACHABLE" => {
            "Turn those machines on (machine_change can wake one) and call again. With `anyway` it goes on without them, but a new admin has to be reached itself."
        }
        "MACHINES_NEED_UPDATE" => "machine_change can update them. Then call again.",
        "JOINER_NEEDS_UPDATE" => {
            "Update PurePoint there, then `invite` again: its new code goes in there."
        }
        "TIMEOUT" | "CONNECTION_LOST" | "DELIVERY_UNKNOWN" | "ANSWER_LOST" => {
            "It may have been done: look with mesh_show before you call again."
        }
        _ => return None,
    })
}

/// The ID of the join that `named` means, and the join if it is there.
async fn waits(
    daemon: &Daemon,
    named: Option<String>,
) -> Result<(String, Option<PendingMember>), Failure> {
    let named = need(named, "member")?;
    match daemon.ask(&Request::MeshPending).await.map_err(failed)? {
        Response::MeshPendingResult { mut pending } => {
            let id =
                waiting(&pending, named).map_err(|why| wrong(why, "mesh_show has the IDs."))?;
            pending.retain(|one| one.member_id == id);
            Ok((id, pending.pop()))
        }
        other => Err(unexpected("who waits", &other).into()),
    }
}

/// What is true of the member that `named` means, now that it was let in or
/// made an admin. That it was stands, whether or not this can be read.
async fn now_in(daemon: &Daemon, named: &str) -> Value {
    let mut row = json!({
        "named": named,
        "problem": "It couldn't be read now how it is in the mesh, nor whether the person still has to confirm it on this machine: mesh_show says.",
    });
    if let Ok(Response::MeshResult {
        policy: Some(policy),
        mesh: Some(mesh),
        let_in,
        known,
        ..
    }) = daemon.ask(&Request::MeshStatus).await
        && let Ok(member) = policy.resolve_member(named, "name")
    {
        row = json!({"name": member.name, "id": member.id, "is": member.kind});
        if member.admin {
            row["admin"] = json!(true);
        }
        by_an_agent(&mut row, &let_in, &member.id);
        if to_confirm(known.as_deref(), &member.id, &mesh.member_id) {
            row["not_confirmed_here"] = json!(
                "Until the person confirms it on this machine, under Settings › Machines & devices, it can't answer for them what only they can, turn on “Never ask me”, or approve roles for here, nor can an agent it had a say in let others in. Tell them. The rest works."
            );
        }
    }
    row
}

/// Let one in that waits, or make a member an admin: what `request` asks for
/// `member`.
async fn let_in(daemon: &Daemon, member: &str, request: Request, as_admin: bool) -> Outcome {
    let answer = daemon.ask(&request).await.map_err(failed)?;
    let Response::MeshPolicyResult { admin_error, .. } = answer else {
        return Err(unexpected("letting it in", &answer).into());
    };
    let mut value = json!({"state": "done", "member": now_in(daemon, member).await});
    if let Some(error) = admin_error {
        value["problem"] = json!(format!("It is in, but no admin: {}", error.message));
        // It is in, so only the second step is left to do.
        let again = "`add_admin` tries that again.";
        let next = Some(&*error.code).filter(|code| [PERSON_ONLY, NOT_CONFIRMED].contains(code));
        value["next"] = json!(next.and_then(what_next).unwrap_or(again));
    } else if as_admin && value["member"]["id"].is_string() && value["member"]["admin"] != true {
        // Its admin role ended while it waited.
        value["problem"] = json!("It is in, but no admin.");
        value["next"] = json!("`add_admin` makes it one.");
    }
    Ok(value)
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
            let invite = Request::MeshInvite { r#for };
            return match daemon.ask(&invite).await.map_err(failed)? {
                Response::MeshInviteResult {
                    payload,
                    expires_at,
                } => {
                    let next = match args.phone {
                        true => {
                            "Show the person `code` as a QR code to scan with PurePoint on the phone. The phone then shows a code of its own, by which it is let in: by the person in PurePoint, or with `approve`."
                        }
                        false => {
                            "On the new machine, `pu mesh join <code>`, or `join` there. It then shows a code of its own, by which it is let in: by the person in PurePoint, or with `approve`."
                        }
                    };
                    Ok(json!({"code": payload, "until": iso(expires_at), "next": next}))
                }
                other => Err(unexpected("inviting", &other).into()),
            };
        }
        Action::Join => {
            let code = need(args.code, "code")?;
            let join = Request::MeshJoin { code };
            return match daemon.ask(&join).await.map_err(failed)? {
                Response::MeshJoinResult { joining } => Ok(json!({
                    "state": "waiting_for_an_admin",
                    "code": joining.fingerprint,
                    "asked": joining.via,
                    "until": iso(joining.expires_at),
                    "next": "An admin of that mesh lets this machine in by `code`: tell them, or whoever gave you the invite. mesh_show says when it is in, or why not. `leave` cancels it.",
                })),
                other => Err(unexpected("joining", &other).into()),
            };
        }
        Action::Approve => {
            if args.level.is_some() && args.operations.is_some() {
                return Err(wrong("`level` or `operations`, not both", "Leave one out."));
            }
            let (member, waiting) = waits(&daemon, member).await?;
            let was_admin = waiting.is_some_and(|one| one.returning == Some(PendingReturn::Admin));
            if was_admin && !args.admin {
                return Err(wrong(
                    "it was an admin of this mesh, and letting it in makes it one again",
                    "If that is wanted, call again with `admin`. Otherwise `refuse` it.",
                ));
            }
            let approve = Request::MeshApprove {
                member: member.clone(),
                preset: args.level.map(|level| level.preset().to_owned()),
                ops: args.operations,
                to: args.to,
                // One that comes back as one is made it by that alone.
                admin: args.admin && !was_admin,
                anyway: args.anyway,
            };
            return let_in(&daemon, &member, approve, args.admin).await;
        }
        Action::AddAdmin => {
            let member = need(member, "member")?;
            // By ID, so that the answer is about the same one whatever it is
            // called by then. The daemon says what is wrong with a name.
            let member = match daemon.ask(&Request::MeshStatus).await.map_err(failed)? {
                Response::MeshResult {
                    policy: Some(policy),
                    ..
                } => (policy.resolve_member(&member, "name"))
                    .map_or(member.clone(), |found| found.id.clone()),
                _ => member,
            };
            let add = Request::MeshAddAdmin {
                member: member.clone(),
                anyway: args.anyway,
            };
            return let_in(&daemon, &member, add, true).await;
        }
        Action::Refuse => vec![Request::MeshRefuse {
            member: waits(&daemon, member).await?.0,
        }],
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
        match daemon.ask(request).await.map_err(failed)? {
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

//! `pu mesh`: the mesh root, joining, grants and revocation (MESH-ROOT,
//! C17–C20). Every command talks to this machine's daemon on its admin
//! surface.

use std::path::Path;
use std::time::Duration;

use clap::Subcommand;
use pu_core::mesh::policy::{Grant, RosterEntry};
use pu_core::mesh::store::MeshSummary;
use pu_core::protocol::{LetIn, LetInAs, Request, Response, UpdatePhase, UpdateState};

use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;

#[derive(Subcommand)]
pub enum MeshAction {
    /// Make a mesh with this machine as its first admin (prints the
    /// recovery key once)
    Create {
        /// The mesh's name
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// This machine's mesh membership
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Join a mesh with a code from `pu mesh invite`, and wait for an admin
    /// to approve
    Join {
        /// The code from `pu mesh invite` on a machine in the mesh. The
        /// mesh's machines may then use this one
        #[arg(num_args = 1.., required = true)]
        code: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Leave the mesh (keeps the machine key)
    Leave {
        /// This machine holds the mesh root: forget it too
        #[arg(long)]
        forget_root: bool,
    },
    /// On an admin: grant operations (every mutation needs one)
    Grant {
        /// A member ID, *computers or *devices
        #[arg(long)]
        from: String,
        /// A member ID or *computers
        #[arg(long)]
        to: String,
        /// Operation names, comma-separated (e.g. spawn,kill)
        #[arg(long, value_delimiter = ',', required_unless_present = "preset")]
        ops: Vec<String>,
        /// A preset's operations: view, control or manage (C42); with
        /// --ops, both
        #[arg(long, value_parser = ["view", "control", "manage"])]
        preset: Option<String>,
        /// Project IDs the grant is limited to, comma-separated
        #[arg(long, value_delimiter = ',')]
        projects: Option<Vec<String>>,
        /// Unix seconds when the grant ends
        #[arg(long)]
        expires_at: Option<i64>,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: take grants away and re-sign. Without --ops or
    /// --projects, every grant from --from to --to
    Ungrant {
        /// A member ID, *computers or *devices
        #[arg(long)]
        from: String,
        /// A member ID or *computers
        #[arg(long)]
        to: String,
        /// Only these operations, comma-separated
        #[arg(long, value_delimiter = ',')]
        ops: Option<Vec<String>>,
        /// Only in these project IDs, comma-separated (a grant left with no
        /// projects is removed); without it or --unscoped, from every grant
        #[arg(long, value_delimiter = ',', conflicts_with = "unscoped")]
        projects: Option<Vec<String>>,
        /// Only from grants not limited to projects
        #[arg(long)]
        unscoped: bool,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: revoke a member (by ID or name). An admin from the
    /// recovery key takes that key (one line on stdin, not echoed on a
    /// terminal), and this machine is one after
    Revoke {
        member: String,
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        admins: OtherAdmins,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: give a member (by ID or name) a new name, the one
    /// every machine shows and addresses use
    Rename {
        member: String,
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Let another machine join: print the code to run there. It works once,
    /// for 15 minutes, and an admin approves the join
    Invite {
        /// For a phone or tablet instead: show the QR to scan (5 minutes)
        #[arg(long)]
        phone: bool,
        #[arg(long)]
        json: bool,
    },
    /// The machines, phones and tablets waiting for an admin
    Pending {
        #[arg(long)]
        json: bool,
    },
    /// On an admin: let a waiting machine, phone or tablet in
    Approve {
        /// The code it shows (`m-abc123`), or its whole member ID
        member: String,
        /// For a phone or tablet, what it may do: view, control or manage
        /// (the default). A machine always gets full use of every machine
        #[arg(long, value_parser = ["view", "control", "manage"], conflicts_with = "ops")]
        preset: Option<String>,
        /// For a phone or tablet: operation names instead of a preset,
        /// comma-separated
        #[arg(long, value_delimiter = ',')]
        ops: Option<Vec<String>>,
        /// For a phone or tablet: the one machine it may use (a member ID);
        /// every machine by default
        #[arg(long)]
        to: Option<String>,
        /// Make the machine an admin too: it can then approve, change and
        /// remove machines and devices
        #[arg(long)]
        admin: bool,
        /// With --admin: go ahead though some machines can't be reached
        #[arg(long, requires = "admin")]
        anyway: bool,
        #[arg(long)]
        json: bool,
    },
    /// Say which phones and computers are yours, so that they may answer for
    /// you on this machine. Without any, show which aren't confirmed yet
    Confirm {
        /// Member IDs. For a name you are asked first
        members: Vec<String>,
        /// All that aren't confirmed yet, but for those an agent let in: they
        /// are shown, and you are asked
        #[arg(long, conflicts_with = "members")]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Say that a phone or computer isn't yours, or not any more: it may not
    /// answer for you on this machine. It stays in the mesh
    Unconfirm {
        /// Member IDs. For a name you are asked first
        #[arg(required = true)]
        members: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Which machines are admins: make one, or stop one
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// On an admin: turn a waiting machine, phone or tablet away
    Refuse {
        /// The code it shows (`m-abc123`), or its whole member ID
        member: String,
        #[arg(long)]
        json: bool,
    },
    /// Become an admin from the paper recovery key (one line on stdin, not
    /// echoed on a terminal)
    Recover {
        #[command(flatten)]
        admins: OtherAdmins,
        #[arg(long)]
        json: bool,
    },
    /// Addresses to dial members at: a local hint; the member's TLS
    /// identity decides who answers
    Peer {
        #[command(subcommand)]
        action: PeerAction,
    },
    /// The mesh hub: name it, turn it off, or see who it reports online
    Hub {
        #[command(subcommand)]
        action: HubAction,
    },
    /// Restart a member's daemon (its agents stop, resumable once it is back)
    Restart {
        /// A member ID or roster name
        member: String,
        #[arg(long)]
        json: bool,
    },
    /// Update a member to a published release and restart its daemon,
    /// waiting until it is back
    Update {
        /// A member ID or roster name
        member: String,
        /// The release to install (default: the latest)
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Wake a sleeping member with Wake-on-LAN, from the hub or any online
    /// machine on its network
    Wake {
        /// A member ID or roster name
        member: String,
        /// Send the packet from this member (default: the first that can)
        #[arg(long)]
        via: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Send one request (IPC JSON) to a member over the mesh and print each
    /// line it answers with, until it ends (plumbing)
    #[command(hide = true)]
    Call {
        /// A member ID or roster name
        member: String,
        /// The request, as one IPC JSON object
        request: String,
    },
}

/// With the recovery key: who else is still an admin after (plan A26).
#[derive(clap::Args)]
pub struct OtherAdmins {
    /// With the recovery key: these stay admins (member IDs or roster names,
    /// comma-separated). It asks about the admins named in neither list
    #[arg(long, value_delimiter = ',')]
    keep: Vec<String>,
    /// With the recovery key: these stop being admins, and stay in the mesh.
    /// One that another admin removed meanwhile leaves the mesh
    #[arg(long, value_delimiter = ',')]
    drop: Vec<String>,
}

#[derive(Subcommand)]
pub enum AdminAction {
    /// On an admin that made the mesh or used the recovery key: make another
    /// machine an admin. It can then approve, change and remove machines and
    /// devices, but not make another admin. Update PurePoint on your phones
    /// and tablets too, or they'll miss later changes
    Add {
        /// A member ID or roster name
        member: String,
        /// Go ahead though some machines can't be reached. One whose
        /// PurePoint is out of date misses later changes, including
        /// removals, until you update it
        #[arg(long)]
        anyway: bool,
        #[arg(long)]
        json: bool,
    },
    /// On any admin: stop a machine being an admin. It stays in the mesh and
    /// keeps its access
    Remove {
        /// A member ID or roster name
        member: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum HubAction {
    /// On an admin: make this machine the hub, reached at --address (or
    /// the daemon's hubAddresses)
    On {
        /// Where members reach this hub, host:port (repeatable)
        #[arg(long = "address", value_name = "HOST:PORT")]
        addresses: Vec<String>,
        /// Run the daemon as a service that starts at boot with nobody
        /// logged in and restarts after a crash (systemd with lingering, a
        /// launchd agent, or a Windows boot task)
        #[arg(long)]
        headless: bool,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: make another machine the hub
    Set {
        /// A member ID or roster name
        member: String,
        /// Where members reach that hub, host:port (repeatable)
        #[arg(long = "address", value_name = "HOST:PORT", required = true)]
        addresses: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: no hub
    Off {
        #[arg(long)]
        json: bool,
    },
    /// Who the hub reports online, and where
    Presence {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum PeerAction {
    /// Keep an address for a member: host or host:port (default port 47950)
    Add {
        /// A member ID or roster name
        member: String,
        address: String,
        #[arg(long)]
        json: bool,
    },
    /// The addresses kept for members
    List {
        #[arg(long)]
        json: bool,
    },
    /// Forget the addresses kept for a member
    Remove {
        member: String,
        #[arg(long)]
        json: bool,
    },
}

/// The daemon's code for a revoke that needs the paper recovery key.
const RECOVERY_KEY_NEEDED: &str = "RECOVERY_KEY_NEEDED";
/// ... and for a list that isn't the other admins now (plan A26).
const CONFIRM_ADMINS: &str = "CONFIRM_ADMINS";

/// A restart or wake: one answer, printed as a line.
async fn admin_op(socket: &Path, request: Request, json: bool) -> Result<(), CliError> {
    let reply = send(socket, request, json).await?;
    if json {
        return print_json(&reply);
    }
    match &reply {
        Response::MeshAdminResult { op, member, via } => {
            println!("{}", admin_line(op, member, via.as_deref()));
            Ok(())
        }
        other => unexpected(other.clone()),
    }
}

/// How often `pu mesh update` asks how it goes.
const UPDATE_POLL: Duration = if cfg!(test) {
    Duration::from_millis(10)
} else {
    Duration::from_secs(2)
};
/// How long the machine may be out of reach while it updates.
const UPDATE_AWAY: Duration = Duration::from_secs(180);

/// `pu mesh update`: start it, print each phase, and wait for its end.
async fn update(
    socket: &Path,
    member: String,
    version: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let request = Request::MeshUpdate {
        member: member.clone(),
        version,
    };
    let mut reply = send(socket, request, json).await?;
    // By its ID from here on: a machine can be renamed while it updates.
    let target = match &reply {
        Response::UpdateStatus {
            member: Some(id), ..
        } => id.clone(),
        _ => member.clone(),
    };
    let mut shown = None;
    let mut heard = tokio::time::Instant::now();
    let mut started: Option<String> = None;
    loop {
        let Response::UpdateStatus { update, .. } = &reply else {
            return unexpected(reply);
        };
        let Some(state) = update else {
            if json {
                return print_json(&reply);
            }
            println!(
                "{member} started its update. Its version of PurePoint can't report progress: in a few minutes, `pu health --machine {target} --json` shows the version it runs as `daemon_version`."
            );
            return Ok(());
        };
        // A machine keeps only its last update.
        if *started.get_or_insert_with(|| state.id.clone()) != state.id {
            return Err(CliError::Other(format!(
                "Another update of {member} was started meanwhile, so how this one ended isn't known."
            )));
        }
        if !json && shown != Some(state.phase) {
            println!("{}", update_line(state));
            shown = Some(state.phase);
        }
        if state.phase.is_over() {
            if json {
                print_json(&reply)?;
            }
            return match state.phase {
                UpdatePhase::Failed => Err(CliError::Reported),
                _ => Ok(()),
            };
        }
        // Out of reach while it restarts: this machine's own daemon too.
        reply = loop {
            tokio::time::sleep(UPDATE_POLL).await;
            let status = Request::MeshUpdateStatus {
                member: target.clone(),
            };
            let why = match client::send_request(socket, &status).await {
                Ok(
                    answer @ Response::UpdateStatus {
                        update: Some(_), ..
                    },
                ) => {
                    heard = tokio::time::Instant::now();
                    break answer;
                }
                Ok(Response::Error { message, .. }) => message,
                Ok(_) => "it no longer knows about the update".into(),
                Err(error) => error.to_string(),
            };
            if heard.elapsed() >= UPDATE_AWAY {
                return Err(CliError::Other(format!(
                    "{member} hasn't answered for {} minutes, so whether it updated isn't known: {why}",
                    UPDATE_AWAY.as_secs() / 60
                )));
            }
        };
    }
}

/// An update's phase, as the apps word it (C8).
fn update_line(state: &UpdateState) -> String {
    match state.phase {
        UpdatePhase::Downloading => "Downloading…".into(),
        UpdatePhase::Installing => "Installing…".into(),
        UpdatePhase::Restarting => "Restarting…".into(),
        UpdatePhase::Done => match &state.to_version {
            Some(to) if *to != state.from_version => format!("Updated to {to}"),
            _ => "Already up to date".into(),
        },
        UpdatePhase::Failed => format!(
            "Couldn't update. {}",
            state.message.as_deref().unwrap_or("It gave no reason.")
        ),
    }
}

fn admin_line(op: &str, member: &str, via: Option<&str>) -> String {
    use pu_core::mesh::policy::{OP_DAEMON_RESTART, OP_WAKE};
    let done = match op {
        OP_DAEMON_RESTART => format!("{member} is restarting its daemon"),
        OP_WAKE => format!("Sent a wake packet to {member}"),
        other => format!("{other}: {member}"),
    };
    match via {
        Some(via) => format!("{done} (via {via})"),
        None => done,
    }
}

pub async fn run(socket: &Path, action: MeshAction) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    match action {
        MeshAction::Create { name, json } => {
            let reply = send(socket, Request::MeshCreate { name }, json).await?;
            if json {
                return print_json(&reply);
            }
            if let Response::MeshResult {
                mesh: Some(mesh),
                recovery_key,
                ..
            } = &reply
            {
                print_summary(mesh);
                if let Some(key) = recovery_key {
                    println!();
                    println!("Recovery key (shown once; write it down and keep it offline):");
                    println!("  {key}");
                }
            }
            Ok(())
        }
        MeshAction::Status { json } => {
            let reply = send(socket, Request::MeshStatus, json).await?;
            let service = service_report(socket);
            if json {
                let mut value = serde_json::to_value(&reply)?;
                if let (Some(object), Some(service)) = (value.as_object_mut(), &service) {
                    object.insert("service".into(), serde_json::to_value(service)?);
                }
                println!("{}", serde_json::to_string_pretty(&value)?);
                return Ok(());
            }
            match &reply {
                Response::MeshResult {
                    mesh: None,
                    joining: Some(joining),
                    ..
                } => println!("{}", joining_line(joining)),
                Response::MeshResult {
                    mesh: Some(mesh),
                    policy,
                    sessions,
                    listening,
                    hub,
                    policy_conflict,
                    admins,
                    let_in,
                    known,
                    ..
                } => {
                    print_summary(mesh);
                    if let Some(conflict) = policy_conflict {
                        println!("  policy conflict   {}", conflict.message);
                    }
                    if let Some(policy) = policy {
                        for member in &policy.members {
                            println!(
                                "  {}  {}  {}{}",
                                member.id,
                                member.kind.as_str(),
                                member.name,
                                admin_role(admins.as_deref(), policy, &member.id)
                            );
                            by_an_agent(let_in, &member.id)
                                .iter()
                                .for_each(|line| println!("{line}"));
                            let is_open = |known: &Vec<String>| {
                                member.id != mesh.member_id && !known.contains(&member.id)
                            };
                            if known.as_ref().is_some_and(is_open) {
                                println!(
                                    "    can't answer for you on this machine: `pu mesh confirm {}` if it is yours",
                                    member.id
                                );
                            }
                        }
                    }
                    match listening.as_deref() {
                        Some([]) | None => println!("  listening         no"),
                        Some(addresses) => {
                            println!("  listening         {}", addresses.join(", "))
                        }
                    }
                    if let Some(hub) = hub {
                        let state = if hub.is_hub {
                            "this machine".to_string()
                        } else if hub.linked {
                            "linked".to_string()
                        } else {
                            crate::commands::mesh::HUB_UNREACHABLE_NOTE.to_string()
                        };
                        println!("  hub               {}  {state}", hub.member_id);
                    }
                    if let Some(service) = &service {
                        println!("  service           {}", service.line());
                    }
                    for session in sessions.as_deref().unwrap_or_default() {
                        println!(
                            "  session  {}  {}  {}{}",
                            session.member_id,
                            session.direction,
                            session.address,
                            session
                                .route
                                .as_deref()
                                .map_or(String::new(), |r| format!("  {r}"))
                        );
                    }
                }
                _ => println!("Not in a mesh"),
            }
            Ok(())
        }
        MeshAction::Join { code, json } => join_with_code(socket, code.concat(), json).await,
        MeshAction::Leave { forget_root } => {
            send(socket, Request::MeshLeave { forget_root }, false).await?;
            println!("Left the mesh (the machine key is kept)");
            Ok(())
        }
        MeshAction::Grant {
            from,
            to,
            ops,
            preset,
            projects,
            expires_at,
            json,
        } => {
            let wanted = Grant {
                from,
                to,
                ops,
                projects,
                expires_at,
            };
            let (grants, unscoped) = pu_tools::ops::mesh::grants(wanted, preset.as_deref());
            let mut reply = None;
            for grant in grants {
                reply = Some(send(socket, Request::MeshGrant { grant }, json).await?);
            }
            if !unscoped.is_empty() {
                // stderr, so --json stays one document.
                eprintln!(
                    "{} act on the whole machine, so they were granted without --projects",
                    unscoped.join(", ")
                );
            }
            let reply = reply.expect("at least one grant");
            print_policy(&reply, json)
        }
        MeshAction::Ungrant {
            from,
            to,
            ops,
            projects,
            unscoped,
            json,
        } => {
            // `projects: []` is unscoped grants only (Rev 2.8.4 ruling 18).
            let projects = if unscoped { Some(Vec::new()) } else { projects };
            let reply = send(
                socket,
                Request::MeshUngrant {
                    from,
                    to,
                    ops,
                    projects,
                    exact: None,
                },
                json,
            )
            .await?;
            print_policy(&reply, json)
        }
        MeshAction::Revoke {
            member,
            reason,
            admins,
            json,
        } => {
            let request = |recovery_key, keep, drop| Request::MeshRevoke {
                member: member.clone(),
                reason: reason.clone(),
                recovery_key,
                keep,
                drop,
            };
            // Revoking a founding admin takes the paper key (MESH-ISSUE.23):
            // asked for only when the daemon says so, or when the person
            // says who stays an admin with it.
            let mut needs_key = !admins.keep.is_empty() || !admins.drop.is_empty();
            let mut reply = None;
            if !needs_key {
                let first = request(None, Vec::new(), Vec::new());
                match client::send_request(socket, &first).await? {
                    Response::Error { code, message, .. } if code == RECOVERY_KEY_NEEDED => {
                        eprintln!("{message}");
                        needs_key = true;
                    }
                    other => reply = Some(output::check_response(other, json)?),
                }
            }
            if needs_key {
                let request = |key, keep, drop| request(Some(key), keep, drop);
                reply =
                    Some(use_recovery_key(socket, &admins, Some(&member), json, request).await?);
            }
            print_policy(&reply.expect("one of the two answered"), json)
        }
        MeshAction::Rename { member, name, json } => {
            let request = Request::MeshRename {
                member: member.clone(),
                name: name.trim().to_string(),
            };
            let reply = send(socket, request, json).await?;
            match &reply {
                Response::MeshPolicyResult { version, .. } if !json => {
                    println!("{member} is now {} (policy version {version})", name.trim());
                    Ok(())
                }
                _ => print_policy(&reply, json),
            }
        }
        MeshAction::Invite { phone, json } => invite(socket, phone, json).await,
        MeshAction::Pending { json } => {
            let reply = send(socket, Request::MeshPending, json).await?;
            print_pending(&reply, json)
        }
        MeshAction::Approve {
            member,
            preset,
            ops,
            to,
            admin,
            anyway,
            json,
        } => {
            let member = waiting_member(socket, member).await?;
            let request = Request::MeshApprove {
                member,
                preset,
                ops,
                to,
                admin,
                anyway,
            };
            print_policy(&send(socket, request, json).await?, json)
        }
        MeshAction::Confirm { members, all, json } => confirm(socket, members, all, json).await,
        MeshAction::Unconfirm { members, json } => unconfirm(socket, members, json).await,
        MeshAction::Admin { action } => {
            let (member, json) = match &action {
                AdminAction::Add { member, json, .. } | AdminAction::Remove { member, json } => {
                    (member, *json)
                }
            };
            // The machine the name means now goes by its ID from here on: a
            // rename on its way can't put another in its place.
            let (id, name) = roster_member(socket, member, json).await?;
            let (request, now) = match action {
                AdminAction::Add { anyway, .. } => {
                    let member = id.clone();
                    (Request::MeshAddAdmin { member, anyway }, "is an admin now")
                }
                AdminAction::Remove { .. } => (
                    Request::MeshStopAdmin { member: id.clone() },
                    "isn't an admin now",
                ),
            };
            let reply = send(socket, request, json).await?;
            if !json && matches!(reply, Response::MeshPolicyResult { .. }) {
                println!("{name} ({id}) {now}");
            }
            print_policy(&reply, json)
        }
        MeshAction::Refuse { member, json } => {
            let member = waiting_member(socket, member).await?;
            let reply = send(socket, Request::MeshRefuse { member }, json).await?;
            print_pending(&reply, json)
        }
        MeshAction::Peer { action } => {
            let (request, json) = match action {
                PeerAction::Add {
                    member,
                    address,
                    json,
                } => (Request::MeshPeerAdd { member, address }, json),
                PeerAction::List { json } => (Request::MeshPeers, json),
                PeerAction::Remove { member, json } => (Request::MeshPeerRemove { member }, json),
            };
            let reply = send(socket, request, json).await?;
            if json {
                return print_json(&reply);
            }
            if let Response::MeshPeersResult { peers } = &reply {
                if peers.is_empty() {
                    println!("No peer addresses");
                }
                for peer in peers {
                    println!("{}  {}", peer.member_id, peer.addresses.join(", "));
                }
            }
            Ok(())
        }
        MeshAction::Hub { action } => hub(socket, action).await,
        MeshAction::Call { member, request } => call(socket, member, &request).await,
        MeshAction::Restart { member, json } => {
            admin_op(socket, Request::MeshRestart { member }, json).await
        }
        MeshAction::Update {
            member,
            version,
            json,
        } => update(socket, member, version, json).await,
        MeshAction::Wake { member, via, json } => {
            admin_op(socket, Request::MeshWake { member, via }, json).await
        }
        MeshAction::Recover { admins, json } => {
            let request = |recovery_key, keep, drop| Request::MeshRecover {
                recovery_key,
                keep,
                drop,
            };
            let reply = use_recovery_key(socket, &admins, None, json, request).await?;
            if json {
                return print_json(&reply);
            }
            if let Response::MeshResult {
                mesh: Some(mesh), ..
            } = &reply
            {
                println!("This machine is now a mesh admin");
                print_summary(mesh);
            }
            Ok(())
        }
    }
}

/// How `pu mesh status` shows a hub it has no link to (C37 Rev 2.7 ruling 8).
pub const HUB_UNREACHABLE_NOTE: &str = "not linked (HUB_UNREACHABLE)";

/// `pu mesh hub` (C33, C36).
/// How this machine's daemon is supervised (MESH-HEADLESS), for the
/// default socket only: a custom socket is never a service.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ServiceReport {
    /// `None` when no service is installed.
    pub manager: Option<String>,
    pub state: Option<String>,
    /// Whether it starts at boot with nobody logged in.
    pub headless: bool,
}

impl ServiceReport {
    pub(crate) fn line(&self) -> String {
        match (&self.manager, &self.state) {
            (Some(manager), Some(state)) => format!(
                "{manager}, {state}{}",
                if self.headless {
                    ", starts at boot"
                } else {
                    ", not at boot (`pu mesh hub on --headless`)"
                }
            ),
            _ => "not supervised (`pu mesh hub on --headless` on a hub)".into(),
        }
    }
}

fn service_report(socket: &Path) -> Option<ServiceReport> {
    let default = pu_core::paths::daemon_socket_path().ok()?;
    if default != socket {
        return None;
    }
    Some(match crate::service::installed() {
        Some(manager) => ServiceReport {
            manager: Some(manager.name().into()),
            state: Some(crate::service::state(manager)),
            headless: crate::service::headless_ready(manager),
        },
        None => ServiceReport {
            manager: None,
            state: None,
            headless: false,
        },
    })
}

/// `pu mesh hub on --headless`: run the daemon under the headless
/// supervisor (MESH-HEADLESS) before this machine is named the hub, so a
/// hub that can't start at boot is never signed into the policy. Installing
/// again is harmless; the running daemon is moved under the service (its
/// agents are suspended and resume).
async fn install_headless(socket: &Path) -> Result<(), CliError> {
    let default = pu_core::paths::daemon_socket_path()?;
    if default != socket {
        return Err(CliError::Other(
            "a headless hub runs on the default socket (~/.pu/daemon.sock); drop --socket".into(),
        ));
    }
    crate::service::refuse_other_user()?;
    let manager = crate::service::Manager::headless()
        .ok_or_else(|| CliError::Other("no supported service manager on this platform".into()))?;
    let engine = crate::commands::daemon::service_engine()?;
    for note in crate::service::install_headless(manager, &engine, socket)? {
        println!("{note}");
    }
    crate::commands::daemon::stop(socket, false).await?;
    daemon_ctrl::ensure_daemon(socket).await?;
    println!("the daemon runs under the {}", manager.name());
    Ok(())
}

async fn hub(socket: &Path, action: HubAction) -> Result<(), CliError> {
    let (request, json) = match action {
        HubAction::On {
            addresses,
            headless,
            json,
        } => {
            if headless {
                install_headless(socket).await?;
            }
            let me = match send(socket, Request::MeshStatus, json).await? {
                Response::MeshResult {
                    mesh: Some(mesh), ..
                } => mesh.member_id,
                _ => return Err(CliError::Other("this machine is not in a mesh".into())),
            };
            (
                Request::MeshHubSet {
                    member: Some(me),
                    addresses,
                },
                json,
            )
        }
        HubAction::Set {
            member,
            addresses,
            json,
        } => (
            Request::MeshHubSet {
                member: Some(member),
                addresses,
            },
            json,
        ),
        HubAction::Off { json } => (
            Request::MeshHubSet {
                member: None,
                addresses: Vec::new(),
            },
            json,
        ),
        HubAction::Presence { json } => {
            let reply = send(socket, Request::MeshPresence, json).await?;
            if json {
                return print_json(&reply);
            }
            if let Response::MeshPresenceResult { hub, members } = &reply {
                println!("Hub {hub}");
                if members.is_empty() {
                    println!("  no member is linked");
                }
                for member in members {
                    println!(
                        "  {}  {}",
                        member.member_id,
                        if member.addresses.is_empty() {
                            "-".to_string()
                        } else {
                            member.addresses.join(", ")
                        }
                    );
                }
            }
            return Ok(());
        }
    };
    let reply = send(socket, request, json).await?;
    print_policy(&reply, json)
}

/// `pu mesh call`: relay one request to `member` and print every line the
/// daemon writes back until the connection ends.
async fn call(socket: &Path, member: String, request: &str) -> Result<(), CliError> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let request: Request = serde_json::from_str(request)?;
    let call = Request::MeshPeerCall {
        member,
        request: Box::new(request),
    };
    // Held open: closing it ends the call.
    let (read, _write) = client::open(socket, &call).await?;
    let mut lines = BufReader::new(read).lines();
    let mut failed = None;
    while let Some(line) = lines.next_line().await.map_err(CliError::Io)? {
        println!("{line}");
        if failed.is_none()
            && let Ok(Response::Error {
                code,
                message,
                detail: _,
            }) = serde_json::from_str(&line)
        {
            failed = Some((code, message));
        }
    }
    match failed {
        Some((code, message)) => Err(CliError::DaemonError {
            code,
            message,
            detail: None,
        }),
        None => Ok(()),
    }
}

async fn send(socket: &Path, request: Request, json: bool) -> Result<Response, CliError> {
    let reply = client::send_request(socket, &request).await?;
    let reply = match reply {
        Response::Error { code, .. } if code == "PARSE_ERROR" => Response::Error {
            code: "DAEMON_TOO_OLD".into(),
            message: "the daemon is too old for `pu mesh`; restart it with this version of pu \
                      (`pu daemon stop`, then `pu daemon start`)"
                .into(),
            detail: None,
        },
        other => other,
    };
    output::check_response(reply, json)
}

/// How a member is an admin (plan A28), for its line in `pu mesh status`:
/// nothing when it is none.
fn admin_role(
    admins: Option<&[pu_core::mesh::store::MeshAdmin]>,
    policy: &pu_core::mesh::policy::Policy,
    member: &str,
) -> String {
    let admin = admins.and_then(|admins| admins.iter().find(|a| a.member_id == member));
    match admin.map(|admin| admin.added_by.as_deref()) {
        None => String::new(),
        Some(None) => "  admin (recovery key)".into(),
        Some(Some(by)) => {
            // It may have left the mesh since.
            let name = policy.member(by).map_or(by, |member| member.name.as_str());
            format!("  admin (added by {name})")
        }
    }
}

/// What agents did so that `member` is in, for the lines under its own in
/// `pu mesh status`.
fn by_an_agent(let_in: &[LetIn], member: &str) -> Vec<String> {
    let its = let_in.iter().filter(|entry| entry.member == member);
    its.map(|entry| {
        let did = match entry.how {
            LetInAs::Member => "let in",
            LetInAs::Admin => "made an admin",
            LetInAs::Here => "joined this mesh",
        };
        let agent = entry.agent_name.as_deref().unwrap_or(&entry.agent);
        // An agent can name itself, so nothing the terminal would obey.
        let agent = pu_core::mesh::store::printable(agent);
        format!("    {did} by the agent {agent}, while “Never ask me” was on")
    })
    .collect()
}

fn print_summary(mesh: &MeshSummary) {
    println!("Mesh {} ({})", mesh.mesh_id, mesh.name);
    println!("  root fingerprint  {}", mesh.root_fingerprint);
    println!(
        "  this machine      {}{}",
        mesh.member_id,
        match (mesh.admin, mesh.root_key) {
            (false, _) => "",
            (true, true) => " (admin)",
            (true, false) => {
                " (admin; it can approve joins once it gets the key from another admin)"
            }
        }
    );
    println!("  policy version    {}", mesh.policy_version);
}

/// `pu mesh join <code>`: the daemon joins; this waits with it, and
/// stopping it doesn't stop the join.
async fn join_with_code(socket: &Path, code: String, json: bool) -> Result<(), CliError> {
    let request = Request::MeshJoin { code };
    let Response::MeshJoinResult { joining } = send(socket, request, json).await? else {
        return Err(CliError::Other("unexpected reply to the join".into()));
    };
    if !json {
        println!("Waiting for an admin to approve {}", joining.fingerprint);
        println!(
            "  on an admin machine:  pu mesh approve {}",
            joining.fingerprint
        );
        println!("Ctrl-C stops this command, not the join; `pu mesh leave` cancels it.");
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        // A daemon that restarts meanwhile takes the join up again.
        let reply = match client::send_request(socket, &Request::MeshStatus).await {
            Ok(reply @ Response::MeshResult { .. }) => reply,
            _ => continue,
        };
        let Response::MeshResult { mesh, joining, .. } = &reply else {
            continue;
        };
        if let Some(mesh) = mesh {
            if json {
                return print_json(&reply);
            }
            println!("Joined");
            print_summary(mesh);
            println!();
            // At once, while the person is here.
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                return confirm(socket, Vec::new(), true, false).await;
            }
            println!("Which phones and machines may answer for you here: `pu mesh confirm`");
            return Ok(());
        }
        match joining {
            None => return Err(CliError::Other("the join was cancelled".into())),
            Some(joining) => {
                if let (Some(code), Some(message)) = (&joining.reason, &joining.message) {
                    let ended = Response::error(code, message.clone());
                    return output::check_response(ended, json).map(|_| ());
                }
            }
        }
    }
}

/// `pu mesh confirm`: `members`, by ID or name, or `all` that no agent let in,
/// may answer for the person on this machine.
async fn confirm(
    socket: &Path,
    members: Vec<String>,
    all: bool,
    json: bool,
) -> Result<(), CliError> {
    let status = send(socket, Request::MeshStatus, json).await?;
    let Response::MeshResult {
        mesh: Some(mesh),
        policy: Some(policy),
        known: Some(known),
        let_in,
        ..
    } = &status
    else {
        return Err(CliError::Other("this machine is not in a mesh".into()));
    };
    let open: Vec<_> = policy
        .members
        .iter()
        .filter(|member| member.id != mesh.member_id && !known.contains(&member.id))
        .collect();
    let show = |member: &RosterEntry| {
        let mut lines = vec![shown(member)];
        lines.extend(by_an_agent(let_in, &member.id));
        lines
    };
    let mut wanted = Vec::new();
    if all {
        let by_agent = |id: &str| !by_an_agent(let_in, id).is_empty();
        let (apart, own): (Vec<&RosterEntry>, Vec<&RosterEntry>) =
            open.iter().partition(|member| by_agent(&member.id));
        for member in &apart {
            eprintln!(
                "An agent let this in. If it is yours: pu mesh confirm {}",
                member.id
            );
            show(member).iter().for_each(|line| eprintln!("{line}"));
        }
        if own.is_empty() {
            if json {
                return print_json(&status);
            }
            if apart.is_empty() {
                println!("Every phone and computer in this mesh may answer for you here");
            }
            return Ok(());
        }
        eprintln!("{MAY_ANSWER}");
        own.iter().for_each(|member| eprintln!("{}", shown(member)));
        eprintln!(
            "An agent on another machine may have let one of them in. To confirm only some: pu mesh confirm <ID>…"
        );
        if !asked("Are these all yours?")? {
            return Ok(());
        }
        wanted.extend(own.iter().map(|member| member.id.clone()));
    } else if members.is_empty() {
        if json {
            return print_json(&status);
        }
        if open.is_empty() {
            println!("Every phone and computer in this mesh may answer for you here");
            return Ok(());
        }
        println!("These can't answer for you on this machine until you confirm them:");
        let lines = open.iter().flat_map(|member| show(member));
        lines.for_each(|line| println!("{line}"));
        println!("If they are yours: pu mesh confirm <ID>…");
        return Ok(());
    }
    for named in &members {
        let Some(entry) = meant(policy, named, show, "Is this yours?")? else {
            return Ok(());
        };
        wanted.push(entry.id.clone());
    }
    // One by one unless they were shown together: the daemon takes one that an
    // agent let in only like that.
    let groups = match all {
        true => vec![wanted],
        false => wanted.into_iter().map(|id| vec![id]).collect(),
    };
    let mut reply = status.clone();
    for members in groups {
        let names: Vec<_> = members
            .iter()
            .filter_map(|id| policy.member(id))
            .map(shown)
            .collect();
        reply = send(socket, Request::MeshConfirm { members }, json).await?;
        if !json {
            println!("May answer for you on this machine now:");
            names.iter().for_each(|line| println!("{line}"));
        }
    }
    match json {
        true => print_json(&reply),
        false => Ok(()),
    }
}

impl MeshAction {
    /// Whether it is about which phones and machines are the person's itself.
    pub fn says_whose(&self) -> bool {
        matches!(
            self,
            Self::Confirm { .. } | Self::Unconfirm { .. } | Self::Join { .. }
        )
    }
}

/// The member that `named` means. By a name, which anybody can have, only if
/// the person says yes to `question` with what they are shown.
fn meant<'a>(
    policy: &'a pu_core::mesh::policy::Policy,
    named: &str,
    show: impl Fn(&RosterEntry) -> Vec<String>,
    question: &str,
) -> Result<Option<&'a RosterEntry>, CliError> {
    let entry = policy
        .resolve_member(named, "name")
        .map_err(|error| CliError::Other(error.to_string()))?;
    if entry.id != *named {
        show(entry).iter().for_each(|line| eprintln!("{line}"));
        if !asked(question)? {
            return Ok(None);
        }
    }
    Ok(Some(entry))
}

/// `pu mesh unconfirm`: `members` may not answer for the person here.
async fn unconfirm(socket: &Path, members: Vec<String>, json: bool) -> Result<(), CliError> {
    let mut reply = send(socket, Request::MeshStatus, json).await?;
    let Response::MeshResult {
        policy: Some(policy),
        ..
    } = &reply
    else {
        return Err(CliError::Other("this machine is not in a mesh".into()));
    };
    let mut wanted = Vec::new();
    for named in &members {
        let show = |member: &RosterEntry| vec![shown(member)];
        let question = "Should this one not answer for you here?";
        let Some(entry) = meant(policy, named, show, question)? else {
            return Ok(());
        };
        wanted.push((entry.id.clone(), shown(entry)));
    }
    for (member, name) in wanted {
        reply = send(socket, Request::MeshNotMine { member }, json).await?;
        if !json {
            println!("May not answer for you on this machine:");
            println!("{name}");
        }
    }
    match json {
        true => print_json(&reply),
        false => Ok(()),
    }
}

/// On a machine without PurePoint's app: tells the person once, in a terminal
/// of their own, to say which of the mesh are theirs. The app asks it itself.
pub async fn ask_whose_once(socket: &Path) {
    let asks = client::send_local_request(socket, &Request::MeshStatus).await;
    if !matches!(
        asks,
        Ok(Response::MeshResult {
            ask_whose: true,
            ..
        })
    ) {
        return;
    }
    // The daemon takes it from the person alone, so an agent isn't told.
    let told = client::send_local_request(socket, &Request::MeshAskedWhose).await;
    if matches!(told, Ok(Response::MeshResult { .. })) {
        eprintln!(
            "Which phones and machines are yours? None can answer for you here until you say so: pu mesh confirm"
        );
    }
}

const MAY_ANSWER: &str = "These could then answer for you on this machine:";

/// The person's yes to `question`, where they can say it.
fn asked(question: &str) -> Result<bool, CliError> {
    crate::tty::confirm(question)?.ok_or_else(|| {
        CliError::Other("nobody can be asked here: confirm each one by its ID".into())
    })
}

/// `member` in a list of who may answer for the person.
fn shown(member: &RosterEntry) -> String {
    use pu_core::mesh::root::MemberKind;
    let kind = match member.kind {
        MemberKind::Computer => "machine",
        MemberKind::Device => "phone or tablet",
    };
    let name = pu_core::mesh::store::printable(&member.name);
    format!("  {}  {kind}  {name}", member.id)
}

/// This machine's own join, as `pu mesh status` shows it.
fn joining_line(joining: &pu_core::protocol::MeshJoining) -> String {
    match &joining.message {
        Some(message) => format!("The last join ended: {message}"),
        None => format!("Waiting for an admin to approve {}", joining.fingerprint),
    }
}

async fn invite(socket: &Path, phone: bool, json: bool) -> Result<(), CliError> {
    use pu_core::mesh::root::MemberKind;
    let r#for = if phone {
        MemberKind::Device
    } else {
        MemberKind::Computer
    };
    let reply = send(socket, Request::MeshInvite { r#for }, json).await?;
    if json {
        return print_json(&reply);
    }
    let Response::MeshInviteResult { payload, .. } = reply else {
        return unexpected(reply);
    };
    if phone {
        let (qr, _) = crate::tty::render_qr(&payload)?;
        println!("{qr}");
        println!("Scan it in PurePoint on the phone or tablet within 5 minutes.");
    } else {
        println!("On the new machine, within 15 minutes:");
        println!();
        println!("pu mesh join {payload}");
        println!();
        println!("The code works once.");
    }
    println!(
        "Then approve it on an admin: `pu mesh pending`, then `pu mesh approve <code it shows>`"
    );
    Ok(())
}

/// The member ID of the waiting join `named` by its fingerprint or ID;
/// `named` itself when none matches, for the daemon to refuse.
async fn waiting_member(socket: &Path, named: String) -> Result<String, CliError> {
    let pending = match send(socket, Request::MeshPending, false).await? {
        Response::MeshPendingResult { pending } => pending,
        other => return unexpected(other),
    };
    pu_tools::ops::mesh::waiting(&pending, named).map_err(CliError::Other)
}

/// One held join as `pu mesh pending` lists it (Rev 2.8.6 ruling 28): the
/// code it shows, its name, when the invite was used and where, and its ID.
fn pending_line(member: &pu_core::protocol::PendingMember) -> String {
    use pu_core::mesh::root::MemberKind;
    use pu_core::protocol::PendingReturn;
    let used = chrono::DateTime::from_timestamp(member.at, 0)
        .map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".into());
    let kind = match member.kind {
        MemberKind::Computer => "machine",
        MemberKind::Device => "phone or tablet",
    };
    let was = match member.returning {
        None => "",
        Some(PendingReturn::Member) => " (was in this mesh)",
        Some(PendingReturn::Admin) => {
            " (was in this mesh, as an admin: approving makes it one again)"
        }
    };
    let was = match member.needs_update {
        Some(true) => format!("{was} (its PurePoint is out of date)"),
        _ => was.to_string(),
    };
    format!(
        "{}  {}  {kind}{was}  invite used at {used}  via {}  ({})",
        member.fingerprint, member.name, member.via, member.member_id
    )
}

fn print_pending(reply: &Response, json: bool) -> Result<(), CliError> {
    if json {
        return print_json(reply);
    }
    match reply {
        Response::MeshPendingResult { pending } if pending.is_empty() => {
            println!("Nothing is waiting to join");
        }
        Response::MeshPendingResult { pending } => {
            for member in pending {
                println!("{}", pending_line(member));
            }
            println!(
                "Compare the code with the one it shows before approving. If it says someone \
                 else used the invite, refuse."
            );
        }
        other => return unexpected(other.clone()),
    }
    Ok(())
}

fn print_policy(reply: &Response, json: bool) -> Result<(), CliError> {
    if json {
        return print_json(reply);
    }
    if let Response::MeshPolicyResult {
        version,
        revoked,
        admin_error,
        ..
    } = reply
    {
        println!("Policy version {version}");
        if let Some(error) = admin_error {
            println!("It joined, but isn't an admin yet: {}", error.message);
        }
        for id in revoked {
            println!("  revoked {id}");
        }
    }
    Ok(())
}

/// The ID and name of `member` (an ID or a name) in the roster here.
async fn roster_member(
    socket: &Path,
    member: &str,
    json: bool,
) -> Result<(String, String), CliError> {
    let Response::MeshResult {
        policy: Some(policy),
        ..
    } = send(socket, Request::MeshStatus, json).await?
    else {
        return Err(CliError::Other("this machine is not in a mesh".into()));
    };
    let entry = policy
        .resolve_member(member, "name")
        .map_err(|error| CliError::Other(error.to_string()))?;
    Ok((entry.id.clone(), entry.name.clone()))
}

fn print_json(reply: &Response) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(reply)?);
    Ok(())
}

fn unexpected<T>(reply: Response) -> Result<T, CliError> {
    Err(CliError::Other(format!("unexpected reply: {reply:?}")))
}

/// Send what the recovery key signs: who else stays an admin is settled
/// first, then the key is read (never echoed). When the admins changed
/// meanwhile, the daemon hasn't used the key and the person is asked again.
async fn use_recovery_key(
    socket: &Path,
    flags: &OtherAdmins,
    removing: Option<&str>,
    json: bool,
    request: impl Fn(String, Vec<String>, Vec<String>) -> Request,
) -> Result<Response, CliError> {
    warn_without_hub(socket).await;
    let Response::MeshResult {
        mesh: Some(mesh),
        policy: Some(policy),
        admins,
        policy_conflict,
        ..
    } = send(socket, Request::MeshStatus, json).await?
    else {
        return Err(CliError::Other("this machine is not in a mesh".into()));
    };
    let removing =
        removing.and_then(|member| Some(&policy.resolve_member(member, "revoke").ok()?.id));
    // What the other side of a conflict says of an admin is the newer word.
    let mut others = policy_conflict
        .and_then(|conflict| conflict.admins)
        .unwrap_or_default();
    for admin in admins.unwrap_or_default().into_iter().rev() {
        if !others
            .iter()
            .any(|known| known.member_id == admin.member_id)
        {
            others.insert(0, admin);
        }
    }
    // This machine is asked about only when the other side removed it.
    others.retain(|admin| {
        (admin.member_id != mesh.member_id || admin.removed_there.is_some())
            && Some(&admin.member_id) != removing
    });
    let mut key = None;
    loop {
        let (keep, drop) = settle_admins(
            &others,
            &policy,
            &mesh.member_id,
            flags,
            crate::tty::confirm,
        )?;
        let key = match &key {
            Some(key) => key,
            None => key.insert(crate::tty::read_secret("Enter the recovery key: ")?),
        };
        let request = request(key.trim().to_string(), keep, drop);
        let before = mesh_now(socket).await;
        match client::send_request(socket, &request).await? {
            Response::Error {
                code,
                detail: Some(detail),
                ..
            } if code == CONFIRM_ADMINS
                && detail.admins.as_ref().is_some_and(|now| *now != others) =>
            {
                eprintln!("The admins to decide about are these now:");
                others = detail.admins.unwrap_or_default();
            }
            other => {
                let reply = output::check_response(other, json)?;
                if let Some((_, Some(conflict))) = before {
                    let after = mesh_now(socket).await.map(|(policy, _)| policy);
                    still_here(&conflict, &after.unwrap_or(policy))
                        .iter()
                        .for_each(|line| eprintln!("{line}"));
                }
                return Ok(reply);
            }
        }
    }
}

/// The policy in force here, and what is said of a conflict with it.
async fn mesh_now(socket: &Path) -> Option<(Box<pu_core::mesh::policy::Policy>, Option<String>)> {
    match client::send_request(socket, &Request::MeshStatus).await {
        Ok(Response::MeshResult {
            policy: Some(policy),
            policy_conflict,
            ..
        }) => Some((policy, policy_conflict.map(|conflict| conflict.message))),
        _ => None,
    }
}

/// What `conflict` said of the machines the other side removed, for each one
/// in the mesh now that the recovery key settled it: the note is gone, and
/// now the person can act.
fn still_here(conflict: &str, policy: &pu_core::mesh::policy::Policy) -> Vec<String> {
    let lines = policy.members.iter().map(|member| {
        let line = pu_core::mesh::store::stays_here(&member.name);
        conflict.contains(&format!(". {line}")).then_some(line)
    });
    lines.flatten().collect()
}

/// The IDs of `others` that stay admins and that stop, as the flags say.
/// Nobody is kept silently: who is in neither list is asked about.
fn settle_admins(
    others: &[pu_core::mesh::store::MeshAdmin],
    policy: &pu_core::mesh::policy::Policy,
    me: &str,
    flags: &OtherAdmins,
    ask: impl Fn(&str) -> Result<Option<bool>, CliError>,
) -> Result<(Vec<String>, Vec<String>), CliError> {
    let (mut keep, mut drop, open) = split_admins(others, policy, flags)?;
    if open.is_empty() {
        return Ok((keep, drop));
    }
    let removed = |id: &String| {
        let admin = others.iter().find(|admin| admin.member_id == *id);
        admin.is_some_and(|admin| admin.removed_there.is_some())
    };
    let line = |id: &String| {
        let rival = others.iter().find(|admin| admin.member_id == *id);
        match rival.and_then(|admin| admin.rival_name.as_deref()) {
            Some(name) => {
                // Another machine's word, so nothing the terminal would obey.
                let name = pu_core::mesh::store::printable(name);
                format!("  {id}  {name}  (only in the other admin's policy)")
            }
            None => {
                let name = policy.member(id).map_or("", |member| member.name.as_str());
                format!("  {id}  {name}{}", admin_role(Some(others), policy, id))
            }
        }
    };
    let (itself, open): (Vec<String>, Vec<String>) = open.into_iter().partition(|id| id == me);
    let (gone, open): (Vec<String>, Vec<String>) = open.into_iter().partition(removed);
    let unanswered = || {
        let ids = itself.iter().chain(&gone).chain(&open);
        let ids = ids.cloned().collect::<Vec<_>>();
        let staying = match itself.is_empty() {
            true => "",
            false => {
                " This machine was removed on the other side: name it with --keep, or use the recovery key on another admin."
            }
        };
        let leaving = match gone.is_empty() {
            true => String::new(),
            false => format!(
                " Removed on the other side, so with --drop these leave the mesh: {}",
                gone.join(", ")
            ),
        };
        CliError::Other(format!(
            "say who stays an admin with --keep, and who stops with --drop: {}.{staying}{leaving}",
            ids.join(", ")
        ))
    };
    if !itself.is_empty() {
        eprintln!("This machine was removed on the other side.");
        match ask("Keep it in the mesh?")? {
            Some(true) => keep.extend(itself.iter().cloned()),
            Some(false) => {
                return Err(CliError::Other(
                    "nothing was changed: to let this machine leave, use the recovery key on another admin".into(),
                ));
            }
            None => return Err(unanswered()),
        }
    }
    if !open.is_empty() {
        eprintln!("Still admins of this mesh afterwards:");
        open.iter().for_each(|id| eprintln!("{}", line(id)));
        match ask("Keep them as admins?")? {
            Some(true) => keep.extend(open.iter().cloned()),
            Some(false) => {
                return Err(CliError::Other(
                    "nothing was changed: name who stops being an admin with --drop".into(),
                ));
            }
            None => return Err(unanswered()),
        }
    }
    if !gone.is_empty() {
        eprintln!("Removed on the other side. If you don't keep them, they leave the mesh:");
        gone.iter().for_each(|id| eprintln!("{}", line(id)));
        match ask("Remove them from the mesh?")? {
            Some(true) => drop.extend(gone.iter().cloned()),
            Some(false) => {
                return Err(CliError::Other(
                    "nothing was changed: name one that stays an admin with --keep".into(),
                ));
            }
            None => return Err(unanswered()),
        }
    }
    Ok((keep, drop))
}

/// `others` by the flags: kept, dropped, and named in neither.
#[allow(clippy::type_complexity)]
fn split_admins(
    others: &[pu_core::mesh::store::MeshAdmin],
    policy: &pu_core::mesh::policy::Policy,
    flags: &OtherAdmins,
) -> Result<(Vec<String>, Vec<String>, Vec<String>), CliError> {
    let ids = |named: &[String]| {
        let mut ids = Vec::new();
        for member in named {
            // One only the other side of a conflict has goes by its ID or
            // its name there.
            let rival = others.iter().find(|admin| {
                admin.rival_name.is_some()
                    && (admin.member_id == *member || admin.rival_name.as_ref() == Some(member))
            });
            let id = match (policy.resolve_member(member, "name"), rival) {
                (Ok(entry), _) => entry.id.clone(),
                (Err(_), Some(rival)) => rival.member_id.clone(),
                (Err(error), None) => return Err(CliError::Other(error.to_string())),
            };
            if !others.iter().any(|admin| admin.member_id == id) {
                return Err(CliError::Other(format!(
                    "{member} isn't one of the other admins to keep or drop"
                )));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    let (keep, drop) = (ids(&flags.keep)?, ids(&flags.drop)?);
    if let Some(both) = keep.iter().find(|id| drop.contains(id)) {
        return Err(CliError::Other(format!(
            "{both} is in --keep and in --drop"
        )));
    }
    let named = |id: &String| keep.contains(id) || drop.contains(id);
    let open = others.iter().map(|admin| admin.member_id.clone());
    let open = open.filter(|id| !named(id)).collect();
    Ok((keep, drop, open))
}

/// Before a recovery-key change: say so when this machine can't catch up
/// with the hub first (delta review, low): two changes made from the same
/// older copy split the mesh until the next one.
async fn warn_without_hub(socket: &Path) {
    let hub = match client::send_request(socket, &Request::MeshStatus).await {
        Ok(Response::MeshResult { hub, .. }) => hub,
        _ => return,
    };
    if let Some(warning) = catch_up_warning(hub.as_ref()) {
        eprintln!("{warning}");
    }
}

fn catch_up_warning(hub: Option<&pu_core::protocol::MeshHubStatus>) -> Option<&'static str> {
    match hub {
        Some(hub) if hub.is_hub || hub.linked => None,
        Some(_) => Some(
            "Warning: this machine has no link to the hub, so it can't check that it holds the newest policy. \
             A recovery-key change made from an older copy can't be replaced by others made in the same admin set \
             until the next recovery-key change.",
        ),
        None => Some(
            "Warning: the mesh has no hub, so this machine can't check that it holds the newest policy. \
             Run this on the machine that applied the latest change if you can.",
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn given_no_hub_link_should_warn_before_a_recovery_key_change() {
        use pu_core::protocol::MeshHubStatus;
        let hub = |is_hub, linked| MeshHubStatus {
            member_id: "m-hub".into(),
            is_hub,
            linked,
            since: None,
        };
        assert!(super::catch_up_warning(Some(&hub(false, true))).is_none());
        assert!(super::catch_up_warning(Some(&hub(true, false))).is_none());
        assert!(
            super::catch_up_warning(Some(&hub(false, false)))
                .unwrap()
                .contains("no link to the hub")
        );
        assert!(super::catch_up_warning(None).unwrap().contains("no hub"));
    }

    #[cfg(unix)]
    use super::CliError;
    use super::{ServiceReport, admin_line};

    #[test]
    fn given_an_admin_answer_should_say_what_the_member_is_doing() {
        assert_eq!(
            admin_line("daemon_restart", "d-a", None),
            "d-a is restarting its daemon"
        );
        assert_eq!(
            admin_line("wake", "d-a", Some("d-hub")),
            "Sent a wake packet to d-a (via d-hub)"
        );
    }

    /// `pu mesh update` against a daemon that gives `replies` in turn.
    #[cfg(unix)]
    async fn update_with(replies: Vec<serde_json::Value>) -> Result<(), CliError> {
        update_asking(replies).await.0
    }

    /// The same, and the requests it sent.
    #[cfg(unix)]
    async fn update_asking(
        replies: Vec<serde_json::Value>,
    ) -> (Result<(), CliError>, Vec<serde_json::Value>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let dir = tempfile::TempDir::new_in("/tmp").unwrap();
        let sock = dir.path().join("pu.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let served = async {
            for reply in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (reader, mut writer) = stream.split();
                let mut line = String::new();
                BufReader::new(reader).read_line(&mut line).await.unwrap();
                asked
                    .borrow_mut()
                    .push(serde_json::from_str(&line).unwrap());
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
            std::future::pending::<()>().await
        };
        let ended = tokio::select! {
            ended = super::update(&sock, "desk".into(), None, false) => ended,
            () = served => unreachable!(),
        };
        (ended, asked.into_inner())
    }

    #[cfg(unix)]
    fn status(phase: &str, message: Option<&str>) -> serde_json::Value {
        serde_json::json!({"type": "update_status", "member": "m-desk", "update": {
            "id": "up-1", "phase": phase, "from_version": "0.19.0", "to_version": "0.20.0",
            "message": message, "started_at": 1, "updated_at": 2,
        }})
    }

    /// The machine may be renamed while it updates.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_update_should_ask_after_it_by_the_machines_id() {
        let (ended, asked) =
            update_asking(vec![status("downloading", None), status("done", None)]).await;
        assert!(ended.is_ok(), "{ended:?}");
        assert_eq!(asked[0]["member"], "desk");
        assert_eq!(asked[1]["type"], "mesh_update_status");
        assert_eq!(asked[1]["member"], "m-desk");
    }

    /// Another update's end is not this one's.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_another_update_meanwhile_should_say_this_ones_end_is_not_known() {
        let mut other = status("done", None);
        other["update"]["id"] = "up-2".into();
        let ended = update_with(vec![status("downloading", None), other]).await;
        let Err(CliError::Other(why)) = &ended else {
            panic!("{ended:?}");
        };
        assert!(why.contains("isn't known"), "{why}");
    }

    /// C9: it waits through the restart, and its exit says how it went.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_an_update_should_wait_for_its_end_and_exit_by_it() {
        let away =
            serde_json::json!({"type": "error", "code": "PEER_UNREACHABLE", "message": "no route"});
        let done = update_with(vec![
            status("downloading", None),
            status("restarting", None),
            away.clone(),
            away,
            status("done", None),
        ])
        .await;
        assert!(done.is_ok(), "{done:?}");

        let failed = update_with(vec![
            status("downloading", None),
            status("failed", Some("No.")),
        ])
        .await;
        assert!(matches!(failed, Err(CliError::Reported)), "{failed:?}");

        // C7: v0.19 can't say how it goes.
        let older =
            serde_json::json!({"type": "update_status", "member": "m-desk", "update": null});
        assert!(update_with(vec![older]).await.is_ok());

        let refused =
            serde_json::json!({"type": "error", "code": "UPDATE_UNSUPPORTED", "message": "no"});
        assert!(update_with(vec![refused]).await.is_err());
    }

    #[test]
    fn given_a_service_should_say_whether_it_starts_at_boot() {
        let report = |manager: Option<&str>, headless| ServiceReport {
            manager: manager.map(String::from),
            state: manager.map(|_| "active".to_string()),
            headless,
        };
        assert_eq!(
            report(Some("systemd user unit"), true).line(),
            "systemd user unit, active, starts at boot"
        );
        assert_eq!(
            report(Some("launchd agent"), false).line(),
            "launchd agent, active, not at boot (`pu mesh hub on --headless`)"
        );
        assert_eq!(
            report(None, false).line(),
            "not supervised (`pu mesh hub on --headless` on a hub)"
        );
    }

    /// Rev 2.8.6 ruling 28: the shared code, the name and when the invite
    /// was used.
    #[test]
    fn given_a_pending_device_should_list_its_code_name_and_time() {
        let at = chrono::NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(9, 41, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .timestamp();
        let line = super::pending_line(&pu_core::protocol::PendingMember {
            kind: pu_core::mesh::root::MemberKind::Device,
            member_id: "d-abcdefghijklmnop".into(),
            fingerprint: pu_core::mesh::join::fingerprint("d-abcdefghijklmnop"),
            name: "phone".into(),
            at,
            expires_at: at + 86_400,
            via: "m-holder".into(),
            returning: None,
            needs_update: None,
        });
        assert!(
            line.starts_with("d-abcdef  phone  phone or tablet  invite used at 09:41"),
            "{line}"
        );
        assert!(line.contains("d-abcdefghijklmnop"), "{line}");
    }

    #[test]
    fn given_whom_an_agent_let_in_should_say_it_under_their_line() {
        use pu_core::protocol::{LetIn, LetInAs};
        let entry = |how, name: Option<&str>| LetIn {
            member: "m-b".into(),
            how,
            agent: "ag-1".into(),
            agent_name: name.map(Into::into),
            at: 0,
        };
        let let_in = [
            entry(LetInAs::Member, Some("Bu\u{1b}[2Jild")),
            entry(LetInAs::Admin, None),
        ];
        let lines = super::by_an_agent(&let_in, "m-b");
        assert_eq!(
            lines,
            [
                "    let in by the agent Bu[2Jild, while “Never ask me” was on",
                "    made an admin by the agent ag-1, while “Never ask me” was on"
            ]
        );
        assert!(super::by_an_agent(&let_in, "m-a").is_empty());
    }

    /// Plan A28: the status says how each admin became one.
    #[test]
    fn given_admins_should_say_how_each_became_one() {
        use pu_core::mesh::policy::{Policy, RosterEntry};
        use pu_core::mesh::store::MeshAdmin;
        let entry = |id: &str, name: &str| RosterEntry {
            id: id.into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            name: name.into(),
            cert_serial: "00".into(),
            admin: true,
            cert_not_after: None,
        };
        let policy = Policy::initial("x", "home", entry("m-a", "mini"), 0);
        let admin = |id: &str, by: Option<&str>| MeshAdmin {
            member_id: id.into(),
            founding: by.is_none(),
            added_by: by.map(str::to_string),
            rival_name: None,
            removed_there: None,
        };
        let admins = [
            admin("m-a", None),
            admin("m-b", Some("m-a")),
            admin("m-c", Some("m-gone")),
        ];
        let role = |id| super::admin_role(Some(&admins), &policy, id);
        assert_eq!(role("m-a"), "  admin (recovery key)");
        assert_eq!(role("m-b"), "  admin (added by mini)");
        assert_eq!(role("m-c"), "  admin (added by m-gone)");
        assert_eq!(role("m-d"), "");
    }

    /// Plan A14: whoever the flags don't name is asked about, never kept
    /// without a word.
    #[test]
    fn given_keep_and_drop_should_leave_open_whom_they_do_not_name() {
        use pu_core::mesh::policy::{Policy, RosterEntry};
        use pu_core::mesh::store::MeshAdmin;
        let entry = |id: &str, name: &str| RosterEntry {
            id: id.into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            name: name.into(),
            cert_serial: "00".into(),
            admin: true,
            cert_not_after: None,
        };
        let mut policy = Policy::initial("x", "home", entry("m-a", "mini"), 0);
        policy.members.push(entry("m-b", "studio"));
        policy.members.push(entry("m-c", "tower"));
        let others: Vec<MeshAdmin> = ["m-a", "m-b"]
            .map(|id| MeshAdmin {
                member_id: id.into(),
                founding: true,
                added_by: None,
                rival_name: None,
                removed_there: None,
            })
            .into();
        let split = |keep: &[&str], drop: &[&str]| {
            let owned = |ids: &[&str]| ids.iter().map(ToString::to_string).collect();
            let flags = super::OtherAdmins {
                keep: owned(keep),
                drop: owned(drop),
            };
            super::split_admins(&others, &policy, &flags).map_err(|error| error.to_string())
        };
        let ids = |ids: &[&str]| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
        let all = (ids(&["m-a"]), ids(&["m-b"]), ids(&[]));
        assert_eq!(split(&["mini", "m-a"], &["studio"]), Ok(all));
        let open = (ids(&[]), ids(&["m-b"]), ids(&["m-a"]));
        assert_eq!(split(&[], &["m-b"]), Ok(open));
        for (keep, drop) in [
            (&["mini"][..], &["m-a"][..]),
            (&["tower"], &[]),
            (&["nobody"], &[]),
        ] {
            assert!(split(keep, drop).is_err());
        }
        // One only the other side of a conflict has, by its name there.
        let mut others = others;
        others[1].member_id = "m-x".into();
        others[1].rival_name = Some("attic".into());
        let flags = super::OtherAdmins {
            keep: vec!["attic".into()],
            drop: vec!["mini".into()],
        };
        let all = super::split_admins(&others, &policy, &flags).unwrap();
        assert_eq!(all, (ids(&["m-x"]), ids(&["m-a"]), ids(&[])));
        // One the other side removed is never kept without a word: with
        // nobody to ask, it is said that dropping it is leaving the mesh.
        others[0].removed_there = Some(true);
        let flags = super::OtherAdmins {
            keep: vec!["attic".into()],
            drop: Vec::new(),
        };
        let settle = |answer| super::settle_admins(&others, &policy, "m-z", &flags, |_| Ok(answer));
        let asked = settle(None).unwrap_err().to_string();
        assert!(asked.contains("leave the mesh: m-a"), "{asked}");
        assert_eq!(settle(Some(true)).unwrap(), (ids(&["m-x"]), ids(&["m-a"])));
        assert!(settle(Some(false)).is_err());
        // It is this machine: it can only be kept.
        let settle = |answer| super::settle_admins(&others, &policy, "m-a", &flags, |_| Ok(answer));
        let asked = settle(None).unwrap_err().to_string();
        assert!(asked.contains("This machine was removed"), "{asked}");
        assert!(!asked.contains("leave the mesh"), "{asked}");
        assert_eq!(
            settle(Some(true)).unwrap(),
            (ids(&["m-x", "m-a"]), ids(&[]))
        );
        assert!(settle(Some(false)).is_err());
    }

    /// Once the recovery key settled a conflict, the machines the other side
    /// removed that stay are named again, and no other.
    #[test]
    fn given_a_settled_conflict_should_name_who_was_removed_there_and_stays() {
        use pu_core::mesh::policy::{Policy, RosterEntry};
        use pu_core::mesh::store::stays_here;
        let entry = |name: &str| RosterEntry {
            id: format!("m-{name}"),
            kind: pu_core::mesh::root::MemberKind::Computer,
            name: name.into(),
            cert_serial: "00".into(),
            admin: false,
            cert_not_after: None,
        };
        let mut policy = Policy::initial("x", "home", entry("mini"), 0);
        for name in ["old mini", "tower", "attic"] {
            policy.members.push(entry(name));
        }
        let [old, attic, gone] = ["old mini", "attic", "gone"].map(stays_here);
        let conflict = format!("Two admins changed the mesh. {old} {attic} {gone} Run it.");
        assert_eq!(super::still_here(&conflict, &policy), [old, attic]);
        assert!(super::still_here("Two admins.", &policy).is_empty());
        // A name is another machine's word: nothing in it reaches a terminal.
        assert!(!stays_here("mi\u{1b}[2Jni\r\n").contains(char::is_control));
        // Nor does anything that turns the direction the text reads in.
        for turn in "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}".chars() {
            assert_eq!(stays_here(&format!("mi{turn}ni")), stays_here("mini"));
        }
    }

    /// V8: approving a machine that left gives it back what it was.
    #[test]
    fn given_an_admin_that_comes_back_should_say_so() {
        let line = super::pending_line(&pu_core::protocol::PendingMember {
            member_id: "m-abcdefghijklmnop".into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            fingerprint: "m-abcdef".into(),
            name: "box".into(),
            at: 0,
            expires_at: 0,
            via: "m-holder".into(),
            returning: Some(pu_core::protocol::PendingReturn::Admin),
            needs_update: None,
        });
        assert!(
            line.contains("machine (was in this mesh, as an admin"),
            "{line}"
        );
    }
}

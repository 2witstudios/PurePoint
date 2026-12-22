//! `pu mesh`: the mesh root, joining, grants and revocation (MESH-ROOT,
//! C17–C20). Every command talks to this machine's daemon on its admin
//! surface.

use std::path::Path;

use clap::Subcommand;
use pu_core::mesh::policy::Grant;
use pu_core::mesh::store::MeshSummary;
use pu_core::protocol::{Request, Response};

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
    /// On an admin: revoke a member (by ID or name)
    Revoke {
        member: String,
        #[arg(long)]
        reason: Option<String>,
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
        #[arg(long)]
        json: bool,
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
    /// Update a member to a published release, then restart its daemon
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

/// A restart, update or wake: one answer, printed as a line.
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

fn admin_line(op: &str, member: &str, via: Option<&str>) -> String {
    use pu_core::mesh::policy::{OP_DAEMON_RESTART, OP_DAEMON_UPDATE, OP_WAKE};
    let done = match op {
        OP_DAEMON_RESTART => format!("{member} is restarting its daemon"),
        OP_DAEMON_UPDATE => format!("{member} is updating, then restarting its daemon"),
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
                                if member.admin { "  admin" } else { "" }
                            );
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
            mut ops,
            preset,
            projects,
            expires_at,
            json,
        } => {
            // A preset's group operations act on the whole machine, so with
            // --projects they are signed as their own unscoped grant (C42
            // Rev 2.8.2 ruling 11). A group operation named with --ops stays
            // in the scoped grant, which the daemon refuses.
            let mut unscoped = Vec::new();
            if let Some(preset) = preset.as_deref() {
                let expanded = pu_core::mesh::policy::presets::ops(preset).unwrap_or_default();
                let (groups, rest) = preset_split(&expanded, &ops, projects.is_some());
                for op in rest {
                    if !ops.contains(&op) {
                        ops.push(op);
                    }
                }
                unscoped = groups;
            }
            let mut grants = vec![Grant {
                from: from.clone(),
                to: to.clone(),
                ops,
                projects,
                expires_at,
            }];
            if !unscoped.is_empty() {
                grants.push(Grant {
                    from,
                    to,
                    ops: unscoped.clone(),
                    projects: None,
                    expires_at,
                });
            }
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
            json,
        } => {
            let request = |recovery_key| Request::MeshRevoke {
                member: member.clone(),
                reason: reason.clone(),
                recovery_key,
            };
            // Revoking an admin takes the paper key (MESH-ISSUE.23): asked
            // for only when the daemon says so, and never echoed.
            let reply = match client::send_request(socket, &request(None)).await? {
                Response::Error { code, message, .. } if code == RECOVERY_KEY_NEEDED => {
                    eprintln!("{message}");
                    warn_without_hub(socket).await;
                    let key = crate::tty::read_secret("Enter the recovery key: ")?;
                    send(socket, request(Some(key.trim().to_string())), json).await?
                }
                other => output::check_response(other, json)?,
            };
            print_policy(&reply, json)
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
            json,
        } => {
            let member = waiting_member(socket, member).await?;
            let request = Request::MeshApprove {
                member,
                preset,
                ops,
                to,
            };
            print_policy(&send(socket, request, json).await?, json)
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
        } => admin_op(socket, Request::MeshUpdate { member, version }, json).await,
        MeshAction::Wake { member, via, json } => {
            admin_op(socket, Request::MeshWake { member, via }, json).await
        }
        MeshAction::Recover { json } => {
            warn_without_hub(socket).await;
            // One line, not echoed on a terminal.
            let key = crate::tty::read_secret("Enter the recovery key: ")?;
            let reply = send(
                socket,
                Request::MeshRecover {
                    recovery_key: key.trim().to_string(),
                },
                json,
            )
            .await?;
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
/// Splits preset operations `expanded` into the group operations to grant
/// unscoped and the rest. Unscoped (no `--projects`), nothing is split. A
/// group operation already named in `explicit` is left where it was named.
fn preset_split(
    expanded: &[String],
    explicit: &[String],
    scoped: bool,
) -> (Vec<String>, Vec<String>) {
    expanded.iter().cloned().partition(|op| {
        scoped && pu_core::mesh::policy::GROUP_OPS.contains(&op.as_str()) && !explicit.contains(op)
    })
}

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
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let request: Request = serde_json::from_str(request)?;
    let call = Request::MeshPeerCall {
        member,
        request: Box::new(request),
    };
    let stream = client::connect(socket).await.map_err(CliError::Io)?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_vec(&call)?;
    line.push(b'\n');
    write.write_all(&line).await.map_err(CliError::Io)?;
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

fn print_summary(mesh: &MeshSummary) {
    println!("Mesh {} ({})", mesh.mesh_id, mesh.name);
    println!("  root fingerprint  {}", mesh.root_fingerprint);
    println!(
        "  this machine      {}{}",
        mesh.member_id,
        if mesh.admin { " (admin)" } else { "" }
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
    match_waiting(&pending, named).map_err(CliError::Other)
}

fn match_waiting(
    pending: &[pu_core::protocol::PendingMember],
    named: String,
) -> Result<String, String> {
    let mut shown = pending.iter().filter(|p| p.fingerprint == named);
    match (shown.next(), shown.next()) {
        (Some(one), None) => Ok(one.member_id.clone()),
        (Some(_), Some(_)) => Err(format!(
            "two joins show {named}: name the whole member ID from `pu mesh pending`"
        )),
        _ => Ok(named),
    }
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
        version, revoked, ..
    } = reply
    {
        println!("Policy version {version}");
        for id in revoked {
            println!("  revoked {id}");
        }
    }
    Ok(())
}

fn print_json(reply: &Response) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(reply)?);
    Ok(())
}

fn unexpected<T>(reply: Response) -> Result<T, CliError> {
    Err(CliError::Other(format!("unexpected reply: {reply:?}")))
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

    use super::{ServiceReport, admin_line, preset_split};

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
    use pu_core::mesh::policy::{GROUP_OPS, presets};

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
        });
        assert!(
            line.starts_with("d-abcdef  phone  phone or tablet  invite used at 09:41"),
            "{line}"
        );
        assert!(line.contains("d-abcdefghijklmnop"), "{line}");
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
        });
        assert!(
            line.contains("machine (was in this mesh, as an admin"),
            "{line}"
        );
    }

    #[test]
    fn given_the_code_a_machine_shows_should_name_its_join() {
        let waiting = |member_id: &str| pu_core::protocol::PendingMember {
            member_id: member_id.into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            fingerprint: pu_core::mesh::join::fingerprint(member_id),
            name: "box".into(),
            at: 0,
            expires_at: 0,
            via: "m-holder".into(),
            returning: None,
        };
        let one = [waiting("m-abcdefgh"), waiting("m-zzzzzzgh")];
        let named = |pending: &[_], name: &str| super::match_waiting(pending, name.into());
        assert_eq!(named(&one, "m-abcdef"), Ok("m-abcdefgh".into()));
        assert_eq!(named(&one, "m-abcdefgh"), Ok("m-abcdefgh".into()));
        assert_eq!(named(&one, "m-other"), Ok("m-other".into()));
        let two = [waiting("m-abcdefgh"), waiting("m-abcdefij")];
        assert!(named(&two, "m-abcdef").is_err());
    }

    /// Ruling 11 (Rev 2.8.2): a preset limited to projects grants its group
    /// operations unscoped and the rest scoped; unscoped, nothing splits; a
    /// group operation named with --ops is not moved out of the scoped grant.
    #[test]
    fn given_a_preset_with_group_operations_limited_to_projects_should_split_them_out() {
        let manage = presets::ops("manage").unwrap();
        let (groups, rest) = preset_split(&manage, &[], true);
        // Manage's group operations (an admin's own `mesh_join` is in no
        // preset).
        assert_eq!(groups, ["projects", "machine_home", "push_register"]);
        assert!(groups.iter().all(|op| GROUP_OPS.contains(&op.as_str())));
        assert_eq!(
            groups.len(),
            GROUP_OPS
                .iter()
                .filter(|op| manage.iter().any(|m| m == *op))
                .count()
        );
        assert!(rest.iter().all(|op| !GROUP_OPS.contains(&op.as_str())));
        assert_eq!(groups.len() + rest.len(), manage.len());

        let (groups, rest) = preset_split(&manage, &[], false);
        assert!(groups.is_empty());
        assert_eq!(rest, manage);

        let named = vec!["projects".to_string()];
        let (groups, _) = preset_split(&manage, &named, true);
        assert!(!groups.contains(&"projects".to_string()));

        // View and Control have no group operation.
        for preset in ["view", "control"] {
            let (groups, _) = preset_split(&presets::ops(preset).unwrap(), &[], true);
            assert!(groups.is_empty(), "{preset}: {groups:?}");
        }
    }
}

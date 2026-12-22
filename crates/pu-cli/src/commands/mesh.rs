//! `pu mesh`: the mesh root, joining, grants and revocation (MESH-ROOT,
//! C17–C20). Every command talks to this machine's daemon on its admin
//! surface; enrolments and policy pushes reach a member over SSH, where
//! `pu mesh join --stdio` and `pu mesh policy apply --stdin` answer.
//!
//! MESH-SSH: `pu mesh join --ssh <machine>` runs on an admin and enrols a
//! registered SSH machine, the SSH login standing as proof of control; the
//! machine then records its member ID (R14). `pu mesh relay` is the far end
//! of the mesh's SSH route.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use pu_core::mesh::join::{JoinBundle, SignedJoinRequest};
use pu_core::mesh::policy::{Envelope, Grant};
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
    /// On an admin: sign a join request file (`pu mesh join --request`)
    Sign {
        /// The request file from `pu mesh join --request`
        request: PathBuf,
    },
    /// Join a mesh. On an admin, `--ssh <machine>` enrols a registered SSH
    /// machine (`ssh <host> pu mesh join --stdio`); offline, a machine
    /// prints a request (`--request`) and joins with the bundle an admin
    /// signed (`--bundle`)
    Join {
        /// On an admin: enrol this registered SSH machine (`pu machine add`)
        #[arg(long, conflicts_with_all = ["request", "bundle", "stdio"])]
        ssh: Option<String>,
        /// Print this machine's signed join request
        #[arg(long, conflicts_with_all = ["bundle", "stdio"])]
        request: bool,
        /// Join with the bundle an admin signed
        #[arg(long, conflicts_with = "stdio")]
        bundle: Option<PathBuf>,
        /// The far end of `--ssh`: print the request, read the bundle from
        /// stdin, join
        #[arg(long, hide = true)]
        stdio: bool,
        #[arg(long)]
        json: bool,
    },
    /// The far end of the mesh's SSH route: carry this machine's mesh edge
    /// on stdin and stdout (`ssh <host> pu mesh relay`). Never starts a
    /// daemon
    #[command(hide = true)]
    Relay,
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
        /// Push the new policy to these members over SSH
        #[arg(long = "push-ssh")]
        push_ssh: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: give a member (by ID or name) a new name, the one
    /// every computer shows and addresses use
    Rename {
        member: String,
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Distribute or apply a signed policy
    Policy {
        #[command(subcommand)]
        action: PolicyAction,
    },
    /// Phones and tablets: invites and an admin's approvals (C46)
    Device {
        #[command(subcommand)]
        action: DeviceAction,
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

#[derive(Subcommand)]
pub enum PolicyAction {
    /// Send this machine's policy to members over SSH
    Push {
        /// Members reachable over SSH
        #[arg(long = "ssh", required = true)]
        hosts: Vec<String>,
        /// Report each member on stderr
        #[arg(long)]
        json: bool,
    },
    /// Apply a signed policy (a file, or stdin with --stdin)
    Apply {
        file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
    },
}

#[derive(Subcommand)]
pub enum DeviceAction {
    /// Show a single-use invite for a phone or tablet to scan (5 minutes)
    Invite {
        #[arg(long)]
        json: bool,
    },
    /// The device joins waiting for an admin
    Pending {
        #[arg(long)]
        json: bool,
    },
    /// On an admin: add a pending device to the mesh
    Approve {
        /// The device's member ID (`d-…`)
        member: String,
        /// What it may do: view (the default), control or manage
        #[arg(long, value_parser = ["view", "control", "manage"], conflicts_with = "ops")]
        preset: Option<String>,
        /// Operation names instead of a preset, comma-separated
        #[arg(long, value_delimiter = ',')]
        ops: Option<Vec<String>>,
        /// The machine it may use (a member ID); every machine by default
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// On an admin: refuse a pending device
    Refuse {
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
    if let MeshAction::Relay = action {
        return relay(socket).await;
    }
    daemon_ctrl::ensure_daemon(socket).await?;
    match action {
        MeshAction::Relay => unreachable!("served above, with no daemon started"),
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
                    mesh: Some(mesh),
                    policy,
                    sessions,
                    listening,
                    hub,
                    ..
                } => {
                    print_summary(mesh);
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
        MeshAction::Sign { request } => {
            let request: SignedJoinRequest =
                serde_json::from_str(&std::fs::read_to_string(&request)?)?;
            match send(socket, Request::MeshSign { request }, false).await? {
                Response::MeshSigned {
                    bundle,
                    member_id,
                    name,
                } => {
                    eprintln!("Signed {member_id} ({name})");
                    println!("{}", serde_json::to_string(&bundle)?);
                    Ok(())
                }
                other => unexpected(other),
            }
        }
        MeshAction::Join {
            ssh,
            request,
            bundle,
            stdio,
            json,
        } => {
            if request {
                let request = join_request(socket).await?;
                println!("{}", serde_json::to_string_pretty(&request)?);
                return Ok(());
            }
            if let Some(machine) = ssh {
                return enrol_over_ssh(socket, &machine, json).await;
            }
            let bundle: JoinBundle = match (bundle, stdio) {
                (Some(path), false) => serde_json::from_str(&std::fs::read_to_string(path)?)?,
                (None, true) => {
                    // One line each way: the request out, the bundle in.
                    let request = join_request(socket).await?;
                    println!("{}", serde_json::to_string(&request)?);
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    serde_json::from_str(line.trim()).map_err(|e| {
                        CliError::Other(format!("the admin's reply is not a join bundle: {e}"))
                    })?
                }
                _ => {
                    return Err(CliError::Other(
                        "give --ssh <machine>, --request or --bundle <file>".into(),
                    ));
                }
            };
            let reply = send(
                socket,
                Request::MeshJoin {
                    bundle: Some(bundle),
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
                println!("Joined; this machine now trusts this mesh root:");
                print_summary(mesh);
            }
            Ok(())
        }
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
            push_ssh,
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
            print_policy(&reply, json)?;
            if let Response::MeshPolicyResult { envelope, .. } = &reply {
                push(envelope, &push_ssh, json).await?;
            }
            Ok(())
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
        MeshAction::Policy { action } => match action {
            PolicyAction::Push { hosts, json } => {
                // Through the daemon, never from disk (MESH-ISSUE.24).
                match send(socket, Request::MeshPolicyGet, json).await? {
                    Response::MeshPolicyResult { envelope, .. } => {
                        push(&envelope, &hosts, json).await
                    }
                    other => unexpected(other),
                }
            }
            PolicyAction::Apply { file, stdin } => {
                let text = match (file, stdin) {
                    (Some(path), false) => std::fs::read_to_string(path)?,
                    (None, true) => read_stdin()?,
                    _ => return Err(CliError::Other("give a policy file or --stdin".into())),
                };
                let envelope: Envelope = serde_json::from_str(&text)?;
                let reply = send(socket, Request::MeshPolicyApply { envelope }, false).await?;
                print_policy(&reply, false)
            }
        },
        MeshAction::Device { action } => device(socket, action).await,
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

async fn join_request(socket: &Path) -> Result<SignedJoinRequest, CliError> {
    match send(socket, Request::MeshJoin { bundle: None }, false).await? {
        Response::MeshJoinRequestResult { request } => Ok(request),
        other => unexpected(other),
    }
}

/// Send the policy to each host over SSH, reporting each (on stderr with
/// `--json`, so stdout stays one JSON document).
async fn push(envelope: &Envelope, hosts: &[String], json: bool) -> Result<(), CliError> {
    let body = serde_json::to_vec(envelope)?;
    let mut failed = 0;
    for host in hosts {
        match ssh_exchange(host, &["mesh", "policy", "apply", "--stdin"], &body).await {
            Ok(_) if json => eprintln!("{host}: policy applied"),
            Ok(_) => println!("{host}: policy applied"),
            Err(error) => {
                failed += 1;
                eprintln!("{host}: {error}");
            }
        }
    }
    if failed > 0 {
        return Err(CliError::Other(format!(
            "{failed} of {} members did not take the policy",
            hosts.len()
        )));
    }
    Ok(())
}

/// `pu mesh join --ssh <machine>` (MESH-SSH): on an admin, enrol a
/// registered SSH machine. The daemon does it (`MeshJoinSsh`), as it does
/// for the apps' Enrol.
async fn enrol_over_ssh(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    let reply = send(
        socket,
        Request::MeshJoinSsh {
            machine: name.to_string(),
        },
        json,
    )
    .await?;
    if json {
        return print_json(&reply);
    }
    match reply {
        Response::MeshEnrolled {
            machine,
            member_id,
            name,
        } => {
            println!(
                "Enrolled {machine} as {member_id} ({name}): --machine {machine} now uses mesh sessions, with SSH as one route"
            );
            Ok(())
        }
        other => unexpected(other),
    }
}

/// `pu mesh relay`: hand this connection to the daemon's mesh edge and
/// copy stdin and stdout to and from it. Stdout carries only edge bytes;
/// a refusal goes to stderr, with exit 69 when no daemon answers.
async fn relay(socket: &Path) -> Result<(), CliError> {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let stream = match crate::client::connect(socket).await {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!("error: no daemon at {} ({e})", socket.display());
            std::process::exit(super::daemon_proxy::EXIT_NO_DAEMON);
        }
    };
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_vec(&Request::MeshRelay)?;
    line.push(b'\n');
    write.write_all(&line).await?;
    let mut read = tokio::io::BufReader::new(read);
    let mut reply = String::new();
    read.read_line(&mut reply).await?;
    match serde_json::from_str::<Response>(reply.trim()) {
        Ok(Response::Ok) => {}
        Ok(Response::Error { code, message, .. }) => {
            return Err(CliError::DaemonError {
                code,
                message,
                detail: None,
            });
        }
        _ => {
            return Err(CliError::Other(format!(
                "unexpected reply: {}",
                reply.trim()
            )));
        }
    }
    let mut stdout = tokio::io::stdout();
    if !read.buffer().is_empty() {
        stdout.write_all(read.buffer()).await?;
    }
    let mut read = read.into_inner();
    let upload = tokio::spawn(async move {
        tokio::io::copy(&mut tokio::io::stdin(), &mut write).await?;
        write.shutdown().await
    });
    tokio::io::copy(&mut read, &mut stdout).await?;
    stdout.flush().await?;
    upload.abort();
    Ok(())
}

/// Run `pu <args>` on `host` over SSH with `input` on its stdin; its stdout.
async fn ssh_exchange(host: &str, args: &[&str], input: &[u8]) -> Result<Vec<u8>, CliError> {
    use tokio::io::AsyncWriteExt as _;
    let mut child = tokio::process::Command::from(pu_core::process::command("ssh"))
        .arg("-T")
        // The host is never an option, whatever it starts with.
        .arg("--")
        .arg(host)
        .arg("pu")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map_err(|e| CliError::Other(format!("could not run ssh: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input).await?;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        return Err(CliError::Other(format!(
            "`ssh {host} pu {}` failed ({})",
            args.join(" "),
            out.status
        )));
    }
    Ok(out.stdout)
}

fn read_stdin() -> Result<String, CliError> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text)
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

/// One held join as `pu mesh device pending` lists it (Rev 2.8.6 ruling
/// 28): the code the phone shows, its name, when the invite was used and
/// where, and the ID to approve.
fn pending_line(device: &pu_core::protocol::PendingDevice) -> String {
    let used = chrono::DateTime::from_timestamp(device.at, 0)
        .map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".into());
    format!(
        "{}  {}  invite used at {used}  via {}  ({})",
        device.fingerprint, device.name, device.via, device.member_id
    )
}

async fn device(socket: &Path, action: DeviceAction) -> Result<(), CliError> {
    let print_pending = |reply: &Response, json: bool| -> Result<(), CliError> {
        if json {
            return print_json(reply);
        }
        match reply {
            Response::MeshDevicePendingResult { pending } if pending.is_empty() => {
                println!("No device is waiting");
            }
            Response::MeshDevicePendingResult { pending } => {
                for device in pending {
                    println!("{}", pending_line(device));
                }
                println!(
                    "Compare the code with the one on the phone before approving. If the phone \
                     says someone else used the invite, refuse."
                );
            }
            other => return unexpected(other.clone()),
        }
        Ok(())
    };
    match action {
        DeviceAction::Invite { json } => {
            let reply = send(socket, Request::MeshDeviceInvite, json).await?;
            if json {
                return print_json(&reply);
            }
            let Response::MeshDeviceInviteResult { payload, .. } = reply else {
                return unexpected(reply);
            };
            let (qr, _) = crate::tty::render_qr(&payload)?;
            println!("{qr}");
            println!("Scan it in PurePoint on the phone or tablet within 5 minutes.");
            println!("Then approve it on an admin: pu mesh device approve <d-…>");
            Ok(())
        }
        DeviceAction::Pending { json } => {
            let reply = send(socket, Request::MeshDevicePending, json).await?;
            print_pending(&reply, json)
        }
        DeviceAction::Approve {
            member,
            preset,
            ops,
            to,
            json,
        } => {
            let reply = send(
                socket,
                Request::MeshDeviceApprove {
                    member,
                    preset,
                    ops,
                    to,
                },
                json,
            )
            .await?;
            print_policy(&reply, json)
        }
        DeviceAction::Refuse { member, json } => {
            let reply = send(socket, Request::MeshDeviceRefuse { member }, json).await?;
            print_pending(&reply, json)
        }
    }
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
        let line = super::pending_line(&pu_core::protocol::PendingDevice {
            member_id: "d-abcdefghijklmnop".into(),
            fingerprint: pu_core::mesh::join::fingerprint("d-abcdefghijklmnop"),
            name: "phone".into(),
            at,
            expires_at: at + 86_400,
            via: "m-holder".into(),
        });
        assert!(
            line.starts_with("d-abcdef  phone  invite used at 09:41"),
            "{line}"
        );
        assert!(line.contains("d-abcdefghijklmnop"), "{line}");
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

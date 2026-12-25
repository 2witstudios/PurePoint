//! MESH-ADMIN (P6, C51): an admin looks after a computer from any other.
//!
//! - Local admin requests (`pu mesh restart|update|wake`, Devices):
//!   `MeshRestart`, `MeshUpdate` and `MeshWake` route one operation to the
//!   target (or to a relay on its network, for a wake), or run it here when
//!   they name this computer.
//! - The operations, each granted by name only (admins hold every grant):
//!   `daemon_restart`, `daemon_update` and `wake`. Each is authorized when
//!   it arrives and audited like any peer request. How an update goes is in
//!   [`super::machine_update`].
//! - A restart stops the server as a shutdown does (agents suspend and
//!   resume), then `pu-engine`'s main starts the daemon again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pu_core::mesh::policy::{OP_DAEMON_RESTART, OP_DAEMON_UPDATE, OP_WAKE};
use pu_core::mesh::wake::{Network, WakeTarget, reaches};
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use super::Engine;
use crate::engine_state::codes::{NO_WAKE_ADDRESS, NOT_ON_LAN, WAKE_FAILED};
use crate::principal::Principal;

/// How long a relayed admin operation may take to be accepted.
const CALL_DEADLINE: Duration = Duration::from_secs(30);
/// The reply goes out before the restart starts.
const RESTART_AFTER: Duration = Duration::from_millis(300);
/// The release installer `script` (`install.sh` or `install.ps1`) as it is
/// in the release tagged `version`: the one being installed when an admin
/// names it, else the running one's. Never `main`'s, whose copy carries the
/// public key the archive is checked against and isn't pinned to any
/// release (review of MESH-ADMIN).
fn installer_url(script: &str, version: Option<&str>) -> String {
    let tag = version.unwrap_or(pu_core::VERSION);
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    format!("https://raw.githubusercontent.com/2witstudios/PurePoint/v{tag}/scripts/{script}")
}

/// A restart asked for (C51): the server stops as on `Shutdown`, then main
/// starts the daemon again.
#[derive(Debug, Default)]
pub struct RestartSignal {
    requested: AtomicBool,
    notify: tokio::sync::Notify,
}

fn error(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

impl Engine {
    /// Ask the server to stop and the daemon to start again.
    pub fn request_restart(&self) {
        self.restart.requested.store(true, Ordering::SeqCst);
        self.restart.notify.notify_one();
    }

    /// Whether a restart was asked for (main, after the server stops).
    pub fn restart_requested(&self) -> bool {
        self.restart.requested.load(Ordering::SeqCst)
    }

    /// Resolves once a restart is asked for (the server's accept loop).
    pub async fn restart_wanted(&self) {
        self.restart.notify.notified().await;
    }

    /// Every member's last published wake interfaces.
    pub(crate) fn mesh_wake(&self) -> &crate::mesh::wake::WakeBook {
        &self.mesh_wake
    }

    fn restart_soon(&self) {
        let Some(engine) = self.mesh_self.get().cloned() else {
            self.request_restart();
            return;
        };
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_AFTER).await;
            if let Some(engine) = engine.upgrade() {
                engine.request_restart();
            }
        });
    }

    /// This computer's member ID, when it is in a mesh.
    pub(super) fn mesh_me(&self) -> Option<String> {
        self.mesh_identity()
            .ok()
            .map(|identity| identity.me.member_id)
    }

    pub(crate) async fn handle_mesh_admin(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        match request {
            Request::MeshRestart { member } => {
                self.route_admin(OP_DAEMON_RESTART, &member, Request::DaemonRestart)
                    .await
            }
            Request::MeshUpdate { member, version } => {
                self.route_update(&member, Request::DaemonUpdate { version })
                    .await
            }
            Request::MeshUpdateStatus { member } => {
                self.route_update(&member, Request::DaemonUpdateStatus)
                    .await
            }
            Request::MeshWake { member, via } => self.wake_member(&member, via.as_deref()).await,
            Request::DaemonRestart => {
                tracing::info!(by = %principal.key(), "restarting the daemon");
                self.restart_soon();
                Response::Ok
            }
            Request::DaemonUpdate { version } => self.start_update(principal, version).await,
            Request::DaemonUpdateStatus => self.update_status(),
            request @ Request::ReportAppUpdate { .. } => self.report_app_update(request),
            Request::Wake { member } => self.send_wake(&member).await,
            other => error(
                "INVALID_ARGUMENT",
                format!("not a mesh admin request: {other:?}"),
            ),
        }
    }

    /// `op` on `member`: here when it names this computer, else over the
    /// mesh, audited either way.
    async fn route_admin(&self, op: &str, member: &str, request: Request) -> Response {
        let member_id = match self.resolve_member(member) {
            Ok(id) => id,
            Err(refusal) => return *refusal,
        };
        let answer = if self.mesh_me().as_deref() == Some(member_id.as_str()) {
            Box::pin(self.handle_mesh_admin(&Principal::Local, request)).await
        } else {
            self.call_member(&member_id, &request).await
        };
        self.admin_outcome(op, &member_id, None, answer)
    }

    /// `DaemonUpdate` or `DaemonUpdateStatus` on `member`, answered as
    /// `UpdateStatus` with its member ID.
    async fn route_update(&self, member: &str, request: Request) -> Response {
        let member_id = match self.resolve_member(member) {
            Ok(id) => id,
            Err(refusal) => return *refusal,
        };
        let starts = matches!(request, Request::DaemonUpdate { .. });
        let answer = if self.mesh_me().as_deref() == Some(member_id.as_str()) {
            Box::pin(self.handle_mesh_admin(&Principal::Local, request)).await
        } else {
            self.call_member(&member_id, &request).await
        };
        if starts {
            self.audit_admin(OP_DAEMON_UPDATE, &member_id, None, &answer);
        }
        let update = match answer {
            Response::UpdateStatus { update, .. } => update.and_then(super::machine_update::tidy),
            // v0.19: it started one, and has no way to say how it goes.
            Response::Ok if starts => None,
            Response::Error { ref code, .. } if !starts && code == "PARSE_ERROR" => None,
            Response::Error { .. } => return answer,
            _ => return crate::mesh::peer::PeerError::answer_lost(&member_id).into_response(),
        };
        Response::UpdateStatus {
            member: Some(member_id),
            update,
        }
    }

    fn admin_outcome(
        &self,
        op: &str,
        member_id: &str,
        via: Option<&str>,
        answer: Response,
    ) -> Response {
        self.audit_admin(op, member_id, via, &answer);
        match answer {
            Response::Error { .. } => answer,
            _ => Response::MeshAdminResult {
                op: op.to_string(),
                member: member_id.to_string(),
                via: via.map(str::to_string),
            },
        }
    }

    fn audit_admin(&self, op: &str, member_id: &str, via: Option<&str>, answer: &Response) {
        let outcome = match answer {
            Response::Error { code, .. } => code.as_str(),
            _ => "ok",
        };
        self.mesh_audit(format!(
            "admin op={op} member={} via={} outcome={}",
            crate::mesh::ingress::field(member_id),
            crate::mesh::ingress::field(via.unwrap_or("-")),
            crate::mesh::ingress::field(outcome),
        ));
    }

    /// One request to `member` over the mesh, and its one-line answer.
    async fn call_member(&self, member: &str, request: &Request) -> Response {
        let Some(engine) = self.mesh_self.get().and_then(std::sync::Weak::upgrade) else {
            return error(
                crate::engine_state::codes::NOT_IN_MESH,
                "this machine is not in a mesh",
            );
        };
        let asked = tokio::time::timeout(CALL_DEADLINE, async {
            let route = engine.mesh_route(member).await?;
            let (read, mut write, _in_use) = route.open().await?;
            let mut line = serde_json::to_vec(request).unwrap_or_default();
            line.push(b'\n');
            crate::mesh::peer::send_request_line(&mut write, &line, member).await?;
            let mut answer = String::new();
            BufReader::new(read)
                .take(1024 * 1024)
                .read_line(&mut answer)
                .await
                .map_err(|_| crate::mesh::peer::PeerError::answer_lost(member))?;
            Ok::<_, crate::mesh::peer::PeerError>(answer)
        })
        .await;
        match asked {
            Err(_) => error(
                "TIMEOUT",
                format!(
                    "{member} did not answer within {} s",
                    CALL_DEADLINE.as_secs()
                ),
            ),
            Ok(Err(e)) => error(&e.code, e.message),
            Ok(Ok(line)) => serde_json::from_str(line.trim()).unwrap_or_else(|_| {
                crate::mesh::peer::PeerError::answer_lost(member).into_response()
            }),
        }
    }

    /// `pu mesh wake`: from `via`, or this computer, or the first online
    /// computer on one of `member`'s networks.
    async fn wake_member(&self, member: &str, via: Option<&str>) -> Response {
        let member_id = match self.resolve_member(member) {
            Ok(id) => id,
            Err(refusal) => return *refusal,
        };
        let Some(published) = self.mesh_wake.get(&member_id) else {
            return self.admin_outcome(
                OP_WAKE,
                &member_id,
                None,
                error(
                    NO_WAKE_ADDRESS,
                    format!("{member_id} has not published where to wake it: it must have been online, linked to the hub, since this version"),
                ),
            );
        };
        let me = self.mesh_me();
        let request = Request::Wake {
            member: member_id.clone(),
        };
        let relays: Vec<String> = match via {
            Some(via) => match self.resolve_member(via) {
                Ok(id) => vec![id],
                Err(refusal) => return *refusal,
            },
            None => {
                let mut relays = Vec::new();
                if reaches(&published.targets, &crate::mesh::wake::own_networks()) {
                    relays.extend(me.clone());
                }
                relays.extend(self.relays_on(&published.targets, &member_id, me.as_deref()));
                relays
            }
        };
        if relays.is_empty() {
            return self.admin_outcome(
                OP_WAKE,
                &member_id,
                None,
                error(
                    NOT_ON_LAN,
                    format!("no online machine is on {member_id}'s network: wake it from one that is, with `--via`"),
                ),
            );
        }
        let mut last = None;
        for relay in relays {
            let answer = if me.as_deref() == Some(relay.as_str()) {
                Box::pin(self.handle_mesh_admin(&Principal::Local, request.clone())).await
            } else {
                self.call_member(&relay, &request).await
            };
            if !matches!(answer, Response::Error { .. }) {
                return self.admin_outcome(OP_WAKE, &member_id, Some(&relay), answer);
            }
            last = Some((relay, answer));
        }
        let (relay, answer) = last.expect("at least one relay was tried");
        self.admin_outcome(OP_WAKE, &member_id, Some(&relay), answer)
    }

    /// Online computers, as the hub reports them, with an address on one of
    /// `targets`' networks.
    fn relays_on(&self, targets: &[WakeTarget], member: &str, me: Option<&str>) -> Vec<String> {
        let presence = if self.is_mesh_hub() {
            self.mesh_hub_links.presence()
        } else {
            self.mesh_link.presence()
        };
        let networks: Vec<Network> = targets
            .iter()
            .filter_map(|target| Network::parse(&target.network))
            .collect();
        presence
            .into_iter()
            .filter(|entry| {
                entry.online && entry.member_id != member && Some(entry.member_id.as_str()) != me
            })
            .filter(|entry| {
                entry
                    .addresses
                    .iter()
                    .filter_map(|address| address.parse::<std::net::SocketAddr>().ok())
                    .any(|address| match address.ip() {
                        std::net::IpAddr::V4(ip) => networks.iter().any(|n| n.contains(ip)),
                        std::net::IpAddr::V6(_) => false,
                    })
            })
            .map(|entry| entry.member_id)
            .collect()
    }

    /// The relay's side of a wake: `member` must be on the roster and not
    /// revoked, and the packets go only to the targets this computer
    /// recorded for it from the hub (code review 4: a caller can't aim them
    /// at other machines), only on this computer's own networks.
    async fn send_wake(&self, member: &str) -> Response {
        let Some(policy) = self.mesh_policy() else {
            return error(
                crate::engine_state::codes::NOT_IN_MESH,
                "this machine is not in a mesh",
            );
        };
        let Some(entry) = policy.member(member) else {
            return error("MESH", format!("{member} is not in the mesh"));
        };
        if policy.is_revoked(&entry.id, &entry.cert_serial) {
            return error(
                crate::engine_state::codes::REVOKED,
                format!("{member} is revoked"),
            );
        }
        let Some(published) = self.mesh_wake.get(&entry.id) else {
            return error(
                NO_WAKE_ADDRESS,
                format!("this machine has no wake address recorded for {member}"),
            );
        };
        let targets = published.targets;
        let sent = tokio::task::spawn_blocking(move || crate::mesh::wake::send(&targets)).await;
        match sent {
            Ok(Ok(count)) => {
                tracing::info!(member, count, "sent wake packets");
                Response::Ok
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => error(
                NOT_ON_LAN,
                format!("this machine is not on {member}'s network"),
            ),
            Ok(Err(e)) => error(WAKE_FAILED, e.to_string()),
            Err(e) => error(WAKE_FAILED, e.to_string()),
        }
    }
}

/// The installer command for this daemon, or why it can't update itself:
/// only a daemon from a release install (`pu-engine` in `~/.pu/bin`, or
/// `PU_INSTALL_DIR`) updates with the release installer.
pub(super) fn update_command(version: Option<&str>) -> Result<tokio::process::Command, String> {
    if let Some(version) = version.filter(|version| !super::machine_update::is_version(version)) {
        return Err(format!("{version:?} is not a release version."));
    }
    let engine = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = engine
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    let release_dir = pu_core::paths::home_dir()
        .map(|home| home.join(".pu").join("bin"))
        .map_err(|e| e.to_string())?;
    let same = |a: &std::path::Path, b: &std::path::Path| {
        pu_core::canon::canonicalize(a).ok() == pu_core::canon::canonicalize(b).ok()
    };
    // On a Mac only the app fills that folder: there is no release archive.
    if cfg!(target_os = "macos") || !same(&dir, &release_dir) {
        return Err("PurePoint there can't be updated from another machine: neither its app nor the release installer manages it. Update it on that machine.".into());
    }
    let mut command = if cfg!(windows) {
        let mut command =
            tokio::process::Command::from(pu_core::process::command("powershell.exe"));
        command.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &installer_script(true, &installer_url("install.ps1", version)),
        ]);
        command
    } else {
        let mut command = tokio::process::Command::from(pu_core::process::command("sh"));
        command.args([
            "-c",
            &installer_script(false, &installer_url("install.sh", version)),
        ]);
        command
    };
    command.env("PU_INSTALL_DIR", &dir);
    match version {
        Some(version) => command.env("PU_VERSION", version),
        None => command.env_remove("PU_VERSION"),
    };
    Ok(command)
}

/// The shell script that downloads the installer at `url` to a file and
/// then runs it, failing (nonzero exit) if either step fails (code review
/// 3): a piped `curl | sh` reports the shell's status, so a failed download
/// read as success and restarted the daemon on the old binary. The download
/// is tried three times, each given up when nothing arrives for 30 s, and
/// its last error line says why it failed.
fn installer_script(windows: bool, url: &str) -> String {
    const FAILED: &str = "The installer could not be downloaded from GitHub";
    if windows {
        format!(
            "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; \
             [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; \
             $f = Join-Path ([IO.Path]::GetTempPath()) ('pu-install-' + [guid]::NewGuid() + '.ps1'); \
             try {{ \
             for ($try = 1; ; $try++) {{ \
             try {{ Invoke-WebRequest -UseBasicParsing -TimeoutSec 30 -Uri '{url}' -OutFile $f; break }} \
             catch {{ if ($try -ge 3) {{ [Console]::Error.WriteLine('{FAILED}: ' + $_.Exception.Message); exit 1 }}; Start-Sleep -Seconds 1 }} }}; \
             & $f; if (-not $?) {{ exit 1 }} }} \
             finally {{ Remove-Item -Force -ErrorAction SilentlyContinue $f }}"
        )
    } else {
        format!(
            "set -eu; f=$(mktemp); trap 'rm -f \"$f\"' EXIT; n=1; \
             until curl -fsSL --connect-timeout 30 --speed-limit 1 --speed-time 30 '{url}' -o \"$f\"; do \
             [ \"$n\" -lt 3 ] || {{ echo '{FAILED}' >&2; exit 1; }}; n=$((n + 1)); sleep 1; done; \
             sh \"$f\""
        )
    }
}

#[cfg(test)]
#[path = "mesh_admin_tests.rs"]
mod tests;

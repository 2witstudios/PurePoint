//! MESH-ADMIN (P6, C51): an admin looks after a computer from any other.
//!
//! - Local admin requests (`pu mesh restart|update|wake`, Devices):
//!   `MeshRestart`, `MeshUpdate` and `MeshWake` route one operation to the
//!   target (or to a relay on its network, for a wake), or run it here when
//!   they name this computer.
//! - The operations, each granted by name only (admins hold every grant):
//!   `daemon_restart`, `daemon_update` and `wake`. Each is authorized when
//!   it arrives and audited like any peer request; the restart an update
//!   ends with is fenced again by the caller's revocation before it runs.
//! - A restart stops the server as a shutdown does (agents suspend and
//!   resume), then `pu-engine`'s main starts the daemon again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pu_core::mesh::policy::{OP_DAEMON_RESTART, OP_DAEMON_UPDATE, OP_WAKE};
use pu_core::mesh::wake::{Network, WakeTarget, reaches};
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::Engine;
use crate::engine_state::codes::{NO_WAKE_ADDRESS, NOT_ON_LAN, UPDATE_UNSUPPORTED, WAKE_FAILED};
use crate::principal::Principal;

/// How long a relayed admin operation may take to be accepted.
const CALL_DEADLINE: Duration = Duration::from_secs(30);
/// How long an update's installer may run.
const UPDATE_DEADLINE: Duration = Duration::from_secs(600);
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
    fn mesh_me(&self) -> Option<String> {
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
                self.route_admin(OP_DAEMON_UPDATE, &member, Request::DaemonUpdate { version })
                    .await
            }
            Request::MeshWake { member, via } => self.wake_member(&member, via.as_deref()).await,
            Request::DaemonRestart => {
                tracing::info!(by = %principal.key(), "restarting the daemon");
                self.restart_soon();
                Response::Ok
            }
            Request::DaemonUpdate { version } => self.start_update(principal, version),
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

    fn admin_outcome(
        &self,
        op: &str,
        member_id: &str,
        via: Option<&str>,
        answer: Response,
    ) -> Response {
        let outcome = match &answer {
            Response::Error { code, .. } => code.clone(),
            _ => "ok".into(),
        };
        self.mesh_audit(format!(
            "admin op={op} member={} via={} outcome={}",
            crate::mesh::ingress::field(member_id),
            crate::mesh::ingress::field(via.unwrap_or("-")),
            crate::mesh::ingress::field(&outcome),
        ));
        match answer {
            Response::Error { .. } => answer,
            _ => Response::MeshAdminResult {
                op: op.to_string(),
                member: member_id.to_string(),
                via: via.map(str::to_string),
            },
        }
    }

    /// One request to `member` over the mesh, and its one-line answer.
    async fn call_member(&self, member: &str, request: &Request) -> Response {
        let Some(engine) = self.mesh_self.get().and_then(std::sync::Weak::upgrade) else {
            return error(
                crate::engine_state::codes::NOT_IN_MESH,
                "this computer is not in a mesh",
            );
        };
        let asked = tokio::time::timeout(CALL_DEADLINE, async {
            let route = engine.mesh_route(member).await?;
            let (read, mut write, _in_use) = route.open().await?;
            let unreachable = |e: std::io::Error| {
                crate::mesh::peer::PeerError::new(
                    crate::engine_state::codes::PEER_UNREACHABLE,
                    e.to_string(),
                )
            };
            let mut line = serde_json::to_vec(request).unwrap_or_default();
            line.push(b'\n');
            write.write_all(&line).await.map_err(unreachable)?;
            let mut answer = String::new();
            BufReader::new(read)
                .take(1024 * 1024)
                .read_line(&mut answer)
                .await
                .map_err(unreachable)?;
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
                error(
                    crate::engine_state::codes::PEER_UNREACHABLE,
                    format!("{member} sent no answer"),
                )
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
                    format!("no online computer is on {member_id}'s network: wake it from one that is, with `--via`"),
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
                "this computer is not in a mesh",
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
                format!("this computer has no wake address recorded for {member}"),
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
                format!("this computer is not on {member}'s network"),
            ),
            Ok(Err(e)) => error(WAKE_FAILED, e.to_string()),
            Err(e) => error(WAKE_FAILED, e.to_string()),
        }
    }

    /// The target's side of an update: refuse a daemon not installed from
    /// a release, else answer, run the installer this computer came from,
    /// and restart if it succeeds and the caller is still not revoked.
    fn start_update(&self, principal: &Principal, version: Option<String>) -> Response {
        let installer = match update_command(version.as_deref()) {
            Ok(installer) => installer,
            Err(message) => return error(UPDATE_UNSUPPORTED, message),
        };
        let fence = self.revocation_fence(principal);
        let by = principal.key();
        let engine = self.mesh_self.get().cloned();
        tokio::spawn(async move {
            let mut command = installer;
            command.stdin(std::process::Stdio::null());
            command.stdout(std::process::Stdio::null());
            command.kill_on_drop(true);
            let ran = tokio::time::timeout(UPDATE_DEADLINE, command.status()).await;
            let engine = engine.and_then(|weak| weak.upgrade());
            let outcome = match &ran {
                Ok(Ok(status)) if status.success() => "ok".to_string(),
                Ok(Ok(status)) => format!("installer-{status}"),
                Ok(Err(e)) => format!("installer-error:{e}"),
                Err(_) => "timeout".into(),
            };
            let Some(engine) = engine else { return };
            engine.mesh_audit(format!(
                "admin op={OP_DAEMON_UPDATE} by={} outcome={}",
                crate::mesh::ingress::field(&by),
                crate::mesh::ingress::field(&outcome),
            ));
            if outcome != "ok" {
                tracing::warn!(%outcome, "the update failed; the daemon keeps running");
                return;
            }
            if fence() {
                tracing::warn!(%by, "the update's caller was revoked; not restarting");
                return;
            }
            engine.request_restart();
        });
        Response::Ok
    }
}

/// The installer command for this daemon, or why it can't update itself:
/// only a daemon from a release install (`pu-engine` in `~/.pu/bin`, or
/// `PU_INSTALL_DIR`) updates with the release installer.
fn update_command(version: Option<&str>) -> Result<tokio::process::Command, String> {
    if let Some(version) = version
        && !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        return Err(format!("{version:?} is not a release version"));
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
    if !same(&dir, &release_dir) {
        return Err(format!(
            "this daemon ({}) was not installed from a release: update it the way it was installed (on a Mac, from the PurePoint app)",
            engine.display()
        ));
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
/// read as success and restarted the daemon on the old binary.
fn installer_script(windows: bool, url: &str) -> String {
    if windows {
        format!(
            "$ErrorActionPreference = 'Stop'; \
             $f = Join-Path ([IO.Path]::GetTempPath()) ('pu-install-' + [guid]::NewGuid() + '.ps1'); \
             try {{ Invoke-WebRequest -UseBasicParsing -Uri '{url}' -OutFile $f; & $f; if (-not $?) {{ exit 1 }} }} \
             finally {{ Remove-Item -Force -ErrorAction SilentlyContinue $f }}"
        )
    } else {
        format!(
            "set -eu; f=$(mktemp); trap 'rm -f \"$f\"' EXIT; curl -fsSL '{url}' -o \"$f\"; sh \"$f\""
        )
    }
}

#[cfg(test)]
#[path = "mesh_admin_tests.rs"]
mod tests;

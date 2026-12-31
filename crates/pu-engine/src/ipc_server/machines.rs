//! Virtual machine sockets (C41, MESH-APP; Rev 2.8 rulings 1 and 6).
//!
//! For every computer in the roster but this one, the daemon serves one
//! more owner-only endpoint, `~/.pu/mesh/machines/<member-id>/daemon.sock`
//! (on Windows the pipe `Endpoint::for_socket` derives from that path).
//! It speaks today's IPC exactly, and every request line on it runs on
//! that computer through the router, as this computer (C26 sees this
//! computer's certificate; D-H6): the same relay as `MeshPeerCall`, one
//! request at a time ([`relay::Carry::Socket`]).
//!
//! - The set follows the mesh state: endpoints are made on join and on
//!   every policy apply, and removed on leave, on revocation and on roster
//!   removal. Open connections to a removed endpoint end with one last
//!   `Error` line: `REVOKED` when the member (or this computer) is
//!   revoked, else `NOT_IN_MESH`.
//! - A virtual socket never starts a daemon.
//! - A request is never forwarded as bytes: the line is parsed and relayed
//!   as an operation. Admin requests, `MeshPeerCall` and every `Mesh*`
//!   request are refused here before any dial.
//! - A member with no route answers `PEER_UNREACHABLE` per request; each
//!   connection runs on its own task, so nothing blocks the accept loop.
//! - An endpoint that cannot be bound is retried every [`BIND_RETRY`] and
//!   listed in `MeshStatus` (`unbound_machine_sockets`) until it binds.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::{Semaphore, watch};

use pu_core::protocol::Response;
use pu_transport::{Endpoint, Listener, Stream};

use super::caller::{Caller, Said};
use super::relay::{self, Carry};
use super::{
    FIRST_LINE_TIMEOUT, Frame, IpcReader, IpcWriter, PeerCheck, confirm_peer, conn, read_frame,
    reject_busy, reject_frame_too_large, write_response,
};
use crate::engine::Engine;
use crate::engine_state::codes::{NOT_IN_MESH, REVOKED};

/// The endpoint for `member_id` under the mesh directory `mesh_dir`.
pub(crate) fn socket_path(mesh_dir: &Path, member_id: &str) -> PathBuf {
    mesh_dir
        .join("machines")
        .join(member_id)
        .join("daemon.sock")
}

/// Which computers get an endpoint, as the mesh state now says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Targets {
    /// Every roster computer but this one that is not revoked.
    Members(Vec<String>),
    /// None: this computer left (`NOT_IN_MESH`) or is revoked (`REVOKED`).
    Gone(&'static str),
    /// The state can't be read just now: keep what is served.
    Unknown,
}

impl Engine {
    /// The computers this daemon serves a virtual socket for (C41).
    pub(crate) fn virtual_socket_targets(&self) -> Targets {
        let Some(store) = self.mesh_store_if_any() else {
            return Targets::Gone(NOT_IN_MESH);
        };
        let policy = match store.policy() {
            Ok(Some(policy)) => policy,
            Ok(None) => return Targets::Gone(NOT_IN_MESH),
            Err(_) => return Targets::Unknown,
        };
        let me = match store.own_member(now()) {
            Ok(Some(me)) => me,
            Ok(None) => return Targets::Gone(NOT_IN_MESH),
            // An expired or unreadable certificate: requests say why.
            Err(_) => return Targets::Unknown,
        };
        if policy.is_revoked(&me.member_id, &me.serial) {
            return Targets::Gone(REVOKED);
        }
        Targets::Members(
            policy
                .members
                .iter()
                .filter(|entry| entry.kind == pu_core::mesh::root::MemberKind::Computer)
                .filter(|entry| entry.id != me.member_id)
                .filter(|entry| !policy.is_revoked(&entry.id, &entry.cert_serial))
                .map(|entry| entry.id.clone())
                .collect(),
        )
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// How long a virtual socket that could not be bound, or a mesh state that
/// could not be read, waits to be tried again.
const BIND_RETRY: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(100)
} else {
    std::time::Duration::from_secs(5)
};

/// How long an endpoint that was removed still takes connections: whoever had
/// connected by then is told why it ends.
const LAST_ACCEPTS: std::time::Duration = std::time::Duration::from_millis(250);

/// One served endpoint.
struct Served {
    /// The socket file (a Windows pipe has none), removed with the
    /// endpoint, and its directory with it.
    path: PathBuf,
    /// Set to the closing code when the endpoint is removed.
    close: watch::Sender<Option<&'static str>>,
    accept: tokio::task::JoinHandle<()>,
}

/// The virtual sockets being served, removed when this is dropped: when
/// the IPC server stops, every socket file and `machines/<member>/`
/// directory goes with it (MESH-ISSUE.53), so none is left answering
/// ECONNREFUSED as if the member were offline.
pub(crate) struct VirtualSockets {
    task: tokio::task::JoinHandle<()>,
    served: Arc<std::sync::Mutex<HashMap<String, Served>>>,
}

impl VirtualSockets {
    /// Serve the virtual sockets for as long as this is held, following
    /// every change of the mesh state. Connections share the daemon's
    /// connection cap and peer check. Endpoints a previous daemon left
    /// behind (a crash) are removed first.
    pub(crate) fn start(
        engine: Arc<Engine>,
        conn_limit: Arc<Semaphore>,
        peer_allowed: PeerCheck,
    ) -> Self {
        if let Some(store) = engine.mesh_store_if_any() {
            sweep(&store.dir().join("machines"));
        }
        let served = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let task = tokio::spawn(serve(engine, conn_limit, peer_allowed, served.clone()));
        Self { task, served }
    }
}

impl Drop for VirtualSockets {
    fn drop(&mut self) {
        self.task.abort();
        let mut served = self.served.lock().unwrap_or_else(|e| e.into_inner());
        for (_, endpoint) in served.drain() {
            endpoint.accept.abort();
            remove_files(&endpoint.path);
        }
    }
}

/// Removes every endpoint under `machines/`: the socket file in each
/// member's directory and the directory. Only this daemon serves them, and
/// it serves none yet.
fn sweep(machines: &Path) {
    let Ok(entries) = std::fs::read_dir(machines) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            tracing::info!(path = %dir.display(), "removing a stale virtual machine socket");
            remove_files(&dir.join("daemon.sock"));
        }
    }
}

async fn serve(
    engine: Arc<Engine>,
    conn_limit: Arc<Semaphore>,
    peer_allowed: PeerCheck,
    served: Arc<std::sync::Mutex<HashMap<String, Served>>>,
) {
    let mut changes = engine.mesh_changes();
    loop {
        let unbound = {
            let mut served = served.lock().unwrap_or_else(|e| e.into_inner());
            reconcile(&engine, &conn_limit, peer_allowed, &mut served)
        };
        // A state that can't be read may be the one that ends them all.
        let retry = unbound.as_ref().is_none_or(|unbound| !unbound.is_empty());
        if let Some(unbound) = unbound {
            engine.set_unbound_machine_sockets(unbound);
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { break },
            () = tokio::time::sleep(BIND_RETRY), if retry => {}
        }
    }
    engine.set_unbound_machine_sockets(Vec::new());
    let mut served = served.lock().unwrap_or_else(|e| e.into_inner());
    for (_, endpoint) in served.drain() {
        remove(endpoint, NOT_IN_MESH);
    }
}

/// Serve the endpoints the mesh state wants and remove the rest. Returns
/// the ones that could not be bound, or `None` when the state can't be
/// read just now (nothing changed).
fn reconcile(
    engine: &Arc<Engine>,
    conn_limit: &Arc<Semaphore>,
    peer_allowed: PeerCheck,
    served: &mut HashMap<String, Served>,
) -> Option<Vec<pu_core::protocol::UnboundMachineSocket>> {
    let (wanted, gone) = match engine.virtual_socket_targets() {
        Targets::Unknown => return None,
        Targets::Gone(code) => (Vec::new(), code),
        Targets::Members(members) => (members, NOT_IN_MESH),
    };
    // A member dropped from the set: revoked members say so.
    let policy = engine
        .mesh_store_if_any()
        .and_then(|store| store.policy().ok().flatten());
    let stale: Vec<String> = served
        .keys()
        .filter(|id| !wanted.contains(id))
        .cloned()
        .collect();
    for id in stale {
        let Some(endpoint) = served.remove(&id) else {
            continue;
        };
        let code = match &policy {
            Some(policy)
                if gone == NOT_IN_MESH
                    && policy.revoked.iter().any(|r| r.id.as_deref() == Some(&id)) =>
            {
                REVOKED
            }
            _ => gone,
        };
        tracing::info!(member = %id, code, "virtual machine socket removed");
        remove(endpoint, code);
    }
    let Some(mesh_dir) = engine
        .mesh_store_if_any()
        .map(|store| store.dir().to_path_buf())
    else {
        return Some(Vec::new());
    };
    let mut unbound = Vec::new();
    for id in wanted {
        if served.contains_key(&id) {
            continue;
        }
        let path = socket_path(&mesh_dir, &id);
        match bind(&path) {
            Ok(listener) => {
                let (close, closed) = watch::channel(None);
                let accept = tokio::spawn(accept_loop(
                    listener,
                    engine.clone(),
                    conn_limit.clone(),
                    peer_allowed,
                    id.clone(),
                    closed,
                ));
                tracing::info!(member = %id, path = %path.display(), "virtual machine socket");
                served.insert(
                    id,
                    Served {
                        path,
                        close,
                        accept,
                    },
                );
            }
            Err(error) => {
                tracing::warn!(member = %id, path = %path.display(), %error, "virtual machine socket cannot bind; retrying");
                unbound.push(pu_core::protocol::UnboundMachineSocket {
                    member_id: id,
                    error: error.to_string(),
                });
            }
        }
    }
    Some(unbound)
}

fn bind(path: &Path) -> std::io::Result<Listener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [Some(dir), dir.parent()].into_iter().flatten() {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
        }
    }
    Listener::bind(&Endpoint::for_socket(path)?)
}

/// Stop serving: every open connection ends with `code`, and so does one that
/// waits to be accepted ([`accept_loop`] ends by itself).
fn remove(endpoint: Served, code: &'static str) {
    let _ = endpoint.close.send(Some(code));
    remove_files(&endpoint.path);
}

/// Removes an endpoint's socket file and its `machines/<member-id>/`
/// directory, on Windows too, where `bind` made it for a pipe that has no
/// file.
fn remove_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

async fn accept_loop(
    mut listener: Listener,
    engine: Arc<Engine>,
    conn_limit: Arc<Semaphore>,
    peer_allowed: PeerCheck,
    member: String,
    closed: watch::Receiver<Option<&'static str>>,
) {
    let mut ends = closed.clone();
    let mut last = None;
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = removed(&mut ends), if last.is_none() => {
                last = Some(tokio::time::Instant::now() + LAST_ACCEPTS);
                continue;
            }
            () = until(last) => return,
        };
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%member, "virtual socket accept failed: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
            reject_busy(stream);
            continue;
        };
        let engine = engine.clone();
        let member = member.clone();
        let closed = closed.clone();
        tokio::spawn(async move {
            let _permit = permit;
            // First: its process may be gone while it is waited for.
            let caller = Caller::of(&engine, peer.pid);
            if !confirm_peer(&stream, peer, peer_allowed, FIRST_LINE_TIMEOUT).await {
                return;
            }
            handle_connection(stream, engine, caller, member, closed).await;
        });
    }
}

async fn until(end: Option<tokio::time::Instant>) {
    match end {
        Some(end) => tokio::time::sleep_until(end).await,
        None => std::future::pending().await,
    }
}

/// The code the endpoint was removed with, once it is.
async fn removed(closed: &mut watch::Receiver<Option<&'static str>>) -> &'static str {
    let code = closed
        .wait_for(Option::is_some)
        .await
        .ok()
        .map(|code| code.unwrap_or(NOT_IN_MESH));
    match code {
        Some(code) => code,
        // The endpoint's owner is gone: the daemon is stopping.
        None => std::future::pending().await,
    }
}

async fn handle_connection(
    stream: Stream,
    engine: Arc<Engine>,
    mut caller: Caller,
    member: String,
    mut closed: watch::Receiver<Option<&'static str>>,
) {
    let (reader, writer) = stream.into_split();
    let mut reader: IpcReader = BufReader::new(conn::ConnReader::local(reader));
    let mut writer: IpcWriter = conn::ConnWriter::local(writer);
    let mut pending = Vec::new();
    let mut first = true;
    loop {
        let frame = tokio::select! {
            frame = async {
                if first {
                    tokio::time::timeout(FIRST_LINE_TIMEOUT, read_frame(&mut reader, &mut pending))
                        .await
                        .ok()
                } else {
                    Some(read_frame(&mut reader, &mut pending).await)
                }
            } => Ok(frame),
            code = removed(&mut closed) => Err(code),
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(code) => return end(&mut writer, &member, code).await,
        };
        let line = match frame {
            Some(Ok(Frame::Line(line))) => line,
            Some(Ok(Frame::TooLarge)) => return reject_frame_too_large(&mut writer).await,
            _ => return,
        };
        let (request, entry) = match caller.said(&engine, &line, Some(&member)).await {
            // It may still take its time over its first request.
            Said::Identified => continue,
            Said::Request(request, entry) => (request, entry),
            Said::Unreadable(refused, entry) => {
                first = false;
                writer.answers(entry);
                if write_response(&mut writer, &refused).await.is_err() {
                    return;
                }
                continue;
            }
            Said::Refused(refused) => {
                let _ = write_response(&mut writer, &refused).await;
                return;
            }
        };
        first = false;
        writer.answers(entry);
        reader.get_mut().ends_with(caller.over(&engine));
        let relayed = tokio::select! {
            keep = relay::relay(
                &mut reader,
                &mut pending,
                &mut writer,
                &engine,
                caller.principal(),
                &member,
                &request,
                Carry::Socket,
                None,
            ) => Ok(keep),
            code = removed(&mut closed) => Err(code),
        };
        if reader.get_mut().is_over() {
            return;
        }
        match relayed {
            Ok(true) => {}
            Ok(false) => return,
            Err(code) => return end(&mut writer, &member, code).await,
        }
    }
}

/// The last line of a connection whose endpoint was removed, on a line of
/// its own: a relay dropped mid-line has its line ended first.
async fn end(writer: &mut IpcWriter, member: &str, code: &'static str) {
    if !writer.at_line_start() && writer.write_all(b"\n").await.is_err() {
        return;
    }
    let message = if code == REVOKED {
        format!("{member} is revoked, or this machine is: its virtual socket is closed")
    } else {
        format!("{member} is no longer in this machine's mesh: its virtual socket is closed")
    };
    let ended = Response::error(code, message).with_detail(pu_core::protocol::ErrorDetail {
        member_id: Some(member.to_string()),
        ..Default::default()
    });
    let _ = write_response(writer, &ended).await;
}

#[cfg(test)]
#[path = "machines_tests.rs"]
mod tests;

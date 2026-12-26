//! Where a call runs: this machine, or another one in the mesh that this
//! machine's daemon relays it to (C29).

use std::path::{Path, PathBuf};

use pu_core::mesh::machine_address::{self, MeshView, Target};
use pu_core::mesh::policy::Policy;
use pu_core::mesh::store::MeshSummary;
use pu_core::protocol::{Request, Response};

use crate::{Daemon, Error, client};

/// One machine, and this machine's daemon, which every call goes through.
#[derive(Debug, Clone)]
pub struct Route {
    socket: PathBuf,
    target: Target,
}

impl Route {
    pub fn new(socket: &Path, target: Target) -> Self {
        Self {
            socket: socket.to_path_buf(),
            target,
        }
    }

    /// This machine.
    pub fn here(socket: &Path) -> Self {
        Self::new(socket, Target::Local)
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    pub fn daemon(&self) -> Daemon {
        let member = self.remote().map(|(member_id, _)| member_id.to_owned());
        Daemon::new(&self.socket, member)
    }

    /// `(member_id, name)` when this is another machine.
    pub fn remote(&self) -> Option<(&str, &str)> {
        match &self.target {
            Target::Mesh { member_id, name } => Some((member_id, name)),
            Target::Local => None,
        }
    }

    /// Whether this is another machine, where this machine's paths, files
    /// and folder mean nothing.
    pub fn is_remote(&self) -> bool {
        self.remote().is_some()
    }

    /// `id` as an address that works from this machine: `<name>:<id>` (C30),
    /// or the bare ID here.
    pub fn label(&self, id: &str) -> String {
        match self.remote() {
            Some((_, name)) => format!("{name}:{id}"),
            None => id.to_owned(),
        }
    }

    /// The machine's name in a sentence.
    pub(crate) fn there(&self) -> &str {
        self.remote().map_or("that machine", |(_, name)| name)
    }
}

/// Whether the daemon behind `socket` keeps a mesh membership: its mesh
/// folder has `root.pem`, the marker a create or join moves into place
/// last. Read from disk so an address outside a mesh never starts the local
/// daemon.
pub fn has_membership(socket: &Path) -> bool {
    socket.parent().is_some_and(|pu_dir| {
        pu_core::mesh::store::mesh_dir(pu_dir)
            .join("root.pem")
            .exists()
    })
}

/// The mesh as the local daemon reports it (`MeshStatus`): its summary, with
/// this machine's member ID, and its policy, which has the roster, or `None` when it is in no mesh.
/// Only that answer means "no mesh" (ruling 12.4): any other failure is an
/// error, so a hiccup never reads as "no machine is called that".
pub async fn local_mesh(socket: &Path) -> Result<Option<(MeshSummary, Policy)>, Error> {
    match client::accepted(client::send_local_request(socket, &Request::MeshStatus).await?)? {
        Response::MeshResult { mesh: None, .. } => Ok(None),
        Response::MeshResult {
            mesh: Some(mesh),
            policy: Some(policy),
            ..
        } => Ok(Some((mesh, *policy))),
        other => Err(Error::Other(format!(
            "this machine's daemon did not say which mesh it is in: {other:?}"
        ))),
    }
}

/// The machine called `name` (C28's order): this one, or one in the mesh.
/// Outside a mesh only `local` resolves.
pub async fn resolve(socket: &Path, name: &str) -> Result<Target, Error> {
    if name == machine_address::LOCAL {
        return Ok(Target::Local);
    }
    let mesh = if has_membership(socket) {
        local_mesh(socket).await?
    } else {
        None
    };
    let mesh = mesh.as_ref().map(|(mesh, policy)| MeshView {
        me: &mesh.member_id,
        roster: &policy.members,
    });
    machine_address::resolve(name, mesh).map_err(|e| Error::DaemonError {
        code: e.code.into(),
        message: e.message,
        detail: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ruling 12.4: only `MeshResult { mesh: None }` means no mesh.

    #[cfg(unix)]
    async fn answering(reply: serde_json::Value) -> (tempfile::TempDir, std::path::PathBuf) {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
        (dir, socket)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_no_mesh_or_a_daemon_error_should_tell_them_apart() {
        let (_dir, socket) =
            answering(serde_json::json!({"type": "mesh_result", "mesh": null})).await;
        assert!(local_mesh(&socket).await.unwrap().is_none());
        let (_dir, socket) =
            answering(serde_json::json!({"type": "error", "code": "BUSY", "message": "busy"}))
                .await;
        let error = local_mesh(&socket).await.unwrap_err().to_string();
        assert!(error.contains("BUSY"), "{error}");
        let (_dir, socket) = answering(serde_json::json!({"type": "ok"})).await;
        assert!(local_mesh(&socket).await.is_err());
    }

    #[test]
    fn given_a_membership_marker_beside_the_socket_should_report_a_mesh() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        assert!(!has_membership(&socket));
        let mesh = pu_core::mesh::store::mesh_dir(dir.path());
        std::fs::create_dir_all(&mesh).unwrap();
        std::fs::write(mesh.join("member.pem"), "").unwrap();
        assert!(!has_membership(&socket), "root.pem is the marker");
        std::fs::write(mesh.join("root.pem"), "").unwrap();
        assert!(has_membership(&socket));
    }
}

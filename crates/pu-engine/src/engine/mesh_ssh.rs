//! `MeshJoinSsh` (MESH-SSH, D-H5): on an admin, enrol a registered SSH
//! machine into the mesh, the SSH login standing as proof of control.
//!
//! The daemon runs `ssh <host> pu mesh join --stdio --json`: the machine
//! writes one line, a join request signed by its own machine key; this
//! admin signs it as `MeshSign` does (audited, no prompt) and writes the
//! bundle back; the machine joins and writes its join result. The registry
//! then records the member ID on the machine (R14), which from then on is
//! that mesh computer, with SSH as one of its routes.

use std::time::Duration;

use pu_core::mesh::join::SignedJoinRequest;
use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::Engine;

/// The machine's request, ssh's own login included.
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
/// The machine's join, after the bundle.
const JOIN_DEADLINE: Duration = Duration::from_secs(30);
/// The most a machine's join result may hold.
const MAX_REPLY: u64 = 1024 * 1024;
/// The most the machine's request line may hold (a signed join request is
/// well under a kilobyte; `mesh::enroll` caps its lines the same).
const MAX_REQUEST: u64 = 64 * 1024;

impl Engine {
    pub(super) async fn mesh_join_ssh(&self, name: &str) -> Response {
        match self.enrol_over_ssh(name).await {
            Ok(response) | Err(response) => response,
        }
    }

    async fn enrol_over_ssh(&self, name: &str) -> Result<Response, Response> {
        let path = pu_core::paths::machines_registry_path()
            .map_err(|e| Response::error("MESH", e.to_string()))?;
        let registry = pu_core::machines::load(&path)
            .map_err(|e| Response::error("MESH", format!("the SSH machines: {e}")))?;
        let machine = registry.find(name).cloned().ok_or_else(|| {
            Response::error(
                pu_core::mesh::machine_address::UNKNOWN_MACHINE,
                format!("no SSH machine is called {name:?}; register it with `pu machine add {name} <ssh_host>`"),
            )
        })?;
        let failed = |what: String| {
            Response::error(
                crate::engine_state::codes::PEER_UNREACHABLE,
                format!("machine {} ({}): {what}", machine.name, machine.ssh_host),
            )
        };
        let relay = crate::mesh::ssh_route::run(&machine.ssh_host, "mesh join --stdio --json")
            .await
            .map_err(|e| failed(format!("ssh failed: {e}")))?;
        let mut relay = BufReader::new(relay);
        let line = read_request(&mut relay, REQUEST_DEADLINE)
            .await
            .map_err(failed)?;
        let request: SignedJoinRequest = match serde_json::from_str(line.trim()) {
            Ok(request) => request,
            // The machine refused before sending one: its reply says why
            // (already in a mesh, for one).
            Err(_) => return Err(remote_refusal(&machine.name, line.trim(), &failed)),
        };
        let (bundle, member_id, member_name) =
            match self.handle_mesh(Request::MeshSign { request }).await {
                Response::MeshSigned {
                    bundle,
                    member_id,
                    name,
                } => (bundle, member_id, name),
                refused => return Err(refused),
            };
        let mut body = serde_json::to_vec(&bundle).map_err(|e| failed(e.to_string()))?;
        body.push(b'\n');
        let sent = async {
            relay.get_mut().write_all(&body).await?;
            relay.get_mut().shutdown().await
        };
        sent.await
            .map_err(|e| failed(format!("could not send the bundle: {e}")))?;
        let mut reply = String::new();
        let mut limited = (&mut relay).take(MAX_REPLY);
        match tokio::time::timeout(JOIN_DEADLINE, limited.read_to_string(&mut reply)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(failed(format!("its join result was lost: {e}"))),
            Err(_) => return Err(failed(format!("did not join within {JOIN_DEADLINE:?}"))),
        }
        match serde_json::from_str::<Response>(reply.trim()) {
            Ok(Response::MeshResult { .. }) => {}
            _ => return Err(remote_refusal(&machine.name, reply.trim(), &failed)),
        }
        pu_core::machines::update(&path, |r| r.set_member(&machine.name, Some(&member_id)))
            .map_err(|e| failed(format!("joined, but the registry was not updated: {e}")))?;
        tracing::info!(machine = %machine.name, %member_id, "enrolled an SSH machine");
        Ok(Response::MeshEnrolled {
            machine: machine.name,
            member_id,
            name: member_name,
        })
    }
}

/// The machine's first line, its join request (or its refusal): at most
/// [`MAX_REQUEST`] bytes within `deadline`, so a machine that streams
/// without a newline can't grow the daemon's memory.
async fn read_request<R>(relay: &mut R, deadline: Duration) -> Result<String, String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut line = String::new();
    let mut limited = relay.take(MAX_REQUEST);
    match tokio::time::timeout(deadline, limited.read_line(&mut line)).await {
        Ok(Ok(0)) | Ok(Err(_)) => Err(
            "sent no join request; is PurePoint installed there, with its daemon able to start?"
                .into(),
        ),
        Ok(Ok(n)) if n as u64 >= MAX_REQUEST && !line.ends_with('\n') => Err(format!(
            "sent a join request over {} KiB",
            MAX_REQUEST / 1024
        )),
        Ok(Ok(_)) => Ok(line),
        Err(_) => Err(format!("sent no join request within {deadline:?}")),
    }
}

/// The machine's own error, when it sent one, named as the machine's.
fn remote_refusal(machine: &str, text: &str, failed: &dyn Fn(String) -> Response) -> Response {
    match serde_json::from_str::<Response>(text) {
        Ok(Response::Error { code, message, .. }) => {
            Response::error(&code, format!("machine {machine}: {message}"))
        }
        _ => failed(format!(
            "did not join ({})",
            text.chars().take(200).collect::<String>()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn given_a_request_line_should_read_it() {
        let mut relay = BufReader::new(&b"{\"request\":1}\nrest"[..]);
        let line = read_request(&mut relay, REQUEST_DEADLINE).await.unwrap();
        assert_eq!(line, "{\"request\":1}\n");
    }

    #[tokio::test]
    async fn given_a_request_at_the_cap_should_read_it_and_one_past_should_refuse() {
        let mut at = vec![b'x'; MAX_REQUEST as usize - 1];
        at.push(b'\n');
        let line = read_request(&mut BufReader::new(&at[..]), REQUEST_DEADLINE).await;
        assert_eq!(line.unwrap().len(), MAX_REQUEST as usize);

        let mut over = vec![b'x'; MAX_REQUEST as usize];
        over.push(b'\n');
        let error = read_request(&mut BufReader::new(&over[..]), REQUEST_DEADLINE)
            .await
            .unwrap_err();
        assert!(error.contains("over 64 KiB"), "{error}");
    }

    #[tokio::test]
    async fn given_endless_bytes_without_a_newline_should_stop_at_the_cap() {
        let endless = tokio::io::repeat(b'x');
        let error = read_request(&mut BufReader::new(endless), REQUEST_DEADLINE)
            .await
            .unwrap_err();
        assert!(error.contains("over 64 KiB"), "{error}");
    }

    #[tokio::test]
    async fn given_nothing_should_say_no_request_came() {
        let error = read_request(&mut BufReader::new(&b""[..]), REQUEST_DEADLINE)
            .await
            .unwrap_err();
        assert!(error.contains("sent no join request"), "{error}");
    }
}

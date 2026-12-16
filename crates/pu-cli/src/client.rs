use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use pu_core::protocol::{Request, Response};

use crate::error::CliError;

/// Connect to the daemon behind `socket`: its Unix socket, or on Windows the
/// private named pipe derived from that path (verified before any byte is
/// sent). Never starts a daemon.
pub(crate) async fn connect(socket: &Path) -> std::io::Result<pu_transport::Stream> {
    pu_transport::connect(&pu_transport::Endpoint::for_socket(socket)?).await
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The mesh member this invocation addresses (C29): every request goes to
/// the local daemon as a `MeshPeerCall` to it, which relays it over the
/// member's session; the CLI itself never dials and never reads mesh keys.
static MESH_MEMBER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Route this invocation's requests to `member_id` (a `<machine>:<id>`
/// address that resolved to a roster computer).
pub fn set_mesh_member(member_id: String) {
    let _ = MESH_MEMBER.set(member_id);
}

/// The member this invocation's requests go to, if any.
pub fn mesh_member() -> Option<&'static str> {
    MESH_MEMBER.get().map(String::as_str)
}

/// The line to write for `request`: as is, or wrapped for the mesh member.
pub(crate) fn request_line(request: &Request) -> Result<String, serde_json::Error> {
    line_for(mesh_member(), request)
}

fn line_for(member: Option<&str>, request: &Request) -> Result<String, serde_json::Error> {
    match member {
        Some(member) => serde_json::to_string(&Request::MeshPeerCall {
            member: member.to_string(),
            request: Box::new(request.clone()),
        }),
        None => serde_json::to_string(request),
    }
}

/// Requests that type a prompt into an agent wait on the daemon's
/// screen-confirmed delivery, which can take up to ~170s (60s for the input
/// box, three typing attempts, submit confirmation). Waiting longer than that
/// lets the daemon's own error (e.g. "input box never became ready") reach
/// the user instead of a bare timeout.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(180);

fn timeout_for(request: &Request) -> Duration {
    match request {
        Request::SpawnMachineHome { launch, .. } => timeout_for(launch),
        Request::Input { submit: true, .. } => DELIVERY_TIMEOUT,
        Request::EvaluateHookGate { .. } => Duration::from_secs(315),
        // Plan mode prefixes its own instructions, so even a blank prompt is
        // delivered (the engine only rejects a literally empty one).
        Request::Spawn {
            prompt, plan_mode, ..
        } if *plan_mode || !prompt.trim().is_empty() => DELIVERY_TIMEOUT,
        Request::NestedWorktree { request, .. } => timeout_for(request),
        _ => REQUEST_TIMEOUT,
    }
}

pub async fn send_request(socket: &Path, request: &Request) -> Result<Response, CliError> {
    // Session operations are already global. An explicit project constrains them.
    if let Some(project_root) = crate::commands::explicit_project() {
        let id = match request {
            Request::Logs { agent_id, .. }
            | Request::Input { agent_id, .. }
            | Request::ConversationSubmit { agent_id, .. }
            | Request::ConversationSubmitSteered { agent_id, .. }
            | Request::ConversationDelivery { agent_id, .. }
            | Request::ConversationSend { agent_id, .. }
            | Request::ConversationInterrupt { agent_id, .. }
            | Request::Attach { agent_id, .. }
            | Request::Resize { agent_id, .. } => Some(agent_id),
            _ => None,
        };
        if let Some(id) = id {
            let response = send_raw_request(
                socket,
                &Request::ResolveAgent {
                    agent_id: id.clone(),
                    project_root: Some(project_root),
                },
            )
            .await?;
            if !matches!(response, Response::AgentResolved { .. }) {
                return Ok(response);
            }
        }
    }
    send_raw_request(socket, request).await
}

/// Send `request` to mesh computer `member` through the local daemon (one
/// `MeshPeerCall`), whatever this invocation's own route is: `pu status
/// --mesh` calls every computer this way (C31).
pub async fn call_member(
    socket: &Path,
    member: &str,
    request: &Request,
) -> Result<Response, CliError> {
    exchange(socket, request, line_for(Some(member), request)?).await
}

/// Send `request` to the local daemon itself, never relayed to a mesh
/// member: the daemon's own health probe and lifecycle.
pub async fn send_local_request(socket: &Path, request: &Request) -> Result<Response, CliError> {
    exchange(socket, request, serde_json::to_string(request)?).await
}

async fn send_raw_request(socket: &Path, request: &Request) -> Result<Response, CliError> {
    exchange(socket, request, request_line(request)?).await
}

async fn exchange(socket: &Path, request: &Request, json: String) -> Result<Response, CliError> {
    let timeout = timeout_for(request);
    let result = tokio::time::timeout(timeout, async {
        // A machine connection on Windows: one ssh exec relay per request.
        #[cfg(windows)]
        if let Some(relay) = crate::machine_target::relay_for(socket) {
            // Boxed: every command's future embeds this one, and the main
            // thread's 1 MiB Windows stack has no room for it inline.
            return Box::pin(exchange_over_relay(&relay, request)).await;
        }
        let stream = connect(socket).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
                CliError::DaemonNotRunning
            }
            _ => CliError::Io(e),
        })?;
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);

        writer
            .write_all(json.as_bytes())
            .await
            .map_err(CliError::Io)?;
        writer.write_all(b"\n").await.map_err(CliError::Io)?;

        let mut line = String::new();
        reader.read_line(&mut line).await.map_err(CliError::Io)?;
        let response: Response = serde_json::from_str(line.trim())?;
        Ok::<Response, CliError>(response)
    })
    .await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err(CliError::RequestTimeout(timeout.as_secs())),
    }
}

/// Send a request whose daemon streams updates before its final reply
/// (`CloneProject`): `on_update` sees every reply `is_update` accepts, and
/// the first other reply is returned. No overall timeout: the daemon bounds
/// the work, and closing the connection (Ctrl-C) cancels it.
pub async fn send_streaming(
    socket: &Path,
    request: &Request,
    is_update: impl Fn(&Response) -> bool,
    mut on_update: impl FnMut(&Response),
) -> Result<Response, CliError> {
    let json = request_line(request)?;
    #[cfg(windows)]
    if let Some(relay) = crate::machine_target::relay_for(socket) {
        let crate::machine_target::RelayConnection {
            reader,
            mut writer,
            exit,
        } = relay.open()?;
        let sent = async {
            writer.write_all(json.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await
        }
        .await;
        if sent.is_err() {
            return Err(exit.failure().await);
        }
        return match read_until_final(BufReader::new(reader), &is_update, &mut on_update).await {
            Ok(Some(response)) => Ok(response),
            Ok(None) | Err(_) => Err(exit.failure().await),
        };
    }
    let stream = connect(socket).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
            CliError::DaemonNotRunning
        }
        _ => CliError::Io(e),
    })?;
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(json.as_bytes())
        .await
        .map_err(CliError::Io)?;
    writer.write_all(b"\n").await.map_err(CliError::Io)?;
    match read_until_final(BufReader::new(reader), &is_update, &mut on_update).await? {
        Some(response) => Ok(response),
        None => Err(CliError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the daemon closed the connection before its final reply",
        ))),
    }
}

/// Reads reply lines, handing updates to `on_update`, until the final one
/// (`None` at end of stream).
async fn read_until_final<R: tokio::io::AsyncBufRead + Unpin>(
    mut reader: R,
    is_update: &impl Fn(&Response) -> bool,
    on_update: &mut impl FnMut(&Response),
) -> Result<Option<Response>, CliError> {
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.map_err(CliError::Io)? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            continue;
        }
        let response: Response = serde_json::from_str(line.trim())?;
        if is_update(&response) {
            on_update(&response);
        } else {
            return Ok(Some(response));
        }
    }
}

/// Send one request through a fresh relay and read its reply line. A relay
/// that closes first is explained by its exit status (69: no daemon).
#[cfg(windows)]
async fn exchange_over_relay(
    relay: &crate::machine_target::Relay,
    request: &Request,
) -> Result<Response, CliError> {
    let crate::machine_target::RelayConnection {
        reader,
        mut writer,
        exit,
    } = relay.open()?;
    let json = serde_json::to_string(request)?;
    // A write error means the relay already exited; its status says why.
    let sent = async {
        writer.write_all(json.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await
    }
    .await;
    let mut line = String::new();
    let read = match sent {
        Ok(()) => BufReader::new(reader).read_line(&mut line).await,
        Err(e) => Err(e),
    };
    drop(writer);
    match read {
        Ok(n) if n > 0 && !line.trim().is_empty() => Ok(serde_json::from_str(line.trim())?),
        _ => Err(exit.failure().await),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_mesh_member_should_wrap_each_request_in_one_peer_call() {
        let request = Request::Health;
        assert_eq!(
            line_for(None, &request).unwrap(),
            serde_json::to_string(&request).unwrap()
        );
        let wrapped: Request =
            serde_json::from_str(&line_for(Some("m-mini"), &request).unwrap()).unwrap();
        assert!(
            matches!(&wrapped, Request::MeshPeerCall { member, request }
                if member == "m-mini" && matches!(**request, Request::Health)),
            "{wrapped:?}"
        );
    }
    use pu_core::protocol::{PROTOCOL_VERSION, Request, Response};
    use tempfile::TempDir;

    // Helper: start a real pu-engine IPC server for testing
    async fn start_test_server(sock_path: &std::path::Path) -> tokio::task::JoinHandle<()> {
        let engine = pu_engine::engine::Engine::new();
        let server = pu_engine::ipc_server::IpcServer::bind(sock_path, engine).unwrap();
        tokio::spawn(async move {
            server.run().await.ok();
        })
    }

    #[test]
    fn given_submitted_input_should_wait_for_delivery() {
        let input = |submit| Request::Input {
            agent_id: "ag-1".into(),
            data: b"hi".to_vec(),
            submit,
            cancel_on_disconnect: false,
        };
        assert_eq!(timeout_for(&input(true)), DELIVERY_TIMEOUT);
        assert_eq!(timeout_for(&input(false)), REQUEST_TIMEOUT);
        assert_eq!(timeout_for(&Request::Health), REQUEST_TIMEOUT);
    }

    #[test]
    fn given_prompted_or_plan_mode_spawn_should_wait_for_delivery() {
        let spawn = |prompt: &str, plan_mode| Request::Spawn {
            prefer_chat: Default::default(),
            mode: None,
            project_root: "/p".into(),
            prompt: prompt.into(),
            agent: "claude".into(),
            name: None,
            base: None,
            root: false,
            worktree: None,
            command: None,
            no_auto: false,
            extra_args: vec![],
            plan_mode,
            no_trigger: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
            op_id: None,
        };
        assert_eq!(timeout_for(&spawn("review", false)), DELIVERY_TIMEOUT);
        assert_eq!(timeout_for(&spawn("  ", true)), DELIVERY_TIMEOUT);
        assert_eq!(timeout_for(&spawn("  ", false)), REQUEST_TIMEOUT);
        assert_eq!(timeout_for(&spawn("", false)), REQUEST_TIMEOUT);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_running_daemon_should_send_and_receive() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("test.sock");
        let handle = start_test_server(&sock).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let resp = send_request(&sock, &Request::Health).await.unwrap();
        match resp {
            Response::HealthReport {
                protocol_version, ..
            } => {
                assert_eq!(protocol_version, PROTOCOL_VERSION);
            }
            other => panic!("expected HealthReport, got {other:?}"),
        }

        // Cleanup
        send_request(&sock, &Request::Shutdown).await.ok();
        handle.await.ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_no_daemon_should_return_error() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("nonexistent.sock");
        let result = send_request(&sock, &Request::Health).await;
        assert!(result.is_err());
    }
}

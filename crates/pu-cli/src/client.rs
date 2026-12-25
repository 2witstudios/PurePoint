use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use pu_core::git_hook::GitHookInput;
use pu_core::protocol::{Batches, Request, Response, SimOp};
use pu_core::types::CommitCheckPhase;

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
/// address that resolved to a roster machine).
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

/// How many worktree setups a swarm is given time for. They run one after
/// another, and only the daemon knows how many worktrees it makes; one that
/// stops answers at once, by closing the connection.
const SWARM_SETUPS: u32 = 12;

/// Each step of these has a limit of its own in the daemon; this is past them together.
const SIM_OPEN_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const SIM_TIMEOUT: Duration = Duration::from_secs(6 * 60);

/// How many new worktrees `request` may make, each with a setup command to
/// finish before the daemon answers.
fn setups(request: &Request) -> u32 {
    match request {
        Request::Spawn { root, worktree, .. } if !root && worktree.is_none() => 1,
        Request::CreateWorktree { .. } => 1,
        Request::RunSwarm { .. } => SWARM_SETUPS,
        _ => 0,
    }
}

/// Every commit check may use all its time, and the daemon stops each at its
/// own limit.
fn gate_timeout(project_root: &str, push: bool) -> Duration {
    let phase = if push {
        CommitCheckPhase::BeforePush
    } else {
        CommitCheckPhase::BeforeCommit
    };
    pu_core::commit_checks::time_limit(Path::new(project_root), phase) + REQUEST_TIMEOUT
}

fn timeout_for(request: &Request) -> Duration {
    let setup = pu_core::config::SETUP_TIMEOUT * setups(request);
    setup
        + match request {
            Request::SpawnMachineHome { launch, .. } => timeout_for(launch),
            Request::Input { submit: true, .. } => DELIVERY_TIMEOUT,
            Request::EvaluateGate {
                event,
                project_root,
                ..
            } => gate_timeout(project_root, event == "pre-push"),
            Request::EvaluateHookGate {
                project_root,
                input,
                ..
            } => gate_timeout(project_root, matches!(input, GitHookInput::PrePush { .. })),
            // Plan mode prefixes its own instructions, so even a blank prompt is
            // delivered (the engine only rejects a literally empty one).
            Request::Spawn {
                prompt, plan_mode, ..
            } if *plan_mode || !prompt.trim().is_empty() => DELIVERY_TIMEOUT,
            Request::NestedWorktree { request, .. } => return timeout_for(request),
            // The first one downloads what simulators need, then boots.
            Request::Sim {
                op: SimOp::Open { .. },
                ..
            } => SIM_OPEN_TIMEOUT,
            // Reading a screen starts a test runner the first time, and an app may be large.
            Request::Sim { .. } => SIM_TIMEOUT,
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

/// One machine's daemon, as this machine reaches it: directly, or relayed by
/// the local daemon to a mesh member. Commands that ask several machines hold
/// one for each; the others use this invocation's own route.
#[derive(Debug, Clone)]
pub struct Daemon {
    socket: PathBuf,
    member: Option<String>,
    /// When to stop waiting, and how long that was. The local daemon keeps
    /// each request's own limit.
    until: Option<(tokio::time::Instant, Duration)>,
}

/// The code of a machine that gave no answer in time.
pub const TIMEOUT: &str = "TIMEOUT";

impl Daemon {
    /// The daemon this invocation is routed to.
    pub fn selected(socket: &Path) -> Self {
        Self::new(socket, mesh_member().map(str::to_owned))
    }

    pub fn new(socket: &Path, member: Option<String>) -> Self {
        Self {
            socket: socket.to_path_buf(),
            member,
            until: None,
        }
    }

    /// The same daemon, with every answer due within `limit` from now.
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            until: Some((tokio::time::Instant::now() + limit, limit)),
            ..self.clone()
        }
    }

    /// Its answer to `request`; a refusal is an error. Hanging up at the
    /// deadline cancels the request there too.
    pub async fn ask(&self, request: &Request) -> Result<Response, CliError> {
        let answer = exchange(
            &self.socket,
            request,
            line_for(self.member.as_deref(), request)?,
        );
        let answer = match self.until {
            None => answer.await?,
            Some((until, limit)) => tokio::time::timeout_at(until, answer)
                .await
                .map_err(|_| timed_out(limit))??,
        };
        match answer {
            Response::Error {
                code,
                message,
                detail,
            } => Err(CliError::DaemonError {
                code,
                message,
                detail,
            }),
            answer => Ok(answer),
        }
    }
}

#[cfg(test)]
impl Daemon {
    /// What asking a daemon that never answers comes to.
    pub async fn at_deadline(&self) -> CliError {
        let (until, limit) = self.until.expect("a deadline");
        tokio::time::sleep_until(until).await;
        timed_out(limit)
    }
}

fn timed_out(limit: Duration) -> CliError {
    CliError::DaemonError {
        code: TIMEOUT.into(),
        message: format!("didn't answer in {} s", limit.as_secs_f32()),
        detail: None,
    }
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
    let limit = timeout_for(request);
    let sent = async {
        let stream = connect(socket).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
                CliError::DaemonNotRunning
            }
            _ => CliError::Io(e),
        })?;
        let (reader, mut writer) = stream.into_split();
        writer.write_all(json.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        Ok((reader, writer))
    };
    let (reader, _writer) = within(limit, sent).await?;
    read_reply(&mut BufReader::new(reader), &mut Batches::default(), limit)
        .await?
        .ok_or_else(closed_early)
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, CliError>>,
) -> Result<T, CliError> {
    match tokio::time::timeout(limit, work).await {
        Ok(done) => done,
        Err(_) => Err(CliError::RequestTimeout(limit.as_secs())),
    }
}

fn closed_early() -> CliError {
    CliError::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "the daemon closed the connection before its final reply",
    ))
}

/// Reads one reply, putting its batches together (`None` at end of stream).
/// `batches` keeps what arrived when a caller drops this midway. Each line
/// gets the whole `limit`: a long reply over a slow link isn't a daemon that
/// stopped answering.
pub(crate) async fn read_reply<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    batches: &mut Batches,
    limit: Duration,
) -> Result<Option<Response>, CliError> {
    loop {
        let mut line = String::new();
        let read = async { Ok(reader.read_line(&mut line).await?) };
        if within(limit, read).await? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = batches.take(serde_json::from_str(line.trim())?) {
            return Ok(Some(response));
        }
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
        None => Err(closed_early()),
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
        let spawn = |prompt: &str, plan_mode, root| Request::Spawn {
            prefer_chat: Default::default(),
            mode: None,
            project_root: "/p".into(),
            prompt: prompt.into(),
            agent: "claude".into(),
            name: None,
            base: None,
            root,
            worktree: None,
            command: None,
            no_auto: false,
            extra_args: vec![],
            plan_mode,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
            op_id: None,
        };
        assert_eq!(timeout_for(&spawn("review", false, true)), DELIVERY_TIMEOUT);
        assert_eq!(timeout_for(&spawn("  ", true, true)), DELIVERY_TIMEOUT);
        assert_eq!(timeout_for(&spawn("  ", false, true)), REQUEST_TIMEOUT);
        assert_eq!(timeout_for(&spawn("", false, true)), REQUEST_TIMEOUT);
        // A new worktree may have the project's setup to run first.
        assert_eq!(
            timeout_for(&spawn("review", false, false)),
            pu_core::config::SETUP_TIMEOUT + DELIVERY_TIMEOUT
        );
    }

    #[test]
    fn given_commit_checks_should_wait_for_all_of_the_phases_time_limits() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".pu")).unwrap();
        std::fs::write(
            pu_core::paths::config_path(tmp.path()),
            "commitChecks:\n  beforeCommit: [a]\n  beforePush: [b, { run: c, timeout: 20m }]\n",
        )
        .unwrap();
        let project_root = tmp.path().to_string_lossy().into_owned();
        let push = Request::EvaluateHookGate {
            project_root: project_root.clone(),
            worktree_path: project_root.clone(),
            git_dir: String::new(),
            input: GitHookInput::PrePush {
                remote_name: None,
                updates: String::new(),
            },
        };
        let commit = Request::EvaluateGate {
            event: "pre-commit".into(),
            worktree_path: project_root.clone(),
            project_root,
        };
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60) + REQUEST_TIMEOUT;
        assert_eq!(timeout_for(&push), minutes(25));
        assert_eq!(timeout_for(&commit), minutes(5));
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

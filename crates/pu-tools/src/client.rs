use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use pu_core::git_hook::GitHookInput;
use pu_core::protocol::{Batches, BrowserOp, Credential, Request, Response, SimOp, ToolCall};
use pu_core::types::CommitCheckPhase;

use crate::Error;

/// What this process can say of who it acts for (ROLE-1). The daemon knows
/// more of that from the process itself.
#[derive(Debug, Default)]
pub struct Identity {
    /// Proves the chat that a `pu mcp` was started for.
    pub credential: Option<Credential>,
    /// The run this process says it is part of.
    pub run_id: Option<String>,
}

static IDENTITY: OnceLock<Identity> = OnceLock::new();

/// Say who this process is on every connection from now on. The first word
/// counts.
pub fn identify_as(identity: Identity) {
    let _ = IDENTITY.set(identity);
}

tokio::task_local! {
    static CALL: ToolCall;
}

/// Run `work` for the tool call `call`: its requests name it.
pub async fn for_call<T>(call: ToolCall, work: impl Future<Output = T>) -> T {
    CALL.scope(call, work).await
}

/// `work`, to run in a task of its own, still for the tool call this one
/// runs for.
pub fn same_call<T>(work: impl Future<Output = T>) -> impl Future<Output = T> {
    let call = CALL.try_with(Clone::clone).ok();
    async move {
        match call {
            Some(call) => CALL.scope(call, work).await,
            None => work.await,
        }
    }
}

/// The line that goes before `request` on a new connection, if this process
/// has anything to say. `Health` goes alone: it is asked of any daemon, also
/// of one too old to read this.
fn introduction(request: &Request) -> Option<Request> {
    let identity = IDENTITY.get();
    let credential = identity.and_then(|identity| identity.credential.clone());
    let run_id = identity.and_then(|identity| identity.run_id.clone());
    let call = CALL.try_with(Clone::clone).ok();
    let nothing = credential.is_none() && run_id.is_none() && call.is_none();
    (!nothing && !matches!(request, Request::Health)).then_some(Request::Identify {
        credential,
        run_id,
        call,
    })
}

/// Send `request` to the local daemon and hand over the connection, for one
/// whose answer is a stream. Says who asks, like every request.
pub async fn open(
    socket: &Path,
    request: &Request,
) -> Result<(pu_transport::ReadHalf, pu_transport::WriteHalf), Error> {
    asked(socket, request, &serde_json::to_string(request)?).await
}

/// Connect to the daemon behind `socket`: its Unix socket, or on Windows the
/// private named pipe derived from that path (verified before any byte is
/// sent). Never starts a daemon.
pub async fn connect(socket: &Path) -> std::io::Result<pu_transport::Stream> {
    pu_transport::connect(&pu_transport::Endpoint::for_socket(socket)?).await
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The line to write for `request`: as is, or wrapped for the mesh `member`,
/// which the local daemon relays it to (C29). Nothing here dials another
/// machine or reads mesh keys.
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

/// A catalog that hasn't changed is held back for as long as other answers
/// may take, and then sent.
const CATALOG_TIMEOUT: Duration = Duration::from_secs(60);
/// A server may be downloaded before it starts, and a sign-in asks several
/// addresses. The daemon has limits for each step.
const OWN_TOOL_TIMEOUT: Duration = Duration::from_secs(4 * 60);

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
            Request::Browser {
                op: BrowserOp::Wait { timeout_ms, .. },
                ..
            } => REQUEST_TIMEOUT + Duration::from_millis(timeout_ms.unwrap_or_default()),
            // Reading a screen starts a test runner the first time, and an app may be large.
            Request::Sim { .. } => SIM_TIMEOUT,
            Request::OwnToolCatalog { .. } => CATALOG_TIMEOUT,
            Request::OwnToolTry { .. }
            | Request::OwnToolSignIn { .. }
            | Request::OwnToolSignedIn { .. } => OWN_TOOL_TIMEOUT,
            _ => REQUEST_TIMEOUT,
        }
}

/// One machine's daemon, as this machine reaches it: directly, or relayed by
/// the local daemon to a mesh member. Each caller holds its own, so calls to
/// different machines at once never mix.
#[derive(Debug, Clone)]
pub struct Daemon {
    socket: PathBuf,
    member: Option<String>,
    /// Requests that name an agent are refused unless it is in this project.
    project: Option<String>,
    /// When to stop waiting, and how long that was. The local daemon keeps
    /// each request's own limit.
    until: Option<(tokio::time::Instant, Duration)>,
}

/// The code of a machine that gave no answer in time.
pub const TIMEOUT: &str = "TIMEOUT";

impl Daemon {
    pub fn new(socket: &Path, member: Option<String>) -> Self {
        Self {
            socket: socket.to_path_buf(),
            member,
            project: None,
            until: None,
        }
    }

    /// The same daemon, for agents in `project` only when one is given.
    pub fn in_project(self, project: Option<String>) -> Self {
        Self { project, ..self }
    }

    /// The socket of this machine's daemon, which every request goes through.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The same daemon, with every answer due within `limit` from now.
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            until: Some((tokio::time::Instant::now() + limit, limit)),
            ..self.clone()
        }
    }

    /// Its answer to `request`; a refusal is an error.
    pub async fn ask(&self, request: &Request) -> Result<Response, Error> {
        accepted(self.send(request).await?)
    }

    /// Its answer to `request`, a refusal included. Hanging up at the
    /// deadline cancels the request there too.
    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        // Agent IDs are daemon-wide: an explicit project constrains them.
        if let (Some(project), Some(agent_id)) = (&self.project, agent_of(request)) {
            let resolve = Request::ResolveAgent {
                agent_id: agent_id.clone(),
                project_root: Some(project.clone()),
            };
            let resolved = self.send_line(&resolve).await?;
            if !matches!(resolved, Response::AgentResolved { .. }) {
                return Ok(resolved);
            }
        }
        self.send_line(request).await
    }

    async fn send_line(&self, request: &Request) -> Result<Response, Error> {
        let answer = exchange(&self.socket, request, self.line(request)?);
        match self.until {
            None => answer.await,
            Some((until, limit)) => tokio::time::timeout_at(until, answer)
                .await
                .map_err(|_| timed_out(limit))?,
        }
    }

    fn line(&self, request: &Request) -> Result<String, Error> {
        Ok(line_for(self.member.as_deref(), request)?)
    }

    /// Send `request` on a connection of its own, for one whose answers keep
    /// coming: read them with [`read_reply`]. Closing it cancels the request.
    pub async fn open(
        &self,
        request: &Request,
    ) -> Result<(BufReader<pu_transport::ReadHalf>, pu_transport::WriteHalf), Error> {
        let line = self.line(request)?;
        let (reader, writer) = asked(&self.socket, request, &line).await?;
        Ok((BufReader::new(reader), writer))
    }

    /// Send a request whose daemon streams updates before its final reply
    /// (`CloneProject`): `on_update` sees every reply `is_update` accepts, and
    /// the first other reply is returned. No overall timeout: the daemon
    /// bounds the work, and closing the connection (Ctrl-C) cancels it.
    pub async fn stream(
        &self,
        request: &Request,
        is_update: impl Fn(&Response) -> bool,
        mut on_update: impl FnMut(&Response),
    ) -> Result<Response, Error> {
        let (reader, _writer) = self.open(request).await?;
        read_until_final(reader, &is_update, &mut on_update)
            .await?
            .ok_or_else(closed_early)
    }
}

/// The agent `request` works on, when it names just that.
fn agent_of(request: &Request) -> Option<&String> {
    match request {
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
    }
}

/// `answer`, unless it is a refusal.
pub fn accepted(answer: Response) -> Result<Response, Error> {
    match answer {
        Response::Error {
            code,
            message,
            detail,
        } => Err(Error::DaemonError {
            code,
            message,
            detail,
        }),
        answer => Ok(answer),
    }
}

#[cfg(test)]
impl Daemon {
    /// What asking a daemon that never answers comes to.
    pub async fn at_deadline(&self) -> Error {
        let (until, limit) = self.until.expect("a deadline");
        tokio::time::sleep_until(until).await;
        timed_out(limit)
    }
}

fn timed_out(limit: Duration) -> Error {
    Error::DaemonError {
        code: TIMEOUT.into(),
        message: format!("didn't answer in {} s", limit.as_secs_f32()),
        detail: None,
    }
}

/// Send `request` to the local daemon itself, never relayed to a mesh
/// member: the daemon's own health probe and lifecycle.
pub async fn send_local_request(socket: &Path, request: &Request) -> Result<Response, Error> {
    exchange(socket, request, serde_json::to_string(request)?).await
}

async fn connect_to(socket: &Path) -> Result<pu_transport::Stream, Error> {
    connect(socket).await.map_err(|e| match e.kind() {
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound => {
            Error::DaemonNotRunning
        }
        _ => Error::Io(e),
    })
}

/// A new connection that `json`, which is `request`, was sent on.
async fn asked(
    socket: &Path,
    request: &Request,
    json: &str,
) -> Result<(pu_transport::ReadHalf, pu_transport::WriteHalf), Error> {
    let mut lines = match introduction(request) {
        Some(first) => serde_json::to_string(&first)? + "\n",
        None => String::new(),
    };
    lines.push_str(json);
    lines.push('\n');
    let (reader, mut writer) = connect_to(socket).await?.into_split();
    writer.write_all(lines.as_bytes()).await?;
    Ok((reader, writer))
}

async fn exchange(socket: &Path, request: &Request, json: String) -> Result<Response, Error> {
    let limit = timeout_for(request);
    let (reader, _writer) = within(limit, asked(socket, request, &json)).await?;
    read_reply(&mut BufReader::new(reader), &mut Batches::default(), limit)
        .await?
        .ok_or_else(closed_early)
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    match tokio::time::timeout(limit, work).await {
        Ok(done) => done,
        Err(_) => Err(Error::RequestTimeout(limit.as_secs())),
    }
}

fn closed_early() -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "the daemon closed the connection before its final reply",
    ))
}

/// Reads one reply, putting its batches together (`None` at end of stream).
/// `batches` keeps what arrived when a caller drops this midway. Each line
/// gets the whole `limit`: a long reply over a slow link isn't a daemon that
/// stopped answering.
pub async fn read_reply<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    batches: &mut Batches,
    limit: Duration,
) -> Result<Option<Response>, Error> {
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

/// Reads reply lines, handing updates to `on_update`, until the final one
/// (`None` at end of stream).
async fn read_until_final<R: tokio::io::AsyncBufRead + Unpin>(
    mut reader: R,
    is_update: &impl Fn(&Response) -> bool,
    on_update: &mut impl FnMut(&Response),
) -> Result<Option<Response>, Error> {
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.map_err(Error::Io)? == 0 {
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
            role: None,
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

        let resp = Daemon::new(&sock, None)
            .send(&Request::Health)
            .await
            .unwrap();
        match resp {
            Response::HealthReport {
                protocol_version, ..
            } => {
                assert_eq!(protocol_version, PROTOCOL_VERSION);
            }
            other => panic!("expected HealthReport, got {other:?}"),
        }

        // Cleanup
        Daemon::new(&sock, None).send(&Request::Shutdown).await.ok();
        handle.await.ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn given_no_daemon_should_return_error() {
        let tmp = TempDir::new().unwrap();
        let sock = tmp.path().join("nonexistent.sock");
        let result = Daemon::new(&sock, None).send(&Request::Health).await;
        assert!(result.is_err());
    }
}

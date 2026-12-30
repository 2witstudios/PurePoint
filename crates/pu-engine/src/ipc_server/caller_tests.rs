//! Who a connection is taken for, over a real socket (ROLE-1, ROLE-3).

use std::collections::HashSet;
use std::time::Duration;

use pu_core::protocol::{AuditEntry, CallingAgent, Credential, ToolCall};
use pu_core::roles::{Access, Role};
use pu_transport::{ReadHalf, WriteHalf};

use super::*;
use crate::callers::{CALLER_REFUSED, Subject};
use crate::roles::ROLE_REFUSED;
use crate::test_helpers::{MeshComputer, wait_for_echo};

const RUN: &str = "r-1";

struct Daemon {
    engine: Arc<Engine>,
    dir: tempfile::TempDir,
    project_root: String,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Daemon {
    async fn start() -> Self {
        Self::of(Engine::new()).await
    }

    async fn of(engine: Engine) -> Self {
        let dir = tempfile::tempdir().unwrap();
        engine.init_agents_audit(dir.path());
        let project = pu_core::canon::canonicalize(dir.path())
            .unwrap()
            .join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project_root = project.to_string_lossy().into_owned();
        let init = Request::Init {
            project_root: project_root.clone(),
        };
        engine.handle_request(init).await;
        let server = IpcServer::bind(&dir.path().join("d.sock"), engine).unwrap();
        Self {
            engine: server.engine().clone(),
            dir,
            project_root,
            server: tokio::spawn(server.run()),
        }
    }

    /// The run [`RUN`] of `ag-1`, which `ag-0` started.
    fn run(&self) {
        self.run_as(Default::default());
    }

    fn run_as(&self, access: Arc<Access>) {
        let subject = Subject {
            agent_id: "ag-1".into(),
            project_root: self.project_root.clone(),
            terminal: false,
            started_by: vec!["ag-0".into()],
            access,
        };
        self.engine.callers().accepted(RUN, subject);
    }

    /// The same, and this test's own process is that run's.
    fn run_here(&self) {
        self.run();
        self.engine.callers().started(RUN, std::process::id());
    }

    /// The same in a role with `permissions`.
    fn run_here_with(&self, permissions: &str) {
        self.run_as(role(permissions));
        self.engine.callers().started(RUN, std::process::id());
    }

    /// The person starts a terminal that repeats what is typed.
    async fn echo(&self) -> String {
        let spawn = echo_in(&self.project_root);
        match self.engine.handle_request(spawn).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("{other:?}"),
        }
    }

    async fn kill(&self, id: &str) {
        self.engine
            .handle_request(kill(&self.project_root, id))
            .await;
    }

    async fn dial(&self) -> Client {
        Client::dial(&self.dir.path().join("d.sock")).await
    }

    async fn ask(&self, request: &Request) -> Response {
        self.dial().await.ask(request).await
    }

    async fn audit(&self) -> Vec<AuditEntry> {
        let read = self
            .engine
            .handle_request(Request::Audit {
                about: None,
                since: None,
                limit: 100,
            })
            .await;
        match read {
            Response::Audit { entries, .. } => entries,
            other => panic!("{other:?}"),
        }
    }

    /// The audit once it holds anything: a line is written when its answer is
    /// already on its way.
    async fn recorded(&self) -> Vec<AuditEntry> {
        let read = async {
            loop {
                let audit = self.audit().await;
                if !audit.is_empty() {
                    break audit;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let read = tokio::time::timeout(Duration::from_secs(10), read).await;
        read.expect("nothing was recorded")
    }

    /// `op outcome` of each line.
    async fn operations(&self) -> Vec<String> {
        let entries = self.audit().await;
        let field = |entry: &AuditEntry, name: &str| entry.fields[name].clone();
        entries
            .iter()
            .map(|entry| format!("{} {}", field(entry, "op"), field(entry, "outcome")))
            .collect()
    }
}

struct Client {
    read: BufReader<ReadHalf>,
    write: WriteHalf,
}

impl Client {
    async fn dial(path: &Path) -> Self {
        let endpoint = Endpoint::for_socket(path).unwrap();
        let (read, write) = pu_transport::connect(&endpoint).await.unwrap().into_split();
        Self {
            read: BufReader::new(read),
            write,
        }
    }

    async fn say(&mut self, request: &Request) {
        let line = serde_json::to_string(request).unwrap() + "\n";
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    /// The next answer, or `None` once the daemon closed the connection.
    async fn next(&mut self) -> Option<Response> {
        let mut line = String::new();
        let read = self.read.read_line(&mut line);
        let read = tokio::time::timeout(Duration::from_secs(10), read).await;
        match read.expect("the daemon says nothing") {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        }
    }

    async fn ask(&mut self, request: &Request) -> Response {
        self.say(request).await;
        self.next().await.expect("the daemon closed the connection")
    }
}

fn role(permissions: &str) -> Arc<Access> {
    let role = Role::parse(&format!("permissions: [{permissions}]")).unwrap();
    Arc::new(role.within(pu_core::roles::Who::role_here("tester"), &Access::full()))
}

fn echo_in(project_root: &str) -> Request {
    let spawn = serde_json::json!({
        "type": "spawn", "project_root": project_root, "prompt": "",
        "agent": "terminal", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
    });
    serde_json::from_value(spawn).unwrap()
}

fn kill(project_root: &str, id: &str) -> Request {
    Request::Kill {
        project_root: project_root.into(),
        target: pu_core::protocol::KillTarget::Agent(id.into()),
        exclude: Vec::new(),
    }
}

fn typed(agent_id: &str, text: &str) -> Request {
    Request::Input {
        agent_id: agent_id.into(),
        data: text.into(),
        submit: false,
        cancel_on_disconnect: false,
    }
}

fn me(answer: Response) -> Option<CallingAgent> {
    match answer {
        Response::Caller { agent } => agent,
        other => panic!("{other:?}"),
    }
}

fn code(answer: &Response) -> &str {
    match answer {
        Response::Error { code, .. } => code,
        other => panic!("{other:?}"),
    }
}

fn with_credential(credential: Credential) -> Request {
    Request::Identify {
        credential: Some(credential),
        run_id: None,
        call: Some(ToolCall {
            tool: "list_agents".into(),
            id: Some("toolu_1".into()),
        }),
    }
}

/// What `pu mcp` says in a harness that PurePoint didn't start.
fn from_a_tool_elsewhere() -> Request {
    Request::Identify {
        credential: None,
        run_id: None,
        call: Some(ToolCall {
            tool: "list_agents".into(),
            id: None,
        }),
    }
}

fn from_shell_of(run_id: &str) -> Request {
    Request::Identify {
        credential: None,
        run_id: Some(run_id.into()),
        call: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_person_should_answer_them_and_record_nothing() {
    let daemon = Daemon::start().await;
    daemon.run();
    assert_eq!(me(daemon.ask(&Request::WhoAmI).await), None);
    // A shell of an earlier daemon's, or of another one's.
    let mut client = daemon.dial().await;
    client.say(&from_shell_of("r-of-another")).await;
    assert_eq!(me(client.ask(&Request::WhoAmI).await), None);
    assert_eq!(daemon.operations().await, [""; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_process_of_an_agents_run_should_be_it_whatever_it_says() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let agent = me(daemon.ask(&Request::WhoAmI).await).unwrap();
    assert_eq!(
        agent,
        CallingAgent {
            agent_id: "ag-1".into(),
            run_id: RUN.into(),
            project_root: daemon.project_root.clone(),
            started_by: vec!["ag-0".into()],
            has_tools: false,
            role: "full".into(),
            permissions: pu_core::protocol::Permission::ALL.into(),
        }
    );
    let mut client = daemon.dial().await;
    client.say(&from_shell_of("r-of-another")).await;
    assert_eq!(me(client.ask(&Request::WhoAmI).await).unwrap(), agent);
    // To be told who it is, is to do nothing.
    assert_eq!(daemon.operations().await, [""; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_credential_should_be_its_agent_and_record_the_tool_call() {
    let daemon = Daemon::start().await;
    daemon.run();
    let credential = daemon.engine.callers().credential(RUN).unwrap();
    let secret = credential.expose().to_owned();
    let mut client = daemon.dial().await;
    client.say(&with_credential(credential)).await;
    let agent = me(client.ask(&Request::WhoAmI).await).unwrap();
    assert!(agent.agent_id == "ag-1" && agent.has_tools);
    let status = Request::Status {
        project_root: daemon.project_root.clone(),
        agent_id: None,
    };
    client.ask(&status).await;

    let audit = daemon.recorded().await;
    let fields = &audit.last().unwrap().fields;
    for (name, value) in [
        ("by", "ag-1"),
        ("run", RUN),
        ("from", "ag-0,person"),
        ("via", "tool"),
        ("tool", "list_agents"),
        ("call", "toolu_1"),
        ("op", "status"),
        ("outcome", "ok"),
    ] {
        assert_eq!(
            fields.get(name).map(String::as_str),
            Some(value),
            "{name}: {fields:?}"
        );
    }
    let log = std::fs::read_to_string(daemon.dir.path().join("audit/agents.log")).unwrap();
    assert!(!log.contains(&secret));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_credential_that_proves_nothing_should_refuse_and_close() {
    let daemon = Daemon::start().await;
    daemon.run();
    let mut client = daemon.dial().await;
    let bad = Credential::new(format!("{RUN}.guess"));
    let answer = client.ask(&with_credential(bad)).await;
    assert_eq!(code(&answer), CALLER_REFUSED);
    assert!(client.next().await.is_none());
    let refused = format!("identify error:{CALLER_REFUSED}");
    daemon.recorded().await;
    assert_eq!(daemon.operations().await, [refused]);
}

/// A process that outlived the last daemon, or a `tmux` server of the
/// person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_run_of_an_earlier_daemons_should_refuse_an_agents_and_know_the_persons() {
    let state = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    engine.init_engine_state(state.path()).await.unwrap();
    let daemon = Daemon::of(engine).await;
    for (id, by) in [("ag-shell", None), ("ag-theirs", Some("ag-1"))] {
        let entry = serde_json::json!({
            "id": id, "name": id, "agentType": "terminal", "status": "broken",
            "startedAt": "2026-10-10T00:00:00Z", "startedBy": by.as_slice(),
        });
        let entry = serde_json::from_value(entry).unwrap();
        pu_core::manifest::update_manifest(Path::new(&daemon.project_root), |mut manifest| {
            manifest.agents.insert(id.into(), entry);
            manifest
        })
        .unwrap();
    }
    for (agent, refused) in [("ag-shell", false), ("ag-theirs", true), ("ag-gone", true)] {
        let launcher = daemon.engine.run_launcher().unwrap();
        let subject = Subject {
            agent_id: agent.into(),
            project_root: daemon.project_root.clone(),
            terminal: false,
            started_by: Vec::new(),
            access: Default::default(),
        };
        let run = launcher.accept(subject, "spawn", None).await.unwrap();
        let run_id = run.run_id().to_owned();
        drop(run);
        daemon.engine.callers().forget_all();
        let mut client = daemon.dial().await;
        client.say(&from_shell_of(&run_id)).await;
        let answer = client.ask(&Request::WhoAmI).await;
        assert_eq!(
            matches!(answer, Response::Error { .. }),
            refused,
            "{agent}: {answer:?}"
        );
    }
}

/// A `pu` that got no answer would start a second daemon.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_caller_that_cannot_be_told_should_still_learn_the_daemon_lives() {
    let daemon = Daemon::start().await;
    let socket = daemon.dir.path().join("d.sock");
    // A child of the daemon, which is this process, that nobody registered.
    let ask = "$|=1; use IO::Socket::UNIX; my $s = IO::Socket::UNIX->new(Peer => $ARGV[0]); \
               for (1, 2) { print $s \"$ARGV[$_]\\n\"; print scalar <$s> }";
    let health = serde_json::to_string(&Request::Health).unwrap();
    let who = serde_json::to_string(&Request::WhoAmI).unwrap();
    let started = std::time::Instant::now();
    let mut child = tokio::process::Command::new("perl")
        .args(["-e", ask])
        .arg(&socket)
        .args([health, who])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut answers = BufReader::new(child.stdout.take().unwrap()).lines();
    let health = answers.next_line().await.unwrap().unwrap();
    assert!(health.contains("health_report"), "{health}");
    assert!(started.elapsed() < Duration::from_secs(2));
    let who = answers.next_line().await.unwrap().unwrap();
    assert!(who.contains(CALLER_REFUSED), "{who}");
}

/// Who a connection is does not change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_second_introduction_should_refuse_it_and_stay_who_it_was() {
    let daemon = Daemon::start().await;
    daemon.run();
    let credential = daemon.engine.callers().credential(RUN).unwrap();
    let mut client = daemon.dial().await;
    assert_eq!(me(client.ask(&Request::WhoAmI).await), None);
    let answer = client.ask(&with_credential(credential)).await;
    assert!(matches!(answer, Response::Error { .. }), "{answer:?}");
    assert_eq!(me(client.ask(&Request::WhoAmI).await), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_run_that_ends_should_refuse_its_next_request() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let mut client = daemon.dial().await;
    client.ask(&Request::WhoAmI).await;
    daemon.engine.callers().ended(RUN, HashSet::new());
    let answer = client.ask(&Request::WhoAmI).await;
    assert_eq!(code(&answer), CALLER_REFUSED);
    assert!(client.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_run_that_ends_should_end_its_streams() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let project_root = daemon.project_root.clone();
    let streams = [
        Request::SubscribeStatus {
            project_root: project_root.clone(),
        },
        Request::SubscribeWorkspace {
            project_root: project_root.clone(),
        },
        Request::SubscribeProjects,
    ];
    let mut clients = Vec::new();
    for stream in &streams {
        let mut client = daemon.dial().await;
        let answer = client.ask(stream).await;
        assert!(!matches!(answer, Response::Error { .. }), "{answer:?}");
        clients.push(client);
    }
    daemon.engine.callers().ended(RUN, HashSet::new());
    for (client, stream) in clients.iter_mut().zip(&streams) {
        let closed = async { while client.next().await.is_some() {} };
        let closed = tokio::time::timeout(Duration::from_secs(10), closed).await;
        assert!(closed.is_ok(), "still open: {stream:?}");
    }
}

/// What it starts carries where it came from, up to the person.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_starts_one_should_record_whose_it_is() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let spawn = serde_json::json!({
        "type": "spawn", "project_root": daemon.project_root, "prompt": "",
        "agent": "terminal", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
    });
    let spawn = serde_json::from_value(spawn).unwrap();
    let Response::SpawnResult { agent_id, .. } = daemon.ask(&spawn).await else {
        panic!("not started");
    };
    let manifest = pu_core::manifest::read_manifest(Path::new(&daemon.project_root)).unwrap();
    assert_eq!(manifest.agents[&agent_id].started_by, ["ag-1", "ag-0"]);
    let kill = serde_json::json!({
        "type": "kill", "project_root": daemon.project_root,
        "target": {"kind": "agent", "id": agent_id},
    });
    if let Ok(kill) = serde_json::from_value(kill) {
        daemon.engine.handle_request(kill).await;
    }
}

/// Git runs the project's own hooks, and those may run `pu`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_hook_of_a_git_the_daemon_runs_should_be_whoever_asked() {
    use std::os::unix::fs::PermissionsExt as _;
    let daemon = Daemon::start().await;
    daemon.run_here();
    let root = Path::new(&daemon.project_root);
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "x"],
    ] {
        let mut git = crate::test_isolation::git();
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(root).status().unwrap().success());
    }
    let hook = root.join(".git/hooks/post-checkout");
    let said = daemon.dir.path().join("said");
    let ask = "use IO::Socket::UNIX; my $s = IO::Socket::UNIX->new(Peer => $ARGV[0]); \
               print $s qq({\"type\":\"who_am_i\"}\\n); print scalar <$s>";
    let socket = daemon.dir.path().join("d.sock");
    let script = format!(
        "#!/bin/sh\nperl -e '{ask}' '{}' > '{}'\n",
        socket.display(),
        said.display()
    );
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let create = serde_json::json!({
        "type": "create_worktree", "project_root": daemon.project_root, "name": "a",
    });
    let answer = daemon.ask(&serde_json::from_value(create).unwrap()).await;
    assert!(
        matches!(answer, Response::CreateWorktreeResult { .. }),
        "{answer:?}"
    );
    let said = std::fs::read_to_string(said).unwrap();
    let agent = me(serde_json::from_str(&said).unwrap()).unwrap();
    assert_eq!(agent.agent_id, "ag-1");
}

/// The other machine knows only this one: what the agent did there is
/// recorded here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_request_for_another_machine_should_record_it_and_the_machine() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let call = Request::MeshPeerCall {
        member: "m-gone".into(),
        request: Box::new(Request::Status {
            project_root: "/elsewhere".into(),
            agent_id: None,
        }),
    };
    let answer = daemon.ask(&call).await;
    let audit = daemon.recorded().await;
    let fields = &audit.last().unwrap().fields;
    assert_eq!(fields["op"], "status");
    assert_eq!(fields["machine"], "m-gone");
    assert_eq!(fields["outcome"], format!("error:{}", code(&answer)));
}

/// What follows a call goes to the other machine, which doesn't know the
/// agent.
#[tokio::test]
async fn given_what_an_agent_sends_after_a_call_should_record_each_kind_once() {
    let daemon = Daemon::start().await;
    daemon.run_here();
    let agent = crate::test_helpers::agent_caller("ag-1", &daemon.project_root);
    let typed = serde_json::json!({"type": "input", "agent_id": "ag-9", "data": "6869"});
    let resized = serde_json::json!({"type": "resize", "agent_id": "ag-9", "cols": 80, "rows": 24});
    let lines = format!("{typed}\nnot a request\n{typed}\n{resized}\n{typed}");
    for caller in [&agent, &Principal::Local] {
        let mut overheard = relay::Overheard::new(&daemon.engine, caller, "m-mini");
        for bytes in lines.as_bytes().chunks(7) {
            overheard.pass(bytes).await;
        }
    }
    assert_eq!(daemon.operations().await, ["input ok", "resize ok"]);
    let fields = &daemon.audit().await[0].fields;
    assert_eq!((&*fields["machine"], &*fields["agent"]), ("m-mini", "ag-9"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_machines_own_socket_should_ask_who_is_calling_there_too() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let dir = tempfile::tempdir().unwrap();
    a.engine.init_agents_audit(dir.path());
    let subject = Subject {
        agent_id: "ag-1".into(),
        project_root: "/work".into(),
        terminal: false,
        started_by: Vec::new(),
        access: Default::default(),
    };
    a.engine.callers().accepted(RUN, subject);
    a.engine.callers().started(RUN, std::process::id());
    let _sockets = machines::VirtualSockets::start(
        a.engine.clone(),
        Arc::new(Semaphore::new(8)),
        PeerIdentity::is_same_user,
    );
    let path = a
        .store
        .dir()
        .join("machines")
        .join(&b.member_id)
        .join("daemon.sock");
    let endpoint = Endpoint::for_socket(&path).unwrap();
    while pu_transport::connect(&endpoint).await.is_err() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut client = Client::dial(&path).await;
    // Nothing listens on the other computer.
    let status = Request::Status {
        project_root: "/elsewhere".into(),
        agent_id: None,
    };
    let answer = client.ask(&status).await;
    a.engine.callers().ended(RUN, HashSet::new());
    let after = client.ask(&status).await;
    assert_eq!(code(&after), CALLER_REFUSED);

    a.engine.flush_audits(Duration::from_secs(5)).await;
    let log = std::fs::read_to_string(dir.path().join("audit/agents.log")).unwrap();
    let first = log.lines().next().unwrap();
    for part in [
        "by=ag-1",
        &format!("machine={}", b.member_id),
        code(&answer),
    ] {
        assert!(first.contains(part), "{part}: {log}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_with_a_role_should_do_what_it_allows_and_record_what_it_refused() {
    let daemon = Daemon::start().await;
    daemon.run_here_with("read");
    let agent = me(daemon.ask(&Request::WhoAmI).await).unwrap();
    assert_eq!(agent.role, "tester");
    assert_eq!(
        agent.permissions,
        [pu_core::protocol::Permission::Read].into()
    );

    let mut client = daemon.dial().await;
    let refused = client.ask(&kill(&daemon.project_root, "ag-2")).await;
    assert_eq!(code(&refused), ROLE_REFUSED);
    let status = Request::Status {
        project_root: daemon.project_root.clone(),
        agent_id: None,
    };
    let status = client.ask(&status).await;
    assert!(!matches!(status, Response::Error { .. }), "{status:?}");
    daemon.recorded().await;
    let refused = format!("kill error:{ROLE_REFUSED}");
    assert!(daemon.operations().await.contains(&refused));
    assert_eq!(daemon.audit().await[0].fields["role"], "tester");
}

/// It is answered as a stream, apart from the requests that the engine checks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_role_should_not_say_which_app_updates_purepoint() {
    let daemon = Daemon::start().await;
    let app = Request::RegisterApp {
        path: daemon.project_root.clone(),
        version: "1.0.0".into(),
        can_update: true,
    };
    daemon.run_here_with("read, admin");
    assert_eq!(code(&daemon.ask(&app).await), ROLE_REFUSED);
    // Without one it is looked at: that folder is no app.
    daemon.run_here();
    assert_eq!(code(&daemon.ask(&app).await), "INVALID_ARGUMENT");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_watches_a_terminal_should_type_only_if_its_role_allows() {
    // Its own terminal; the person's runs what they may.
    for (permissions, is_own, types) in [
        ("read", true, false),
        ("read, terminal_input", true, true),
        ("read, terminal_input", false, false),
    ] {
        let daemon = Daemon::start().await;
        let terminal = daemon.echo().await;
        if is_own {
            let access = role(permissions);
            daemon
                .engine
                .roles()
                .give(&terminal, &access)
                .await
                .unwrap();
        }
        daemon.run_here_with(permissions);
        let mut client = daemon.dial().await;
        let attach = Request::Attach {
            agent_id: terminal.clone(),
            replay: None,
            client_id: None,
        };
        let ready = client.ask(&attach).await;
        assert!(matches!(ready, Response::AttachReady { .. }), "{ready:?}");
        // Its terminal's Enter: the console's line editing takes only `\r`.
        let enter = if cfg!(windows) { "\r" } else { "\n" };
        let line = format!("from-the-agent{enter}");
        client.say(&typed(&terminal, &line)).await;
        let mut seen = Vec::new();
        let typed = loop {
            match client.next().await.expect("the stream ended") {
                Response::Error { code, .. } => {
                    assert_eq!(code, ROLE_REFUSED);
                    break false;
                }
                Response::Output { data, .. } => seen.extend(data),
                _ => {}
            }
            if String::from_utf8_lossy(&seen).contains("from-the-agent") {
                break true;
            }
        };
        assert_eq!(typed, types);
        wait_for_echo(&daemon.engine, &terminal, b"from-the-person").await;
        let (buffer, _pty, _) = daemon.engine.get_attach_handles(&terminal).await.unwrap();
        let seen = String::from_utf8_lossy(&buffer.read_all()).into_owned();
        assert_eq!(seen.contains("from-the-agent"), types, "{seen}");
        let audit = daemon.audit().await;
        let input = audit.iter().find(|it| it.fields["op"] == "input");
        let outcome = &input.expect("not in the audit").fields["outcome"];
        assert_eq!(outcome == "ok", types, "{outcome}");
        // What `wait_for_echo` tells of when a line never shows.
        #[cfg(windows)]
        {
            let writes = _pty.writes();
            assert!(
                writes.contains(r#""from-the-person\r": Ok(())"#),
                "{writes}"
            );
            assert!(!writes.contains("can't be asked"), "{writes}");
        }
        daemon.kill(&terminal).await;
    }
}

/// What it sends another machine goes there whole or not at all.
#[tokio::test]
async fn given_an_agent_with_a_role_should_send_another_machine_only_what_it_allows() {
    let daemon = Daemon::start().await;
    let Principal::Agent(mut agent) =
        crate::test_helpers::agent_caller("ag-1", &daemon.project_root)
    else {
        unreachable!()
    };
    let status = serde_json::json!({"type": "status", "project_root": "/p"});
    let typed = serde_json::to_string(&typed("ag-9", "hi")).unwrap();
    let lines = format!("{typed}\nnot a request\n{status}\n{typed}\n{status}");
    for (permissions, sent) in [
        ("read", format!("{status}\n")),
        (
            "read, terminal_input",
            format!("{typed}\n{status}\n{typed}\n"),
        ),
    ] {
        agent.access = role(permissions);
        let caller = Principal::Agent(agent.clone());
        for size in [1, 7, lines.len()] {
            let mut overheard = relay::Overheard::new(&daemon.engine, &caller, "m-mini");
            let mut passed = Vec::new();
            for bytes in lines.as_bytes().chunks(size) {
                passed.extend(overheard.pass(bytes).await.unwrap());
            }
            assert_eq!(String::from_utf8(passed).unwrap(), sent);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_role_to_approve_should_take_only_the_persons_word() {
    let state = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    engine.init_engine_state(state.path()).await.unwrap();
    let daemon = Daemon::of(engine).await;
    let roles = Path::new(&daemon.project_root).join(".pu/roles");
    std::fs::create_dir_all(&roles).unwrap();
    std::fs::write(roles.join("builder.yaml"), "permissions: [read]").unwrap();
    let list = Request::RoleList {
        project_root: daemon.project_root.clone(),
    };
    let builder = async || match daemon.ask(&list).await {
        Response::RoleList { roles } => roles.into_iter().find(|r| r.name == "builder").unwrap(),
        other => panic!("{other:?}"),
    };
    let approve = Request::RoleApprove {
        project_root: daemon.project_root.clone(),
        name: "builder".into(),
        digest: builder().await.digest,
    };
    // From a shell in one of PurePoint's terminals.
    daemon.run();
    let mut shell = daemon.dial().await;
    shell.say(&from_shell_of("r-of-another")).await;
    assert_eq!(code(&shell.ask(&approve).await), ROLE_REFUSED);
    // By a model in a harness outside PurePoint.
    let mut model = daemon.dial().await;
    model.say(&from_a_tool_elsewhere()).await;
    assert_eq!(code(&model.ask(&approve).await), ROLE_REFUSED);
    // By an agent that may do everything.
    let credential = daemon.engine.callers().credential(RUN).unwrap();
    let mut agent = daemon.dial().await;
    agent.say(&with_credential(credential)).await;
    assert_eq!(code(&agent.ask(&approve).await), ROLE_REFUSED);
    assert!(!builder().await.approved);

    let approved = daemon.ask(&approve).await;
    assert!(matches!(approved, Response::Ok), "{approved:?}");
    assert!(builder().await.approved);
}

/// An agent's role goes with it to another computer of the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_starts_one_elsewhere_should_give_it_no_more_than_it_has() {
    use std::net::{IpAddr, Ipv4Addr};

    use crate::mesh::edge::{Limits, ListenConfig, Listener};

    let b = MeshComputer::create();
    let a = MeshComputer::join(&b, "b");
    let listener = Listener::start(
        b.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0].to_string();
    a.store.add_peer(&b.member_id, &address).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = pu_core::canon::canonicalize(dir.path()).unwrap();
    let project_root = project.to_string_lossy().into_owned();
    let init = Request::Init {
        project_root: project_root.clone(),
    };
    b.engine.handle_request(init).await;

    let access = role("read, start, terminal_input");
    let subject = Subject {
        agent_id: "ag-1".into(),
        project_root: "/work".into(),
        terminal: false,
        started_by: Vec::new(),
        access: Arc::clone(&access),
    };
    a.engine.callers().accepted(RUN, subject);
    a.engine.callers().started(RUN, std::process::id());
    let _sockets = machines::VirtualSockets::start(
        a.engine.clone(),
        Arc::new(Semaphore::new(8)),
        PeerIdentity::is_same_user,
    );
    let machine = a.store.dir().join("machines").join(&b.member_id);
    let path = machine.join("daemon.sock");
    let endpoint = Endpoint::for_socket(&path).unwrap();
    while pu_transport::connect(&endpoint).await.is_err() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let started = Client::dial(&path).await.ask(&echo_in(&project_root)).await;
    let Response::SpawnResult { agent_id, .. } = started else {
        panic!("{started:?}");
    };
    let manifest = pu_core::manifest::read_manifest(&project).unwrap();
    assert_eq!(manifest.agents[&agent_id].role.as_deref(), Some("tester"));
    // The apps show it by what the daemon reports.
    for mut ask in [
        serde_json::json!({"type": "status", "agent_id": agent_id}),
        serde_json::json!({"type": "inventory", "kind": "agents"}),
    ] {
        ask["project_root"] = project_root.as_str().into();
        let told = b
            .engine
            .handle_request(serde_json::from_value(ask).unwrap())
            .await;
        let told = serde_json::to_string(&told).unwrap();
        assert!(told.contains(r#""role":"tester""#), "{told}");
    }
    let there = b.engine.roles().of(&agent_id, Some("tester"), &[]).unwrap();
    // The same, and whose role it is.
    let mut told = (*access).clone();
    told.told_by(&a.member_id);
    assert_eq!(*there, told);
    let end = kill(&project_root, &agent_id);
    let refused = Client::dial(&path).await.ask(&end).await;
    assert_eq!(code(&refused), ROLE_REFUSED);
    b.engine.handle_request(end).await;
}

#[cfg(unix)]
#[path = "person_tests.rs"]
mod person;

#[cfg(windows)]
#[path = "from_the_app_tests.rs"]
mod from_the_app;

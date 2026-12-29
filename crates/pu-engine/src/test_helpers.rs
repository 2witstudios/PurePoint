use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use crate::engine::Engine;

pub(crate) use crate::test_isolation::isolate_user_dirs;

/// Shared test helper: initialise a project and spawn a root agent.
/// Returns (engine, agent_id, _tmp).
pub(crate) async fn init_and_spawn() -> (Engine, String, TempDir) {
    init_and_spawn_command(None).await
}

/// Use a controlled PTY command when a test requires deterministic output.
pub(crate) async fn init_and_spawn_command(command: Option<&str>) -> (Engine, String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let project_root = tmp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    let pr = project_root.to_string_lossy().to_string();

    let engine = Engine::new();

    // Init
    engine
        .handle_request(Request::Init {
            project_root: pr.clone(),
        })
        .await;

    // Spawn with --root so no git worktree needed
    let resp = engine
        .handle_request(Request::Spawn {
            prefer_chat: Default::default(),
            mode: None,
            project_root: pr,
            prompt: String::new(),
            agent: "terminal".into(),
            name: None,
            base: None,
            root: true,
            worktree: None,
            command: command.map(str::to_owned),
            no_auto: false,
            extra_args: vec![],
            plan_mode: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
            op_id: None,
            role: None,
        })
        .await;

    let agent_id = match resp {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("expected SpawnResult, got {other:?}"),
    };

    (engine, agent_id, tmp)
}

/// A PTY program that prints nothing of its own and echoes what it is sent:
/// `cat` on Unix; `findstr` on Windows, where the console's line editing
/// echoes typed input (ConPTY has no `cat`).
#[cfg(unix)]
pub(crate) const ECHO_COMMAND: &str = "/bin/cat";
#[cfg(windows)]
pub(crate) const ECHO_COMMAND: &str = "findstr.exe x*";

/// Type `marker` and Enter into an [`ECHO_COMMAND`] session and wait until
/// the session is quiet again, so the caller's next step (an attach replay or
/// a baseline) sees no late output from it as a stray Output frame.
///
/// On a tty the marker shows up twice: the terminal echoes the typed line,
/// then `cat` prints its own copy. `findstr` prints nothing until its input
/// ends, so a ConPTY shows only the console's echo, and conhost then still
/// writes a window title and a cursor show. Each platform's copies are awaited,
/// then a quiet spell covers whatever the terminal draws after them.
pub(crate) async fn wait_for_echo(engine: &Engine, agent_id: &str, marker: &[u8]) {
    const COPIES: usize = if cfg!(windows) { 1 } else { 2 };
    const QUIET: std::time::Duration = std::time::Duration::from_millis(250);
    let mut line = marker.to_vec();
    // The console's line editing ends a line on Enter (`\r`); a tty on `\n`.
    line.push(if cfg!(windows) { b'\r' } else { b'\n' });
    assert!(matches!(
        engine
            .handle_request(Request::Input {
                agent_id: agent_id.into(),
                data: line,
                submit: false,
                cancel_on_disconnect: false,
            })
            .await,
        Response::Ok
    ));
    let (buffer, _pty, _) = engine.get_attach_handles(agent_id).await.unwrap();
    let copies = |data: &[u8]| data.windows(marker.len()).filter(|w| *w == marker).count();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while copies(&buffer.read_from(0).0) < COPIES {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut seen = buffer.read_from(0).0.len();
        let mut quiet_since = tokio::time::Instant::now();
        while quiet_since.elapsed() < QUIET {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let now = buffer.read_from(0).0.len();
            if now != seen {
                seen = now;
                quiet_since = tokio::time::Instant::now();
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        // Whether the line was written, and read.
        #[cfg(windows)]
        eprintln!("written to the console:\n{}", _pty.writes());
        panic!(
            "echo session never echoed its marker {COPIES} time(s) and went quiet: {:?}",
            String::from_utf8_lossy(&buffer.read_from(0).0)
        )
    });
}

/// A Git project whose `claude` is the fake Claude TUI
/// (`tests/fixtures/fake_tui.py`), drawing its input box `ready_delay_ms`
/// after launch. Each agent's submitted prompts are appended, one JSON
/// string per line, to `<perf dir>/<agent id>.submits`; see [`fake_submits`].
#[cfg(unix)]
pub(crate) async fn fake_claude_project(ready_delay_ms: u64) -> (Engine, String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(tmp.path())
        .unwrap()
        .join("project");
    std::fs::create_dir_all(&root).unwrap();
    for args in [
        &["init", "-q"][..],
        &["commit", "-q", "--allow-empty", "-m", "start"],
    ] {
        let status = pu_core::git_env::git()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    let pr = root.to_string_lossy().into_owned();
    let engine = Engine::new();
    engine
        .handle_request(Request::Init {
            project_root: pr.clone(),
        })
        .await;
    let submits = fake_submits_dir(&pr);
    std::fs::create_dir_all(&submits).unwrap();
    let python = which::which("python3").unwrap();
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  claude:\n    name: claude\n    command: {} {} --perf-dir {} --ready-delay-ms {ready_delay_ms}\n    mode: terminal\n",
            python.display(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_tui.py"),
            submits.display(),
        ),
    )
    .unwrap();
    (engine, pr, tmp)
}

#[cfg(unix)]
fn fake_submits_dir(project_root: &str) -> std::path::PathBuf {
    std::path::Path::new(project_root).join(".pu/fake-submits")
}

/// The prompts a [`fake_claude_project`] agent has submitted, in order.
#[cfg(unix)]
pub(crate) fn fake_submits(project_root: &str, agent_id: &str) -> Vec<String> {
    std::fs::read_to_string(fake_submits_dir(project_root).join(format!("{agent_id}.submits")))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// A real mesh for tests that need a peer authorized by the signed policy
/// (MESH-ISSUE.24): this computer creates it (an admin), and each peer joins
/// with its own key and gets the grants named.
pub(crate) struct TestMesh {
    _dir: TempDir,
    pub home: std::path::PathBuf,
    pub(crate) store: pu_core::mesh::store::MeshStore,
    pub me: String,
    /// This computer's machine key, an admin's.
    pub key: std::sync::Arc<TestKey>,
}

/// A machine key held in memory.
pub(crate) type TestKey = pu_core::identity::MemoryKey;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// v0.17's View, as an admin signed it then: `point_guard`, and no
/// machine-stats reads or simulators.
pub(crate) fn v017_view() -> Vec<String> {
    let mut ops: Vec<String> = pu_core::mesh::policy::presets::ops("view")
        .unwrap()
        .into_iter()
        .filter(|op| !op.ends_with("machine_stats") && !op.starts_with("sim"))
        .collect();
    ops.push("point_guard".into());
    ops
}

/// Narrow a new mesh's default (full use between computers) to the reads, for
/// tests of what a grant allows and refuses.
fn restrict_to_reads(store: &pu_core::mesh::store::MeshStore) {
    use pu_core::mesh::policy::{ALL_COMPUTERS, DEFAULT_READS, Grant, Policy};
    store
        .ungrant_exact(&Policy::full_use_between_computers(), unix_now())
        .unwrap()
        .expect("a new mesh grants full use");
    store
        .grant(
            Grant {
                from: ALL_COMPUTERS.into(),
                to: ALL_COMPUTERS.into(),
                ops: DEFAULT_READS.iter().map(|op| op.to_string()).collect(),
                projects: None,
                expires_at: None,
            },
            unix_now(),
        )
        .unwrap();
}

impl TestMesh {
    pub(crate) fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let key = TestKey::generate();
        let store = pu_core::mesh::store::MeshStore::new(&home).with_key(key.clone());
        let (summary, _) = store.create("this", None, unix_now()).unwrap();
        Self {
            _dir: dir,
            home,
            store,
            me: summary.member_id,
            key,
        }
    }

    /// A mesh whose computers start with the reads only.
    pub(crate) fn read_only() -> Self {
        let mesh = Self::new();
        restrict_to_reads(&mesh.store);
        mesh
    }

    /// A computer joined to the mesh as `name`, granted `ops` on this
    /// computer (none: the default reads only).
    pub(crate) fn peer(&self, name: &str, ops: &[&str]) -> crate::principal::Principal {
        self.member(pu_core::mesh::root::MemberKind::Computer, name, ops)
    }

    /// A member of `kind` joined to the mesh as `name`, granted `ops` on
    /// this computer.
    pub(crate) fn member(
        &self,
        kind: pu_core::mesh::root::MemberKind,
        name: &str,
        ops: &[&str],
    ) -> crate::principal::Principal {
        use pu_core::identity::MachineIdentity as _;
        use pu_core::mesh::join::MeshJoinRequest;
        use pu_core::mesh::root::{from_pem, mesh_id_of_root, verify_member};
        let key = TestKey::generate();
        let request = MeshJoinRequest::new(kind, name, key.public_key_spki(), unix_now())
            .unwrap()
            .sign(|bytes| key.sign(bytes))
            .unwrap();
        let (bundle, entry) = self
            .store
            .approve_member(&request, Vec::new(), unix_now())
            .unwrap();
        if !ops.is_empty() {
            self.store
                .grant(
                    pu_core::mesh::policy::Grant {
                        from: entry.id.clone(),
                        to: self.me.clone(),
                        ops: ops.iter().map(|op| op.to_string()).collect(),
                        projects: None,
                        expires_at: None,
                    },
                    unix_now(),
                )
                .unwrap();
        }
        let root = from_pem("CERTIFICATE", &bundle.root_cert_pem).unwrap();
        let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
        let cert =
            verify_member(&root, &cert, &mesh_id_of_root(&root).unwrap(), unix_now()).unwrap();
        crate::principal::Principal::Peer(crate::principal::PeerContext::new(cert))
    }

    /// Grant `peer` `ops` on this computer, limited to `projects`.
    pub(crate) fn grant(
        &self,
        peer: &crate::principal::Principal,
        ops: &[&str],
        projects: Option<Vec<String>>,
    ) {
        let crate::principal::Principal::Peer(peer) = peer else {
            panic!("grants are for peers");
        };
        self.store
            .grant(
                pu_core::mesh::policy::Grant {
                    from: peer.member_id().to_string(),
                    to: self.me.clone(),
                    ops: ops.iter().map(|op| op.to_string()).collect(),
                    projects,
                    expires_at: None,
                },
                unix_now(),
            )
            .unwrap();
    }

    /// The mesh state this daemon authorizes peers against.
    pub(crate) fn install(&self, engine: &Engine) {
        engine.set_machine_identity_for_test(self.key.clone());
        engine.init_mesh(&self.home);
    }
}

/// The agent `id`, which the person starts at `engine`'s computer: it is
/// noted, and nothing runs.
pub(crate) fn begin_agent(engine: &Engine, id: &str) -> crate::principal::Principal {
    let person = crate::principal::Launcher::default();
    engine.note_a_start(id, &person, false).unwrap();
    agent_caller(id, "/nowhere")
}

/// The person at `engine`'s computer confirms `members` there.
pub(crate) async fn confirm(engine: &Engine, members: &[&str]) {
    let members = members.iter().map(|it| (*it).to_owned()).collect();
    let request = pu_core::protocol::Request::MeshConfirm { members };
    let done = engine.handle_request(request).await;
    assert!(
        matches!(done, pu_core::protocol::Response::MeshResult { .. }),
        "{done:?}"
    );
}

/// A computer in a test mesh: its own home, machine key and engine.
pub(crate) struct MeshComputer {
    _dir: TempDir,
    pub home: std::path::PathBuf,
    pub store: pu_core::mesh::store::MeshStore,
    pub engine: std::sync::Arc<Engine>,
    pub member_id: String,
    /// The paper recovery key, on the computer that created the mesh.
    pub paper: Option<String>,
}

impl MeshComputer {
    fn new(
        join: impl FnOnce(&pu_core::mesh::store::MeshStore, &TestKey) -> (String, Option<String>),
    ) -> Self {
        // A short home: its virtual machine sockets (C41) must fit a Unix
        // socket path, which macOS's temporary directory would not.
        #[cfg(unix)]
        let dir = TempDir::new_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let key = TestKey::generate();
        let store = pu_core::mesh::store::MeshStore::new(&home).with_key(key.clone());
        let (member_id, paper) = join(&store, &key);
        let engine = std::sync::Arc::new(Engine::new());
        engine.set_machine_identity_for_test(key.clone());
        engine.init_mesh(&home);
        Self {
            _dir: dir,
            home,
            store,
            engine,
            member_id,
            paper,
        }
    }

    /// A new mesh with this computer as its admin.
    pub(crate) fn create() -> Self {
        Self::new(|store, _| {
            let (summary, paper) = store.create("a", None, unix_now()).unwrap();
            (summary.member_id, Some(paper))
        })
    }

    /// A new mesh whose computers start with the reads only.
    pub(crate) fn create_read_only() -> Self {
        let admin = Self::create();
        restrict_to_reads(&admin.store);
        admin
    }

    /// A phone that this computer lets into the mesh. A computer that joins
    /// after it knows it too.
    #[cfg(unix)]
    pub(crate) fn phone(&self, name: &str) -> crate::principal::Principal {
        use pu_core::identity::MachineIdentity as _;
        use pu_core::mesh::join::MeshJoinRequest;
        use pu_core::mesh::root::{MemberKind, from_pem, mesh_id_of_root, verify_member};
        let (key, now) = (TestKey::generate(), unix_now());
        let request =
            MeshJoinRequest::new(MemberKind::Device, name, key.public_key_spki(), now).unwrap();
        let request = request.sign(|bytes| key.sign(bytes)).unwrap();
        let approved = self.store.approve_member(&request, Vec::new(), now);
        let (bundle, _) = approved.unwrap();
        let root = from_pem("CERTIFICATE", &bundle.root_cert_pem).unwrap();
        let cert = from_pem("CERTIFICATE", &bundle.member_cert_pem).unwrap();
        let cert = verify_member(&root, &cert, &mesh_id_of_root(&root).unwrap(), now).unwrap();
        crate::principal::Principal::Peer(crate::principal::PeerContext::new(cert))
    }

    /// A computer that joins `admin`'s mesh as `name`.
    pub(crate) fn join(admin: &MeshComputer, name: &str) -> Self {
        Self::new(|store, key| {
            use pu_core::identity::MachineIdentity as _;
            use pu_core::mesh::join::MeshJoinRequest;
            use pu_core::mesh::root::MemberKind;
            let request = MeshJoinRequest::new(
                MemberKind::Computer,
                name,
                key.public_key_spki(),
                unix_now(),
            )
            .unwrap()
            .sign(|bytes| key.sign(bytes))
            .unwrap();
            let (bundle, _) = admin
                .store
                .approve_member(&request, Vec::new(), unix_now())
                .unwrap();
            let member_id = store
                .join(&bundle, key.public_key_spki(), None, unix_now())
                .unwrap()
                .member_id;
            (member_id, None)
        })
    }

    /// Apply `admin`'s policy, listing every member that joined since this
    /// one did: a certificate outside the roster gets no session.
    pub(crate) async fn learn(&self, admin: &MeshComputer) {
        let envelope = admin.store.envelope().unwrap().unwrap();
        self.engine.apply_mesh_policy(&envelope).await.unwrap();
    }

    /// Every admin but this computer and `removing`.
    pub(crate) fn other_admins(&self, removing: Option<&str>) -> Vec<String> {
        let mut admins =
            pu_core::mesh::store::MeshAdmin::all(&self.store.policy().unwrap().unwrap());
        admins.retain(|a| a.member_id != self.member_id && Some(a.member_id.as_str()) != removing);
        admins.into_iter().map(|a| a.member_id).collect()
    }

    /// Become a founding admin with `creator`'s recovery key, every other
    /// admin staying one.
    pub(crate) fn recover(&self, creator: &MeshComputer) -> pu_core::mesh::policy::Envelope {
        let with_key = pu_core::mesh::store::WithRecoveryKey {
            paper_key: creator.paper.as_deref().unwrap(),
            keep: &self.other_admins(None),
            drop: &[],
        };
        self.store.recover(&with_key, unix_now()).unwrap()
    }

    /// Sign and apply this admin's next policy as v0.17 did: `edit`'s
    /// change alone, with v0.17's preset grants carried over as they are.
    pub(crate) async fn sign_as_v017(
        &self,
        edit: impl FnOnce(&mut pu_core::mesh::policy::Policy),
    ) -> pu_core::mesh::policy::Envelope {
        let current = self.engine.mesh_policy().unwrap();
        let mut policy = current.next(crate::mesh::unix_now());
        edit(&mut policy);
        let envelope = self.store.sign(&policy).unwrap();
        self.engine.apply_mesh_policy(&envelope).await.unwrap();
        envelope
    }

    /// Revoke `member` as an admin still on v0.17.
    pub(crate) async fn revoke_as_v017(&self, member: &str) {
        self.sign_as_v017(|policy| {
            policy.members.retain(|entry| entry.id != member);
            policy.revoked.push(pu_core::mesh::policy::Revoked {
                id: Some(member.into()),
                cert_serial: None,
                at: policy.issued_at,
                reason: "lost".into(),
                by: None,
                via: None,
                sig: None,
            });
        })
        .await;
    }

    /// Grant `peer` `ops` on this computer, and give `peer` the new policy.
    pub(crate) fn grant(&self, peer: &MeshComputer, ops: &[&str]) {
        let envelope = self
            .store
            .grant(
                pu_core::mesh::policy::Grant {
                    from: peer.member_id.clone(),
                    to: self.member_id.clone(),
                    ops: ops.iter().map(|op| op.to_string()).collect(),
                    projects: None,
                    expires_at: None,
                },
                unix_now(),
            )
            .unwrap();
        peer.store.apply(&envelope).unwrap();
    }
}

/// The agent `id`, as a connection from it would be established.
pub(crate) fn agent_caller(id: &str, project_root: &str) -> crate::principal::Principal {
    crate::principal::Principal::Agent(crate::principal::AgentCaller {
        agent_id: id.into(),
        run_id: format!("r-{id}"),
        project_root: project_root.into(),
        started_by: Vec::new(),
        access: Default::default(),
        call: None,
        by_a_tool: false,
    })
}

/// A peer principal with a certificate that is never checked against a
/// policy: enough where the request is refused before its grants are read
/// (a revoked member, an admin request).
pub(crate) fn unchecked_peer(member_id: &str) -> crate::principal::Principal {
    crate::principal::Principal::Peer(crate::principal::PeerContext {
        cert: pu_core::mesh::root::MemberCert {
            member_id: member_id.into(),
            kind: pu_core::mesh::root::MemberKind::Computer,
            mesh_id: "x-test".into(),
            serial: "00".into(),
            spki: Vec::new(),
            se_spki: None,
            expires_at: i64::MAX,
        },
        project: None,
        session: 0,
        within: Default::default(),
        relay: None,
    })
}

/// An address where connecting is refused for as long as the socket is kept.
/// It has the port without listening. A port that was given back can be
/// somebody else's a moment later.
pub(crate) fn nobody_there() -> (tokio::net::TcpSocket, std::net::SocketAddr) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let address = socket.local_addr().unwrap();
    (socket, address)
}

/// A git daemon stand-in that accepts connections and never answers, so a
/// clone from it waits until it is cancelled.
pub(crate) async fn silent_git_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    (format!("git://127.0.0.1:{port}/repo.git"), handle)
}

/// A terminal in front of an agent's real one that records every write and
/// can hold the `hold_at`-th write until released.
pub(crate) struct Tap {
    pub(crate) inner: crate::pty_manager::Pty,
    pub(crate) writes: std::sync::Mutex<Vec<Vec<u8>>>,
    pub(crate) delay: std::time::Duration,
    pub(crate) hold_at: Option<usize>,
    pub(crate) reached: std::sync::Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    pub(crate) release: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl Tap {
    pub(crate) fn new(inner: crate::pty_manager::Pty) -> Self {
        Self {
            inner,
            writes: Default::default(),
            delay: std::time::Duration::ZERO,
            hold_at: None,
            reached: Default::default(),
            release: Default::default(),
        }
    }

    /// Everything written through it so far, in order.
    pub(crate) fn typed(&self) -> Vec<u8> {
        self.writes.lock().unwrap().concat()
    }

    fn before_write(&self, data: &[u8]) {
        let index = {
            let mut writes = self.writes.lock().unwrap();
            writes.push(data.to_vec());
            writes.len()
        };
        if Some(index) == self.hold_at {
            if let Some(reached) = self.reached.lock().unwrap().take() {
                let _ = reached.send(());
            }
            if let Some(release) = self.release.lock().unwrap().take() {
                let _ = release.recv();
            }
        }
        std::thread::sleep(self.delay);
    }
}

impl crate::pty_manager::PtyHandle for Tap {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        self.before_write(data);
        self.inner.write(data)
    }
    fn write_fenced(
        &self,
        data: &[u8],
        fence: &crate::pty_manager::ChunkFence,
    ) -> std::io::Result<()> {
        self.before_write(data);
        self.inner.write_fenced(data, fence)
    }
    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        self.inner.fence(run_id, control_epoch)
    }
    fn barrier(&self) -> bool {
        self.inner.barrier()
    }
    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        self.inner.resize(cols, rows)
    }
    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        self.inner.reader()
    }
    fn pid(&self) -> u32 {
        self.inner.pid()
    }
}

/// Make `link` a link to the folder `target`: a junction on Windows, which
/// needs no privilege.
pub(crate) fn link_folder(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap()
            .status
            .success()
    );
}

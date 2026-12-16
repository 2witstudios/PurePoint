use pu_core::canon::CanonicalPath;
use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use crate::engine::Engine;

/// Puts this test process's worktree homes in [`worktrees_root`], out of the
/// user's `~/.pu/worktrees`. `Engine::new` calls it; a test that works out a
/// worktree path without an engine calls it first.
pub(crate) fn isolate_worktrees() {
    pu_core::worktree_layout::use_worktrees_root_for_tests(worktrees_root());
}

/// Where in-process tests put every project's worktree home, instead of
/// `~/.pu/worktrees`: one folder per test process in the system temp dir.
pub(crate) fn worktrees_root() -> std::path::PathBuf {
    static ROOT: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("pu-test-worktrees-")
            .tempdir()
            .unwrap()
    })
    .path()
    .to_path_buf()
    .canonical()
    .unwrap()
}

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
            no_trigger: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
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
    let buffer = engine.get_attach_handles(agent_id).await.unwrap().0;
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
    store: pu_core::mesh::store::MeshStore,
    pub me: String,
}

fn test_key() -> (ring::signature::EcdsaKeyPair, Vec<u8>) {
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let spki = pu_core::identity::p256_spki(pair.public_key().as_ref()).unwrap();
    (pair, spki)
}

/// A machine key held in memory: the file backend's algorithm without the
/// file.
#[derive(Debug)]
pub(crate) struct TestKey {
    pair: ring::signature::EcdsaKeyPair,
    spki: Vec<u8>,
}

impl TestKey {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        let (pair, spki) = test_key();
        std::sync::Arc::new(Self { pair, spki })
    }
}

impl pu_core::identity::MachineIdentity for TestKey {
    fn backend(&self) -> pu_core::identity::Backend {
        pu_core::identity::Backend::File
    }

    fn public_key_spki(&self) -> &[u8] {
        &self.spki
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, pu_core::identity::IdentityError> {
        self.pair
            .sign(&ring::rand::SystemRandom::new(), message)
            .map(|signature| signature.as_ref().to_vec())
            .map_err(|_| pu_core::identity::IdentityError::Key("could not sign".into()))
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl TestMesh {
    pub(crate) fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let store = pu_core::mesh::store::MeshStore::new(&home);
        let (_, spki) = test_key();
        let (summary, _) = store.create(&spki, "this", None, unix_now()).unwrap();
        Self {
            _dir: dir,
            home,
            store,
            me: summary.member_id,
        }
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
        use pu_core::mesh::join::MeshJoinRequest;
        use pu_core::mesh::root::{from_pem, mesh_id_of_root, verify_member};
        let (pair, spki) = test_key();
        let request = MeshJoinRequest::new(kind, name, &spki, unix_now())
            .unwrap()
            .sign(|bytes| {
                pair.sign(&ring::rand::SystemRandom::new(), bytes)
                    .map(|s| s.as_ref().to_vec())
                    .map_err(|_| "sign")
            })
            .unwrap();
        let (bundle, entry) = self.store.sign_join(&request, unix_now()).unwrap();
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
        engine.init_mesh(&self.home);
    }
}

/// A computer in a test mesh: its own home, machine key and engine.
pub(crate) struct MeshComputer {
    _dir: TempDir,
    pub home: std::path::PathBuf,
    pub store: pu_core::mesh::store::MeshStore,
    pub engine: std::sync::Arc<Engine>,
    pub member_id: String,
}

impl MeshComputer {
    fn new(join: impl FnOnce(&pu_core::mesh::store::MeshStore, &TestKey) -> String) -> Self {
        // A short home: its virtual machine sockets (C41) must fit a Unix
        // socket path, which macOS's temporary directory would not.
        #[cfg(unix)]
        let dir = TempDir::new_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let store = pu_core::mesh::store::MeshStore::new(&home);
        let key = TestKey::new();
        let member_id = join(&store, &key);
        let engine = std::sync::Arc::new(Engine::new());
        engine.set_machine_identity_for_test(key.clone());
        engine.init_mesh(&home);
        Self {
            _dir: dir,
            home,
            store,
            engine,
            member_id,
        }
    }

    /// A new mesh with this computer as its admin.
    pub(crate) fn create() -> Self {
        Self::new(|store, key| {
            use pu_core::identity::MachineIdentity as _;
            store
                .create(key.public_key_spki(), "a", None, unix_now())
                .unwrap()
                .0
                .member_id
        })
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
            let (bundle, _) = admin.store.sign_join(&request, unix_now()).unwrap();
            store
                .join(&bundle, key.public_key_spki(), unix_now())
                .unwrap()
                .member_id
        })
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
    })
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

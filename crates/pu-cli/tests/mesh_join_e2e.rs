//! A machine joins a mesh with a code (V8), over real `pu-engine` daemons on
//! loopback and driven by the real `pu` CLI, as a person does it.
//!
//! - H is the hub and an admin. A, not an admin, makes the code with its
//!   listener off (`PU_MESH_LISTEN=off`), so the hub is the only way to it.
//! - The daemons are the `pu-engine` binary beside `pu` (see
//!   `mesh_p3_e2e.rs`).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pu_core::mesh::join_code::JoinCode;
use pu_engine::test_isolation;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, BufReader};

#[path = "../../pu-engine/tests/support/mesh_join.rs"]
mod mesh_join;

use mesh_join::{ask, ask_until, code, join};

struct Daemon {
    name: String,
    home: PathBuf,
    socket: PathBuf,
    listens: bool,
    child: Option<tokio::process::Child>,
    _dir: TempDir,
}

impl Daemon {
    /// `port` 0 lets the daemon choose its own, as a [`free_port`] can be
    /// taken before the daemon binds it: name one only to keep it over a
    /// restart.
    async fn start(name: &str, port: u16, listens: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::write(
            home.join(".pu/agent-settings.yaml"),
            format!("meshPort: {port}\n"),
        )
        .unwrap();
        let mut daemon = Self {
            name: name.into(),
            socket: home.join(".pu/daemon.sock"),
            home,
            listens,
            child: None,
            _dir: dir,
        };
        daemon.launch().await;
        daemon
    }

    /// Start (or start again) this machine's daemon in its home.
    async fn launch(&mut self) {
        let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
        assert!(
            engine.exists(),
            "{} is missing: run `cargo build -p pu-engine`",
            engine.display()
        );
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("daemon.log"))
            .unwrap();
        let mut command =
            tokio::process::Command::from(test_isolation::program(engine, &self.home));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&self.socket)
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_HOSTS", "127.0.0.1")
            .env("PU_MESH_DISCOVERY", "off")
            .env("PU_COMPUTER_NAME", &self.name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true);
        if !self.listens {
            command.env("PU_MESH_LISTEN", "off");
        }
        self.child = Some(command.spawn().unwrap());
        let endpoint = pu_transport::Endpoint::for_socket(&self.socket).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while pu_transport::connect(&endpoint).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon never answered");
    }

    /// Kill the daemon outright. Its socket goes too: a program it was just
    /// starting still holds the listener, so a connection would go through
    /// and end without an answer, and `launch` would take that for the new
    /// daemon (MESH-ISSUE.98).
    async fn kill(&mut self) {
        let mut child = self.child.take().unwrap();
        child.start_kill().unwrap();
        child.wait().await.unwrap();
        std::fs::remove_file(&self.socket).unwrap();
    }

    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::from(test_isolation::program(
            env!("CARGO_BIN_EXE_pu"),
            &self.home,
        ));
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .arg("--socket")
            .arg(&self.socket)
            .args(args)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// `pu <args>` on this machine: its output when it succeeds.
    async fn pu(&self, args: &[&str]) -> Result<String, String> {
        let output = self.command(args).output().await.unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        if output.status.success() {
            Ok(text(&output.stdout))
        } else {
            Err(text(&output.stderr))
        }
    }

    /// Where it listens, once it does: after it made a code or let one in.
    async fn address(&self) -> String {
        let status = self.status().await;
        let address = status["listening"][0].as_str();
        address.unwrap_or_else(|| panic!("{status}")).to_string()
    }

    async fn status(&self) -> Value {
        ask(&self.socket, json!({"type": "mesh_status"})).await
    }

    /// Try `code` here: the error code it is refused with, and the words.
    async fn refusal(&self, code: &str) -> (String, String) {
        let reply = ask(&self.socket, json!({"type": "mesh_join", "code": code})).await;
        assert_eq!(reply["type"], "error", "{reply}");
        let text = |field: &str| reply[field].as_str().unwrap().to_string();
        (text("code"), text("message"))
    }

    /// Tell this machine where to dial `other`, as discovery would, once it
    /// has heard of it.
    async fn can_dial(&self, other: &Daemon) {
        let there = ask_until(&other.socket, json!({"type": "mesh_status"}), |status| {
            status["listening"][0].is_string()
        })
        .await;
        let id = there["mesh"]["member_id"].as_str().unwrap();
        ask_until(&self.socket, json!({"type": "mesh_status"}), |status| {
            lists(status, id)
        })
        .await;
        let added = ask(
            &self.socket,
            json!({"type": "mesh_peer_add", "member": there["mesh"]["member_id"],
                   "address": there["listening"][0]}),
        )
        .await;
        assert_ne!(added["type"], "error", "{added}");
    }

    /// The addresses this machine keeps for others, as its store has them.
    fn peers(&self) -> Value {
        std::fs::read(self.home.join(".pu/mesh/peers.json"))
            .map_or(Value::Null, |bytes| serde_json::from_slice(&bytes).unwrap())
    }

    /// Lose the address of `member`, and any session with it.
    async fn forget(&mut self, member: &str) {
        let removed = ask(
            &self.socket,
            json!({"type": "mesh_peer_remove", "member": member}),
        )
        .await;
        assert_ne!(removed["type"], "error", "{removed}");
        self.kill().await;
        self.launch().await;
    }

    fn audit(&self) -> String {
        std::fs::read_to_string(self.home.join(".pu/mesh/audit.log")).unwrap_or_default()
    }
}

/// A failed test shows what each daemon logged: its home goes with it.
impl Drop for Daemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read_to_string(self.home.join("daemon.log")).unwrap_or_default();
            eprintln!(
                "--- {} ({})\n{log}\n{}",
                self.name,
                self.socket.display(),
                self.audit()
            );
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The code in what `pu mesh invite` prints.
fn printed_code(output: &str) -> String {
    output
        .lines()
        .find_map(|line| line.strip_prefix("pu mesh join "))
        .unwrap_or_else(|| panic!("no code: {output}"))
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_code_from_behind_the_hub_should_join_once_an_admin_approves() {
    let h = Daemon::start("hotel", 0, true).await;
    let a = Daemon::start("alpha", 0, false).await;
    ask(&h.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let a_id = join(&h.socket, &a.socket).await;
    let hub = h.address().await;
    h.pu(&["mesh", "hub", "on", "--address", &hub])
        .await
        .unwrap();
    // A hears of the hub from H itself (V9), then links to it.
    a.can_dial(&h).await;
    ask_until(&a.socket, json!({"type": "mesh_status"}), |status| {
        status["hub"]["linked"] == true
    })
    .await;

    // A makes the code; it names the hub, A having no address of its own.
    let code = printed_code(&a.pu(&["mesh", "invite"]).await.unwrap());
    let parsed = JoinCode::parse(&code, now()).unwrap();
    assert_eq!(parsed.computer, a_id);
    assert!(parsed.endpoints.is_empty(), "{parsed:?}");
    assert_eq!(parsed.hub, vec![hub]);

    // B pastes it, and waits.
    let mut b = Daemon::start("bravo", 0, true).await;
    let mut joining = b
        .command(&["mesh", "join", &code])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(joining.stdout.take().unwrap()).lines();
    let first = said.next_line().await.unwrap().unwrap();
    let shown = first
        .strip_prefix("Waiting for an admin to approve ")
        .unwrap_or_else(|| panic!("{first}"))
        .to_string();
    assert!(b.pu(&["mesh", "status"]).await.unwrap().contains(&shown));
    assert!(b.status().await["mesh"].is_null(), "not a member yet");

    // B's daemon dies and comes back: the join still waits, and so does the
    // command.
    b.kill().await;
    b.launch().await;
    assert_eq!(b.status().await["joining"]["state"], "waiting");

    // Only an admin decides. H hears of it from A, and names it by what B
    // shows.
    let refused = a.pu(&["mesh", "approve", &shown]).await.unwrap_err();
    assert!(refused.contains("admin"), "{refused}");
    ask_until(&h.socket, json!({"type": "mesh_pending"}), |reply| {
        reply["pending"][0]["fingerprint"] == shown.as_str()
    })
    .await;
    let listed = h.pu(&["mesh", "pending"]).await.unwrap();
    assert!(
        listed.contains("bravo  machine") && listed.contains(&a_id),
        "{listed}"
    );
    h.pu(&["mesh", "approve", &shown]).await.unwrap();

    // B is in, by its own certificate, and says so.
    let ended = tokio::time::timeout(Duration::from_secs(60), joining.wait())
        .await
        .expect("the command never ended")
        .unwrap();
    assert!(ended.success());
    let mut rest = Vec::new();
    while let Some(line) = said.next_line().await.unwrap() {
        rest.push(line);
    }
    assert!(rest.iter().any(|line| line == "Joined"), "{rest:?}");
    let status = b.status().await;
    let b_id = status["mesh"]["member_id"].as_str().unwrap().to_string();
    assert_eq!(b_id[..8], shown);
    assert!(status.get("joining").is_none_or(Value::is_null));
    ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        status["hub"]["linked"] == true
    })
    .await;
    // The mesh's machines may use it: A sees it through the hub.
    ask_until(
        &a.socket,
        json!({"type": "mesh_peer_call", "member": b_id, "request": {"type": "health"}}),
        |reply| reply["type"] == "health_report",
    )
    .await;
    // Nothing stays pending, and the code is spent.
    ask_until(&h.socket, json!({"type": "mesh_pending"}), |reply| {
        reply["pending"] == json!([])
    })
    .await;
    let audit = a.audit();
    assert!(audit.contains("event=enrol") && !audit.contains(&parsed.token));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_code_that_does_not_work_should_say_why() {
    let a = Daemon::start("alpha", 0, true).await;
    let b = Daemon::start("bravo", 0, true).await;
    ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let first = code(&a.socket).await;
    let parsed = JoinCode::parse(&first, now()).unwrap();

    // Read here, before anything is dialled.
    assert_eq!(b.refusal("hello").await.0, "JOIN_NOT_A_CODE");
    assert_eq!(
        b.refusal(&first[..first.len() - 9]).await.0,
        "JOIN_INCOMPLETE"
    );
    let old = JoinCode {
        expires_at: now() - 60,
        ..parsed.clone()
    };
    assert_eq!(b.refusal(&old.encode().unwrap()).await.0, "JOIN_EXPIRED");
    // A closed port: each address, and what to do.
    let port = free_port();
    let gone = JoinCode {
        endpoints: vec![format!("127.0.0.1:{port}")],
        hub: Vec::new(),
        ..parsed.clone()
    };
    let (refused, message) = b.refusal(&gone.encode().unwrap()).await;
    assert_eq!(refused, "JOIN_UNREACHABLE");
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    // Another mesh's root: never told the token.
    let other = JoinCode {
        root_sha256: [7; 32],
        ..parsed.clone()
    };
    let (refused, message) = b.refusal(&other.encode().unwrap()).await;
    assert_eq!(refused, "JOIN_UNREACHABLE");
    assert!(message.contains("another mesh"), "{message}");

    // Answered by A: replaced, never made there, used. A takes five a
    // minute from one source (C48), the other mesh's among them.
    let second = code(&a.socket).await;
    assert_eq!(b.refusal(&first).await.0, "JOIN_REPLACED");
    let forged = JoinCode {
        token: pu_core::mesh::invite::new_token(),
        ..parsed
    };
    let forged = forged.encode().unwrap();
    assert_eq!(b.refusal(&forged).await.0, "JOIN_UNKNOWN_CODE");
    let held = ask(&b.socket, json!({"type": "mesh_join", "code": second})).await;
    assert_eq!(held["joining"]["state"], "waiting", "{held}");
    let mut again = ask(&b.socket, json!({"type": "mesh_join", "code": second})).await;
    // Asking again renews how long it waits.
    let expires = |reply: &Value| reply["joining"]["expires_at"].as_i64().unwrap();
    assert!(expires(&again) >= expires(&held), "{again} after {held}");
    again["joining"]["expires_at"] = held["joining"]["expires_at"].clone();
    assert_eq!(again["joining"], held["joining"], "the same join");
    let c = Daemon::start("charlie", 0, true).await;
    assert_eq!(c.refusal(&second).await.0, "JOIN_USED");
    let third = code(&a.socket).await;
    // A wrong code is turned away before it counts, so one more is the
    // fifth, and the next is refused before TLS with nothing spent.
    assert_eq!(c.refusal(&second).await.0, "JOIN_USED");
    assert_eq!(c.refusal(&third).await.0, "JOIN_BUSY");

    // An admin's no, in words, on the machine that asked.
    let member = held["joining"]["member_id"].as_str().unwrap();
    a.pu(&["mesh", "refuse", member]).await.unwrap();
    let ended = ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        status["joining"]["state"] != "waiting"
    })
    .await;
    assert_eq!(ended["joining"]["reason"], "JOIN_REFUSED", "{ended}");
    assert!(ended["mesh"].is_null());
    assert_eq!(b.peers(), Value::Null, "a refused join keeps no address");
    assert!(
        b.pu(&["mesh", "status"])
            .await
            .unwrap()
            .contains("an admin refused this machine")
    );

    // A machine in a mesh leaves it first.
    let (refused, message) = a.refusal(&third).await;
    assert_eq!(refused, "ALREADY_IN_MESH");
    assert!(message.contains("pu mesh leave"), "{message}");
}

/// Remove, then add again: the removed machine's key is barred for good, so
/// it gets a new one. Whether it knew it was removed or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_removed_machine_should_join_again_with_a_new_key() {
    let a = Daemon::start("alpha", 0, true).await;
    let mut b = Daemon::start("bravo", 0, true).await;
    ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let first = join(&a.socket, &b.socket).await;

    // B holds the policy that removed it: `pu mesh join` leaves the old
    // membership itself. Stored while B is stopped, since the others refuse
    // a machine they removed and don't hand it the policy.
    let revoked = ask(&a.socket, json!({"type": "mesh_revoke", "member": first})).await;
    b.kill().await;
    pu_core::mesh::store::MeshStore::new(&b.home.join(".pu"))
        .apply(&serde_json::from_value(revoked["envelope"].clone()).unwrap())
        .unwrap();
    b.launch().await;
    let second = join(&a.socket, &b.socket).await;
    assert_ne!(second, first, "a new key");

    // B left before it was removed, so it only hears of it from A.
    b.pu(&["mesh", "leave"]).await.unwrap();
    ask(&a.socket, json!({"type": "mesh_revoke", "member": second})).await;
    let third = join(&a.socket, &b.socket).await;
    assert!(third != second && third != first, "a new key");

    // A machine that only left keeps its key, and its place.
    b.pu(&["mesh", "leave"]).await.unwrap();
    assert_eq!(join(&a.socket, &b.socket).await, third);
    let policy = ask(&a.socket, json!({"type": "mesh_policy_get"})).await;
    let members: Vec<&Value> = policy["envelope"]["policy"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|member| member["name"] == "bravo")
        .collect();
    assert_eq!(members.len(), 1, "{policy}");
    assert_eq!(members[0]["id"], third.as_str());
}

/// V9: a machine that has not heard of a new one yet says so, as a state of
/// its own, until the policy that added the new one reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_that_has_not_heard_of_the_new_one_should_say_so_until_it_has() {
    let a = Daemon::start("alpha", 0, true).await;
    let mut b = Daemon::start("bravo", 0, true).await;
    let c = Daemon::start("charlie", 0, true).await;
    let created = ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    assert_ne!(created["type"], "error", "{created}");
    let b_id = join(&a.socket, &b.socket).await;
    let a_id = a.status().await["mesh"]["member_id"].clone();
    b.forget(a_id.as_str().unwrap()).await;
    join(&a.socket, &c.socket).await;
    // C reaches B, but nothing has told B of C.
    c.can_dial(&b).await;
    let row = async || {
        let shown = c.pu(&["status", "--timeout", "5", "--json"]).await.unwrap();
        let shown: Value = serde_json::from_str(&shown).unwrap();
        shown["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["machine"]["name"] == "bravo")
            .cloned()
            .unwrap_or_else(|| panic!("no bravo ({b_id}): {shown}"))
    };
    let before = row().await;
    assert_eq!(before["state"], "not_listed", "{before}");

    // However often it is asked, it is never "unreachable" meanwhile.
    b.can_dial(&a).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let after = row().await;
        if after["state"] == "ok" {
            break;
        }
        assert_eq!(after["state"], "not_listed", "{after}");
        assert!(std::time::Instant::now() < deadline, "still {after}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Whether the TLS records in `sent` have reached an encrypted one (type 23,
/// `application_data`). Counting reads instead would mistake the client's
/// `change_cipher_spec`, which it may send on its own mid-handshake.
fn sends_encrypted(sent: &[u8]) -> bool {
    let mut rest = sent;
    while let [kind, _, _, high, low, after @ ..] = rest {
        if *kind == 23 {
            return true;
        }
        let length = usize::from(u16::from_be_bytes([*high, *low]));
        rest = after.get(length..).unwrap_or_default();
    }
    false
}

/// A relay to `to` that cuts its first connection as the new machine's code
/// arrives there: what the client sends goes through, and the answer to it
/// doesn't. Every later connection is left alone. The port it listens on.
async fn losing_the_first_answer(to: String, held: std::sync::Arc<tokio::sync::Notify>) -> u16 {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut first = true;
        while let Ok((client, _)) = listener.accept().await {
            let mut client = client;
            let mut server = tokio::net::TcpStream::connect(&to).await.unwrap();
            if !std::mem::take(&mut first) {
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                });
                continue;
            }
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_server, mut to_server) = server.into_split();
            // The client's first encrypted record ends the handshake, and its
            // request follows: from there on, nothing the server says gets
            // back.
            let deaf = Arc::new(AtomicBool::new(false));
            let hears = deaf.clone();
            let up = tokio::spawn(async move {
                let mut buffer = [0u8; 16 * 1024];
                let mut sent = Vec::new();
                while let Ok(n @ 1..) = from_client.read(&mut buffer).await {
                    sent.extend_from_slice(&buffer[..n]);
                    hears.store(sends_encrypted(&sent), Ordering::SeqCst);
                    if to_server.write_all(&buffer[..n]).await.is_err() {
                        break;
                    }
                }
            });
            let down = tokio::spawn(async move {
                let mut buffer = [0u8; 16 * 1024];
                while let Ok(n @ 1..) = from_server.read(&mut buffer).await {
                    if !deaf.load(Ordering::SeqCst)
                        && to_client.write_all(&buffer[..n]).await.is_err()
                    {
                        break;
                    }
                }
            });
            held.notified().await;
            up.abort();
            down.abort();
        }
    });
    port
}

/// V8: the code is used and the join held, but the answer is lost. The new
/// machine asks again rather than giving up, so the approval still reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_lost_first_answer_should_still_join() {
    use std::os::unix::fs::PermissionsExt as _;
    let a = Daemon::start("alpha", 0, true).await;
    let b = Daemon::start("bravo", 0, true).await;
    ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let made = JoinCode::parse(&code(&a.socket).await, now()).unwrap();
    let held = std::sync::Arc::new(tokio::sync::Notify::new());
    let relay = losing_the_first_answer(a.address().await, held.clone()).await;
    let through_relay = JoinCode {
        endpoints: vec![format!("127.0.0.1:{relay}")],
        hub: Vec::new(),
        ..made
    };
    let asking = {
        let (socket, code) = (b.socket.clone(), through_relay.encode().unwrap());
        tokio::spawn(async move { ask(&socket, json!({"type": "mesh_join", "code": code})).await })
    };
    let waiting = ask_until(&a.socket, json!({"type": "mesh_pending"}), |reply| {
        assert!(!asking.is_finished(), "the join ended early: {}", a.audit());
        reply["pending"][0]["name"] == "bravo"
    })
    .await;
    held.notify_one();
    let answer = asking.await.unwrap();
    assert_eq!(answer["type"], "mesh_join_result", "{answer}");
    assert_eq!(answer["joining"]["state"], "waiting", "{answer}");

    // It asks again, hears that the join is held, and drops the token. The
    // record is this user's alone.
    let record = b.home.join(".pu/mesh/joining.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::fs::read_to_string(&record)
        .unwrap()
        .contains("\"token\"")
    {
        assert!(std::time::Instant::now() < deadline, "never heard");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mode = std::fs::metadata(&record).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let member = waiting["pending"][0]["member_id"].as_str().unwrap();
    a.pu(&["mesh", "approve", member]).await.unwrap();
    let joined = ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        !status["mesh"].is_null()
    })
    .await;
    assert_eq!(joined["mesh"]["member_id"], member, "{joined}");
    // The record goes just after the membership is stored.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while record.exists() {
        assert!(std::time::Instant::now() < deadline, "the record stays");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Leaving cancels a join that waits.
    let c = Daemon::start("charlie", 0, true).await;
    let third = code(&a.socket).await;
    let held = ask(&c.socket, json!({"type": "mesh_join", "code": third})).await;
    assert_eq!(held["joining"]["state"], "waiting", "{held}");
    c.pu(&["mesh", "leave"]).await.unwrap();
    assert!(c.status().await["joining"].is_null());
    assert!(!c.home.join(".pu/mesh/joining.json").exists());
    assert_eq!(c.peers(), Value::Null, "a cancelled join keeps no address");
}

/// No hub, no discovery and nobody typing an address: the code's own is
/// kept, so the new machine still finds the one that invited it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_no_hub_or_discovery_should_reach_the_inviter_and_hear_of_later_changes() {
    let a = Daemon::start("alpha", 0, true).await;
    let mut b = Daemon::start("bravo", 0, true).await;
    ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let made = code(&a.socket).await;
    let parsed = JoinCode::parse(&made, now()).unwrap();
    let held = ask(&b.socket, json!({"type": "mesh_join", "code": made})).await;
    assert_eq!(held["joining"]["state"], "waiting", "{held}");
    assert_eq!(b.peers(), Value::Null, "nothing kept before the approval");
    let b_id = held["joining"]["member_id"].as_str().unwrap();
    a.pu(&["mesh", "approve", b_id]).await.unwrap();
    ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        !status["mesh"].is_null()
    })
    .await;

    // The machine the code pinned, at the code's addresses, and no other.
    let kept = ask(&b.socket, json!({"type": "mesh_peers"})).await;
    assert_eq!(
        kept["peers"],
        json!([{"member_id": parsed.computer, "addresses": parsed.endpoints}]),
        "{kept}"
    );
    let reached = ask(
        &b.socket,
        json!({"type": "mesh_peer_call", "member": parsed.computer,
               "request": {"type": "health"}}),
    )
    .await;
    assert_eq!(reached["type"], "health_report", "{reached}");

    // A change made while B is off: only B can dial, so B gets it itself.
    b.kill().await;
    a.pu(&["mesh", "rename", b_id, "attic"]).await.unwrap();
    let latest = a.status().await["mesh"]["policy_version"].clone();
    b.launch().await;
    ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        status["mesh"]["policy_version"] == latest
    })
    .await;
}

/// What `to` answers `from`: "ok", or the error's code.
async fn reaches(from: &Daemon, to: &str) -> String {
    let reply = ask(
        &from.socket,
        json!({"type": "mesh_peer_call", "member": to, "request": {"type": "health"}}),
    )
    .await;
    reply["code"].as_str().unwrap_or("ok").to_string()
}

fn lists(status: &Value, member: &str) -> bool {
    let members = status["policy"]["members"].as_array();
    members.is_some_and(|members| members.iter().any(|m| m["id"] == member))
}

/// MESH-ISSUE.23: a machine let in as an admin runs the mesh while the one
/// that made it is off, and is removed again without the recovery key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_machine_let_in_as_an_admin_should_run_the_mesh_until_it_is_removed() {
    let (mut a, b, c, d) = tokio::join!(
        // It restarts, and B must still be refused at the address it knows.
        Daemon::start("alpha", free_port(), true),
        Daemon::start("bravo", 0, true),
        Daemon::start("charlie", 0, true),
        Daemon::start("delta", 0, true),
    );
    ask(&a.socket, json!({"type": "mesh_create", "name": "home"})).await;
    let made = code(&a.socket).await;
    let held = ask(&b.socket, json!({"type": "mesh_join", "code": made})).await;
    let b_id = held["joining"]["member_id"].as_str().unwrap().to_string();
    a.pu(&["mesh", "approve", &b_id, "--admin"]).await.unwrap();
    // It gets the key that signs machines in from A by itself.
    let status = ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        status["mesh"]["root_key"] == true
    })
    .await;
    assert_eq!(status["mesh"]["admin"], true, "{status}");
    assert_eq!(status["mesh"]["founding"], false, "{status}");
    let c_id = join(&a.socket, &c.socket).await;
    b.can_dial(&c).await;
    c.can_dial(&b).await;
    ask_until(&b.socket, json!({"type": "mesh_status"}), |status| {
        lists(status, &c_id)
    })
    .await;
    // An admin that another one made adds none.
    let refused = b
        .pu(&["mesh", "admin", "add", "charlie"])
        .await
        .unwrap_err();
    assert!(refused.contains("recovery key"), "{refused}");

    // A is off, and B lets D in.
    a.kill().await;
    let d_id = join(&b.socket, &d.socket).await;
    d.can_dial(&c).await;
    c.can_dial(&d).await;
    a.launch().await;
    for other in [&b, &c, &d] {
        a.can_dial(other).await;
    }
    for machine in [&a, &c] {
        ask_until(&machine.socket, json!({"type": "mesh_status"}), |status| {
            lists(status, &d_id)
        })
        .await;
    }
    assert_eq!(reaches(&b, &c_id).await, "ok");

    // A takes B out without the recovery key: nobody lets it in any more.
    let a_id = a.status().await["mesh"]["member_id"]
        .as_str()
        .unwrap()
        .to_string();
    a.pu(&["mesh", "revoke", "bravo", "--reason", "sold"])
        .await
        .unwrap();
    for machine in [&c, &d] {
        ask_until(&machine.socket, json!({"type": "mesh_status"}), |status| {
            !lists(status, &b_id)
        })
        .await;
    }
    for machine in [&a_id, &c_id, &d_id] {
        assert_ne!(reaches(&b, machine).await, "ok", "{machine}");
    }
    // D may have called C before C learned of D. It then repeats C's "not
    // listed" for 5 s without asking again (`UNLISTED_HOLD`), so allow a
    // little longer than that.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let answer = reaches(&d, &c_id).await;
        if answer == "ok" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{answer}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

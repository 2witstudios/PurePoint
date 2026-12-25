//! C24: peer framing over one session, between two engines on loopback.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::edge::{Limits, ListenConfig, Listener};
use super::peer::Outbound;
use super::route::{DialLimits, dial};
use crate::test_helpers::MeshComputer;

/// A terminal command that writes output as fast as it can.
#[cfg(unix)]
fn flood_command() -> String {
    "/usr/bin/yes".into()
}

/// As `conpty_tests` does: the script goes encoded, so no quoting reaches
/// the command line.
#[cfg(windows)]
fn flood_command() -> String {
    use base64::Engine as _;
    let script = "while ($true) { 'y' * 200 }";
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "pwsh -NoProfile -NoLogo -EncodedCommand {}",
        base64::engine::general_purpose::STANDARD.encode(utf16)
    )
}

async fn listen(computer: &MeshComputer) -> (Listener, SocketAddr) {
    let listener = Listener::start(
        computer.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    (listener, address)
}

fn line(request: &Request) -> Vec<u8> {
    let mut line = serde_json::to_vec(request).unwrap();
    line.push(b'\n');
    line
}

async fn call(session: &Outbound, request: &Request) -> Response {
    let (read, mut write) = session.open().await.unwrap();
    write.write_all(&line(request)).await.unwrap();
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    serde_json::from_str(&reply).unwrap()
}

async fn spawn_terminal(computer: &MeshComputer, root: &str, command: &str) -> String {
    computer
        .engine
        .handle_request(Request::Init {
            project_root: root.into(),
        })
        .await;
    let spawned = computer
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": command,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    agent_id
}

/// How many `status` calls a p99 is taken over. C15's budget is a p99,
/// so one call in a hundred may be slow; with fewer than a hundred samples
/// the "p99" is the slowest call, and one scheduler stall on a shared CI
/// runner fails it.
const STATUS_SAMPLES: usize = 200;

/// How long one `status` call on `session` takes.
async fn timed_status(session: &Outbound, root: &str) -> Duration {
    let status = Request::Status {
        project_root: root.into(),
        agent_id: None,
    };
    let started = Instant::now();
    let response = call(session, &status).await;
    let took = started.elapsed();
    assert!(
        matches!(response, Response::StatusReport { .. }),
        "{response:?}"
    );
    took
}

/// `STATUS_SAMPLES` `status` calls on each of `shared` and `control`,
/// alternating, 10 ms apart: both see the same load at the same moments.
/// Each list sorted.
async fn paired_status_samples(
    shared: &Outbound,
    control: &Outbound,
    root: &str,
) -> (Vec<Duration>, Vec<Duration>) {
    let (mut on_shared, mut on_control) = (Vec::new(), Vec::new());
    for _ in 0..STATUS_SAMPLES {
        on_shared.push(timed_status(shared, root).await);
        tokio::time::sleep(Duration::from_millis(5)).await;
        on_control.push(timed_status(control, root).await);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    on_shared.sort();
    on_control.sort();
    (on_shared, on_control)
}

fn p99(sorted: &[Duration]) -> Duration {
    sorted[(sorted.len() * 99).div_ceil(100) - 1]
}

/// C15's limit on what an attach may add to a `status`'s p99.
const ATTACH_DELAY: Duration = Duration::from_millis(50);

/// Whether `shared` is slower than `control` by more than C15 allows.
fn delayed(shared: &[Duration], control: &[Duration]) -> bool {
    p99(shared) > p99(control) + ATTACH_DELAY
}

/// One side's samples, for a failure message.
fn describe(sorted: &[Duration]) -> String {
    let slow = sorted.iter().filter(|took| **took > ATTACH_DELAY).count();
    format!(
        "p99 {:?}, {slow} of {} over {ATTACH_DELAY:?}, slowest {:?}",
        p99(sorted),
        sorted.len(),
        &sorted[sorted.len().saturating_sub(5)..]
    )
}

/// Two requests at once on one session, one an attach to an agent writing
/// as fast as it can: the attach delays a `status` on the other by no more
/// than C15's 50 ms. The delay is measured against a `status` on a second
/// session to the same computer, taken in turn with the first while the
/// attach streams, so the machine's load (other tests, and the stream's own
/// work: the agent's output, TLS, the mux) is counted on both sides and
/// only sharing the session with the attach is counted as the attach's.
/// A baseline taken before the attach missed the stream's own work, and a
/// full suite's load changed between the two windows.
///
/// The p99 of 200 calls is the third slowest, and a busy computer can pause
/// for 100 ms three times on one side by chance (MESH-ISSUE.33). So a miss is
/// measured on to 1000 pairs, and all of them are judged: a few pauses no
/// longer decide it, a delay the attach causes still does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_saturating_attach_should_not_delay_a_status_on_the_same_session() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["attach", "status"]);
    let (_listener, address) = listen(&a).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let control = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    let agent = spawn_terminal(&a, &root, &flood_command()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (read, mut write) = session.open().await.unwrap();
    write
        .write_all(&line(&Request::Attach {
            agent_id: agent.clone(),
            replay: None,
            client_id: None,
        }))
        .await
        .unwrap();
    let mut read = BufReader::new(read);
    let mut ready = String::new();
    read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");
    let streamed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attach = tokio::spawn({
        let streamed = streamed.clone();
        async move {
            let mut buffer = vec![0u8; 64 * 1024];
            while let Ok(n @ 1..) = read.read(&mut buffer).await {
                streamed.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    // The stream is flowing before the measurement starts.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = streamed.load(std::sync::atomic::Ordering::Relaxed);

    let (mut attached, mut baseline) = paired_status_samples(&session, &control, &root).await;
    if delayed(&attached, &baseline) {
        for _ in 1..5 {
            let (more_attached, more_baseline) =
                paired_status_samples(&session, &control, &root).await;
            attached.extend(more_attached);
            baseline.extend(more_baseline);
        }
        attached.sort();
        baseline.sort();
    }
    let during = streamed.load(std::sync::atomic::Ordering::Relaxed) - before;
    drop(write);
    attach.abort();
    a.engine
        .handle_request(Request::Kill {
            project_root: root.clone(),
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;

    assert!(
        !delayed(&attached, &baseline),
        "status beside the attach: {}; on another session: {}",
        describe(&attached),
        describe(&baseline)
    );
    assert!(
        during > 64 * 1024,
        "the attach kept streaming: {during} bytes"
    );
}

/// The recovery key shuts a founding admin out of what it has open too: an
/// attach ends, and the machine is refused from then on.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_the_recovery_key_should_end_a_founding_admins_open_attach() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let m = MeshComputer::join(&a, "m");
    b.learn(&a).await;
    let recovered = b.recover(&a);
    for machine in [&a, &m] {
        machine.engine.apply_mesh_policy(&recovered).await.unwrap();
    }
    let (_listener, address) = listen(&m).await;
    let session = dial(&a.engine, &m.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    let agent = spawn_terminal(&m, &root, "/bin/cat").await;
    let (read, mut write) = session.open().await.unwrap();
    write
        .write_all(&line(&Request::Attach {
            agent_id: agent,
            replay: None,
            client_id: None,
        }))
        .await
        .unwrap();
    let mut read = BufReader::new(read);
    let mut ready = String::new();
    read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");
    let peer = crate::test_helpers::unchecked_peer(&a.member_id);
    let revoked = m.engine.revocation_fence(&peer);
    assert!(!revoked());

    let with_key = pu_core::mesh::store::WithRecoveryKey {
        paper_key: a.paper.as_deref().unwrap(),
        keep: &b.other_admins(Some(&a.member_id)),
        drop: &[],
    };
    let at = crate::mesh::unix_now();
    let (removed, _) = b
        .store
        .revoke(&a.member_id, "lost", Some(&with_key), at)
        .unwrap();
    m.engine.apply_mesh_policy(&removed).await.unwrap();

    let fenced = revoked();
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(10), read.read_to_end(&mut rest)).await;
    m.engine
        .handle_request(Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
    assert!(fenced, "it is refused from now on");
    assert!(ended.is_ok(), "the attach is still open");
}

/// Closing a request channel mid-clone cancels the clone, as a local
/// hang-up does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_closed_channel_mid_clone_should_cancel_the_clone() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["clone_project"]);
    let (_listener, address) = listen(&a).await;
    let session = dial(&b.engine, &a.member_id, &[address], DialLimits::default())
        .await
        .unwrap();
    let (url, server) = crate::test_helpers::silent_git_server().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("slow").join("repo");

    let (read, mut write) = session.open().await.unwrap();
    write
        .write_all(&line(&Request::CloneProject {
            request_id: "peer-clone".into(),
            remote_url: url,
            dest_dir: dest.display().to_string(),
        }))
        .await
        .unwrap();
    let mut read = BufReader::new(read);
    let mut progress = String::new();
    read.read_line(&mut progress).await.unwrap();
    assert!(!progress.contains("\"error\""), "{progress}");
    // The clone is running: it made its folders and waits on the server.
    let made = dir.path().join("slow");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !made.exists() {
        assert!(Instant::now() < deadline, "the clone never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(made.exists(), "the clone is still waiting");

    drop(read);
    drop(write);

    // A cancelled clone removes the folders it made.
    let deadline = Instant::now() + Duration::from_secs(10);
    while made.exists() {
        assert!(
            Instant::now() < deadline,
            "the clone was not cancelled by the closed channel"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.abort();
}

/// A request surely never ran only when none of it left (MESH-ISSUE.106).
#[tokio::test]
async fn given_a_failed_write_should_say_whether_any_of_the_request_left() {
    use super::peer::send_request_line;
    use crate::engine_state::codes::{ANSWER_LOST, PEER_UNREACHABLE};
    let line = b"{\"type\":\"health\"}\n";

    let (mut near, far) = tokio::io::duplex(4);
    drop(far);
    let sent = send_request_line(&mut near, line, "m-a").await;
    assert_eq!(sent.unwrap_err().code, PEER_UNREACHABLE);

    // Four bytes go, then the other side hangs up.
    let (mut near, far) = tokio::io::duplex(4);
    let (sent, ()) = tokio::join!(send_request_line(&mut near, line, "m-a"), async {
        drop(far)
    });
    assert_eq!(sent.unwrap_err().code, ANSWER_LOST);
}

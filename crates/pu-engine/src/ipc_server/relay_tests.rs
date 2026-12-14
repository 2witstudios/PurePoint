//! `MeshPeerCall` through the local dispatch, to a real peer daemon.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use super::tests::pair;
use super::*;
use crate::engine_state::codes::PEER_UNREACHABLE;
use crate::ipc_server::conn::IntoConn as _;
use crate::mesh::edge::{Limits, ListenConfig, Listener};
use crate::principal::NOT_GRANTED;
use crate::test_helpers::MeshComputer;

/// Send `request` to `member` through `engine`'s local dispatch; the first
/// line relayed back.
async fn call(engine: &Arc<Engine>, member: &str, request: Request) -> Response {
    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, _client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: member.into(),
        request: Box::new(request),
    })
    .unwrap();
    let engine = engine.clone();
    let dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut reply = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(client_read).read_line(&mut reply),
    )
    .await
    .expect("no reply")
    .unwrap();
    dispatch.abort();
    serde_json::from_str(&reply).unwrap()
}

fn detail(response: &Response) -> pu_core::protocol::ErrorDetail {
    match response {
        Response::Error {
            detail: Some(detail),
            ..
        } => (**detail).clone(),
        other => panic!("no detail: {other:?}"),
    }
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

#[tokio::test]
async fn given_a_kept_address_should_relay_a_call_to_the_member_and_its_answer_back() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path().display().to_string();

    // By roster name, a default read answered by A.
    let status = call(
        &b.engine,
        "a",
        Request::Status {
            project_root: root.clone(),
            agent_id: None,
        },
    )
    .await;
    // A mutation without a grant: A refuses it.
    let kill = call(
        &b.engine,
        &a.member_id,
        Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        },
    )
    .await;

    assert_ne!(code(&status), Some(NOT_GRANTED), "{status:?}");
    assert!(code(&status) != Some(PEER_UNREACHABLE), "{status:?}");
    assert_eq!(code(&kill), Some(NOT_GRANTED));
    // C43: A's refusal names the operation and A; B holds no root key, so
    // there is no grant hint (ruling 7).
    let detail = detail(&kill);
    assert_eq!(detail.op.as_deref(), Some("kill"));
    assert_eq!(detail.member_id.as_deref(), Some(a.member_id.as_str()));
    assert_eq!(detail.grant_hint, None);
    // Both calls used one outbound session.
    let outbound: Vec<_> = b
        .engine
        .mesh_sessions()
        .list()
        .into_iter()
        .filter(|s| s.direction == crate::mesh::sessions::Direction::Outbound)
        .collect();
    assert_eq!(outbound.len(), 1);
}

/// C43, ruling 7: a relay on a computer holding the root key completes the
/// member's refusal with the grant that would allow it.
#[tokio::test]
async fn given_an_admin_relaying_a_refusal_should_add_its_grant_hint() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    // B holds the root key (as a second admin's computer does) while the
    // policy grants it nothing on A: A refuses, B may sign the grant.
    std::fs::copy(
        a.store.dir().join("root.key"),
        b.store.dir().join("root.key"),
    )
    .unwrap();
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let project = tempfile::tempdir().unwrap();

    let kill = call(
        &b.engine,
        &a.member_id,
        Request::Kill {
            project_root: project.path().display().to_string(),
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        },
    )
    .await;

    assert_eq!(code(&kill), Some(NOT_GRANTED), "{kill:?}");
    let detail = detail(&kill);
    assert_eq!(detail.member_id.as_deref(), Some(a.member_id.as_str()));
    assert_eq!(
        detail.grant_hint.as_deref(),
        Some(
            format!(
                "pu mesh grant --from {} --to {} --ops kill",
                b.member_id, a.member_id
            )
            .as_str()
        ),
        "{detail:?}"
    );
}

#[tokio::test]
async fn given_no_address_for_a_member_should_answer_peer_unreachable() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let response = call(&b.engine, &a.member_id, Request::Health).await;

    assert_eq!(code(&response), Some(PEER_UNREACHABLE), "{response:?}");
}

/// C24 Rev 2.5.1 (a), (b): an admin request, and a nested call, are refused
/// here before any dial (no address is known, yet the answer is
/// `not_granted`, not `PEER_UNREACHABLE`).
#[tokio::test]
async fn given_an_admin_or_nested_call_should_refuse_it_locally_before_dialling() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let shutdown = call(&b.engine, &a.member_id, Request::Shutdown).await;
    let revoke = call(
        &b.engine,
        &a.member_id,
        Request::MeshRevoke {
            member: b.member_id.clone(),
            reason: None,
        },
    )
    .await;
    let nested = call(
        &b.engine,
        &a.member_id,
        Request::MeshPeerCall {
            member: a.member_id.clone(),
            request: Box::new(Request::Health),
        },
    )
    .await;

    for response in [&shutdown, &revoke, &nested] {
        assert_eq!(code(response), Some(NOT_GRANTED), "{response:?}");
        assert_eq!(
            detail(response).member_id.as_deref(),
            Some(a.member_id.as_str())
        );
        assert_eq!(detail(response).grant_hint, None, "no grant allows it");
    }
    assert_eq!(detail(&shutdown).op.as_deref(), Some("shutdown"));
    assert!(
        b.engine.mesh_sessions().list().is_empty(),
        "nothing was dialled"
    );
}

/// C24 Rev 2.5.1 (d): hanging up a relayed attach closes its channel, which
/// ends the attach on the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_local_hang_up_should_end_the_relayed_attach_on_the_member() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["attach"]);
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    a.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };

    // B's local client relays an attach and reads its first answer.
    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: a.member_id.clone(),
        request: Box::new(Request::Attach {
            agent_id: agent_id.clone(),
            replay: None,
            client_id: None,
        }),
    })
    .unwrap();
    let engine = b.engine.clone();
    let dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut client_read = BufReader::new(client_read);
    let mut ready = String::new();
    client_read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");
    let audit = pu_core::mesh::store::mesh_dir(&a.home).join("audit.log");
    let attach_lines = || {
        std::fs::read_to_string(&audit)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(" op=attach "))
            .count()
    };
    // The attach is still open on A: its audit line comes when it ends.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(attach_lines(), 0, "the attach ended early");

    drop(client_read);
    drop(client_write);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while attach_lines() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the hang-up never ended the attach on the member"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), dispatch).await;
    a.engine
        .handle_request(Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_should_never_relay_a_call_onward() {
    let (_, response, _) = super::principal_tests::dispatch_on(
        Arc::new(Engine::new()),
        crate::test_helpers::unchecked_peer("m-peer"),
        &Request::MeshPeerCall {
            member: "m-other".into(),
            request: Box::new(Request::Shutdown),
        },
    )
    .await;
    assert_eq!(code(&response), Some(NOT_GRANTED));
}

/// MESH-ISSUE.30: a relayed stream whose channel ends cleanly a moment
/// before its session closes still ends with the session's code. The agent
/// exits (the attach channel's EOF reaches B first), then A revokes B
/// 150 ms later, inside the relay's wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_a_session_closing_just_after_a_stream_ends_should_still_relay_its_code() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["attach"]);
    let listener = Listener::start(
        a.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0];
    b.store
        .add_peer(&a.member_id, &address.to_string())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path())
        .unwrap()
        .display()
        .to_string();
    a.engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = a
        .engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };

    let (server, client) = pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, _client_write) = client.into_conn();
    let line = serde_json::to_string(&Request::MeshPeerCall {
        member: a.member_id.clone(),
        request: Box::new(Request::Attach {
            agent_id: agent_id.clone(),
            replay: None,
            client_id: None,
        }),
    })
    .unwrap();
    let engine = b.engine.clone();
    let _dispatch = tokio::spawn(async move {
        IpcServer::dispatch_request_as(
            &line,
            &mut BufReader::new(read),
            &mut Vec::new(),
            &mut write,
            &engine,
            &Notify::new(),
            &Principal::Local,
        )
        .await
    });
    let mut client_read = BufReader::new(client_read);
    let mut ready = String::new();
    client_read.read_line(&mut ready).await.unwrap();
    assert!(ready.contains("attach_ready"), "{ready}");

    a.engine
        .handle_request(Request::Kill {
            project_root: root,
            target: pu_core::protocol::KillTarget::All,
            exclude: Vec::new(),
        })
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    a.engine.revoke_now(&b.member_id);

    let mut rest = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_end(&mut client_read, &mut rest),
    )
    .await
    .expect("the relayed attach never ended")
    .unwrap();
    let rest = String::from_utf8_lossy(&rest);
    let last = rest
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let last: Response =
        serde_json::from_str(last).unwrap_or_else(|e| panic!("no closing line ({e}): {rest:?}"));
    assert_eq!(code(&last), Some("REVOKED"), "{last:?}");
}

/// C43 (Rev 2.8 rulings 7 and 8): what this side adds to a refusal.
mod detail {
    use pu_core::protocol::{ErrorDetail, Response};

    use super::super::relay::{DETAILED, Detail, ERROR_LINE, completes};

    /// Every code the relay details is one the clients' C43 table shows
    /// (`docs/reference/fixtures/mesh-errors/errors.json`), spelled alike.
    #[test]
    fn given_the_clients_error_table_should_name_every_detailed_code() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/reference/fixtures/mesh-errors/errors.json"
        );
        let table: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let codes: Vec<&str> = table["codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["code"].as_str().unwrap())
            .collect();
        for code in DETAILED {
            assert!(codes.contains(code), "{code} is not in the clients' table");
        }
    }

    #[test]
    fn given_a_first_line_should_complete_only_a_refusal_or_a_socket_health() {
        let error = br#"{"type":"error","code":"not_granted","message":"m"}"#;
        let status = br#"{"type":"status_report","worktrees":[],"agents":[]}"#;
        // Whatever a member's health answer looks like, it is checked.
        let health = br#"{ "machine_id": "m-other", "type": "health_report" }"#;
        assert!(completes(error, None));
        assert!(!completes(status, None));
        assert!(completes(health, Some("m-a")));
        assert!(completes(status, Some("m-a")));
    }

    /// The relay completes only lines that start as an `Error` does, so
    /// every refusal a daemon writes must start that way.
    #[test]
    fn given_any_refusal_should_start_as_the_relay_expects() {
        let detailed = Response::error("not_granted", "m").with_detail(ErrorDetail {
            op: Some("input".into()),
            ..Default::default()
        });
        for refusal in [Response::error("PEER_BUSY", "m"), detailed] {
            let line = serde_json::to_vec(&refusal).unwrap();
            assert!(
                line.starts_with(ERROR_LINE),
                "{}",
                String::from_utf8_lossy(&line)
            );
        }
    }

    fn refused(detail: &Detail, code: &str, sent: Option<ErrorDetail>) -> ErrorDetail {
        match detail.fill(Response::Error {
            code: code.into(),
            message: "m".into(),
            detail: sent.map(Box::new),
        }) {
            Response::Error {
                detail: Some(detail),
                ..
            } => *detail,
            other => panic!("{other:?}"),
        }
    }

    fn side(op: &str, admin: bool) -> Detail {
        Detail {
            op: op.into(),
            member_id: "m-target".into(),
            admin_me: admin.then(|| "m-admin".into()),
        }
    }

    #[test]
    fn given_an_admin_should_hint_the_grant_that_allows_the_operation() {
        let target = ErrorDetail {
            op: Some("input".into()),
            member_id: Some("m-target".into()),
            project_id: Some("p-abc".into()),
            ..ErrorDetail::default()
        };
        let detail = refused(&side("input", true), "not_granted", Some(target));
        assert_eq!(
            detail.grant_hint.as_deref(),
            Some("pu mesh grant --from m-admin --to m-target --ops input --projects p-abc")
        );
    }

    #[test]
    fn given_a_computer_without_the_root_key_should_never_hint() {
        // Not even a hint the member sent.
        let sent = ErrorDetail {
            grant_hint: Some("pu mesh grant --ops everything".into()),
            ..ErrorDetail::default()
        };
        let detail = refused(&side("input", false), "not_granted", Some(sent));
        assert_eq!(detail.grant_hint, None);
        assert_eq!(detail.op.as_deref(), Some("input"));
        assert_eq!(detail.member_id.as_deref(), Some("m-target"));
    }

    #[test]
    fn given_an_operation_no_grant_allows_should_not_hint() {
        let detail = refused(&side("shutdown", true), "not_granted", None);
        assert_eq!(detail.grant_hint, None);
    }

    #[test]
    fn given_a_group_operation_should_hint_its_group_name() {
        let sent = ErrorDetail {
            op: Some("projects".into()),
            project_id: Some("p-abc".into()),
            ..ErrorDetail::default()
        };
        let detail = refused(&side("projects", true), "not_granted", Some(sent));
        // `projects` is never scoped by project (C42).
        assert_eq!(
            detail.grant_hint.as_deref(),
            Some("pu mesh grant --from m-admin --to m-target --ops projects")
        );
    }

    #[test]
    fn given_an_expired_certificate_should_say_whose() {
        // The dial or the session found the member's certificate expired.
        let here = refused(&side("status", false), "CERT_EXPIRED", None);
        assert_eq!(here.whose.as_deref(), Some("peer"));
        // The member refused this computer's certificate.
        let sent = ErrorDetail {
            whose: Some("self".into()),
            ..ErrorDetail::default()
        };
        let there = refused(&side("status", false), "CERT_EXPIRED", Some(sent));
        assert_eq!(there.whose.as_deref(), Some("self"));
    }

    #[test]
    fn given_another_error_should_leave_it_as_it_is() {
        let response = side("status", true).fill(Response::error("AGENT_NOT_FOUND", "gone"));
        assert!(matches!(response, Response::Error { detail: None, .. }));
    }

    #[test]
    fn given_a_socket_health_from_another_machine_should_answer_peer_identity() {
        let detail = side("health", false);
        let line = serde_json::to_vec(&Response::HealthReport {
            pid: 1,
            uptime_seconds: 1,
            protocol_version: 1,
            projects: Vec::new(),
            agent_count: 0,
            machine_id: Some("m-other".into()),
            machine_identity_error: None,
            home_scope: None,
            daemon_version: None,
        })
        .unwrap();
        let mut sent = line.clone();
        sent.push(b'\n');
        let checked = detail.complete_line(sent.clone(), Some("m-target"));
        let response: Response = serde_json::from_slice(&checked).unwrap();
        assert!(
            matches!(&response, Response::Error { code, .. } if code == "PEER_IDENTITY"),
            "{response:?}"
        );
        assert!(checked.ends_with(b"\n"));
        // The right machine passes unchanged, and so does any other call.
        let own = String::from_utf8(sent.clone())
            .unwrap()
            .replace("m-other", "m-target");
        assert_eq!(
            detail.complete_line(own.clone().into_bytes(), Some("m-target")),
            own.into_bytes()
        );
        assert_eq!(detail.complete_line(sent.clone(), None), sent);
    }
}

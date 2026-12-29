//! C45 (R20, ruling 25): a device session's channels.

use std::time::Duration;

use super::*;
use crate::engine_state::codes::REVOKED;
use crate::principal::NOT_GRANTED;
use pu_core::mesh::root::MemberKind;
use tokio::sync::watch;

struct Client {
    read: BufReader<tokio::io::ReadHalf<conn::ClientEnd>>,
    write: tokio::io::WriteHalf<conn::ClientEnd>,
}

impl Client {
    async fn send(&mut self, request: &Request) {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
    }

    /// The next response, or `None` once the daemon closed the connection.
    async fn next(&mut self) -> Option<Response> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(5), self.read.read_line(&mut line))
            .await
            .expect("an answer or a close")
            .unwrap();
        (read > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    async fn call(&mut self, request: &Request) -> Response {
        self.send(request).await;
        self.next().await.expect("an answer")
    }
}

/// One channel of the device session `id`, served as the session's mux
/// serves it.
async fn channel(engine: &Arc<Engine>, id: &str) -> Client {
    serve(engine, id, conn::channel().await)
}

fn serve(
    engine: &Arc<Engine>,
    id: &str,
    (ours, theirs): (pu_transport::mux::MuxStream, conn::ClientEnd),
) -> Client {
    let bound = engine.mesh_device_sessions().get(id).unwrap();
    tokio::spawn(device::serve_channel(bound, ours, engine.clone()));
    let (read, write) = tokio::io::split(theirs);
    Client {
        read: BufReader::new(read),
        write,
    }
}

/// An engine in a test mesh, and a device session open on it for a device
/// granted `ops`: the session ID and the sender that closes it.
fn device_session(
    ops: &[&str],
) -> (
    crate::test_helpers::TestMesh,
    Arc<Engine>,
    crate::mesh::device::Open,
    watch::Sender<Option<String>>,
) {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new().with_push_dir(mesh.home.join("push")));
    mesh.install(&engine);
    let Principal::Peer(device) = mesh.member(MemberKind::Device, "phone", ops) else {
        unreachable!()
    };
    let (close, closed) = watch::channel(None);
    let open = engine
        .mesh_device_sessions()
        .open_now(device.cert, closed, 7, here());
    (mesh, engine, open, close)
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

/// Ruling 25: on a session channel `CheckGrant` answers by the device's
/// grants, with C43's detail when refused.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_channel_should_check_the_devices_grants() {
    let (_mesh, engine, open, _close) = device_session(&["push_register"]);
    let mut client = channel(&engine, &open.id).await;

    let granted = client
        .call(&Request::CheckGrant {
            op: "push_register".into(),
            project_id: None,
            any_project: false,
        })
        .await;
    let refused = client
        .call(&Request::CheckGrant {
            op: "machine_home".into(),
            project_id: Some("p-elsewhere".into()),
            any_project: false,
        })
        .await;

    assert!(matches!(granted, Response::Ok), "{granted:?}");
    let Response::Error { code, detail, .. } = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(code, NOT_GRANTED);
    let detail = detail.as_ref().unwrap();
    assert_eq!(detail.op.as_deref(), Some("machine_home"));
    assert!(detail.member_id.is_some(), "{detail:?}");
    // Its grant covers every project, so it may see the project named.
    assert_eq!(detail.project_id.as_deref(), Some("p-elsewhere"));
}

/// R20: every request on a session channel is the device's, checked as a
/// peer's: an admin request is `not_granted`.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_channel_should_refuse_what_the_device_may_not_call() {
    let (_mesh, engine, open, _close) = device_session(&[]);
    let mut client = channel(&engine, &open.id).await;

    let shutdown = client.call(&Request::Shutdown).await;
    let status = client.call(&Request::MeshStatus).await;

    assert_eq!(code(&shutdown), Some(NOT_GRANTED), "{shutdown:?}");
    assert_eq!(code(&status), Some(NOT_GRANTED), "{status:?}");
}

/// R20: when the session ends, its channels get a final
/// `REVOKED` and close.
#[tokio::test(flavor = "current_thread")]
async fn given_the_session_ending_should_close_its_channels_with_revoked() {
    let (_mesh, engine, open, close) = device_session(&[]);
    let mut client = channel(&engine, &open.id).await;

    close.send_replace(Some(REVOKED.into()));

    let last = client.next().await.expect("a last line");
    assert_eq!(code(&last), Some(REVOKED), "{last:?}");
    assert!(client.next().await.is_none(), "closed");
}

/// Ruling 25: a peer computer never gets a grant check answered; a local
/// client may call anything.
#[tokio::test(flavor = "current_thread")]
async fn given_check_grant_from_a_computer_should_answer_not_granted() {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let computer = mesh.peer("b", &["push_register"]);
    let check = Request::CheckGrant {
        op: "push_register".into(),
        project_id: None,
        any_project: false,
    };

    let (_, from_peer, _) =
        super::principal_tests::dispatch_on(engine.clone(), computer, &check).await;
    let (_, from_local, _) =
        super::principal_tests::dispatch_on(engine, Principal::Local, &check).await;

    assert_eq!(code(&from_peer), Some(NOT_GRANTED), "{from_peer:?}");
    assert!(matches!(from_local, Response::Ok), "{from_local:?}");
}

/// The audit lines written so far.
async fn audit_of(mesh: &crate::test_helpers::TestMesh, engine: &Engine) -> String {
    engine.flush_audits(Duration::from_secs(5)).await;
    std::fs::read_to_string(pu_core::mesh::store::mesh_dir(&mesh.home).join("audit.log"))
        .unwrap_or_default()
}

/// C45: A's audit names the device for each request on a bound
/// connection, refused or not.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_channel_should_audit_each_request_as_the_device() {
    let (mesh, engine, open, _close) = device_session(&["health"]);
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    let mut client = channel(&engine, &open.id).await;

    client.call(&Request::Health).await;
    client.call(&Request::Shutdown).await;

    let audit = audit_of(&mesh, &engine).await;
    let health = audit
        .lines()
        .find(|line| line.contains("op=health"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(
        health.contains(&format!(
            "peer={member} session=7 op=health project=- agent=- policy="
        )) && health.contains(" outcome=ok ms="),
        "{health}"
    );
    let refused = audit
        .lines()
        .find(|line| line.contains("op=shutdown"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(
        refused.contains(&format!("peer={member}")) && refused.contains("outcome=not_granted"),
        "{refused}"
    );
}

/// #585 gate (arch 7): a request the daemon answers with an error is
/// audited with that error, as a computer's is, not as `ok`.
#[tokio::test(flavor = "current_thread")]
async fn given_a_request_answered_with_an_error_should_audit_that_error() {
    let (mesh, engine, open, _close) = device_session(&["push_register"]);
    let mut client = channel(&engine, &open.id).await;
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    // Its own device ID (C2.1), with a label the registry refuses.
    let mut device =
        crate::push::registry::tests::registration(&crate::principal::device_push_id(&member));
    device.label = " ".into();

    let response = client.call(&Request::PushRegister { device }).await;

    assert_eq!(code(&response), Some("PUSH_INVALID"), "{response:?}");
    let audit = audit_of(&mesh, &engine).await;
    let line = audit
        .lines()
        .find(|line| line.contains("op=push_register"))
        .unwrap_or_else(|| panic!("{audit}"));
    assert!(line.contains(" outcome=error:PUSH_INVALID "), "{line}");
}

/// #585 gate (code 2, arch 9): a session that ends while a response line is
/// half written finishes that line before its `REVOKED`, so the device
/// reads the close as a line of its own.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_ending_mid_line_should_finish_the_line_before_revoked() {
    use tokio::io::AsyncReadExt as _;
    let (ours, client) = conn::channel().await;
    let mut writer = conn::ConnWriter::device_channel(ours.writer);
    writer
        .write_all(b"{\"type\":\"output\",\"data\":\"cut")
        .await
        .unwrap();

    device::close(&mut writer, REVOKED).await;
    writer.shutdown().await.unwrap();

    let (mut read, _write) = tokio::io::split(client);
    let mut text = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        read.read_to_string(&mut text),
    )
    .await
    .expect("the client sees the session end")
    .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0], r#"{"type":"output","data":"cut"#);
    let closed: Response = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(code(&closed), Some(REVOKED), "{closed:?}");
}

/// Ruling 3 (#585 gate, direction c): a device may be asked whether it may
/// call an op in any project, for what it shows (View or Control,
/// management). A grant limited to one project counts; one not held
/// doesn't.
#[tokio::test(flavor = "current_thread")]
async fn given_a_grant_in_one_project_should_answer_any_project_by_it() {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new().with_push_dir(mesh.home.join("push")));
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    mesh.grant(&phone, &["attach"], Some(vec!["p-one".into()]));
    mesh.install(&engine);
    let Principal::Peer(device) = phone else {
        unreachable!()
    };
    let (_close, closed) = watch::channel(None);
    let open = engine
        .mesh_device_sessions()
        .open_now(device.cert, closed, 7, here());
    let mut client = channel(&engine, &open.id).await;
    let check = |op: &str, any_project| Request::CheckGrant {
        op: op.into(),
        project_id: None,
        any_project,
    };

    let unscoped = client.call(&check("attach", false)).await;
    let anywhere = client.call(&check("attach", true)).await;
    let not_held = client.call(&check("input", true)).await;

    assert_eq!(code(&unscoped), Some(NOT_GRANTED), "{unscoped:?}");
    assert!(matches!(anywhere, Response::Ok), "{anywhere:?}");
    assert_eq!(code(&not_held), Some(NOT_GRANTED), "{not_held:?}");
}

/// A direct session from loopback, opened at 0.
fn here() -> crate::mesh::device::Where {
    crate::mesh::device::Where {
        since: 0,
        address: "127.0.0.1:1".into(),
        via_hub: None,
    }
}

/// C46 "After joining": a session channel answers `MeshPolicyGet` with the
/// signed policy in force, whatever the device's grants, so the device can
/// refresh to a newer one (and checks it itself, C19); audited as the
/// device's. A peer computer still can't call it.
#[tokio::test(flavor = "current_thread")]
async fn given_a_session_channel_should_answer_the_signed_policy() {
    let (mesh, engine, open, _close) = device_session(&[]);
    let member = engine
        .mesh_device_sessions()
        .get(&open.id)
        .unwrap()
        .cert
        .member_id;
    let mut client = channel(&engine, &open.id).await;

    let from_device = client.call(&Request::MeshPolicyGet).await;
    let from_local = engine.handle_request(Request::MeshPolicyGet).await;
    // Presence (C47's routes) answers as it does locally: here there is no
    // hub, so the same HUB_UNREACHABLE, not not_granted.
    let presence = client.call(&Request::MeshPresence).await;
    let local_presence = engine.handle_request(Request::MeshPresence).await;
    assert_eq!(
        serde_json::to_value(&presence).unwrap(),
        serde_json::to_value(&local_presence).unwrap()
    );
    assert_eq!(
        code(&presence),
        Some(crate::engine_state::codes::HUB_UNREACHABLE),
        "{presence:?}"
    );
    let (_, from_peer, _) = super::principal_tests::dispatch_on(
        engine.clone(),
        mesh.peer("b", &["health"]),
        &Request::MeshPolicyGet,
    )
    .await;

    let (
        Response::MeshPolicyResult {
            envelope, version, ..
        },
        Response::MeshPolicyResult {
            envelope: local,
            version: local_version,
            ..
        },
    ) = (&from_device, &from_local)
    else {
        panic!("{from_device:?} {from_local:?}");
    };
    assert_eq!(
        serde_json::to_value(envelope).unwrap(),
        serde_json::to_value(local).unwrap()
    );
    assert_eq!(version, local_version);
    assert_eq!(code(&from_peer), Some(NOT_GRANTED), "{from_peer:?}");
    let audit = audit_of(&mesh, &engine).await;
    assert!(
        audit.lines().any(|line| line
            .contains(&format!("peer={member} session=7 op=mesh_policy_get"))
            && line.contains(" outcome=ok ")),
        "{audit}"
    );
}

/// One `AsDevice` request from `relay` on a peer channel (MESH-AGG): the
/// first line it answers.
async fn as_device(
    engine: &Arc<Engine>,
    relay: Principal,
    device: &str,
    request: Request,
) -> Response {
    let request = Request::AsDevice {
        device: device.into(),
        request: Box::new(request),
    };
    on_peer_channel(engine, relay, request).await
}

/// The first line that `peer` gets for `request` on a channel of its own.
async fn on_peer_channel(engine: &Arc<Engine>, peer: Principal, request: Request) -> Response {
    let (ours, theirs) = conn::channel().await;
    let served = tokio::spawn(IpcServer::serve_peer_channel(ours, engine.clone(), peer));
    let (read, mut write) = tokio::io::split(theirs);
    let mut line = serde_json::to_vec(&request).unwrap();
    line.push(b'\n');
    write.write_all(&line).await.unwrap();
    let mut reply = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(read).read_line(&mut reply),
    )
    .await
    .expect("an answer")
    .unwrap();
    drop(write);
    let _ = served.await;
    serde_json::from_str(&reply).unwrap()
}

fn kill() -> Request {
    Request::Kill {
        project_root: "/nonexistent".into(),
        target: pu_core::protocol::KillTarget::All,
        exclude: Vec::new(),
    }
}

fn member_id(principal: &Principal) -> String {
    principal.peer_member_id().unwrap().to_string()
}

/// MESH-AGG: a computer relaying for a device runs the request when the
/// device and the computer may both make it.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_and_its_relay_both_granted_should_run_the_request() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let studio = mesh.peer("studio", &["kill"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_ne!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// MESH-AGG: the device gets no more through a computer than the computer
/// has here.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relay_without_the_grant_should_refuse_the_device() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let studio = mesh.peer("studio", &["health"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// The level and rules for the apps of a computer: only to look, only for a
/// device that may answer questions here, and only on its own connection.
#[tokio::test(flavor = "current_thread")]
async fn given_the_rules_for_the_apps_here_should_show_them_only_to_a_device_that_answers() {
    use pu_core::roles::Trust;
    let ask = async |ops: &[&str], projects: Option<Vec<String>>, kind, request: &Request| {
        let mesh = crate::test_helpers::TestMesh::read_only();
        let engine = Arc::new(Engine::new());
        let member = mesh.member(kind, "phone", &[]);
        mesh.grant(&member, ops, projects);
        mesh.install(&engine);
        crate::test_helpers::confirm(&engine, &[&member_id(&member)]).await;
        super::principal_tests::dispatch_on(engine, member, request)
            .await
            .1
    };
    let (device, computer) = (MemberKind::Device, MemberKind::Computer);
    let look = Request::ComputerTrust;

    let seen = ask(&["conversation_respond"], None, device, &look).await;
    assert!(
        matches!(
            &seen,
            Response::ComputerTrust {
                trust: Trust::Off,
                ..
            }
        ),
        "{seen:?}"
    );
    let everything = pu_core::mesh::policy::presets::ops("view").unwrap();
    let mut everything: Vec<&str> = everything.iter().map(String::as_str).collect();
    // Its own name allows nothing.
    everything.extend(["computer_trust", "conversation_computer"]);
    for (why, ops, projects, kind) in [
        ("only looks", everything.as_slice(), None, device),
        (
            "one project",
            &["conversation_respond"],
            Some(vec!["p-a".into()]),
            device,
        ),
        ("a computer", &["conversation_respond"], None, computer),
    ] {
        let level = Request::ConversationComputer {
            agent_id: "ag-1".into(),
            after: None,
        };
        for look in [&look, &level] {
            let refused = ask(ops, projects.clone(), kind, look).await;
            assert_eq!(code(&refused), Some(NOT_GRANTED), "{why}: {refused:?}");
        }
    }

    // Who may answer each question may say yes to all of them.
    let all = Request::NeverAskSet { on: true };
    let set = ask(&["conversation_respond"], None, device, &all).await;
    let Response::ComputerTrust {
        never_ask: true,
        never_ask_since: Some(since),
        ..
    } = set
    else {
        panic!("{set:?}")
    };
    // The computer says when that was, and from where.
    assert_eq!(since.device.as_deref(), Some("phone"));
    assert!(since.device_id.is_some_and(|id| id.starts_with("d-")));
    assert!((chrono::Utc::now().timestamp() - since.at).abs() < 60);
    // And which agents here are the person's.
    let not_mine = Request::AgentsSayWhose {
        mine: vec![],
        not_mine: vec!["ag-gone".into()],
    };
    for asked in [&Request::AgentsWhose, &not_mine] {
        let open = ask(&["conversation_respond"], None, device, asked).await;
        assert!(matches!(open, Response::AgentsWhose { .. }), "{open:?}");
    }
    let mine = Request::AgentsSayWhose {
        mine: vec!["ag-1".into()],
        not_mine: vec![],
    };
    everything.extend(["agents_whose", "agents_say_whose"]);
    for (ops, projects, kind) in [
        (everything.as_slice(), None, device),
        (&["conversation_respond"], Some(vec!["p-a".into()]), device),
        (&["conversation_respond"], None, computer),
    ] {
        for asked in [&all, &Request::AgentsWhose, &mine, &not_mine] {
            let refused = ask(ops, projects.clone(), kind, asked).await;
            assert_eq!(code(&refused), Some(NOT_GRANTED), "{asked:?}: {refused:?}");
        }
    }

    let rule = serde_json::from_value(serde_json::json!({
        "answer": "allow", "about": {"what": "pay"}
    }));
    for change in [
        Request::ComputerTrustSet { trust: Trust::Full },
        Request::ComputerRuleAdd {
            rule: rule.unwrap(),
        },
        Request::ComputerRuleRemove { id: "cr-1".into() },
    ] {
        let refused = ask(&["conversation_respond"], None, device, &change).await;
        assert_eq!(code(&refused), Some(NOT_GRANTED), "{change:?}: {refused:?}");
    }
}

/// Both may answer questions here, and still the computer between them would
/// read the rules.
#[tokio::test(flavor = "current_thread")]
async fn given_a_computer_that_relays_should_not_show_the_rules_for_the_apps_here() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["conversation_respond"]);
    let studio = mesh.peer("studio", &["conversation_respond"]);
    let id = member_id(&phone);

    let mine = Request::AgentsSayWhose {
        mine: vec!["ag-1".into()],
        not_mine: vec![],
    };
    for asked in [Request::ComputerTrust, Request::AgentsWhose, mine] {
        let response = as_device(&engine, studio.clone(), &id, asked).await;
        assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
    }

    let as_the_person = Request::Within {
        access: pu_core::roles::Access::full(),
        agent: None,
        approved: Vec::new(),
        person: true,
        asks: false,
        plans: false,
        signs: false,
        job: None,
        request: Box::new(Request::ComputerTrust),
    };
    let response = on_peer_channel(&engine, studio, as_the_person).await;
    assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// Over a real session of the device, and as this computer's own denies
/// change: one for some projects counts, as the rules are about all of them.
#[tokio::test(flavor = "current_thread")]
async fn given_a_deny_here_should_not_show_the_rules_for_the_apps_to_the_device() {
    let (mesh, engine, open, _close) = device_session(&["conversation_respond"]);
    let mut client = channel(&engine, &open.id).await;
    let seen = client.call(&Request::ComputerTrust).await;
    assert!(matches!(seen, Response::ComputerTrust { .. }), "{seen:?}");

    let from = &open_member(&engine, &open.id);
    for deny in [
        serde_json::json!({"from": from, "ops": ["conversation_respond"], "projects": ["p-a"]}),
        serde_json::json!({"from": from, "projects": ["p-a"]}),
        serde_json::json!({"from": from, "ops": ["conversation_respond"]}),
        serde_json::json!({"from": from, "ops": ["computer_trust"]}),
    ] {
        pu_core::private_fs::write_private_file(
            &pu_core::mesh::store::mesh_dir(&mesh.home).join("local.json"),
            serde_json::json!({"deny": [deny]}).to_string().as_bytes(),
        )
        .unwrap();
        let refused = client.call(&Request::ComputerTrust).await;
        assert_eq!(code(&refused), Some(NOT_GRANTED), "{deny}: {refused:?}");
    }
}

fn open_member(engine: &Engine, session: &str) -> String {
    let sessions = engine.mesh_device_sessions();
    sessions.get(session).unwrap().cert.member_id
}

/// MESH-AGG: the computer gets no more by naming a device than the device
/// has here.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_without_the_grant_should_refuse_its_relay() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["health"]);
    let studio = mesh.peer("studio", &["kill"]);

    let response = as_device(&engine, studio, &member_id(&phone), kill()).await;

    assert_eq!(code(&response), Some(NOT_GRANTED), "{response:?}");
}

/// MESH-AGG: only a device in the signed roster can be named; a computer
/// can't be passed off as one.
#[tokio::test(flavor = "current_thread")]
async fn given_a_member_that_is_not_a_device_should_refuse() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let other = mesh.peer("mini", &["kill"]);
    let studio = mesh.peer("studio", &["kill"]);

    let unknown = as_device(&engine, studio.clone(), "d-nosuchdevice", kill()).await;
    let computer = as_device(&engine, studio, &member_id(&other), kill()).await;

    assert_eq!(code(&unknown), Some(NOT_GRANTED), "{unknown:?}");
    assert_eq!(code(&computer), Some(NOT_GRANTED), "{computer:?}");
}

/// MESH-AGG: a grant check a computer relays answers for the device.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relayed_grant_check_should_answer_for_the_device() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["push_register"]);
    let studio = mesh.peer("studio", &[]);
    let check = |op: &str| Request::CheckGrant {
        op: op.into(),
        project_id: None,
        any_project: false,
    };

    let granted = as_device(
        &engine,
        studio.clone(),
        &member_id(&phone),
        check("push_register"),
    )
    .await;
    let refused = as_device(&engine, studio, &member_id(&phone), check("kill")).await;

    assert!(matches!(granted, Response::Ok), "{granted:?}");
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
}

/// MESH-AGG: `AsDevice` is only a relaying computer's: a local client and
/// a device itself are refused.
#[tokio::test(flavor = "current_thread")]
async fn given_as_device_from_a_local_client_or_device_should_refuse() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["kill"]);
    let wrapped = Request::AsDevice {
        device: member_id(&phone),
        request: Box::new(kill()),
    };

    let (_, local, _) =
        super::principal_tests::dispatch_on(engine.clone(), Principal::Local, &wrapped).await;
    let from_device = as_device(&engine, phone.clone(), &member_id(&phone), kill()).await;

    assert_eq!(code(&local), Some(NOT_GRANTED), "{local:?}");
    assert_eq!(code(&from_device), Some(NOT_GRANTED), "{from_device:?}");
}

/// MESH-AGG: the relaying computer rides with the device on every check, a
/// stream's frames included (they are checked the same way): a computer
/// that may only watch can't type by naming a device that may.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relay_that_may_only_watch_should_refuse_typing_for_a_device_that_may() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let phone = mesh.member(MemberKind::Device, "phone", &["attach", "input"]);
    let studio = mesh.peer("studio", &["attach"]);
    let Principal::Peer(relay) = &studio else {
        unreachable!()
    };
    let device = super::device::relayed_device(&engine, relay, &member_id(&phone)).unwrap();
    let typing = Request::Input {
        agent_id: "ag-x".into(),
        data: b"ls".to_vec(),
        submit: false,
        cancel_on_disconnect: false,
    };

    let refused = engine
        .authorize_request(&Principal::Peer(device.clone()), &typing)
        .await;
    let alone = engine
        .authorize_request(
            &Principal::Peer(crate::principal::PeerContext::new(device.cert)),
            &typing,
        )
        .await;

    assert_eq!(refused.err().as_deref().and_then(code), Some(NOT_GRANTED));
    assert!(alone.is_ok(), "the phone alone may type");
}

/// BSI-3a (B8): a device granted only project A never reaches project B's browser tab,
/// whichever project it names, before or after a sign-in moved the tab to a new browser.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_granted_one_project_should_never_reach_another_projects_browser_tab() {
    use pu_core::protocol::BrowserOp;
    let mesh = crate::test_helpers::TestMesh::read_only();
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(
        Engine::new()
            .with_push_dir(mesh.home.join("push"))
            .with_browser_dir(dir.path().join("browser")),
    );
    let root = |name: &str, id: &str| {
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let root = pu_core::canon::canonicalize(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        engine.set_project_id_for_test(&root, id);
        root
    };
    let (a, b) = (root("a", "p-a"), root("b", "p-b"));
    for root in [&a, &b] {
        engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
    }
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    let control = pu_core::mesh::policy::presets::ops("control").unwrap();
    let control: Vec<&str> = control.iter().map(String::as_str).collect();
    mesh.grant(&phone, &control, Some(vec!["p-a".into()]));
    mesh.install(&engine);
    let Principal::Peer(device) = phone else {
        unreachable!()
    };
    let (_close, closed) = watch::channel(None);
    let open = engine
        .mesh_device_sessions()
        .open_now(device.cert, closed, 7, here());

    let mine = engine.browsers().add_tab_for_test(&a);
    let secret = engine.browsers().add_tab_for_test(&b);
    let requests = |root: &str, tab: &str| {
        let op = |json: String| Request::Browser {
            project_root: root.into(),
            op: serde_json::from_str(&json).unwrap(),
        };
        vec![
            op(format!(r#"{{"action":"snapshot","tab_id":"{tab}"}}"#)),
            op(format!(r#"{{"action":"console","tab_id":"{tab}"}}"#)),
            op(format!(
                r#"{{"action":"navigate","tab_id":"{tab}","url":"https://example.com"}}"#
            )),
            op(format!(r#"{{"action":"close","tab_id":"{tab}"}}"#)),
            Request::BrowserAttach {
                project_root: root.into(),
                tab_id: Some(tab.into()),
            },
        ]
    };
    for restarted in [false, true] {
        if restarted {
            // What a sign-in does to a tab.
            for tab in [&mine, &secret] {
                tab.begin_sign_in(&a);
                tab.unbind();
                tab.end_sign_in();
            }
        }
        // Naming B: no grant there.
        let mut named_b = requests(&b, &secret.id);
        named_b.push(Request::Browser {
            project_root: b.clone(),
            op: BrowserOp::List,
        });
        for request in named_b {
            let refused = channel(&engine, &open.id).await.call(&request).await;
            assert_eq!(
                code(&refused),
                Some(NOT_GRANTED),
                "{request:?}: {refused:?}"
            );
            assert!(!format!("{refused:?}").contains(&secret.id), "{refused:?}");
        }
        // Naming A with B's tab id: the same answer as for a tab that does not exist.
        for (theirs, unknown) in requests(&a, &secret.id)
            .iter()
            .zip(requests(&a, "no-such-tab"))
        {
            let refused = channel(&engine, &open.id).await.call(theirs).await;
            let unknown = channel(&engine, &open.id).await.call(&unknown).await;
            assert_eq!(
                code(&refused),
                Some("BROWSER_TAB_NOT_FOUND"),
                "{theirs:?}: {refused:?}"
            );
            assert_eq!(
                format!("{refused:?}").replace(&secret.id, "no-such-tab"),
                format!("{unknown:?}")
            );
        }
        let listed = channel(&engine, &open.id)
            .await
            .call(&Request::Browser {
                project_root: a.clone(),
                op: BrowserOp::List,
            })
            .await;
        assert!(
            matches!(&listed, Response::BrowserTabs { tabs }
                if tabs.len() == 1 && tabs[0].tab_id == mine.id),
            "{listed:?}"
        );
        assert!(!secret.is_closed());
    }

    // B4.1: a sign-in opens a window on this machine, so no grant allows it from afar:
    // not as a request, nor on the stream of a tab the device may drive.
    let sign_in = |done| Request::Browser {
        project_root: a.clone(),
        op: BrowserOp::SignIn {
            tab_id: None,
            url: Some("https://example.com".into()),
            done,
        },
    };
    for done in [false, true] {
        let refused = channel(&engine, &open.id).await.call(&sign_in(done)).await;
        assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    }
    let mut pane = channel(&engine, &open.id).await;
    let attached = pane
        .call(&Request::BrowserAttach {
            project_root: a.clone(),
            tab_id: Some(mine.id.clone()),
        })
        .await;
    assert!(
        matches!(attached, Response::BrowserAttached { .. }),
        "{attached:?}"
    );
    pane.send(&sign_in(false)).await;
    let refused = loop {
        match pane.next().await.expect("the stream stays open") {
            Response::BrowserTabState { .. } => {}
            reply => break reply,
        }
    };
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    assert!(!mine.info().sign_in);

    // B4: with the tab in the sign-in window, the device can neither act on the page the
    // person is typing in, nor end the sign-in by closing it.
    let window = crate::browser::tab::page_for_test(true);
    mine.begin_sign_in(&a);
    mine.bind(window.clone());
    let on_mine = |op: &str| Request::Browser {
        project_root: a.clone(),
        op: serde_json::from_str(&op.replace("TAB", &mine.id)).unwrap(),
    };
    let close = on_mine(r#"{"action":"close","tab_id":"TAB"}"#);
    let refused = channel(&engine, &open.id).await.call(&close).await;
    assert_eq!(code(&refused), Some("BROWSER_SIGNING_IN"), "{refused:?}");
    for op in [
        on_mine(r#"{"action":"click","tab_id":"TAB","ref":"e1"}"#),
        on_mine(r#"{"action":"type","tab_id":"TAB","text":"x"}"#),
        on_mine(r#"{"action":"navigate","tab_id":"TAB","url":"https://example.com"}"#),
        on_mine(r#"{"action":"eval","tab_id":"TAB","expression":"1"}"#),
        on_mine(r#"{"action":"input","tab_id":"TAB","event":{"kind":"text","text":"x"}}"#),
        close,
    ] {
        pane.send(&op).await;
        let refused = loop {
            match pane.next().await.expect("the stream stays open") {
                Response::BrowserTabState { .. } => {}
                reply => break reply,
            }
        };
        assert_eq!(
            code(&refused),
            Some("BROWSER_SIGNING_IN"),
            "{op:?}: {refused:?}"
        );
    }
    assert!(!mine.is_closed());
    assert!(
        mine.page().is_some_and(|page| Arc::ptr_eq(&page, &window)),
        "still in the window"
    );
}

/// A subscriber that reads nothing while the conversation gets `changes` more
/// entries of `bytes`, with no room in its budget meanwhile if `full`. It ends
/// with the conversation as it is and never misses a change. The revisions
/// jump to the daemon's next range after `jump` changes. Returns how often it
/// was sent the whole conversation again. Nothing is published once it reads.
async fn fall_behind(changes: u64, bytes: usize, full: bool, jump: Option<u64>) -> usize {
    fall_behind_and(changes, bytes, full, jump, false).await
}

/// [`fall_behind`]; or, to `leave`, it ends the stream after ten changes, and
/// what is returned is how many more it was sent all the same.
async fn fall_behind_and(
    changes: u64,
    bytes: usize,
    full: bool,
    jump: Option<u64>,
    leave: bool,
) -> usize {
    use pu_core::conversation::{Conversation, Event, Item, ItemBody, ItemStatus, Thread};
    let message = |id: String, bytes: usize| {
        let body = ItemBody::AssistantMessage {
            text: "x".repeat(bytes),
        };
        Item::new(id, None, ItemStatus::Completed, body)
    };
    let (_mesh, engine, open, _close) = device_session(&["conversation_subscribe"]);
    let project = tempfile::tempdir().unwrap();
    let root = project.path().display().to_string();
    let thread: Thread = serde_json::from_value(serde_json::json!({"driver": "claude"})).unwrap();
    let mut snapshot = Conversation::new("ag-long", thread, Default::default())
        .snapshot()
        .clone();
    snapshot.items = (0..100).map(|n| message(format!("m{n}"), 4_000)).collect();
    let window = jump.map(|jump| {
        let epochs = crate::chat_revision::Epochs::open(&project.path().join("registry")).unwrap();
        let window = epochs.window_after(0).unwrap();
        // Other conversations have the ranges up to the one after the next.
        window.next().unwrap().next().unwrap();
        snapshot.revision = window.last - jump;
        window
    });
    let start = snapshot.revision;
    let launch = crate::chat::fake_launch(std::path::Path::new("/"), "");
    let chat = crate::chat::ChatSession::from_store(
        "ag-long",
        &root,
        launch,
        Some(snapshot.into()),
        None,
        Arc::new(|| {}),
        window,
    );
    engine.add_chat(chat.clone());
    let member = pu_transport::budget::Member::standalone(64 * 1024 * 1024);
    let mut client = serve(&engine, &open.id, conn::channel_for(member.clone()).await);
    let mut batches = pu_core::protocol::Batches::default();
    let subscribe = serde_json::json!({"type": "conversation_subscribe", "agent_id": "ag-long"});
    client
        .send(&serde_json::from_value(subscribe).unwrap())
        .await;

    let first = loop {
        let line = client.next().await.expect("the conversation");
        if let Some(whole) = batches.take(line) {
            break whole;
        }
    };
    let Response::ConversationSubscribed { snapshot, .. } = first else {
        panic!("{first:?}");
    };
    assert_eq!((snapshot.items.len(), snapshot.revision), (100, start));
    let mut items = snapshot.items;
    let taken = full.then(|| member.try_charge(member.free(), false).expect("it is free"));
    for n in 0..changes {
        let item = message(format!("new{n}"), bytes);
        chat.apply_host_events(vec![Event::Item { item }]).await;
    }
    drop(taken);
    if leave {
        for _ in 0..10 {
            client.next().await.expect("a change");
        }
        // The first ends the stream, the second is answered after it.
        client.send(&Request::Health).await;
        client.send(&Request::Health).await;
        let mut sent = 0;
        while let Response::ConversationUpdate { .. } = client.next().await.expect("an answer") {
            sent += 1;
        }
        return sent;
    }
    let end = chat.snapshot().await.revision;
    assert_eq!(end > start + changes, jump.is_some(), "{start} to {end}");
    let (mut again, mut at) = (0, start);
    while at < end {
        match batches.take(client.next().await.expect("the rest")) {
            Some(Response::ConversationUpdate {
                revision, event, ..
            }) => {
                assert_eq!(revision, at + 1, "a change is missing");
                at = revision;
                match *event {
                    Event::Item { item } => items.push(item),
                    other => panic!("{other:?}"),
                }
            }
            Some(Response::ConversationSubscribed { snapshot, .. }) => {
                again += 1;
                at = snapshot.revision;
                items = snapshot.items;
            }
            Some(other) => panic!("{other:?}"),
            None => {}
        }
    }
    assert!(items == chat.snapshot().await.items, "another conversation");
    again
}

/// V7: a subscriber that falls too far behind gets the whole conversation
/// again, in batches on the same channel, and the changes from there on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_fell_behind_should_send_the_conversation_again() {
    // More changes than the conversation keeps.
    assert!(fall_behind(3_000, 200, false, None).await > 0);
}

/// One behind by more than its queue holds (1,024), but by less than the
/// conversation keeps (2,048), gets each change it missed, 64 KiB at a time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_lagged_should_send_every_change_it_missed() {
    assert_eq!(fall_behind(1_500, 200, false, None).await, 0);
}

/// The same for one that had no room for them meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_lagged_without_room_should_send_every_change_it_missed() {
    assert_eq!(fall_behind(1_500, 9_000, true, None).await, 0);
}

/// Long changes, of which one fits in each 64 KiB: it gets the last of them
/// too, without waiting for the conversation to change once more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_lagged_by_long_changes_should_send_them_to_the_last() {
    assert_eq!(fall_behind(1_500, 40_000, true, None).await, 0);
}

/// One far behind can still end the stream: it isn't sent the rest first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_lagged_and_leaves_should_end_the_stream_at_once() {
    let sent = fall_behind_and(1_500, 40_000, true, None, true).await;
    assert!(sent < 100, "{sent} changes sent first");
}

/// Revisions that jump to the daemon's next range while it lags: the changes
/// before the jump are no longer kept, so it gets the whole conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_subscriber_that_lagged_over_a_revision_jump_should_miss_nothing() {
    assert!(fall_behind(1_500, 200, false, Some(700)).await > 0);
}

/// A channel that never asks anything is let go, so it can't keep the room
/// of one that would. One that asked may wait before it asks again.
#[tokio::test(start_paused = true)]
async fn given_a_channel_that_asks_nothing_should_be_closed_after_the_first_line_timeout() {
    let (_mesh, engine, open, _close) = device_session(&[]);
    let mut silent = channel(&engine, &open.id).await;
    let mut asked = channel(&engine, &open.id).await;
    let grants = Request::DeviceGrants { subscribe: false };
    assert!(matches!(
        asked.call(&grants).await,
        Response::DeviceGrants(_)
    ));

    tokio::time::sleep(FIRST_LINE_TIMEOUT + Duration::from_secs(1)).await;

    assert!(silent.next().await.is_none(), "closed");
    assert!(matches!(
        asked.call(&grants).await,
        Response::DeviceGrants(_)
    ));
}

/// SIM-5, SIM-9: a phone with control of project A watches and drives a simulator over its
/// stream, one that may only view only watches, and neither gets at one project B has.
#[tokio::test(flavor = "current_thread")]
async fn given_a_simulator_stream_should_show_and_drive_only_what_the_device_was_granted() {
    use crate::sim::seams::{ScreenEvent, ScreenInput};
    use pu_core::protocol::{SimClosedReason, SimDriver, SimInfo, SimOp, SimPower, SimTouchPhase};
    let mesh = crate::test_helpers::TestMesh::read_only();
    let dir = tempfile::tempdir().unwrap();
    let fake = crate::sim::fakes::Fake::with(&[("Mine", true)]);
    let engine = Arc::new(
        Engine::new()
            .with_push_dir(mesh.home.join("push"))
            .with_sims(fake.manager(dir.path())),
    );
    let mut roots = Vec::new();
    for (name, id) in [("a", "p-a"), ("b", "p-b")] {
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let root = pu_core::canon::canonicalize(&root).unwrap();
        let root = root.to_string_lossy().into_owned();
        engine.set_project_id_for_test(&root, id);
        engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        roots.push(root);
    }
    let (a, b) = (roots[0].clone(), roots[1].clone());
    let mut sessions = Vec::new();
    let mut closers = Vec::new();
    for preset in ["control", "view"] {
        let phone = mesh.member(MemberKind::Device, preset, &[]);
        let ops = pu_core::mesh::policy::presets::ops(preset).unwrap();
        let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
        mesh.grant(&phone, &ops, Some(vec!["p-a".into()]));
        let Principal::Peer(device) = phone else {
            unreachable!()
        };
        let (close, closed) = watch::channel(None);
        closers.push(close);
        let open = engine
            .mesh_device_sessions()
            .open_now(device.cert, closed, 7, here());
        // Held: dropping it ends the session.
        sessions.push(open);
    }
    mesh.install(&engine);
    let (control, view) = (&sessions[0].id, &sessions[1].id);
    let op = |root: &str, caller: Option<&str>, json: &str| Request::Sim {
        project_root: root.into(),
        caller: caller.map(str::to_owned),
        op: serde_json::from_str::<SimOp>(json).unwrap(),
    };
    let open = r#"{"action":"open"}"#;

    // Opening is driving. An agent the daemon does not run in A is nobody there.
    let refused = channel(&engine, view).await.call(&op(&a, None, open)).await;
    assert_eq!(code(&refused), Some(NOT_GRANTED));
    let mut phone = channel(&engine, control).await;
    let refused = phone.call(&op(&b, None, open)).await;
    assert_eq!(code(&refused), Some(NOT_GRANTED));
    let refused = phone.call(&op(&a, Some("ag-other"), open)).await;
    assert_eq!(code(&refused), Some("SIM_NOT_YOUR_AGENT"));
    let Response::Sim { sim } = phone.call(&op(&a, None, open)).await else {
        panic!()
    };
    assert_eq!(sim.power, SimPower::On);

    // Through a link: the project is the same one.
    let link = dir.path().join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let shown_from = if cfg!(unix) {
        link.to_str().unwrap()
    } else {
        &a
    };
    let attach = |sim_id: &str| Request::SimAttach {
        project_root: shown_from.into(),
        sim_id: sim_id.into(),
    };
    // The person's own is not there for it.
    let refused = phone.call(&attach("ios:Mine")).await;
    assert_eq!(code(&refused), Some("SIM_NOT_FOUND"));

    async fn frame(client: &mut Client) -> (u64, String) {
        loop {
            match client.next().await.expect("a stream") {
                Response::SimFrame { seq, data, .. } => return (seq, data),
                Response::SimState { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }
    async fn state(client: &mut Client, wanted: impl Fn(&SimInfo) -> bool) {
        loop {
            match client.next().await.expect("a stream") {
                Response::SimState { sim } if wanted(&sim) => return,
                Response::SimState { .. } | Response::SimFrame { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }
    let mut watcher = channel(&engine, view).await;
    for client in [&mut phone, &mut watcher] {
        let attached = client.call(&attach(&sim.sim_id)).await;
        assert!(matches!(attached, Response::SimAttached { .. }));
        state(client, |sim| sim.viewers > 0).await;
    }
    state(&mut phone, |sim| sim.viewers == 2).await;

    // Two undrawn frames at most, then the newest.
    fake.picture("one");
    assert_eq!(frame(&mut phone).await, (1, "one".into()));
    fake.picture("two");
    assert_eq!(frame(&mut phone).await.1, "two");
    for late in ["three", "four", "five"] {
        fake.picture(late);
    }
    let ack = |seq: u64| {
        op(
            &a,
            None,
            &format!(r#"{{"action":"frame_ack","seq":{seq}}}"#),
        )
    };
    phone.send(&ack(2)).await;
    assert_eq!(frame(&mut phone).await, (5, "five".into()));

    // The phone's finger takes over; the watcher's does nothing.
    let touch = |phase: &str| {
        let event = format!(r#"{{"kind":"touch","phase":"{phase}","x":0.5,"y":0.25}}"#);
        op(
            &a,
            None,
            &format!(r#"{{"action":"input","event":{event}}}"#),
        )
    };
    watcher.send(&touch("begin")).await;
    let refused = loop {
        match watcher.next().await.expect("the stream stays open") {
            Response::SimFrame { .. } | Response::SimState { .. } => {}
            answer => break answer,
        }
    };
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    assert!(fake.touches().is_empty());
    phone.send(&touch("begin")).await;
    state(&mut watcher, |sim| sim.driver == SimDriver::Human).await;
    assert_eq!(fake.touches(), [(SimTouchPhase::Begin, (0.5, 0.25))]);

    // Text that does not arrive is told to the pane that sent it.
    let text = r#"{"action":"input","event":{"kind":"text","text":"é"}}"#;
    phone.send(&op(&a, None, text)).await;
    let sent = || {
        let inputs = fake.inputs.lock().unwrap();
        inputs
            .iter()
            .any(|input| matches!(input, ScreenInput::Text(_)))
    };
    while !sent() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    fake.emit(ScreenEvent::NotTyped("no clipboard".into()));
    let failed = loop {
        match phone.next().await.expect("the stream stays open") {
            Response::SimFrame { .. } | Response::SimState { .. } => {}
            answer => break answer,
        }
    };
    assert_eq!(code(&failed), Some("SIM_FAILED"), "{failed:?}");

    // The state comes before the answer to anything sent with the attach.
    let elsewhere = r#"{"action":"snapshot","sim_id":"ios:Mine"}"#;
    for _ in 0..20 {
        let mut early = channel(&engine, control).await;
        early.send(&attach(&sim.sim_id)).await;
        early.send(&op(&a, None, elsewhere)).await;
        let first = early.next().await.unwrap();
        assert!(matches!(first, Response::SimAttached { .. }), "{first:?}");
        let second = early.next().await.unwrap();
        assert!(matches!(second, Response::SimState { .. }), "{second:?}");
    }

    // Another simulator is not this stream's.
    let other = r#"{"action":"snapshot","sim_id":"ios:Mine"}"#;
    phone.send(&op(&a, None, other)).await;
    let refused = loop {
        match phone.next().await.expect("the stream stays open") {
            Response::SimFrame { .. } | Response::SimState { .. } => {}
            answer => break answer,
        }
    };
    assert_eq!(code(&refused), Some("SIM_OTHER"));

    // The phone leaving lifts its finger. The other pane still shows it, so the person keeps
    // it until they hand it back.
    drop(phone);
    state(&mut watcher, |sim| sim.viewers == 1).await;
    assert_eq!(fake.touches().last().unwrap().0, SimTouchPhase::End);
    let hand_back = format!(
        r#"{{"action":"control","driver":"agent","sim_id":"{}"}}"#,
        sim.sim_id
    );
    engine.handle_request(op(&a, None, &hand_back)).await;
    state(&mut watcher, |sim| sim.driver == SimDriver::Agent).await;
    // A's own agent takes it and lets it go: the watcher stays.
    for (json, claimed) in [(open, true), (r#"{"action":"close"}"#, false)] {
        engine.handle_request(op(&a, Some("ag-own"), json)).await;
        state(&mut watcher, |sim| sim.claim.is_some() == claimed).await;
    }
    // B's agent then ends the watching, without saying who it is.
    let taken = engine.handle_request(op(&b, Some("ag-secret"), open)).await;
    assert!(matches!(taken, Response::Sim { .. }), "{taken:?}");
    let closed = loop {
        match watcher.next().await.expect("why it ended") {
            Response::SimFrame { .. } => {}
            Response::SimState { sim } => {
                let claim = sim.claim.map(|claim| (claim.agent_id, claim.project_root));
                assert!(matches!(claim, None | Some((None, None))), "{claim:?}");
            }
            closed => break closed,
        }
    };
    let Response::SimClosed {
        reason, message, ..
    } = closed
    else {
        panic!("{closed:?}")
    };
    assert_eq!(reason, SimClosedReason::InUse);
    assert!(!message.contains("ag-secret") && !message.contains(&b));
}

/// A status too large to send ends the stream with an error, and then the connection: one left
/// open would look like a stream with nothing new to say.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_status_too_large_to_send_should_close_the_connection_after_the_error() {
    let (_mesh, engine, open, _close) = device_session(&["subscribe_status"]);
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().canonicalize().unwrap().display().to_string();
    let init = Request::Init {
        project_root: project_root.clone(),
    };
    engine.handle_request(init).await;
    pu_core::manifest::update_manifest(project.path(), |mut manifest| {
        let agent = serde_json::json!({
            "id": "ag-long", "name": "x".repeat(4 * 1024 * 1024), "agentType": "claude",
            "status": "running", "startedAt": "2026-01-01T00:00:00Z",
        });
        manifest
            .agents
            .insert("ag-long".into(), serde_json::from_value(agent).unwrap());
        manifest
    })
    .unwrap();
    let member = pu_transport::budget::Member::standalone(8 * 1024 * 1024);
    let mut client = serve(&engine, &open.id, conn::channel_for(member).await);

    let subscribed = client
        .call(&Request::SubscribeStatus { project_root })
        .await;
    assert!(
        matches!(subscribed, Response::StatusSubscribed),
        "{subscribed:?}"
    );
    let refused = client.next().await.expect("the error");
    assert_eq!(code(&refused), Some("REPLY_TOO_LARGE"));
    assert!(client.next().await.is_none(), "the connection stays open");
}

/// Only a computer may say which of its agents a request is for: a device
/// has none, and what it wraps doesn't run.
#[tokio::test(flavor = "current_thread")]
async fn given_a_device_that_speaks_for_an_agent_should_refuse_it() {
    let (_mesh, engine, open, _close) = device_session(&["push_register"]);
    let mut client = channel(&engine, &open.id).await;
    let inner = Request::CheckGrant {
        op: "push_register".into(),
        project_id: None,
        any_project: false,
    };
    let within = Request::Within {
        access: pu_core::roles::Access::default(),
        agent: None,
        approved: vec!["anything".into()],
        person: true,
        asks: true,
        plans: true,
        signs: false,
        job: None,
        request: Box::new(inner.clone()),
    };
    let refused = client.call(&within).await;
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    let granted = client.call(&inner).await;
    assert!(matches!(granted, Response::Ok), "{granted:?}");
}

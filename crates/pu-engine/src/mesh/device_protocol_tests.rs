//! C1, C2.1: a device's `pu-device/2` session carries the daemon's own
//! protocol, one daemon connection per mux channel, every request and
//! stream frame authorized as the device. These drive a real device over
//! TLS and the MACH-013 mux, with no bridge anywhere.

use super::*;
use crate::principal::NOT_GRANTED;
use pu_core::protocol::{
    ConversationAccess, DeviceAccess, PROTOCOL_VERSION, PushDeviceRegistration, Request, Response,
};
use pu_transport::mux::{ClientConfig, MuxClient, MuxReader, MuxWriter};

/// A phone on `pu-device/2`: its mux, from which it opens channels.
struct Phone {
    mux: MuxClient,
}

/// One channel: one daemon connection.
struct Channel {
    read: BufReader<MuxReader>,
    write: MuxWriter,
}

impl Phone {
    async fn dial(a: &MeshComputer, address: SocketAddr, device: &Credentials) -> Self {
        let tls = connect(a, address, device, crate::mesh::ALPN_DEVICE_PROTOCOL)
            .await
            .unwrap();
        let (read, write) = tokio::io::split(tls);
        let mux = MuxClient::handshake(read, write, ClientConfig::default())
            .await
            .unwrap();
        Self { mux }
    }

    async fn channel(&self) -> Channel {
        let (read, write) = self.mux.open().await.unwrap();
        Channel {
            read: BufReader::new(read),
            write,
        }
    }

    /// One request on a channel of its own.
    async fn call(&self, request: &Request) -> Response {
        self.channel().await.call(request).await
    }
}

impl Channel {
    async fn send(&mut self, request: &Request) {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
    }

    /// The next line, or `None` once the daemon closed the channel.
    async fn next(&mut self) -> Option<Response> {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(5), self.read.read_line(&mut line))
            .await
            .expect("an answer or a close")
            .unwrap_or(0);
        (read > 0).then(|| serde_json::from_str(&line).unwrap())
    }

    /// The next line that isn't terminal output.
    async fn next_not_output(&mut self) -> Option<Response> {
        loop {
            match self.next().await? {
                Response::Output { .. } => {}
                other => return Some(other),
            }
        }
    }

    /// The next line that isn't terminal output or a size.
    async fn next_not_screen(&mut self) -> Option<Response> {
        loop {
            match self.next_not_output().await? {
                Response::PtySize { .. } => {}
                other => return Some(other),
            }
        }
    }

    async fn call(&mut self, request: &Request) -> Response {
        self.send(request).await;
        self.next().await.expect("an answer")
    }
}

fn code(response: &Response) -> Option<&str> {
    match response {
        Response::Error { code, .. } => Some(code),
        _ => None,
    }
}

/// Grant `device` `ops` on `a` (adding to what it holds), in force at once.
fn grant(a: &MeshComputer, device: &Credentials, ops: &[&str]) {
    a.store
        .grant(
            pu_core::mesh::policy::Grant {
                from: device.member_id.clone(),
                to: a.member_id.clone(),
                ops: ops.iter().map(|op| op.to_string()).collect(),
                projects: None,
                expires_at: None,
            },
            unix_now(),
        )
        .unwrap();
    a.engine.invalidate_mesh_edge();
}

fn hello() -> Request {
    Request::DeviceHello {
        protocol_version: PROTOCOL_VERSION,
    }
}

fn grants_once() -> Request {
    Request::DeviceGrants { subscribe: false }
}

fn report(response: Response) -> pu_core::protocol::DeviceGrantsReport {
    match response {
        Response::DeviceGrants(report) => report,
        other => panic!("{other:?}"),
    }
}

/// A registered project with a terminal agent running `command` in it.
async fn spawn_terminal(a: &MeshComputer, command: &str) -> (tempfile::TempDir, String) {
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
                "prompt": "", "root": true, "command": command,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    (dir, agent_id)
}

fn push_registration(device_id: String) -> PushDeviceRegistration {
    crate::push::registry::tests::registration(&device_id)
}

/// C1: `pu-device/2` needs no bridge; `DeviceHello` names the session as
/// this machine holds it.
#[tokio::test]
async fn given_pu_device_2_should_serve_the_daemon_protocol_with_no_bridge() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;

    let answer = phone.call(&hello()).await;

    let Response::DeviceHello(hello) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(hello.member_id, device.member_id);
    assert_eq!(hello.machine, a.member_id);
    assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
    assert!(
        a.engine
            .mesh_device_sessions()
            .get(&hello.session)
            .is_some()
    );
    let audit = audit_lines(&a, |text| text.contains("alpn=pu-device/2")).await;
    assert!(audit.contains("alpn=pu-device/2 outcome=ok"), "{audit}");
}

/// Approval point 4: another protocol version is a typed error the phone
/// can show as "update PurePoint", never a decode failure.
#[tokio::test]
async fn given_another_protocol_version_should_answer_protocol_mismatch() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;

    let answer = phone
        .call(&Request::DeviceHello {
            protocol_version: PROTOCOL_VERSION + 1,
        })
        .await;

    assert_eq!(code(&answer), Some("PROTOCOL_MISMATCH"));
    let Response::Error { message, .. } = answer else {
        unreachable!()
    };
    assert!(message.contains("update PurePoint"), "{message}");
}

/// Ruling 21 holds on `pu-device/2`: a computer's certificate fails the
/// handshake.
#[tokio::test]
async fn given_a_computer_certificate_on_pu_device_2_should_fail_the_handshake() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let computer = computer_of(&a);

    let tls = connect(&a, address, &computer, crate::mesh::ALPN_DEVICE_PROTOCOL).await;

    let failed = match tls {
        Err(_) => true,
        Ok(mut tls) => read_all(&mut tls)
            .await
            .map_or(true, |bytes| bytes.is_empty()),
    };
    assert!(failed, "a computer got a device session");
}

/// C2.1 `DeviceGrants`: the report follows the grants, and a subscription
/// gets a new one when they change. The policy and presence answer
/// whatever the grants.
#[tokio::test]
async fn given_grants_changing_should_report_them_and_tell_the_subscription() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;

    let nothing = report(phone.call(&grants_once()).await);
    let policy = phone.call(&Request::MeshPolicyGet).await;
    let presence = phone.call(&Request::MeshPresence).await;
    let mut subscription = phone.channel().await;
    subscription
        .send(&Request::DeviceGrants { subscribe: true })
        .await;
    let first = report(subscription.next().await.unwrap());
    grant(&a, &device, &["attach"]);
    let view = report(subscription.next().await.unwrap());
    grant(
        &a,
        &device,
        &["input", "create_worktree", "machine_home", "push_register"],
    );
    let control = report(subscription.next().await.unwrap());

    assert_eq!(nothing.terminals, DeviceAccess::Off);
    assert!(!nothing.push && !nothing.machine_home && !nothing.workspace_management);
    assert!(
        matches!(policy, Response::MeshPolicyResult { .. }),
        "{policy:?}"
    );
    assert_ne!(code(&presence), Some(NOT_GRANTED), "{presence:?}");
    assert_eq!(first, nothing);
    assert_eq!(view.terminals, DeviceAccess::View);
    assert_eq!(view.machine_terminals, DeviceAccess::View);
    assert_eq!(view.conversations, ConversationAccess::Read);
    assert_eq!(control.terminals, DeviceAccess::Control);
    assert!(control.workspace_management && control.machine_home && control.push);
}

/// Every request is authorized as the device: refused without its grant,
/// run with it (the tree, conversations, the browser, workspaces).
#[tokio::test]
async fn given_requests_should_authorize_each_against_the_devices_grants() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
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
    let requests: Vec<(&str, Request)> = vec![
        (
            "status",
            Request::Status {
                project_root: root.clone(),
                agent_id: None,
            },
        ),
        (
            "conversation_get",
            serde_json::from_value(serde_json::json!({
                "type": "conversation_get", "agent_id": "ag-none",
            }))
            .unwrap(),
        ),
        (
            "browser_attach",
            serde_json::from_value(serde_json::json!({
                "type": "browser_attach", "project_root": root, "tab_id": "t-none",
            }))
            .unwrap(),
        ),
        (
            "kill",
            Request::Kill {
                project_root: root.clone(),
                target: pu_core::protocol::KillTarget::All,
                exclude: Vec::new(),
            },
        ),
    ];

    for (op, request) in &requests {
        let refused = phone.call(request).await;
        assert_eq!(code(&refused), Some(NOT_GRANTED), "{op}: {refused:?}");
    }
    grant(
        &a,
        &device,
        &["status", "conversation_get", "browser_attach", "kill"],
    );
    for (op, request) in &requests {
        let allowed = phone.call(request).await;
        assert_ne!(code(&allowed), Some(NOT_GRANTED), "{op}: {allowed:?}");
    }
    let admin = phone.call(&Request::Shutdown).await;
    assert_eq!(code(&admin), Some(NOT_GRANTED));
}

/// A terminal as the phone uses it: attach with a snapshot, then input and
/// a size claim as frames on the stream, each frame authorized on its own
/// (View watches but can't type), and the device's client ID its own.
#[cfg(unix)]
#[tokio::test]
async fn given_an_attach_stream_should_authorize_every_frame_and_own_the_client_id() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let (_dir, agent) = spawn_terminal(&a, "/bin/cat").await;
    grant(&a, &device, &["attach"]);
    let attach = Request::Attach {
        agent_id: agent.clone(),
        replay: Some(pu_core::protocol::Replay::Snapshot),
        client_id: Some("tab-1".into()),
    };
    let typing = Request::Input {
        agent_id: agent.clone(),
        data: b"secret-typed\n".to_vec(),
        submit: false,
        cancel_on_disconnect: false,
    };

    // View: the stream opens, typing on it is refused and it stays open.
    let mut viewing = phone.channel().await;
    let ready = viewing.call(&attach).await;
    viewing.send(&typing).await;
    let refused = viewing.next_not_screen().await;
    // Control: typing reaches the agent, a size claim is the device's own.
    grant(&a, &device, &["input", "claim_size"]);
    let mut driving = phone.channel().await;
    let ready_again = driving.call(&attach).await;
    driving
        .send(&Request::ClaimSize {
            cols: 100,
            rows: 30,
        })
        .await;
    let claimed = loop {
        if let Response::PtySize {
            owner_client_id: Some(owner),
            cols: 100,
            ..
        } = driving.next_not_output().await.unwrap()
        {
            break owner;
        }
    };
    driving
        .send(&Request::Input {
            agent_id: agent.clone(),
            data: b"hello-typed\n".to_vec(),
            submit: false,
            cancel_on_disconnect: false,
        })
        .await;
    let mut echoed = String::new();
    while !echoed.contains("hello-typed") {
        if let Some(Response::Output { data, .. }) = driving.next().await {
            echoed.push_str(&String::from_utf8_lossy(&data));
        }
    }

    assert!(matches!(ready, Response::AttachReady { .. }), "{ready:?}");
    assert!(
        matches!(refused, Some(Response::Error { ref code, .. }) if code == NOT_GRANTED),
        "{refused:?}"
    );
    assert!(matches!(ready_again, Response::AttachReady { .. }));
    assert_eq!(claimed, format!("{}:tab-1", device.member_id));
    assert!(!echoed.contains("secret-typed"), "{echoed}");
}

/// Approval point 5: a device registers and removes push only as
/// `phone-<its member ID>`, and only with `push_register`.
#[tokio::test]
async fn given_push_registration_should_take_only_the_devices_own_id() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let own = crate::principal::device_push_id(&device.member_id);
    let register = |device_id: String| Request::PushRegister {
        device: push_registration(device_id),
    };

    let ungranted = phone.call(&register(own.clone())).await;
    grant(&a, &device, &["push_register"]);
    let other = phone.call(&register("phone-d-someoneelse".into())).await;
    let mine = phone.call(&register(own.clone())).await;
    let remove_other = phone
        .call(&Request::PushUnregister {
            device_id: "phone-d-someoneelse".into(),
        })
        .await;
    let remove_mine = phone
        .call(&Request::PushUnregister { device_id: own })
        .await;

    assert_eq!(code(&ungranted), Some(NOT_GRANTED), "{ungranted:?}");
    assert_eq!(code(&other), Some(NOT_GRANTED), "{other:?}");
    assert!(matches!(mine, Response::PushDevices { .. }), "{mine:?}");
    assert_eq!(code(&remove_other), Some(NOT_GRANTED), "{remove_other:?}");
    assert!(
        matches!(remove_mine, Response::PushDevices { .. }),
        "{remove_mine:?}"
    );
}

/// MESH-AGG on `pu-device/2`: a device reaches another machine with
/// `MeshPeerCall`, relayed as `AsDevice`, so that machine authorizes the
/// device (and this machine) itself. One hop, operations only.
#[tokio::test]
async fn given_a_peer_call_should_relay_it_for_the_device() {
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let (_listener, address) = listen(&a).await;
    let (_b_listener, b_address) = listen(&b).await;
    let device = device_of(&a, "phone");
    b.learn(&a).await;
    a.engine
        .handle_request(Request::MeshPeerAdd {
            member: b.member_id.clone(),
            address: b_address.to_string(),
        })
        .await;
    let phone = Phone::dial(&a, address, &device).await;
    let call = |request: Request| Request::MeshPeerCall {
        member: b.member_id.clone(),
        request: Box::new(request),
    };

    let hello_there = phone.call(&call(hello())).await;
    let nested = phone.call(&call(call(grants_once()))).await;
    let grants_there = report(phone.call(&call(grants_once())).await);
    let refused_there = phone.call(&call(Request::Health)).await;
    // The device's grant on b, which a learns too.
    let envelope = a
        .store
        .grant(
            pu_core::mesh::policy::Grant {
                from: device.member_id.clone(),
                to: b.member_id.clone(),
                ops: vec!["health".into(), "attach".into()],
                projects: None,
                expires_at: None,
            },
            unix_now(),
        )
        .unwrap();
    a.engine.invalidate_mesh_edge();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
    let health = phone.call(&call(Request::Health)).await;
    let granted_there = report(phone.call(&call(grants_once())).await);

    assert_eq!(code(&hello_there), Some(NOT_GRANTED), "{hello_there:?}");
    assert_eq!(code(&nested), Some(NOT_GRANTED), "{nested:?}");
    assert_eq!(grants_there.terminals, DeviceAccess::Off);
    // Refused by b, for the device: b's own refusal names b.
    assert_eq!(code(&refused_there), Some(NOT_GRANTED), "{refused_there:?}");
    let Response::Error { detail, .. } = &refused_there else {
        unreachable!()
    };
    assert_eq!(
        detail.as_ref().and_then(|d| d.member_id.as_deref()),
        Some(b.member_id.as_str())
    );
    assert!(
        matches!(health, Response::HealthReport { .. }),
        "{health:?}"
    );
    assert_eq!(granted_there.terminals, DeviceAccess::View);
}

/// Revoking the device mid-stream ends every channel, streams and idle ones
/// alike, each with one last `REVOKED` line, then the session.
#[cfg(unix)]
#[tokio::test]
async fn given_a_revocation_mid_stream_should_end_every_channel_with_revoked() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    grant(&a, &device, &["attach"]);
    let phone = Phone::dial(&a, address, &device).await;
    let (_dir, agent) = spawn_terminal(&a, "/bin/cat").await;
    let mut attached = phone.channel().await;
    let ready = attached
        .call(&Request::Attach {
            agent_id: agent,
            replay: None,
            client_id: None,
        })
        .await;
    let mut subscribed = phone.channel().await;
    subscribed
        .send(&Request::DeviceGrants { subscribe: true })
        .await;
    subscribed.next().await.unwrap();
    let mut idle = phone.channel().await;
    assert!(matches!(
        idle.call(&hello()).await,
        Response::DeviceHello(_)
    ));
    assert!(matches!(ready, Response::AttachReady { .. }), "{ready:?}");

    a.engine.revoke_now(&device.member_id);

    for (name, channel) in [
        ("attach", &mut attached),
        ("grants", &mut subscribed),
        ("idle", &mut idle),
    ] {
        let last = channel.next_not_output().await;
        assert_eq!(
            last.as_ref().and_then(code),
            Some(crate::engine_state::codes::REVOKED),
            "{name}: {last:?}"
        );
        assert!(channel.next().await.is_none(), "{name} stays open");
    }
    tokio::time::timeout(Duration::from_secs(5), phone.mux.closed())
        .await
        .expect("the session ends");
}

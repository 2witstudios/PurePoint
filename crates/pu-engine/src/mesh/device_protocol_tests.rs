//! C1, C2.1: a device's `pu-device/3` session carries the daemon's own
//! protocol, one daemon connection per mux channel, every request and
//! stream frame authorized as the device. These drive a real device over
//! TLS and the MACH-013 mux.

use super::*;
use crate::principal::NOT_GRANTED;
use pu_core::protocol::{
    ConversationAccess, DeviceAccess, PROTOCOL_VERSION, PushDeviceRegistration, Request, Response,
};
use pu_transport::mux::{ClientConfig, MuxClient, MuxReader, MuxWriter};

/// A phone on `pu-device/3`: its mux, from which it opens channels.
pub(super) struct Phone {
    mux: MuxClient,
}

/// One channel: one daemon connection.
struct Channel {
    read: BufReader<MuxReader>,
    write: MuxWriter,
}

impl Phone {
    pub(super) async fn dial(a: &MeshComputer, address: SocketAddr, device: &Credentials) -> Self {
        let tls = connect(a, address, device, crate::mesh::ALPN_DEVICE)
            .await
            .unwrap();
        Self::over(tls).await
    }

    /// The mux over a session's `tls`, past any proof.
    pub(super) async fn over(tls: Tls) -> Self {
        let (read, write) = tokio::io::split(tls);
        let mux = MuxClient::handshake(read, write, ClientConfig::default())
            .await
            .unwrap();
        Self { mux }
    }

    /// Its session's ID, as `DeviceHello` names it.
    pub(super) async fn session(&self) -> String {
        match self.call(&hello()).await {
            Response::DeviceHello(hello) => hello.session,
            other => panic!("{other:?}"),
        }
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
    #[cfg(unix)]
    async fn next_not_output(&mut self) -> Option<Response> {
        loop {
            match self.next().await? {
                Response::Output { .. } => {}
                other => return Some(other),
            }
        }
    }

    /// The next line that isn't terminal output or a size.
    #[cfg(unix)]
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
pub(super) fn grant(a: &MeshComputer, device: &Credentials, ops: &[&str]) {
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
#[cfg(unix)]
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

/// C1: `DeviceHello` names the session as
/// this machine holds it.
#[tokio::test]
async fn given_pu_device_2_should_serve_the_daemon_protocol() {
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
    let audit = audit_lines(&a, |text| text.contains("alpn=pu-device/3")).await;
    assert!(audit.contains("alpn=pu-device/3 outcome=ok"), "{audit}");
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
    assert!(!control.update, "only `daemon_update` by name allows it");
    let ask = Request::DaemonUpdateStatus;
    let refused = phone.call(&ask).await;
    assert_eq!(code(&refused), Some(NOT_GRANTED), "{refused:?}");
    let update = phone.call(&Request::DaemonUpdate { version: None }).await;
    assert_eq!(code(&update), Some(NOT_GRANTED), "{update:?}");
    grant(&a, &device, &["daemon_update"]);
    assert!(report(phone.call(&grants_once()).await).update);
    let allowed = phone.call(&ask).await;
    assert!(
        matches!(allowed, Response::UpdateStatus { update: None, .. }),
        "{allowed:?}"
    );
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
/// `device-<its member ID>` (V3.1), and only with `push_register`.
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
    let other = phone.call(&register("device-d-someoneelse".into())).await;
    let former = phone
        .call(&register(format!("phone-{}", device.member_id)))
        .await;
    let mine = phone.call(&register(own.clone())).await;
    let remove_other = phone
        .call(&Request::PushUnregister {
            device_id: "device-d-someoneelse".into(),
        })
        .await;
    let remove_mine = phone
        .call(&Request::PushUnregister { device_id: own })
        .await;

    assert_eq!(code(&ungranted), Some(NOT_GRANTED), "{ungranted:?}");
    assert_eq!(code(&other), Some(NOT_GRANTED), "{other:?}");
    assert_eq!(code(&former), Some(NOT_GRANTED), "{former:?}");
    assert!(matches!(mine, Response::PushDevices { .. }), "{mine:?}");
    assert_eq!(code(&remove_other), Some(NOT_GRANTED), "{remove_other:?}");
    assert!(
        matches!(remove_mine, Response::PushDevices { .. }),
        "{remove_mine:?}"
    );
}

/// C2.3: with its grant withdrawn, a device can't register but still
/// removes its own registration, again when it is already gone, and hears of
/// no one else's.
#[tokio::test]
async fn given_a_withdrawn_push_grant_should_still_let_the_device_unregister() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    grant(&a, &device, &["push_register"]);
    let phone = Phone::dial(&a, address, &device).await;
    let own = crate::principal::device_push_id(&device.member_id);
    let register = Request::PushRegister {
        device: push_registration(own.clone()),
    };
    let unregister = |device_id: &str| Request::PushUnregister {
        device_id: device_id.into(),
    };
    let local = a
        .engine
        .handle_request(Request::PushRegister {
            device: push_registration("local-0001".into()),
        })
        .await;
    let registered = phone.call(&register).await;
    a.store
        .ungrant(&device.member_id, &a.member_id, None, None, unix_now())
        .unwrap();
    a.engine.invalidate_mesh_edge();

    let again = phone.call(&register).await;
    let other = phone.call(&unregister("local-0001")).await;
    let removed = phone.call(&unregister(&own)).await;
    let already = phone.call(&unregister(&own)).await;

    assert!(matches!(local, Response::PushDevices { .. }), "{local:?}");
    // Registering names no one else's either.
    let Response::PushDevices { devices } = registered else {
        panic!("{registered:?}")
    };
    let told: Vec<_> = devices.iter().map(|d| d.device_id.as_str()).collect();
    assert_eq!(told, [own.as_str()]);
    assert_eq!(code(&again), Some(NOT_GRANTED), "{again:?}");
    assert_eq!(code(&other), Some(NOT_GRANTED), "{other:?}");
    for answer in [removed, already] {
        assert!(
            matches!(&answer, Response::PushDevices { devices } if devices.is_empty()),
            "{answer:?}"
        );
    }
    let Response::PushDevices { devices } = a.engine.handle_request(Request::PushDevices).await
    else {
        panic!("no devices")
    };
    let left: Vec<_> = devices.iter().map(|d| d.device_id.as_str()).collect();
    assert_eq!(left, ["local-0001"]);
}

/// MESH-AGG on `pu-device/3`: a device reaches another machine with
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

/// Whether everything held for the device is given back within `wait`: no
/// channel task of it is left anywhere.
async fn all_given_back(a: &MeshComputer, member_id: &str, wait: Duration) -> bool {
    let until = tokio::time::Instant::now() + wait;
    let account = a.engine.mesh_budget().member(member_id);
    while account.used() != 0 {
        if tokio::time::Instant::now() > until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// MAJOR 1 (C2.1): a channel's last line carries why the session ended,
/// here the certificate's expiry, not `REVOKED`.
#[tokio::test]
async fn given_the_certificate_expiring_should_end_every_channel_with_cert_expired() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    crate::mesh::device::EXPIRING
        .lock()
        .unwrap()
        .push((device.member_id.clone(), Duration::from_millis(1500)));
    let phone = Phone::dial(&a, address, &device).await;
    let mut channel = phone.channel().await;
    let hello = channel.call(&hello()).await;

    let last = channel.next().await;

    assert!(matches!(hello, Response::DeviceHello(_)), "{hello:?}");
    assert_eq!(
        last.as_ref().and_then(code),
        Some(crate::engine_state::codes::CERT_EXPIRED),
        "{last:?}"
    );
    assert!(channel.next().await.is_none());
    tokio::time::timeout(Duration::from_secs(5), phone.mux.closed())
        .await
        .expect("the session ends");
}

/// MAJOR 1 and 2: the machine shutting down ends the session with
/// `SHUTDOWN` on each channel that can still take a line; a channel the
/// phone gives no credit (a terminal it stopped reading) can't stall the
/// close: within the grace its task is aborted. No channel opens while the
/// session closes, and no channel task of the device is left.
#[cfg(unix)]
#[tokio::test]
async fn given_shutdown_with_a_channel_out_of_credit_should_say_shutdown_and_leave_no_task() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    grant(&a, &device, &["attach"]);
    let phone = Phone::dial(&a, address, &device).await;
    let (_dir, agent) = spawn_terminal(&a, "/usr/bin/yes").await;
    let mut flooded = phone.channel().await;
    flooded
        .send(&Request::Attach {
            agent_id: agent,
            replay: None,
            client_id: None,
        })
        .await;
    let mut idle = phone.channel().await;
    assert!(matches!(
        idle.call(&hello()).await,
        Response::DeviceHello(_)
    ));
    // The phone reads nothing more of the terminal: its window runs out.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let held = a.engine.mesh_budget().member(&device.member_id).used();

    a.engine.mesh_sessions().close_all("SHUTDOWN");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let during = phone.mux.open().await;
    let last = idle.next().await;

    let channel = pu_transport::mux::CHANNEL_COST + pu_transport::mux::FLOOR_WINDOW;
    assert!(held >= 2 * channel, "the two channels are charged: {held}");
    assert!(
        matches!(during, Err(pu_transport::mux::OpenError::Refused(_))),
        "{:?}",
        during.err()
    );
    assert_eq!(last.as_ref().and_then(code), Some("SHUTDOWN"), "{last:?}");
    assert!(idle.next().await.is_none());
    tokio::time::timeout(Duration::from_secs(5), phone.mux.closed())
        .await
        .expect("the session ends");
    assert!(
        all_given_back(&a, &device.member_id, Duration::from_secs(3)).await,
        "a channel task of the device was left"
    );
    drop(flooded);
}

/// V7: every session of a device is charged to one account. Channels on
/// which nothing was authorized yet fit in a small part of it together: one
/// past that waits, on either session, until another ends, and a channel with
/// an authorized request takes none of it.
#[tokio::test]
async fn given_two_sessions_of_one_device_should_share_its_budget() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    grant(&a, &device, &["health"]);
    let first = Phone::dial(&a, address, &device).await;
    let second = Phone::dial(&a, address, &device).await;
    let mut granted = first.channel().await;
    granted.call(&Request::Health).await;
    let account = a.engine.mesh_budget().member(&device.member_id);
    let channel = pu_transport::mux::CHANNEL_COST + pu_transport::mux::FLOOR_WINDOW;
    let unproven = a.engine.mesh_budget().limits().unproven;
    let _taken = account
        .try_charge(unproven - channel, true)
        .expect("the granted channel takes nothing of it");

    let held = second.channel().await;
    let over_first = tokio::time::timeout(Duration::from_millis(200), first.mux.open()).await;
    let over_second = tokio::time::timeout(Duration::from_millis(200), second.mux.open()).await;
    drop(held);
    let again = tokio::time::timeout(Duration::from_secs(5), first.mux.open()).await;

    assert!(over_first.is_err() && over_second.is_err());
    assert!(matches!(again, Ok(Ok(_))), "a channel's end makes room");
    assert!(matches!(
        granted.call(&Request::Health).await,
        Response::HealthReport { .. }
    ));
}

/// V7: a channel whose server ended while its last answers wait for the
/// device's window stays charged to the device, or a device could leave
/// any number of them behind. It loses nothing: the device reads every
/// answer and then the end, or closes it, and either gives the charge back.
#[tokio::test]
async fn given_a_channel_whose_server_ended_out_of_credit_should_keep_its_charge() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let answer = serde_json::to_vec(&phone.call(&Request::MeshPolicyGet).await).unwrap();
    assert!(all_given_back(&a, &device.member_id, Duration::from_secs(5)).await);
    // One answer past the window, which the mux keeps for the channel.
    let window = pu_transport::mux::FLOOR_WINDOW;
    let answers = window / (answer.len() + 1) + 1;

    let mut read = phone.channel().await;
    let mut left = phone.channel().await;
    for channel in [&mut read, &mut left] {
        for _ in 0..answers {
            channel.send(&Request::MeshPolicyGet).await;
        }
        channel.write.write_all(b"\xff\xfe\n").await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let both = a.engine.mesh_budget().member(&device.member_id).used();
    let mut got = 0;
    while read.next().await.is_some() {
        got += 1;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let one = a.engine.mesh_budget().member(&device.member_id).used();
    drop(left);

    let channel = pu_transport::mux::CHANNEL_COST + window;
    assert!(both >= 2 * channel, "the mux still holds both: {both}");
    assert_eq!(got, answers, "every answer, then the end");
    assert!(one >= channel && one < both, "one was given back: {one}");
    assert!(
        all_given_back(&a, &device.member_id, Duration::from_secs(5)).await,
        "the device closing it gives the charge back"
    );
}

/// V7: a device has four folder listings running or being sent; the next
/// waits for one to end instead of being refused.
#[tokio::test]
async fn given_four_listings_of_a_device_should_have_the_fifth_wait() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    grant(&a, &device, &["fs_list"]);
    let phone = Phone::dial(&a, address, &device).await;
    let dir = tempfile::tempdir().unwrap();
    let root = pu_core::canon::CanonicalPath::canonical(dir.path()).unwrap();
    let root = root.display().to_string();
    let init = Request::Init {
        project_root: root.clone(),
    };
    a.engine.handle_request(init).await;
    let list = serde_json::json!({"type": "fs_list", "path": root});
    let list: Request = serde_json::from_value(list).unwrap();
    let account = a.engine.mesh_budget().member(&device.member_id);
    let mut running = Vec::new();
    for _ in 0..4 {
        running.push(account.listing().await);
    }

    let mut channel = phone.channel().await;
    channel.send(&list).await;
    let early = tokio::time::timeout(Duration::from_millis(300), channel.next()).await;
    running.pop();
    let listed = channel.next().await;

    assert!(early.is_err(), "{early:?}");
    assert!(
        matches!(listed, Some(Response::FsListResult { .. })),
        "{listed:?}"
    );
}

/// A peer machine `a` knows at an address where nothing listens: a call
/// that dialed it would fail to connect, not be refused. Keep the socket: it
/// is what keeps everybody else from listening there.
async fn unreachable_peer(a: &MeshComputer) -> (MeshComputer, tokio::net::TcpSocket) {
    let b = MeshComputer::join(a, "b");
    let (nobody_there, closed) = crate::test_helpers::nobody_there();
    a.engine
        .handle_request(Request::MeshPeerAdd {
            member: b.member_id.clone(),
            address: closed.to_string(),
        })
        .await;
    (b, nobody_there)
}

/// From a device channel, a nested `MeshPeerCall` and a non-operation are
/// refused here, before any dial (the peer isn't even reachable).
#[tokio::test]
async fn given_a_nested_call_or_a_non_operation_should_refuse_it_before_dialing() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let (b, _nobody_there) = unreachable_peer(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let call = |request: Request| Request::MeshPeerCall {
        member: b.member_id.clone(),
        request: Box::new(request),
    };

    let nested = phone.call(&call(call(Request::Health))).await;
    let admin = phone.call(&call(Request::Shutdown)).await;
    let dialed = phone.call(&call(Request::Health)).await;

    let message = |response: &Response| match response {
        Response::Error { code, message, .. } => format!("{code}: {message}"),
        other => panic!("{other:?}"),
    };
    assert!(message(&nested).contains("one hop"), "{nested:?}");
    assert_eq!(code(&nested), Some(NOT_GRANTED));
    assert!(message(&admin).contains("only operations"), "{admin:?}");
    assert_eq!(code(&admin), Some(NOT_GRANTED));
    // An operation does dial, and finds nobody there.
    assert_ne!(code(&dialed), Some(NOT_GRANTED), "{dialed:?}");
}

/// A device revoked here, whose session hasn't closed yet, dials nothing.
#[tokio::test]
async fn given_a_revoked_device_should_refuse_its_peer_call() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let (b, _nobody_there) = unreachable_peer(&a).await;
    let device = device_of(&a, "phone");
    let phone = Phone::dial(&a, address, &device).await;
    let mut channel = phone.channel().await;
    assert!(matches!(
        channel.call(&hello()).await,
        Response::DeviceHello(_)
    ));

    a.engine.mark_revoked(&device.member_id);
    let refused = channel
        .call(&Request::MeshPeerCall {
            member: b.member_id.clone(),
            request: Box::new(Request::Health),
        })
        .await;

    assert_eq!(
        code(&refused),
        Some(crate::engine_state::codes::REVOKED),
        "{refused:?}"
    );
}

/// C2.2: `phone` was refused: its first channel gets one `Error` with
/// `expected` and ends, no other channel is served, and the session closes
/// within the deadline.
async fn assert_refused(phone: &Phone, expected: &str) {
    let began = tokio::time::Instant::now();
    let mut first = phone.channel().await;

    // A request a served device would get its answer to.
    let answer = first.call(&hello()).await;
    let second = phone.mux.open().await;

    assert_eq!(code(&answer), Some(expected), "{answer:?}");
    assert!(first.next().await.is_none(), "one answer, then the end");
    assert!(second.is_err(), "a refused device got a second channel");
    tokio::time::timeout(Duration::from_secs(5), phone.mux.closed())
        .await
        .expect("the session ends");
    assert!(
        began.elapsed() < crate::mesh::device::REFUSAL_DEADLINE + Duration::from_millis(300),
        "closed after {:?}",
        began.elapsed()
    );
}

/// C2.2: a device removed while it was away hears `REVOKED`, and never
/// takes a place here.
#[tokio::test]
async fn given_a_revoked_device_dialing_should_tell_it_revoked() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    a.engine.revoke_now(&device.member_id);

    let phone = Phone::dial(&a, address, &device).await;
    assert_refused(&phone, crate::engine_state::codes::REVOKED).await;

    assert_eq!(a.engine.mesh_device_sessions().count(), 0);
    assert!(a.engine.mesh_sessions().list().is_empty());
    let audit = audit_lines(&a, |text| text.contains("error:REVOKED")).await;
    assert!(audit.contains("outcome=error:REVOKED"), "{audit}");
    assert!(!audit.contains("outcome=ok"), "{audit}");
}

/// C2.2: a certificate that ran out after the handshake checked it.
#[tokio::test]
async fn given_a_certificate_just_expired_should_tell_the_device_cert_expired() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    crate::mesh::device::EXPIRING
        .lock()
        .unwrap()
        .push((device.member_id.clone(), Duration::ZERO));

    let phone = Phone::dial(&a, address, &device).await;

    assert_refused(&phone, crate::engine_state::codes::CERT_EXPIRED).await;
}

/// C2.2: a device past its sessions hears `PEER_BUSY`. The refusal takes no
/// session and nothing of its budget: with all of that in use it is still
/// told, and the sessions it holds go on.
#[tokio::test]
async fn given_a_full_device_pool_should_tell_the_device_peer_busy() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let mut held = Vec::new();
    for _ in 0..crate::mesh::device::SESSIONS_PER_DEVICE {
        held.push(Phone::dial(&a, address, &device).await);
    }
    let Response::DeviceHello(open) = held[0].call(&hello()).await else {
        panic!("no hello")
    };
    drop(open);
    let account = a.engine.mesh_budget().member(&device.member_id);
    let ended = async {
        while account.used() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), ended)
        .await
        .expect("the hello's channel ended");
    let budget = account.exhaust();

    let refused = Phone::dial(&a, address, &device).await;
    assert_refused(&refused, crate::engine_state::codes::PEER_BUSY).await;
    let audit = audit_lines(&a, |text| text.contains("error:PEER_BUSY")).await;
    assert!(audit.contains("outcome=error:PEER_BUSY"), "{audit}");

    drop(budget);
    assert_eq!(
        a.engine.mesh_device_sessions().count(),
        crate::mesh::device::SESSIONS_PER_DEVICE
    );
    assert!(matches!(
        held[0].call(&hello()).await,
        Response::DeviceHello(_)
    ));
}

/// C2.2: a device over its rate hears `PEER_BUSY`, and while it is being
/// told it holds no place: other sessions of it could fill them all.
#[tokio::test]
async fn given_a_rate_limited_device_should_tell_it_peer_busy_and_hold_no_place() {
    let a = MeshComputer::create();
    let (listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    while listener.accepting().per_member.allow(&device.member_id) {}

    let phone = Phone::dial(&a, address, &device).await;
    audit_lines(&a, |text| text.contains("error:PEER_BUSY")).await;
    let places: Vec<_> = (0..crate::mesh::device::SESSIONS_PER_DEVICE)
        .map(|_| a.engine.mesh_device_sessions().reserve(&device.member_id))
        .collect();

    assert!(
        places.iter().all(Result::is_ok),
        "the refusal holds a place"
    );
    assert_refused(&phone, crate::engine_state::codes::PEER_BUSY).await;
    assert!(a.engine.mesh_sessions().list().is_empty());
}

/// C2.2: a close landing between the policy check and the registration is
/// told with its own code.
#[tokio::test]
async fn given_a_close_during_registration_should_tell_the_device_its_code() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    let (engine, member) = (a.engine.clone(), device.member_id.clone());
    a.engine
        .mesh_sessions()
        .set_before_register(move || engine.revoke_now(&member));

    let phone = Phone::dial(&a, address, &device).await;

    assert_refused(&phone, crate::engine_state::codes::REVOKED).await;
    assert_eq!(a.engine.mesh_device_sessions().count(), 0);
}

/// C2.2: a refused device that opens no channel, or opens one and asks
/// nothing, is closed at the deadline, holding only its handshake permit
/// until then.
#[tokio::test]
async fn given_a_refused_device_asking_nothing_should_close_at_the_deadline() {
    let a = MeshComputer::create();
    let (listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    a.engine.revoke_now(&device.member_id);
    let handshakes = listener.accepting().handshakes.clone();
    let free = handshakes.available_permits();

    for opens in [false, true] {
        let phone = Phone::dial(&a, address, &device).await;
        let channel = if opens {
            Some(phone.channel().await)
        } else {
            None
        };
        let during = handshakes.available_permits();
        let ended = tokio::time::timeout(
            crate::mesh::device::REFUSAL_DEADLINE + Duration::from_secs(1),
            phone.mux.closed(),
        )
        .await;

        assert_eq!(during, free - 1, "opens={opens}: told under the permit");
        assert!(ended.is_ok(), "opens={opens}: still open past the deadline");
        let back =
            tokio::time::timeout(Duration::from_secs(1), handshakes.acquire_many(free as u32))
                .await;
        assert!(back.is_ok(), "opens={opens}: the permit is kept");
        drop(channel);
    }
}

/// C2.2 answers only a proven device: a revoked B2 device hears why after
/// its proof, and with a bad proof is dropped with nothing sent.
#[tokio::test]
async fn given_a_refused_b2_device_should_tell_it_only_after_a_good_proof() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let (device, se) = b2_device_of(&a, "phone");
    a.engine.revoke_now(&device.member_id);
    let dial = || connect(&a, address, &device, crate::mesh::ALPN_DEVICE);

    let mut unproven = dial().await.unwrap();
    let bad = proof_line(
        &unproven,
        device.key.as_ref(),
        crate::mesh::device::PROOF_LABEL,
    );
    unproven.write_all(&bad).await.unwrap();
    let received = received(&mut unproven).await;
    let audit = audit_lines(&a, |text| text.contains("error:proof")).await;
    let mut proven = dial().await.unwrap();
    let good = proof_line(&proven, se.as_ref(), crate::mesh::device::PROOF_LABEL);
    proven.write_all(&good).await.unwrap();

    assert!(received.is_empty(), "{received:?}");
    assert!(audit.contains("outcome=error:proof:signature"), "{audit}");
    assert_refused(
        &Phone::over(proven).await,
        crate::engine_state::codes::REVOKED,
    )
    .await;
}

/// C2.2: a second channel opened while the first is still unanswered is
/// refused, and the first still gets its code.
#[tokio::test]
async fn given_a_second_channel_before_the_first_asks_should_refuse_only_the_second() {
    let a = MeshComputer::create();
    let (_listener, address) = listen(&a).await;
    let device = device_of(&a, "phone");
    a.engine.revoke_now(&device.member_id);
    let phone = Phone::dial(&a, address, &device).await;

    let mut first = phone.channel().await;
    let second = phone.mux.open().await;
    let answer = first.call(&hello()).await;

    match second {
        Err(pu_transport::mux::OpenError::Refused(message)) => {
            // Refused as a second channel, not because the session is closing.
            assert!(
                message.contains(crate::engine_state::codes::REVOKED),
                "{message}"
            );
        }
        other => panic!("{:?}", other.err()),
    }
    assert_eq!(
        code(&answer),
        Some(crate::engine_state::codes::REVOKED),
        "{answer:?}"
    );
    assert!(first.next().await.is_none());
}

/// C2.2: a refused device that floods `open` or `ping` and never reads can't
/// grow the daemon's memory. Each frame it sends queues at most one small
/// reply, so what the refusal takes from it bounds the queues: it takes no
/// more than `REFUSAL_INPUT`, then ends at once.
#[tokio::test]
async fn given_a_refused_device_flooding_should_take_a_bounded_input_and_end() {
    use pu_transport::mux::{HELLO, frame::Frame};
    // What the pipe itself holds each way; the replies soon fill theirs.
    const PIPE: usize = 1024;
    let flood = |ping: bool| {
        (1u32..).map(move |n| {
            if ping {
                Frame::Ping { data: [0; 8] }.to_bytes()
            } else {
                Frame::Open { id: n, credit: 0 }.to_bytes()
            }
        })
    };
    for ping in [false, true] {
        let (mut daemon, mut device) = tokio::io::duplex(PIPE);
        let refusal = tokio::spawn(async move {
            crate::mesh::device::refuse(&mut daemon, crate::engine_state::codes::REVOKED).await;
        });
        let began = tokio::time::Instant::now();

        let mut sent = HELLO.len();
        device.write_all(HELLO).await.unwrap();
        for bytes in flood(ping) {
            if device.write_all(&bytes).await.is_err() {
                break;
            }
            sent += bytes.len();
        }
        refusal.await.unwrap();

        assert!(
            sent <= crate::mesh::device::REFUSAL_INPUT as usize + PIPE,
            "ping={ping}: the refusal took {sent} bytes"
        );
        assert!(
            began.elapsed() < crate::mesh::device::REFUSAL_DEADLINE / 2,
            "ping={ping}: ended only after {:?}",
            began.elapsed()
        );
    }
}

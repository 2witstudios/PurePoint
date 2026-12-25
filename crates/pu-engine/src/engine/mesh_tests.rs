use std::time::Duration;

use pu_core::identity::p256_spki;
use pu_core::mesh::join::{MeshJoinRequest, SignedJoinRequest};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::MeshStore;
use pu_core::protocol::{Request, Response};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
use tempfile::TempDir;

use super::*;
use crate::delivery::DeliveryError;
use crate::engine_state::{Limits, OpState};

fn now() -> i64 {
    super::now()
}

struct Key {
    pair: EcdsaKeyPair,
    spki: Vec<u8>,
}

fn key() -> Key {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let spki = p256_spki(pair.public_key().as_ref()).unwrap();
    Key { pair, spki }
}

impl Key {
    fn request(&self, name: &str) -> SignedJoinRequest {
        MeshJoinRequest::new(MemberKind::Computer, name, &self.spki, now())
            .unwrap()
            .sign(|bytes| {
                self.pair
                    .sign(&SystemRandom::new(), bytes)
                    .map(|s| s.as_ref().to_vec())
                    .map_err(|_| "sign")
            })
            .unwrap()
    }
}

/// C20 (P1, no sessions yet): an engine-level peer principal with an
/// accepted, unstarted command and a held controller. Applying the revoking
/// policy rejects the command, advances the epoch, leaves the controller
/// `none`, and keeps the agent running; later requests get `REVOKED`.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_revoking_policy_should_fence_the_peer_and_take_its_agent_which_keeps_running() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let root = project.to_string_lossy().to_string();

    // The mesh: an admin, this computer and the peer, all joined.
    let admin = MeshStore::new(&tmp.path().join("admin"))
        .with_key(pu_core::identity::MemoryKey::generate());
    admin.create("admin", None, now()).unwrap();
    let this = key();
    let (bundle, _) = admin
        .approve_member(&this.request("this"), Vec::new(), now())
        .unwrap();
    MeshStore::new(&home)
        .join(&bundle, &this.spki, None, now())
        .unwrap();
    let peer = key();
    let (_, peer_entry) = admin
        .approve_member(&peer.request("peer"), Vec::new(), now())
        .unwrap();
    let peer_id = peer_entry.id;
    let peer_key = crate::principal::peer_key(&peer_id);

    let engine = Engine::new();
    engine
        .init_engine_state_with(&home, Limits::default())
        .await
        .unwrap();
    engine.init_mesh(&home);
    let current = admin.envelope().unwrap().unwrap();
    engine.apply_mesh_policy(&current).await.unwrap();

    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = engine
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
    let state = engine.engine_state().unwrap().clone();

    // The peer holds the controller.
    let held = engine
        .take_control(&agent_id, "host", Some(&peer_id))
        .await
        .unwrap();

    // The peer's command is accepted but not started: an earlier delivery
    // holds the agent's delivery lock.
    let lock = engine
        .delivery_locks
        .lock()
        .await
        .entry(agent_id.clone())
        .or_default()
        .clone();
    let guard = lock.lock().await;
    let deliverer = engine.deliverer();
    let (target, principal) = (agent_id.clone(), peer_key.clone());
    let command = tokio::spawn(async move {
        deliverer
            .deliver_as(&principal, &target, "echo revoked-marker")
            .await
    });
    let op_id = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ops = state.operations_of(&peer_key).await.unwrap();
            if let Some(op) = ops.first() {
                assert_eq!(op.state, OpState::Accepted);
                return op.op_id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the peer's command was never accepted");

    // Revoke the peer and apply the policy here.
    let (revoking, _) = admin.revoke(&peer_id, "lost", None, now()).unwrap();
    let applied = engine.apply_mesh_policy(&revoking).await.unwrap();
    let Response::MeshPolicyResult { revoked, .. } = applied else {
        panic!("{applied:?}")
    };
    assert_eq!(revoked, vec![peer_id.clone()]);

    // The command is rejected, and never reaches the agent.
    drop(guard);
    let outcome = command.await.unwrap();
    assert!(
        matches!(outcome, Err(DeliveryError::Revoked)),
        "{outcome:?}"
    );
    let op = state.operation(&peer_key, &op_id).await.unwrap().unwrap();
    assert_eq!(op.state, OpState::Failed);
    assert_eq!(op.result.unwrap()["code"], "REVOKED");

    // The epoch advanced and the controller is none.
    let control = state.agent_control(&agent_id).await.unwrap().unwrap();
    assert!(control.control_epoch > held.control_epoch, "{control:?}");
    assert_eq!(control.controller_kind, "none");
    assert_eq!(control.controller_id, None);

    // The agent keeps running, and the text never reached it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (buffer, ..) = engine.get_attach_handles(&agent_id).await.unwrap();
    let screen = String::from_utf8_lossy(&buffer.read_from(0).0).into_owned();
    assert!(!screen.contains("revoked-marker"), "{screen}");
    assert_eq!(
        engine.run_state(&agent_id).lifecycle.as_deref(),
        Some("running")
    );
    assert!(
        engine
            .sessions
            .lock()
            .await
            .get(&agent_id)
            .is_some_and(|handle| handle.exit_rx.borrow().is_none())
    );

    // Every later request from the peer is refused.
    let later = engine
        .handle_request_as(
            &crate::test_helpers::unchecked_peer(&peer_id),
            Request::Status {
                project_root: root.clone(),
                agent_id: Some(agent_id.clone()),
            },
        )
        .await;
    assert!(
        matches!(&later, Response::Error { code, .. } if code == REVOKED),
        "{later:?}"
    );
    // A local request is unaffected.
    assert!(matches!(
        engine
            .handle_request(Request::Status {
                project_root: root,
                agent_id: Some(agent_id),
            })
            .await,
        Response::AgentStatus(_)
    ));
}

/// A revocation already in the policy is in force when the daemon starts.
#[tokio::test]
async fn given_a_policy_with_a_revocation_should_refuse_the_member_after_a_restart() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let admin = MeshStore::new(&tmp.path().join("admin"))
        .with_key(pu_core::identity::MemoryKey::generate());
    admin.create("admin", None, now()).unwrap();
    let this = key();
    let (bundle, _) = admin
        .approve_member(&this.request("this"), Vec::new(), now())
        .unwrap();
    let store = MeshStore::new(&home);
    store.join(&bundle, &this.spki, None, now()).unwrap();
    let peer = key();
    let (_, entry) = admin
        .approve_member(&peer.request("peer"), Vec::new(), now())
        .unwrap();
    let (revoking, _) = admin.revoke(&entry.id, "lost", None, now()).unwrap();
    store.apply(&revoking).unwrap();

    let engine = Engine::new();
    engine.init_mesh(&home);
    let peer = crate::test_helpers::unchecked_peer(&entry.id);
    assert!(engine.refuse_revoked(&peer).is_err());
    assert!(engine.refuse_revoked(&Principal::Local).is_ok());
}

/// P1 gate A6: a daemon that stopped after writing a revoking policy and
/// before fencing finishes at its next start: the member's accepted
/// operation fails `REVOKED` and its agent's controller becomes none.
#[tokio::test]
async fn given_a_revocation_written_before_a_crash_should_fence_at_the_next_start() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let admin = MeshStore::new(&tmp.path().join("admin"))
        .with_key(pu_core::identity::MemoryKey::generate());
    admin.create("admin", None, now()).unwrap();
    let this = key();
    let (bundle, _) = admin
        .approve_member(&this.request("this"), Vec::new(), now())
        .unwrap();
    let store = MeshStore::new(&home);
    store.join(&bundle, &this.spki, None, now()).unwrap();
    let (_, entry) = admin
        .approve_member(&key().request("peer"), Vec::new(), now())
        .unwrap();
    let peer = crate::principal::peer_key(&entry.id);

    // Before the crash: the peer controls an agent and has an accepted
    // delivery; the revoking policy is written, nothing fenced.
    {
        let state =
            crate::engine_state::EngineState::open(&home, "tree", None, Limits::default()).unwrap();
        state
            .take_control("ag-1", "host", Some(&entry.id))
            .await
            .unwrap();
        state.begin_delivery(&peer, "ag-1", "text").await.unwrap();
    }
    let (revoking, _) = admin.revoke(&entry.id, "lost", None, now()).unwrap();
    store.apply(&revoking).unwrap();

    let engine = Engine::new();
    engine
        .init_engine_state_with(&home, Limits::default())
        .await
        .unwrap();
    engine.init_mesh(&home);
    engine.replay_mesh_revocations().await;
    let state = engine.engine_state().unwrap();
    let ops = state.operations_of(&peer).await.unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].state, OpState::Failed);
    let control = state.agent_control("ag-1").await.unwrap().unwrap();
    assert_eq!(control.controller_kind, "none");
}

/// P1 gate N2: a revocation that names only a certificate serial revokes
/// the member holding it.
#[tokio::test]
async fn given_a_revocation_by_serial_only_should_revoke_its_member() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let admin = MeshStore::new(&tmp.path().join("admin"))
        .with_key(pu_core::identity::MemoryKey::generate());
    admin.create("admin", None, now()).unwrap();
    let this = key();
    let (bundle, _) = admin
        .approve_member(&this.request("this"), Vec::new(), now())
        .unwrap();
    MeshStore::new(&home)
        .join(&bundle, &this.spki, None, now())
        .unwrap();
    let (_, entry) = admin
        .approve_member(&key().request("peer"), Vec::new(), now())
        .unwrap();
    let engine = Engine::new();
    engine.init_mesh(&home);
    engine
        .apply_mesh_policy(&admin.envelope().unwrap().unwrap())
        .await
        .unwrap();

    let mut policy = admin.policy().unwrap().unwrap().next(now());
    policy.members.retain(|m| m.id != entry.id);
    policy.revoked.push(pu_core::mesh::policy::Revoked {
        id: None,
        cert_serial: Some(entry.cert_serial.clone()),
        at: now(),
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    });
    let applied = engine
        .apply_mesh_policy(&admin.sign(&policy).unwrap())
        .await
        .unwrap();
    let Response::MeshPolicyResult { revoked, .. } = applied else {
        panic!("{applied:?}")
    };
    assert_eq!(revoked, vec![entry.id.clone()]);
    let peer = crate::test_helpers::unchecked_peer(&entry.id);
    assert!(engine.refuse_revoked(&peer).is_err());
}

/// MESH-ISSUE.24: the CLI reads the policy only through the daemon, which
/// answers with the envelope in force. The root key never leaves it
/// (MESH-ISSUE.23).
#[tokio::test]
async fn given_policy_get_should_answer_from_the_store() {
    let tmp = TempDir::new().unwrap();
    let admin_home = tmp.path().join("admin");
    let admin = MeshStore::new(&admin_home).with_key(pu_core::identity::MemoryKey::generate());
    admin.create("admin", None, now()).unwrap();
    let engine = Engine::new();
    engine.init_mesh(&admin_home);

    let policy = engine.handle_request(Request::MeshPolicyGet).await;
    let Response::MeshPolicyResult { envelope, .. } = policy else {
        panic!("{policy:?}")
    };
    assert_eq!(Some(envelope), admin.envelope().unwrap());
}

#[tokio::test]
async fn given_peer_addresses_should_keep_them_by_roster_name_and_status_should_list_sessions() {
    use crate::mesh::sessions::{Caps, Direction};
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");

    let added = b
        .engine
        .handle_request(Request::MeshPeerAdd {
            member: "a".into(),
            address: "192.168.1.20".into(),
        })
        .await;
    let refused = b
        .engine
        .handle_request(Request::MeshPeerAdd {
            member: "a".into(),
            address: "8.8.8.8".into(),
        })
        .await;
    let unknown = b
        .engine
        .handle_request(Request::MeshPeerAdd {
            member: "nobody".into(),
            address: "10.0.0.1".into(),
        })
        .await;

    let Response::MeshPeersResult { peers } = &added else {
        panic!("{added:?}")
    };
    assert_eq!(peers[0].member_id, a.member_id);
    assert_eq!(peers[0].addresses, vec!["192.168.1.20:47950".to_string()]);
    assert!(matches!(refused, Response::Error { .. }), "{refused:?}");
    assert!(matches!(unknown, Response::Error { .. }), "{unknown:?}");
    let listed = b.engine.handle_request(Request::MeshPeers).await;
    assert!(matches!(&listed, Response::MeshPeersResult { peers } if peers.len() == 1));

    let _session = b
        .engine
        .mesh_sessions()
        .register_now(
            &a.member_id,
            Direction::Outbound,
            "192.168.1.20:47950",
            7,
            Caps::default(),
        )
        .unwrap();
    let status = b.engine.handle_request(Request::MeshStatus).await;
    let Response::MeshResult {
        sessions: Some(sessions),
        listening: Some(listening),
        ..
    } = &status
    else {
        panic!("{status:?}")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].member_id, a.member_id);
    assert_eq!(sessions[0].direction, "outbound");
    assert_eq!(sessions[0].opened_at, 7);
    assert!(listening.is_empty(), "no listener was started");

    let removed = b
        .engine
        .handle_request(Request::MeshPeerRemove { member: "a".into() })
        .await;
    assert!(matches!(&removed, Response::MeshPeersResult { peers } if peers.is_empty()));
}

#[tokio::test]
async fn given_leave_should_close_every_session_and_stop_listening() {
    use crate::mesh::sessions::{Caps, Direction};
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let mut session = b
        .engine
        .mesh_sessions()
        .register_now(&a.member_id, Direction::Outbound, "x", 1, Caps::default())
        .unwrap();

    let left = b
        .engine
        .handle_request(Request::MeshLeave { forget_root: false })
        .await;

    assert!(
        matches!(left, Response::MeshResult { mesh: None, .. }),
        "{left:?}"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), session.closed())
            .await
            .unwrap(),
        crate::engine_state::codes::NOT_IN_MESH
    );
}

/// `peer remove` by a name two members hold (an older roster) is refused
/// with the matching IDs, and removes nothing.
#[tokio::test]
async fn given_an_ambiguous_name_peer_remove_should_refuse_and_keep_the_peer() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let c = MeshComputer::join(&a, "c");
    // An older roster in which c shares b's name.
    let mut twins = a
        .store
        .policy()
        .unwrap()
        .unwrap()
        .next(crate::mesh::unix_now());
    for member in &mut twins.members {
        if member.id == c.member_id {
            member.name = "b".into();
        }
    }
    let envelope = a.store.sign(&twins).unwrap();
    b.engine.apply_mesh_policy(&envelope).await.unwrap();
    let added = b
        .engine
        .handle_request(Request::MeshPeerAdd {
            member: c.member_id.clone(),
            address: "192.168.1.30".into(),
        })
        .await;
    assert!(
        matches!(added, Response::MeshPeersResult { .. }),
        "{added:?}"
    );

    let removed = b
        .engine
        .handle_request(Request::MeshPeerRemove { member: "b".into() })
        .await;

    let Response::Error { message, .. } = &removed else {
        panic!("{removed:?}")
    };
    assert!(message.contains(&c.member_id), "{message}");
    let listed = b.engine.handle_request(Request::MeshPeers).await;
    assert!(
        matches!(&listed, Response::MeshPeersResult { peers } if peers.len() == 1),
        "{listed:?}"
    );
}

/// MESH-ISSUE.46: daemon start makes a loose existing mesh directory private
/// again (on Windows its protected DACL), once; the audit never does.
#[cfg(unix)]
#[test]
fn given_a_loose_mesh_directory_should_make_it_private_at_start() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::TempDir::new().unwrap();
    let dir = pu_core::mesh::store::mesh_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    Engine::new().init_mesh(home.path());

    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

/// Review #5 on #545: on Windows a loose mesh directory gets the protected
/// owner-only DACL back at start, read back as SDDL.
#[cfg(windows)]
#[test]
fn given_a_loose_mesh_directory_should_protect_its_dacl_at_start() {
    use pu_core::win_security::{check_private, dacl_sddl, loosen_for_test};
    let home = tempfile::TempDir::new().unwrap();
    let dir = pu_core::mesh::store::mesh_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    loosen_for_test(&dir).unwrap();
    assert!(dacl_sddl(&dir).unwrap().contains(";;;WD)"));

    Engine::new().init_mesh(home.path());

    let sddl = dacl_sddl(&dir).unwrap();
    assert!(sddl.starts_with("D:P"), "{sddl}");
    assert!(!sddl.contains(";;;WD)"), "{sddl}");
    check_private(&dir).unwrap();
}

/// MESH-ISSUE.46: the audit writer appends every queued line in order, in
/// batches, and records the lines a full queue dropped.
#[test]
fn given_queued_audit_lines_should_write_them_in_order_and_count_the_dropped() {
    let home = TempDir::new().unwrap();
    let store = MeshStore::new(home.path());
    let (queue, lines) = std::sync::mpsc::sync_channel(AUDIT_QUEUE);
    for n in 0..AUDIT_BATCH + 5 {
        queue
            .try_send(AuditItem::Line(1, format!("line {n}")))
            .unwrap();
    }
    drop(queue);
    let dropped = std::sync::atomic::AtomicU64::new(2);

    audit_writer(&store, &lines, &dropped);

    let log =
        std::fs::read_to_string(pu_core::mesh::store::mesh_dir(home.path()).join("audit.log"))
            .unwrap();
    let written: Vec<&str> = log.lines().collect();
    assert_eq!(written.len(), AUDIT_BATCH + 6, "{log}");
    let lines: Vec<&str> = written
        .iter()
        .filter(|line| !line.ends_with("audit dropped=2"))
        .copied()
        .collect();
    let expected: Vec<String> = (0..AUDIT_BATCH + 5)
        .map(|n| format!("1 line {n}"))
        .collect();
    assert_eq!(lines, expected);
    assert_eq!(
        dropped.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the drops were recorded once"
    );
}

/// MESH-ISSUE.46: a line past a full queue is counted, never waited for.
#[test]
fn given_a_full_audit_queue_should_count_the_line_and_go_on() {
    let (queue, _lines) = std::sync::mpsc::sync_channel(1);
    let writer = AuditWriter {
        queue,
        dropped: Default::default(),
    };

    writer.push(1, "kept".into());
    writer.push(2, "dropped".into());

    assert_eq!(writer.dropped.load(std::sync::atomic::Ordering::Relaxed), 1);
}

/// MESH-ISSUE.46: shutdown's flush returns once the lines queued before it
/// are in the log.
#[tokio::test]
async fn given_queued_audit_lines_flush_should_return_once_they_are_written() {
    let home = TempDir::new().unwrap();
    let store = MeshStore::new(home.path());
    let writer = AuditWriter::start(store);
    let engine = Engine::new();
    assert!(engine.mesh_audit_writer.set(writer).is_ok());
    for n in 0..100 {
        engine
            .mesh_audit_writer
            .get()
            .unwrap()
            .push(1, format!("line {n}"));
    }

    engine.flush_mesh_audit(Duration::from_secs(5)).await;

    let log =
        std::fs::read_to_string(pu_core::mesh::store::mesh_dir(home.path()).join("audit.log"))
            .unwrap();
    assert_eq!(log.lines().count(), 100, "{log}");
}

/// Review #3 on #545: `MeshEffectiveGrants` answers what the member will
/// allow this computer: its grants and the baseline reads, `all` on an
/// admin's own view, and only the default reads while this computer's
/// certificate is newer than the policy it holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_effective_grants_should_answer_what_the_member_allows() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create_read_only();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["input"]);
    let effective = |on: &MeshComputer, member: &str| {
        let engine = on.engine.clone();
        let member = member.to_string();
        async move {
            match engine
                .handle_request(Request::MeshEffectiveGrants { member })
                .await
            {
                Response::MeshEffectiveGrantsResult { all, ops, .. } => {
                    (all, ops.into_iter().map(|g| g.op).collect::<Vec<_>>())
                }
                other => panic!("{other:?}"),
            }
        }
    };

    let (all, ops) = effective(&b, &a.member_id).await;
    assert!(!all);
    for op in ["input", "status", "health"] {
        assert!(ops.iter().any(|o| o == op), "{op} in {ops:?}");
    }
    assert!(!ops.iter().any(|o| o == "kill"), "{ops:?}");
    let (all, _) = effective(&a, &b.member_id).await;
    assert!(all, "an admin may do everything");

    // B's certificate reissued; its policy still lists the old serial, so
    // the certificate is outside the roster and gets nothing (MESH-ISSUE.23).
    let mut policy = b.store.policy().unwrap().unwrap();
    for entry in &mut policy.members {
        if entry.id == b.member_id {
            entry.cert_serial = "00".into();
        }
    }
    let shown = pu_core::mesh::policy::effective_grants(
        &policy,
        &b.store.own_member(now()).unwrap().unwrap(),
        &a.member_id,
        now(),
    )
    .unwrap();
    let shown: Vec<&str> = shown.iter().map(|g| g.op.as_str()).collect();
    assert!(shown.is_empty(), "{shown:?}");
}

/// Rev 2.8.4 ruling 16: `MeshUngrant` re-signs without the named ops and
/// answers `MeshPolicyResult`; nothing matching answers the current version.
#[tokio::test]
async fn given_an_ungrant_should_answer_the_policy_without_the_ops() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.grant(&b, &["input", "kill"]);
    let ungrant = |ops: &[&str]| Request::MeshUngrant {
        from: b.member_id.clone(),
        to: a.member_id.clone(),
        ops: Some(ops.iter().map(|op| (*op).into()).collect()),
        projects: None,
        exact: None,
    };
    let before = a.store.policy().unwrap().unwrap().version;

    let reply = a.engine.handle_request(ungrant(&["kill"])).await;
    let Response::MeshPolicyResult { version, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(version, before + 1);
    let ops: Vec<String> = a
        .store
        .policy()
        .unwrap()
        .unwrap()
        .grants
        .into_iter()
        .filter(|g| g.from == b.member_id)
        .flat_map(|g| g.ops)
        .collect();
    assert_eq!(ops, ["input"]);

    let reply = a.engine.handle_request(ungrant(&["kill"])).await;
    let Response::MeshPolicyResult { version: again, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(again, version, "a no-op answers the current version");
}

/// MESH-NAME.1: `MeshRename` on an admin re-signs with the new roster name
/// and answers `MeshPolicyResult`; on a member it is refused, nothing
/// signed; a taken name is refused.
#[tokio::test]
async fn given_a_rename_should_re_sign_on_an_admin_and_refuse_on_a_member() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let rename = |member: &str, name: &str| Request::MeshRename {
        member: member.into(),
        name: name.into(),
    };
    let before = a.store.policy().unwrap().unwrap().version;

    let reply = a
        .engine
        .handle_request(rename(&b.member_id, "studio-pc"))
        .await;
    let Response::MeshPolicyResult { version, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(version, before + 1);
    let policy = a.store.policy().unwrap().unwrap();
    assert_eq!(policy.member(&b.member_id).unwrap().name, "studio-pc");

    let admin_name = policy.member(&a.member_id).unwrap().name.clone();
    let reply = a
        .engine
        .handle_request(rename("studio-pc", &admin_name.to_uppercase()))
        .await;
    assert!(matches!(reply, Response::Error { .. }), "{reply:?}");

    let member_version = b.store.policy().unwrap().unwrap().version;
    let reply = b.engine.handle_request(rename(&b.member_id, "mine")).await;
    assert!(matches!(reply, Response::Error { .. }), "{reply:?}");
    assert_eq!(b.store.policy().unwrap().unwrap().version, member_version);
}

/// Rev 2.8.4 ruling 19: grants between a pair overlap (View, then
/// Control); revoking Control exactly leaves View whole, and revoking it
/// again is `MESH_GRANT_NOT_FOUND` with nothing signed.
#[tokio::test]
async fn given_overlapping_view_and_control_an_exact_ungrant_should_leave_view_whole() {
    use crate::test_helpers::MeshComputer;
    use pu_core::mesh::policy::{GROUP_OPS, Grant, presets};
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    // Limited to a project, without its group ops (as the CLI splits them).
    let preset = |name: &str| Grant {
        from: b.member_id.clone(),
        to: a.member_id.clone(),
        ops: presets::ops(name)
            .unwrap()
            .into_iter()
            .filter(|op| !GROUP_OPS.contains(&op.as_str()))
            .collect(),
        projects: Some(vec!["p-1".into()]),
        expires_at: Some(4_102_444_800),
    };
    let (view, control) = (preset("view"), preset("control"));
    a.store.grant(view.clone(), now()).unwrap();
    a.store.grant(control.clone(), now()).unwrap();
    let pair = |policy: pu_core::mesh::policy::Policy| -> Vec<Grant> {
        policy
            .grants
            .into_iter()
            .filter(|g| g.from == b.member_id)
            .collect()
    };
    let exact = |grant: &Grant| Request::MeshUngrant {
        from: grant.from.clone(),
        to: grant.to.clone(),
        ops: None,
        projects: None,
        exact: Some(grant.clone()),
    };
    let before = a.store.policy().unwrap().unwrap().version;

    let reply = a.engine.handle_request(exact(&control)).await;
    let Response::MeshPolicyResult { version, .. } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(version, before + 1);
    assert_eq!(pair(a.store.policy().unwrap().unwrap()), vec![view.clone()]);

    let reply = a.engine.handle_request(exact(&control)).await;
    assert!(
        matches!(&reply, Response::Error { code, .. } if code == "MESH_GRANT_NOT_FOUND"),
        "{reply:?}"
    );
    assert_eq!(a.store.policy().unwrap().unwrap().version, version);

    // `exact` names the whole grant: its own from and to, no ops or projects.
    let mut mixed = exact(&view);
    if let Request::MeshUngrant { ops, .. } = &mut mixed {
        *ops = Some(vec!["status".into()]);
    }
    let reply = a.engine.handle_request(mixed).await;
    assert!(
        matches!(&reply, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
        "{reply:?}"
    );
    let mut elsewhere = exact(&view);
    if let Request::MeshUngrant { to, .. } = &mut elsewhere {
        *to = "*computers".into();
    }
    let reply = a.engine.handle_request(elsewhere).await;
    assert!(
        matches!(&reply, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
        "{reply:?}"
    );
    assert_eq!(pair(a.store.policy().unwrap().unwrap()), vec![view]);
}

/// Rev 2.8.2 ruling 9 (code review #1 on #545): with `projects` alone a
/// peer registers a project only beside one registered here; elsewhere it
/// needs `machine_home`, and `$HOME`'s dot-directories never.
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_with_projects_should_register_only_beside_a_registered_project() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let tmp = TempDir::new().unwrap();
    let home = pu_core::canon::CanonicalPath::canonical(tmp.path()).unwrap();
    let (app, other, documents, ssh) = (
        home.join("code/app"),
        home.join("code/other"),
        home.join("Documents"),
        home.join(".ssh"),
    );
    for dir in [&app, &other, &documents, &ssh] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut engine = Engine::new();
    engine.home = Some(home.clone());
    let init = |root: &std::path::Path| Request::Init {
        project_root: root.to_string_lossy().into_owned(),
    };
    let registered = engine.handle_request(init(&app)).await;
    assert!(
        matches!(registered, Response::InitResult { .. }),
        "{registered:?}"
    );
    let projects = mesh.peer("projects", &["projects"]);
    let both = mesh.peer("both", &["projects", "machine_home"]);
    mesh.install(&engine);
    let refused = |response: Response| match response {
        Response::Error {
            code,
            detail: Some(detail),
            ..
        } => {
            assert_eq!(code, crate::principal::NOT_GRANTED);
            (detail.op.unwrap(), detail.grantable)
        }
        other => panic!("{other:?}"),
    };

    let beside = engine.handle_request_as(&projects, init(&other)).await;
    assert!(matches!(beside, Response::InitResult { .. }), "{beside:?}");
    assert_eq!(
        refused(engine.handle_request_as(&projects, init(&documents)).await),
        ("machine_home".to_string(), None),
        "elsewhere: a machine_home grant would allow it"
    );
    let added = engine.handle_request_as(&both, init(&documents)).await;
    assert!(matches!(added, Response::InitResult { .. }), "{added:?}");
    for peer in [&projects, &both] {
        for never in [&ssh, &home] {
            assert_eq!(
                refused(engine.handle_request_as(peer, init(never)).await),
                ("projects".to_string(), Some(false)),
                "{never:?}: no grant allows it"
            );
        }
    }
    assert!(
        !engine
            .registered_projects()
            .iter()
            .any(|root| root.contains(".ssh")),
        "never registered"
    );
}

/// Removing a project comes with `projects`, and does what it does here and
/// no more: only a registered one, its folder kept, live agents asked about
/// first. Stopping them takes what stopping them directly takes, so a
/// narrower grant or a local deny isn't got round by removing the project.
#[tokio::test(flavor = "current_thread")]
async fn given_a_peer_with_projects_should_remove_one_as_this_machine_would() {
    let mesh = crate::test_helpers::TestMesh::read_only();
    let (engine, agent, tmp) = crate::test_helpers::init_and_spawn().await;
    let root = engine.registered_projects().remove(0);
    let reader = mesh.peer("reader", &["status"]);
    let projects = mesh.peer("projects", &["projects"]);
    let phone = mesh.member(
        pu_core::mesh::root::MemberKind::Device,
        "phone",
        &["projects", "suspend", "kill"],
    );
    mesh.install(&engine);
    let remove = |root: &str, suspend_agents| Request::RemoveProject {
        project_root: root.into(),
        suspend_agents,
    };
    let refused = |response: Response| match response {
        Response::Error { code, detail, .. } => (
            code,
            detail.and_then(|detail| detail.op).unwrap_or_default(),
        ),
        other => panic!("{other:?}"),
    };
    let not_granted = |op: &str| (crate::principal::NOT_GRANTED.to_string(), op.to_string());

    let asked = engine.handle_request_as(&reader, remove(&root, true)).await;
    assert_eq!(refused(asked), not_granted("projects"));
    // The question a removal here asks first.
    let asked = engine.handle_request_as(&phone, remove(&root, false)).await;
    assert_eq!(refused(asked).0, "PROJECT_HAS_LIVE_AGENTS");
    let asked = engine
        .handle_request_as(&projects, remove(&root, true))
        .await;
    assert_eq!(refused(asked), not_granted("suspend"));
    // Only what is registered here.
    let elsewhere = tmp.path().to_string_lossy().into_owned();
    let asked = engine
        .handle_request_as(&phone, remove(&elsewhere, true))
        .await;
    assert_eq!(refused(asked).0, "PROJECT_NOT_REGISTERED");
    // A local deny holds: of the removal, of stopping agents, of the project.
    let project = engine.git_identity(&root).await.project_id.unwrap();
    let local = pu_core::mesh::store::mesh_dir(&mesh.home).join("local.json");
    for (deny, op) in [
        (serde_json::json!({"ops": ["projects"]}), "projects"),
        (serde_json::json!({"ops": ["suspend"]}), "suspend"),
        (serde_json::json!({"ops": ["kill"]}), "kill"),
        (serde_json::json!({"projects": [project]}), "projects"),
    ] {
        let deny = serde_json::json!({"deny": [deny]}).to_string();
        pu_core::private_fs::write_private_file(&local, deny.as_bytes()).unwrap();
        let asked = engine.handle_request_as(&phone, remove(&root, true)).await;
        assert_eq!(refused(asked), not_granted(op));
    }
    std::fs::remove_file(&local).unwrap();
    assert_eq!(engine.registered_projects(), std::slice::from_ref(&root));
    assert!(engine.sessions.lock().await.contains_key(&agent));

    let removed = engine.handle_request_as(&phone, remove(&root, true)).await;
    let Response::ProjectRemoved {
        removed: true,
        suspended,
        killed,
        ..
    } = removed
    else {
        panic!("{removed:?}")
    };
    assert_eq!([suspended, killed].concat(), [agent]);
    assert!(engine.registered_projects().is_empty());
    assert!(std::path::Path::new(&root).join(".pu").is_dir(), "kept");

    // With nothing running, `projects` is all it takes.
    engine
        .handle_request(Request::ReopenProject {
            project_root: root.clone(),
        })
        .await;
    let removed = engine
        .handle_request_as(&projects, remove(&root, true))
        .await;
    assert!(
        matches!(removed, Response::ProjectRemoved { removed: true, .. }),
        "{removed:?}"
    );
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// C45 (#585 gate, arch 1): a push registration a member made over its
/// session is that member's. Another member can't replace or remove it;
/// it goes when its member is revoked or is off the roster in force, and
/// every member's go when this computer leaves the mesh. This computer's
/// own registrations stay.
#[tokio::test]
async fn given_a_member_revoked_or_gone_should_drop_the_push_devices_it_registered() {
    use crate::push::registry::tests::registration;
    let mesh = crate::test_helpers::TestMesh::new();
    let tmp = TempDir::new().unwrap();
    let engine = Engine::new().with_push_dir(tmp.path().join("push"));
    let phone = mesh.peer("phone", &["push_register", "push_unregister"]);
    let other = mesh.peer("other", &["push_register", "push_unregister"]);
    mesh.install(&engine);
    let ids = || {
        let mut ids: Vec<String> = engine
            .push
            .devices()
            .into_iter()
            .map(|device| device.device_id)
            .collect();
        ids.sort();
        ids
    };
    for (who, id) in [(&phone, "phone-0001"), (&other, "other-0001")] {
        let registered = engine
            .handle_request_as(
                who,
                Request::PushRegister {
                    device: registration(id),
                },
            )
            .await;
        assert!(
            matches!(registered, Response::PushDevices { .. }),
            "{registered:?}"
        );
    }
    let local = engine
        .handle_request(Request::PushRegister {
            device: registration("local-0001"),
        })
        .await;
    assert!(matches!(local, Response::PushDevices { .. }), "{local:?}");
    let taken = engine
        .handle_request_as(
            &other,
            Request::PushRegister {
                device: registration("phone-0001"),
            },
        )
        .await;
    assert!(matches!(taken, Response::Error { .. }), "{taken:?}");
    let removed = engine
        .handle_request_as(
            &other,
            Request::PushUnregister {
                device_id: "phone-0001".into(),
            },
        )
        .await;
    assert!(matches!(removed, Response::Error { .. }), "{removed:?}");
    // One the roster in force doesn't list (a member since removed).
    engine
        .push
        .register_as(registration("gone-0001"), 1, Some("m-not-listed"))
        .unwrap();
    engine.prune_mesh_push();
    assert_eq!(ids(), ["local-0001", "other-0001", "phone-0001"]);

    let revoked = engine
        .handle_request(Request::MeshRevoke {
            member: phone.peer_member_id().unwrap().into(),
            reason: None,
            recovery_key: None,
            keep: Vec::new(),
            drop: Vec::new(),
        })
        .await;
    assert!(
        matches!(revoked, Response::MeshPolicyResult { .. }),
        "{revoked:?}"
    );
    assert_eq!(ids(), ["local-0001", "other-0001"]);

    // A policy another computer delivers drops its revoked member's too.
    let other_id = other.peer_member_id().unwrap().to_string();
    // The admin's copy, ahead of this computer's.
    let admin_home = tmp.path().join("admin");
    copy_dir(&mesh.home, &admin_home);
    let (revoking, _) = MeshStore::new(&admin_home)
        .with_key(mesh.key.clone())
        .revoke(&other_id, "lost", None, now())
        .unwrap();
    let applied = engine.apply_mesh_policy(&revoking).await;
    assert!(applied.is_ok(), "{applied:?}");
    assert_eq!(ids(), ["local-0001"]);

    // And a daemon that starts with a member's registration it no longer
    // lists (it stopped before pruning) drops it before serving.
    engine
        .push
        .register_as(registration("gone-0002"), 1, Some("m-not-listed"))
        .unwrap();
    let restarted = Engine::new().with_push_dir(tmp.path().join("push"));
    mesh.install(&restarted);
    restarted.replay_mesh_revocations().await;
    assert_eq!(restarted.push.devices().len(), 1);
    engine
        .push
        .register_as(registration("other-0002"), 1, Some(&other_id))
        .unwrap();

    let left = engine
        .handle_request(Request::MeshLeave { forget_root: true })
        .await;
    assert!(matches!(left, Response::MeshResult { .. }), "{left:?}");
    assert_eq!(ids(), ["local-0001"]);
}

/// C2.3: a policy another computer delivers that withdraws a member's
/// `push_register` stops its pushes at the next send and drops its
/// registration, though it is still in the roster; a computer relaying the
/// device's own removal still needs a grant itself.
#[tokio::test]
async fn given_a_policy_withdrawing_the_push_grant_should_stop_pushes_and_drop_the_device() {
    use crate::push::registry::tests::registration;
    use crate::push::tests::{Script, question, service, settle};
    let mesh = crate::test_helpers::TestMesh::read_only();
    let tmp = TempDir::new().unwrap();
    let script = std::sync::Arc::new(Script::default());
    let engine = std::sync::Arc::new(
        Engine::new().with_push(service(&tmp.path().join("push"), script.clone())),
    );
    let phone = mesh.member(MemberKind::Device, "phone", &["push_register"]);
    let relay = mesh.peer("relay", &[]);
    mesh.install(&engine);
    let member = phone.peer_member_id().unwrap().to_string();
    let own = crate::principal::device_push_id(&member);
    let registered = engine
        .handle_request_as(
            &phone,
            Request::PushRegister {
                device: registration(&own),
            },
        )
        .await;
    assert!(
        matches!(registered, Response::PushDevices { .. }),
        "{registered:?}"
    );
    let at = chrono::Utc::now().timestamp_millis();
    engine.push_tick(&[question(at, "ag-1", "q1")], at);
    settle().await;
    assert_eq!(script.sent.lock().unwrap().len(), 1, "granted: pushed");

    // An admin elsewhere withdraws it.
    let admin_home = tmp.path().join("admin");
    copy_dir(&mesh.home, &admin_home);
    let withdrawn = MeshStore::new(&admin_home)
        .with_key(mesh.key.clone())
        .ungrant(&member, &mesh.me, None, None, now())
        .unwrap();
    let applied = engine.apply_mesh_policy(&withdrawn).await;
    assert!(applied.is_ok(), "{applied:?}");
    let (Principal::Peer(device), Principal::Peer(relay)) = (&phone, &relay) else {
        unreachable!()
    };
    let mut relayed = device.clone();
    relayed.relay = Some(Box::new(relay.cert.clone()));
    let refused = engine
        .authorize_request(
            &Principal::Peer(relayed),
            &Request::PushUnregister { device_id: own },
        )
        .await;
    engine.push_tick(&[question(at, "ag-1", "q2")], at);
    settle().await;

    assert!(refused.is_err(), "a relay with no grant of its own");
    assert_eq!(script.sent.lock().unwrap().len(), 1, "withdrawn: no push");
    assert!(engine.push.devices().is_empty(), "and dropped");
}

/// #656 review: what `push_grant` answers beyond the grant itself. A local
/// deny and an expired certificate withdraw it; mesh state that can't be
/// read is `Unknown`, so nothing is dropped for it.
#[tokio::test]
async fn given_a_deny_an_expiry_or_an_unreadable_policy_should_answer_each_push_grant() {
    use crate::push::OwnerGrant;
    use pu_core::private_fs::write_private_file;
    let mesh = crate::test_helpers::TestMesh::read_only();
    let engine = Engine::new();
    let phone = mesh.member(MemberKind::Device, "phone", &["push_register"]);
    let ungranted = mesh.member(MemberKind::Device, "tablet", &[]);
    mesh.install(&engine);
    let member = phone.peer_member_id().unwrap();
    let Principal::Peer(peer) = &phone else {
        unreachable!()
    };
    let dir = pu_core::mesh::store::mesh_dir(&mesh.home);

    assert_eq!(engine.push_grant(member), OwnerGrant::Granted);
    assert_eq!(
        engine.push_grant(ungranted.peer_member_id().unwrap()),
        OwnerGrant::Withdrawn
    );

    // Only the clock moves: the last second in time, then the first after.
    let mut grants = engine.peer_grants().unwrap();
    grants.now = peer.cert.expires_at - 1;
    assert_eq!(push_grant_by(&grants, member), OwnerGrant::Granted);
    grants.now = peer.cert.expires_at;
    assert_eq!(push_grant_by(&grants, member), OwnerGrant::Withdrawn);

    let deny = serde_json::json!({"deny": [{"from": member, "ops": ["push_register"]}]});
    write_private_file(&dir.join("local.json"), deny.to_string().as_bytes()).unwrap();
    assert_eq!(engine.push_grant(member), OwnerGrant::Withdrawn);
    std::fs::remove_file(dir.join("local.json")).unwrap();
    assert_eq!(engine.push_grant(member), OwnerGrant::Granted);

    write_private_file(&dir.join("policy.json"), b"{}").unwrap();
    assert_eq!(engine.push_grant(member), OwnerGrant::Unknown);
}

/// #656 review: C2.3's removal for the other two callers. A machine removes
/// the registration it made with no grant, but no one else's; and a machine
/// that holds the grant relays an ungranted device's own removal.
#[tokio::test]
async fn given_an_ungranted_owner_should_unregister_itself_directly_or_through_a_granted_relay() {
    use crate::push::registry::tests::registration;
    let mesh = crate::test_helpers::TestMesh::read_only();
    let tmp = TempDir::new().unwrap();
    let engine = Engine::new().with_push_dir(tmp.path().join("push"));
    let machine = mesh.peer("machine", &[]);
    let phone = mesh.member(MemberKind::Device, "phone", &[]);
    let relay = mesh.peer("relay", &["push_register"]);
    mesh.install(&engine);
    let (Principal::Peer(device), Principal::Peer(by)) = (&phone, &relay) else {
        unreachable!()
    };
    let mut relayed = device.clone();
    relayed.relay = Some(Box::new(by.cert.clone()));
    let own = crate::principal::device_push_id(device.member_id());
    for (id, member) in [
        ("machine-0001", machine.peer_member_id()),
        (own.as_str(), phone.peer_member_id()),
        ("local-0001", None),
    ] {
        engine
            .push
            .register_as(registration(id), 1, member)
            .unwrap();
    }
    let unregister = |device_id: &str| Request::PushUnregister {
        device_id: device_id.into(),
    };

    let other = engine
        .handle_request_as(&machine, unregister("local-0001"))
        .await;
    let direct = engine
        .handle_request_as(&machine, unregister("machine-0001"))
        .await;
    let through = engine
        .handle_request_as(&Principal::Peer(relayed), unregister(&own))
        .await;

    assert!(
        matches!(&other, Response::Error { code, .. } if code == crate::principal::NOT_GRANTED),
        "{other:?}"
    );
    for answer in [direct, through] {
        assert!(
            matches!(&answer, Response::PushDevices { devices } if devices.is_empty()),
            "{answer:?}"
        );
    }
    let left: Vec<_> = engine
        .push
        .devices()
        .into_iter()
        .map(|device| device.device_id)
        .collect();
    assert_eq!(left, ["local-0001"]);
}

fn grant_of(from: &str, to: &str, ops: Vec<String>) -> pu_core::mesh::policy::Grant {
    pu_core::mesh::policy::Grant {
        from: from.into(),
        to: to.into(),
        ops,
        projects: None,
        expires_at: None,
    }
}

/// MESH-LOAD: an admin with no other machine to hear from signs v0.17's
/// preset grants as today's presets once; the next start signs nothing.
#[tokio::test]
async fn given_a_v017_view_grant_on_an_admin_should_sign_it_as_todays_view_once() {
    use crate::test_helpers::v017_view;
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("admin");
    let key = pu_core::identity::MemoryKey::generate();
    let admin = MeshStore::new(&home).with_key(key.clone());
    let (summary, _) = admin.create("admin", None, now()).unwrap();
    let custom = grant_of("d-phone", &summary.member_id, vec!["status".into()]);
    admin.grant(custom.clone(), now()).unwrap();
    admin
        .grant(grant_of("d-phone", &summary.member_id, v017_view()), now())
        .unwrap();
    let before = admin.policy().unwrap().unwrap();
    let view = pu_core::mesh::policy::presets::ops("view").unwrap();
    let expected: Vec<_> = before
        .grants
        .iter()
        .map(|grant| {
            if grant.ops == v017_view() {
                grant_of("d-phone", &summary.member_id, view.clone())
            } else {
                grant.clone()
            }
        })
        .collect();
    assert!(expected.contains(&custom));

    let start = async || {
        let engine = Engine::new();
        engine.set_machine_identity_for_test(key.clone());
        engine.init_mesh(&home);
        assert!(engine.mesh_spread().caught_up(&engine));
        engine.upgrade_preset_grants().await;
    };
    start().await;
    let policy = admin.policy().unwrap().unwrap();
    assert_eq!(policy.version, before.version + 1);
    assert_eq!(policy.grants, expected);
    assert_ne!(policy.grants, before.grants);

    start().await;
    assert_eq!(admin.policy().unwrap().unwrap(), policy);
}

/// MESH-LOAD: any policy an admin signs carries v0.17's preset grants as
/// today's, audited; a grant new in it is signed as it was asked for.
#[test]
fn given_a_v017_grant_already_held_the_next_policy_should_carry_todays() {
    use crate::test_helpers::v017_view;
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("admin");
    let admin = MeshStore::new(&home).with_key(pu_core::identity::MemoryKey::generate());
    let (summary, _) = admin.create("admin", None, now()).unwrap();
    let me = summary.member_id;
    let held = grant_of("d-phone", &me, v017_view());
    let asked = grant_of("d-tablet", &me, v017_view());
    admin.grant(held.clone(), now()).unwrap();
    assert!(admin.policy().unwrap().unwrap().grants.contains(&held));

    admin.grant(asked.clone(), now()).unwrap();
    let grants = admin.policy().unwrap().unwrap().grants;
    let view = pu_core::mesh::policy::presets::ops("view").unwrap();
    assert!(grants.contains(&grant_of("d-phone", &me, view)));
    assert!(grants.contains(&asked));
    assert!(!grants.contains(&held));
    let audit = std::fs::read_to_string(home.join("mesh/audit.log")).unwrap();
    assert!(audit.contains(&format!("d-phone->{me}")), "{audit}");
    assert!(!audit.contains(&format!("d-tablet->{me}")), "{audit}");
}

/// MESH-LOAD: a computer that isn't an admin signs nothing, even with
/// v0.17 preset grants in force.
#[tokio::test]
async fn given_a_v017_view_grant_on_a_member_should_leave_the_policy_alone() {
    use crate::test_helpers::{MeshComputer, v017_view};
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    a.store
        .grant(grant_of("d-phone", &b.member_id, v017_view()), now())
        .unwrap();
    let envelope = a.store.envelope().unwrap().unwrap();
    b.store.apply(&envelope).unwrap();

    b.engine.invalidate_mesh_edge();
    b.engine.upgrade_preset_grants().await;
    assert_eq!(b.store.envelope().unwrap().unwrap(), envelope);
}

/// A13: an added admin removes a member as a founding one, which hasn't
/// heard, ends its role. A machine that had taken the removal lets the
/// member in again, like everyone else.
#[tokio::test]
async fn given_a_removal_that_ends_with_its_maker_should_let_the_member_in_again() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let x = MeshComputer::join(&a, "x");
    let m = MeshComputer::join(&a, "m");
    let at = crate::mesh::unix_now();
    let key = b.engine.machine_identity().unwrap().unwrap();
    let added = a.store.add_admin(key.public_key_spki(), at).unwrap();
    for machine in [&b, &m] {
        machine.engine.apply_mesh_policy(&added).await.unwrap();
    }
    let (spite, _) = b.store.revoke(&x.member_id, "spite", None, at).unwrap();
    m.engine.learn_mesh_policy(&spite).await;
    let cert = x.store.own_member(at).unwrap().unwrap();
    assert!(m.engine.admit_peer(&cert).is_err());

    let stopped = a.store.stop_admin(&b.member_id, at).unwrap();
    m.engine.learn_mesh_policy(&stopped).await;

    assert!(m.engine.admit_peer(&cert).is_ok());
    assert_eq!(m.store.envelope().unwrap(), a.store.envelope().unwrap());
}

/// A founding admin is let in by its key: whatever an added admin's roster
/// says of its certificate, it keeps its sessions.
#[tokio::test]
async fn given_a_changed_roster_entry_should_still_let_a_founding_admin_in() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let m = MeshComputer::join(&a, "m");
    let at = crate::mesh::unix_now();
    let key = b.engine.machine_identity().unwrap().unwrap();
    let added = a.store.add_admin(key.public_key_spki(), at).unwrap();
    for machine in [&b, &m] {
        machine.engine.apply_mesh_policy(&added).await.unwrap();
    }
    let mut policy = b.store.policy().unwrap().unwrap().next(at);
    let entry = policy.members.iter_mut().find(|e| e.id == a.member_id);
    entry.unwrap().cert_serial = "00".repeat(16);
    let changed = policy.sign(key.as_ref(), &added.admins).unwrap();
    m.engine.apply_mesh_policy(&changed).await.unwrap();

    let cert = a.store.own_member(at).unwrap().unwrap();
    assert!(m.engine.admit_peer(&cert).is_ok());
    // Revoked by its certificate, as an entry held from before might be.
    let revoked = Revoked::new(None, Some("00".repeat(16)), at, "held");
    let policy = m.store.policy().unwrap().unwrap();
    assert!(super::revoked_members(&[revoked], Some(&policy), None).is_empty());
}

/// Only the recovery key shuts a founding admin out, and it does, though its
/// certificate is still valid.
#[tokio::test]
async fn given_the_recovery_key_should_refuse_a_founding_admins_valid_certificate() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let m = MeshComputer::join(&a, "m");
    let at = crate::mesh::unix_now();
    let recovered = b.recover(&a);
    m.engine.apply_mesh_policy(&recovered).await.unwrap();
    let cert = a.store.own_member(at).unwrap().unwrap();
    assert!(m.engine.admit_peer(&cert).is_ok());

    let with_key = pu_core::mesh::store::WithRecoveryKey {
        paper_key: a.paper.as_deref().unwrap(),
        keep: &[],
        drop: &[],
    };
    let (removed, _) = b
        .store
        .revoke(&a.member_id, "lost", Some(&with_key), at)
        .unwrap();
    m.engine.apply_mesh_policy(&removed).await.unwrap();
    let trust = m.engine.mesh_identity().unwrap().trust;
    let own = a.engine.mesh_identity().unwrap();
    assert!(trust.verify(&own.me.cert_der, at).is_ok(), "still valid");
    assert!(m.engine.admit_peer(&cert).is_err());
}

/// Plan A22 and A24: the status says who is an admin and how; an added one
/// can be stopped by request and stays in the mesh; a founding one takes the
/// recovery key.
#[tokio::test]
async fn given_an_added_admin_should_say_who_added_it_and_stop_it() {
    use crate::test_helpers::MeshComputer;
    let a = MeshComputer::create();
    let b = MeshComputer::join(&a, "b");
    let key = b.engine.machine_identity().unwrap().unwrap();
    let added = a
        .store
        .add_admin(key.public_key_spki(), crate::mesh::unix_now())
        .unwrap();
    b.engine.apply_mesh_policy(&added).await.unwrap();
    let stop = |member: &str| Request::MeshStopAdmin {
        member: member.into(),
    };
    let status = |of: &MeshComputer| {
        let engine = of.engine.clone();
        async move {
            match engine.handle_request(Request::MeshStatus).await {
                Response::MeshResult {
                    mesh: Some(mesh),
                    admins: Some(admins),
                    ..
                } => (mesh, admins),
                other => panic!("{other:?}"),
            }
        }
    };

    let (mesh, admins) = status(&b).await;
    assert!(mesh.admin && !mesh.founding && !mesh.root_key);
    let of = |id: &str| admins.iter().find(|admin| admin.member_id == id).unwrap();
    assert!(of(&a.member_id).founding && of(&a.member_id).added_by.is_none());
    assert!(!of(&b.member_id).founding);
    assert_eq!(of(&b.member_id).added_by.as_ref(), Some(&a.member_id));
    let (mesh, _) = status(&a).await;
    assert!(mesh.admin && mesh.founding && mesh.root_key);

    let reply = b.engine.handle_request(stop(&a.member_id)).await;
    let Response::Error { code, .. } = &reply else {
        panic!("{reply:?}")
    };
    assert_eq!(code, crate::engine_state::codes::RECOVERY_KEY_NEEDED);

    let reply = a.engine.handle_request(stop("b")).await;
    let Response::MeshPolicyResult { version, .. } = reply else {
        panic!("{reply:?}")
    };
    let (_, admins) = status(&a).await;
    assert_eq!(admins.len(), 1);
    let policy = a.engine.mesh_policy().unwrap();
    assert!(
        policy.member(&b.member_id).is_some(),
        "it stays in the mesh"
    );
    let again = a.engine.handle_request(stop("b")).await;
    assert!(
        matches!(again, Response::MeshPolicyResult { version: same, .. } if same == version),
        "{again:?}"
    );
}

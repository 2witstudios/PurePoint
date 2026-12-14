use super::*;

#[test]
fn given_a_command_without_address_support_should_say_so() {
    assert_eq!(
        not_addressable("spawn"),
        "`pu spawn` does not take a machine address"
    );
}

// Labels (C30).

const MINI: Option<(&str, &str)> = Some(("m-mini", "mini"));

#[test]
fn given_a_remote_call_should_label_ids_as_addresses_and_leave_local_ones() {
    assert_eq!(label_for(MINI, "ag-x"), "mini:ag-x");
    assert_eq!(label_for(None, "ag-x"), "ag-x");
    // A label parses back to the same computer and ID.
    let labelled = label_for(MINI, "ag-x");
    let back = parse(&labelled).unwrap();
    assert_eq!((back.machine, back.id), ("mini", "ag-x"));
}

#[test]
fn given_remote_json_should_add_the_routes_machine_over_any_the_target_sent() {
    let mut value =
        serde_json::json!({"type": "logs_result", "machine": {"member_id": "m-forged"}});
    add_machine_for(MINI, &mut value);
    assert_eq!(
        value["machine"],
        serde_json::json!({"member_id": "m-mini", "name": "mini", "local": false})
    );
    let mut local = serde_json::json!({"type": "logs_result"});
    add_machine_for(None, &mut local);
    assert!(local.get("machine").is_none());
}

#[test]
fn given_a_remote_kill_or_logs_should_label_their_ids_for_text() {
    use pu_core::protocol::Response;
    let kill = Response::KillResult {
        killed: vec!["ag-a".into()],
        exit_codes: Default::default(),
        skipped: vec!["ag-b".into()],
    };
    let Some(Response::KillResult {
        killed, skipped, ..
    }) = label_text_for(MINI, &kill)
    else {
        panic!()
    };
    assert_eq!(
        (killed, skipped),
        (vec!["mini:ag-a".to_string()], vec!["mini:ag-b".to_string()])
    );
    let logs = Response::LogsResult {
        agent_id: "ag-a".into(),
        data: String::new(),
    };
    assert!(matches!(
        label_text_for(MINI, &logs),
        Some(Response::LogsResult { agent_id, .. }) if agent_id == "mini:ag-a"
    ));
    assert!(label_text_for(None, &logs).is_none());
}

// Ruling 12.4: only `MeshResult { mesh: None }` means no mesh.

#[cfg(unix)]
async fn answering(reply: serde_json::Value) -> (tempfile::TempDir, std::path::PathBuf) {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("d.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
            let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
        }
    });
    (dir, socket)
}

#[cfg(unix)]
#[tokio::test]
async fn given_no_mesh_or_a_daemon_error_should_tell_them_apart() {
    let (_dir, socket) = answering(serde_json::json!({"type": "mesh_result", "mesh": null})).await;
    assert!(local_mesh(&socket).await.unwrap().is_none());
    let (_dir, socket) =
        answering(serde_json::json!({"type": "error", "code": "BUSY", "message": "busy"})).await;
    let error = local_mesh(&socket).await.unwrap_err().to_string();
    assert!(error.contains("BUSY"), "{error}");
    let (_dir, socket) = answering(serde_json::json!({"type": "ok"})).await;
    assert!(local_mesh(&socket).await.is_err());
}

#[test]
fn given_a_membership_marker_beside_the_socket_should_report_a_mesh() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    assert!(!has_membership(&socket));
    let mesh = pu_core::mesh::store::mesh_dir(dir.path());
    std::fs::create_dir_all(&mesh).unwrap();
    std::fs::write(mesh.join("member.pem"), "").unwrap();
    assert!(!has_membership(&socket), "root.pem is the marker");
    std::fs::write(mesh.join("root.pem"), "").unwrap();
    assert!(has_membership(&socket));
}

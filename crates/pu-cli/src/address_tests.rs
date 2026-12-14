use super::*;

fn computer(id: &str, name: &str) -> RosterEntry {
    RosterEntry {
        id: id.into(),
        kind: MemberKind::Computer,
        name: name.into(),
        cert_serial: "01".into(),
        admin: false,
    }
}

fn device(id: &str, name: &str) -> RosterEntry {
    RosterEntry {
        kind: MemberKind::Device,
        ..computer(id, name)
    }
}

fn ssh(name: &str) -> Machine {
    Machine {
        id: "00000000-0000-0000-0000-000000000000".into(),
        name: name.into(),
        ssh_host: format!("{name}.lan"),
    }
}

fn roster() -> Vec<RosterEntry> {
    vec![
        computer("m-me", "laptop"),
        computer("m-mini", "mini"),
        computer("m-studio", "studio"),
        device("d-phone", "phone"),
    ]
}

fn mesh(roster: &[RosterEntry]) -> Option<MeshView<'_>> {
    Some(MeshView { me: "m-me", roster })
}

// Grammar.

#[test]
fn given_a_machine_and_an_agent_id_should_parse_an_agent_address() {
    assert_eq!(
        parse("mini:ag-9ljmf7hw"),
        Some(Address {
            machine: "mini",
            id: "ag-9ljmf7hw",
            kind: IdKind::Agent
        })
    );
    assert_eq!(parse("m-abc:wt-8j7wento").unwrap().kind, IdKind::Worktree);
}

#[test]
fn given_paths_and_drive_letters_should_not_parse() {
    for arg in [
        r"C:\Users\me\repo",
        "C:/Users/me/repo",
        "/Users/me/repo",
        "./ag-x",
        "ag-9ljmf7hw",
        "wt-8j7wento",
        "mini:",
        ":ag-x",
        "mini:ag-",
        "mini:ag-x/y",
        "mini:ag-x:y",
        "mini:pt-x",
        "mini:AG-x",
        "my mini:ag-x",
        "https://host:ag-x",
    ] {
        assert_eq!(parse(arg), None, "{arg}");
    }
}

#[test]
fn given_more_than_one_colon_should_split_at_the_first() {
    // The machine part is everything before the first colon; the rest must
    // be a whole ID, so `a:b:ag-x` is not an address.
    assert_eq!(parse("a:b:ag-x"), None);
}

// Resolution order.

#[test]
fn given_local_or_this_computers_id_or_name_should_resolve_to_this_computer() {
    let roster = roster();
    let places = Places {
        mesh: mesh(&roster),
        ssh: &[],
    };
    for machine in ["local", "m-me", "laptop"] {
        assert_eq!(resolve(machine, places), Ok(Target::Local), "{machine}");
    }
    // `local` means this computer outside a mesh too.
    let alone = Places {
        mesh: None,
        ssh: &[],
    };
    assert_eq!(resolve("local", alone), Ok(Target::Local));
}

#[test]
fn given_a_roster_computer_by_id_or_name_should_resolve_to_the_mesh() {
    let roster = roster();
    let places = Places {
        mesh: mesh(&roster),
        ssh: &[],
    };
    let mini = Target::Mesh {
        member_id: "m-mini".into(),
        name: "mini".into(),
        shadows_ssh: false,
    };
    assert_eq!(resolve("mini", places), Ok(mini.clone()));
    assert_eq!(resolve("m-mini", places), Ok(mini));
}

#[test]
fn given_a_different_case_should_not_match_a_roster_name() {
    let roster = roster();
    let places = Places {
        mesh: mesh(&roster),
        ssh: &[],
    };
    assert_eq!(resolve("Mini", places).unwrap_err().code, UNKNOWN_MACHINE);
}

#[test]
fn given_a_device_should_not_be_an_address_target() {
    // Devices are addressed in P5; a device name falls through.
    let roster = roster();
    let places = Places {
        mesh: mesh(&roster),
        ssh: &[],
    };
    assert_eq!(resolve("phone", places).unwrap_err().code, UNKNOWN_MACHINE);
    assert_eq!(
        resolve("d-phone", places).unwrap_err().code,
        UNKNOWN_MACHINE
    );
}

#[test]
fn given_a_name_only_registered_for_ssh_should_resolve_to_ssh() {
    let roster = roster();
    let machines = [ssh("buildbox")];
    let in_mesh = Places {
        mesh: mesh(&roster),
        ssh: &machines,
    };
    let not_in_mesh = Places {
        mesh: None,
        ssh: &machines,
    };
    for places in [in_mesh, not_in_mesh] {
        assert_eq!(
            resolve("buildbox", places),
            Ok(Target::Ssh {
                name: "buildbox".into()
            })
        );
    }
}

#[test]
fn given_a_name_in_both_the_roster_and_ssh_should_go_mesh_first_with_a_note() {
    let roster = roster();
    let machines = [ssh("studio")];
    let places = Places {
        mesh: mesh(&roster),
        ssh: &machines,
    };
    let target = resolve("studio", places).unwrap();
    assert_eq!(
        target,
        Target::Mesh {
            member_id: "m-studio".into(),
            name: "studio".into(),
            shadows_ssh: true,
        }
    );
    let note = target.note().unwrap();
    assert!(
        note.contains("using the mesh") && note.contains("--machine studio"),
        "{note}"
    );
    // No tie, no note.
    assert_eq!(resolve("mini", places).unwrap().note(), None);
}

#[test]
fn given_an_unknown_machine_should_name_where_it_looked() {
    let roster = roster();
    let machines = [ssh("buildbox")];
    let error = resolve(
        "nowhere",
        Places {
            mesh: mesh(&roster),
            ssh: &machines,
        },
    )
    .unwrap_err();
    assert_eq!(error.code, UNKNOWN_MACHINE);
    for part in ["\"nowhere\"", "laptop, mini, studio", "buildbox", "`local`"] {
        assert!(error.message.contains(part), "{part}: {}", error.message);
    }
    assert!(!error.message.contains("phone"), "{}", error.message);
    let alone = resolve(
        "nowhere",
        Places {
            mesh: None,
            ssh: &[],
        },
    )
    .unwrap_err();
    assert!(
        alone.message.contains("not in one") && alone.message.contains("(none)"),
        "{}",
        alone.message
    );
}

#[test]
fn given_two_roster_computers_with_one_name_should_ask_for_the_member_id() {
    // C19 keeps names unique; a hand-edited or stale roster must not pick one.
    let roster = vec![
        computer("m-me", "laptop"),
        computer("m-a", "twin"),
        computer("m-b", "twin"),
    ];
    let error = resolve(
        "twin",
        Places {
            mesh: mesh(&roster),
            ssh: &[],
        },
    )
    .unwrap_err();
    assert!(error.message.contains("m-a, m-b"), "{}", error.message);
    assert_eq!(
        resolve(
            "m-b",
            Places {
                mesh: mesh(&roster),
                ssh: &[]
            }
        )
        .unwrap(),
        Target::Mesh {
            member_id: "m-b".into(),
            name: "twin".into(),
            shadows_ssh: false
        }
    );
}

// Flags.

#[test]
fn given_machine_flag_and_address_should_require_the_same_computer() {
    let address = parse("mini:ag-x").unwrap();
    assert!(check_machine_flag("mini", &address).is_ok());
    let error = check_machine_flag("studio", &address).unwrap_err();
    assert!(error.contains("different computers"), "{error}");
}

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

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
    let mesh_target = Target::Mesh {
        member_id: "m-mini".into(),
        name: "mini".into(),
        shadows_ssh: false,
    };
    assert!(check_machine_flag("mini", &address, &mesh_target).is_ok());
    assert!(check_machine_flag("studio", &address, &mesh_target).is_err());
    let address = parse("buildbox:ag-x").unwrap();
    let ssh_target = Target::Ssh {
        name: "buildbox".into(),
    };
    assert!(check_machine_flag("buildbox", &address, &ssh_target).is_ok());
}

#[test]
fn given_a_command_without_address_support_should_say_so() {
    assert_eq!(
        not_addressable("spawn"),
        "`pu spawn` does not take a machine address"
    );
}

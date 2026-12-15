use super::*;

fn computer(id: &str, name: &str) -> RosterEntry {
    RosterEntry {
        id: id.into(),
        kind: MemberKind::Computer,
        name: name.into(),
        cert_serial: "01".into(),
        admin: false,
        cert_not_after: None,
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
        member_id: None,
        trusted: false,
    }
}

fn trusted(name: &str) -> Machine {
    Machine {
        trusted: true,
        ..ssh(name)
    }
}

fn enrolled(name: &str, member_id: &str) -> Machine {
    Machine {
        member_id: Some(member_id.into()),
        ..ssh(name)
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
fn given_a_trusted_ssh_machine_should_resolve_to_its_raw_forward() {
    let roster = roster();
    let machines = [trusted("buildbox")];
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
    assert!(note.contains("using the mesh computer"), "{note}");
    // No tie, no note.
    assert_eq!(resolve("mini", places).unwrap().note(), None);
}

#[test]
fn given_an_ssh_machine_enrolled_as_a_roster_computer_should_be_that_computer() {
    let roster = roster();
    let machines = [enrolled("box", "m-mini"), enrolled("studio", "m-studio")];
    let places = Places {
        mesh: mesh(&roster),
        ssh: &machines,
    };
    let mini = Target::Mesh {
        member_id: "m-mini".into(),
        name: "mini".into(),
        shadows_ssh: false,
    };
    assert_eq!(resolve("box", places), Ok(mini));
    // The same computer under both names: no tie, no note (R14).
    let studio = resolve("studio", places).unwrap();
    assert_eq!(studio.note(), None);
}

#[test]
fn given_an_ssh_machine_neither_trusted_nor_enrolled_should_say_how_to_reach_it() {
    let roster = roster();
    let machines = [ssh("spare"), enrolled("gone", "m-gone")];
    for mesh in [mesh(&roster), None] {
        let places = Places {
            mesh,
            ssh: &machines,
        };
        let spare = resolve("spare", places).unwrap_err();
        assert_eq!(spare.code, NOT_ENROLLED);
        assert!(
            spare.message.contains("pu mesh join --ssh spare")
                && spare.message.contains("pu machine trust spare"),
            "{}",
            spare.message
        );
        let gone = resolve("gone", places).unwrap_err();
        assert_eq!(gone.code, NOT_ENROLLED);
        assert!(gone.message.contains("m-gone"), "{}", gone.message);
    }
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

// The shared table (docs/reference/fixtures/machine-address), which the
// clients load too (MESH-ISSUE.31).

const FIXTURE: &str =
    include_str!("../../../../docs/reference/fixtures/machine-address/addresses.json");

fn fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn text(value: &serde_json::Value) -> &str {
    value.as_str().unwrap()
}

#[test]
fn given_the_shared_table_should_parse_exactly_its_addresses() {
    let fixture = fixture();
    for case in fixture["parse"]["accept"].as_array().unwrap() {
        let arg = text(&case["arg"]);
        let kind = match text(&case["kind"]) {
            "agent" => IdKind::Agent,
            "worktree" => IdKind::Worktree,
            other => panic!("kind {other}"),
        };
        assert_eq!(
            parse(arg),
            Some(Address {
                machine: text(&case["machine"]),
                id: text(&case["id"]),
                kind,
            }),
            "accept {arg}"
        );
    }
    for case in fixture["parse"]["reject"].as_array().unwrap() {
        let arg = text(&case["arg"]);
        assert_eq!(parse(arg), None, "reject {arg}: {}", case["why"]);
    }
}

#[test]
fn given_the_shared_table_should_resolve_each_machine_as_it_says() {
    let fixture = fixture();
    let resolve_table = &fixture["resolve"];
    let cases = resolve_table["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = text(&case["name"]);
        let place = &resolve_table["places"][text(&case["places"])];
        let roster: Option<Vec<RosterEntry>> = place["roster"].as_array().map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let member = computer(text(&entry["id"]), text(&entry["name"]));
                    match text(&entry["kind"]) {
                        "computer" => member,
                        "device" => RosterEntry {
                            kind: MemberKind::Device,
                            ..member
                        },
                        other => panic!("{name}: kind {other}"),
                    }
                })
                .collect()
        });
        let machines: Vec<Machine> = place["ssh"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| Machine {
                member_id: m["member_id"].as_str().map(str::to_string),
                trusted: m["trusted"].as_bool().unwrap_or(false),
                ..ssh(text(&m["name"]))
            })
            .collect();
        let places = Places {
            mesh: roster.as_deref().map(|roster| MeshView {
                me: text(&place["me"]),
                roster,
            }),
            ssh: &machines,
        };
        let got = resolve(text(&case["machine"]), places);
        let expect = &case["expect"];
        if let Some(code) = expect["error"].as_str() {
            let error = got.expect_err(name);
            assert_eq!(error.code, code, "{name}");
            for part in expect["contains"].as_array().into_iter().flatten() {
                assert!(
                    error.message.contains(text(part)),
                    "{name}: {}",
                    error.message
                );
            }
            for part in expect["excludes"].as_array().into_iter().flatten() {
                assert!(
                    !error.message.contains(text(part)),
                    "{name}: {}",
                    error.message
                );
            }
            continue;
        }
        let want = match text(&expect["target"]) {
            "local" => Target::Local,
            "mesh" => Target::Mesh {
                member_id: text(&expect["member_id"]).into(),
                name: text(&expect["name"]).into(),
                shadows_ssh: expect["shadows_ssh"].as_bool().unwrap(),
            },
            "ssh" => Target::Ssh {
                name: text(&expect["name"]).into(),
            },
            other => panic!("{name}: target {other}"),
        };
        assert_eq!(got, Ok(want), "{name}");
    }
}

#[test]
fn given_the_shared_table_should_check_machine_flags_as_it_says() {
    for case in fixture()["flag"].as_array().unwrap() {
        let address = parse(text(&case["address"])).unwrap();
        assert_eq!(
            check_machine_flag(text(&case["flag"]), &address).is_ok(),
            case["ok"].as_bool().unwrap(),
            "{case}"
        );
    }
}

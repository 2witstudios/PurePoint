use super::*;
use crate::mesh::root::{MemberCert, MemberKind, MeshRoot};

fn peer(id: &str, kind: MemberKind, serial: &str) -> MemberCert {
    MemberCert {
        member_id: id.into(),
        kind,
        mesh_id: "x-test".into(),
        serial: serial.into(),
        spki: Vec::new(),
        se_spki: None,
        expires_at: i64::MAX,
    }
}

fn entry(id: &str, kind: MemberKind, serial: &str, admin: bool) -> RosterEntry {
    RosterEntry {
        id: id.into(),
        kind,
        name: id.into(),
        cert_serial: serial.into(),
        admin,
        cert_not_after: None,
    }
}

#[test]
fn given_a_forked_lineage_should_refuse_a_higher_version_that_drops_a_revocation() {
    let root = MeshRoot::generate().unwrap();
    let mut v5 = policy();
    v5.mesh_id = root.mesh_id().into();
    v5.version = 5;
    // Admin A revokes m-two as v6; admin B, still on v5, signs its own v6
    // and then v7 without the revocation.
    let mut a6 = v5.next(300);
    a6.revoked.push(Revoked {
        id: Some("m-two".into()),
        cert_serial: Some("02".into()),
        at: 300,
        reason: "lost".into(),
    });
    let b7 = v5.next(310).next(320).sign(&root).unwrap();
    let error = b7
        .verify_newer(root.spki(), root.mesh_id(), Some(&a6))
        .unwrap_err();
    assert!(error.to_string().contains("drops a revocation"), "{error}");
    // A later policy that keeps it is applied.
    let a7 = a6.next(330).sign(&root).unwrap();
    assert_eq!(
        a7.verify_newer(root.spki(), root.mesh_id(), Some(&a6))
            .unwrap()
            .version,
        7
    );
}

fn policy() -> Policy {
    let mut policy = Policy::initial(
        "x-test",
        "home",
        entry("m-admin", MemberKind::Computer, "01", true),
        100,
    );
    policy
        .members
        .push(entry("m-two", MemberKind::Computer, "02", false));
    policy
        .members
        .push(entry("d-phone", MemberKind::Device, "03", false));
    policy
}

#[test]
fn given_a_signed_policy_should_verify_it_and_refuse_tampering_rollback_or_unknown_formats() {
    let root = MeshRoot::generate().unwrap();
    let mut policy = policy();
    policy.mesh_id = root.mesh_id().into();
    let envelope = policy.sign(&root).unwrap();
    assert_eq!(
        envelope.verify(root.spki(), root.mesh_id()).unwrap(),
        policy
    );

    let mut tampered = envelope.clone();
    tampered.policy["version"] = serde_json::json!(9);
    assert!(tampered.verify(root.spki(), root.mesh_id()).is_err());

    let other = MeshRoot::generate().unwrap();
    assert!(envelope.verify(other.spki(), root.mesh_id()).is_err());
    assert!(envelope.verify(root.spki(), other.mesh_id()).is_err());

    assert!(
        envelope
            .verify_newer(root.spki(), root.mesh_id(), Some(&policy))
            .is_err(),
        "same version"
    );
    let v2 = policy.next(200);
    assert!(
        envelope
            .verify_newer(root.spki(), root.mesh_id(), Some(&v2))
            .is_err(),
        "rollback"
    );
    let next = v2.sign(&root).unwrap();
    assert_eq!(
        next.verify_newer(root.spki(), root.mesh_id(), Some(&policy))
            .unwrap()
            .version,
        2
    );

    for (format, alg) in [(2, ALG), (FORMAT, "ES384")] {
        let mut unknown = envelope.clone();
        unknown.format = format;
        unknown.alg = alg.into();
        assert!(unknown.verify(root.spki(), root.mesh_id()).is_err());
    }
}

#[test]
fn given_the_initial_policy_should_allow_only_default_reads_between_computers() {
    let policy = policy();
    let local = LocalRestrictions::default();
    let two = peer("m-two", MemberKind::Computer, "02");
    for op in DEFAULT_READS {
        assert_eq!(
            authorize(&policy, &local, &two, "m-admin", op, ProjectScope::None, 0),
            Decision::Allowed
        );
    }
    assert_eq!(
        authorize(
            &policy,
            &local,
            &two,
            "m-admin",
            "spawn",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
    let phone = peer("d-phone", MemberKind::Device, "03");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &phone,
            "m-two",
            "status",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
    let admin = peer("m-admin", MemberKind::Computer, "01");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &admin,
            "m-two",
            "spawn",
            ProjectScope::None,
            0
        ),
        Decision::Allowed
    );
}

#[test]
fn given_a_grant_should_honour_its_target_ops_projects_and_expiry() {
    let mut policy = policy();
    policy.grants.push(Grant {
        from: ALL_DEVICES.into(),
        to: "m-two".into(),
        ops: vec!["spawn".into()],
        projects: Some(vec!["p-one".into()]),
        expires_at: Some(1_000),
    });
    let local = LocalRestrictions::default();
    let phone = peer("d-phone", MemberKind::Device, "03");
    let call = |to, op, project: Option<&str>, now| {
        let project = project.map_or(ProjectScope::None, ProjectScope::Id);
        authorize(&policy, &local, &phone, to, op, project, now)
    };
    assert_eq!(call("m-two", "spawn", Some("p-one"), 10), Decision::Allowed);
    assert_eq!(
        call("m-two", "spawn", Some("p-two"), 10),
        Decision::NotGranted
    );
    assert_eq!(call("m-two", "spawn", None, 10), Decision::NotGranted);
    assert_eq!(
        call("m-admin", "spawn", Some("p-one"), 10),
        Decision::NotGranted
    );
    assert_eq!(
        call("m-two", "kill", Some("p-one"), 10),
        Decision::NotGranted
    );
    assert_eq!(
        call("m-two", "spawn", Some("p-one"), 1_000),
        Decision::NotGranted
    );
}

#[test]
fn given_a_local_deny_should_narrow_even_an_admin_and_never_widen() {
    let policy = policy();
    let local = LocalRestrictions {
        deny: vec![Deny {
            from: Some("m-admin".into()),
            ops: Some(vec!["spawn".into()]),
            projects: None,
        }],
    };
    let admin = peer("m-admin", MemberKind::Computer, "01");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &admin,
            "m-two",
            "spawn",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
    assert_eq!(
        authorize(
            &policy,
            &local,
            &admin,
            "m-two",
            "kill",
            ProjectScope::None,
            0
        ),
        Decision::Allowed
    );
}

#[test]
fn given_a_revoked_or_unknown_certificate_should_refuse_mutations() {
    let mut policy = policy();
    policy.revoked.push(Revoked {
        id: Some("m-two".into()),
        cert_serial: None,
        at: 5,
        reason: "lost".into(),
    });
    let local = LocalRestrictions::default();
    let two = peer("m-two", MemberKind::Computer, "02");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &two,
            "m-admin",
            "status",
            ProjectScope::None,
            0
        ),
        Decision::Revoked
    );
    // A certificate this (possibly stale) roster does not know: reads only.
    let newcomer = peer("m-new", MemberKind::Computer, "09");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &newcomer,
            "m-admin",
            "status",
            ProjectScope::None,
            0
        ),
        Decision::Allowed
    );
    assert_eq!(
        authorize(
            &policy,
            &local,
            &newcomer,
            "m-admin",
            "spawn",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
    // A reissued certificate for a known ID is not the rostered one.
    let reissued = peer("m-admin", MemberKind::Computer, "99");
    assert_eq!(
        authorize(
            &policy,
            &local,
            &reissued,
            "m-two",
            "spawn",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
}

/// C19 Rev 2.4.1: a float anywhere in the policy, or an integer above
/// 2^53 − 1, makes it malformed, signed or not.
#[test]
fn given_a_float_or_an_unsafe_integer_in_the_policy_should_refuse_it_as_malformed() {
    let root = MeshRoot::generate().unwrap();
    let mut policy = policy();
    policy.mesh_id = root.mesh_id().into();
    let envelope = policy.sign(&root).unwrap();
    for (field, value) in [
        ("issued_at", serde_json::json!(100.0)),
        ("version", serde_json::json!(1.5)),
        (
            "version",
            serde_json::json!(crate::mesh::jcs::MAX_SAFE_INTEGER + 1),
        ),
    ] {
        let mut bad = envelope.clone();
        bad.policy[field] = value;
        let error = bad.verify(root.spki(), root.mesh_id()).unwrap_err();
        assert!(error.to_string().contains("canonical"), "{field}: {error}");
    }
    let mut unsafe_version = policy.clone();
    unsafe_version.version = crate::mesh::jcs::MAX_SAFE_INTEGER + 1;
    assert!(unsafe_version.sign(&root).is_err(), "never signed");
}

/// Review #1: a deny naming projects matches a project this computer cannot
/// identify (fail closed), never an operation about no project; a grant
/// naming projects covers neither.
#[test]
fn given_an_unidentified_project_should_match_a_project_deny_and_no_project_grant() {
    let mut policy = policy();
    policy.grants.push(Grant {
        from: ALL_DEVICES.into(),
        to: "m-two".into(),
        ops: vec!["spawn".into()],
        projects: Some(vec!["p-one".into()]),
        expires_at: None,
    });
    let local = LocalRestrictions {
        deny: vec![Deny {
            from: Some("m-admin".into()),
            ops: Some(vec!["spawn".into()]),
            projects: Some(vec!["p-secret".into()]),
        }],
    };
    let admin = peer("m-admin", MemberKind::Computer, "01");
    let phone = peer("d-phone", MemberKind::Device, "03");
    let as_admin = |project| authorize(&policy, &local, &admin, "m-two", "spawn", project, 0);
    let as_phone = |project| authorize(&policy, &local, &phone, "m-two", "spawn", project, 0);

    assert_eq!(as_admin(ProjectScope::Id("p-secret")), Decision::NotGranted);
    assert_eq!(as_admin(ProjectScope::Unknown), Decision::NotGranted);
    assert_eq!(as_admin(ProjectScope::Id("p-other")), Decision::Allowed);
    assert_eq!(as_admin(ProjectScope::None), Decision::Allowed);
    assert_eq!(as_phone(ProjectScope::Id("p-one")), Decision::Allowed);
    assert_eq!(as_phone(ProjectScope::Unknown), Decision::NotGranted);
    assert_eq!(as_phone(ProjectScope::None), Decision::NotGranted);
}

/// P3 rulings 6 and 12.5: the four P3 reads are the implicit baseline between roster
/// computers, so a policy signed before P3 (granting only status, read and
/// logs) allows them with no re-signing; a local deny still removes one, and
/// nothing beyond reads is implied.
#[test]
fn given_a_pre_p3_policy_should_allow_the_widened_reads_unless_denied_locally() {
    let mut policy = policy();
    for grant in &mut policy.grants {
        grant.ops = vec!["status".into(), "read".into(), "logs".into()];
    }
    let two = peer("m-two", MemberKind::Computer, "02");
    let allow = |local: &LocalRestrictions, op: &str| {
        authorize(&policy, local, &two, "m-admin", op, ProjectScope::None, 0)
    };
    let none = LocalRestrictions::default();
    for op in ["health", "inventory", "resolve_agent", "agent_health"] {
        assert_eq!(allow(&none, op), Decision::Allowed, "{op}");
    }
    for op in ["input", "conversation_submit", "kill", "attach"] {
        assert_eq!(allow(&none, op), Decision::NotGranted, "{op}");
    }
    let deny_inventory = LocalRestrictions {
        deny: vec![Deny {
            from: Some("m-two".into()),
            ops: Some(vec!["inventory".into()]),
            projects: None,
        }],
    };
    assert_eq!(allow(&deny_inventory, "inventory"), Decision::NotGranted);
    assert_eq!(allow(&deny_inventory, "health"), Decision::Allowed);
    // Ruling 12.5: status, read and logs are signed-policy only, so an
    // admin who re-signs without `read` takes it away; the P3 reads stay.
    let mut narrowed = policy.clone();
    for grant in &mut narrowed.grants {
        grant.ops.retain(|op| op != "read");
    }
    let ask = |op: &str| authorize(&narrowed, &none, &two, "m-admin", op, ProjectScope::None, 0);
    assert_eq!(ask("read"), Decision::NotGranted);
    assert_eq!(ask("status"), Decision::Allowed);
    assert_eq!(ask("health"), Decision::Allowed);
    // A device gets no baseline.
    let phone = peer("d-phone", MemberKind::Device, "03");
    assert_eq!(
        authorize(
            &policy,
            &none,
            &phone,
            "m-admin",
            "inventory",
            ProjectScope::None,
            0
        ),
        Decision::NotGranted
    );
}

/// C33 (Rev 2.7 R3): `hub_addresses` is signed; a policy without it signs
/// exactly as before P4; and a member that doesn't know a field still
/// verifies the envelope, because the signature covers the raw policy.
#[test]
fn given_hub_addresses_should_sign_them_and_stay_readable_by_older_members() {
    let root = MeshRoot::generate().unwrap();
    let mut policy = policy();
    policy.mesh_id = root.mesh_id().into();
    let before = policy.sign(&root).unwrap();
    assert!(
        before.policy.get("hub_addresses").is_none(),
        "absent when empty"
    );

    policy.hub = Some("m-admin".into());
    policy.hub_addresses = vec!["hub.example.net:47950".into()];
    let envelope = policy.sign(&root).unwrap();
    assert_eq!(
        envelope.verify(root.spki(), root.mesh_id()).unwrap(),
        policy
    );
    let mut moved = envelope.clone();
    moved.policy["hub_addresses"] = serde_json::json!(["evil.example:47950"]);
    assert!(
        moved.verify(root.spki(), root.mesh_id()).is_err(),
        "tampering"
    );

    // An older member: the same envelope with a field it doesn't know.
    let mut later = policy.clone();
    later.version += 1;
    let mut raw = later.sign(&root).unwrap();
    raw.policy["future_field"] = serde_json::json!(1);
    let resigned = {
        let bytes = super::jcs::canonicalize(&raw.policy).unwrap();
        Envelope {
            sig: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                root.sign(&bytes).unwrap(),
            ),
            ..raw
        }
    };
    assert_eq!(
        resigned
            .verify(root.spki(), root.mesh_id())
            .unwrap()
            .hub_addresses,
        policy.hub_addresses
    );
}

/// C42: a group operation acts on the whole computer, so no grant limits
/// it to projects; any other operation may be.
#[test]
fn given_a_group_operation_with_projects_should_refuse_the_grant() {
    let grant = |op: &str, projects: Option<Vec<String>>| Grant {
        from: "m-two".into(),
        to: "m-admin".into(),
        ops: vec!["spawn".into(), op.into()],
        projects,
        expires_at: None,
    };
    let scoped = || Some(vec!["p-one".to_string()]);
    for group in GROUP_OPS {
        let error = check_grant(&grant(group, scoped())).unwrap_err();
        assert!(error.to_string().contains(group), "{error}");
        assert!(check_grant(&grant(group, None)).is_ok());
    }
    assert!(check_grant(&grant("input", scoped())).is_ok());
}

/// Rev 2.8.6 ruling 29: deciding joins is never granted to a device.
#[test]
fn given_mesh_join_for_a_device_should_refuse_the_grant() {
    let grant = |from: &str| Grant {
        from: from.into(),
        to: ALL_COMPUTERS.into(),
        ops: vec!["status".into(), OP_MESH_JOIN.into()],
        projects: None,
        expires_at: None,
    };
    for device in ["d-phone", ALL_DEVICES] {
        let error = check_grant(&grant(device)).unwrap_err();
        assert!(error.to_string().contains(OP_MESH_JOIN), "{error}");
    }
    assert!(check_grant(&grant("m-two")).is_ok());
}

/// Review #3 (a) on #545: a group operation limited to projects in a policy
/// signed before `check_grant` refused it allows nothing, and Devices shows
/// nothing for it.
#[test]
fn given_a_signed_group_operation_limited_to_projects_should_allow_nothing() {
    // `point_guard` among them (P5b review #1): a grant limited to projects
    // never opens this computer's Point Guard chat.
    assert!(GROUP_OPS.contains(&OP_POINT_GUARD));
    for group in GROUP_OPS {
        let mut policy = policy();
        policy.grants.push(Grant {
            from: "m-two".into(),
            to: "m-admin".into(),
            ops: vec![group.to_string(), "spawn".into()],
            projects: Some(vec!["p-one".into()]),
            expires_at: None,
        });
        let two = peer("m-two", MemberKind::Computer, "02");
        let local = LocalRestrictions::default();
        for scope in [ProjectScope::None, ProjectScope::Id("p-one")] {
            assert_eq!(
                authorize(&policy, &local, &two, "m-admin", group, scope, 0),
                Decision::NotGranted,
                "{group}"
            );
        }
        let shown = effective_grants(&policy, &two, "m-admin", 0).unwrap();
        assert!(!shown.iter().any(|g| g.op == *group), "{shown:?}");
        assert!(shown.iter().any(|g| g.op == "spawn"), "{shown:?}");
    }
}

/// Review #3 on #545: what `effective_grants` shows a member is exactly
/// what `authorize` allows it on a computer with no local denies, for
/// sampled policies, members, targets, operations, projects and times.
#[test]
fn given_any_policy_should_show_exactly_what_authorize_allows() {
    let mut seed: u64 = 0x5eed;
    let mut next = |below: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % below
    };
    let froms = ["m-two", "d-phone", "m-admin", ALL_COMPUTERS, ALL_DEVICES];
    let tos = ["m-two", "m-three", ALL_COMPUTERS];
    let ops = [
        "status",
        "read",
        "logs",
        "health",
        "attach",
        "input",
        "spawn",
        "kill",
        "fs_write",
        OP_PROJECTS,
        OP_MACHINE_HOME,
    ];
    let projects = [None, Some(vec!["p-one"]), Some(vec!["p-one", "p-two"])];
    let members = [
        peer("m-two", MemberKind::Computer, "02"),
        // A certificate newer than the policy.
        peer("m-two", MemberKind::Computer, "99"),
        peer("d-phone", MemberKind::Device, "03"),
        peer("m-admin", MemberKind::Computer, "01"),
        peer("m-unlisted", MemberKind::Computer, "04"),
        peer("d-unlisted", MemberKind::Device, "05"),
    ];
    let scopes = [
        ProjectScope::None,
        ProjectScope::Unknown,
        ProjectScope::Id("p-one"),
        ProjectScope::Id("p-two"),
    ];
    let local = LocalRestrictions::default();
    let mut checked = 0;
    for _ in 0..200 {
        let mut policy = policy();
        policy.grants.clear();
        for _ in 0..next(5) {
            policy.grants.push(Grant {
                from: froms[next(froms.len())].into(),
                to: tos[next(tos.len())].into(),
                ops: (0..1 + next(3))
                    .map(|_| ops[next(ops.len())].to_string())
                    .collect(),
                projects: projects[next(projects.len())]
                    .as_ref()
                    .map(|list| list.iter().map(|p| p.to_string()).collect()),
                expires_at: [None, Some(500)][next(2)],
            });
        }
        if next(4) == 0 {
            policy.revoked.push(Revoked {
                id: Some("m-two".into()),
                cert_serial: Some("02".into()),
                at: 0,
                reason: "lost".into(),
            });
        }
        if next(4) == 0 {
            policy.members[0].admin = false;
        }
        for member in &members {
            for me in ["m-two", "m-three"] {
                for now in [10, 1_000] {
                    let shown = effective_grants(&policy, member, me, now);
                    for op in ops.iter().chain(DEFAULT_READS) {
                        for scope in scopes {
                            let allowed = authorize(&policy, &local, member, me, op, scope, now)
                                == Decision::Allowed;
                            let covers = shown.as_ref().is_none_or(|shown| {
                                shown.iter().any(|granted| {
                                    granted.op == *op
                                        && granted.projects.as_ref().is_none_or(|projects| {
                                            matches!(scope, ProjectScope::Id(id) if projects.iter().any(|p| p == id))
                                        })
                                })
                            });
                            assert_eq!(
                                allowed, covers,
                                "{member:?} → {me} {op} {scope:?} at {now}: {shown:?}\n{policy:?}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 100_000, "{checked}");
}

/// Review #4 on #545: a refusal names a project only to a member granted
/// something there (or everywhere), and never when a local deny names it.
#[test]
fn given_a_refusal_should_name_only_a_project_the_caller_may_see() {
    let mut policy = policy();
    policy.grants.push(Grant {
        from: "d-phone".into(),
        to: "m-two".into(),
        ops: vec!["status".into()],
        projects: Some(vec!["p-one".into()]),
        expires_at: None,
    });
    let none = LocalRestrictions::default();
    let phone = peer("d-phone", MemberKind::Device, "03");
    let two = peer("m-two", MemberKind::Computer, "02");
    let admin = peer("m-admin", MemberKind::Computer, "01");
    let names = |local: &LocalRestrictions, who: &MemberCert, project| {
        may_name_project(&policy, local, who, "m-two", project, 0)
    };
    assert!(names(&none, &phone, "p-one"));
    assert!(!names(&none, &phone, "p-two"), "no grant there");
    assert!(
        names(&none, &two, "p-two"),
        "the default reads cover every project"
    );
    assert!(names(&none, &admin, "p-two"));
    let deny = LocalRestrictions {
        deny: vec![Deny {
            from: Some("d-phone".into()),
            ops: Some(vec!["status".into()]),
            projects: Some(vec!["p-one".into()]),
        }],
    };
    assert!(!names(&deny, &phone, "p-one"), "a deny names it");
    assert!(
        names(&deny, &two, "p-one"),
        "the deny is for another member"
    );
    let mut revoked = policy.clone();
    revoked.revoked.push(Revoked {
        id: Some("m-two".into()),
        cert_serial: Some("02".into()),
        at: 0,
        reason: "lost".into(),
    });
    assert!(!may_name_project(
        &revoked, &none, &two, "m-two", "p-two", 0
    ));
}

fn grant(from: &str, to: &str, ops: &[&str], projects: Option<&[&str]>) -> Grant {
    Grant {
        from: from.into(),
        to: to.into(),
        ops: ops.iter().map(|op| (*op).into()).collect(),
        projects: projects.map(|ps| ps.iter().map(|p| (*p).into()).collect()),
        expires_at: Some(99),
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).into()).collect()
}

/// Rev 2.8.4 ruling 16: only grants from→to change; ops narrow which ops
/// go, projects narrow where; what is left stays.
#[test]
fn given_an_ungrant_should_take_away_only_what_it_names() {
    let other = grant("m-c", "m-b", &["spawn"], None);
    let whole = grant("m-a", "m-b", &["spawn", "kill"], None);
    let scoped = grant("m-a", "m-b", &["spawn", "kill"], Some(&["p1", "p2"]));
    let grants = vec![other.clone(), whole.clone(), scoped.clone()];

    // Neither: every grant from→to.
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", None, None),
        vec![other.clone()]
    );

    // Ops only: those ops, everywhere; the rest of each grant stays.
    let kill = names(&["kill"]);
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", Some(&kill), None),
        vec![
            other.clone(),
            grant("m-a", "m-b", &["spawn"], None),
            grant("m-a", "m-b", &["spawn"], Some(&["p1", "p2"])),
        ]
    );

    // Projects only: that project's scoping; an unscoped grant covers every
    // project, so it stays whole.
    let p1 = names(&["p1"]);
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", None, Some(&p1)),
        vec![
            other.clone(),
            whole.clone(),
            grant("m-a", "m-b", &["spawn", "kill"], Some(&["p2"])),
        ]
    );

    // Both: only kill loses p1, so the grant splits.
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", Some(&kill), Some(&p1)),
        vec![
            other.clone(),
            whole.clone(),
            grant("m-a", "m-b", &["spawn"], Some(&["p1", "p2"])),
            grant("m-a", "m-b", &["kill"], Some(&["p2"])),
        ]
    );

    // A grant left with no projects is removed.
    let both = names(&["p1", "p2"]);
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", None, Some(&both)),
        vec![other.clone(), whole.clone()]
    );

    // Ruling 18, the three scopings of `kill`: absent takes it from every
    // grant; `[]` only from the unscoped one; a list only from that
    // project's scoping.
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", Some(&kill), None),
        vec![
            other.clone(),
            grant("m-a", "m-b", &["spawn"], None),
            grant("m-a", "m-b", &["spawn"], Some(&["p1", "p2"])),
        ],
        "absent: every grant"
    );
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", Some(&kill), Some(&[])),
        vec![
            other.clone(),
            grant("m-a", "m-b", &["spawn"], None),
            scoped.clone(),
        ],
        "[]: only the unscoped grant"
    );
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", Some(&kill), Some(&p1)),
        vec![
            other.clone(),
            whole.clone(),
            grant("m-a", "m-b", &["spawn"], Some(&["p1", "p2"])),
            grant("m-a", "m-b", &["kill"], Some(&["p2"])),
        ],
        "a list: only that project's scoping"
    );
    // `[]` with every op removes the unscoped grant and nothing else.
    assert_eq!(
        ungrant(&grants, "m-a", "m-b", None, Some(&[])),
        vec![other.clone(), scoped.clone()]
    );

    // Nothing matching: unchanged.
    let p9 = names(&["p9"]);
    let attach = names(&["attach"]);
    assert_eq!(ungrant(&grants, "m-a", "m-b", None, Some(&p9)), grants);
    assert_eq!(ungrant(&grants, "m-a", "m-b", Some(&attach), None), grants);
    assert_eq!(ungrant(&grants, "m-b", "m-a", None, None), grants);
    let elsewhere = vec![grant("m-a", "m-c", &["spawn"], None)];
    assert_eq!(ungrant(&elsewhere, "m-a", "m-b", None, None), elsewhere);
}

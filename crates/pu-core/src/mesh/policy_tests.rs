use super::*;
use crate::identity::MemoryKey;
use crate::mesh::root::{MemberCert, MemberKind, MeshRoot};

/// A mesh's root and one admin computer's machine key, in admin set 1.
struct Signer {
    root: MeshRoot,
    key: std::sync::Arc<MemoryKey>,
    admins: SignedAdminSet,
}

fn signer() -> Signer {
    let root = MeshRoot::generate().unwrap();
    let key = MemoryKey::generate();
    let admins = AdminSet {
        mesh_id: root.mesh_id().into(),
        epoch: 1,
        admins: vec![AdminKey::of(key.public_key_spki())],
    }
    .sign(root.recovery().unwrap())
    .unwrap();
    Signer { root, key, admins }
}

impl Signer {
    fn admin(&self) -> String {
        member_id_from_spki(MemberKind::Computer, self.key.public_key_spki())
    }

    /// [`policy`] for this mesh, its admin this signer.
    fn policy(&self) -> Policy {
        let mut policy = policy();
        policy.mesh_id = self.mesh_id().into();
        let admin = self.admin();
        policy.founding = [admin.clone()].into();
        for member in &mut policy.members {
            if member.id == "m-admin" {
                member.id = admin.clone();
            }
        }
        policy
    }

    fn envelope(&self, policy: &Policy) -> Result<Envelope, MeshError> {
        policy.sign(self.key.as_ref(), &self.admins)
    }

    /// What a machine holding `cached`, signed by this admin, takes from
    /// `envelope`.
    fn taken(&self, envelope: &Envelope, cached: &Policy) -> Result<Policy, MeshError> {
        let mut admins = self.admins.clone();
        let mut set = admins.unverified().unwrap();
        if cached.admin_epoch != set.epoch {
            set.epoch = cached.admin_epoch;
            admins = set.sign(self.root.recovery().unwrap()).unwrap();
        }
        let held = cached.sign(self.key.as_ref(), &admins).unwrap();
        crate::mesh::admins::take(self.der(), self.mesh_id(), &held, &[], envelope)
            .map(|(_, policy)| policy)
    }

    fn der(&self) -> &[u8] {
        self.root.cert_der()
    }

    fn mesh_id(&self) -> &str {
        self.root.mesh_id()
    }
}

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
    let root = signer();
    let mut v5 = root.policy();
    v5.version = 5;
    // Admin A revokes m-two as v6; admin B, still on v5, signs its own v6
    // and then v7 without the revocation.
    let mut a6 = v5.next(300);
    a6.revoked.push(Revoked {
        id: Some("m-two".into()),
        cert_serial: Some("02".into()),
        at: 300,
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    });
    let b7 = root.envelope(&v5.next(310).next(320)).unwrap();
    let error = root.taken(&b7, &a6).unwrap_err();
    assert!(error.to_string().contains("drops a revocation"), "{error}");
    // A later policy that keeps it is applied.
    let a7 = root.envelope(&a6.next(330)).unwrap();
    assert_eq!(root.taken(&a7, &a6).unwrap().version, 7);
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
    let root = signer();
    let policy = root.policy();
    let envelope = root.envelope(&policy).unwrap();
    assert_eq!(envelope.verify(root.der(), root.mesh_id()).unwrap(), policy);

    let mut tampered = envelope.clone();
    tampered.policy["version"] = serde_json::json!(9);
    assert!(tampered.verify(root.der(), root.mesh_id()).is_err());

    let other = signer();
    assert!(envelope.verify(other.der(), root.mesh_id()).is_err());
    assert!(envelope.verify(root.der(), other.mesh_id()).is_err());

    assert!(root.taken(&envelope, &policy).is_err(), "same version");
    let v2 = policy.next(200);
    assert!(root.taken(&envelope, &v2).is_err(), "rollback");
    let next = root.envelope(&v2).unwrap();
    assert_eq!(root.taken(&next, &policy).unwrap().version, 2);

    for (format, alg) in [(1, ALG), (FORMAT, "ES384")] {
        let mut unknown = envelope.clone();
        unknown.format = format;
        unknown.alg = alg.into();
        assert!(unknown.verify(root.der(), root.mesh_id()).is_err());
    }
}

#[test]
fn given_the_initial_policy_should_allow_full_use_between_computers() {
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
        Decision::Allowed
    );
    // Restarting or updating another computer stays an explicit grant.
    assert_eq!(
        authorize(
            &policy,
            &local,
            &two,
            "m-admin",
            "daemon_restart",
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
        by: None,
        via: None,
        sig: None,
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
    // A certificate this (possibly stale) roster does not know: nothing,
    // not even the reads (MESH-ISSUE.23).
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
        Decision::NotGranted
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
    // A reissued certificate for a known ID is not the rostered one, but a
    // founding admin's key is in the admin set: any certificate for it will do.
    policy.revoked.clear();
    for (id, decision) in [
        ("m-two", Decision::NotGranted),
        ("m-admin", Decision::Allowed),
    ] {
        let reissued = peer(id, MemberKind::Computer, "99");
        assert_eq!(
            authorize(
                &policy,
                &local,
                &reissued,
                "m-three",
                "spawn",
                ProjectScope::None,
                0
            ),
            decision
        );
    }
}

/// C19 Rev 2.4.1: a float anywhere in the policy, or an integer above
/// 2^53 − 1, makes it malformed, signed or not.
#[test]
fn given_a_float_or_an_unsafe_integer_in_the_policy_should_refuse_it_as_malformed() {
    let root = signer();
    let policy = root.policy();
    let envelope = root.envelope(&policy).unwrap();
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
        let error = bad.verify(root.der(), root.mesh_id()).unwrap_err();
        assert!(error.to_string().contains("canonical"), "{field}: {error}");
    }
    let mut unsafe_version = policy.clone();
    unsafe_version.version = crate::mesh::jcs::MAX_SAFE_INTEGER + 1;
    assert!(root.envelope(&unsafe_version).is_err(), "never signed");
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
    let root = signer();
    let mut policy = root.policy();
    let before = root.envelope(&policy).unwrap();
    assert!(
        before.policy.get("hub_addresses").is_none(),
        "absent when empty"
    );

    policy.hub = Some("m-admin".into());
    policy.hub_addresses = vec!["hub.example.net:47950".into()];
    let envelope = root.envelope(&policy).unwrap();
    assert_eq!(envelope.verify(root.der(), root.mesh_id()).unwrap(), policy);
    let mut moved = envelope.clone();
    moved.policy["hub_addresses"] = serde_json::json!(["evil.example:47950"]);
    assert!(
        moved.verify(root.der(), root.mesh_id()).is_err(),
        "tampering"
    );

    // An older member: the same envelope with a field it doesn't know.
    let mut later = policy.clone();
    later.version += 1;
    let mut raw = root.envelope(&later).unwrap();
    raw.policy["future_field"] = serde_json::json!(1);
    let resigned = {
        let bytes = super::jcs::canonicalize(&raw.policy).unwrap();
        Envelope {
            sig: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                root.key.sign(&bytes).unwrap(),
            ),
            ..raw
        }
    };
    assert_eq!(
        resigned
            .verify(root.der(), root.mesh_id())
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
    for group in GROUP_OPS {
        let mut policy = policy();
        // Only the limited grant: full use between computers is the default.
        policy.grants.clear();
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

/// C3: a policy signed before Point Guard was removed may still name its
/// operation, which no request maps to any more. The policy verifies and its
/// other operations count.
#[test]
fn given_a_signed_policy_naming_a_removed_operation_should_keep_its_other_operations() {
    let signer = signer();
    let mut policy = signer.policy();
    let admin = signer.admin();
    let ops = ["attach", "point_guard", "status"];
    policy.grants.push(grant("d-phone", &admin, &ops, None));
    let verified = signer
        .envelope(&policy)
        .unwrap()
        .verify(signer.der(), signer.mesh_id())
        .unwrap();
    assert!(verified.grants.contains(policy.grants.last().unwrap()));

    let phone = peer("d-phone", MemberKind::Device, "03");
    let local = LocalRestrictions::default();
    for op in ["attach", "status"] {
        let scope = ProjectScope::Id("p-one");
        assert_eq!(
            authorize(&verified, &local, &phone, &admin, op, scope, 10),
            Decision::Allowed,
            "{op}"
        );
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
        "get_config",
        "list_agent_defs",
        "skill_read",
        "conversation_submit",
        "list_templates",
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
                by: None,
                via: None,
                sig: None,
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
        by: None,
        via: None,
        sig: None,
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

/// MESH-ISSUE.23: only an admin of a set the recovery key signed may sign a
/// policy, and the roster's admins are exactly the set's.
#[test]
fn given_a_signer_outside_the_admin_set_should_refuse_its_policy() {
    let mesh = signer();
    let policy = mesh.policy();
    // A computer outside the set: refused when signing, and refused when an
    // envelope claims a signer the set doesn't name.
    let stranger = MemoryKey::generate();
    assert!(policy.sign(stranger.as_ref(), &mesh.admins).is_err());
    let mut forged = mesh.envelope(&policy).unwrap();
    forged.signer = member_id_from_spki(MemberKind::Computer, stranger.public_key_spki());
    assert!(forged.verify(mesh.der(), mesh.mesh_id()).is_err());
    // An admin set the root key (not the recovery key) signed.
    let root_signed = {
        let set = mesh.admins.unverified().unwrap();
        let bytes = super::jcs::canonicalize(&serde_json::to_value(&set).unwrap()).unwrap();
        SignedAdminSet {
            set: serde_json::to_value(&set).unwrap(),
            sig: base64::engine::general_purpose::STANDARD.encode(mesh.root.sign(&bytes).unwrap()),
        }
    };
    let error = policy
        .sign(mesh.key.as_ref(), &root_signed)
        .unwrap()
        .verify(mesh.der(), mesh.mesh_id())
        .unwrap_err();
    assert!(error.to_string().contains("admin set"), "{error}");
    // A roster that calls a member an admin the set doesn't name.
    let mut promoted = mesh.policy();
    promoted.members[1].admin = true;
    let error = mesh
        .envelope(&promoted)
        .unwrap()
        .verify(mesh.der(), mesh.mesh_id())
        .unwrap_err();
    assert!(error.to_string().contains("roster's admins"), "{error}");
}

/// A new admin epoch orders above any version of the old one but keeps
/// every revocation the old one has (code review 2: a recovery-key change
/// from a stale copy can't readmit a revoked member); an older epoch is a
/// rollback.
#[test]
fn given_a_new_admin_epoch_should_supersede_the_old_one() {
    let mesh = signer();
    let mut old = mesh.policy();
    old.version = 50;
    old.revoked.push(Revoked {
        id: Some("m-revoked".into()),
        cert_serial: None,
        at: 1,
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    });
    let mut set = mesh.admins.unverified().unwrap();
    set.epoch = 2;
    let admins = set.sign(mesh.root.recovery().unwrap()).unwrap();
    let mut next = mesh.policy();
    next.set_admins(&set);
    // A new set is the recovery key's: it is applied even without a
    // revocation the cached policy has (the store carries that one; delta
    // review N1).
    let envelope = next.sign(mesh.key.as_ref(), &admins).unwrap();
    assert_eq!(mesh.taken(&envelope, &old).unwrap().admin_epoch, 2);
    // Within an epoch a policy still keeps every revocation.
    let mut dropping = old.next(10);
    dropping.revoked.clear();
    let error = mesh
        .taken(&mesh.envelope(&dropping).unwrap(), &old)
        .unwrap_err();
    assert!(error.to_string().contains("drops a revocation"), "{error}");
    let stale = mesh.envelope(&old.next(10)).unwrap();
    let error = mesh.taken(&stale, &next).unwrap_err();
    assert!(error.to_string().contains("rollback"), "{error}");
}

/// MESH-ISSUE.23 review 1: no admin can push the version to where the next
/// policy can't be signed. Within an epoch a policy moves the count by at
/// most MAX_VERSION_STEP, and a new epoch starts again at 1.
#[test]
fn given_a_version_past_the_step_should_refuse_it_and_a_new_epoch_restart_the_count() {
    let mesh = signer();
    let cached = mesh.policy();
    let mut far = cached.clone();
    far.version = cached.version + MAX_VERSION_STEP + 1;
    let error = mesh
        .taken(&mesh.envelope(&far).unwrap(), &cached)
        .unwrap_err();
    assert!(error.to_string().contains("too far"), "{error}");
    far.version = cached.version + MAX_VERSION_STEP;
    assert!(mesh.taken(&mesh.envelope(&far).unwrap(), &cached).is_ok());

    let mut set = mesh.admins.unverified().unwrap();
    set.epoch = 2;
    let admins = set.sign(mesh.root.recovery().unwrap()).unwrap();
    let mut next = far.clone();
    next.version = 9_000;
    next.set_admins(&set);
    assert_eq!(
        next.rank(),
        Rank {
            admin_epoch: 2,
            version: 1
        }
    );
    next.version = MAX_VERSION_STEP + 1;
    let error = mesh
        .taken(&next.sign(mesh.key.as_ref(), &admins).unwrap(), &far)
        .unwrap_err();
    assert!(error.to_string().contains("starts at"), "{error}");
}

/// MESH-ISSUE.23 review 2: one epoch has one admin set, so a policy from
/// another recovery-key change made from the same stale copy is refused.
#[test]
fn given_another_admin_set_in_the_same_epoch_should_refuse_it() {
    let mesh = signer();
    let cached = mesh.policy();
    let other = MemoryKey::generate();
    let mut set = mesh.admins.unverified().unwrap();
    set.admins.push(AdminKey::of(other.public_key_spki()));
    let mut rival = mesh.policy().next(200);
    rival.members[1].id = set.admins[1].id.clone();
    rival.set_admins(&set);
    let rival = rival
        .sign(
            mesh.key.as_ref(),
            &set.sign(mesh.root.recovery().unwrap()).unwrap(),
        )
        .unwrap();
    let error = mesh.taken(&rival, &cached).unwrap_err();
    assert!(error.to_string().contains("pull the newest"), "{error}");
}

/// MESH-ISSUE.23 review 4: only the recovery key removes an admin, so a
/// policy revoking a member of its admin set, by ID or by certificate, is
/// refused whoever signed it.
#[test]
fn given_a_policy_revoking_an_admin_should_refuse_it() {
    let mesh = signer();
    for (id, serial) in [(Some(mesh.admin()), None), (None, Some("01".to_string()))] {
        let mut policy = mesh.policy();
        policy
            .revoked
            .push(Revoked::new(id, serial, 5, "locked out"));
        let error = mesh
            .envelope(&policy)
            .unwrap()
            .verify(mesh.der(), mesh.mesh_id())
            .unwrap_err();
        assert!(error.to_string().contains("revokes an admin"), "{error}");
    }
}

/// v0.17's preset, as its `ops` signed it: today's less what was added
/// since, plus `point_guard` (a group op then, so never scoped).
fn v017(name: &str, scoped: bool) -> Vec<String> {
    let mut ops: Vec<String> = presets::ops(name)
        .unwrap()
        .into_iter()
        .filter(|op| !op.ends_with("machine_stats") && !op.starts_with("sim"))
        .filter(|op| !scoped || !GROUP_OPS.contains(&op.as_str()))
        .collect();
    if !scoped {
        ops.push("point_guard".into());
    }
    ops
}

fn grant_of(ops: Vec<String>, projects: Option<Vec<String>>) -> Grant {
    Grant {
        from: "d-phone".into(),
        to: "m-studio".into(),
        ops,
        projects,
        expires_at: None,
    }
}

#[test]
fn given_v017_preset_grants_should_sign_them_as_todays_presets_and_keep_the_rest() {
    let scope = Some(vec!["p-1".to_string()]);
    let today = |name: &str, scoped: bool| -> Vec<String> {
        presets::ops(name)
            .unwrap()
            .into_iter()
            .filter(|op| !scoped || !GROUP_OPS.contains(&op.as_str()))
            .collect()
    };
    let mut reversed = v017("control", false);
    reversed.reverse();
    let custom = grant_of(vec!["status".into(), "point_guard".into()], None);
    let grants = vec![
        grant_of(v017("view", false), None),
        grant_of(reversed, None),
        grant_of(v017("manage", true), scope.clone()),
        custom.clone(),
        grant_of(today("view", false), None),
    ];
    assert_eq!(
        upgrade_preset_grants(&grants),
        Some(vec![
            grant_of(today("view", false), None),
            grant_of(today("control", false), None),
            grant_of(today("manage", true), scope),
            custom,
            grant_of(today("view", false), None),
        ])
    );
}

#[test]
fn given_no_v017_preset_grant_should_sign_nothing() {
    let today = presets::ops("view").unwrap();
    assert_eq!(upgrade_preset_grants(&[grant_of(today, None)]), None);
    assert_eq!(upgrade_preset_grants(&[]), None);
}

/// v0.16's preset, as its `ops` signed it: v0.17's, plus the project
/// channel's operations (never group ops, so scoped grants held them too).
fn v016(name: &str, scoped: bool) -> Vec<String> {
    let mut ops = v017(name, scoped);
    ops.push("channel_read".into());
    if name != "view" {
        ops.extend(["channel_send", "channel_edit", "channel_react"].map(String::from));
    }
    ops
}

/// A mesh made with v0.16 still holds its presets (Manage was 69
/// operations), which are neither v0.17's nor today's.
#[test]
fn given_v016_preset_grants_should_sign_them_as_todays_presets() {
    assert_eq!(v016("manage", false).len(), 69);
    let scope = Some(vec!["p-1".to_string()]);
    for name in ["view", "control", "manage"] {
        let today = presets::ops(name).unwrap();
        let scoped: Vec<String> = today
            .iter()
            .filter(|op| !GROUP_OPS.contains(&op.as_str()))
            .cloned()
            .collect();
        assert_eq!(
            upgrade_preset_grants(&[
                grant_of(v016(name, false), None),
                grant_of(v016(name, true), scope.clone()),
            ]),
            Some(vec![grant_of(today, None), grant_of(scoped, scope.clone())]),
            "{name}"
        );
    }
}

/// An old preset an admin took any one operation from is their choice, and
/// so is today's: neither is signed as a preset again.
#[test]
fn given_a_narrowed_preset_grant_should_keep_it() {
    for full in [
        v016("manage", false),
        v017("manage", false),
        presets::ops("manage").unwrap(),
    ] {
        for removed in &full {
            let narrowed: Vec<String> = full.iter().filter(|op| *op != removed).cloned().collect();
            assert_eq!(
                upgrade_preset_grants(&[grant_of(narrowed, None)]),
                None,
                "without {removed}"
            );
        }
    }
}

/// What starting an agent, prompting one and running its actions read first
/// comes with the grant to do it, in the same projects, and goes with it.
#[test]
fn given_a_granted_action_should_allow_what_comes_with_it_and_nothing_else() {
    let phone = peer("d-phone", MemberKind::Device, "03");
    let ask = |ops: &[&str], projects: Option<&[&str]>, deny: Option<&str>, op: &str, scope| {
        let mut policy = policy();
        policy.grants = vec![grant("d-phone", "m-two", ops, projects)];
        let local = LocalRestrictions {
            deny: deny
                .map(|op| Deny {
                    ops: Some(vec![op.into()]),
                    ..Deny::default()
                })
                .into_iter()
                .collect(),
        };
        authorize(&policy, &local, &phone, "m-two", op, scope, 10) == Decision::Allowed
    };
    let one = ProjectScope::Id("p-one");
    for (action, reads) in [
        (
            "spawn",
            [
                "get_config",
                "list_agent_defs",
                "role_list",
                "skills_list",
                "skill_read",
            ]
            .as_slice(),
        ),
        ("delete_worktree", &["host_branch"]),
        (
            "conversation_get",
            &[
                "agent_triggers_get",
                "conversation_plan",
                "conversation_signed",
                "conversation_sign",
            ],
        ),
        (
            "conversation_submit",
            &[
                "list_templates",
                "get_template",
                "agent_trigger_add",
                "agent_trigger_add_preset",
                "agent_trigger_update",
                "agent_trigger_set",
                "agent_trigger_remove",
                "agent_trigger_report",
                "agent_pr_offer_dismiss",
                "agent_pr_subscribe",
                "list_trigger_presets",
                "get_trigger_preset",
                "commit_checks_get",
            ],
        ),
        ("conversation_action", &["conversation_review_sources"]),
    ] {
        for read in reads {
            assert!(ask(&[action], None, None, read, one), "{action}: {read}");
            assert!(ask(&[action], Some(&["p-one"]), None, read, one), "{read}");
            let two = ProjectScope::Id("p-two");
            assert!(!ask(&[action], Some(&["p-one"]), None, read, two), "{read}");
            // This machine's own denies hold, of the read or of the action.
            assert!(!ask(&[action], None, Some(read), read, one), "{read}");
            assert!(!ask(&[action], None, Some(action), read, one), "{read}");
            // Nothing else brings it, and it brings nothing.
            if action != "conversation_get" {
                let view = presets::ops("view").unwrap();
                let view: Vec<&str> = view.iter().map(String::as_str).collect();
                assert!(!ask(&view, None, None, read, one), "{read}");
            }
            assert!(!ask(&[read], None, None, action, one), "{read}");
        }
        // Reading only: never saving a definition or a setting.
        assert!(!ask(&[action], None, None, "update_agent_config", one));
    }
}

/// Every preset as a release signed it, newest last. A mesh made or changed
/// with that release still holds these exact lists.
///
/// The test below failed? You changed a preset. Never edit or remove an
/// entry here: grants signed with it stay in people's policies. Add the new
/// lists as the last entry, and teach [`upgrade_preset_grants`] the ones the
/// last release signed, so an admin's daemon signs them as today's.
fn released_presets() -> Vec<(&'static str, [Vec<String>; 3])> {
    const VIEW: &str = "status read logs health inventory resolve_agent agent_health \
        subscribe_projects subscribe_status subscribe_workspace subscribe_fs attach \
        conversation_get conversation_poll conversation_subscribe conversation_attachment_read \
        diff pulse fs_list fs_stat fs_read browser_attach";
    const CONTROL: &str = "input resize claim_size spawn mirror_fetch kill suspend resume rename \
        conversation_send conversation_submit conversation_submit_steered conversation_steer \
        conversation_steer_tracked conversation_delivery conversation_unqueue \
        conversation_interrupt conversation_respond conversation_retry conversation_compact \
        conversation_set_model conversation_set_mode conversation_set_effort \
        conversation_set_setting conversation_action browser";
    const MANAGE: &str = "projects machine_home push_register fs_write fs_delete git_exec \
        suggest_clone_dir clone_project cancel_clone publish_project create_worktree \
        nested_worktree delete_worktree delete_worktree_local attach_file mirror_push";
    let release = |view: &str, control: &str| {
        let ops = |lists: &[&str]| -> Vec<String> {
            lists
                .iter()
                .flat_map(|list| list.split_whitespace())
                .map(String::from)
                .collect()
        };
        [
            ops(&[VIEW, view]),
            ops(&[VIEW, view, CONTROL, control]),
            ops(&[VIEW, view, CONTROL, control, MANAGE]),
        ]
    };
    vec![
        (
            "v0.16",
            release(
                "point_guard channel_read",
                "channel_send channel_edit channel_react",
            ),
        ),
        ("v0.17", release("point_guard", "")),
        (
            "v0.18",
            release("machine_stats subscribe_machine_stats", ""),
        ),
        (
            "v0.20",
            release("machine_stats subscribe_machine_stats sim_attach", "sim"),
        ),
    ]
}

/// A preset whose operations change leaves the grants already signed behind,
/// so it can't change without an upgrade for them.
#[test]
fn given_every_preset_ever_released_should_sign_it_as_todays() {
    use std::collections::BTreeSet;
    let set = |ops: &[String]| ops.iter().cloned().collect::<BTreeSet<_>>();
    let released = released_presets();
    let (newest, last) = released.last().unwrap();
    for (index, name) in ["view", "control", "manage"].into_iter().enumerate() {
        let today = presets::ops(name).unwrap();
        assert_eq!(
            set(&last[index]),
            set(&today),
            "{name} isn't what {newest} signed: add today's lists to released_presets()"
        );
        for (release, ops) in &released {
            let grants = [grant_of(ops[index].clone(), None)];
            let signed = upgrade_preset_grants(&grants).unwrap_or(grants.to_vec());
            assert_eq!(
                set(&signed[0].ops),
                set(&today),
                "{release}'s {name} is not signed as today's"
            );
        }
    }
}

/// Changing the mesh's project order comes with `projects`, on the whole
/// machine: what adds and removes projects there may order them.
#[test]
fn given_projects_should_allow_changing_the_project_settings_and_nothing_less() {
    let laptop = peer("m-two", MemberKind::Computer, "02");
    let update = "mesh_project_settings_update";
    let ask = |ops: &[&str], projects: Option<&[&str]>, deny: Option<&str>, peer: &MemberCert| {
        let mut policy = policy();
        policy.grants = vec![grant(ALL_COMPUTERS, "m-admin", ops, projects)];
        let local = LocalRestrictions {
            deny: deny
                .map(|op| Deny {
                    ops: Some(vec![op.into()]),
                    ..Deny::default()
                })
                .into_iter()
                .collect(),
        };
        authorize(
            &policy,
            &local,
            peer,
            "m-admin",
            update,
            ProjectScope::None,
            10,
        )
    };
    assert_eq!(ask(&["projects"], None, None, &laptop), Decision::Allowed);
    let manage = presets::ops("manage").unwrap();
    let manage: Vec<&str> = manage.iter().map(String::as_str).collect();
    assert_eq!(ask(&manage, None, None, &laptop), Decision::Allowed);

    let without: Vec<&str> = manage.into_iter().filter(|op| *op != "projects").collect();
    assert_eq!(ask(&without, None, None, &laptop), Decision::NotGranted);
    for limited in [["projects"].as_slice(), &[update], &["projects", update]] {
        assert_eq!(
            ask(limited, Some(&["p-one"]), None, &laptop),
            Decision::NotGranted,
            "{limited:?}"
        );
    }
    for denied in ["projects", update] {
        assert_eq!(
            ask(&["projects"], None, Some(denied), &laptop),
            Decision::NotGranted,
            "{denied}"
        );
    }
    let stranger = peer("m-stranger", MemberKind::Computer, "09");
    assert_eq!(
        ask(&["projects"], None, None, &stranger),
        Decision::NotGranted
    );
    let mut revoking = policy();
    revoking.grants = vec![grant(ALL_COMPUTERS, "m-admin", &["projects"], None)];
    revoking.revoked.push(Revoked {
        id: Some("m-two".into()),
        cert_serial: None,
        at: 5,
        reason: "lost".into(),
        by: None,
        via: None,
        sig: None,
    });
    let local = LocalRestrictions::default();
    let none = ProjectScope::None;
    assert_eq!(
        authorize(&revoking, &local, &laptop, "m-admin", update, none, 10),
        Decision::Revoked
    );
}

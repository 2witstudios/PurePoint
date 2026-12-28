//! Agent skills for the other members of a mesh: every rule with its grant
//! held, missing, limited to another project, denied here, expired or
//! revoked, and the ways a path could lead out of the skills folder.

use pu_core::mesh::policy::{Grant, presets};
use pu_core::mesh::root::MemberKind;
use pu_core::protocol::SkillScope;
use serde_json::{Value, json};

use super::tests::{git_project, setup};
use super::*;
use crate::principal::NOT_GRANTED;
use crate::test_helpers::{TestMesh, confirm};

/// A computer with a skill of the person's (`mine`), one in each of two open
/// projects (`team`), and a parked conflict for the person and for `one`.
struct Bench {
    engine: Engine,
    mesh: TestMesh,
    home: SkillHome,
    base: PathBuf,
    one: PathBuf,
    two: PathBuf,
    one_id: String,
    two_id: String,
    _tmp: tempfile::TempDir,
}

fn write_skill(dir: &Path, description: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let name = dir.file_name().unwrap().to_string_lossy();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\nbody\n"),
    )
    .unwrap();
}

fn show(path: impl AsRef<Path>) -> String {
    path.as_ref().display().to_string()
}

fn request(value: Value) -> Request {
    serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{value}: {error}"))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl Bench {
    async fn new() -> Self {
        let (engine, tmp, home, one) = setup().await;
        let base = one.parent().unwrap().to_path_buf();
        let two = base.join("other");
        git_project(&two);
        let init = engine
            .handle_request(Request::Init {
                project_root: show(&two),
            })
            .await;
        assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
        write_skill(&home.agents.join("mine"), "Mine");
        write_skill(&one.join(".agents/skills/team"), "Of one");
        write_skill(&two.join(".agents/skills/team"), "Of two");
        for (id, root) in [("review", &home.agents), ("review@1", &one)] {
            let folder = home.conflicts().join(id);
            write_skill(&folder.join("claude"), "Parked");
            let project = id.contains('@').then(|| show(root));
            let current = match &project {
                Some(_) => root.join(".agents/skills/team"),
                None => root.join("mine"),
            };
            std::fs::write(
                folder.join("conflict.json"),
                json!({"name": "review", "project_root": project, "current": show(current),
                       "parked": [{"source": "claude", "path": show(folder.join("claude")),
                                   "found_at": "/found"}]})
                .to_string(),
            )
            .unwrap();
        }
        let id = |root: &Path| {
            let root = show(root);
            let engine = &engine;
            async move { engine.git_identity(&root).await.project_id.unwrap() }
        };
        let (one_id, two_id) = (id(&one).await, id(&two).await);
        assert_ne!(one_id, two_id);
        let mesh = TestMesh::read_only();
        mesh.install(&engine);
        Self {
            engine,
            mesh,
            home,
            base,
            one,
            two,
            one_id,
            two_id,
            _tmp: tmp,
        }
    }

    /// A tablet granted `ops` everywhere here.
    fn tablet(&self, name: &str, ops: &[&str]) -> Principal {
        self.mesh.member(MemberKind::Device, name, ops)
    }

    /// A tablet granted `ops`, limited to the project `id`.
    fn limited(&self, name: &str, ops: &[&str], id: &str) -> Principal {
        let tablet = self.tablet(name, &[]);
        self.mesh.grant(&tablet, ops, Some(vec![id.to_string()]));
        tablet
    }

    /// This computer's own denies (`local.json`).
    fn deny(&self, deny: Value) {
        pu_core::private_fs::write_private_file(
            &pu_core::mesh::store::mesh_dir(&self.mesh.home).join("local.json"),
            json!({ "deny": deny }).to_string().as_bytes(),
        )
        .unwrap();
    }

    /// `None` when `who` may make `request`, else the code, the operation the
    /// refusal names and whether a grant could help.
    async fn refusal(&self, who: &Principal, request: &Request) -> Option<(String, String, bool)> {
        match *self.engine.authorize_request(who, request).await.err()? {
            Response::Error { code, detail, .. } => {
                let detail = detail.expect("a refusal says what was refused");
                Some((code, detail.op.unwrap(), detail.grantable != Some(false)))
            }
            other => panic!("{other:?}"),
        }
    }

    async fn ask(&self, who: &Principal, value: Value) -> Response {
        self.engine.handle_request_as(who, request(value)).await
    }

    async fn error(&self, who: &Principal, value: Value) -> String {
        match self.ask(who, value.clone()).await {
            Response::Error { code, .. } => code,
            other => panic!("{value}: expected an error, got {other:?}"),
        }
    }

    /// Requests about the person's own skills, and the grants each takes.
    fn persons(&self) -> Vec<(Value, Vec<&'static str>)> {
        let folder = show(&self.home.agents);
        let file = show(self.home.agents.join("mine/SKILL.md"));
        let read = vec!["spawn"];
        let shell = vec!["machine_home"];
        vec![
            (json!({"type": "skills_list"}), read.clone()),
            (
                json!({"type": "skills_list", "project_root": ""}),
                read.clone(),
            ),
            (json!({"type": "skill_read", "name": "mine"}), read.clone()),
            (json!({"type": "fs_list", "path": folder}), read.clone()),
            (json!({"type": "fs_stat", "path": file}), read.clone()),
            (
                json!({"type": "fs_read", "path": file, "max_bytes": 9}),
                read.clone(),
            ),
            (
                json!({"type": "subscribe_fs", "root": folder, "recursive": true}),
                read,
            ),
            (
                json!({"type": "git_exec", "cwd": folder, "program": "git", "args": ["status"]}),
                vec!["git_exec", "spawn"],
            ),
            (
                json!({"type": "skill_create", "name": "new"}),
                shell.clone(),
            ),
            (
                json!({"type": "skill_create", "name": "new", "project_root": ""}),
                shell.clone(),
            ),
            (
                json!({"type": "skill_duplicate", "name": "mine", "new_name": "new"}),
                vec!["spawn", "machine_home"],
            ),
            (
                json!({"type": "skill_delete", "name": "mine"}),
                shell.clone(),
            ),
            (
                json!({"type": "skill_resolve_conflict", "id": "review", "keep": "current"}),
                shell.clone(),
            ),
            (
                json!({"type": "skill_resolve_conflict", "id": "missing", "keep": "current"}),
                shell.clone(),
            ),
            (
                json!({"type": "fs_write", "path": file, "data_base64": ""}),
                shell.clone(),
            ),
            (json!({"type": "fs_delete", "path": file}), shell),
        ]
    }

    /// Requests about the skills of project `one`, and the grants each takes.
    fn projects(&self) -> Vec<(Value, Vec<&'static str>)> {
        let one = show(&self.one);
        let file = show(self.one.join(".agents/skills/team/SKILL.md"));
        vec![
            (
                json!({"type": "skills_list", "project_root": one}),
                vec!["spawn"],
            ),
            (
                json!({"type": "skill_read", "name": "team", "project_root": one}),
                vec!["spawn"],
            ),
            (
                json!({"type": "skill_create", "name": "new", "project_root": one}),
                vec!["fs_write"],
            ),
            (
                json!({"type": "skill_duplicate", "name": "team", "from_project_root": one,
                       "new_name": "new", "project_root": one}),
                vec!["spawn", "fs_write"],
            ),
            (
                json!({"type": "skill_delete", "name": "team", "project_root": one}),
                vec!["fs_write", "fs_delete"],
            ),
            (
                json!({"type": "skill_resolve_conflict", "id": "review@1", "keep": "current"}),
                vec!["fs_write", "fs_delete"],
            ),
            (
                json!({"type": "fs_write", "path": file, "data_base64": ""}),
                vec!["fs_write"],
            ),
        ]
    }

    fn all(&self) -> Vec<(Value, Vec<&'static str>)> {
        self.persons().into_iter().chain(self.projects()).collect()
    }
}

/// Every operation a skills request could be allowed by, but not `without`.
fn others(without: &str) -> Vec<&'static str> {
    [
        "spawn",
        "machine_home",
        "fs_write",
        "fs_delete",
        "fs_read",
        "fs_list",
        "fs_stat",
        "subscribe_fs",
        "git_exec",
        "projects",
        // Named by themselves these allow nothing.
        "skill_create",
        "skill_duplicate",
        "skill_delete",
        "skill_resolve_conflict",
        "skill_import",
    ]
    .into_iter()
    .filter(|op| *op != without)
    .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn given_each_skill_request_should_take_exactly_its_grants() {
    let bench = Bench::new().await;
    let ops = ["spawn", "machine_home", "fs_write", "fs_delete", "git_exec"];
    let lacking: Vec<_> = ops
        .iter()
        .map(|op| (*op, bench.tablet(&format!("no-{op}"), &others(op))))
        .collect();
    let nothing = bench.tablet("nothing", &[]);
    let computer = bench.mesh.peer("computer", &[]);
    for (value, needs) in bench.all() {
        let request = request(value.clone());
        for (op, who) in &lacking {
            let expected = needs
                .contains(op)
                .then(|| (NOT_GRANTED.to_string(), op.to_string(), true));
            assert_eq!(
                bench.refusal(who, &request).await,
                expected,
                "{value} without {op}"
            );
        }
        // With no grant at all the first one missing is named, never the
        // request's own operation: that is how a client tells a daemon too
        // old for this from an access it lacks.
        for who in [&nothing, &computer] {
            let refused = bench.refusal(who, &request).await;
            assert_eq!(
                refused,
                Some((NOT_GRANTED.into(), needs[0].into(), true)),
                "{value}"
            );
        }
    }
}

/// The access a tablet is let in with today, nothing signed again.
#[tokio::test(flavor = "current_thread")]
async fn given_full_access_should_allow_every_skill_request_but_import() {
    let bench = Bench::new().await;
    let preset = |name: &str| presets::ops(name).unwrap();
    let tablet = |name: &str| {
        let ops = preset(name);
        bench.tablet(name, &ops.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let (view, control, manage) = (tablet("view"), tablet("control"), tablet("manage"));
    for (value, needs) in bench.all() {
        let request = request(value.clone());
        assert_eq!(bench.refusal(&manage, &request).await, None, "{value}");
        let reads = needs == ["spawn"];
        assert_eq!(
            bench.refusal(&control, &request).await.is_none(),
            reads,
            "{value}"
        );
        assert!(bench.refusal(&view, &request).await.is_some(), "{value}");
    }
    let import = request(json!({"type": "skill_import", "path": show(&bench.base)}));
    assert_eq!(
        bench.refusal(&manage, &import).await,
        Some((NOT_GRANTED.into(), "skill_import".into(), false))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_grant_limited_to_a_project_should_reach_only_that_projects_skills() {
    let bench = Bench::new().await;
    let ops = [
        "spawn",
        "fs_write",
        "fs_delete",
        "fs_read",
        "fs_list",
        "git_exec",
    ];
    let one = bench.limited("one", &ops, &bench.one_id);
    let two = bench.limited("two", &ops, &bench.two_id);
    for (value, needs) in bench.projects() {
        let request = request(value.clone());
        assert_eq!(bench.refusal(&one, &request).await, None, "{value}");
        let refused = bench.refusal(&two, &request).await;
        assert_eq!(
            refused,
            Some((NOT_GRANTED.into(), needs[0].into(), true)),
            "{value}"
        );
    }
    for (value, needs) in bench.persons() {
        let request = request(value.clone());
        for who in [&one, &two] {
            let refused = bench.refusal(who, &request).await;
            assert_eq!(
                refused,
                Some((NOT_GRANTED.into(), needs[0].into(), true)),
                "{value}"
            );
        }
    }
    // A copy takes the right to read where it comes from and to write where
    // it goes, each in its own project.
    let copy = |from: &Path, to: &Path| {
        request(
            json!({"type": "skill_duplicate", "name": "team", "new_name": "new",
                       "from_project_root": show(from), "project_root": show(to)}),
        )
    };
    let mixed = bench.limited("mixed", &["spawn"], &bench.two_id);
    bench
        .mesh
        .grant(&mixed, &["fs_write"], Some(vec![bench.one_id.clone()]));
    assert_eq!(
        bench.refusal(&mixed, &copy(&bench.two, &bench.one)).await,
        None
    );
    for (from, to, missing) in [
        (&bench.one, &bench.two, "spawn"),
        (&bench.one, &bench.one, "spawn"),
        (&bench.two, &bench.two, "fs_write"),
    ] {
        assert_eq!(
            bench.refusal(&mixed, &copy(from, to)).await,
            Some((NOT_GRANTED.into(), missing.into(), true))
        );
    }
    // A folder that is no open project is in no one's limit.
    let unknown = request(json!({"type": "skills_list", "project_root": show(&bench.base)}));
    assert!(bench.refusal(&one, &unknown).await.is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_local_deny_should_refuse_what_the_policy_grants() {
    let bench = Bench::new().await;
    let ops = presets::ops("manage").unwrap();
    let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
    let tablet = bench.tablet("tablet", &ops);
    for (value, needs) in bench.all() {
        let request = request(value.clone());
        let own = value["type"].as_str().unwrap();
        // The grant it takes, or the request itself.
        for denied in needs.iter().copied().chain([own]) {
            bench.deny(json!([{"ops": [denied]}]));
            let (code, named, grantable) = bench
                .refusal(&tablet, &request)
                .await
                .unwrap_or_else(|| panic!("{value} with {denied} denied"));
            assert_eq!(code, NOT_GRANTED);
            assert!(needs.contains(&named.as_str()), "{value}: {named}");
            assert!(!grantable, "{value}: no grant helps against a local deny");
        }
        bench.deny(json!([]));
        assert_eq!(bench.refusal(&tablet, &request).await, None, "{value}");
    }
    // A deny of one project leaves the others and the person's own.
    bench.deny(json!([{"projects": [bench.one_id]}]));
    for (value, _) in bench.projects() {
        assert!(
            bench
                .refusal(&tablet, &request(value.clone()))
                .await
                .is_some(),
            "{value}"
        );
    }
    for (value, _) in bench.persons() {
        assert_eq!(
            bench.refusal(&tablet, &request(value.clone())).await,
            None,
            "{value}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn given_an_expired_or_revoked_member_should_be_refused_every_skill_request() {
    let bench = Bench::new().await;
    let ops = presets::ops("manage").unwrap();
    let late = bench.tablet("late", &[]);
    let id = |who: &Principal| who.peer_member_id().unwrap().to_string();
    bench
        .mesh
        .store
        .grant(
            Grant {
                from: id(&late),
                to: bench.mesh.me.clone(),
                ops: ops.clone(),
                projects: None,
                expires_at: Some(now() - 1),
            },
            now(),
        )
        .unwrap();
    let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
    let mut old = bench.tablet("old", &ops);
    if let Principal::Peer(peer) = &mut old {
        peer.cert.expires_at = now() - 1;
    }
    let lost = bench.tablet("lost", &ops);
    bench
        .mesh
        .store
        .revoke(&id(&lost), "lost", None, now())
        .unwrap();
    let codes = crate::engine_state::codes::CERT_EXPIRED;
    for (value, _) in bench.all() {
        let request = request(value.clone());
        for (who, code) in [
            (&late, NOT_GRANTED),
            (&old, codes),
            (&lost, crate::engine_state::codes::REVOKED),
        ] {
            let refused = bench.refusal(who, &request).await.map(|(code, ..)| code);
            assert_eq!(refused.as_deref(), Some(code), "{value}");
        }
    }
}

/// A computer relaying for the tablet lends it nothing, and the tablet lends
/// the computer nothing.
#[tokio::test(flavor = "current_thread")]
async fn given_a_relayed_request_should_need_the_grants_on_both() {
    let bench = Bench::new().await;
    let ops = presets::ops("manage").unwrap();
    let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
    let relayed = |tablet: &Principal, relay: &Principal| {
        let (Principal::Peer(tablet), Principal::Peer(relay)) = (tablet, relay) else {
            unreachable!()
        };
        let mut tablet = tablet.clone();
        tablet.relay = Some(Box::new(relay.cert.clone()));
        Principal::Peer(tablet)
    };
    let (full, bare) = (bench.tablet("full", &ops), bench.tablet("bare", &[]));
    let (strong, weak) = (
        bench.mesh.peer("strong", &ops),
        bench.mesh.peer("weak", &[]),
    );
    for (value, _) in bench.all() {
        let request = request(value.clone());
        assert_eq!(
            bench.refusal(&relayed(&full, &strong), &request).await,
            None,
            "{value}"
        );
        for (tablet, relay) in [(&full, &weak), (&bare, &strong)] {
            let refused = bench.refusal(&relayed(tablet, relay), &request).await;
            assert!(refused.is_some(), "{value}");
        }
    }
}

/// What a tablet with Full access does on its Skills page, start to end.
#[tokio::test(flavor = "current_thread")]
async fn given_full_access_should_create_edit_copy_and_delete_skills() {
    use base64::Engine as _;
    let bench = Bench::new().await;
    let ops = presets::ops("manage").unwrap();
    let ops: Vec<&str> = ops.iter().map(String::as_str).collect();
    let tablet = bench.tablet("tablet", &ops);
    confirm(&bench.engine, &[tablet.peer_member_id().unwrap()]).await;
    let one = show(&bench.one);
    let listed = bench
        .ask(&tablet, json!({"type": "skills_list", "project_root": one}))
        .await;
    let Response::SkillList { skills, conflicts } = listed else {
        panic!("{listed:?}")
    };
    let names: Vec<_> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(names, ["pu", "pu-orchestrate", "pu-design", "mine", "team"]);
    assert_eq!(conflicts.len(), 2);
    assert_eq!(conflicts[0].parked[0].description, "Parked");

    let data = base64::engine::general_purpose::STANDARD.encode("edited");
    for (root, folder) in [
        (Value::Null, bench.home.agents.clone()),
        (json!(one), bench.one.join(".agents/skills")),
    ] {
        let created = bench
            .ask(
                &tablet,
                json!({"type": "skill_create", "name": "new", "project_root": root}),
            )
            .await;
        assert!(
            matches!(created, Response::SkillDetail { .. }),
            "{created:?}"
        );
        for file in ["SKILL.md", "notes/more.md"] {
            let path = folder.join("new").join(file);
            let written = bench
                .ask(
                    &tablet,
                    json!({"type": "fs_write", "path": show(&path),
                                     "data_base64": data, "create_dirs": true}),
                )
                .await;
            assert!(
                matches!(written, Response::FsWriteResult { .. }),
                "{written:?}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited");
        }
        let copied = bench
            .ask(
                &tablet,
                json!({"type": "skill_duplicate", "name": "pu", "new_name": "my-pu",
                                 "project_root": root}),
            )
            .await;
        assert!(matches!(copied, Response::SkillDetail { .. }), "{copied:?}");
        for request in [
            json!({"type": "fs_delete", "path": show(folder.join("new/notes"))}),
            json!({"type": "skill_delete", "name": "new", "project_root": root}),
            json!({"type": "skill_delete", "name": "my-pu", "project_root": root}),
        ] {
            let done = bench.ask(&tablet, request.clone()).await;
            assert!(matches!(done, Response::Ok), "{request}: {done:?}");
        }
        assert!(!folder.join("new").exists() && !folder.join("my-pu").exists());
    }
    for id in ["review", "review@1"] {
        let settled = bench
            .ask(
                &tablet,
                json!({"type": "skill_resolve_conflict", "id": id, "keep": "claude"}),
            )
            .await;
        assert!(matches!(settled, Response::Ok), "{settled:?}");
    }
    for kept in [
        bench.home.agents.join("mine"),
        bench.one.join(".agents/skills/team"),
    ] {
        assert!(
            std::fs::read_to_string(kept.join("SKILL.md"))
                .unwrap()
                .contains("Parked")
        );
    }
}

/// Reading a list changes nothing here, and shows a member limited to one
/// project that project's skills only.
#[tokio::test(flavor = "current_thread")]
async fn given_a_limited_member_should_list_only_its_projects_skills() {
    let bench = Bench::new().await;
    let one = bench.limited("one", &["spawn"], &bench.one_id);
    let listed = bench
        .ask(
            &one,
            json!({"type": "skills_list", "project_root": show(&bench.one)}),
        )
        .await;
    let Response::SkillList { skills, conflicts } = listed else {
        panic!("{listed:?}")
    };
    assert_eq!(skills.len(), 1, "{skills:?}");
    assert_eq!(skills[0].scope, SkillScope::Project);
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0].id, "review@1");
    assert!(
        !bench.one.join(".claude/skills/team").exists(),
        "listing linked a skill"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn given_a_member_should_never_change_a_builtin() {
    let bench = Bench::new().await;
    // An admin of the mesh holds every operation.
    let ops = others("");
    let tablet = bench.tablet("tablet", &ops);
    confirm(&bench.engine, &[tablet.peer_member_id().unwrap()]).await;
    let pu = bench.home.agents.join("pu");
    let before = std::fs::read(pu.join("SKILL.md")).unwrap();
    let mut paths = vec![
        pu.join("SKILL.md"),
        pu.join("new.md"),
        pu.join("../pu/SKILL.md"),
        pu.join("./SKILL.md"),
        pu.join(pu_core::skills::MANAGED_MARKER),
        pu.clone(),
    ];
    if bench.home.agents.join("PU").exists() {
        paths.push(bench.home.agents.join("PU/SKILL.md"));
        paths.push(bench.home.agents.join("Pu/new.md"));
    }
    for path in paths {
        let path = show(path);
        for value in [
            json!({"type": "fs_write", "path": path, "data_base64": "", "create_dirs": true}),
            json!({"type": "fs_delete", "path": path}),
        ] {
            assert_eq!(
                bench.error(&tablet, value.clone()).await,
                "read_only",
                "{value}"
            );
        }
    }
    assert_eq!(
        bench
            .error(&tablet, json!({"type": "skill_delete", "name": "pu"}))
            .await,
        "READ_ONLY"
    );
    assert_eq!(
        bench
            .error(&tablet, json!({"type": "skill_create", "name": "pu"}))
            .await,
        "ALREADY_EXISTS"
    );
    // The folder that holds them.
    let folder = json!({"type": "fs_delete", "path": show(&bench.home.agents)});
    assert_eq!(bench.error(&tablet, folder).await, "read_only");
    assert_eq!(std::fs::read(pu.join("SKILL.md")).unwrap(), before);
    assert!(!pu.join("new.md").exists());
}

/// Only the skills folder opened: nothing beside or above it.
#[tokio::test(flavor = "current_thread")]
async fn given_a_path_out_of_the_skills_folder_should_refuse_it() {
    let bench = Bench::new().await;
    let tablet = bench.tablet("tablet", &others(""));
    let secret = bench.home.agents.parent().unwrap().join("secret.md");
    std::fs::write(&secret, "secret").unwrap();
    std::fs::create_dir_all(show(&bench.home.agents) + "-more").unwrap();
    for path in [
        secret.clone(),
        bench.home.agents.join("../secret.md"),
        bench.home.agents.join("mine/../../secret.md"),
        bench.home.agents.join("missing/../../secret.md"),
        PathBuf::from(show(&bench.home.agents) + "-more/x.md"),
        bench.home.pu.join("skills.json"),
        PathBuf::from(".agents/skills/mine/SKILL.md"),
    ] {
        let path = show(path);
        for value in [
            json!({"type": "fs_read", "path": path, "max_bytes": 9}),
            json!({"type": "fs_stat", "path": path}),
            json!({"type": "fs_write", "path": path, "data_base64": ""}),
            json!({"type": "fs_delete", "path": path}),
        ] {
            assert_eq!(
                bench.error(&tablet, value.clone()).await,
                "path_not_allowed",
                "{value}"
            );
        }
    }
    for name in [
        "",
        ".",
        "..",
        "../secret.md",
        "mine/../mine",
        "/etc",
        "a\\b",
    ] {
        for value in [
            json!({"type": "skill_read", "name": name}),
            json!({"type": "skill_delete", "name": name}),
            json!({"type": "skill_duplicate", "name": name, "new_name": "new"}),
            json!({"type": "skill_duplicate", "name": "mine", "new_name": name}),
            json!({"type": "skill_create", "name": name}),
        ] {
            bench.error(&tablet, value).await;
        }
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret");
    assert!(bench.home.agents.join("mine/SKILL.md").is_file());
}

/// Windows path forms: a drive, a stream, a device or a trailing dot is no
/// skill's name, and none reaches a built-in or a file outside.
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn given_a_windows_path_form_should_not_leave_the_folder_or_change_a_builtin() {
    let bench = Bench::new().await;
    let tablet = bench.tablet("tablet", &others(""));
    confirm(&bench.engine, &[tablet.peer_member_id().unwrap()]).await;
    for name in ["C:x", "mine:stream", "nul", "con.txt", r"\\?\C:\x"] {
        for kind in ["skill_read", "skill_delete", "skill_create"] {
            bench
                .error(&tablet, json!({"type": kind, "name": name}))
                .await;
        }
    }
    let folder = show(&bench.home.agents);
    for path in [
        format!(r"{folder}\pu.\SKILL.md"),
        format!(r"{folder}\pu \SKILL.md"),
        format!(r"{folder}\PU\new.md"),
        format!(r"{folder}\pu:stream"),
        format!(r"\\?\{folder}\pu\SKILL.md"),
    ] {
        let write = json!({"type": "fs_write", "path": path, "data_base64": ""});
        let code = bench.error(&tablet, write).await;
        assert!(
            ["read_only", "path_not_allowed"].contains(&code.as_str()),
            "{path}: {code}"
        );
    }
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A skill folder outside every project, with a file a link could show.
    fn outside(bench: &Bench) -> PathBuf {
        let dir = bench.base.join("outside/leak");
        write_skill(&dir, "Leaked");
        dir
    }

    /// A link out of the person's folder leads a member nowhere, for the file
    /// requests and the skill requests; the person still follows it.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_link_out_of_the_persons_folder_should_refuse_a_member() {
        let bench = Bench::new().await;
        let tablet = bench.tablet("tablet", &others(""));
        confirm(&bench.engine, &[tablet.peer_member_id().unwrap()]).await;
        let leak = outside(&bench);
        let skills = &bench.home.agents;
        symlink(&leak, skills.join("leak")).unwrap();
        // A link to one file, and one deeper in a skill.
        std::fs::create_dir_all(skills.join("file")).unwrap();
        symlink(leak.join("SKILL.md"), skills.join("file/SKILL.md")).unwrap();
        write_skill(&skills.join("deep"), "Deep");
        symlink(&leak, skills.join("deep/more")).unwrap();
        let before = std::fs::read(leak.join("SKILL.md")).unwrap();

        for path in [
            "leak/SKILL.md",
            "file/SKILL.md",
            "deep/more/SKILL.md",
            "leak/new.md",
        ] {
            let path = show(skills.join(path));
            for value in [
                json!({"type": "fs_read", "path": path, "max_bytes": 9}),
                json!({"type": "fs_write", "path": path, "data_base64": ""}),
            ] {
                assert_eq!(
                    bench.error(&tablet, value.clone()).await,
                    "path_not_allowed",
                    "{value}"
                );
            }
        }
        for name in ["leak", "file"] {
            let read = json!({"type": "skill_read", "name": name});
            assert_eq!(bench.error(&tablet, read.clone()).await, "path_not_allowed");
            let local = bench.engine.handle_request(request(read)).await;
            assert!(matches!(local, Response::SkillDetail { .. }), "{local:?}");
        }
        for name in ["leak", "file", "deep"] {
            let copy = json!({"type": "skill_duplicate", "name": name, "new_name": "copy"});
            assert_eq!(
                bench.error(&tablet, copy).await,
                "path_not_allowed",
                "{name}"
            );
        }
        let listed = bench.ask(&tablet, json!({"type": "skills_list"})).await;
        assert!(
            !serde_json::to_string(&listed).unwrap().contains("Leaked"),
            "{listed:?}"
        );
        // Deleting one removes the link, never what it points at.
        let delete = json!({"type": "skill_delete", "name": "leak"});
        assert!(matches!(bench.ask(&tablet, delete).await, Response::Ok));
        assert_eq!(std::fs::read(leak.join("SKILL.md")).unwrap(), before);
        assert!(!leak.join("new.md").exists());
    }

    /// A project's skills folder, or a skill in it, that is a link elsewhere:
    /// writing the project's files is no way out of it, least of all into
    /// the person's skills.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_link_out_of_a_project_should_refuse_a_member() {
        let bench = Bench::new().await;
        let ops = ["spawn", "fs_write", "fs_delete", "fs_read"];
        let one = bench.limited("one", &ops, &bench.one_id);
        let everywhere = bench.tablet("everywhere", &ops);
        let leak = outside(&bench);
        let shared = bench.one.join(".agents/skills");
        symlink(&leak, shared.join("leak")).unwrap();
        let root = show(&bench.one);
        let read = json!({"type": "skill_read", "name": "leak", "project_root": root});
        assert_eq!(bench.error(&one, read).await, "path_not_allowed");

        for target in [
            bench.home.agents.clone(),
            bench.base.join("outside"),
            bench.two.join(".agents/skills"),
        ] {
            std::fs::rename(&shared, bench.base.join("aside")).unwrap();
            symlink(&target, &shared).unwrap();
            for who in [&one, &everywhere] {
                for value in [
                    json!({"type": "skill_create", "name": "new", "project_root": root}),
                    json!({"type": "skill_duplicate", "name": "team", "from_project_root": root,
                           "new_name": "new", "project_root": root}),
                    json!({"type": "skill_delete", "name": "mine", "project_root": root}),
                    json!({"type": "skill_read", "name": "mine", "project_root": root}),
                ] {
                    let code = bench.error(who, value.clone()).await;
                    assert_eq!(code, "path_not_allowed", "{value} into {target:?}");
                }
                let listed = bench
                    .ask(who, json!({"type": "skills_list", "project_root": root}))
                    .await;
                let Response::SkillList { skills, .. } = listed else {
                    panic!("{listed:?}")
                };
                assert!(
                    skills.iter().all(|s| s.scope != SkillScope::Project),
                    "{skills:?}"
                );
            }
            assert!(!target.join("new").exists());
            std::fs::remove_file(&shared).unwrap();
            std::fs::rename(bench.base.join("aside"), &shared).unwrap();
        }
        // The file requests see through the same link: the person's folder
        // takes `machine_home` by any path.
        symlink(&bench.home.agents, bench.one.join("alias")).unwrap();
        let file = show(bench.one.join("alias/mine/SKILL.md"));
        let write = request(json!({"type": "fs_write", "path": file, "data_base64": ""}));
        for who in [&one, &everywhere] {
            assert_eq!(
                bench.refusal(who, &write).await,
                Some((NOT_GRANTED.into(), "machine_home".into(), true))
            );
        }
        // Claude's folder is written too when a skill is made.
        symlink(&leak, bench.one.join(".claude")).unwrap();
        let create = json!({"type": "skill_create", "name": "new", "project_root": root});
        assert_eq!(bench.error(&one, create).await, "path_not_allowed");
        assert!(!shared.join("new").exists());
    }

    /// The person's folder inside an open project keeps its own rule.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_project_around_the_persons_folder_should_still_take_machine_home() {
        let bench = Bench::new().await;
        let agents = bench.home.agents.parent().unwrap().to_path_buf();
        git_project(&agents);
        let init = bench
            .engine
            .handle_request(Request::Init {
                project_root: show(&agents),
            })
            .await;
        assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
        let writer = bench.tablet("writer", &["fs_write", "fs_delete", "fs_read"]);
        for (value, _) in bench.persons() {
            assert!(
                bench
                    .refusal(&writer, &request(value.clone()))
                    .await
                    .is_some(),
                "{value}"
            );
        }
        // The project's own files are still its own.
        let beside = json!({"type": "fs_write", "path": show(agents.join("a")), "data_base64": ""});
        assert_eq!(bench.refusal(&writer, &request(beside)).await, None);
    }

    /// Deleting what holds the person's folder, or the link that stands for
    /// it, deletes their skills: a project around it doesn't make that its own.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_project_holding_the_persons_folder_should_not_delete_it_as_its_own() {
        let bench = Bench::new().await;
        let skills = &bench.home.agents;
        let agents = skills.parent().unwrap().to_path_buf();
        let kept = bench.one.join("dots/kept");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::rename(skills, &kept).unwrap();
        symlink(&kept, skills).unwrap();
        git_project(&agents);
        let init = bench
            .engine
            .handle_request(Request::Init {
                project_root: show(&agents),
            })
            .await;
        assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
        let writer = bench.tablet("writer", &["fs_write", "fs_delete"]);
        let admin = bench.tablet("admin", &others(""));
        for path in [skills.clone(), kept.clone(), bench.one.join("dots")] {
            let delete = json!({"type": "fs_delete", "path": show(&path)});
            assert_eq!(
                bench.refusal(&writer, &request(delete.clone())).await,
                Some((NOT_GRANTED.into(), "machine_home".into(), true)),
                "{path:?}"
            );
            // It holds the built-ins, which no member deletes.
            assert_eq!(bench.error(&admin, delete).await, "read_only", "{path:?}");
        }
        assert!(skills.join("pu/SKILL.md").is_file());
    }

    /// The person may keep the folder elsewhere through a link, but a member
    /// is never let into the home folder or its hidden folders that way.
    #[tokio::test(flavor = "current_thread")]
    async fn given_a_linked_skills_folder_should_open_it_unless_it_is_home_or_hidden() {
        let bench = Bench::new().await;
        let tablet = bench.tablet("tablet", &others(""));
        confirm(&bench.engine, &[tablet.peer_member_id().unwrap()]).await;
        let skills = &bench.home.agents;
        let user = skills.parent().unwrap().parent().unwrap().to_path_buf();
        for (target, open) in [("dotfiles/skills", true), (".ssh", false), ("", false)] {
            let target = user.join(target);
            write_skill(&target.join("kept"), "Kept");
            std::fs::remove_dir_all(skills)
                .or_else(|_| std::fs::remove_file(skills))
                .unwrap();
            symlink(&target, skills).unwrap();
            for value in [
                json!({"type": "skills_list"}),
                json!({"type": "skill_read", "name": "kept"}),
                json!({"type": "skill_create", "name": "new"}),
                json!({"type": "fs_read", "path": show(skills.join("kept/SKILL.md")),
                       "max_bytes": 9}),
            ] {
                let response = bench.ask(&tablet, value.clone()).await;
                let refused = matches!(&response, Response::Error { code, .. }
                    if code == "path_not_allowed");
                assert_eq!(!refused, open, "{value} in {target:?}: {response:?}");
            }
        }
    }
}

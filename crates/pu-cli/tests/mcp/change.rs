//! What an agent sets up with the tools and a real daemon: definitions and
//! projects, as the commands do (MCP-16).

use serde_json::json;

use crate::client::{NEWEST, Project};

#[tokio::test]
async fn given_a_definition_should_save_change_and_delete_it() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let change = async |arguments| mcp.call("definition_change", arguments).await;
    let show = async |kind: &str, name: &str| {
        let wanted = json!({"kind": kind, "name": name});
        mcp.call("definition_list", wanted).await
    };

    let new = json!({"action": "save", "kind": "template", "name": "fix",
        "about": "Fix one", "prompt": "Fix {{WHAT}}", "agent": "codex"});
    assert_eq!(change(new).await["state"], "added");
    let part =
        json!({"action": "save", "kind": "template", "name": "fix", "prompt": "Mend {{WHAT}}"});
    assert_eq!(change(part).await["state"], "changed");
    let fix = show("templates", "fix").await;
    assert_eq!(
        [&fix["body"], &fix["agent"], &fix["description"]],
        ["Mend {{WHAT}}", "codex", "Fix one"],
        "{fix:#}"
    );

    let new = json!({"action": "save", "kind": "agent", "name": "fixer", "agent": "claude",
        "template": "fix", "role": "reviewer", "tags": ["bugs"]});
    change(new).await;
    // A prompt of its own takes the template's place, and the rest stays.
    let part = json!({"action": "save", "kind": "agent", "name": "fixer", "prompt": "Look"});
    change(part).await;
    let fixer = show("agents", "fixer").await;
    assert!(fixer.get("template").is_none(), "{fixer:#}");
    assert_eq!(
        [&fixer["inline_prompt"], &fixer["role"], &fixer["tags"][0]],
        ["Look", "reviewer", "bugs"]
    );

    let new = json!({"action": "save", "kind": "swarm", "name": "team",
        "agents": [{"agent": "fixer", "count": 2}], "worktrees": 3});
    change(new).await;
    let part = json!({"action": "save", "kind": "swarm", "name": "team", "terminal": true});
    change(part).await;
    let team = show("swarms", "team").await;
    assert_eq!(team["roster"][0]["quantity"], 2, "{team:#}");
    assert_eq!(
        (&team["worktree_count"], &team["include_terminal"]),
        (&json!(3), &json!(true))
    );

    let new = json!({"action": "save", "kind": "trigger_preset", "name": "tests", "triggers": [
        {"on": "turn_finished", "run": "true", "repeat": "until_passes"}]});
    change(new).await;
    let presets = mcp.call("trigger_list", json!({"presets": true})).await;
    assert_eq!(presets["presets"][0]["name"], "tests", "{presets:#}");

    for (kind, name) in [
        ("template", "fix"),
        ("agent", "fixer"),
        ("swarm", "team"),
        ("trigger_preset", "tests"),
    ] {
        let gone = json!({"action": "delete", "kind": kind, "name": name});
        assert_eq!(change(gone.clone()).await["state"], "deleted");
        let error = mcp.refused("definition_change", gone).await;
        assert_eq!(error["code"], "NOT_FOUND", "{kind}: {error:#}");
    }
}

/// A project's own hides the person's of that name, which is still changed from
/// what it was and deleted on its own.
#[tokio::test]
async fn given_one_of_the_projects_and_one_of_the_persons_should_keep_them_apart() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let kinds = [
        (
            "template",
            json!({"prompt": "Hi", "about": "theirs", "agent": "codex"}),
            json!({"prompt": "Hello"}),
        ),
        (
            "agent",
            json!({"agent": "codex", "prompt": "Hi", "tags": ["theirs"]}),
            json!({"prompt": "Hello"}),
        ),
        (
            "swarm",
            json!({"agents": [{"agent": "x"}], "worktree_name": "theirs"}),
            json!({"worktrees": 2}),
        ),
        (
            "trigger_preset",
            json!({"about": "theirs", "triggers": [{"on": "turn_finished", "send": "Hi"}]}),
            json!({"triggers": [{"on": "turn_finished", "send": "Hello"}]}),
        ),
    ];
    for (kind, new, part) in kinds {
        let call = async |action: &str, all: bool, more: &serde_json::Value| {
            let mut whole = json!({"action": action, "kind": kind, "name": "one",
                "all_projects": all});
            let fields = more.as_object().unwrap().clone();
            whole.as_object_mut().unwrap().extend(fields);
            mcp.call("definition_change", whole).await["state"].clone()
        };
        assert_eq!(call("save", true, &new).await, "added", "{kind}");
        let mut own = new.clone();
        let mark = own.as_object_mut().unwrap();
        for (field, value) in [
            ("about", json!("own")),
            ("tags", json!(["own"])),
            ("worktree_name", json!("own")),
        ] {
            if mark.contains_key(field) {
                mark.insert(field.into(), value);
            }
        }
        assert_eq!(call("save", false, &own).await, "added", "{kind}");
        assert_eq!(call("save", true, &part).await, "changed", "{kind}");
        assert_eq!(call("delete", false, &json!({})).await, "deleted", "{kind}");

        // What is left is the person's: what wasn't given stayed.
        let left = match kind {
            "trigger_preset" => mcp.call("trigger_list", json!({"presets": true})).await,
            _ => {
                mcp.call(
                    "definition_list",
                    json!({"kind": format!("{kind}s"), "name": "one"}),
                )
                .await
            }
        };
        assert!(left.to_string().contains("theirs"), "{kind}: {left:#}");
        assert_eq!(call("delete", true, &json!({})).await, "deleted", "{kind}");
    }
}

#[tokio::test]
async fn given_a_project_should_add_it_list_it_and_take_it_off() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let other = project.another("other").await;
    let other = other.display().to_string();
    let listed = async || {
        let all = mcp.call("project_list", json!({})).await;
        let mut all = all["projects"].as_array().unwrap().iter();
        all.any(|row| row["project"] == json!(other))
    };
    assert!(listed().await);
    let remove = json!({"action": "remove", "project": other});
    let removed = mcp.call("project_change", remove.clone()).await;
    assert_eq!(removed["state"], "removed", "{removed:#}");
    assert!(!listed().await);
    let error = mcp.refused("project_change", remove).await;
    assert_eq!(error["code"], "NOT_FOUND", "{error:#}");
    let add = json!({"action": "add", "project": other});
    assert_eq!(
        mcp.call("project_change", add).await["project"],
        json!(other)
    );
    assert!(listed().await);

    let relative = json!({"action": "add", "project": "other"});
    let error = mcp.refused("project_change", relative).await;
    assert_eq!(error["code"], "INVALID_ARGUMENT", "{error:#}");
}

#[tokio::test]
async fn given_nothing_done_yet_should_list_no_worktrees_and_no_deeds() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let all = mcp.call("worktree_list", json!({"changes": true})).await;
    assert_eq!(all["worktrees"], json!([]), "{all:#}");
    let done = mcp.call("audit_read", json!({"hours": 1})).await;
    assert!(done["newest_first"].is_array(), "{done:#}");
}

#[tokio::test]
async fn given_a_check_of_the_project_should_turn_it_off_and_on() {
    let project = Project::new().await;
    std::fs::create_dir_all(project.root.join(".pu")).unwrap();
    let config = project.root.join(".pu/config.yaml");
    let mut text = std::fs::read_to_string(&config).unwrap_or_default();
    text.push_str("\ncommitChecks:\n  beforeCommit: [\"true\"]\n");
    std::fs::write(&config, text).unwrap();
    let mcp = project.mcp(NEWEST).await;
    for on in [true, false] {
        let change = json!({"when": "before_commit", "command": "true", "on": on});
        let checks = mcp.call("checks_change", change).await;
        assert_eq!(checks["checks"][0]["enabled"], on, "{checks:#}");
        assert_eq!(mcp.call("checks_list", json!({})).await, checks);
    }
    let other = json!({"when": "before_push", "command": "true", "on": true});
    mcp.refused("checks_change", other).await;
}

#[tokio::test]
async fn given_a_mesh_should_show_it_and_change_it() {
    let project = Project::new().await;
    let mcp = project.mcp(NEWEST).await;
    let show = async || mcp.call("mesh_show", json!({})).await;
    let change = async |arguments| mcp.call("mesh_change", arguments).await;
    assert_eq!(show().await["mesh"], json!(null));

    let daemon = pu_tools::Route::here(&project.socket).daemon();
    let name = Some("home".into());
    let create = pu_core::protocol::Request::MeshCreate { name };
    daemon.ask(&create).await.unwrap();
    let mesh = show().await;
    assert_eq!(mesh["mesh"], "home", "{mesh:#}");
    let me = &mesh["members"][0];
    assert_eq!([&me["this_machine"], &me["admin"]], [true, true]);

    change(json!({"action": "rename", "member": me["name"], "name": "studio"})).await;
    change(json!({"action": "grant", "from": "*devices", "to": "studio", "level": "view"})).await;
    let mesh = show().await;
    assert_eq!(mesh["members"][0]["name"], "studio", "{mesh:#}");
    let given = |mesh: &serde_json::Value| {
        let mut all = mesh["grants"].as_array().unwrap().iter();
        all.any(|one| one["from"] == "*devices" && one["to"] == "studio")
    };
    assert!(given(&mesh), "{mesh:#}");
    // Who may do what is decided by ID: a name in there would allow nothing.
    let status = pu_core::protocol::Request::MeshStatus;
    let status = json!(daemon.ask(&status).await.unwrap());
    let grants = &status["policy"]["grants"];
    assert!(
        grants
            .as_array()
            .unwrap()
            .iter()
            .all(|one| one["to"] != "studio"),
        "{grants:#}"
    );
    let nobody = json!({"action": "grant", "from": "*devices", "to": "nobody", "level": "view"});
    mcp.refused("mesh_change", nobody).await;
    change(json!({"action": "ungrant", "from": "*devices", "to": "studio"})).await;
    assert!(!given(&show().await));

    // It listens nowhere here, so nothing could use the code.
    let error = mcp
        .refused("mesh_change", json!({"action": "invite"}))
        .await;
    assert_eq!(error["code"], "MESH", "{error:#}");
    let nobody = json!({"action": "refuse", "member": "m-nobody"});
    let error = mcp.refused("mesh_change", nobody).await;
    assert_eq!(error["code"], "MESH", "{error:#}");
    // The person's own harness here, which nothing of PurePoint started. A
    // model calls its tools, so it isn't them.
    for others in [
        json!({"action": "join", "code": "PU-CODE"}),
        json!({"action": "approve", "member": "m-nobody"}),
        json!({"action": "add_admin", "member": "studio"}),
    ] {
        let error = mcp.refused("mesh_change", others).await;
        assert_eq!(error["code"], "PERSON_ONLY", "{error:#}");
    }

    change(json!({"action": "leave", "forget_key": true})).await;
    assert_eq!(show().await["mesh"], json!(null));
}

/// Of the role's file that `shown` shows.
pub fn digest(shown: &serde_json::Value) -> String {
    let (_, digest) = shown["confirm"].as_str().unwrap().split_once(':').unwrap();
    digest.into()
}

/// The person's own harness reads the file, and leaves the rest to them.
#[tokio::test]
async fn given_a_role_should_show_its_file_and_leave_it_to_the_person() {
    let project = Project::new().await;
    let roles = project.root.join(".pu/roles");
    std::fs::create_dir_all(&roles).unwrap();
    let write = |permissions: &str| {
        let file = format!("description: Fixes\npermissions: [{permissions}]\n");
        std::fs::write(roles.join("fixer.yaml"), file).unwrap();
    };
    write("read");
    let mcp = project.mcp(NEWEST).await;
    let look = async || mcp.call("role_approve", json!({"role": "fixer"})).await;
    let first = look().await;
    assert_eq!(first["state"], "not_approved_yet", "{first:#}");
    assert!(first["file"].as_str().unwrap().contains("[read]"));

    write("read, start");
    let old = json!({"role": "fixer", "confirm": first["confirm"]});
    let changed = mcp.call("role_approve", old).await;
    assert_eq!(changed["state"], "changed_since", "{changed:#}");
    let seen = json!({"role": "fixer", "confirm": changed["confirm"]});
    let error = mcp.refused("role_approve", seen).await;
    assert_eq!(error["code"], "ROLE_REFUSED", "{error:#}");
    assert_eq!(look().await["state"], "not_approved_yet");

    let approve = pu_core::protocol::Request::RoleApprove {
        project_root: project.root.to_string_lossy().into_owned(),
        name: "fixer".into(),
        digest: digest(&changed),
    };
    let daemon = pu_tools::Route::here(&project.socket).daemon();
    daemon.ask(&approve).await.unwrap();
    let done = look().await;
    assert_eq!(done["state"], "approved", "{done:#}");
    assert_eq!(done["from"]["counts_in"], "this project", "{done:#}");
    let file = done["from"]["file"].as_str().unwrap();
    assert!(file.ends_with("fixer.yaml"), "{done:#}");
    assert!(done.get("approved_by_agent").is_none(), "{done:#}");

    write("read");
    let again = look().await;
    assert_eq!(
        again["changed_since_approved"],
        json!(["- permissions: [read, start]", "+ permissions: [read]"]),
        "{again:#}"
    );
}

use pu_core::roles::Role;
use serde_json::json;

use super::*;

fn access(yaml: &str) -> Access {
    Role::parse(yaml)
        .unwrap()
        .within(pu_core::roles::Who::role_here("tester"), &Access::full())
}

/// What it says of `tool`: "yes", "rules" or why not.
fn says(access: &Access, home: &Path, tool: &str, input: Value) -> String {
    let call = GatedCall {
        tool,
        input: &input,
        cwd: home.to_str().unwrap(),
    };
    match verdict(access, home, call) {
        Ok(GateAnswer::Allow) => "yes".into(),
        Ok(GateAnswer::Rules) => "rules".into(),
        Ok(GateAnswer::Refuse(why)) | Err(why) => why,
    }
}

#[test]
fn given_a_command_should_run_it_only_from_the_list() {
    let home = tempfile::tempdir().unwrap();
    let access = access("permissions: [read]\ncommands: [git status, cargo test]");
    let run = |tool: &str, line: &str| says(&access, home.path(), tool, json!({"command": line}));
    for tool in ["Bash", "Monitor"] {
        assert_eq!(run(tool, "git status && cargo test -p x"), "yes");
        for line in [
            "git push",
            "git status; git push",
            "git status $(git push)",
            "git status > x",
        ] {
            assert_ne!(run(tool, line), "yes", "{line}");
        }
    }
    let refused = run("Bash", "git push");
    assert!(
        refused.contains("`tester`") && refused.contains("`git status`"),
        "{refused}"
    );
    assert_ne!(says(&access, home.path(), "Bash", json!({})), "yes");
    assert_ne!(run("PowerShell", "git status"), "yes");
}

#[test]
fn given_an_edit_should_need_files_and_stay_among_the_projects_own() {
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path().join("home");
    std::fs::create_dir_all(home.join("src")).unwrap();
    std::fs::create_dir_all(home.join(".git")).unwrap();
    let editor = access("permissions: [read, files]\ncommands: [git status]");
    let reader = access("permissions: [read]\ncommands: [git status]");
    let edit = |access: &Access, tool: &str, path: &str| {
        let field = if tool == "NotebookEdit" {
            "notebook_path"
        } else {
            "file_path"
        };
        says(access, &home, tool, json!({field: path}))
    };
    let new = home.join("src/new/deep.rs");
    let new = new.to_str().unwrap();
    for tool in ["Edit", "MultiEdit", "Write", "NotebookEdit"] {
        assert_eq!(edit(&editor, tool, new), "yes");
        assert_eq!(edit(&editor, tool, "src/a.rs"), "yes");
        assert!(edit(&reader, tool, new).contains("`files`"));
    }
    for path in [
        "../beside.rs",
        "src/../../beside.rs",
        "new/../../beside.rs",
        ".git/hooks/pre-commit",
        ".GIT/config",
        ".mcp.json",
        "src/.claude/settings.json",
        ".pu/roles/tester.yaml",
        ".git./config",
        "src/new/.husky/pre-push",
        ".mcp.j\u{17f}on",
        ".gi\u{200c}t/config",
        ".pi/extensions/a.ts",
    ] {
        assert_ne!(edit(&editor, "Write", path), "yes", "{path}");
    }
    assert_eq!(edit(&editor, "Write", "docs/überblick.md"), "yes");
    let both = json!({"file_path": "a.ipynb", "notebook_path": ".git/config"});
    assert_ne!(says(&editor, &home, "NotebookEdit", both), "yes");
    let beside = outside.path().join("beside.rs");
    assert_ne!(edit(&editor, "Write", beside.to_str().unwrap()), "yes");
}

#[cfg(unix)]
#[test]
fn given_a_link_out_of_the_folder_should_not_write_through_it() {
    let outside = tempfile::tempdir().unwrap();
    let home = outside.path().join("home");
    std::fs::create_dir_all(home.join(".git")).unwrap();
    let link = |to: &Path, name: &str| std::os::unix::fs::symlink(to, home.join(name)).unwrap();
    link(outside.path(), "folder");
    link(&outside.path().join("not-there-yet"), "nothing");
    link(&home.join(".git"), "git");
    let editor = access("permissions: [read, files]\ncommands: [git status]");
    for path in ["folder/a.rs", "nothing", "nothing/a.rs", "git/config"] {
        let said = says(&editor, &home, "Write", json!({"file_path": path}));
        assert_ne!(said, "yes", "{path}");
    }
}

#[test]
fn given_a_tool_should_have_only_what_the_role_names_or_what_is_known() {
    let home = tempfile::tempdir().unwrap();
    let access = access(
        "permissions: [read]\ncommands: [git status]\ntools: [linear, github/list_issues, 'claude.ai Docs']",
    );
    let says = |tool: &str, input: Value| says(&access, home.path(), tool, input);
    for tool in [
        "mcp__purepoint__agent_end",
        "mcp__linear__create_issue",
        "mcp__github__list_issues",
        "mcp__claude_ai_Docs__read",
        "Agent",
        "Skill",
        "ToolSearch",
    ] {
        assert_eq!(says(tool, json!({})), "yes", "{tool}");
    }
    for tool in ["Read", "Glob", "Grep", "WebFetch", "AskUserQuestion"] {
        assert_eq!(says(tool, json!({})), "rules", "{tool}");
    }
    for tool in [
        "mcp__github__push_files",
        "mcp__slack__send",
        "mcp__purepoint",
        "purepoint",
        "CronCreate",
        "EnterWorktree",
        "ExitPlanMode",
        "Workflow",
        "SomethingNew",
        "",
    ] {
        assert!(says(tool, json!({})).contains("doesn't have"), "{tool}");
    }
    assert_ne!(says("Agent", json!({"isolation": "remote"})), "yes");
    assert_ne!(says("Agent", json!({"cwd": "/"})), "yes");
}

/// A branch can bring hooks, a bare repository and a program for `git status`.
#[test]
fn given_git_should_take_its_settings_from_no_branch() {
    let mut env = vec![
        ("PATH".to_owned(), "/bin".to_owned()),
        ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
        ("GIT_CONFIG_KEY_0".to_owned(), "core.pager".to_owned()),
        ("GIT_CONFIG_PARAMETERS".to_owned(), "'a.b=c'".to_owned()),
    ];
    git_env(&mut env, "/repo/.git/hooks");
    let get = |name: &str| {
        let mut found = env.iter().filter(|(key, _)| key == name);
        let (_, value) = found.next()?;
        assert!(found.next().is_none(), "{name} twice");
        Some(value.as_str())
    };
    assert_eq!(get("PATH"), Some("/bin"));
    assert_eq!(get("GIT_CONFIG_PARAMETERS"), None);
    let count: usize = get("GIT_CONFIG_COUNT").unwrap().parse().unwrap();
    let config: Vec<_> = (0..count)
        .map(|n| {
            let part = |part: &str| get(&format!("GIT_CONFIG_{part}_{n}")).unwrap();
            (part("KEY"), part("VALUE"))
        })
        .collect();
    let expected = [
        ("safe.bareRepository", "explicit"),
        ("core.fsmonitor", ""),
        ("core.hooksPath", "/repo/.git/hooks"),
    ];
    assert_eq!(config, expected);
}

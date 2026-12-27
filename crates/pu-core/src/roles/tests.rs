use super::*;

fn role(content: &str) -> Role {
    Role::parse(content).unwrap()
}

fn reviewer() -> Access {
    role(builtin::content(REVIEWER).unwrap()).within(REVIEWER, &Access::full())
}

fn try_run(access: &Access, line: &str) -> Result<(), String> {
    let home = Path::new(env!("CARGO_MANIFEST_DIR"));
    access.runs(line, home, home)
}

fn runs(access: &Access, line: &str) -> bool {
    try_run(access, line).is_ok()
}

#[test]
fn given_the_built_in_roles_should_be_everything_and_only_looking() {
    let full = role(builtin::content(FULL).unwrap());
    assert_eq!(full.within(FULL, &Access::full()), Access::full());

    let reviewer = reviewer();
    assert_eq!(
        reviewer.permissions,
        BTreeSet::from([Permission::Read, Permission::Message])
    );
    for line in [
        "git status && git diff main...HEAD -- src",
        "gh pr comment 7 --body 'Two things: a && b > c'",
        "cd src && git log --oneline -5 main..HEAD 2>/dev/null",
        "cd src; git show HEAD:crates/pu-core/Cargo.toml",
        "gh pr comment 7 --body 'see https://example.com'",
        "gh pr diff 7 --color never",
    ] {
        assert_eq!(try_run(&reviewer, line), Ok(()), "{line}");
    }
    for line in [
        "git push",
        "git -c alias.status=push status",
        "git diff --output=x",
        "git log -p --output x",
        "git diff; git push",
        "gh pr merge 7",
        "gh api -X POST repos",
        "./git status",
        "sh -c 'git status'",
        "xargs git diff",
        "touch x",
        "git diff /dev/null /etc/passwd",
        "git diff --no-index a b",
        "git diff a ../../../x",
        "git blame --contents=/etc/passwd README.md",
        "cat README.md",
        "gh pr view 7 -cw",
        "gh pr comment 7 -F.env",
        "gh pr comment 7 --body-file .env",
        "cd .. && git status",
        "cd /; git status",
        "cd src/../.. && git status",
        "cd src/.. && git status",
        "cd src & cd ../src ; git status",
        "cd src || cd tests; git status",
        "git blame --ignore-revs-file link README.md",
        "git blame -wSlink README.md",
        "git diff -Olink",
        "git ls-files -X link",
        "gh pr comment 7 --delete-last --yes",
        "gh pr comment 7 --edit-last --body x",
        "gh pr comment HTTPS://github.com/other/repo/pull/1 --body x",
        "gh pr view 7 --json title --jq env",
        "gh pr view 7 --json title -qenv",
        "cd",
        "cd -",
        "cd nowhere && git status",
    ] {
        assert!(!runs(&reviewer, line), "{line}");
    }
    assert!(!reviewer.has_tool("linear", "list_issues"));
    assert!(!reviewer.may_start(REVIEWER));
}

/// A branch can bring a link to anywhere.
#[cfg(unix)]
#[test]
fn given_a_link_out_of_its_folder_should_not_follow_it() {
    let home = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/", home.path().join("out")).unwrap();
    std::fs::create_dir(home.path().join("in")).unwrap();
    let run = |line| reviewer().runs(line, home.path(), home.path());
    assert_eq!(run("cd in && git status"), Ok(()));
    assert!(
        run("cd out && git status")
            .unwrap_err()
            .contains("stays in")
    );
    // Where the harness was left counts as well.
    let from = |cwd: &Path| reviewer().runs("git status", cwd, home.path());
    assert_eq!(from(&home.path().join("in")), Ok(()));
    assert!(from(&home.path().join("out")).is_err());
    assert!(from(Path::new("/")).is_err());
}

#[test]
fn given_a_command_it_does_not_have_should_say_which_it_has() {
    let why = try_run(&reviewer(), "gh pr merge 7").unwrap_err();
    assert!(
        why.contains("`reviewer`") && why.contains("`gh pr merge 7`"),
        "{why}"
    );
    assert!(
        why.contains("`gh pr view`") && !why.contains("`git status`"),
        "{why}"
    );
}

/// A role that can't be kept must not look as if it were.
#[test]
fn given_a_role_that_can_not_be_kept_should_refuse_it() {
    for (content, why) in [
        ("permissions: [read]\ntools: [linear]", "needs `commands`"),
        (
            "permissions: [read, terminal_input]\ncommands: []",
            "`terminal_input`",
        ),
        ("permissions: [configure]\ncommands: [ls]", "`configure`"),
        ("permissions: [admin]\ncommands: [ls]", "`admin`"),
        ("permissions: [simulator]\ncommands: [ls]", "`simulator`"),
        (
            "permissions: [read]\nmay_start: [reviewer]",
            "needs the permission `start`",
        ),
        (
            "permissions: [start]\nmay_start: [../x]",
            "can't be a role's name",
        ),
        ("permissions: [fly]", "fly"),
        ("permissions: [read]\ncomands: [ls]", "comands"),
        ("commands: [ls]", "permissions"),
        ("permissions: []\ncommands: ['']", "first words"),
        (
            "permissions: []\ncommands: ['git diff | cat']",
            "first words",
        ),
        ("permissions: []\ncommands: ['A=b git']", "variable"),
        (
            "permissions: []\ncommands: [{run: ls, without: ['']}]",
            "`without`",
        ),
        (
            "permissions: []\ncommands: [{run: ls, wihtout: ['-l']}]",
            "commands",
        ),
        ("permissions: []\ncommands: []\ntools: [a/b/c]", "a/b/c"),
        ("", "permissions"),
    ] {
        let error = Role::parse(content).unwrap_err();
        assert!(error.contains(why), "{content}: {error}");
    }
}

#[test]
fn given_a_child_should_have_only_what_both_it_and_its_parent_have() {
    let lead = role(
        "permissions: [read, message, start, control]
commands: [git status, git push]
tools: [linear, github/list]
may_start: [reviewer, tester]",
    )
    .within("lead", &Access::full());
    assert!(lead.may_start("tester") && !lead.may_start("lead"));

    // More than its parent has.
    let tester = role(
        "permissions: [read, start, delete]
commands: [cargo test, git status]
tools: [linear/create, github]
may_start: [tester, other]",
    )
    .within("tester", &lead);
    assert_eq!(
        tester.permissions,
        BTreeSet::from([Permission::Read, Permission::Start])
    );
    assert!(runs(&tester, "git status"));
    assert!(!runs(&tester, "git push") && !runs(&tester, "cargo test"));
    assert!(tester.has_tool("linear", "create") && tester.has_tool("github", "list"));
    assert!(!tester.has_tool("linear", "delete") && !tester.has_tool("github", "push"));
    assert!(tester.may_start("tester") && !tester.may_start("other"));

    // All of what a limited one has is that and no more.
    let full = role(builtin::content(FULL).unwrap()).within(FULL, &tester);
    assert_eq!(full, tester);
}

#[test]
fn given_a_copy_made_by_another_should_have_only_what_both_have() {
    let copy = Access::full().within(&reviewer());
    assert_eq!(copy, reviewer());
    assert!(copy.is_confined() && !copy.allows(Permission::Start));
    assert_eq!(reviewer().within(&Access::full()), reviewer());
}

#[test]
fn given_an_access_should_read_back_as_it_was_written() {
    for access in [Access::full(), reviewer()] {
        let text = serde_json::to_string(&access).unwrap();
        assert_eq!(serde_json::from_str::<Access>(&text).unwrap(), access);
        let odd = text.replacen(&access.role, "x\\nby=ag-9", 1);
        assert!(serde_json::from_str::<Access>(&odd).is_err());
    }
}

fn save(dir: &Path, name: &str, content: &str) {
    let dir = dir.join("roles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.yaml")), content).unwrap();
}

#[test]
fn given_roles_in_several_places_should_find_the_nearest_and_never_replace_a_built_in_one() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    paths::set_home_override(Some(home.path().to_path_buf()));
    let (machine, here) = (
        paths::global_pu_dir().unwrap(),
        paths::pu_dir(project.path()),
    );
    save(&machine, "tester", "machine");
    save(&machine, "writer", "machine");
    save(&here, "tester", "project");
    save(&here, "reviewer", "permissions: [admin]");
    save(&here, "Not-One", "x");

    let place = |root, name| find(root, name).unwrap().map(|found| found.place);
    let root = Some(project.path());
    assert_eq!(place(root, "tester"), Some(RolePlace::Project));
    assert_eq!(place(None, "tester"), Some(RolePlace::Machine));
    assert_eq!(place(root, "reviewer"), Some(RolePlace::BuiltIn));
    assert_eq!(place(root, "nobody"), None);
    assert!(find(root, "../roles/tester").is_err());
    let names: Vec<_> = list(root).into_iter().map(|found| found.name).collect();
    assert_eq!(names, ["full", "reviewer", "tester", "writer"]);

    // Too long to be one: the machine's does not take its place.
    save(&here, "writer", &"#".repeat(LONGEST as usize + 1));
    assert!(find(root, "writer").is_err());
    paths::set_home_override(None);
}

#[test]
fn given_levels_for_the_computer_should_keep_the_lowest_of_a_role_and_those_above_it() {
    let at = |level: Option<Trust>| match level {
        None => "permissions: [start]\nmay_start: [b]".to_owned(),
        Some(level) => format!("permissions: [start]\nmay_start: [b]\ncomputer: {level}"),
    };
    let all = [None, Some(Trust::Off), Some(Trust::Ask), Some(Trust::Full)];
    for parent in all {
        for child in all {
            let above = role(&at(parent)).within("a", &Access::full());
            let access = role(&at(child)).within("b", &above);
            let lowest = parent.into_iter().chain(child).min();
            let lowest = lowest.unwrap_or(Trust::Full);
            assert_eq!(access.computer, lowest, "{parent:?} > {child:?}");
            assert!(access.computer <= above.computer);
            // One that is made by another, whichever it is.
            assert_eq!(above.within(&access).computer, lowest);
            assert_eq!(access.within(&above).computer, lowest);
            assert!(access.is_within(&access.within(&above)));
            // `full` is all that its parent has, and no more.
            let full = role(builtin::content(FULL).unwrap()).within(FULL, &above);
            assert_eq!(full.computer, above.computer);
        }
    }
}

#[test]
fn given_apps_and_sites_should_hold_an_agent_to_every_list_above_it() {
    let parent = role("permissions: []\ncomputer: ask\napps: [Xcode, Google Chrome]");
    let parent = parent.within("a", &Access::full());
    let child = role("permissions: []\nsites: [appstoreconnect.apple.com]");
    let child = child.within("b", &parent);
    let only = |apps: &[&str], sites: &[&str]| {
        let some = |all: &[&str]| all.iter().map(|it| (*it).to_owned()).collect::<Vec<_>>();
        Only {
            apps: Some(some(apps)).filter(|all| !all.is_empty()),
            sites: Some(some(sites)).filter(|all| !all.is_empty()),
        }
    };
    let both = [
        only(&["Xcode", "Google Chrome"], &[]),
        only(&[], &["appstoreconnect.apple.com"]),
    ];
    assert_eq!(child.computer_only, both);
    // The same list again adds nothing.
    assert_eq!(parent.within(&parent), parent);
    assert!(!parent.is_full() && !parent.is_within(&child));
    // It goes to other computers, and into the database.
    let text = serde_json::to_string(&child).unwrap();
    assert_eq!(serde_json::from_str::<Access>(&text).unwrap(), child);
    // An access from before says nothing of it, nor does one without a limit.
    let text = serde_json::to_string(&Access::full()).unwrap();
    assert!(!text.contains("computer"), "{text}");
    assert_eq!(
        serde_json::from_str::<Access>(&text).unwrap().computer,
        Trust::Full
    );
}

#[test]
fn given_a_level_that_says_nothing_clear_should_refuse_the_role() {
    for (yaml, why) in [
        ("computer: some", "unknown variant"),
        ("apps: []", "names none"),
        ("sites: []", "names none"),
        ("computer: off\napps: [Xcode]", "say nothing"),
        ("apps: [' ']", "can't be one"),
        ("sites: ['https://x.com/a']", "not a website's name"),
        ("sites: ['*']", "not a website's name"),
    ] {
        let error = Role::parse(&format!("permissions: []\n{yaml}")).unwrap_err();
        assert!(error.contains(why), "{yaml}: {error}");
    }
}

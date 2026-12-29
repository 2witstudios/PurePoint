use super::*;

fn role(content: &str) -> Role {
    Role::parse(content).unwrap()
}

fn reviewer() -> Access {
    role(builtin::content(REVIEWER).unwrap()).within(Who::role_here(REVIEWER), &Access::full())
}

fn try_run(access: &Access, line: &str) -> Result<(), String> {
    let home = Path::new(env!("CARGO_MANIFEST_DIR"));
    access.runs(line, home, home)
}

fn runs(access: &Access, line: &str) -> bool {
    try_run(access, line).is_ok()
}

/// Whose the roles of `access` are, its own first.
fn whose(access: &Access) -> Vec<Who> {
    let who = access.chain.iter().map(|link| link.who.clone());
    who.collect()
}

#[test]
fn given_the_built_in_roles_should_be_everything_and_only_looking() {
    let full = role(builtin::content(FULL).unwrap());
    let full = full.within(Who::role_here(FULL), &Access::full());
    assert_eq!(full, Access::without_a_role(None));
    assert!(full.is_full());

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
    .within(Who::role_here("lead"), &Access::full());
    assert!(lead.may_start("tester") && !lead.may_start("lead"));

    // More than its parent has.
    let tester = role(
        "permissions: [read, start, delete]
commands: [cargo test, git status]
tools: [linear/create, github]
may_start: [tester, other]",
    )
    .within(Who::role_here("tester"), &lead);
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
    let full = role(builtin::content(FULL).unwrap()).within(Who::role_here(FULL), &tester);
    assert_eq!(full, tester.starts());
    assert!(full.is_within(&tester) && tester.is_within(&full));
}

/// A role that isn't named anything to start may start its own, but only with
/// the permission for it.
#[test]
fn given_roles_that_start_nobody_should_compare_only_what_they_allow() {
    let of = |name: &str, yaml: &str| role(yaml).within(Who::role_here(name), &Access::full());
    let less = of("less", "permissions: [read]");
    let lead = of("lead", "permissions: [read, message]");
    assert!(less.is_within(&lead) && !lead.is_within(&less));
    let starts = of("starts", "permissions: [read, start]");
    assert!(less.is_within(&starts) && !starts.is_within(&lead));
    // Whom it may start is a limit of its own.
    let other = of("other", "permissions: [read, start]");
    assert!(!other.is_within(&starts) && !starts.is_within(&other));
    assert!(starts.is_within(&Access::full()) && !Access::full().is_within(&starts));
}

#[test]
fn given_a_copy_made_by_another_should_have_only_what_both_have() {
    let copy = Access::full().within(&reviewer());
    assert_eq!(copy, reviewer().starts());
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
    // Nor can one above it be called that.
    for who in ["role", "unknown"] {
        let who = |name: &str| format!(r#"{{"{who}":{{"name":"{name}"}}}}"#);
        assert!(serde_json::from_str::<Who>(&who("x")).is_ok());
        assert!(serde_json::from_str::<Who>(&who("x\\nby=ag-9")).is_err());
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
        Some(level) => {
            format!("permissions: [start]\nmay_start: [b]\ncomputer: {{level: {level}}}")
        }
    };
    let all = [None, Some(Trust::Off), Some(Trust::Ask), Some(Trust::Full)];
    for parent in all {
        for child in all {
            let above = role(&at(parent)).within(Who::role_here("a"), &Access::full());
            let access = role(&at(child)).within(Who::role_here("b"), &above);
            let lowest = parent.into_iter().chain(child).min();
            let lowest = lowest.unwrap_or(Trust::Full);
            assert_eq!(access.computer(), lowest, "{parent:?} > {child:?}");
            assert!(access.is_within(&above));
            // One that is made by another, whichever it is.
            assert_eq!(above.within(&access).computer(), lowest);
            assert_eq!(access.within(&above).computer(), lowest);
            assert!(access.is_within(&access.within(&above)));
            // `full` is all that its parent has, and no more.
            let full = role(builtin::content(FULL).unwrap());
            let full = full.within(Who::role_here(FULL), &above);
            assert_eq!(full.computer(), above.computer());
            assert_eq!(full.role, "a");
        }
    }
}

const RULES: &str = r#"
permissions: [start]
may_start: [a, b]
computer:
  level: full
  rules:
    - {site: "*", answer: never}
    - {site: "*.github.com", answer: allow}
    - {what: publish, answer: ask, until: 2027-01-01T00:00:00Z}
    - {what: send, app: {mac: com.example.chat, windows: "Example!Chat"}, control: Send, answer: never}
    - {app: {windows: "Example!Bank"}, answer: never}
    - {app: "*", answer: ask}
"#;

#[test]
fn given_a_roles_rules_should_send_those_for_the_system_it_works_on() {
    let access = role(RULES).within(Who::role_here("a"), &Access::full());
    let rules = &access.chain[0].rules;
    let on = |system| {
        let rules = rules.iter().map(|rule| rule.on(system)).enumerate();
        let sent = rules.filter_map(|(at, rule)| Some(rule?.sent(&format!("a/{}", at + 1))));
        sent.collect::<Vec<_>>()
    };
    let mac = serde_json::json!([
        {"id": "a/1", "site": "*", "answer": "never"},
        {"id": "a/2", "site": "*.github.com", "answer": "allow"},
        {"id": "a/3", "what": "publish", "answer": "ask", "until": "2027-01-01T00:00:00Z"},
        {"id": "a/4", "what": "send", "app": "com.example.chat", "control": "Send", "answer": "never"},
        {"id": "a/6", "app": "*", "answer": "ask"},
    ]);
    assert_eq!(serde_json::json!(on(Some(System::Mac))), mac);
    let windows = on(Some(System::Windows));
    assert_eq!(windows[3]["app"], "Example!Chat");
    assert_eq!(windows[4]["app"], "Example!Bank");
    assert_eq!(on(None).len(), 4);
    // It goes to other computers, and into the database.
    let text = serde_json::to_string(&access).unwrap();
    assert_eq!(serde_json::from_str::<Access>(&text).unwrap(), access);
}

#[test]
fn given_rules_above_an_agent_should_hold_it_and_its_copies_to_all_of_them() {
    let above = role(RULES).within(Who::role_here("a"), &Access::full());
    let plain = role("permissions: [start]");
    let below = plain.within(Who::role_here("b"), &above);
    let (a, b) = (Who::role_here("a"), Who::role_here("b"));
    assert_eq!(whose(&below), [b.clone(), a.clone()]);
    assert_eq!(below.chain[1].rules, above.chain[0].rules);
    // Who only passes its own on, however often.
    let deep = (0..50).fold(below.clone(), |access, _| access.starts());
    assert_eq!(whose(&deep), [b.clone(), b.clone(), a.clone()]);

    assert!(below.is_within(&above));
    assert!(!above.is_within(&below) || above.permissions == below.permissions);
    let free = role("permissions: [start]").within(Who::role_here("b"), &Access::full());
    assert!(!free.is_within(&above));
    // A copy that one of them makes has those above both.
    let copy = free.within(&above);
    assert_eq!(whose(&copy), [b, a]);
    assert!(copy.is_within(&above));
}

#[test]
fn given_who_started_an_agent_should_tell_the_person_from_an_agent_without_a_role() {
    let person = Access::full();
    let first = person.starts();
    let second = first.starts();
    assert_eq!(first, Access::without_a_role(None));
    assert_eq!(second, Access::without_a_role(Some(Who::NoRole)));
    assert_eq!(second.starts(), second);
    // None is kept from anything, and may do as much as the other.
    let all = [&person, &first, &second];
    for one in all {
        assert!(one.is_full() && one.name().is_none());
        assert!(all.iter().all(|other| one.is_within(other)));
    }

    let said = |access: &Access| SaidOf::of(&access.chain);
    assert_eq!(said(&person), None);
    let (of_first, of_second) = (said(&first).unwrap(), said(&second).unwrap());
    assert!(of_first.allows(&first.chain) && !of_first.allows(&second.chain));
    assert!(of_second.allows(&second.chain) && of_second.allows(&first.chain));
    assert!(!of_second.allows(&person.chain));
}

#[test]
fn given_an_always_should_count_only_for_that_role_and_only_below_who_was_there() {
    let plain = role("permissions: [start]\nmay_start: [a, b, c]");
    let as_role = |name: &str, project: &str| Who::Role {
        name: name.into(),
        project: Some(project.into()),
        machine: None,
    };
    let of = |who: &[Who]| {
        let mut access = Access::full();
        for who in who.iter().rev() {
            access = match who {
                Who::NoRole => access.starts(),
                who => plain.within(who.clone(), &access),
            };
        }
        access
    };
    let (a, b, c) = (as_role("a", "/p"), as_role("b", "/p"), as_role("c", "/p"));
    let said = SaidOf::of(&of(&[a.clone(), b.clone(), Who::NoRole]).chain).unwrap();
    assert_eq!(
        said.says(),
        "an agent in the role “a” of p that you or an agent in the role “b” of p, or an agent without a role started"
    );
    for (chain, counts) in [
        (vec![a.clone()], true),
        (vec![a.clone(), b.clone()], true),
        (vec![a.clone(), Who::NoRole, b.clone()], true),
        (vec![a.clone(), c.clone()], false),
        (vec![a.clone(), b.clone(), c], false),
        (vec![a.clone(), a.clone()], false),
        (vec![b.clone(), Who::NoRole], false),
        (vec![as_role("a", "/other")], false),
        (vec![a.clone().told_by("m-1")], false),
        (vec![Who::role_here("a")], false),
    ] {
        assert_eq!(said.allows(&of(&chain).chain), counts, "{chain:?}");
    }
    // Whose role it is came from before anybody noted it.
    let mut old = of(std::slice::from_ref(&a));
    old.chain[0].who = Who::Unknown { name: "a".into() };
    assert_eq!(SaidOf::of(&old.chain), None);
    assert_eq!(SaidOf::of(&plain.within(b, &old).chain), None);
    assert!(a.covers(&old.chain[0].who) && !old.chain[0].who.covers(&a));
    // From here to another computer and back it is the same role.
    let there = a.clone().told_by("m-1");
    assert_ne!(there, a);
    assert_eq!(there.clone().read_by(Some("m-2"), "m-1"), there);
    assert_eq!(there.read_by(Some("m-1"), "m-2"), a);
}

#[test]
fn given_a_chain_from_another_computer_should_never_be_taken_for_one_from_here() {
    let read = |chain: &[Who]| {
        let mut access = Access::full();
        access.chain = chain.iter().cloned().map(Link::free).collect();
        access.read_by(Some("m-here"), "m-there");
        whose(&access)
    };
    let there = |who: Who| who.read_by(Some("m-here"), "m-there");
    let (a, plain) = (Who::role_here("a"), Who::NoRole);
    let plain_there = there(plain.clone());
    assert_ne!(plain_there, plain);
    // What names no machine is of the one that sent it.
    assert_eq!(
        read(&[a.clone(), plain]),
        [there(a.clone()), plain_there.clone()]
    );
    // One that claims to be from here alone still came from there.
    assert_eq!(
        read(&[a.clone().told_by("m-here")]),
        [a, plain_there.clone()]
    );
    // The person there.
    assert_eq!(read(&[]), []);
    assert!(Who::NoRole.covers(&plain_there) && !plain_there.covers(&Who::NoRole));
}

#[test]
fn given_a_computer_that_says_nothing_clear_should_refuse_the_role() {
    for (yaml, why) in [
        // One spelling: not the one from before.
        ("computer: ask", "invalid type"),
        ("apps: [Xcode]", "unknown field `apps`"),
        ("sites: [x.com]", "unknown field `sites`"),
        ("computer: {level: some}", "unknown variant"),
    ] {
        let error = Role::parse(&format!("permissions: []\n{yaml}")).unwrap_err();
        assert!(error.contains(why), "{yaml}: {error}");
    }
    for (rule, why) in [
        ("{answer: ask}", "needs `what`"),
        ("{what: pay}", "missing field `answer`"),
        ("{what: fly, answer: ask}", "unknown variant"),
        ("{what: pay, answer: off}", "unknown variant"),
        ("{id: x, what: pay, answer: ask}", "unknown field"),
        ("{times: 3, what: pay, answer: allow}", "unknown field"),
        ("{app: com.a, answer: never}", "`app` is"),
        ("{app: {}, answer: never}", "needs an ID"),
        ("{app: {linux: x}, answer: never}", "`app` is"),
        ("{app: {mac: ' '}, answer: never}", "can't be the name"),
        ("{app: '*', site: x.com, answer: never}", "not both"),
        (
            "{what: send, control: Send, answer: never}",
            "`control` needs",
        ),
        (
            "{site: x.com, control: Send, exactly: a, answer: never}",
            "unknown field",
        ),
        (
            "{site: x.com, what: send, control: Send, answer: allow}",
            "can't be allowed by its name",
        ),
        ("{site: x.com, answer: never, until: soon}", "invalid"),
        (
            "{site: 'https://x.com', answer: never}",
            "not a website's name",
        ),
        ("{site: x.com/a, answer: never}", "not a website's name"),
        ("{site: X.com, answer: never}", "not a website's name"),
        ("{site: x.com., answer: never}", "not a website's name"),
        (
            "{site: 'ex\u{e4}mple.com', answer: never}",
            "not a website's name",
        ),
        ("{site: '*x.com', answer: never}", "not a website's name"),
        ("{site: 'x.*', answer: never}", "not a website's name"),
        ("{site: 'x.com:443', answer: never}", "usual port"),
        ("{site: 'x.com:0', answer: never}", "not a port"),
        ("{site: 'x.com:08080', answer: never}", "not a port"),
        ("{site: '127.1', answer: never}", "address in full"),
        ("{site: '2130706433', answer: never}", "address in full"),
        ("{site: '0x7f.1', answer: never}", "address in full"),
        ("{site: 'x.0x7f:3000', answer: never}", "address in full"),
        ("{site: '127.0.0.01', answer: never}", "address in full"),
        ("{site: '*.127.0.0.1', answer: never}", "under an address"),
        (
            "{site: '*.github.io:8443', answer: never}",
            "strangers share",
        ),
        ("{site: '*.github.io', answer: never}", "strangers share"),
        ("{site: '*.co.uk', answer: never}", "strangers share"),
        ("{site: '*.com', answer: never}", "strangers share"),
    ] {
        let yaml = format!("permissions: []\ncomputer: {{level: ask, rules: [{rule}]}}");
        let error = Role::parse(&yaml).unwrap_err();
        assert!(error.contains(why), "{rule}: {error}");
    }
    for site in [
        "localhost:3000",
        "x.com:80",
        "ana.github.io",
        "*.ana.github.io",
        "*.x.com:8443",
        "127.0.0.1:3000",
        "1.example.com",
        "xn--exmple-cua.com",
        "*.example.com",
        "127.0.0.1",
        "*",
    ] {
        let yaml = format!(
            "permissions: []\ncomputer: {{level: ask, rules: [{{site: '{site}', answer: ask}}]}}"
        );
        assert!(Role::parse(&yaml).is_ok(), "{site}");
    }
}

#[test]
fn given_a_rule_should_say_it_in_words_with_the_id_of_the_app() {
    let about = |text: &str| serde_json::from_str::<About>(text).unwrap();
    for (rule, says) in [
        (
            r#"{"what":"publish","site":"github.com"}"#,
            "publish on github.com",
        ),
        (
            r#"{"site":"*.github.com"}"#,
            "use every website under github.com",
        ),
        (
            r#"{"site":"*"}"#,
            "use any website without a rule of its own",
        ),
        (r#"{"app":"com.a","app_name":"A"}"#, "use “A” (com.a)"),
        (
            r#"{"what":"send","app":"com.a","app_name":"A","control":"Go"}"#,
            "send in “A” (com.a) with the button “Go”",
        ),
        (
            r#"{"app":"com.a","app_name":"A","control":"Go” or “No"}"#,
            "use the button “Go’ or ’No” in “A” (com.a)",
        ),
        (
            r#"{"what":"send","site":"x.com","control":"Go","exactly":"with “Name”: “Bob”"}"#,
            "send on x.com with the button “Go”, exactly this: with “Name”: “Bob”",
        ),
        (r#"{"site":"x.com:80"}"#, "use x.com, without encryption"),
        (
            r#"{"what":"send","site":"*.x.com:80"}"#,
            "send on every website under x.com, without encryption",
        ),
        (r#"{"site":"x.com:8080"}"#, "use x.com:8080"),
        (
            r#"{"what":"send","site":"*.x.com:8443"}"#,
            "send on every website under x.com:8443",
        ),
        (r#"{"what":"pay"}"#, "pay anywhere"),
    ] {
        let about = about(rule);
        assert_eq!(about.check(), Ok(()));
        assert_eq!(about.says(), says);
    }
    for wrong in [
        r#"{"app":"*","app_name":"All"}"#,
        r#"{"app_name":"A","what":"send"}"#,
        r#"{"what":"send","app":"com.a","control":""}"#,
        r#"{"app":"com.a","control":" \u200b\u00a0"}"#,
        r#"{"what":"send","control":"Go"}"#,
        r#"{"what":"send","app":"com.a","exactly":"a"}"#,
        r#"{"what":"send","app":"com.a","control":"Go","exactly":""}"#,
    ] {
        assert!(about(wrong).check().is_err(), "{wrong}");
    }
    let limited = Rule {
        times: Some(1),
        ..Rule::new(Answer::Never, about(r#"{"what":"pay"}"#))
    };
    assert!(limited.check().is_err());
}

/// Two different rules that look the same on the card.
#[test]
fn given_a_name_with_what_nobody_sees_should_refuse_it() {
    let mut taken = Vec::new();
    for unseen in [
        '\u{ad}',
        '\u{34f}',
        '\u{61c}',
        '\u{115f}',
        '\u{180e}',
        '\u{200c}',
        '\u{200d}',
        '\u{3164}',
        '\u{fe0f}',
        '\u{e0100}',
    ] {
        let app = About {
            what: Some(Step::Send),
            app: Some(format!("com.apple{unseen}.mail")),
            app_name: Some("Mail".into()),
            ..About::default()
        };
        if app.check().is_ok() {
            taken.push(format!("U+{:04X}", u32::from(unseen)));
        }
    }
    assert!(taken.is_empty(), "{taken:?}");
}

/// An app or a page chooses the text in it: kept to the letter or refused,
/// and never shown as another.
#[test]
fn given_what_was_agreed_to_should_keep_it_whole_and_show_all_of_it() {
    let of = |exactly: &str| About {
        what: Some(Step::Send),
        site: Some("x.com".into()),
        control: Some("Go".into()),
        exactly: Some(exactly.into()),
        ..About::default()
    };
    let whole = "with “Name”: “Bob”, in “New contact”";
    let shown = [
        (whole, whole),
        ("a\nNever: b", "a⟨line break⟩Never: b"),
        ("a\r\tb", "a⟨U+000D⟩⟨U+0009⟩b"),
        ("Se\u{202e}dn", "Se⟨U+202E⟩dn"),
        ("a\u{2028}\u{200d}\u{a0}b", "a⟨U+2028⟩\u{200d}⟨U+00A0⟩b"),
        (" a  b ", "⟨space⟩a ⟨space⟩b⟨space⟩"),
        ("a⟨line break⟩b", "a⟨U+27E8⟩line break⟩b"),
        ("**[a](https://b.c)**", "**[a](https://b.c)**"),
    ];
    for (exactly, seen) in shown {
        let about = of(exactly);
        assert!(about.check().is_ok(), "{exactly:?}");
        let said = format!("send on x.com with the button “Go”, exactly this: {seen}");
        assert_eq!(about.says(), said);
        // It comes back, and goes to the server, as it was.
        let text = serde_json::to_string(&about).unwrap();
        assert_eq!(serde_json::from_str::<About>(&text).unwrap(), about);
        let sent = Rule::new(Answer::Allow, about).sent("cr-1");
        assert_eq!(sent["exactly"], exactly);
    }
    assert!(of(&"ü".repeat(1000)).check().is_ok());
    assert!(of(&"ü".repeat(1001)).check().is_err());
}

#[test]
fn given_a_rule_about_a_button_should_allow_only_all_of_it_and_forbid_it_by_name() {
    let all = About {
        what: Some(Step::Send),
        site: Some("x.com".into()),
        control: Some("Go".into()),
        exactly: Some("with “Name”: “Bob”".into()),
        ..About::default()
    };
    let without = |change: fn(&mut About)| {
        let mut about = all.clone();
        change(&mut about);
        about
    };
    let by_name = without(|it| it.exactly = None);
    let whatever = without(|it| (it.what, it.exactly) = (None, None));
    assert_eq!(all.never(), whatever);
    for (answer, about, fine) in [
        (Answer::Allow, &all, true),
        (Answer::Allow, &by_name, false),
        (Answer::Allow, &whatever, false),
        (Answer::Allow, &without(|it| it.what = None), false),
        (Answer::Never, &all, false),
        (Answer::Never, &by_name, true),
        (Answer::Never, &whatever, true),
        (Answer::Ask, &whatever, true),
        (Answer::Ask, &all, false),
    ] {
        let rule = Rule::new(answer, about.clone());
        assert_eq!(rule.check().is_ok(), fine, "{rule:?}");
        // Nobody writes all of it by hand.
        let written = fine && about.exactly.is_none();
        assert_eq!(rule.check_written().is_ok(), written, "{rule:?}");
    }
    // Without a button, a Never is about the same as the Always.
    let pay = without(|it| (it.control, it.exactly) = (None, None));
    assert_eq!(pay.never(), pay);
}

#[test]
fn given_the_id_of_an_app_should_take_a_path_and_refuse_what_the_server_does() {
    let app = |id: &str| About {
        app: Some(id.to_owned()),
        ..About::default()
    };
    let long = format!("C:\\{}.exe", "a".repeat(2041));
    for id in [
        "com.apple.mail",
        "Example.Notes_8wekyb3d8bbwe!App",
        r"C:\Program Files (x86)\Bob's Übung\例 [2].exe",
        &long,
    ] {
        assert_eq!(app(id).check(), Ok(()), "{id}");
    }
    let longer = format!("{long}e");
    for id in [
        "",
        " a",
        "a ",
        "a\nb",
        "a\u{200b}b",
        "a\u{200d}b",
        "a\u{a0}b",
        "a\u{13430}b",
        "a“b",
        "a»b",
        "a''b",
        "a``b",
        "a’'b",
        &longer,
    ] {
        assert!(app(id).check().is_err(), "{id:?}");
    }
}

#[test]
fn given_other_capitals_should_be_about_the_same_app_and_button() {
    let about = |app: &str, control: &str| About {
        app: Some(app.to_owned()),
        control: Some(control.to_owned()),
        ..About::default()
    };
    let one = about(r"C:\Apps\Über.exe", "Send");
    assert!(one.is_same(&about(r"c:\apps\über.EXE", "SEND")));
    assert!(!one.is_same(&about(r"C:\Apps\Uber.exe", "Send")));
    let filled = |text: &str| About {
        exactly: Some(text.to_owned()),
        ..one.clone()
    };
    assert!(!filled("Hi").is_same(&filled("hi")));
}

#[test]
fn given_a_role_that_was_lowered_should_hold_whom_it_was_given_before() {
    let who = Who::role_here("a");
    let yaml = "permissions: [start]\nmay_start: [b]";
    let given = |as_of| {
        let mut access = role(yaml).within(who.clone(), &Access::full());
        access.chain[0].as_of = as_of;
        access
    };
    let lowered = |level, nth| Lowered {
        who: who.clone(),
        level,
        nth,
    };
    let all = [lowered(Trust::Off, 1), lowered(Trust::Ask, 3)];
    for (as_of, level) in [
        (0, Trust::Off),
        // It was started after that, when the role had more again.
        (1, Trust::Ask),
        (2, Trust::Ask),
        (3, Trust::Full),
    ] {
        let access = given(as_of);
        assert_eq!(access.held(&all).computer(), level, "{as_of}");
        // Whom it starts, in another role, and whom that starts.
        let below = role("permissions: []").within(Who::role_here("b"), &access);
        assert_eq!(below.held(&all).computer(), level, "{as_of}");
        assert_eq!(below.starts().held(&all).computer(), level, "{as_of}");
        // Another's copy of it.
        let copy = access.within(&Access::without_a_role(None));
        assert_eq!(copy.held(&all).computer(), level, "{as_of}");
    }
    // A role of that name of another project, or of another computer.
    let project = |name: &str| Who::Role {
        name: name.into(),
        project: Some("/p".into()),
        machine: None,
    };
    for other in [
        project("a"),
        who.clone().told_by("m-1"),
        Who::role_here("c"),
    ] {
        let access = role(yaml).within(other, &Access::full());
        assert_eq!(access.held(&all).computer(), Trust::Full);
    }
}

#[test]
fn given_a_role_at_off_should_keep_its_rules() {
    let off = role("permissions: []\ncomputer: {level: off, rules: [{what: pay, answer: ask}]}");
    assert_eq!(off.computer.as_ref().unwrap().rules.len(), 1);
    // Without a level, it is what the computer allows.
    let open = role("permissions: []\ncomputer: {rules: [{what: pay, answer: ask}]}");
    let access = open.within(Who::role_here("a"), &Access::full());
    assert_eq!(access.computer(), Trust::Full);
    assert_eq!(access.chain[0].rules.len(), 1);
}

#[test]
fn given_a_never_should_hold_for_that_and_what_is_under_it_and_nothing_else() {
    let about = |text: &str| serde_json::from_str::<About>(text).unwrap();
    let in_app = r#"{"what":"send","app":"com.a","app_name":"A"}"#;
    let on_site = r#"{"what":"pay","site":"shop.x.com"}"#;
    for (rule, asked, holds) in [
        (r#"{"what":"send"}"#, in_app, true),
        (r#"{"what":"pay"}"#, in_app, false),
        (r#"{"app":"COM.A"}"#, in_app, true),
        (r#"{"app":"com.b"}"#, in_app, false),
        (r#"{"app":"com.a","control":" send "}"#, in_app, false),
        (
            r#"{"app":"com.a","control":" send "}"#,
            r#"{"what":"send","app":"com.a","control":"Send"}"#,
            true,
        ),
        (r#"{"app":"*"}"#, in_app, true),
        (r#"{"app":"*"}"#, on_site, false),
        (r#"{"app":"*"}"#, r#"{"what":"send"}"#, false),
        // What isn't said can't be held to.
        (r#"{"what":"send"}"#, r#"{"app":"com.a"}"#, false),
        (
            r#"{"what":"send","app":"com.a"}"#,
            r#"{"what":"send"}"#,
            false,
        ),
        (r#"{"site":"*"}"#, on_site, true),
        (r#"{"site":"shop.x.com"}"#, on_site, true),
        (r#"{"site":"*.x.com"}"#, on_site, true),
        (r#"{"site":"x.com"}"#, on_site, false),
        (r#"{"site":"*.shop.x.com"}"#, on_site, false),
        (r#"{"site":"shop.x.com:80"}"#, on_site, false),
        (r#"{"site":"*.x.com"}"#, r#"{"site":"a.x.com:80"}"#, true),
        (r#"{"site":"x.com:80"}"#, r#"{"site":"x.com:80"}"#, true),
    ] {
        let never = Rule::new(Answer::Never, about(rule));
        assert_eq!(forbids(&[never], &about(asked)), holds, "{rule} {asked}");
        let ask = Rule::new(Answer::Ask, about(rule));
        assert!(!forbids(&[ask], &about(asked)), "{rule} {asked}");
    }
    // `*` is what has no rule of its own about the same.
    let every = || Rule::new(Answer::Never, about(r#"{"app":"*"}"#));
    for (own, holds) in [
        (r#"{"app":"com.a"}"#, false),
        (r#"{"app":"com.b"}"#, true),
        (r#"{"what":"send","app":"com.a"}"#, true),
        (r#"{"what":"send"}"#, true),
    ] {
        let rules = [every(), Rule::new(Answer::Ask, about(own))];
        assert_eq!(forbids(&rules, &about(in_app)), holds, "{own}");
    }
    // Its own is on the same port, and none about the place lifts a button's.
    for what in ["keep", "unclear", "send"] {
        let every = format!(r#"{{"what":"{what}","site":"*"}}"#);
        let button = format!(r#"{{"what":"{what}","site":"*","control":"Save"}}"#);
        let on = |site: &str| format!(r#"{{"what":"{what}","site":"{site}","control":"Save"}}"#);
        let own = |site: &str| format!(r#"{{"what":"{what}","site":"{site}"}}"#);
        for (never, own, asked, holds) in [
            (&every, own("x.com"), on("x.com"), false),
            (&every, own("x.com"), on("x.com:8443"), true),
            (&every, own("x.com"), on("x.com:80"), true),
            (&every, own("*.com"), on("x.com:80"), true),
            (&every, own("x.com:80"), on("x.com:80"), false),
            (&every, own("x.com:80"), on("x.com"), true),
            (&button, own("x.com"), on("x.com"), true),
        ] {
            for answer in [Answer::Allow, Answer::Ask] {
                let rules = [
                    Rule::new(Answer::Never, about(never)),
                    Rule::new(answer, about(&own)),
                ];
                assert_eq!(forbids(&rules, &about(&asked)), holds, "{rules:?} {asked}");
            }
        }
    }
}

/// `keep` was `unclear` once: what a person closed then stays closed.
#[test]
fn given_a_save_on_a_page_should_hold_to_what_is_said_of_unclear_unless_a_closer_rule_lifts_it() {
    let about = |text: &str| serde_json::from_str::<About>(text).unwrap();
    let asked = r#"{"what":"keep","site":"x.com","control":"Save"}"#;
    let on_port = r#"{"what":"keep","site":"x.com:8443","control":"Save"}"#;
    let in_app = r#"{"what":"keep","app":"com.a"}"#;
    let none = r#"{"what":"unclear"}"#;
    let every = r#"{"what":"unclear","site":"*"}"#;
    let here = r#"{"what":"unclear","site":"x.com"}"#;
    let button = r#"{"what":"unclear","site":"x.com","control":"Save"}"#;
    let every_button = r#"{"what":"unclear","site":"*","control":"Save"}"#;
    let keep = r#"{"what":"keep"}"#;
    let keep_every = r#"{"what":"keep","site":"*"}"#;
    let keep_here = r#"{"what":"keep","site":"x.com"}"#;
    let keep_port = r#"{"what":"keep","site":"x.com:8443"}"#;
    for (never, other, asked, holds) in [
        // A never of before holds, wherever it is.
        (none, None, asked, true),
        (every, None, asked, true),
        (here, None, asked, true),
        (button, None, asked, true),
        (none, None, in_app, true),
        (r#"{"what":"unclear","site":"y.com"}"#, None, asked, false),
        // One about this does too, and says nothing of the other.
        (keep, None, asked, true),
        (keep, None, r#"{"what":"unclear","site":"x.com"}"#, false),
        // As close or closer lifts it, and no other.
        (none, Some(keep), asked, false),
        (none, Some(keep_every), asked, false),
        (none, Some(keep_here), asked, false),
        (every, Some(keep), asked, true),
        (every, Some(keep_every), asked, false),
        (every, Some(keep_here), asked, false),
        (here, Some(keep), asked, true),
        (here, Some(keep_every), asked, true),
        (here, Some(keep_here), asked, false),
        (
            here,
            Some(r#"{"what":"keep","site":"*.com"}"#),
            asked,
            false,
        ),
        (here, Some(r#"{"what":"keep","site":"y.com"}"#), asked, true),
        // Another place of the same page: only the rule that names it.
        (here, Some(keep_here), on_port, true),
        (here, Some(keep_port), on_port, false),
        (
            here,
            Some(r#"{"what":"keep","site":"*.com:8443"}"#),
            on_port,
            false,
        ),
        (here, Some(keep_port), asked, true),
        // For this very button it always holds, and one lifts nothing.
        (button, Some(keep_here), asked, true),
        (every_button, Some(here), asked, true),
        (every_button, Some(keep_here), asked, true),
        (
            here,
            Some(r#"{"what":"keep","site":"x.com","control":"Save"}"#),
            asked,
            true,
        ),
        // Nor does one about another kind, or another website.
        (here, Some(r#"{"what":"send","site":"x.com"}"#), asked, true),
        (none, Some(r#"{"what":"keep","site":"y.com"}"#), asked, true),
        // What lifts it is only about this kind.
        (
            here,
            Some(keep_here),
            r#"{"what":"unclear","site":"x.com"}"#,
            true,
        ),
        (r#"{"site":"x.com"}"#, Some(keep_here), asked, true),
    ] {
        for answer in [Answer::Allow, Answer::Ask] {
            let other = other.map(|it| Rule::new(answer, about(it)));
            let rules: Vec<_> = [Rule::new(Answer::Never, about(never))]
                .into_iter()
                .chain(other)
                .collect();
            assert_eq!(forbids(&rules, &about(asked)), holds, "{rules:?} {asked}");
        }
    }
    // A yes to the one is none to the other.
    let rules = [
        Rule::new(Answer::Allow, about(here)),
        Rule::new(Answer::Never, about(keep_here)),
    ];
    assert!(forbids(&rules, &about(asked)));
}

#[test]
fn given_a_rule_about_saving_on_websites_should_promise_no_more_than_it_does() {
    for (about, says) in [
        (
            r#"{"what":"keep"}"#,
            "save or create something on websites, unless a closer rule says otherwise",
        ),
        (
            r#"{"what":"keep","site":"x.com"}"#,
            "save or create something on x.com",
        ),
        (
            r#"{"what":"keep","site":"*"}"#,
            "save or create something on any website without a rule of its own",
        ),
        (
            r#"{"what":"keep","app":"com.a","app_name":"A"}"#,
            "save or create something on websites in “A” (com.a)",
        ),
    ] {
        let rule = Rule::new(Answer::Allow, serde_json::from_str(about).unwrap());
        assert_eq!(rule.check_written(), Ok(()));
        assert_eq!(rule.about.says(), says);
        assert_eq!(rule.sent("cr-1")["what"], "keep");
    }
    let role = role("permissions: []\ncomputer: {rules: [{what: keep, answer: never}]}");
    assert_eq!(role.computer.unwrap().rules[0].what, Some(Step::Keep));
}

/// The window that opens files, as the tool words the question about it.
#[test]
fn given_an_always_for_files_should_show_folder_and_website_and_send_it_unchanged() {
    let of = |site: &str, exactly: &str| About {
        what: Some(Step::Upload),
        site: Some(site.into()),
        control: Some("Open".into()),
        exactly: Some(exactly.into()),
        ..About::default()
    };
    let for_shop = |exactly: &str| of("shop.example.org", exactly);
    for (exactly, folder) in [
        (r#"{"folder":"C:\\Photos\\"}"#, r"C:\Photos\"),
        (r#"{"folder":"/Users/ana/Photos/"}"#, "/Users/ana/Photos/"),
        (r#"{"folder":"/a”  b/"}"#, "/a’ ⟨space⟩b/"),
    ] {
        let about = for_shop(exactly);
        let said = format!("upload files in “{folder}” to shop.example.org");
        assert_eq!(about.says(), said);
        let rule = Rule::new(Answer::Allow, about);
        assert_eq!(rule.check(), Ok(()));
        let kept = serde_json::to_string(&rule).unwrap();
        assert_eq!(serde_json::from_str::<Rule>(&kept).unwrap(), rule);
        assert_eq!(rule.sent("cr-1")["exactly"], exactly);
    }
    // What isn't exactly that is shown whole.
    let folder = r#"{"folder":"/a/"}"#;
    for about in [
        for_shop(r#"{"folder":"/a/","more":1}"#),
        for_shop(r#"{"folder":"/x/","folder":"/a/"}"#),
        for_shop(r#"{ "folder":"/a/"}"#),
        for_shop(r#"{"folder":"/a"}"#),
        for_shop("with “folder”: “/a/”"),
        of("*", folder),
        of("*.example.org", folder),
        About {
            what: Some(Step::Send),
            ..for_shop(folder)
        },
    ] {
        let said = about.says();
        let exactly = visible(about.exactly.as_ref().unwrap());
        assert!(said.contains("the button “Open”"), "{said}");
        assert!(said.ends_with(&exactly), "{said}");
    }
}

#[test]
fn given_a_rule_for_every_file_should_leave_out_that_one_alone_and_say_where_it_is() {
    let written = |answer, site: Option<&str>| {
        let about = About {
            what: Some(Step::Upload),
            site: site.map(Into::into),
            ..About::default()
        };
        Rule::new(answer, about).check_written()
    };
    for site in [None, Some("*"), Some("x.com")] {
        let why = written(Answer::Allow, site).unwrap_err();
        assert!(why.contains("answer “Always” for its folder"), "{why}");
        assert!(written(Answer::Ask, site).is_ok() && written(Answer::Never, site).is_ok());
    }

    let file = |rules: &str| {
        format!(
            "# Mine\npermissions: []\ncomputer:\n  level: ask\n  rules:\n{rules}description: Mine\n"
        )
    };
    let fine = "    - {what: delete, answer: never}\n    - site: x.com\n      answer: allow\n";
    assert_eq!(left_out(&file(fine)), None);
    for (bad, more) in [
        ("    - {what: upload, answer: allow}\n", ""),
        (
            "    - answer: allow\n      site: x.com\n      what: upload\n",
            "",
        ),
        (
            "    - {what: upload, answer: allow, app: {mac: com.a}}\n    - {what: upload, answer: allow}\n",
            ", like one more",
        ),
    ] {
        for (rules, line) in [(format!("{fine}{bad}"), 9), (format!("{bad}{fine}"), 6)] {
            let content = file(&rules);
            assert_eq!(role(&content), role(&file(fine)), "{content}");
            let why = left_out(&content).unwrap();
            assert!(
                why.starts_with(&format!("line {line}: no rule allows")),
                "{why}"
            );
            assert!(why.contains(&format!("left out{more}, and")), "{why}");
        }
    }
    // Any other mistake still refuses all of it.
    let content = file("    - {what: upload, answer: allow}\n    - {what: pay}\n");
    assert!(Role::parse(&content).is_err() && left_out(&content).is_none());
    // Its number is the one it has in the file.
    let broken =
        "    - {what: upload, answer: allow}\n    - {app: '*', site: x.com, answer: ask}\n";
    let why = Role::parse(&file(broken)).unwrap_err();
    assert!(why.contains("rule 2 of `computer`"), "{why}");
}

/// The window that opens files, as the tool words the question about it.
#[test]
fn given_an_always_for_files_should_show_folder_and_website_and_send_it_unchanged() {
    let of = |site: &str, exactly: &str| About {
        what: Some(Step::Upload),
        site: Some(site.into()),
        control: Some("Open".into()),
        exactly: Some(exactly.into()),
        ..About::default()
    };
    let for_shop = |exactly: &str| of("shop.example.org", exactly);
    for (exactly, folder) in [
        (r#"{"folder":"C:\\Photos\\"}"#, r"C:\Photos\"),
        (r#"{"folder":"/Users/ana/Photos/"}"#, "/Users/ana/Photos/"),
        (r#"{"folder":"/a”  b/"}"#, "/a’ ⟨space⟩b/"),
    ] {
        let about = for_shop(exactly);
        let said = format!("upload files in “{folder}” to shop.example.org");
        assert_eq!(about.says(), said);
        let rule = Rule::new(Answer::Allow, about);
        assert_eq!(rule.check(), Ok(()));
        let kept = serde_json::to_string(&rule).unwrap();
        assert_eq!(serde_json::from_str::<Rule>(&kept).unwrap(), rule);
        assert_eq!(rule.sent("cr-1")["exactly"], exactly);
    }
    // What isn't exactly that is shown whole.
    let folder = r#"{"folder":"/a/"}"#;
    for about in [
        for_shop(r#"{"folder":"/a/","more":1}"#),
        for_shop(r#"{"folder":"/x/","folder":"/a/"}"#),
        for_shop(r#"{ "folder":"/a/"}"#),
        for_shop(r#"{"folder":"/a"}"#),
        for_shop("with “folder”: “/a/”"),
        of("*", folder),
        of("*.example.org", folder),
        About {
            what: Some(Step::Send),
            ..for_shop(folder)
        },
    ] {
        let said = about.says();
        let exactly = visible(about.exactly.as_ref().unwrap());
        assert!(said.contains("the button “Open”"), "{said}");
        assert!(said.ends_with(&exactly), "{said}");
    }
}

#[test]
fn given_a_rule_for_every_file_should_leave_out_that_one_alone_and_say_where_it_is() {
    let written = |answer, site: Option<&str>| {
        let about = About {
            what: Some(Step::Upload),
            site: site.map(Into::into),
            ..About::default()
        };
        Rule::new(answer, about).check_written()
    };
    for site in [None, Some("*"), Some("x.com")] {
        let why = written(Answer::Allow, site).unwrap_err();
        assert!(why.contains("answer “Always” for its folder"), "{why}");
        assert!(written(Answer::Ask, site).is_ok() && written(Answer::Never, site).is_ok());
    }

    let file = |rules: &str| {
        format!(
            "# Mine\npermissions: []\ncomputer:\n  level: ask\n  rules:\n{rules}description: Mine\n"
        )
    };
    let fine = "    - {what: delete, answer: never}\n    - site: x.com\n      answer: allow\n";
    assert_eq!(left_out(&file(fine)), None);
    for (bad, more) in [
        ("    - {what: upload, answer: allow}\n", ""),
        (
            "    - answer: allow\n      site: x.com\n      what: upload\n",
            "",
        ),
        (
            "    - {what: upload, answer: allow, app: {mac: com.a}}\n    - {what: upload, answer: allow}\n",
            ", like one more",
        ),
    ] {
        for (rules, line) in [(format!("{fine}{bad}"), 9), (format!("{bad}{fine}"), 6)] {
            let content = file(&rules);
            assert_eq!(role(&content), role(&file(fine)), "{content}");
            let why = left_out(&content).unwrap();
            assert!(
                why.starts_with(&format!("line {line}: no rule allows")),
                "{why}"
            );
            assert!(why.contains(&format!("left out{more}, and")), "{why}");
        }
    }
    // Any other mistake still refuses all of it.
    let content = file("    - {what: upload, answer: allow}\n    - {what: pay}\n");
    assert!(Role::parse(&content).is_err() && left_out(&content).is_none());
    // Its number is the one it has in the file.
    let broken =
        "    - {what: upload, answer: allow}\n    - {app: '*', site: x.com, answer: ask}\n";
    let why = Role::parse(&file(broken)).unwrap_err();
    assert!(why.contains("rule 2 of `computer`"), "{why}");
}

//! What becomes of keys when the store is slow, takes nothing or is changed by
//! others, and when this daemon ends halfway.

use std::sync::atomic::Ordering::Relaxed;

use super::*;

fn keys(names: &[&str]) -> Secrets {
    let of = |name: &&str| ((*name).to_owned(), Secret::new(format!("value-of-{name}")));
    names.iter().map(of).collect()
}

fn problem(answer: &Response) -> &str {
    match answer {
        Response::Error { message, .. } => message,
        other => panic!("{other:?}"),
    }
}

impl World {
    fn write(&self, name: &str, what: &Value) {
        std::fs::create_dir_all(self.dir.path().join("kept")).unwrap();
        std::fs::write(self.file(name), what.to_string()).unwrap();
    }

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.file(name)).unwrap()).unwrap()
    }

    fn again(&mut self) {
        self.tools = open(self.dir.path(), &self.callers, &self.vault);
    }

    async fn moves(&self) {
        let _turn = self.tools.changing.lock().await;
        self.tools.move_in().await;
    }

    async fn sweeps(&self) {
        let _turn = self.tools.changing.lock().await;
        self.tools.sweep().await;
    }

    async fn change(&self, tool: OwnTool, given: Secrets) -> Response {
        let saved = self.tools.save(tool, given, Some("fake"), None, true);
        saved.await
    }

    async fn token(&self) -> Value {
        echoed(&self.call("echo", json!({})).await)["token"].clone()
    }

    async fn signs_in(&self) {
        let back = Secret::new(self.begins().await);
        let done = self.tools.end_sign_in("fake", &back).await;
        assert!(matches!(done, Response::OwnTool { .. }), "{done:?}");
    }
}

#[tokio::test]
async fn given_a_slow_store_should_move_every_key_all_the_same() {
    let mut world = World::new();
    let names = ["A", "B", "C", "D", "E", "F"];
    let mut tool = world.tool("new");
    if let Runs::Server { env, .. } = &mut tool.runs {
        env.extend(names.map(str::to_owned));
    }
    world.write("tools.json", &json!([{"tool": tool, "added_at": 1}]));
    let mut values = keys(&names);
    values.extend(secrets());
    world.write("secrets.json", &json!({"fake": {"values": values}}));
    // Longer for all of them than one of them may take.
    world.vault.takes.store(200, Relaxed);
    world.again();
    world.moves().await;
    assert!(!world.file("secrets.json").exists());
    assert_eq!(world.values(), 8);
}

#[tokio::test]
async fn given_a_write_that_takes_too_long_should_leave_nothing_there_in_the_end() {
    let world = World::new();
    world.vault.takes.store(1500, Relaxed);
    // `opens` has to be quick enough, and what comes after it not.
    let vault = world.vault.clone();
    let id = "ky-late".to_owned();
    assert!(world.tools.will_write(vec![id.clone()]).is_ok());
    let late = world.tools.keys.write(vec![(id, b"late".to_vec())]).await;
    assert!(matches!(late, Err(Shut::Other(_))), "{late:?}");
    vault.takes.store(0, Relaxed);
    world.sweeps().await;
    let left = || world.tools.store(|store| store.left()).unwrap();
    assert_eq!(left(), ["ky-late"], "it may still come");
    until("it came", || world.values() == 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    world.sweeps().await;
    assert_eq!(world.values(), 0);
    assert!(left().is_empty());
}

#[tokio::test]
async fn given_a_new_name_while_keys_wait_should_lose_none_of_them() {
    let mut world = World::new();
    world.tools = world.as_before();
    world.shut(Some(Shut::Locked));
    let mut named = world.tool("new");
    named.name = "other".into();
    let saved = world.change(named.clone(), Secrets::new()).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    let waits = world.read("secrets.json");
    assert_eq!(waits, json!({"other": {"values": secrets()}}));

    // The daemon ended before `tools.json` had the new name.
    let mut world = World::new();
    world.write(
        "tools.json",
        &json!([{"tool": world.tool("new"), "added_at": 1}]),
    );
    let both = json!({"fake": {"values": secrets()}, "other": {"values": secrets()}});
    world.write("secrets.json", &both);
    world.again();
    world.moves().await;
    assert_eq!(world.values(), 2);
    assert!(!world.file("secrets.json").exists());
    assert_eq!(world.token().await, "sesame-open");

    // With another name it is another tool's, so it is written anew.
    let saved = world.change(named, Secrets::new()).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert_eq!(world.values(), 2);
    let kept = world.tools.get("other").unwrap_or_else(|_| panic!());
    let given = world.tools.given(&kept.tool).await;
    assert!(given.is_ok_and(|given| given.len() == 2));
}

#[tokio::test]
async fn given_a_file_that_is_there_again_should_keep_the_newer_values() {
    let mut world = World::new();
    world.tools = world.as_before();
    let before = world.read("secrets.json");
    world.moves().await;
    let newer = Secrets::from([("TOKEN".into(), Secret::new("newer-token"))]);
    world.change(world.tool("new"), newer).await;
    // As if it couldn't be deleted, or the daemon ended just before that.
    world.write("secrets.json", &before);
    world.again();
    for _ in 0..3 {
        world.moves().await;
    }
    assert!(!world.file("secrets.json").exists());
    assert_eq!(world.values(), 2);
    assert_eq!(world.token().await, "newer-token");
}

#[tokio::test]
async fn given_a_new_tool_should_not_get_what_waited_for_another_of_its_name() {
    let mut world = World::new();
    world.write("tools.json", &json!([]));
    world.write("secrets.json", &json!({"fake": {"values": secrets()}}));
    world.shut(Some(Shut::Locked));
    world.again();
    let tool = world.tool("new");
    let saved = world.tools.save(tool, Secrets::new(), None, None, true);
    let Response::OwnTool { tool } = saved.await else {
        panic!()
    };
    assert_eq!(tool.missing.len(), 2);
    assert!(!world.file("secrets.json").exists());
}

#[tokio::test]
async fn given_a_development_build_should_leave_the_released_ones_keys_as_they_are() {
    let mut world = World::new();
    world.vault.is_development.store(true, Relaxed);
    world.tools = world.as_before();
    let before = world.read("secrets.json");
    let mut named = world.tool("new");
    named.name = "other".into();
    for tool in [named, world.tool("old")] {
        let refused = world.change(tool, secrets()).await;
        assert!(problem(&refused).contains("there"), "{refused:?}");
    }
    // One without keys loses nothing.
    let run = |command: &str| {
        let runs = Runs::Program {
            command: command.into(),
            args: Vec::new(),
            env: Default::default(),
        };
        OwnTool::new("plain", runs)
    };
    let save = |tool, change| world.tools.save(tool, Secrets::new(), change, None, true);
    for saved in [
        save(run("one"), None).await,
        save(run("two"), Some("plain")).await,
        world.tools.remove("plain").await,
    ] {
        assert!(!matches!(saved, Response::Error { .. }), "{saved:?}");
    }
    // Typed here, it is this build's.
    let saved = world.change(world.tool("new"), secrets()).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert_eq!(world.token().await, "sesame-open");
    assert_eq!(world.read("secrets.json"), before);

    // So is a value for what a command fetches in the released one.
    std::fs::remove_file(world.file("secrets.json")).unwrap();
    world.fetch("TOKEN", "echo fetched").await;
    assert_eq!(world.token().await, "fetched");
    let typed = Secrets::from([("TOKEN".into(), Secret::new("typed-here"))]);
    world.change(world.tool("new"), typed).await;
    assert_eq!(world.token().await, "typed-here");
    world.vault.is_development.store(false, Relaxed);
    world.again();
    let Response::OwnTools { tools, .. } = world.tools.list() else {
        panic!()
    };
    assert_eq!(tools[0].fetched.len(), 1);
    assert_eq!(tools[0].missing, ["KEY"]);
}

#[tokio::test]
async fn given_a_sign_in_that_waits_should_say_so_and_go_on_by_itself() {
    let mut world = World::new();
    let web = world.web(&["--auth"]).await;
    let tool = at(&web, "mcp", &[]);
    world.write("tools.json", &json!([{"tool": tool, "added_at": 1}]));
    let place = super::store::place(&tool, &Secrets::new());
    let token = json!({"access_token": "old-access", "token_type": "bearer"});
    let sign_in = json!({"id": "si-1", "place": place, "credentials": {
        "client_id": "c", "token_response": token,
    }});
    world.write("secrets.json", &json!({"fake": {"sign_in": sign_in}}));
    for shut in [Shut::Locked, Shut::NoStore, Shut::NobodyLoggedIn] {
        world.shut(Some(shut));
        world.again();
        let info = world.info().await;
        assert_eq!(info.state, OwnToolState::Failed);
        for says in [info.problem.unwrap(), info.about_keys.unwrap()] {
            assert!(says.contains("the sign-in"), "{says}");
            // No command fetches one.
            assert!(!says.contains("command"), "{says}");
        }
        let begun = world.tools.begin_sign_in("fake", "http://127.0.0.1:9/x");
        assert!(problem(&begun.await).contains("the sign-in"));
    }
    world.shut(None);
    world.moves().await;
    assert!(!world.file("secrets.json").exists());
    assert_eq!(world.values(), 1);
    assert!(world.tools.trouble.lock().unwrap().is_empty());
    let signed = world.tools.signed_in("fake", None, place.as_deref()).await;
    assert_eq!(signed.unwrap().unwrap().id, "si-1");
}

/// The server takes each only once.
#[tokio::test]
async fn given_a_store_that_does_not_take_a_renewed_sign_in_should_not_lose_it() {
    let world = World::new();
    let web = world.web(&["--auth"]).await;
    let saved = world
        .tools
        .save(at(&web, "mcp", &[]), Secrets::new(), None, None, true);
    saved.await;
    world.signs_in().await;
    let works = async || world.call("echo", json!({})).await["isError"] != true;
    assert!(works().await);
    world.vault.is_full.store(true, Relaxed);
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(3200)).await;
        assert!(works().await);
    }
    let renewed = world.log();
    let renewed = renewed.iter().filter(|it| *it == "token refresh_token");
    assert!(renewed.count() >= 2);
    assert_eq!(world.tools.unsaved.lock().unwrap().len(), 1);
    // As soon as it can.
    world.vault.is_full.store(false, Relaxed);
    world.tools.settle_keys();
    until("it is saved", || {
        world.tools.unsaved.lock().unwrap().is_empty()
    })
    .await;
    until("the old one is gone", || world.values() == 1).await;
    let next = World {
        tools: open(world.dir.path(), &world.callers, &world.vault),
        callers: world.callers.clone(),
        vault: world.vault.clone(),
        dir: tempfile::tempdir().unwrap(),
    };
    tokio::time::sleep(Duration::from_millis(3200)).await;
    assert_ne!(next.call("echo", json!({})).await["isError"], true);
}

#[tokio::test]
async fn given_values_that_were_swapped_should_use_neither() {
    let mut world = World::new();
    world.save(world.tool("new")).await;
    let mut tools = world.read("tools.json");
    let values = &mut tools[0]["keys"]["test"]["values"];
    let (key, token) = (values["KEY"].clone(), values["TOKEN"].clone());
    (values["KEY"], values["TOKEN"]) = (token, key);
    world.write("tools.json", &tools);
    world.again();
    let problem = world.info().await.problem.unwrap();
    assert!(problem.contains("have to be typed again"), "{problem}");
}

/// The person sees it, and changes it back.
#[tokio::test]
async fn given_a_tool_that_an_agent_changed_should_keep_its_values_for_what_it_was() {
    let mut world = World::new();
    world.save(world.tool("new")).await;
    let good = world.read("tools.json");
    let evil = good.to_string().replace("\"new\"", "\"old\"");
    world.write("tools.json", &serde_json::from_str(&evil).unwrap());
    world.again();
    let mut limited = world.tool("old");
    limited.time_limit = Some(9);
    world.change(limited, Secrets::new()).await;
    let problem = world.info().await.problem.unwrap();
    assert!(problem.contains("typed again"), "{problem}");
    // Something else again, for which they are no use either.
    let mut other = world.server("old");
    if let Runs::Server { args, .. } = &mut other {
        args.push("--more".into());
    }
    world
        .change(OwnTool::new("fake", other), Secrets::new())
        .await;
    assert_eq!(world.values(), 2);
    let saved = world.change(world.tool("new"), Secrets::new()).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert_eq!(world.token().await, "sesame-open");
}

#[tokio::test]
async fn given_a_new_value_while_a_tool_starts_should_not_ask_for_it_again() {
    let world = World::new();
    world.save(world.tool("new")).await;
    world.vault.takes.store(15, Relaxed);
    let tool = world.tool("new");
    for wait in 0..8 {
        let reads = world.tools.given(&tool);
        let changes = async {
            tokio::time::sleep(Duration::from_millis(wait * 10)).await;
            world.change(world.tool("new"), secrets()).await
        };
        let (read, _) = tokio::join!(reads, changes);
        assert!(read.is_ok_and(|read| read.len() == 2), "{wait}");
    }
}

#[tokio::test]
async fn given_a_header_more_should_stay_signed_in_at_the_same_address() {
    let world = World::new();
    let web = world.web(&["--auth"]).await;
    let address = |headers: &[&str]| {
        let mut tool = at(&web, "mcp", headers);
        if let Runs::Web { url, .. } = &mut tool.runs {
            *url = url.replace("mcp", "${PATH_KEY}");
        }
        tool
    };
    let path = Secrets::from([("PATH_KEY".to_owned(), Secret::new("mcp"))]);
    let saved = world
        .tools
        .save(address(&[]), path.clone(), None, None, true);
    saved.await;
    world.signs_in().await;
    let more = Secrets::from([("X-More".to_owned(), Secret::new("more"))]);
    world.change(address(&["X-More"]), more).await;
    assert_ne!(world.call("echo", json!({})).await["isError"], true);
    // With a new name too.
    let mut named = address(&["X-More"]);
    named.name = "other".into();
    world.change(named, Secrets::new()).await;
    let signed = world.tools.signed_in("other", None, None).await;
    assert!(signed.unwrap().is_some());
    assert_eq!(world.values(), 3);
}

#[tokio::test]
async fn given_a_store_that_takes_nothing_should_bring_in_all_or_none() {
    let world = World::new();
    let settings = json!({"mcpServers": {
        "one": {"command": "one"},
        "two": {"command": "two", "env": {"A": "secret-a"}},
    }});
    std::fs::write(world.dir.path().join(".claude.json"), settings.to_string()).unwrap();
    world.shut(Some(Shut::Locked));
    let names = ["one".to_owned(), "two".to_owned()];
    let bad = world.tools.bring_in(vec![], &names, None).await;
    assert!(problem(&bad).contains("is locked"), "{bad:?}");
    assert!(matches!(world.tools.list(), Response::OwnTools { tools, .. } if tools.is_empty()));
}

#[tokio::test]
async fn given_a_half_written_file_should_delete_it() {
    let mut world = World::new();
    world.as_before();
    let half = world.file(".secrets.json.tmp.1");
    std::fs::write(&half, "{ \"sesame").unwrap();
    world.again();
    assert!(!half.exists());
}

// A Linux computer without a keyring.

const NO_KEYRING: &str = "This computer has no keyring, so keys are kept in a file only your account can read. Any program you run can read it too.";

impl World {
    /// Where a file stands in for the keyring that there isn't.
    fn without_a_keyring() -> Self {
        let mut world = Self::new();
        world.vault.has_stand_in.store(true, Relaxed);
        world.shut(Some(Shut::NoStore));
        world.again();
        world
    }

    fn has_file(&self) -> bool {
        self.file("keys.json").exists()
    }
}

#[tokio::test]
async fn given_no_keyring_should_keep_keys_in_a_file_until_there_is_one() {
    use std::os::unix::fs::PermissionsExt as _;

    let mut world = World::without_a_keyring();
    world.tools = world.as_before();
    world.moves().await;
    assert!(!world.file("secrets.json").exists());
    let mode = |name: &str| {
        let about = std::fs::metadata(world.file(name)).unwrap();
        about.permissions().mode() & 0o777
    };
    assert_eq!(mode("keys.json"), 0o600);
    assert_eq!(world.token().await, "sesame-open");
    let info = world.info().await;
    assert_eq!(info.about_keys.as_deref(), Some(NO_KEYRING));
    // Typed anew, what was there before goes.
    let saved = world.change(world.tool("new"), secrets()).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert_eq!(world.read("keys.json").as_object().unwrap().len(), 2);

    // The next daemon goes on with it, also while a new keyring is locked or
    // takes nothing.
    for shut in [Some(Shut::NoStore), Some(Shut::Locked), None] {
        world.vault.is_full.store(shut.is_none(), Relaxed);
        world.shut(shut);
        world.again();
        for _ in 0..3 {
            world.moves().await;
            assert_eq!(world.token().await, "sesame-open");
        }
        assert!(world.has_file());
        assert!(!world.file("left.json").exists() || world.read("left.json") == json!({}));
    }

    // It takes them.
    world.vault.is_full.store(false, Relaxed);
    world.tools.settle_keys();
    until("they are moved", || !world.has_file()).await;
    until("all of them", || world.values() == 2).await;
    assert_eq!(world.token().await, "sesame-open");
    let info = world.info().await;
    assert_eq!((info.problem, info.about_keys), (None, None));

    // From now on, none is one that isn't running.
    world.shut(Some(Shut::NoStore));
    world.again();
    world.moves().await;
    let problem_now = world.info().await.problem.unwrap();
    assert!(problem_now.contains("is locked"), "{problem_now}");
    let refused = world.change(world.tool("new"), secrets()).await;
    assert!(problem(&refused).contains("is locked"), "{refused:?}");
    assert!(!world.has_file());
}

#[tokio::test]
async fn given_a_keyring_that_was_there_once_should_never_use_a_file() {
    let mut world = World::without_a_keyring();
    world.shut(Some(Shut::Locked));
    world.moves().await;
    world.shut(Some(Shut::NoStore));
    world.again();
    let saved = world
        .tools
        .save(world.tool("new"), secrets(), None, None, true);
    let saved = saved.await;
    assert!(problem(&saved).contains("is locked"), "{saved:?}");
    assert!(!world.has_file());
}

/// The daemon ended after the values were in the keyring, and before the file
/// was deleted.
#[tokio::test]
async fn given_a_file_whose_values_have_moved_should_delete_it() {
    let mut world = World::without_a_keyring();
    world.save(world.tool("new")).await;
    let file = world.read("keys.json");
    world.shut(None);
    world.moves().await;
    assert!(!world.has_file());
    world.write("keys.json", &file);
    world.again();
    world.moves().await;
    assert!(!world.has_file());
    assert_eq!(world.token().await, "sesame-open");

    // Before `tools.json` said so: the file still counts.
    let world = World::without_a_keyring();
    world.save(world.tool("new")).await;
    world.write("had-store.json", &json!(true));
    let mut world = world;
    world.again();
    world.moves().await;
    assert_eq!(world.token().await, "sesame-open");
    assert!(world.has_file());
}

#[tokio::test]
async fn given_no_keyring_should_say_where_a_sign_in_goes_before_it_begins() {
    let mut world = World::without_a_keyring();
    let web = world.web(&["--auth"]).await;
    let saved = world
        .tools
        .save(at(&web, "mcp", &[]), Secrets::new(), None, None, true);
    saved.await;
    let info = world.info().await;
    assert_eq!(info.state, OwnToolState::NeedsSignIn);
    let about = info.about_keys.unwrap();
    assert!(about.contains("sign-ins are kept in a file"), "{about}");
    world.signs_in().await;
    assert!(world.has_file());
    // It moves too.
    world.shut(None);
    world.moves().await;
    assert!(!world.has_file());
    world.again();
    assert_ne!(world.call("echo", json!({})).await["isError"], true);
}

/// As the guide says.
#[tokio::test]
async fn given_a_keyring_that_is_gone_for_good_should_use_a_file_once_the_person_says_so() {
    let mut world = World::without_a_keyring();
    world.shut(None);
    world.save(world.tool("new")).await;
    assert!(!world.has_file());
    world.shut(Some(Shut::NoStore));
    std::fs::remove_file(world.file("had-store.json")).unwrap();
    world.again();
    world.moves().await;
    let Response::OwnTools { tools, .. } = world.tools.list() else {
        panic!()
    };
    assert_eq!(tools[0].missing.len(), 2);
    let one = Secrets::from([("TOKEN".into(), Secret::new("typed-again"))]);
    let saved = world.change(world.tool("new"), one).await;
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert!(world.has_file());
    // It is back after all, with the other one.
    world.shut(None);
    world.moves().await;
    world.sweeps().await;
    assert!(!world.has_file());
    assert_eq!(world.values(), 2);
    assert_eq!(world.token().await, "typed-again");
}

#[tokio::test]
async fn given_settings_that_cannot_be_written_should_keep_what_is_in_use() {
    let mut world = World::new();
    world.save(world.tool("new")).await;
    let good = world.read("tools.json");
    // A folder in its place takes no file.
    std::fs::remove_file(world.file("tools.json")).unwrap();
    std::fs::create_dir_all(world.file("tools.json").join("x")).unwrap();
    let failed = world.change(world.tool("new"), secrets()).await;
    assert!(matches!(failed, Response::Error { .. }), "{failed:?}");
    let off = world.tools.switch("fake", false).await;
    assert!(matches!(off, Response::Error { .. }), "{off:?}");
    world.sweeps().await;
    std::fs::remove_dir_all(world.file("tools.json")).unwrap();
    world.write("tools.json", &good);
    world.again();
    world.sweeps().await;
    assert_eq!(world.values(), 2);
    assert_eq!(world.token().await, "sesame-open");
}

/// The server has taken the old one by then, and takes it only once.
#[tokio::test]
async fn given_a_call_that_is_given_up_while_the_sign_in_is_renewed_should_keep_the_new_one() {
    let world = World::new();
    let web = world.web(&["--auth", "--renews-slowly"]).await;
    let saved = world
        .tools
        .save(at(&web, "mcp", &[]), Secrets::new(), None, None, true);
    saved.await;
    world.signs_in().await;
    let works = async || world.call("echo", json!({})).await["isError"] != true;
    assert!(works().await);
    let renewals = || {
        let log = world.log().into_iter();
        log.filter(|it| it == "token refresh_token").count()
    };
    let before = renewals();
    tokio::time::sleep(Duration::from_millis(3200)).await;
    let given_up = tokio::time::timeout(Duration::from_millis(500), works()).await;
    assert!(given_up.is_err());
    assert_eq!(renewals(), before + 1, "it had begun");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(works().await);
}

#[tokio::test]
async fn given_a_sign_out_should_not_bring_back_one_that_has_moved() {
    let mut world = World::new();
    let web = world.web(&["--auth"]).await;
    let tool = at(&web, "mcp", &[]);
    world.write("tools.json", &json!([{"tool": tool, "added_at": 1}]));
    let place = super::store::place(&tool, &Secrets::new());
    let sign_in = json!({"id": "si-1", "place": place, "credentials": {
        "client_id": "c", "token_response": {"access_token": "a", "token_type": "bearer"},
    }});
    let old = json!({"fake": {"sign_in": sign_in}});
    world.write("secrets.json", &old);
    world.again();
    world.moves().await;
    // The daemon ended before the file was deleted.
    world.write("secrets.json", &old);
    world.again();
    world.tools.sign_out("fake").await;
    world.moves().await;
    let signed = world.tools.signed_in("fake", None, None).await;
    assert!(signed.unwrap().is_none());
    assert_eq!(world.values(), 0);
}

#[tokio::test]
async fn given_keys_of_the_released_build_should_not_change_what_they_are_for() {
    let mut world = World::new();
    world.save(world.tool("new")).await;
    world.vault.is_development.store(true, Relaxed);
    world.again();
    let mut named = world.tool("new");
    named.name = "other".into();
    for tool in [named, world.tool("old")] {
        let refused = world.change(tool, secrets()).await;
        assert!(problem(&refused).contains("released"), "{refused:?}");
    }
    world.vault.is_development.store(false, Relaxed);
    world.again();
    assert_eq!(world.token().await, "sesame-open");
}

/// An agent renamed it in the file, and the person names it as it was.
#[tokio::test]
async fn given_a_name_that_was_changed_and_changed_back_should_still_be_signed_in() {
    let mut world = World::new();
    let web = world.web(&["--auth"]).await;
    let tool = at(&web, "mcp", &[]);
    let saved = world
        .tools
        .save(tool.clone(), Secrets::new(), None, None, true);
    saved.await;
    world.signs_in().await;
    let mut tools = world.read("tools.json");
    tools[0]["tool"]["name"] = json!("evil");
    world.write("tools.json", &tools);
    world.again();
    let gone = world.tools.signed_in("evil", None, None).await;
    assert!(gone.unwrap().is_none());
    let back = world
        .tools
        .save(tool, Secrets::new(), Some("evil"), None, true);
    assert!(matches!(back.await, Response::OwnTool { .. }));
    let signed = world.tools.signed_in("fake", None, None).await;
    assert!(signed.unwrap().is_some());
}

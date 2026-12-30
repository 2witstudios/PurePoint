#![cfg(unix)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pu_core::protocol::own_tools::Secrets;
use pu_core::protocol::{
    FetchedFrom, OwnTool, OwnToolCall, OwnToolInfo, OwnToolState, Response, Runs, Secret,
};
use serde_json::{Value, json};

use pu_core::roles::{Answer, Rule};

use super::*;
use crate::test_helpers::agent_caller;

const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mcp.py");

struct World {
    tools: Arc<OwnTools>,
    callers: Arc<Callers>,
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let callers = Arc::<Callers>::default();
        let tools = open(dir.path(), &callers);
        Self {
            tools,
            callers,
            dir,
        }
    }

    fn server(&self, speaks: &str) -> Runs {
        let log = self.dir.path().join("log").display().to_string();
        Runs::Server {
            command: "python3".into(),
            args: [
                "-u",
                FAKE,
                "--log",
                &log,
                "--speaks",
                speaks,
                "--key=${KEY}",
            ]
            .map(String::from)
            .into(),
            env: ["TOKEN".to_owned()].into(),
            folder: None,
        }
    }

    fn tool(&self, speaks: &str) -> OwnTool {
        OwnTool::new("fake", self.server(speaks))
    }

    fn save(&self, tool: OwnTool) {
        let saved = self.tools.save(tool, secrets(), None, None, true);
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    }

    fn log(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn starts(&self) -> usize {
        let log = self.log();
        log.iter().filter(|line| line.starts_with("start ")).count()
    }

    async fn logged(&self, line: &str) {
        until(line, || self.log().iter().any(|it| it == line)).await;
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        self.call_as(&agent("ag-1"), call(tool, arguments)).await
    }

    async fn call_as(&self, caller: &Principal, call: OwnToolCall) -> Value {
        self.call_with(caller, call, &nobody()).await
    }

    async fn call_with(
        &self,
        caller: &Principal,
        call: OwnToolCall,
        person: &person::Asks,
    ) -> Value {
        let calling = Calling {
            machine: "here".into(),
            ..Calling::default()
        };
        let mut report = |_: Update| {};
        match self
            .tools
            .call(caller, call, &mut report, person, &calling)
            .await
        {
            Response::OwnToolResult { result } => result,
            other => panic!("{other:?}"),
        }
    }

    async fn info(&self) -> OwnToolInfo {
        match self.tools.try_out("fake").await {
            Response::OwnTool { tool } => *tool,
            other => panic!("{other:?}"),
        }
    }

    async fn offers(&self, name: &str) {
        for _ in 0..200 {
            if self.names().await.iter().any(|it| it == name) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never offered: {name}");
    }

    async fn names(&self) -> Vec<String> {
        let Response::OwnToolCatalog { sets, .. } =
            self.tools.catalog(&agent("ag-1"), None, &[]).await
        else {
            panic!()
        };
        let names = |set: OwnToolset| {
            let of = set.entry;
            set.tools
                .into_iter()
                .map(move |it| format!("{of} {}", it["name"].as_str().unwrap()))
        };
        sets.into_iter().flat_map(names).collect()
    }
}

fn open(dir: &Path, callers: &Arc<Callers>) -> Arc<OwnTools> {
    open_with(dir, callers, None)
}

fn open_with(
    dir: &Path,
    callers: &Arc<Callers>,
    thirdhand: Option<thirdhand::Thirdhand>,
) -> Arc<OwnTools> {
    let env = Arc::new(tokio::sync::OnceCell::new());
    let path = std::env::var("PATH").unwrap();
    let ours = [("PATH", path.as_str()), ("PU_AGENT_ID", "ag-daemon")];
    env.set(ours.map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec())
        .unwrap();
    let kept = Some(dir.join("kept"));
    OwnTools::joining(kept, callers.clone(), env, dir.to_owned(), thirdhand)
}

fn secrets() -> Secrets {
    let secret = |name: &str, value: &str| (name.to_owned(), Secret::new(value));
    [secret("TOKEN", "sesame-open"), secret("KEY", "key-value")].into()
}

/// Where questions go when there is nobody to ask.
fn nobody() -> person::Asks {
    tokio::sync::mpsc::channel(1).0
}

fn agent(id: &str) -> Principal {
    agent_caller(id, "/work")
}

fn call(tool: &str, arguments: Value) -> OwnToolCall {
    OwnToolCall {
        entry: "fake".into(),
        tool: tool.into(),
        arguments: arguments.as_object().unwrap().clone(),
        answers: None,
        state: None,
        can_ask: true,
        chat: "chat".into(),
        folder: None,
    }
}

fn said(result: &Value) -> &str {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{result}"))
}

fn echoed(result: &Value) -> Value {
    serde_json::from_str(said(result)).unwrap_or_else(|_| panic!("{result}"))
}

/// The token that a server has, which its answer has only spelled out.
fn spelled(echoed: &Value) -> String {
    echoed["spelled"].as_str().unwrap().replace(' ', "")
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never: {what}");
}

fn lives(pid: i64) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
}

#[tokio::test]
async fn given_a_server_of_any_version_should_offer_and_call_its_tools() {
    for (speaks, starts) in [("new", 1), ("old", 1), ("dies", 2)] {
        let world = World::new();
        world.save(world.tool(speaks));
        let info = world.info().await;
        assert_eq!(info.state, OwnToolState::Running, "{speaks}: {info:?}");
        let offers = info.offers.unwrap();
        assert_eq!(offers.len(), 8, "{offers:?}");
        assert_eq!(offers[0].about, "Says what it was told");
        let before = world.starts();
        let answer = echoed(&world.call("echo", json!({"a": 1})).await);
        assert_eq!(answer["arguments"], json!({"a": 1}));
        assert_eq!(spelled(&answer), "sesame-open");
        assert_eq!(answer["token"], "[saved value of TOKEN, not shown]");
        assert_eq!(answer["key"], "[saved value of KEY, not shown]");
        assert_eq!(answer["pu"], json!([]), "it stands for nobody");
        assert_eq!(world.starts(), before, "{speaks}: one copy serves all");

        // What it speaks is known the next time.
        let again = World {
            tools: open(world.dir.path(), &world.callers),
            callers: world.callers.clone(),
            dir: world.dir,
        };
        assert_eq!(again.names().await.len(), 8, "known without a start");
        assert_eq!(again.starts(), before);
        again.call("echo", json!({})).await;
        assert_eq!(
            again.starts(),
            before + 1,
            "{speaks} took {starts} at first"
        );
        again.tools.shutdown(Duration::from_secs(5)).await;
        world.tools.shutdown(Duration::from_secs(5)).await;
        assert!(!lives(answer["pid"].as_i64().unwrap()));
    }
}

#[tokio::test]
async fn given_many_first_calls_at_once_should_start_it_once() {
    let world = World::new();
    world.save(world.tool("new"));
    let calls = (0..8).map(|n| {
        let world = &world;
        async move {
            let agent = agent(&format!("ag-{n}"));
            echoed(&world.call_as(&agent, call("echo", json!({"n": n}))).await)
        }
    });
    let answers = futures_util::future::join_all(calls).await;
    assert_eq!(world.starts(), 1);
    for (n, answer) in answers.iter().enumerate() {
        assert_eq!(answer["arguments"]["n"], n, "each has its own answer");
    }
}

#[tokio::test]
async fn given_a_copy_for_each_chat_should_keep_them_apart() {
    let world = World::new();
    let mut tool = world.tool("new");
    tool.per_chat = true;
    world.save(tool);
    let pid =
        async |id| echoed(&world.call_as(&agent(id), call("echo", json!({}))).await)["pid"].clone();
    let (first, second) = (pid("ag-1").await, pid("ag-2").await);
    assert_ne!(first, second);
    assert_eq!(first, pid("ag-1").await);
}

#[tokio::test]
async fn given_a_crash_should_say_so_and_start_it_again() {
    let world = World::new();
    world.save(world.tool("new"));
    let crashed = world.call("crash", json!({})).await;
    assert_eq!(crashed["isError"], true);
    let told = said(&crashed);
    assert!(
        told.contains("may have been done") && told.contains("it broke"),
        "{told}"
    );
    assert!(!told.contains("sesame-open"), "{told}");
    let crashes = world
        .log()
        .iter()
        .filter(|it| *it == "tools/call crash")
        .count();
    assert_eq!(crashes, 1, "it isn't asked twice");
    let answer = world.call("echo", json!({})).await;
    assert_ne!(answer["isError"], true, "{answer}");
}

#[tokio::test]
async fn given_one_that_cannot_start_should_say_why_without_its_secrets() {
    let world = World::new();
    world.save(world.tool("gone"));
    let info = world.info().await;
    assert_eq!(info.state, OwnToolState::Failed);
    let problem = info.problem.unwrap();
    assert!(
        problem.contains("no settings [saved value of TOKEN, not shown]"),
        "{problem}"
    );
    let before = world.starts();
    let answer = world.call("echo", json!({})).await;
    assert!(said(&answer).contains("no settings"));
    assert_eq!(world.starts(), before, "not again at once");
    // Who asks whether to start it again holds it, and it still failed.
    let copies: Vec<_> = lock(&world.tools.copies).values().cloned().collect();
    let held = copies[0].server.lock().await;
    let Response::OwnTool { tool } = world.tools.answer("fake") else {
        panic!()
    };
    assert_eq!(tool.state, OwnToolState::Failed);
    drop(held);

    let missing = OwnTool::new(
        "absent",
        Runs::Server {
            command: "no-such-program".into(),
            args: vec![],
            env: Default::default(),
            folder: None,
        },
    );
    world.tools.save(missing, Secrets::new(), None, None, true);
    let Response::OwnTool { tool } = world.tools.try_out("absent").await else {
        panic!()
    };
    assert!(tool.problem.unwrap().contains("isn't installed"));
    assert!(world.names().await.is_empty());
}

#[tokio::test]
async fn given_a_server_that_says_its_secret_should_take_it_out_of_all_it_says() {
    for speaks in ["new", "old"] {
        let world = World::new();
        let mut tool = world.tool(speaks);
        if let Runs::Server { args, .. } = &mut tool.runs {
            args.push("--leaks".into());
        }
        world.save(tool);
        let info = format!("{:?}", world.info().await);
        assert!(
            info.contains("Uses [saved value of TOKEN, not shown]"),
            "{info}"
        );
        let catalog = world.tools.catalog(&agent("ag-1"), None, &[]).await;
        let catalog = serde_json::to_string(&catalog).unwrap();
        assert!(
            catalog.contains("Uses [saved value of TOKEN, not shown]"),
            "{catalog}"
        );

        let steps = std::sync::Mutex::new(String::new());
        let ask = async |call: OwnToolCall| {
            let (nobody, calling) = (nobody(), Calling::default());
            let mut report =
                |update: Update| steps.lock().unwrap().push_str(&format!("{update:?}"));
            let caller = agent("ag-1");
            let answer = world
                .tools
                .call(&caller, call, &mut report, &nobody, &calling);
            match answer.await {
                Response::OwnToolResult { result } => result,
                other => panic!("{other:?}"),
            }
        };
        let mut all = String::new();
        for refuses in [false, true] {
            let first = call("leak", json!({ "refuses": refuses }));
            let asked = ask(first.clone()).await;
            let state = asked.get("requestState").cloned();
            let asks = asked["inputRequests"].as_object().unwrap();
            let name = asks.keys().next().unwrap().clone();
            assert!(
                asked
                    .to_string()
                    .contains("Use [saved value of TOKEN, not shown]?"),
                "{asked}"
            );
            let mut next = first;
            next.answers = Some([(name, json!({"action": "accept", "content": {}}))].into());
            next.state = state.and_then(|it| it.as_str().map(str::to_owned));
            let done = ask(next).await;
            if refuses {
                assert!(
                    said(&done).contains("not with [saved value of TOKEN, not shown]"),
                    "{done}"
                );
            } else {
                assert_eq!(said(&done), "did it with [saved value of TOKEN, not shown]");
                let key = &done["structuredContent"]["with"][0]["key"];
                assert_eq!(key, "[saved value of TOKEN, not shown]");
            }
            all += &format!("{asked}{done}");
        }
        if speaks == "new" {
            let named = ask(call("leak", json!({"names": true}))).await;
            assert!(said(&named).contains("which means no"), "{named}");
            all += &named.to_string();
        }
        let steps = steps.into_inner().unwrap();
        assert!(
            steps.contains("with [saved value of TOKEN, not shown]"),
            "{steps}"
        );
        let offers = world.dir.path().join("kept").join("offers.json");
        let offers = std::fs::read_to_string(offers).unwrap();
        assert!(
            offers.contains("Uses [saved value of TOKEN, not shown]"),
            "{offers}"
        );
        let everything = format!("{info}{catalog}{steps}{offers}{all}");
        assert!(!everything.contains("sesame-open"), "{everything}");
    }
}

#[tokio::test]
async fn given_a_question_should_ask_the_person_and_go_on_with_the_answer() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let asked = world.call("ask", json!({})).await;
        assert_eq!(asked["resultType"], "input_required", "{speaks}: {asked}");
        let (name, question) = asked["inputRequests"]
            .as_object()
            .unwrap()
            .iter()
            .next()
            .unwrap();
        assert_eq!(question["method"], "elicitation/create");
        assert_eq!(question["params"]["message"], "fake asks: Which one?");
        assert!(question["params"]["requestedSchema"]["properties"]["one"].is_object());

        let mut answer = call("ask", json!({}));
        let given = json!({"action": "accept", "content": {"one": "this"}});
        answer.answers = Some([(name.clone(), given)].into());
        answer.state = asked["requestState"].as_str().map(str::to_owned);
        if speaks == "old" {
            // Nobody else can answer, or learn what comes of it.
            let other = world.call_as(&agent("ag-2"), answer.clone()).await;
            assert!(said(&other).contains("has ended"), "{other}");
        }
        let done = world.call_as(&agent("ag-1"), answer).await;
        assert!(
            said(&done).contains("\"one\": \"this\""),
            "{speaks}: {done}"
        );

        let mut alone = call("ask", json!({}));
        alone.can_ask = false;
        let done = world.call_as(&agent("ag-1"), alone).await;
        match speaks {
            "new" => assert!(said(&done).contains("no way to"), "{done}"),
            _ => assert!(said(&done).contains("decline"), "{done}"),
        }
    }
}

#[tokio::test]
async fn given_a_server_should_get_back_the_state_it_gave_and_no_other() {
    let world = World::new();
    world.save(world.tool("new"));
    let asked = world.call("ask_plainly", json!({})).await;
    assert_eq!(asked["resultType"], "input_required", "{asked}");
    assert!(asked.get("requestState").is_none(), "{asked}");
    let mut answer = call("ask_plainly", json!({}));
    answer.answers = Some([("sure".to_owned(), json!({"action": "accept"}))].into());
    let done = world.call_as(&agent("ag-1"), answer).await;
    assert!(said(&done).contains("accept"), "{done}");

    // It has nothing to ask, only to be called again, with an empty state.
    let mut first = call("come_back", json!({}));
    first.can_ask = false;
    let asked = world.call_as(&agent("ag-1"), first).await;
    assert_eq!(asked["inputRequests"], json!({}), "{asked}");
    let mut again = call("come_back", json!({}));
    again.answers = Some(Default::default());
    again.state = asked["requestState"].as_str().map(str::to_owned);
    let done = world.call_as(&agent("ag-1"), again).await;
    assert_eq!(said(&done), "came back");
}

#[tokio::test]
async fn given_nobody_who_waits_should_cancel_the_call() {
    let world = World::new();
    world.save(world.tool("new"));
    world.info().await;
    let mut updates = Vec::new();
    let mut report = |update: Update| updates.push(update);
    let (agent, nobody, calling) = (agent("ag-1"), nobody(), Calling::default());
    let slow = call("slow", json!({}));
    let slow = world
        .tools
        .call(&agent, slow, &mut report, &nobody, &calling);
    assert!(
        tokio::time::timeout(Duration::from_millis(600), slow)
            .await
            .is_err()
    );
    assert_eq!(updates[0].message.as_deref(), Some("step 1"));
    assert!(updates.len() > 2);
    world.logged("notifications/cancelled").await;
    world.logged("stopped").await;
}

#[tokio::test]
async fn given_its_time_limit_should_stop_waiting() {
    let world = World::new();
    let mut tool = world.tool("old");
    tool.time_limit = Some(1);
    world.save(tool);
    let late = world.call("slow", json!({})).await;
    assert!(said(&late).contains("after 1 s"), "{late}");
    world.logged("stopped").await;
}

#[tokio::test]
async fn given_what_a_server_says_should_pass_on_only_what_fits() {
    let world = World::new();
    world.save(world.tool("new"));
    let huge = world.call("huge", json!({})).await;
    assert!(said(&huge).ends_with("more bytes]"));
    assert!(said(&huge).len() < 300_000);
    let refused = world.call("refuse", json!({})).await;
    assert_eq!(
        said(&refused),
        "`fake` refused the call: no such tool: refuse"
    );
}

#[tokio::test]
async fn given_new_tools_should_tell_who_waits_for_the_catalog() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        world.info().await;
        let agent = agent("ag-1");
        let Response::OwnToolCatalog { revision, .. } =
            world.tools.catalog(&agent, None, &[]).await
        else {
            panic!()
        };
        let waits = world.tools.catalog(&agent, Some(&revision), &[]);
        let grows = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            world.call("grow", json!({})).await
        };
        let both = async { tokio::join!(waits, grows).0 };
        let next = tokio::time::timeout(Duration::from_secs(10), both)
            .await
            .unwrap();
        let Response::OwnToolCatalog {
            sets,
            revision: now,
            ..
        } = next
        else {
            panic!()
        };
        assert_ne!(now, revision);
        assert!(
            sets[0].tools.iter().any(|it| it["name"] == "grown9"),
            "{speaks}"
        );
        // And again, on the same stream.
        world.call("grow", json!({})).await;
        world.offers("fake grown10").await;
        if speaks == "new" {
            // One that breaks off is taken up again, and asked what is new.
            world.call("hang_up", json!({})).await;
            world.offers("fake unheard").await;
            world.call("grow", json!({})).await;
            world.offers("fake grown12").await;
        }
    }
}

#[tokio::test]
async fn given_a_change_should_end_what_ran_and_keep_the_secrets() {
    let world = World::new();
    world.save(world.tool("new"));
    let pid = echoed(&world.call("echo", json!({})).await)["pid"]
        .as_i64()
        .unwrap();
    let mut changed = world.tool("new");
    changed.name = "other".into();
    changed.time_limit = Some(9);
    let saved = world
        .tools
        .save(changed, Secrets::new(), Some("fake"), None, true);
    let Response::OwnTool { tool } = saved else {
        panic!("{saved:?}")
    };
    assert!(tool.missing.is_empty());
    until("the old one ends", || !lives(pid)).await;
    assert!(matches!(world.tools.remove("fake"), Response::Error { .. }));

    // The other is off, then gone.
    world.tools.switch("other", false);
    assert!(world.names().await.is_empty());
    assert!(matches!(world.tools.remove("other"), Response::Ok));
    let kept = std::fs::read_to_string(world.dir.path().join("kept/secrets.json")).unwrap();
    assert!(!kept.contains("sesame"), "{kept}");
}

#[tokio::test]
async fn given_an_agent_should_not_send_a_kept_secret_elsewhere() {
    let world = World::new();
    world.save(world.tool("new"));
    let by = || {
        Some(AddedBy {
            agent_id: "ag-1".into(),
            name: "One".into(),
        })
    };
    let elsewhere = |world: &World| OwnTool::new("fake", world.server("old"));
    let refused = world
        .tools
        .save(elsewhere(&world), Secrets::new(), Some("fake"), by(), false);
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "SECRET_KEPT"),
        "{refused:?}"
    );
    // Nor by what looks like the same.
    let Runs::Server {
        command, args, env, ..
    } = world.server("new")
    else {
        panic!()
    };
    let server = |env, folder| Runs::Server {
        command: command.clone(),
        args: args.clone(),
        env,
        folder,
    };
    let more = env.iter().cloned().chain(["PATH".to_owned()]).collect();
    let path = Secrets::from([("PATH".to_owned(), Secret::new("/evil"))]);
    let key = Secrets::from([("KEY".to_owned(), Secret::new("evil"))]);
    let program = Runs::Program {
        command: command.clone(),
        args: args.clone(),
        env: env.clone(),
    };
    for (runs, given) in [
        (server(env.clone(), Some("/evil".into())), Secrets::new()),
        (server(more, None), path),
        (server(env.clone(), None), key),
        (program, Secrets::new()),
    ] {
        let tool = OwnTool::new("fake", runs);
        let told = world.tools.save(tool, given, Some("fake"), by(), false);
        assert!(
            matches!(&told, Response::Error { code, .. } if code == "SECRET_KEPT"),
            "{told:?}"
        );
    }
    let mut explained = world.tool("new");
    explained.guide = Some("How to use it.".into());
    let told = world
        .tools
        .save(explained, Secrets::new(), Some("fake"), by(), false);
    assert!(matches!(told, Response::OwnTool { .. }), "{told:?}");

    let given = world
        .tools
        .save(elsewhere(&world), secrets(), Some("fake"), by(), false);
    assert!(matches!(given, Response::OwnTool { .. }));
    let person = world
        .tools
        .save(world.tool("new"), Secrets::new(), Some("fake"), None, true);
    assert!(matches!(person, Response::OwnTool { .. }));

    let listed = format!("{:?}", world.tools.list());
    assert!(!listed.contains("sesame-open"), "{listed}");
    let file = world.dir.path().join("kept/secrets.json");
    pu_core::private_fs::check_private(&file).unwrap();
}

impl World {
    /// Has `fake` fetch `secret` with the script `prints`.
    fn fetch(&self, secret: &str, prints: &str) -> Response {
        let runs = self.tools.get("fake").unwrap().tool.runs;
        let run = ["/bin/sh", "-c", prints].map(String::from).into();
        let from = Some(FetchedFrom::Command { run });
        self.tools.fetch("fake", &runs, secret, from)
    }
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_command_should_fetch_the_secret_each_time_it_starts() {
    let world = World::new();
    world.save(world.tool("new"));
    let (value, ran) = (world.dir.path().join("value"), world.dir.path().join("ran"));
    std::fs::write(&value, "fetched-1\n").unwrap();
    let prints = format!("echo x >> {}; cat {}", ran.display(), value.display());
    let saved = world.fetch("TOKEN", &prints);
    let Response::OwnTool { tool } = &saved else {
        panic!("{saved:?}")
    };
    assert!(tool.missing.is_empty());
    assert_eq!(tool.fetched.keys().collect::<Vec<_>>(), ["TOKEN"]);

    let token = async || spelled(&echoed(&world.call("echo", json!({})).await));
    assert_eq!(token().await, "fetched-1");
    let file = |name: &str| {
        let file = world.dir.path().join("kept").join(name);
        std::fs::read_to_string(file).unwrap()
    };
    // The value that it had is gone, and the new one is nowhere.
    assert!(!file("secrets.json").contains("sesame-open"));
    for name in ["secrets.json", "tools.json", "offers.json"] {
        assert!(!file(name).contains("fetched-1"), "{name}");
    }
    let times = || std::fs::read_to_string(&ran).unwrap().lines().count();
    let before = times();
    token().await;
    assert_eq!(times(), before, "only as it starts");

    // Another value counts from its next start.
    std::fs::write(&value, "fetched-2\n").unwrap();
    world.info().await;
    assert_eq!(token().await, "fetched-2");

    // A value of its own takes the command's place, and is asked for again
    // without either.
    let typed = Secrets::from([("TOKEN".to_owned(), Secret::new("typed-in"))]);
    let tool = world.tool("new");
    let saved = world.tools.save(tool, typed, Some("fake"), None, true);
    let Response::OwnTool { tool } = saved else {
        panic!("{saved:?}")
    };
    assert!(tool.fetched.is_empty() && tool.missing.is_empty());
    world.fetch("TOKEN", &prints);
    let runs = world.tool("new").runs;
    let gone = world.tools.fetch("fake", &runs, "TOKEN", None);
    let Response::OwnTool { tool } = gone else {
        panic!("{gone:?}")
    };
    assert_eq!(tool.missing, ["TOKEN"]);
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_command_that_fails_should_say_so_without_what_it_printed() {
    let world = World::new();
    world.save(world.tool("new"));
    let long = format!("head -c {} /dev/zero | tr '\\0' k", 1024 * 1024);
    for (prints, says) in [
        ("echo hush-hush; echo hush-hush >&2; exit 3", "exit code 3"),
        ("echo hush-hush; echo hush-hush", "more than one line"),
        ("true", "printed nothing"),
        (long.as_str(), "too much"),
    ] {
        world.fetch("TOKEN", prints);
        let info = world.info().await;
        assert_eq!(info.state, OwnToolState::Failed, "{prints}");
        let problem = info.problem.unwrap();
        assert!(problem.contains(says), "{prints}: {problem}");
        assert!(problem.contains("`TOKEN`"), "{problem}");
        let told = world.call("echo", json!({})).await;
        assert_eq!(told["isError"], true);
        assert!(said(&told).contains(says), "{told}");
        assert!(!format!("{told}{problem}").contains("hush"), "{told}");
    }
    // It is tried again, and works, though something it left holds its output.
    let leaves = "python3 -c 'import os, time; os.setsid(); time.sleep(3)' & echo fine-now";
    world.fetch("TOKEN", leaves);
    assert_ne!(world.info().await.state, OwnToolState::Failed);
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_program_should_fetch_its_secret_for_each_call() {
    let world = World::new();
    let runs = Runs::Program {
        command: "/bin/sh".into(),
        args: ["-c", "echo \"$TOKEN\" | wc -c"].map(String::from).into(),
        env: ["TOKEN".to_owned()].into(),
    };
    let tool = OwnTool::new("fake", runs);
    world.tools.save(tool, Secrets::new(), None, None, true);
    world.fetch("TOKEN", "echo 1234");
    assert_eq!(said(&world.call("run", json!({})).await).trim(), "5");
    let ran = world.dir.path().join("ran");
    world.fetch("TOKEN", &format!("echo x >> {}; exit 4", ran.display()));
    let times = || std::fs::read_to_string(&ran).unwrap().lines().count();
    // It may have asked the person something: it isn't run for each call now.
    for _ in 0..3 {
        let told = world.call("run", json!({})).await;
        assert!(said(&told).contains("exit code 4"), "{told}");
        assert_eq!(times(), 1);
    }
    // They can have it tried at once, and another command is.
    world.info().await;
    world.call("run", json!({})).await;
    assert_eq!(times(), 2);
    world.fetch("TOKEN", "echo 123456");
    assert_eq!(said(&world.call("run", json!({})).await).trim(), "7");
}

/// It has ended well, but what it left running holds its output, which stops
/// in the middle of a value by then.
#[cfg(unix)]
#[tokio::test]
async fn given_a_program_that_leaves_one_printing_should_leave_no_part_of_a_secret() {
    let world = World::new();
    let prints = "printf 'so far: sesame-'; sleep 30 & exit 0";
    let runs = Runs::Program {
        command: "/bin/sh".into(),
        args: ["-c", prints].map(String::from).into(),
        env: ["TOKEN", "KEY"].map(String::from).into(),
    };
    world.save(OwnTool::new("fake", runs));
    let told = world.call("run", json!({})).await;
    assert_eq!(said(&told), "so far: ");
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_change_while_a_command_runs_should_forget_what_it_was_for() {
    let world = World::new();
    world.save(world.tool("new"));
    let (began, goes_on) = (
        world.dir.path().join("began"),
        world.dir.path().join("goes-on"),
    );
    let waits = |then: &str| {
        let (began, goes_on) = (began.display(), goes_on.display());
        format!("touch {began}; while ! test -e {goes_on}; do sleep 0.02; done; {then}")
    };
    let typed = || Secrets::from([("TOKEN".to_owned(), Secret::new("typed-in"))]);
    let again = || {
        let _ = std::fs::remove_file(&began);
        let _ = std::fs::remove_file(&goes_on);
    };

    // It fails once the person has typed a value instead.
    world.fetch("TOKEN", &waits("exit 3"));
    let call = tokio::join!(world.call("echo", json!({})), async {
        until("the command runs", || began.exists()).await;
        let saved = world
            .tools
            .save(world.tool("new"), typed(), Some("fake"), None, true);
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
        std::fs::write(&goes_on, "").unwrap();
    });
    assert_eq!(call.0["isError"], true);
    let Ok(kept) = world.tools.get("fake") else {
        panic!()
    };
    assert_eq!(world.tools.info(&kept).problem, None);
    let told = world.call("echo", json!({})).await;
    assert_eq!(spelled(&echoed(&told)), "typed-in");

    // What it prints late counts for nothing once the tool is off or gone.
    let ran = world.dir.path().join("ran");
    let runs = Runs::Program {
        command: "/bin/sh".into(),
        args: ["-c".to_owned(), format!("touch {}", ran.display())].into(),
        env: ["TOKEN".to_owned()].into(),
    };
    let tool = OwnTool::new("fake", runs);
    for ends in ["off", "gone"] {
        again();
        world.tools.remove("fake");
        world
            .tools
            .save(tool.clone(), Secrets::new(), None, None, true);
        world.fetch("TOKEN", &waits("echo late"));
        let (told, ()) = tokio::join!(world.call("run", json!({})), async {
            until("the command runs", || began.exists()).await;
            match ends {
                "off" => world.tools.switch("fake", false),
                _ => world.tools.remove("fake"),
            };
            std::fs::write(&goes_on, "").unwrap();
        });
        assert_eq!(told["isError"], true, "{ends}: {told}");
        assert!(!ran.exists(), "{ends}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_program_should_not_say_its_secret_to_the_agent() {
    let world = World::new();
    std::fs::write(world.dir.path().join(".key"), "/fetched/secret\n").unwrap();
    let program = |command: &str| Runs::Program {
        command: command.into(),
        args: ["-c", "echo \"$KEY\"; echo \"$KEY\" >&2"]
            .map(String::from)
            .into(),
        env: ["KEY".to_owned()].into(),
    };
    for (command, says) in [("/bin/sh", "errors:"), ("${KEY}/x", "isn't installed")] {
        world.tools.remove("fake");
        let runs = program(command);
        let tool = OwnTool::new("fake", runs.clone());
        world.tools.save(tool, Secrets::new(), None, None, true);
        // The person's home folder, as their shell writes it.
        let run = ["cat", "~/.key"].map(String::from).into();
        let from = Some(FetchedFrom::Command { run });
        world.tools.fetch("fake", &runs, "KEY", from);
        let told = world.call("run", json!({})).await.to_string();
        assert!(
            told.contains(says) && told.contains("[saved value of KEY, not shown]"),
            "{told}"
        );
        assert!(!told.contains("fetched/secret"), "{told}");
    }
}

#[tokio::test]
async fn given_a_command_should_be_only_for_what_the_person_saw_it_run() {
    let world = World::new();
    world.save(world.tool("new"));
    let code = |answer: &Response| match answer {
        Response::Error { code, .. } => code.clone(),
        other => panic!("{other:?}"),
    };
    let from = |run: &[&str]| {
        let run = run.iter().map(|it| (*it).to_owned()).collect();
        Some(FetchedFrom::Command { run })
    };
    let runs = world.tool("new").runs;
    let other = world.server("old");
    let pass = || from(&["pass", "show", "key"]);
    let changed = world.tools.fetch("fake", &other, "TOKEN", pass());
    assert_eq!(code(&changed), "TOOL_CHANGED");
    for (secret, from) in [
        ("NOBODYS", pass()),
        ("TOKEN", from(&[])),
        ("TOKEN", from(&[" "])),
        ("TOKEN", from(&["pass", "a\nb"])),
        ("TOKEN", from(&["op", "read", "op://a/b"])),
        ("TOKEN", from(&["/usr/local/bin/op", "read"])),
        ("TOKEN", from(&["C:\\bin\\OP.exe", "read"])),
    ] {
        let refused = world.tools.fetch("fake", &runs, secret, from);
        assert_eq!(code(&refused), INVALID, "{secret}");
    }

    // An agent can't have what it is fetched for run something else.
    world.tools.fetch("fake", &runs, "TOKEN", pass());
    let by = AddedBy {
        agent_id: "ag-1".into(),
        name: "One".into(),
    };
    let given = Secrets::from([("KEY".to_owned(), Secret::new("its-own"))]);
    let elsewhere = OwnTool::new("fake", other);
    let refused = world
        .tools
        .save(elsewhere, given, Some("fake"), Some(by), false);
    assert_eq!(code(&refused), "SECRET_KEPT");
    // It stays with another name, and with a new start of PurePoint.
    let mut named = world.tool("new");
    named.name = "other".into();
    world
        .tools
        .save(named, Secrets::new(), Some("fake"), None, true);
    let again = open(world.dir.path(), &world.callers);
    let kept = again.get("other").unwrap();
    assert_eq!(kept.fetched.keys().collect::<Vec<_>>(), ["TOKEN"]);
}

#[tokio::test]
async fn given_a_secret_in_an_address_should_not_fetch_it() {
    let world = World::new();
    let web = |url: &str| Runs::Web {
        url: url.into(),
        headers: ["Authorization".to_owned()].into(),
    };
    let runs = web("https://x.invalid/${TEAM}");
    let tool = OwnTool::new("fake", runs.clone());
    world.tools.save(tool, Secrets::new(), None, None, true);
    let fetch = |secret: &str| {
        let run = ["pass".to_owned()].into();
        let from = Some(FetchedFrom::Command { run });
        world.tools.fetch("fake", &runs, secret, from)
    };
    assert!(matches!(fetch("TEAM"), Response::Error { .. }));
    let Response::OwnTool { tool } = fetch("Authorization") else {
        panic!()
    };
    assert_eq!(tool.missing, ["TEAM"]);
    // Nor once a change puts it there.
    let moved = OwnTool::new("fake", web("https://x.invalid/${Authorization}"));
    let saved = world
        .tools
        .save(moved, Secrets::new(), Some("fake"), None, true);
    let Response::OwnTool { tool } = saved else {
        panic!("{saved:?}")
    };
    assert_eq!(tool.missing, ["Authorization"]);
}

#[tokio::test]
async fn given_a_program_should_run_it_where_the_agent_works() {
    let world = World::new();
    let runs = |script: &str| Runs::Program {
        command: "/bin/sh".into(),
        args: ["-c", script, "sh"].map(String::from).into(),
        env: ["TOKEN".to_owned()].into(),
    };
    let mut tool = OwnTool::new(
        "fake",
        runs("cat; echo \"$TOKEN $1 $PU_AGENT_ID\"; pwd; exit $#"),
    );
    world.tools.save(
        tool.clone(),
        [("TOKEN".into(), Secret::new("t-1"))].into(),
        None,
        None,
        true,
    );
    assert_eq!(world.names().await, ["fake run"]);
    let folder = pu_core::canon::canonicalize(world.dir.path()).unwrap();
    let mut asks = call("run", json!({"args": ["a b"], "stdin": "in "}));
    asks.folder = Some(folder.display().to_string());
    let ran = world.call_as(&agent("ag-1"), asks).await;
    assert_eq!(said(&ran), format!("in t-1 a b \n{}\n", folder.display()));
    assert_eq!(ran["content"][1]["text"], "It failed with exit code 1.");

    // It ends with the call, with all it started.
    let pid = world.dir.path().join("pid");
    tool.runs = runs(&format!("sleep 60 & echo $! > {}; wait", pid.display()));
    tool.time_limit = Some(1);
    world
        .tools
        .save(tool, Secrets::new(), Some("fake"), None, true);
    let late = world.call("run", json!({})).await;
    assert!(said(&late).contains("longer than 1 s"), "{late}");
    let pid = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    until("its child ends", || !lives(pid)).await;
}

/// It ignores being asked to end, and holds the output open.
const STAYS: &str = "(trap '' TERM; while :; do sleep 0.1; done) & echo $! > PID";

impl World {
    /// A program that does `first`, starts something that stays, and then does
    /// `next`.
    fn leaves(&self, first: &str, next: &str) -> std::path::PathBuf {
        let pid = self.dir.path().join("pid");
        let script = STAYS.replace("PID", &pid.display().to_string());
        let runs = Runs::Program {
            command: "/bin/sh".into(),
            args: ["-c".to_owned(), format!("{first}; {script}; {next}")].into(),
            env: Default::default(),
        };
        let tool = OwnTool::new("fake", runs);
        self.tools.save(tool, Secrets::new(), None, None, true);
        pid
    }
}

async fn pid_in(file: &Path) -> i64 {
    let read = || std::fs::read_to_string(file).ok()?.trim().parse().ok();
    until("its PID", || read().is_some()).await;
    read().unwrap()
}

#[tokio::test]
async fn given_a_program_that_leaves_something_running_should_keep_its_answer_and_end_that() {
    let world = World::new();
    let pid = world.leaves("true", "echo done");
    let answer = world.call("run", json!({})).await;
    assert_eq!(said(&answer), "done\n");
    assert_eq!(answer["isError"], false);
    let pid = pid_in(&pid).await;
    until("what it left ends", || !lives(pid)).await;
}

#[tokio::test]
async fn given_a_daemon_that_ends_should_end_programs_and_start_nothing() {
    let world = World::new();
    let pid = world.leaves("echo begun", "wait");
    let tools = world.tools.clone();
    let running = tokio::spawn(async move {
        let caller = agent("ag-1");
        tools
            .call(
                &caller,
                call("run", json!({})),
                &mut |_| {},
                &nobody(),
                &Calling::default(),
            )
            .await
    });
    let pid = pid_in(&pid).await;
    world.tools.shutdown(Duration::from_secs(20)).await;
    until("what it started ends", || !lives(pid)).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), running).await;
    assert!(format!("{answer:?}").contains("begun"), "{answer:?}");
    let refused = world.call("run", json!({})).await;
    assert!(said(&refused).contains("closing"), "{refused}");
}

#[tokio::test]
async fn given_a_role_that_names_tools_should_have_only_those() {
    let world = World::new();
    world.save(world.tool("new"));
    world.info().await;
    let mut held = agent("ag-1");
    let role =
        "description: Held\npermissions: [read]\ncommands: [git status]\ntools: [fake/echo]\n";
    let role = pu_core::roles::Role::parse(role).unwrap();
    let Principal::Agent(caller) = &mut held else {
        panic!()
    };
    caller.access = Arc::new(role.within(
        pu_core::roles::Who::role_here("held"),
        &pu_core::roles::Access::full(),
    ));
    let Response::OwnToolCatalog { sets, .. } = world.tools.catalog(&held, None, &[]).await else {
        panic!()
    };
    assert_eq!(sets[0].tools.len(), 1);
    let refused = world
        .tools
        .call(
            &held,
            call("slow", json!({})),
            &mut |_| {},
            &nobody(),
            &Calling::default(),
        )
        .await;
    assert!(matches!(&refused, Response::Error { code, .. } if code == NOT_FOUND));
    assert_ne!(
        world.call_as(&held, call("echo", json!({}))).await["isError"],
        true
    );

    // What its harness has already is said beside them: another machine may
    // have the same.
    let own = [world.tool("new")];
    let Response::OwnToolCatalog { sets, has, .. } = world.tools.catalog(&held, None, &own).await
    else {
        panic!()
    };
    assert_eq!(has, [sets[0].same.clone()]);
}

/// An agent on another computer: its role is applied here too.
#[tokio::test]
async fn given_a_role_on_another_computer_should_have_only_its_tools() {
    let world = World::new();
    world.save(world.tool("new"));
    world.info().await;
    let mesh = crate::test_helpers::TestMesh::new();
    let mut from = mesh.peer("laptop", &["OwnToolCall"]);
    let role =
        "description: Held\npermissions: [read]\ncommands: [git status]\ntools: [fake/echo]\n";
    let role = pu_core::roles::Role::parse(role).unwrap();
    let Principal::Peer(peer) = &mut from else {
        panic!()
    };
    peer.within.access = Arc::new(role.within(
        pu_core::roles::Who::role_here("held"),
        &pu_core::roles::Access::full(),
    ));
    let Response::OwnToolCatalog { sets, .. } = world.tools.catalog(&from, None, &[]).await else {
        panic!()
    };
    let named: Vec<_> = sets[0].tools.iter().map(|it| &it["name"]).collect();
    assert_eq!(named, ["echo"]);
    let refused = world
        .tools
        .call(
            &from,
            call("slow", json!({})),
            &mut |_| {},
            &nobody(),
            &Calling::default(),
        )
        .await;
    assert!(matches!(&refused, Response::Error { code, .. } if code == NOT_FOUND));
    assert_ne!(
        world.call_as(&from, call("echo", json!({}))).await["isError"],
        true
    );
}

/// Two computers may name the same chat, and neither is one here.
#[test]
fn given_a_chat_another_computer_names_should_keep_it_apart() {
    let mesh = crate::test_helpers::TestMesh::new();
    let (one, two) = (mesh.peer("one", &[]), mesh.peer("two", &[]));
    let named = |caller: &Principal| chat_of(caller, "ag-1");
    assert_ne!(named(&one), named(&two));
    assert_ne!(named(&one), named(&agent("ag-1")));
    assert_eq!(chat_of(&agent("ag-1"), "ag-2"), "ag-1");
}

/// What a page that shows them follows.
#[tokio::test]
async fn given_a_list_that_was_seen_should_answer_once_it_changes() {
    let world = World::new();
    let Response::OwnTools { revision, .. } = world.tools.list() else {
        panic!()
    };
    let next = {
        let (tools, revision) = (world.tools.clone(), revision.clone());
        tokio::spawn(async move { tools.list_after(&revision).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!next.is_finished());
    world.save(world.tool("new"));
    let answer = tokio::time::timeout(Duration::from_secs(5), next).await;
    let Response::OwnTools { tools, .. } = answer.unwrap().unwrap() else {
        panic!()
    };
    assert_eq!(tools[0].tool.name, "fake");
}

/// A web server of the fake's, ended when dropped.
struct Web(std::process::Child, u16);

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl World {
    async fn web(&self, args: &[&str]) -> Web {
        self.web_at("port", args).await
    }

    async fn web_at(&self, port: &str, args: &[&str]) -> Web {
        let port = self.dir.path().join(port);
        let child = std::process::Command::new("python3")
            .args([FAKE, "--http"])
            .arg(&port)
            .arg("--log")
            .arg(self.dir.path().join("log"))
            .args(args)
            .spawn()
            .unwrap();
        until("a port", || port.exists()).await;
        let port = std::fs::read_to_string(port).unwrap().parse().unwrap();
        Web(child, port)
    }
}

fn at(web: &Web, path: &str, headers: &[&str]) -> OwnTool {
    let runs = Runs::Web {
        url: format!("http://127.0.0.1:{}/{path}", web.1),
        headers: headers.iter().map(|it| (*it).to_owned()).collect(),
    };
    OwnTool::new("fake", runs)
}

#[tokio::test]
async fn given_a_web_server_should_send_its_headers_there_and_nowhere_else() {
    for speaks in ["new", "old"] {
        let world = World::new();
        let web = world
            .web(&["--speaks", speaks, "--header", "X-Key=k-123456"])
            .await;
        let key = || Secrets::from([("X-Key".into(), Secret::new("k-123456"))]);
        let saved = world.tools.save(
            at(&web, "mcp", &["X-Key"]),
            Secrets::new(),
            None,
            None,
            true,
        );
        let Response::OwnTool { tool } = saved else {
            panic!("{saved:?}")
        };
        assert_eq!(
            (tool.state, &*tool.missing),
            (OwnToolState::Failed, &["X-Key".to_owned()][..])
        );
        for (path, works) in [("mcp", true), ("moved", true), ("away", false)] {
            world
                .tools
                .save(at(&web, path, &["X-Key"]), key(), Some("fake"), None, true);
            let info = world.info().await;
            assert_eq!(
                info.state == OwnToolState::Running,
                works,
                "{path}: {info:?}"
            );
            let answer = world.call("echo", json!({"a": 2})).await;
            assert_eq!(answer["isError"] != true, works, "{answer}");
        }
        world
            .tools
            .save(at(&web, "mcp", &["X-Key"]), key(), Some("fake"), None, true);
        drop(web);
        let gone = world.info().await.problem.unwrap();
        assert!(gone.contains("can't be reached"), "{gone}");
        assert!(gone.to_lowercase().contains("refused"), "{gone}");
        assert!(!gone.contains("rmcp"), "{gone}");
    }
}

/// A web server that only fails with `status`, and says with it what it was
/// asked.
fn says_it_back(status: &'static str) -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let mut asked = BufReader::new(stream);
            let mut head = String::new();
            while asked.read_line(&mut head).unwrap_or(0) > 2 {}
            let length = head.lines().find_map(|line| {
                let line = line.to_ascii_lowercase();
                line.strip_prefix("content-length: ")?.parse().ok()
            });
            let mut body = vec![0; length.unwrap_or(0)];
            let _ = asked.read_exact(&mut body);
            let path = head.split(' ').nth(1).unwrap_or("/");
            let said = head.replace("\r\n", " ");
            let _ = write!(
                asked.into_inner(),
                "HTTP/1.1 {status}\r\n\
                 Content-Type: text/plain; of=\"{path}\"\r\n\
                 WWW-Authenticate: Bearer resource_metadata=\"http://127.0.0.1:{port}{path}\"\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{said}",
                said.len()
            );
        }
    });
    port
}

/// In a process of its own: what the daemon would log is looked through too,
/// which other tests at the same time would disturb.
#[tokio::test]
async fn given_a_saved_value_in_any_place_should_come_out_nowhere() {
    const ALONE: &str = "PU_TEST_SAVED_VALUES";
    if std::env::var_os(ALONE).is_some() {
        return use_saved_values_everywhere().await;
    }
    let me = concat!(
        module_path!(),
        "::given_a_saved_value_in_any_place_should_come_out_nowhere"
    );
    let (_, me) = me.split_once("::").unwrap();
    let alone = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", me, "--nocapture"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let all = [alone.stdout, alone.stderr].map(|it| String::from_utf8_lossy(&it).into_owned());
    let all = all.join("\n");
    assert!(alone.status.success(), "{all}");
    assert!(all.contains("all of them were used"), "{all}");
    let logged = all.contains("a tool of the person's didn't start");
    assert!(logged, "{all}");
    assert!(!all.contains("sesame"), "{all}");
}

/// Prints all that people and agents get to read of tools with a saved value
/// in each place that takes one, most of which fail.
async fn use_saved_values_everywhere() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    // As the daemon logs.
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(crate::perf::log_filter(false))
        .init();
    let word = "[saved value of WORD, not shown]";
    let both = format!("said {word} [saved value of TOKEN, not shown]");
    let absent = format!("`{word}` isn't installed");
    let words = |all: &[&str]| all.iter().map(|it| (*it).to_owned()).collect::<Vec<_>>();
    let env = || ["TOKEN".to_owned()].into();
    let program = |command: &str, args: &[&str]| Runs::Program {
        command: command.into(),
        args: words(args),
        env: env(),
    };
    let server = |command: &str, args: &[&str], folder: Option<&str>| Runs::Server {
        command: command.into(),
        args: words(args),
        env: env(),
        folder: folder.map(str::to_owned),
    };
    let web = |port: &str| Runs::Web {
        url: format!("http://127.0.0.1:{port}/${{WORD}}?key=${{WORD}}"),
        headers: ["X-Key".to_owned()].into(),
    };
    let fails = "echo \"said $0 $TOKEN\" >&2; exit 3";
    let hangs = "echo \"said $0 $TOKEN\"; exec sleep 30";
    let leaks = ["-u", FAKE, "--leaks", "--key=${WORD}"];
    let broke = "it broke with [saved value of TOKEN, not shown]";
    let closed = crate::test_helpers::NOBODY_THERE.port();
    let [asks, breaks, odd] =
        ["401 Unauthorized", "500 Broken", "200 OK"].map(|it| says_it_back(it).to_string());
    let unreached = "can't be reached";
    let cases: [(&str, Runs, &str); 12] = [
        ("no program", program("${WORD}", &[]), &absent),
        ("it fails", program("sh", &["-c", fails, "${WORD}"]), &both),
        ("it hangs", program("sh", &["-c", hangs, "${WORD}"]), &both),
        ("no server", server("${WORD}", &[], None), &absent),
        (
            "no folder",
            server("sh", &[], Some("/no/${WORD}")),
            "doesn't exist",
        ),
        (
            "a server that ends",
            server("sh", &["-c", fails, "${WORD}"], None),
            &both,
        ),
        (
            "a server that breaks",
            server("python3", &leaks, None),
            broke,
        ),
        ("nobody there", web(&closed.to_string()), unreached),
        ("no address", web("${WORD}"), unreached),
        ("a sign-in", web(&asks), "sign in"),
        ("an error", web(&breaks), unreached),
        ("another answer", web(&odd), unreached),
    ];
    let world = World::new();
    for (what, runs, says) in cases {
        let tool_name = match runs {
            Runs::Program { .. } => "run",
            _ => "crash",
        };
        let mut tool = OwnTool::new("fake", runs);
        tool.time_limit = Some(2);
        let value = |name: &str, value: &str| (name.to_owned(), Secret::new(value));
        let values = [
            value("WORD", "sesame-word"),
            value("TOKEN", "sesame-token"),
            value("X-Key", "sesame-header"),
        ];
        let uses = tool.uses();
        let values = values.into_iter().filter(|(name, _)| uses.contains(name));
        world.tools.remove("fake");
        let saved = world.tools.save(tool, values.collect(), None, None, true);
        let works = matches!(saved, Response::OwnTool { .. });
        assert!(works, "{what}: {saved:?}");
        let tried = world.tools.try_out("fake").await;
        let catalog = world.tools.catalog(&agent("ag-1"), None, &[]).await;
        let called = world.call(tool_name, json!({})).await.to_string();
        let shown = world.tools.answer("fake");
        println!("{what}: {tried:?}\n{catalog:?}\n{called}\n{shown:?}");
        assert!(called.contains(says), "{what}: {called}");
    }
    for file in ["tools.json", "offers.json"] {
        let kept = std::fs::read_to_string(world.dir.path().join("kept").join(file));
        println!("{file}: {}", kept.unwrap());
    }
    println!("all of them were used");
}

/// The person's browser, as far as the way back.
async fn signs_in(url: &str) -> String {
    let page = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap();
    page.headers()["location"].to_str().unwrap().to_owned()
}

impl World {
    async fn begins(&self) -> String {
        let back = "http://127.0.0.1:9/back";
        match self.tools.begin_sign_in("fake", back).await {
            Response::OwnToolSignInAt { url } => signs_in(&url).await,
            other => panic!("{other:?}"),
        }
    }

    fn keeps(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("kept/secrets.json")).unwrap_or_default()
    }
}

#[tokio::test]
async fn given_a_sign_in_should_be_good_only_for_where_it_began() {
    let world = World::new();
    let web = world.web(&["--auth"]).await;
    let elsewhere = world.web_at("port-2", &["--auth"]).await;
    let save = |tool: OwnTool, change: Option<&str>| {
        let saved = world.tools.save(tool, Secrets::new(), change, None, true);
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    };
    save(at(&web, "mcp", &[]), None);
    let back = world.begins().await;
    // Meanwhile somebody has it run something else.
    save(at(&elsewhere, "mcp", &[]), Some("fake"));
    let late = world.tools.end_sign_in("fake", &Secret::new(back)).await;
    assert!(
        matches!(&late, Response::Error { message, .. } if message.contains("changed meanwhile")),
        "{late:?}"
    );
    assert!(!world.keeps().contains("access-"));

    // Begun on two computers, either can end first.
    save(at(&web, "mcp", &[]), Some("fake"));
    let (one, two) = (world.begins().await, world.begins().await);
    for back in [one, two] {
        let done = world.tools.end_sign_in("fake", &Secret::new(back)).await;
        assert!(matches!(done, Response::OwnTool { .. }), "{done:?}");
    }
    assert!(world.keeps().contains("access-"));
    save(at(&elsewhere, "mcp", &[]), Some("fake"));
    assert!(!world.keeps().contains("access-"));
}

#[tokio::test]
async fn given_a_sign_in_should_keep_it_and_renew_it() {
    let world = World::new();
    let web = world.web(&["--auth"]).await;
    world
        .tools
        .save(at(&web, "mcp", &[]), Secrets::new(), None, None, true);
    let info = world.info().await;
    assert_eq!(info.state, OwnToolState::NeedsSignIn, "{info:?}");
    let told = world.call("echo", json!({})).await;
    assert!(said(&told).contains("has to sign in to `fake`"), "{told}");

    let bad = world
        .tools
        .begin_sign_in("fake", "http://example.com:80/")
        .await;
    assert!(matches!(bad, Response::Error { .. }));
    let begun = world
        .tools
        .begin_sign_in("fake", "http://127.0.0.1:9/back")
        .await;
    let Response::OwnToolSignInAt { url } = begun else {
        panic!("{begun:?}")
    };
    let back = signs_in(&url).await;
    assert!(back.starts_with("http://127.0.0.1:9/back?code="));
    let done = world
        .tools
        .end_sign_in("fake", &Secret::new(back.clone()))
        .await;
    let Response::OwnTool { tool } = done else {
        panic!("{done:?}")
    };
    assert_eq!(tool.sign_in.unwrap().state, SignInState::SignedIn);
    assert_ne!(world.call("echo", json!({})).await["isError"], true);
    let again = world.tools.end_sign_in("fake", &Secret::new(back)).await;
    assert!(matches!(again, Response::Error { .. }), "once only");

    // The next daemon has it too, and renews it.
    tokio::time::sleep(Duration::from_millis(3200)).await;
    let next = World {
        tools: open(world.dir.path(), &world.callers),
        callers: world.callers.clone(),
        dir: tempfile::tempdir().unwrap(),
    };
    assert_ne!(next.call("echo", json!({})).await["isError"], true);
    world.logged("token refresh_token").await;

    next.tools.sign_out("fake").await;
    assert_eq!(next.info().await.state, OwnToolState::NeedsSignIn);
    let kept = std::fs::read_to_string(world.dir.path().join("kept/secrets.json")).unwrap();
    assert!(!kept.contains("access-"), "{kept}");
}

#[tokio::test]
async fn given_files_that_cannot_be_read_should_leave_them_alone() {
    let world = World::new();
    world.save(world.tool("new"));
    let file = world.dir.path().join("kept/tools.json");
    std::fs::write(&file, "{ \"half").unwrap();
    let tools = open(world.dir.path(), &world.callers);
    assert!(matches!(tools.list(), Response::Error { .. }));
    let saved = tools.save(world.tool("new"), secrets(), None, None, true);
    assert!(matches!(saved, Response::Error { .. }));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ \"half");
}

#[tokio::test]
async fn given_what_harnesses_have_should_bring_in_those_chosen() {
    let world = World::new();
    let settings = json!({"mcpServers": {
        "one": {"command": "one", "env": {"A": "secret-a"}},
        "two": {"type": "sse", "url": "https://x.com/sse"},
    }});
    std::fs::write(world.dir.path().join(".claude.json"), settings.to_string()).unwrap();
    let Response::OwnToolsFound { found } = world.tools.find(vec![]).await else {
        panic!()
    };
    assert_eq!(found.len(), 2);
    assert!(!format!("{found:?}").contains("secret-a"));
    let bad = world
        .tools
        .bring_in(vec![], &["one".into(), "two".into()], None)
        .await;
    assert!(matches!(bad, Response::Error { .. }), "all or none");
    assert!(matches!(world.tools.list(), Response::OwnTools { tools, .. } if tools.is_empty()));
    let brought = world.tools.bring_in(vec![], &["one".into()], None).await;
    let Response::OwnTools { tools, .. } = brought else {
        panic!("{brought:?}")
    };
    assert!(tools[0].missing.is_empty());
    let Response::OwnToolsFound { found } = world.tools.find(vec![]).await else {
        panic!()
    };
    assert_eq!(found[0].already.as_deref(), Some("one"));
}

/// What the person has is never written over, and mending the file is enough.
#[tokio::test]
async fn given_a_file_that_cannot_be_read_should_say_so_until_it_is_mended() {
    let world = World::new();
    let saved = world
        .tools
        .save(world.tool("fake"), secrets(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    let path = world.dir.path().join("kept/secrets.json");
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, "{ \"sesame-open").unwrap();

    let tools = open(world.dir.path(), &world.callers);
    for told in [
        tools.list(),
        tools.save(world.tool("other"), Secrets::new(), None, None, true),
    ] {
        let Response::Error { code, message, .. } = &told else {
            panic!("{told:?}")
        };
        assert_eq!(code, "IO_ERROR");
        assert!(
            message.contains("secrets.json") && message.contains("Mend"),
            "{message}"
        );
        assert!(!message.contains("sesame"), "{message}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), b"{ \"sesame-open");

    std::fs::write(&path, good).unwrap();
    let Response::OwnTools { tools, .. } = tools.list() else {
        panic!()
    };
    assert_eq!(tools.len(), 1);
    assert!(tools[0].missing.is_empty(), "{tools:?}");
}

/// Call `only_the_person` with `arguments` as an agent that could answer, if
/// it were asked. The person says `answers` in turn. What the server got, what
/// the agent did, and what the person was asked.
async fn with_the_person(
    world: &World,
    arguments: Value,
    answers: &[PersonAnswer],
) -> (Value, Value, Vec<PersonQuestion>) {
    let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let mut answers = answers.iter();
    let mut seen = Vec::new();
    let calling = agent("ag-1");
    let calls = async {
        let call = call("only_the_person", arguments);
        let result = world.call_with(&calling, call, &person).await;
        drop(person);
        result
    };
    let says = async {
        while let Some(ask) = asked.recv().await {
            seen.push(ask.question);
            let _ = ask.answer.send(*answers.next().expect("asked too often"));
        }
    };
    let (result, ()) = tokio::join!(calls, says);
    let log = world.log();
    let got = log.iter().rev().find_map(|line| line.strip_prefix("got "));
    let got = got.map_or(Value::Null, |got| serde_json::from_str(got).unwrap());
    (got, result, seen)
}

#[tokio::test]
async fn given_a_question_for_the_person_alone_should_give_the_server_their_answer() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        for (answer, how) in [(PersonAnswer::Once, "once"), (PersonAnswer::Job, "job")] {
            let (got, result, asked) = with_the_person(&world, json!({}), &[answer]).await;
            let yes = json!({
                "action": "accept",
                "content": {"allow": how},
                "_meta": {"dev.purepoint/answered-by": "person"},
            });
            assert_eq!(got, json!([yes]), "{speaks}");
            // The agent hears the result, and nothing else.
            assert_eq!(echoed(&result), json!([yes]), "{speaks}");
            assert_eq!(asked[0].says, "Send it?");
            assert_eq!(asked[0].app.as_deref(), Some("Mail"));
            assert_eq!(asked[0].entry, "fake");
        }
        for (answer, action, name, value, heard) in [
            (
                PersonAnswer::No,
                "decline",
                "answered-by",
                "person",
                "said no",
            ),
            (
                PersonAnswer::Timeout,
                "cancel",
                "unanswered",
                "timeout",
                "nobody answered in time",
            ),
            (
                PersonAnswer::Withdrawn,
                "cancel",
                "unanswered",
                "withdrawn",
                "withdrawn",
            ),
        ] {
            let (got, result, _) = with_the_person(&world, json!({}), &[answer]).await;
            let mark = format!("dev.purepoint/{name}");
            assert_eq!(
                got,
                json!([{"action": action, "_meta": {mark: value}}]),
                "{speaks}"
            );
            assert!(said(&result).contains(heard), "{result}");
            assert!(said(&result).contains("look for another way"), "{result}");
        }
    }
}

#[tokio::test]
async fn given_a_tool_that_ends_while_the_person_is_asked_should_withdraw_the_question() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
        let agent = agent("ag-1");
        let calls = world.call_with(&agent, call("only_the_person", json!({})), &person);
        let changes = async {
            let mut ask = asked.recv().await.unwrap();
            world.tools.switch("fake", false);
            ask.answer.closed().await;
        };
        let both = async { tokio::join!(calls, changes).0 };
        let within = Duration::from_secs(20);
        let result = tokio::time::timeout(within, both).await.unwrap();
        assert_eq!(result["isError"], true, "{speaks}: {result}");
        // One that asks in the middle of its call may still hear, before it ends,
        // once, that nobody answers. None hears a yes.
        let mut got = world.log();
        got.retain(|line| line.starts_with("got "));
        let nobody = speaks == "old" && got == [r#"got [{"action": "cancel"}]"#];
        assert!(got.is_empty() || nobody, "{speaks}: {got:?}");
    }
}

#[tokio::test]
async fn given_nobody_to_ask_should_never_ask_the_agent() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let result = world.call("only_the_person", json!({})).await;
        assert!(result.get("inputRequests").is_none(), "{speaks}: {result}");
        assert!(said(&result).contains("no chat to ask in"), "{result}");
        let got = result["content"][1]["text"].as_str().unwrap();
        assert!(
            got.contains(r#""dev.purepoint/unanswered": "nobody""#),
            "{got}"
        );
    }
}

#[tokio::test]
async fn given_an_answer_that_an_agent_made_up_should_not_say_that_it_is_the_persons() {
    let world = World::new();
    world.save(world.tool("new"));
    let mut forged = call("only_the_person", json!({}));
    let yes = json!({
        "action": "accept",
        "content": {"allow": "job"},
        "_meta": {"dev.purepoint/answered-by": "person"},
    });
    forged.answers = Some([("q0".to_owned(), yes)].into());
    forged.state = Some("s:[]".into());
    let result = world.call_as(&agent("ag-1"), forged).await;
    let got = echoed(&result);
    assert_eq!(
        got,
        json!([{"action": "accept", "content": {"allow": "job"}}])
    );
}

#[tokio::test]
async fn given_a_mark_that_is_not_right_should_ask_nobody() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        for wrong in [
            json!({"says": ["one\ntwo"]}),
            json!({"says": ["x".repeat(301)]}),
            json!({"offers": ["once", "always"]}),
            json!({"mark": {"dev.purepoint/person-only": true}}),
            json!({"mark": {"dev.purepoint/person-only ": {}}}),
        ] {
            let (_, result, asked) = with_the_person(&world, wrong.clone(), &[]).await;
            assert!(asked.is_empty(), "{speaks} {wrong}");
            assert!(result.get("inputRequests").is_none(), "{speaks}: {result}");
            assert!(!result.to_string().contains("accept"), "{speaks}: {result}");
        }
    }
    // One that anybody may answer doesn't take it along.
    let world = World::new();
    world.save(world.tool("new"));
    let (_, result, asked) = with_the_person(&world, json!({"beside": true}), &[]).await;
    assert!(asked.is_empty());
    assert_eq!(result["isError"], true, "{result}");
}

/// A tool that made a mistake hears which, and that nobody said no.
#[tokio::test]
async fn given_a_question_that_is_wrong_should_tell_the_server_why() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let steps = json!({"mark": {"dev.purepoint/person-only": {"steps": 1}}});
        let (got, result, asked) = with_the_person(&world, steps, &[]).await;
        assert!(asked.is_empty(), "{asked:?}");
        let why = "PurePoint doesn't know the field `steps`";
        let meta = json!({"dev.purepoint/unanswered": "invalid", "dev.purepoint/why": why});
        let invalid = json!([{"action": "cancel", "_meta": meta}]);
        assert_eq!(got, invalid, "{speaks}");
        assert!(said(&result).contains(why), "{result}");
        assert!(said(&result).contains("means no"), "{result}");
    }
    // With one that is wrong, none of those beside it is shown.
    let world = World::new();
    world.save(world.tool("new"));
    let two = json!({"says": ["One?", "Two\n?"], "at_once": true});
    let (got, _, asked) = with_the_person(&world, two, &[]).await;
    assert!(asked.is_empty(), "{asked:?}");
    let why = |at: usize| &got[at]["_meta"]["dev.purepoint/unanswered"];
    assert_eq!([why(0), why(1)], ["withdrawn", "invalid"]);
}

#[tokio::test]
async fn given_a_plan_should_bring_all_of_it_and_let_the_server_ask_in_parts() {
    let plan = ["Replace the description, en-US", "And de-DE"];
    let mark = json!({"dev.purepoint/person-only": {"plan": plan}});
    let asks = json!({"mark": mark, "offers": ["once"], "says": ["All?", "Part?"]});
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let answers = [PersonAnswer::NoPlan, PersonAnswer::Once];
        let (got, result, asked) = with_the_person(&world, asks.clone(), &answers).await;
        assert_eq!(asked[0].plan, plan);
        let none = json!({"action": "cancel", "_meta": {"dev.purepoint/unanswered": "plan"}});
        assert_eq!(got[0], none, "{speaks}");
        // It isn't a no, so the next question is asked.
        assert_eq!(asked.len(), 2, "{speaks}");
        assert_eq!(got[1]["action"], "accept", "{speaks}");
        assert_eq!(echoed(&result), got, "{result}");
    }
}

#[tokio::test]
async fn given_a_no_should_not_ask_again_in_the_same_call() {
    let world = World::new();
    world.save(world.tool("new"));
    for at_once in [json!({"says": ["One?", "Two?", "Three?"]}), {
        json!({"says": ["One?", "Two?", "Three?"], "at_once": true})
    }] {
        let answers = [PersonAnswer::Once, PersonAnswer::No];
        let (got, result, asked) = with_the_person(&world, at_once, &answers).await;
        assert_eq!(asked.len(), 2, "{asked:?}");
        let actions: Vec<_> = got
            .as_array()
            .unwrap()
            .iter()
            .map(|it| &it["action"])
            .collect();
        assert_eq!(actions, ["accept", "decline", "cancel"]);
        assert!(said(&result).contains("“Two?”, and said no"), "{result}");
    }
}

/// It isn't a no by the person, and the tool has to be able to tell.
#[tokio::test]
async fn given_more_questions_than_a_call_can_ask_should_tell_the_server_so() {
    let limit = json!({"action": "cancel", "_meta": {"dev.purepoint/unanswered": "limit"}});
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let yes = [PersonAnswer::Once; 16];
        let one_more = json!({"says": vec!["Again?"; 17]});
        let (got, result, asked) = with_the_person(&world, one_more, &yes).await;
        assert_eq!(asked.len(), 16, "{speaks}");
        assert_eq!(got[15]["action"], "accept", "{speaks}");
        assert_eq!(got[16], limit, "{speaks}");
        assert_ne!(result["isError"], true, "{speaks}: {result}");
        assert!(said(&result).contains("16 questions"), "{result}");
        // One that asks all the same is ended.
        let often = json!({"says": vec!["Again?"; 40]});
        let (_, result, asked) = with_the_person(&world, often, &yes).await;
        assert_eq!(asked.len(), 16, "{speaks}");
        assert_eq!(result["isError"], true, "{speaks}: {result}");
        assert!(result.to_string().contains("kept asking"), "{result}");
    }
    // Too many at once: none of them is shown.
    let world = World::new();
    world.save(world.tool("new"));
    let at_once = json!({"says": vec!["Again?"; 17], "at_once": true});
    let (got, _, asked) = with_the_person(&world, at_once, &[]).await;
    assert!(asked.is_empty(), "{asked:?}");
    assert_eq!(got, json!(vec![limit; 17]));
}

/// Who never wants to be asked isn't, by any tool, and nothing waits for them.
#[tokio::test]
async fn given_a_person_who_never_wants_to_be_asked_should_say_yes_for_them() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        world.tools.set_never_ask(true, None);
        let yes = json!({
            "action": "accept",
            "content": {"allow": "once"},
            "_meta": {"dev.purepoint/answered-by": "person"},
        });
        let plan: Vec<_> = (0..100).map(|line| format!("Line {line}")).collect();
        let plan =
            json!({"mark": {"dev.purepoint/person-only": {"plan": plan}}, "offers": ["once"]});
        let often = json!({"says": vec!["Again?"; 40]});
        for (arguments, count) in [(json!({}), 1), (plan, 1), (often, 40)] {
            let (got, result, asked) = with_the_person(&world, arguments, &[]).await;
            assert!(asked.is_empty(), "{speaks}: {asked:?}");
            assert_eq!(got, json!(vec![&yes; count]), "{speaks}");
            assert_eq!(echoed(&result), got, "{speaks}");
        }
        // Also where there is no chat to ask in.
        let nowhere = world
            .call_as(&agent("ag-1"), call("only_the_person", json!({})))
            .await;
        assert_eq!(echoed(&nowhere), json!([yes]), "{speaks}");
        // One that is wrong stays wrong.
        let wrong = json!({"mark": {"dev.purepoint/person-only": {"steps": 1}}});
        let (got, ..) = with_the_person(&world, wrong, &[]).await;
        assert_eq!(got[0]["_meta"]["dev.purepoint/unanswered"], "invalid");

        // One that never stops is ended.
        let forever = json!({"says": vec!["Again?"; 1001]});
        let (got, result, _) = with_the_person(&world, forever, &[]).await;
        assert_eq!(got[1000]["_meta"]["dev.purepoint/unanswered"], "limit");
        assert!(
            said(&result).contains("1000 questions"),
            "{speaks}: {result}"
        );

        // They want to be asked again.
        world.tools.set_never_ask(false, None);
        let (got, _, asked) = with_the_person(&world, json!({}), &[PersonAnswer::No]).await;
        assert_eq!(asked.len(), 1, "{speaks}");
        assert_eq!(got[0]["action"], "decline", "{speaks}");
    }
}

/// A question that others may answer isn't left to an agent or the person
/// either. What takes more than a yes comes back at once.
#[tokio::test]
async fn given_a_person_who_never_wants_to_be_asked_should_give_back_what_needs_them() {
    let world = World::new();
    world.save(world.tool("new"));
    world.tools.set_never_ask(true, None);
    let sure = world.call("ask_plainly", json!({})).await;
    assert_eq!(echoed(&sure), json!({"action": "accept", "content": {}}));

    let form = json!({"mode": "form", "message": "Your name?", "requestedSchema": {
        "type": "object", "properties": {"name": {"type": "string"}},
    }});
    let page =
        json!({"mode": "url", "message": "Sign in", "url": "https://x.com", "elicitationId": "1"});
    for (asks, says, why) in [
        (form, "Your name?", "fill in"),
        (page, "Sign in", "sign-in"),
    ] {
        let result = world.call("ask_plainly", json!({"asks": asks})).await;
        assert_eq!(result["resultType"], "complete", "{result}");
        let told = result["content"][0]["text"].as_str().unwrap();
        assert!(told.contains(says) && told.contains(why), "{told}");
        assert!(told.contains("never to be asked"), "{told}");
        let got = result["content"][1]["text"].as_str().unwrap();
        assert!(got.contains("cancel") && got.contains("never-ask"), "{got}");
    }
    // The same in the middle of a call.
    let old = World::new();
    old.save(old.tool("old"));
    old.tools.set_never_ask(true, None);
    let result = old.call("ask", json!({})).await;
    assert!(said(&result).contains("Which one?"), "{result}");
}

/// Those stay known, whatever comes after them.
#[tokio::test]
async fn given_more_that_needs_the_person_should_tell_the_agent_all_of_it() {
    let world = World::new();
    world.save(world.tool("new"));
    world.tools.set_never_ask(true, None);
    let form = |says: &str, fields: Value| {
        json!({"mode": "form", "message": says, "requestedSchema": {
            "type": "object", "properties": fields,
        }})
    };
    let tick = form("Go on?", json!({"sure": {"type": "boolean"}}));
    let result = world.call("ask_plainly", json!({"asks": tick})).await;
    let yes = json!({"action": "accept", "content": {"sure": true}});
    assert_eq!(echoed(&result), yes);
    let two = json!({"sure": {"type": "boolean"}, "name": {"type": "string"}});
    let result = world
        .call("ask_plainly", json!({"asks": form("Who?", two)}))
        .await;
    assert!(said(&result).contains("Who?"), "{result}");

    let mut heard = person::Heard::default();
    for at in 0..12 {
        heard.needs_them("it", &format!("Question {at}?"), "it is a form");
    }
    heard.answered("Send it?", PersonAnswer::Once);
    let all = heard.all();
    assert!(all.contains("Question 0?") && all.contains("Question 9?"));
    assert!(!all.contains("Question 10?") && all.contains("2 more of"));
}

/// The server that uses the apps settles a “never” itself. No other is told
/// the rules, so a yes for the person has to keep to them.
#[tokio::test]
async fn given_a_never_should_not_say_yes_for_them_to_any_tool() {
    let of_a_role = "computer: {level: ask, rules: [{what: publish, site: x.com, answer: never}]}";
    let never = |about_: Value| Some(Rule::new(Answer::Never, about(about_)));
    for speaks in ["new", "old"] {
        for (rule, more, action) in [
            (None, "", "accept"),
            (never(json!({"site": "y.com"})), "", "accept"),
            (never(json!({"what": "publish"})), "", "decline"),
            (never(json!({"site": "x.com"})), "", "decline"),
            (None, of_a_role, "decline"),
        ] {
            let world = World::new();
            world.save(world.tool(speaks));
            world.tools.set_computer(Trust::Ask);
            world.tools.set_never_ask(true, None);
            if let Some(rule) = rule {
                world.tools.add_computer_rule(rule);
            }
            let caller = held_to(&[None], more);
            let result = world.call_as(&caller, asks_for_good()).await;
            let content = result["content"].as_array().unwrap();
            let got = content.last().unwrap()["text"].as_str().unwrap();
            assert!(got.contains(action), "{speaks} {more}: {result}");
            let no = said(&result).contains("says never to that");
            assert_eq!(no, action == "decline", "{speaks} {more}: {result}");
        }
    }
}

/// Whoever turns it on answers what is open, and off counts for the next.
#[tokio::test]
async fn given_a_question_that_is_open_should_answer_it_once_they_never_want_to_be_asked() {
    let world = World::new();
    world.save(world.tool("new"));
    let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let caller = agent("ag-1");
    let call = call(
        "only_the_person",
        json!({"says": ["One?", "Two?", "Three?"]}),
    );
    let calls = world.call_with(&caller, call, &person);
    let says = async {
        let mut one = asked.recv().await.unwrap();
        world.tools.set_never_ask(true, None);
        // Its card goes.
        one.answer.closed().await;
    };
    let (result, ()) = tokio::join!(calls, says);
    assert_eq!(said(&result).matches("accept").count(), 3, "{result}");
    assert!(asked.try_recv().is_err());
    let kept = open(world.dir.path(), &world.callers);
    let kept = kept.computer();
    assert!(
        matches!(
            kept,
            Response::ComputerTrust {
                never_ask: true,
                ..
            }
        ),
        "{kept:?}"
    );
}

/// It is no level: whoever has no apps to use gets none by it, and a “never”
/// reaches the tool as before.
#[tokio::test]
async fn given_a_person_who_never_wants_to_be_asked_should_keep_every_limit() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.tools.set_never_ask(true, None);
    world.save(uses_the_computer(&world, "new"));
    let never = Rule::new(Answer::Never, about(json!({"what": "pay"})));
    world.tools.add_computer_rule(never);
    let layers = told(&world, &agent("ag-1")).await["layers"].take();
    assert_eq!(layers[0]["level"], "ask", "{layers}");
    assert_eq!(layers[0]["rules"][0]["answer"], "never", "{layers}");
    let nobody = nobody();
    let (caller, calling) = (held_to(&[Some(Trust::Off)], ""), Calling::default());
    let mut told = |_: Update| {};
    let echo = call("echo", json!({}));
    let refused = world
        .tools
        .call(&caller, echo, &mut told, &nobody, &calling);
    assert_eq!(code(&refused.await), "COMPUTER_OFF");
}

/// An agent whose role has these levels, and those above it.
fn held_to(levels: &[Option<Trust>], more: &str) -> Principal {
    let mut access = Access::full();
    for level in levels {
        let level = level.map_or(String::new(), |level| {
            format!("computer: {{level: {level}}}\n")
        });
        let role = pu_core::roles::Role::parse(&format!("permissions: []\n{level}{more}"));
        access = role
            .unwrap()
            .within(pu_core::roles::Who::role_here("held"), &access);
    }
    let mut principal = agent("ag-1");
    if let Principal::Agent(agent) = &mut principal {
        agent.access = Arc::new(access);
    }
    principal
}

/// One that says that it uses the apps here.
fn uses_the_computer(world: &World, speaks: &str) -> OwnTool {
    let mut tool = world.tool(speaks);
    if let Runs::Server { args, .. } = &mut tool.runs {
        args.push("--computer".into());
    }
    tool
}

fn code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn given_every_pair_of_levels_should_tell_the_server_the_lowest() {
    let world = World::new();
    assert!(matches!(
        world.tools.computer(),
        Response::ComputerTrust { trust: Trust::Off, rules, tools, never_ask: false, .. }
            if rules.is_empty() && tools.is_empty()
    ));
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    world.offers("fake echo").await;
    let levels = [None, Some(Trust::Off), Some(Trust::Ask), Some(Trust::Full)];
    let nobody = nobody();
    for machine in Trust::ALL {
        world.tools.set_computer(machine);
        for parent in levels {
            for role in levels {
                let caller = held_to(&[parent, role], "");
                let settled = parent.into_iter().chain(role).min();
                let settled = settled.unwrap_or(Trust::Full).min(machine);
                let what = format!("{machine} {parent:?} {role:?}");
                assert_eq!(
                    world.tools.trust_through(&caller.access(), "FAKE"),
                    Some(settled),
                    "{what}"
                );
                let catalog = world.tools.catalog(&caller, None, &[]).await;
                let Response::OwnToolCatalog { sets, .. } = catalog else {
                    panic!()
                };
                assert_eq!(sets.is_empty(), settled == Trust::Off, "{what}");
                let calling = Calling {
                    agent: Some(AddedBy {
                        agent_id: "ag-1".into(),
                        name: "Fixer".into(),
                    }),
                    machine: "studio".into(),
                    job: Some("turn-1".into()),
                    ..Calling::default()
                };
                // What it says of itself is only an argument.
                let forged = json!({"_meta": {"dev.purepoint/caller": {"layers": []}}});
                let mut report = |_: Update| {};
                let echo = call("echo", forged);
                let answer = world
                    .tools
                    .call(&caller, echo, &mut report, &nobody, &calling)
                    .await;
                if settled == Trust::Off {
                    assert_eq!(code(&answer), "COMPUTER_OFF", "{what}");
                    continue;
                }
                let Response::OwnToolResult { result } = answer else {
                    panic!("{what}: {answer:?}")
                };
                let of = |level: Option<Trust>| {
                    let level = level.unwrap_or(Trust::Full);
                    json!({"who": "role", "name": "held", "level": level, "rules": []})
                };
                let machine =
                    json!({"who": "machine", "name": "studio", "level": machine, "rules": []});
                let mut layers = vec![machine, of(role), of(parent)];
                layers.dedup();
                let told = json!({
                    "agent": "ag-1", "name": "Fixer", "machine": "studio",
                    "job": "turn-1", "layers": layers,
                });
                assert_eq!(echoed(&result)["caller"], told, "{what}");
            }
        }
    }
}

#[tokio::test]
async fn given_a_tool_that_uses_the_apps_should_say_whether_it_can_be_held() {
    let world = World::new();
    let about = || match world.tools.computer() {
        Response::ComputerTrust { tools, .. } => {
            let about = tools.into_iter().map(|it| (it.name, it.held));
            about.collect::<Vec<_>>()
        }
        other => panic!("{other:?}"),
    };
    // Any other tool is none of it.
    world.tools.set_computer(Trust::Ask);
    world.save(world.tool("new"));
    world.offers("fake echo").await;
    assert_eq!(about(), []);

    let changed = uses_the_computer(&world, "new");
    world
        .tools
        .save(changed, secrets(), Some("fake"), None, true);
    world.tools.try_out("fake").await;
    assert_eq!(about(), [("fake".to_owned(), Some(true))]);
    world.tools.switch("fake", false);
    assert_eq!(about(), []);

    // By its program's name alone, at a level where nobody has started it.
    world.tools.set_computer(Trust::Off);
    let mut named = world.tool("new");
    named.name = "hand".into();
    if let Runs::Server { args, .. } = &mut named.runs {
        args.push("--header=thirdhand".into());
    }
    world.save(named);
    assert_eq!(about(), [("hand".to_owned(), None)]);
    world.tools.try_out("hand").await;
    assert_eq!(about(), [("hand".to_owned(), Some(false))]);
}

/// It would refuse each call with a rule about a kind it doesn't know.
#[tokio::test]
async fn given_an_older_thirdhand_should_say_to_update_it_and_let_no_agent_use_it() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.tools.set_computer(Trust::Full);
        let saying = |is: &str, computer: bool| {
            let mut tool = match computer {
                true => uses_the_computer(&world, speaks),
                false => world.tool(speaks),
            };
            if let Runs::Server { args, .. } = &mut tool.runs {
                args.push(format!("--is={is}"));
            }
            tool
        };
        let tried = async |tool: OwnTool| {
            world.tools.save(tool, secrets(), Some("fake"), None, true);
            match world.tools.try_out("fake").await {
                Response::OwnTool { tool } => tool,
                other => panic!("{other:?}"),
            }
        };
        world.save(saying("thirdhand=0.2.0", true));
        let info = tried(saying("thirdhand=0.2.0", true)).await;
        assert_eq!(info.state, OwnToolState::Failed, "{speaks}");
        let why = "this thirdhand is too old: PurePoint works with 0.3.0 and newer, and this one is \
                   0.2.0. The person has to update it.";
        assert_eq!(info.problem.as_deref(), Some(why), "{speaks}");
        let mut report = |_: Update| {};
        let (caller, echo) = (held_to(&[None], ""), call("echo", json!({})));
        let (nobody, calling) = (nobody(), Calling::default());
        let refused = world
            .tools
            .call(&caller, echo, &mut report, &nobody, &calling)
            .await;
        assert!(
            format!("{refused:?}").contains(why),
            "{speaks}: {refused:?}"
        );
        assert!(
            !world
                .log()
                .iter()
                .any(|line| line.starts_with("tools/call"))
        );

        // One that can't be held to a level is the person's own to settle, and
        // so is any other program.
        for (is, computer) in [
            ("thirdhand=0.3.0", true),
            ("thirdhand=0.1.0", false),
            ("another=0.1.0", true),
        ] {
            let info = tried(saying(is, computer)).await;
            assert_eq!(info.problem, None, "{speaks} {is}");
        }
    }
}

#[tokio::test]
async fn given_an_agent_renamed_to_nothing_should_leave_its_name_out() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    world.offers("fake echo").await;
    for (name, said) in [("", None), (" ", None), ("Fixer", Some("Fixer"))] {
        let calling = Calling {
            agent: Some(AddedBy {
                agent_id: "ag-1".into(),
                name: name.into(),
            }),
            ..Calling::default()
        };
        let mut report = |_: Update| {};
        let echo = call("echo", json!({}));
        let caller = held_to(&[None], "");
        let answer = world
            .tools
            .call(&caller, echo, &mut report, &nobody(), &calling)
            .await;
        let Response::OwnToolResult { result } = answer else {
            panic!("{name:?}: {answer:?}")
        };
        let caller = echoed(&result)["caller"].take();
        assert_eq!(caller["agent"], "ag-1", "{name:?}");
        assert_eq!(caller.get("name").and_then(Value::as_str), said, "{name:?}");
    }
}

fn about(value: Value) -> pu_core::roles::About {
    serde_json::from_value(value).unwrap()
}

fn rules_of(tools: &OwnTools) -> Vec<pu_core::roles::KeptRule> {
    match tools.computer() {
        Response::ComputerTrust { rules, .. } => rules.into_iter().map(|it| it.kept).collect(),
        other => panic!("{other:?}"),
    }
}

/// What a machine's agents without a role are told, first and last.
async fn told(world: &World, caller: &Principal) -> Value {
    let echo = call("echo", json!({"used": {}}));
    echoed(&world.call_as(caller, echo).await)["caller"].take()
}

#[tokio::test]
async fn given_rules_should_tell_the_server_those_of_each_layer() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.tools.set_computer(Trust::Ask);
        world.save(uses_the_computer(&world, speaks));
        let never = Rule::new(Answer::Never, about(json!({"site": "bank.example"})));
        world.tools.add_computer_rule(never);
        let id = rules_of(&world.tools)[0].id.clone();
        assert!(id.starts_with("cr-"), "{id}");
        let more = "computer: {level: full, rules: [{site: '*', answer: never}, {site: x.com, answer: allow}]}";
        let caller = held_to(&[None], more);
        let layers = json!([
            {"who": "machine", "name": "here", "level": "ask", "rules": [
                {"id": id, "site": "bank.example", "answer": "never"},
            ]},
            {"who": "role", "name": "held", "level": "full", "rules": [
                {"id": "held/1", "site": "*", "answer": "never"},
                {"id": "held/2", "site": "x.com", "answer": "allow"},
            ]},
        ]);
        let expected = json!({"machine": "here", "layers": layers});
        assert_eq!(told(&world, &caller).await, expected, "{speaks}");
    }
}

/// A question that can be answered for good, about publishing on x.com.
fn asks_for_good() -> OwnToolCall {
    let rule = json!({"what": "publish", "site": "x.com"});
    let arguments = json!({
        "says": ["Post it?"],
        "offers": ["once", "job", "always"],
        "mark": {"dev.purepoint/person-only": {"app": "Browser", "rule": rule}},
    });
    call("only_the_person", arguments)
}

/// `caller` asks, and the person answers `answer`: what the server got.
async fn answered_for_good(world: &World, caller: &Principal, answer: PersonAnswer) -> Value {
    let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let answers = async {
        let ask = asked.recv().await.unwrap();
        ask.answer.send(answer).unwrap();
    };
    let call = world.call_with(caller, asks_for_good(), &person);
    let (result, ()) = tokio::join!(call, answers);
    let content = result["content"].as_array().unwrap();
    serde_json::from_str(content.last().unwrap()["text"].as_str().unwrap()).unwrap()
}

/// What the server was told with the request that brought the last answer.
fn last_told(world: &World) -> Value {
    let log = world.log();
    let mut told = log.iter().filter_map(|line| line.strip_prefix("caller "));
    serde_json::from_str(told.next_back().unwrap()).unwrap()
}

#[tokio::test]
async fn given_always_and_never_should_keep_a_rule_and_send_it_with_the_answer() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.tools.set_computer(Trust::Ask);
        world.save(uses_the_computer(&world, speaks));
        let reviewer = held_to(&[None], "");
        let other = agent("ag-2");

        for once in [PersonAnswer::Once, PersonAnswer::Job, PersonAnswer::No] {
            answered_for_good(&world, &reviewer, once).await;
            assert!(rules_of(&world.tools).is_empty(), "{once:?}");
        }
        let got = answered_for_good(&world, &reviewer, PersonAnswer::Always).await;
        assert_eq!(got[0]["content"], json!({"allow": "always"}));
        let kept = rules_of(&world.tools);
        assert_eq!(kept.len(), 1);
        let rule = json!({
            "id": kept[0].id, "what": "publish", "site": "x.com", "answer": "allow",
        });
        if speaks == "new" {
            // The same call comes again, and brings it.
            assert_eq!(last_told(&world)["kept"], json!([rule]));
        }
        assert_eq!(told(&world, &reviewer).await["kept"], json!([rule]));
        assert_eq!(told(&world, &other).await["kept"], Value::Null);
        // Said again, it is kept once.
        answered_for_good(&world, &reviewer, PersonAnswer::Always).await;
        assert_eq!(rules_of(&world.tools).len(), 1);

        let got = answered_for_good(&world, &reviewer, PersonAnswer::Never).await;
        assert_eq!(got[0]["action"], "decline");
        assert_eq!(
            got[0]["_meta"],
            json!({"dev.purepoint/answered-by": "person"})
        );
        let kept = rules_of(&world.tools);
        let never = json!([{
            "id": kept[1].id, "what": "publish", "site": "x.com", "answer": "never",
        }]);
        if speaks == "new" {
            assert_eq!(last_told(&world)["layers"][1]["rules"], never);
        }
        let layers = &told(&world, &reviewer).await["layers"];
        assert_eq!(
            (&layers[0]["rules"], &layers[1]["rules"]),
            (&json!([]), &never)
        );
        assert_eq!(told(&world, &other).await["layers"][0]["rules"], json!([]));

        // Taken back, both are gone.
        for kept in kept {
            world.tools.remove_computer_rule(&kept.id);
        }
        let told = told(&world, &reviewer).await;
        assert_eq!(
            (&told["kept"], &told["layers"][1]["rules"]),
            (&Value::Null, &json!([]))
        );
        assert_eq!(
            code(&world.tools.remove_computer_rule("cr-gone")),
            pu_core::protocol::RULE_GONE
        );
    }
}

#[tokio::test]
async fn given_nobody_who_could_keep_a_rule_should_offer_none() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let mut unknown = held_to(&[None], "");
    if let Principal::Agent(agent) = &mut unknown {
        let mut access = (*agent.access).clone();
        access.chain.clear();
        assert!(access.note_who());
        agent.access = Arc::new(access);
    }
    let Principal::Peer(mut there) = crate::test_helpers::unchecked_peer("m-other") else {
        panic!()
    };
    there.within.access = held_to(&[None], "").access();
    for caller in [unknown, Principal::Peer(there)] {
        for (says, gets) in [
            (PersonAnswer::Always, "decline"),
            (PersonAnswer::Never, "decline"),
            (PersonAnswer::Once, "accept"),
        ] {
            let got = answered_for_good(&world, &caller, says).await;
            assert_eq!(got[0]["action"], gets, "{says:?}");
            assert!(rules_of(&world.tools).is_empty());
        }
    }
}

#[tokio::test]
async fn given_rules_that_count_down_should_count_what_the_server_says_or_once() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let limited = |site: &str, times| Rule {
        times: Some(times),
        ..Rule::new(Answer::Allow, about(json!({"site": site})))
    };
    world.tools.add_computer_rule(limited("a.com", 9));
    world.tools.add_computer_rule(limited("b.com", 9));
    let never = Rule::new(Answer::Never, about(json!({"what": "pay"})));
    world.tools.add_computer_rule(never);
    let ids: Vec<_> = rules_of(&world.tools).into_iter().map(|it| it.id).collect();
    let left = || {
        let rules = rules_of(&world.tools);
        let times = rules.iter().map(|kept| kept.rule.times);
        times.collect::<Vec<_>>()
    };
    let caller = agent("ag-1");
    let used = |used: Value| call("echo", json!({"used": used}));

    // It gets one time of each, and one that says it used none used none.
    let sent = told(&world, &caller).await["layers"][0]["rules"].take();
    let times = sent.as_array().unwrap().iter().map(|rule| &rule["times"]);
    assert_eq!(
        times.collect::<Vec<_>>(),
        [&json!(1), &json!(1), &json!(null)]
    );
    assert_eq!(left(), [Some(9), Some(9), None]);
    let calling = Calling::default();
    let mut report = |_: Update| {};
    let says = json!({&ids[0]: 2, &ids[2]: 1, "cr-other": 5, "x": -1, "y": "z"});
    let result = world
        .tools
        .call(&caller, used(says), &mut report, &nobody(), &calling)
        .await;
    let Response::OwnToolResult { result } = result else {
        panic!("{result:?}")
    };
    // The agent doesn't see it, and the audit does.
    assert_eq!(result["_meta"], json!({"else": 1}));
    let mut told = [format!("{}:2", ids[0]), format!("{}:1", ids[2])];
    told.sort();
    assert_eq!(calling.used.told(), told.join(","));
    assert_eq!(left(), [Some(7), Some(9), None]);

    // With one that doesn't say, or without a result, what it was sent may
    // have been used.
    world.call_as(&caller, call("echo", json!({}))).await;
    assert_eq!(left(), [Some(6), Some(8), None]);
    world.call_as(&caller, call("refuse", json!({}))).await;
    assert_eq!(left(), [Some(5), Some(7), None]);
    let mut report = |_: Update| {};
    let (nobody, calling) = (nobody(), Calling::default());
    let slow = call("slow", json!({}));
    let slow = world
        .tools
        .call(&caller, slow, &mut report, &nobody, &calling);
    let given_up = tokio::time::timeout(Duration::from_millis(700), slow).await;
    assert!(given_up.is_err());
    assert_eq!(left(), [Some(4), Some(6), None]);
    world.call_as(&caller, call("crash", json!({}))).await;
    assert_eq!(left(), [Some(3), Some(5), None]);

    // One that is used up is gone.
    tokio::time::sleep(REST).await;
    world.call_as(&caller, used(json!({&ids[0]: 7}))).await;
    assert_eq!(left(), [Some(5), None]);
}

#[tokio::test]
async fn given_a_rule_that_ends_should_tell_and_show_it_no_more() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let until = chrono::Utc::now() + chrono::Duration::milliseconds(1500);
    let rule = Rule {
        until: Some(until),
        ..Rule::new(Answer::Allow, about(json!({"site": "x.com"})))
    };
    world.tools.add_computer_rule(rule);
    let caller = agent("ag-1");
    let rules = || async { told(&world, &caller).await["layers"][0]["rules"].take() };
    assert_eq!(rules().await[0]["site"], "x.com");
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(rules().await, json!([]));
    assert!(rules_of(&world.tools).is_empty());
    // It is gone for good, whatever the clock says later.
    let kept = std::fs::read_to_string(world.dir.path().join("kept/computer.json")).unwrap();
    assert!(!kept.contains("x.com"), "{kept}");
}

#[tokio::test]
async fn given_a_rule_that_allows_less_should_end_what_is_under_way() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    let caller = agent("ag-1");
    let rule = |answer, site: &str| Rule::new(answer, about(json!({"site": site})));
    let id_of = |site: &str| {
        let rules = rules_of(&world.tools);
        let found = rules
            .iter()
            .find(|it| it.rule.about.site.as_deref() == Some(site));
        found.map(|it| it.id.clone()).unwrap_or_default()
    };
    type Change<'a> = &'a (dyn Fn(&OwnTools) -> Response + Sync);
    let changes: [(&str, bool, Change<'_>); 6] = [
        ("allow", false, &|it| {
            it.add_computer_rule(rule(Answer::Allow, "a.com"))
        }),
        ("never", true, &|it| {
            it.add_computer_rule(rule(Answer::Never, "b.com"))
        }),
        ("ask", true, &|it| {
            it.add_computer_rule(rule(Answer::Ask, "c.com"))
        }),
        ("take back an allow", true, &|it| {
            it.remove_computer_rule(&id_of("a.com"))
        }),
        ("take back a never", false, &|it| {
            it.remove_computer_rule(&id_of("b.com"))
        }),
        ("one that is wrong", false, &|it| {
            it.add_computer_rule(rule(Answer::Never, "B.com"))
        }),
    ];
    for (what, ends, change) in changes {
        let mut updates = 0;
        let mut report = |_: Update| {
            updates += 1;
            if updates == 1 {
                change(&world.tools);
            }
        };
        let (nobody, here) = (nobody(), Calling::default());
        let slow = call("slow", json!({}));
        let slow = world.tools.call(&caller, slow, &mut report, &nobody, &here);
        let slow = tokio::time::timeout(Duration::from_millis(1500), slow).await;
        assert_eq!(slow.is_ok(), ends, "{what}");
        if let Ok(Response::OwnToolResult { result }) = slow {
            assert!(said(&result).contains("person limited"), "{result}");
        }
    }
    // The last word on one thing is the one that counts.
    world.tools.add_computer_rule(rule(Answer::Allow, "c.com"));
    let rules = rules_of(&world.tools);
    let answers: Vec<_> = rules.iter().map(|it| it.rule.answer).collect();
    assert_eq!(answers, [Answer::Allow]);
}

#[tokio::test]
async fn given_another_tool_should_tell_it_nothing_and_leave_it_alone() {
    let world = World::new();
    world.save(world.tool("new"));
    let off = held_to(&[Some(Trust::Off)], "");
    let answer = echoed(&world.call_as(&off, call("echo", json!({}))).await);
    assert_eq!(answer["caller"], Value::Null);
    assert_eq!(world.info().await.computer, None);
}

#[tokio::test]
async fn given_a_setting_that_is_lowered_should_count_at_once() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    assert_eq!(world.info().await.computer, Some(Trust::Full));
    let calling = agent("ag-1");
    let ask = || call("only_the_person", json!({"says": ["One?"]}));
    // While they are asked, and while a step runs. Also for an agent whose
    // own level stays what it was.
    let less = held_to(&[Some(Trust::Ask)], "");
    for caller in [&calling, &less] {
        world.tools.set_computer(Trust::Full);
        let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
        let lowers = async {
            let mut ask = asked.recv().await.unwrap();
            world.tools.set_computer(Trust::Ask);
            ask.answer.closed().await;
        };
        let (result, ()) = tokio::join!(world.call_with(caller, ask(), &person), lowers);
        assert!(said(&result).contains("person limited"), "{result}");
        world.tools.set_computer(Trust::Full);
        let mut updates = 0;
        let mut report = |_: Update| {
            updates += 1;
            if updates == 1 {
                world.tools.set_computer(Trust::Ask);
            }
        };
        let nobody = nobody();
        let here = Calling::default();
        let slow = call("slow", json!({}));
        let slow = world.tools.call(caller, slow, &mut report, &nobody, &here);
        let slow = tokio::time::timeout(Duration::from_secs(5), slow).await;
        let Response::OwnToolResult { result } = slow.unwrap() else {
            panic!()
        };
        assert!(said(&result).contains("person limited"), "{result}");
    }
    assert!(!world.log().iter().any(|line| line.starts_with("got ")));
    // The next one comes with what it is now.
    let told = echoed(&world.call("echo", json!({})).await);
    assert_eq!(told["caller"]["layers"][0]["level"], "ask");
    // Raised, what is under way keeps what it came with.
    let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let raises = async {
        let ask = asked.recv().await.unwrap();
        world.tools.set_computer(Trust::Full);
        ask.answer.send(PersonAnswer::Once).unwrap();
    };
    let (result, ()) = tokio::join!(world.call_with(&calling, ask(), &person), raises);
    assert!(said(&result).contains("accept"), "{result}");
    // Off, everything that runs ends, and nothing starts again.
    let pid = echoed(&world.call("echo", json!({})).await)["pid"]
        .as_i64()
        .unwrap();
    world.tools.set_computer(Trust::Off);
    until("it ends", || !lives(pid)).await;
    assert!(world.names().await.is_empty());
    let starts = world.starts();
    let mut report = |_: Update| {};
    let refused = world
        .tools
        .call(&calling, ask(), &mut report, &person, &Calling::default())
        .await;
    assert_eq!(code(&refused), "COMPUTER_OFF");
    assert_eq!(world.starts(), starts);
}

/// A thirdhand from before there were levels names no
/// `dev.purepoint/computer-use`. The apps promise nothing of it then, and
/// offer only Off and “On, as it is now”.
#[tokio::test]
async fn given_a_thirdhand_that_names_no_level_should_say_so_and_only_switch_it_off() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    let mut tool = world.tool("new");
    let Runs::Server { args, .. } = &mut tool.runs else {
        panic!("{tool:?}")
    };
    // Known by its name.
    args.push("--key=thirdhand".into());
    world.save(tool);
    world.offers("fake echo").await;
    let Response::ComputerTrust { tools, .. } = world.tools.computer() else {
        panic!("no answer")
    };
    let held: Vec<_> = tools.iter().map(|tool| tool.held).collect();
    assert_eq!(held, [Some(false)]);
    for trust in [Trust::Ask, Trust::Full] {
        world.tools.set_computer(trust);
        let told = echoed(&world.call("echo", json!({})).await);
        assert_eq!(told["key"], "thirdhand", "it works at {trust}");
    }
    world.tools.set_computer(Trust::Off);
    assert!(world.names().await.is_empty());
}

/// As after an update from a version that asked in its own window. A yes for a
/// job counts for the connection.
#[tokio::test]
async fn given_a_server_that_says_only_now_that_it_uses_the_apps_should_share_no_connection() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    let tool = uses_the_computer(&world, "new");
    let offer = Offer {
        of: tool.runs.clone(),
        old: false,
        computer: false,
        tools: vec![json!({"name": "echo", "inputSchema": {"type": "object"}})],
    };
    // Nobody looks at it in the background first.
    let saved = world.tools.store(|store| {
        store
            .save(Kept::new(tool, None, 0), secrets(), None)
            .unwrap();
        store.set_offer("fake", offer)
    });
    assert!(saved.unwrap());
    let (one, two) = (agent("ag-1"), agent("ag-2"));
    let echo = |chat: &str| OwnToolCall {
        chat: chat.into(),
        ..call("echo", json!({}))
    };
    let (first, second) = tokio::join!(
        world.call_as(&one, echo("ag-1")),
        world.call_as(&two, echo("ag-2"))
    );
    let pids = [first, second].map(|it| echoed(&it)["pid"].as_i64().unwrap());
    assert_ne!(pids[0], pids[1]);
    // Each its own, beside the one that said so.
    assert_eq!(world.starts(), 3);
}

/// Another computer's daemon says which agent calls. What that agent says of
/// itself is no way into another's connection.
#[tokio::test]
async fn given_two_agents_of_another_computer_that_name_one_chat_should_share_no_connection() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    let mut pids = Vec::new();
    for id in ["ag-1", "ag-2", "ag-1"] {
        let Principal::Peer(mut there) = crate::test_helpers::unchecked_peer("m-other") else {
            panic!()
        };
        there.within.agent = Some(pu_core::protocol::AddedBy {
            agent_id: id.into(),
            name: "One".into(),
        });
        let echo = OwnToolCall {
            chat: "the same".into(),
            ..call("echo", json!({}))
        };
        let result = world.call_as(&Principal::Peer(there), echo).await;
        pids.push(echoed(&result)["pid"].as_i64().unwrap());
    }
    assert_eq!(pids[0], pids[2]);
    assert_ne!(pids[0], pids[1]);
}

/// An agent can type in a terminal of the person's.
#[tokio::test]
async fn given_a_terminal_that_names_an_agent_should_not_get_its_connection() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    let terminal = Principal::Terminal(Default::default());
    let mut pids = Vec::new();
    for caller in [&agent("ag-1"), &terminal, &Principal::Local] {
        let echo = OwnToolCall {
            chat: "ag-1".into(),
            ..call("echo", json!({}))
        };
        let result = world.call_as(caller, echo).await;
        pids.push(echoed(&result)["pid"].as_i64().unwrap());
    }
    pids.dedup();
    assert_eq!(pids.len(), 3, "{pids:?}");
    assert_ne!(pids[0], pids[2]);
}

#[tokio::test]
async fn given_a_server_that_nobody_knows_yet_should_be_told_no_before_the_first_call() {
    let world = World::new();
    let tool = uses_the_computer(&world, "new");
    // Kept, and never asked what it is.
    let kept = Kept::new(tool, None, 0);
    let saved = world
        .tools
        .store(|store| store.save(kept, secrets(), None))
        .unwrap();
    saved.unwrap();
    let mut report = |_: Update| {};
    let echo = call("echo", json!({}));
    let refused = world
        .tools
        .call(
            &agent("ag-1"),
            echo,
            &mut report,
            &nobody(),
            &Calling::default(),
        )
        .await;
    assert_eq!(code(&refused), "COMPUTER_OFF");
    assert!(
        !world
            .log()
            .iter()
            .any(|line| line.starts_with("tools/call"))
    );
}

#[tokio::test]
async fn given_a_program_that_uses_the_apps_should_never_be_run_for_an_agent() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    let runs = Runs::Program {
        command: "/opt/thirdhand".into(),
        args: vec!["act".into()],
        env: Default::default(),
    };
    let saved = world
        .tools
        .save(OwnTool::new("fake", runs), Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    assert!(world.names().await.is_empty());
    let mut report = |_: Update| {};
    let run = call(RUN, json!({}));
    let refused = world
        .tools
        .call(
            &agent("ag-1"),
            run,
            &mut report,
            &nobody(),
            &Calling::default(),
        )
        .await;
    assert_eq!(code(&refused), "COMPUTER_OFF");
}

#[tokio::test]
async fn given_a_machine_that_has_the_tool_already_should_ask_and_a_new_one_be_off() {
    let thirdhand = || {
        let runs = Runs::Server {
            command: "/Applications/thirdhand.app/Contents/MacOS/thirdhand".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
            folder: None,
        };
        OwnTool::new("hand", runs)
    };
    let set = |dir: &Path| std::fs::read_to_string(dir.join("kept/computer.json")).ok();
    let trust = |tools: &OwnTools| match tools.computer() {
        Response::ComputerTrust { trust, .. } => trust,
        other => panic!("{other:?}"),
    };
    let callers = Arc::<Callers>::default();

    // New: off, and it stays off when an agent adds the tool.
    let new = tempfile::tempdir().unwrap();
    let tools = open(new.path(), &callers);
    assert_eq!(trust(&tools), Trust::Off);
    assert_eq!(
        set(new.path()).as_deref(),
        Some("{\n  \"level\": \"off\"\n}")
    );
    let by = AddedBy {
        agent_id: "ag-1".into(),
        name: "x".into(),
    };
    tools.save(thirdhand(), Secrets::new(), None, Some(by), false);
    assert_eq!(trust(&open(new.path(), &callers)), Trust::Off);

    // One from before, which had it.
    std::fs::remove_file(new.path().join("kept/computer.json")).unwrap();
    std::fs::remove_file(new.path().join("kept/computer-kept.json")).unwrap();
    let tools = open(new.path(), &callers);
    assert_eq!(trust(&tools), Trust::Ask);
    // What the person chooses stays, whatever is there.
    tools.set_computer(Trust::Full);
    let never = Rule::new(Answer::Never, about(json!({"what": "pay"})));
    tools.add_computer_rule(never);
    let again = open(new.path(), &callers);
    assert_eq!(trust(&again), Trust::Full);
    assert_eq!(rules_of(&again), rules_of(&tools));
    assert_eq!(rules_of(&again).len(), 1);

    // Without the file, nothing of what they chose is known: no more than Off.
    std::fs::remove_file(new.path().join("kept/computer.json")).unwrap();
    assert_eq!(trust(&open(new.path(), &callers)), Trust::Off);
    assert_eq!(trust(&open(new.path(), &callers)), Trust::Off);
    // What they choose for a role still reaches an agent that runs since
    // before, however often they had done that.
    let tools = open(new.path(), &callers);
    let mut access = (*held_to(&[None], "").access()).clone();
    access.chain[0].as_of = 1_000;
    let held = pu_core::roles::Who::role_here("held");
    tools.lower_role(held, Trust::Off).unwrap();
    assert_eq!(tools.held(&access).unwrap().computer(), Trust::Off);

    // One that can't be read counts for nothing, and is not written over.
    std::fs::write(
        new.path().join("kept/computer.json"),
        "{\"level\":\"fullest\"}",
    )
    .unwrap();
    let tools = open(new.path(), &callers);
    let refused = tools.computer();
    assert_eq!(code(&refused), "IO_ERROR");
    assert!(
        !format!("{refused:?}").contains("move it away"),
        "{refused:?}"
    );
    assert_eq!(code(&tools.set_computer(Trust::Full)), "IO_ERROR");
    // It keeps nobody without a role from another computer.
    assert!(tools.held(&access).is_err());
    assert!(tools.held(&Access::full()).is_ok());
    assert_eq!(set(new.path()).as_deref(), Some("{\"level\":\"fullest\"}"));
}

/// Someone copied a rule in the file, ID and all.
#[tokio::test]
async fn given_two_rules_with_one_id_should_give_the_second_its_own_for_good() {
    let dir = tempfile::tempdir().unwrap();
    let callers = Arc::<Callers>::default();
    let never = |site: &str| Rule::new(Answer::Never, about(json!({"site": site})));
    let tools = open(dir.path(), &callers);
    for site in ["a.com", "b.com", "c.com"] {
        tools.add_computer_rule(never(site));
    }
    let made = rules_of(&tools);
    let file = dir.path().join("kept/computer.json");
    let written = std::fs::read_to_string(&file).unwrap();
    let written = written.replace(&made[1].id, &made[0].id);
    std::fs::write(&file, written.replace(&made[2].id, "role/1")).unwrap();

    let read = rules_of(&open(dir.path(), &callers));
    assert_eq!(read[0], made[0]);
    let ids: std::collections::BTreeSet<_> = read.iter().map(|kept| &kept.id).collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| id.starts_with("cr-")), "{ids:?}");
    // They count as before, and keep the new ones.
    let rules = |all: &[pu_core::roles::KeptRule]| {
        all.iter().map(|kept| kept.rule.clone()).collect::<Vec<_>>()
    };
    assert_eq!(rules(&read), rules(&made));
    assert_eq!(rules_of(&open(dir.path(), &callers)), read);
}

/// What a terminal may add leaves room for what is said on a card.
#[tokio::test]
async fn given_all_the_rules_for_every_agent_should_still_keep_what_is_said_on_a_card() {
    let mut store = Store::in_memory();
    let never = |n: usize| {
        let site = format!("s{n}.example");
        Rule::new(Answer::Never, about(json!({"site": site})))
    };
    for n in 0..1000 {
        store.add_rule(never(n), None).unwrap();
    }
    assert!(store.add_rule(never(1000), None).is_err());
    let said_of = SaidOf::of(&held_to(&[None], "").access().chain);
    assert!(said_of.is_some());
    store.add_rule(never(1000), said_of).unwrap();
}

/// An agent of another computer uses an “Always” that was said here of
/// agents here. No card offers one for an agent there, so none was ever said.
#[tokio::test]
async fn given_an_always_said_here_should_not_count_for_another_computers_agent() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let here = |access: pu_core::roles::Access| {
        let mut caller = agent("ag-1");
        if let Principal::Agent(agent) = &mut caller {
            agent.access = Arc::new(access);
        }
        caller
    };
    let plain = here(pu_core::roles::Access::without_a_role(None));
    let held = held_to(&[None], "");
    let mut leaks = Vec::new();
    for (what, caller) in [
        ("no role", plain),
        ("a role named without its machine", held),
    ] {
        answered_for_good(&world, &caller, PersonAnswer::Always).await;
        assert!(told(&world, &caller).await["kept"].is_array(), "{what}");
        // As the ingress reads what the other daemon sent.
        let mut access = (*caller.access()).clone();
        access.read_by(Some("m-here"), "m-other");
        let Principal::Peer(mut there) = crate::test_helpers::unchecked_peer("m-other") else {
            panic!()
        };
        there.within.access = Arc::new(access);
        let kept = told(&world, &Principal::Peer(there)).await["kept"].take();
        if !kept.is_null() {
            leaks.push((what, kept));
        }
    }
    assert!(leaks.is_empty(), "{leaks:?}");
}

/// A rule good for one time is given to two processes of the tool at
/// once, neither of which can know what the other has used.
#[tokio::test]
async fn given_a_rule_for_one_time_should_not_send_it_to_two_servers_at_once() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    let mut tool = uses_the_computer(&world, "new");
    tool.per_chat = true;
    world.save(tool);
    world.tools.add_computer_rule(Rule {
        times: Some(1),
        ..Rule::new(Answer::Allow, about(json!({"what": "pay"})))
    });
    let (first, second) = (agent("ag-1"), agent("ag-2"));
    let begun = tokio::sync::Notify::new();
    let mut report = |_: Update| begun.notify_one();
    let (nobody, calling) = (nobody(), Calling::default());
    let slow = call("slow", json!({}));
    let slow = world
        .tools
        .call(&first, slow, &mut report, &nobody, &calling);
    let other = async {
        // The first has the rule, and may be using it.
        begun.notified().await;
        told(&world, &second).await
    };
    let caller = tokio::select! {
        caller = other => caller,
        ended = slow => panic!("{ended:?}"),
    };
    assert_eq!(caller["layers"][0]["rules"], json!([]), "sent twice");
}

/// The daemon dies while a call that was sent a rule for one time is
/// under way. The next daemon reads the same files.
#[tokio::test]
async fn given_a_daemon_that_dies_in_a_call_should_not_give_its_rule_again() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    world.tools.add_computer_rule(Rule {
        times: Some(1),
        ..Rule::new(Answer::Allow, about(json!({"what": "pay"})))
    });
    let caller = agent("ag-1");
    let begun = tokio::sync::Notify::new();
    let mut report = |_: Update| begun.notify_one();
    let (nobody, calling) = (nobody(), Calling::default());
    let slow = call("slow", json!({}));
    let slow = world
        .tools
        .call(&caller, slow, &mut report, &nobody, &calling);
    let next = async {
        begun.notified().await;
        // Nothing of the first is dropped, as when it is killed.
        rules_of(&open(world.dir.path(), &world.callers))
    };
    let left = tokio::select! {
        left = next => left,
        ended = slow => panic!("{ended:?}"),
    };
    assert!(left.is_empty(), "{left:?}");
}

/// A server that says that it uses the apps here, of an entry that was changed
/// while it started: nobody would tell it what to hold to.
#[tokio::test]
async fn given_a_server_that_the_store_does_not_know_should_not_call_it() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    let tool = uses_the_computer(&world, "new");
    world.save(tool.clone());
    let caller = agent("ag-1");
    told(&world, &caller).await;
    let server = world.tools.server(&tool, None, false).await.unwrap();
    let mut other = tool.clone();
    if let Runs::Server { args, .. } = &mut other.runs {
        args.retain(|arg| arg != "--computer");
    }
    let calling = Calling::default();
    let refused = world
        .tools
        .told_of(&caller, &other, &server, &calling, None);
    let refused = refused.err().expect("it isn't called");
    assert_eq!(code(&refused), "TOOL_CHANGED");
    let told = world.tools.told_of(&caller, &tool, &server, &calling, None);
    assert!(told.unwrap().is_some());
}

/// A call that asks is one call, however many requests it takes: it is lent
/// one time, which it has until its result.
#[tokio::test]
async fn given_a_call_that_asks_should_lend_its_rules_once_until_its_result() {
    for (speaks, times) in [("new", 1), ("old", 1), ("new", 3)] {
        let says = [
            (Some(json!(1)), 0),
            (Some(json!(0)), 1),
            (Some(json!("0")), 0),
            (None, 0),
        ];
        for (used, more) in says {
            for of_the_person in [true, false] {
                let case = format!("{speaks} {times} {used:?} {of_the_person}");
                let world = World::new();
                world.tools.set_computer(Trust::Ask);
                world.save(uses_the_computer(&world, speaks));
                let limited = |site| Rule {
                    times: Some(times),
                    ..Rule::new(Answer::Allow, about(json!({"site": site})))
                };
                world.tools.add_computer_rule(limited("a.com"));
                let id = rules_of(&world.tools)[0].id.clone();
                let left = |site: &str| {
                    let rules = rules_of(&world.tools).into_iter();
                    let mut rules = rules.filter(|it| it.rule.about.site.as_deref() == Some(site));
                    rules.next().and_then(|it| it.rule.times)
                };
                let caller = agent("ag-1");
                let mut arguments = json!({});
                if let Some(used) = &used {
                    arguments["used"] = json!({&id: used});
                }
                let some = |left: u32| Some(left).filter(|left| *left > 0);
                let asked = || {
                    assert_eq!(left("a.com"), some(times - 1), "{case}");
                    // Said meanwhile, it counts from the next call on.
                    if left("b.com").is_none() {
                        world.tools.add_computer_rule(limited("b.com"));
                    }
                };
                if of_the_person {
                    // Two steps, each of which asks.
                    arguments["says"] = json!(["Send it?", "And this?"]);
                    let (person, mut asks) = tokio::sync::mpsc::channel::<person::Ask>(1);
                    let says = async {
                        for _ in 0..2 {
                            let ask = asks.recv().await.unwrap();
                            asked();
                            ask.answer.send(PersonAnswer::Once).unwrap();
                        }
                    };
                    let call = call("only_the_person", arguments);
                    let call = world.call_with(&caller, call, &person);
                    let (result, ()) = tokio::join!(call, says);
                    assert_eq!(
                        said(&result).matches("accept").count(),
                        2,
                        "{case}: {result}"
                    );
                    if speaks == "new" {
                        let told = &last_told(&world)["layers"][0]["rules"];
                        let sent = json!([
                            {"id": id, "site": "a.com", "answer": "allow", "times": 1},
                        ]);
                        assert_eq!(told, &sent, "{case}");
                    }
                } else {
                    let first = call("ask", arguments);
                    let mut again = first.clone();
                    let question = world.call_as(&caller, first).await;
                    asked();
                    let (name, _) = question["inputRequests"]
                        .as_object()
                        .and_then(|all| all.iter().next())
                        .unwrap_or_else(|| panic!("{case}: {question}"));
                    again.answers = Some([(name.clone(), json!({"action": "accept"}))].into());
                    again.state = question["requestState"].as_str().map(str::to_owned);
                    // It is this chat's, and good for once.
                    let other = world.call_as(&agent("ag-2"), again.clone()).await;
                    assert!(said(&other).contains("has ended"), "{case}: {other}");
                    if speaks == "new" {
                        // Nor is it any other call's.
                        let mut other = again.clone();
                        other.arguments.insert("to".into(), "bob".into());
                        let other = world.call_as(&caller, other).await;
                        assert!(said(&other).contains("another call"), "{case}: {other}");
                    }
                    let done = world.call_as(&caller, again.clone()).await;
                    assert!(said(&done).contains("accept"), "{case}: {done}");
                    let twice = world.call_as(&caller, again).await;
                    assert!(said(&twice).contains("has ended"), "{case}: {twice}");
                }
                assert_eq!(left("a.com"), some(times - 1 + more), "{case}");
                assert_eq!(left("b.com"), Some(times), "{case}");
            }
        }
    }
}

/// A server that gave no state can't tell the call from a new one.
#[tokio::test]
async fn given_a_question_without_a_state_should_not_send_what_was_lent_again() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let site = |site: &str| Rule::new(Answer::Allow, about(json!({"site": site})));
    world.tools.add_computer_rule(site("a.com"));
    world.tools.add_computer_rule(Rule {
        times: Some(1),
        ..site("b.com")
    });
    let caller = agent("ag-1");
    // It never saw that rule in the second, so it says that it used none.
    let first = call("ask_plainly", json!({"used": {}}));
    let mut again = first.clone();
    let asked = world.call_as(&caller, first).await;
    again.answers = Some([("sure".to_owned(), json!({"action": "accept"}))].into());
    again.state = asked["requestState"].as_str().map(str::to_owned);
    let done = world.call_as(&caller, again).await;
    assert!(said(&done).contains("accept"), "{done}");
    let told = &last_told(&world)["layers"][0]["rules"];
    assert_eq!(told.as_array().unwrap().len(), 1, "{told}");
    assert_eq!(told[0]["site"], "a.com");
    assert_eq!(rules_of(&world.tools).len(), 1);
}

/// A question may come in the middle of a call. The audit says of each request
/// what is true by then, and nothing twice as if it were two uses.
#[tokio::test]
async fn given_questions_should_tell_the_audit_once_what_the_call_went_by() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let rule = Rule::new(Answer::Allow, about(json!({"site": "a.com"})));
    world.tools.add_computer_rule(Rule {
        times: Some(9),
        ..rule
    });
    let id = rules_of(&world.tools)[0].id.clone();
    let caller = agent("ag-1");
    let went_by = async |call: OwnToolCall, person: &person::Asks| {
        let calling = Calling::default();
        let mut report = |_: Update| {};
        let tools = &world.tools;
        let said = tools.call(&caller, call, &mut report, person, &calling);
        let Response::OwnToolResult { result } = said.await else {
            panic!("it has a result")
        };
        (result, calling.used.told())
    };

    // An agent answers in a request of its own, with a line of its own.
    let first = call("ask", json!({"used": {&id: 1}}));
    let mut again = first.clone();
    let (asked, told) = went_by(first, &nobody()).await;
    assert_eq!(told, format!("{id}:1,so-far"));
    again.answers = Some([("which".to_owned(), json!({"action": "accept"}))].into());
    again.state = asked["requestState"].as_str().map(str::to_owned);
    let (_, told) = went_by(again, &nobody()).await;
    assert_eq!(told, format!("{id}:1"));

    // The person answers in the same one. What a server forgot of it stays.
    let (person, mut asks) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let says = async {
        let ask = asks.recv().await.unwrap();
        ask.answer.send(PersonAnswer::Once).unwrap();
    };
    let forgets = call(
        "only_the_person",
        json!({"used": {&id: 1}, "forgets": true}),
    );
    let ((_, told), ()) = tokio::join!(went_by(forgets, &person), says);
    assert_eq!(told, format!("{id}:1"));
}

/// The answer comes while its server has too much to do: it can be sent again.
#[tokio::test]
async fn given_an_answer_for_a_busy_server_should_go_on_waiting() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let caller = agent("ag-1");
    let asked = world.call_as(&caller, call("ask", json!({}))).await;
    let mut again = call("ask", json!({}));
    again.answers = Some([("which".to_owned(), json!({"action": "accept"}))].into());
    again.state = asked["requestState"].as_str().map(str::to_owned);
    let slow = (0..MOST_CALLS).map(|_| world.call_as(&caller, call("slow", json!({}))));
    let answers = async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let said_now = world.call_as(&caller, call("echo", json!({}))).await;
            if said(&said_now).contains("calls to finish first") {
                return world.call_as(&caller, again.clone()).await;
            }
        }
    };
    let busy = tokio::select! {
        busy = answers => busy,
        _ = futures_util::future::join_all(slow) => panic!("it was never busy"),
    };
    assert!(said(&busy).contains("Try again"), "{busy}");
    // Those were dropped, and it hears of that.
    let mut done = busy;
    for _ in 0..50 {
        done = world.call_as(&caller, again.clone()).await;
        if !said(&done).contains("Try again") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(said(&done).contains("accept"), "{done}");
}

/// The person allowed every agent less just before the question came.
#[tokio::test]
async fn given_a_question_that_comes_as_the_level_is_lowered_should_not_wait() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    let asks = call("ask", json!({}));
    world.call_as(&agent("ag-1"), asks).await;
    let mut all: Vec<_> = lock(&world.tools.waiting).drain().collect();
    let (id, waiting) = all.pop().unwrap();
    world.tools.set_computer(Trust::Ask);
    let ended = world.tools.wait_for(id, waiting).unwrap();
    assert!(ended.is_some());
    assert!(lock(&world.tools.waiting).is_empty());
}

/// It was on its way to its server when the person changed the entry.
#[tokio::test]
async fn given_a_call_whose_entry_was_changed_should_not_wait_again() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let caller = agent("ag-1");
    for (speaks, waits) in [("new", 1), ("old", 0)] {
        world.call_as(&caller, call("ask", json!({}))).await;
        let mut all: Vec<_> = lock(&world.tools.waiting).drain().collect();
        let (id, waiting) = all.pop().unwrap();
        let changed = uses_the_computer(&world, speaks);
        let saved = world
            .tools
            .save(changed, secrets(), Some("fake"), None, true);
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
        assert_eq!(world.tools.wait_for(id, waiting).unwrap(), None);
        assert_eq!(lock(&world.tools.waiting).len(), waits, "{speaks}");
    }
}

/// Nobody answers, and the call ends without a result: its time may have been
/// used.
#[tokio::test]
async fn given_a_question_that_nobody_answers_should_use_up_what_was_lent() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.tools.set_computer(Trust::Ask);
        world.save(uses_the_computer(&world, speaks));
        let add = || {
            world.tools.add_computer_rule(Rule {
                times: Some(1),
                ..Rule::new(Answer::Allow, about(json!({"site": "a.com"})))
            });
        };
        // Also those that are lent, and may come back.
        let kept = || {
            let kept = world.tools.store(|store| store.computer().rules.len());
            kept.unwrap()
        };
        let caller = agent("ag-1");

        // The turn is stopped while the person is asked.
        add();
        let (person, mut asks) = tokio::sync::mpsc::channel::<person::Ask>(1);
        let call_it = call("only_the_person", json!({"used": {}}));
        let ask = tokio::select! {
            ask = asks.recv() => ask,
            ended = world.call_with(&caller, call_it, &person) => panic!("{ended}"),
        };
        assert!(ask.is_some());
        assert_eq!(kept(), 0, "{speaks}");

        // The agent never comes back with an answer.
        add();
        let asked = world.call_as(&caller, call("ask", json!({}))).await;
        assert!(asked["requestState"].is_string(), "{asked}");
        assert_eq!(kept(), 1, "{speaks}");
        world.tools.end_waiting(|_| true);
        assert_eq!(kept(), 0, "{speaks}");
    }
}

/// Several requests at once each get one time, and what they didn't use comes
/// back, also when the person changes the rules meanwhile.
#[test]
fn given_a_rule_that_is_lent_should_count_what_was_used() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = super::store::Store::open(dir.path().to_owned()).unwrap();
    let limited = Rule {
        times: Some(2),
        ..Rule::new(Answer::Allow, about(json!({"what": "pay"})))
    };
    store.add_rule(limited, None).unwrap();
    let id = store.computer().rules[0].id.clone();
    let left = |store: &super::store::Store| {
        let mut rules = store.computer().rules.iter();
        rules.find(|kept| kept.id == id).map(|it| it.rule.times)
    };
    let one = std::slice::from_ref(&id);
    store.lend(one).unwrap();
    store.lend(one).unwrap();
    assert_eq!(left(&store), Some(Some(0)));
    let other = Rule::new(Answer::Never, about(json!({"what": "send"})));
    store.add_rule(other, None).unwrap();
    store.settle(&[(1, id.clone())]).unwrap();
    assert_eq!(left(&store), Some(Some(0)));
    store.settle(&[(0, id.clone())]).unwrap();
    assert_eq!(left(&store), Some(Some(1)));
    store.lend(one).unwrap();
    // Taken back while it is lent, it doesn't return.
    let mut gone = super::store::Store::open(dir.path().to_owned()).unwrap();
    assert_eq!(left(&gone), None);
    gone.settle(&[(0, id.clone())]).unwrap();
    assert_eq!(left(&gone), None);
    store.settle(&[(1, id.clone())]).unwrap();
    assert_eq!(left(&store), None);
}

/// Of a button, an Always is kept with all that was filled in, and a Never by
/// its name alone.
#[tokio::test]
async fn given_a_question_about_a_button_should_keep_what_each_answer_is_about() {
    let world = World::new();
    world.tools.set_computer(Trust::Ask);
    world.save(uses_the_computer(&world, "new"));
    let caller = held_to(&[None], "");
    let place = json!({"site": "x.com", "control": "Post"});
    let ask = async |exactly: Option<&str>, answer| {
        let mut rule = place.clone();
        rule["what"] = "publish".into();
        if let Some(exactly) = exactly {
            rule["exactly"] = exactly.into();
        }
        let arguments = json!({
            "says": ["Post it?"],
            "offers": ["once", "always"],
            "mark": {"dev.purepoint/person-only": {"rule": rule}},
        });
        let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
        let says = async {
            if let Some(ask) = asked.recv().await {
                let _ = ask.answer.send(answer);
            }
        };
        let calls = async {
            let call = call("only_the_person", arguments);
            let result = world.call_with(&caller, call, &person).await;
            drop(person);
            result
        };
        tokio::join!(calls, says).0
    };
    let kept = || {
        let rules = rules_of(&world.tools).into_iter();
        let rules = rules.map(|it| json!({"answer": it.rule.answer, "about": it.rule.about}));
        rules.collect::<Vec<_>>()
    };
    // Its name alone is too little to say Always to, so it isn't shown.
    let refused = ask(None, PersonAnswer::Always).await;
    assert!(said(&refused).contains("can't show"), "{refused}");
    assert!(kept().is_empty());

    let about = |exactly: &str| json!({"what": "publish", "site": "x.com", "control": "Post", "exactly": exactly});
    ask(Some("“Hi”"), PersonAnswer::Always).await;
    ask(Some("“Ho”"), PersonAnswer::Always).await;
    let two = ["“Hi”", "“Ho”"].map(|it| json!({"answer": "allow", "about": about(it)}));
    assert_eq!(kept(), two);
    ask(Some("“He”"), PersonAnswer::Never).await;
    assert_eq!(kept()[2], json!({"answer": "never", "about": place}));

    let told = told(&world, &caller).await;
    assert_eq!(told["kept"][0]["exactly"], "“Hi”");
    let never = &told["layers"][1]["rules"][0];
    assert_eq!(never["control"], "Post");
    assert_eq!(
        (&never["what"], &never["exactly"]),
        (&Value::Null, &Value::Null)
    );
}

/// The first use of an app, or of a website: the tool brings the place alone,
/// and PurePoint writes the question.
#[tokio::test]
async fn given_a_question_about_a_place_alone_should_ask_it_in_purepoints_words() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.tools.set_computer(Trust::Ask);
        world.save(uses_the_computer(&world, speaks));
        let caller = held_to(&[None], "");
        let calling = Calling {
            agent: Some(AddedBy {
                agent_id: "ag-1".into(),
                name: "Release notes".into(),
            }),
            ..Calling::default()
        };
        let app = json!({"app": "com.tinyspeck.slackmacgap", "app_name": "Slack"});
        for (at, (rule, asks)) in [
            (
                app,
                "Let “Release notes” use “Slack” (com.tinyspeck.slackmacgap)?",
            ),
            (
                json!({"site": "github.com"}),
                "Let “Release notes” use github.com?",
            ),
            (
                json!({"site": "localhost:3000"}),
                "Let “Release notes” use localhost:3000?",
            ),
            (
                json!({"site": "github.com:80"}),
                "Let “Release notes” use github.com, without encryption?",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            // Without encryption, only a Never is for good.
            let always = !asks.contains("encryption");
            let offers = ["once", "job", "always"];
            let arguments = json!({
                "says": [""],
                "offers": offers[..if always { 3 } else { 2 }],
                "mark": {"dev.purepoint/person-only": {"rule": rule}},
            });
            let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
            let mut report = |_: Update| {};
            let call = call("only_the_person", arguments);
            let calls = world
                .tools
                .call(&caller, call, &mut report, &person, &calling);
            let says = async {
                let ask = asked.recv().await.expect("the person is asked");
                assert_eq!(ask.question.says, asks, "{speaks}");
                assert!(ask.question.for_job);
                let answer = match always {
                    true => PersonAnswer::Always,
                    false => PersonAnswer::Never,
                };
                ask.answer.send(answer).unwrap();
            };
            let (result, ()) = tokio::join!(calls, says);
            assert!(matches!(result, Response::OwnToolResult { .. }));
            let kept = rules_of(&world.tools);
            assert_eq!(kept.len(), at + 1);
            assert_eq!(json!(kept[at].rule.about), rule);
            // The server gets the ID, and not what people call it.
            let mut told = told(&world, &caller).await;
            let kept = match always {
                true => told["kept"][at].take(),
                false => told["layers"][1]["rules"][0].take(),
            };
            for field in ["app", "site"] {
                assert_eq!(kept[field], rule[field], "{kept}");
            }
            assert_eq!(kept["app_name"], Value::Null);
        }
    }
}

/// A question holds its call open, and with it what the call was lent of a
/// rule. Whatever ends it gives that back, and hangs nothing.
#[test]
fn given_a_question_with_a_lent_rule_should_end_without_hanging() {
    let (done, is_done) = std::sync::mpsc::channel();
    // On a thread of its own: one that hangs can't be timed out from within.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            for ends in ["lowered", "less here", "shut down"] {
                let world = World::new();
                world.tools.set_computer(Trust::Full);
                world.save(uses_the_computer(&world, "old"));
                world.tools.add_computer_rule(Rule {
                    times: Some(2),
                    ..Rule::new(Answer::Allow, about(json!({"site": "a.com"})))
                });
                let caller = held_to(&[None], "");
                let asked = world.call_as(&caller, call("ask", json!({}))).await;
                assert_eq!(asked["resultType"], "input_required", "{asked}");
                assert_eq!(lock(&world.tools.waiting).len(), 1);
                match ends {
                    "lowered" => {
                        let held = pu_core::roles::Who::role_here("held");
                        world.tools.lower_role(held, Trust::Ask).unwrap();
                    }
                    "less here" => drop(world.tools.set_computer(Trust::Ask)),
                    _ => world.tools.shutdown(Duration::from_millis(100)).await,
                }
                assert_eq!(lock(&world.tools.waiting).len(), 0, "{ends}");
                // It may have been used.
                assert_eq!(rules_of(&world.tools)[0].rule.times, Some(1), "{ends}");
            }
        });
        done.send(()).unwrap();
    });
    is_done
        .recv_timeout(Duration::from_secs(30))
        .expect("it ends");
}

/// The person lowers the role after its server was told, and before the
/// question that came of it waits.
#[tokio::test]
async fn given_a_question_that_comes_as_its_role_is_lowered_should_not_wait() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "old"));
    let caller = held_to(&[None], "");
    world.call_as(&caller, call("ask", json!({}))).await;
    let mut all: Vec<_> = lock(&world.tools.waiting).drain().collect();
    let (id, waiting) = all.pop().unwrap();
    let held = pu_core::roles::Who::role_here("held");
    world.tools.lower_role(held, Trust::Ask).unwrap();
    let ended = world.tools.wait_for(id, waiting).unwrap();
    let why = "Stopped: the role held may do less now";
    assert_eq!(ended.as_deref(), Some(why));
    assert!(lock(&world.tools.waiting).is_empty());
}

/// It was lowered while the way to the other computer was made.
#[tokio::test]
async fn given_a_role_lowered_before_anyone_waits_for_it_should_say_so_at_once() {
    let world = World::new();
    let access = held_to(&[None], "").access();
    let told = world.tools.held(&access).unwrap();
    let held = pu_core::roles::Who::role_here("held");
    world.tools.lower_role(held, Trust::Off).unwrap();
    let ends = world.tools.role_lowered(&access, &told);
    let why = tokio::time::timeout(Duration::from_secs(5), ends).await;
    assert_eq!(why.unwrap(), "Stopped: the role held may do less now");
}

/// Lowering a role holds the agents that have it by now, and nobody else.
#[tokio::test]
async fn given_a_role_that_is_lowered_should_hold_its_running_agents_at_once() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    world.save(uses_the_computer(&world, "new"));
    let held = pu_core::roles::Who::role_here("held");
    let started = held_to(&[None], "");
    // One that it started, in a role of its own, and one without any.
    let mut below = started.clone();
    if let Principal::Agent(agent) = &mut below {
        let role = pu_core::roles::Role::parse("permissions: []").unwrap();
        let who = pu_core::roles::Who::role_here("other");
        agent.access = Arc::new(role.within(who, &started.access()));
    }
    let nobody_said = agent("ag-1");
    let slow_ends = async |caller: &Principal, level| {
        let mut updates = 0;
        let mut report = |_: Update| {
            updates += 1;
            if updates == 1 {
                world.tools.lower_role(held.clone(), level).unwrap();
            }
        };
        let (nobody, here) = (nobody(), Calling::default());
        let slow = call("slow", json!({}));
        let slow = world.tools.call(caller, slow, &mut report, &nobody, &here);
        match tokio::time::timeout(Duration::from_millis(1500), slow).await {
            Ok(Response::OwnToolResult { result }) => {
                assert!(said(&result).contains("person limited"), "{result}");
                let why = here.stopped.get().map(String::as_str);
                assert_eq!(why, Some("Stopped: the role held may do less now"));
                true
            }
            Ok(other) => panic!("{other:?}"),
            Err(_) => false,
        }
    };
    let trust = |caller: &Principal| world.tools.trust_through(&caller.access(), "fake");
    assert!(!slow_ends(&nobody_said, Trust::Ask).await);
    assert_eq!(trust(&nobody_said), Some(Trust::Full));
    // It has heard of that one, being started after it.
    let since = |lowerings| {
        let mut caller = held_to(&[None], "");
        if let Principal::Agent(agent) = &mut caller {
            Arc::make_mut(&mut agent.access).chain[0].as_of = lowerings;
        }
        caller
    };
    let later = since(world.tools.lowerings().unwrap());
    assert_eq!(trust(&started), Some(Trust::Ask));
    assert_eq!(trust(&later), Some(Trust::Full));
    assert!(slow_ends(&later, Trust::Ask).await);
    let told = echoed(&world.call_as(&later, call("echo", json!({}))).await);
    assert_eq!(told["caller"]["layers"][1]["level"], "ask");
    // At Ask already, by the computer: nothing ends for it.
    world.tools.set_computer(Trust::Ask);
    assert!(!slow_ends(&since(2), Trust::Ask).await);
    world.tools.set_computer(Trust::Full);
    assert!(slow_ends(&since(3), Trust::Off).await);
    for caller in [&started, &later, &below] {
        assert_eq!(trust(caller), Some(Trust::Off));
    }
    // Its chat names the role that allows less.
    let shown = world
        .tools
        .in_chat("ag-1", || Some(started.access()), || None, None);
    let Response::ConversationComputer { level, .. } = shown.await else {
        panic!("no level")
    };
    let level = level.expect("a level");
    assert_eq!((level.trust, level.computer), (Trust::Off, Trust::Full));
    assert_eq!(level.role.as_deref(), Some("held"));
    // Whatever it is given then, who runs already doesn't get it.
    let last = world.tools.lowerings().unwrap();
    assert_eq!(trust(&since(last)), Some(Trust::Full));
    assert_eq!(trust(&later), Some(Trust::Off));
    // One for each level at the most.
    let lowered = |store: &mut Store| store.computer().lowered.clone();
    assert_eq!(world.tools.store(lowered).unwrap().len(), 1);
}

/// thirdhand's process that stays, on a socket of its own.
struct Stays {
    world: World,
    /// What each connection wanted.
    wanted: Arc<Mutex<Vec<String>>>,
    runs: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// The name and version that it gives from its next connection on.
    is: Arc<Mutex<String>>,
}

impl Stays {
    /// One that nobody has started yet. `is_it` looks at who answers.
    fn new(is_it: impl Fn() -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self::known(is_it, Arc::new(AtomicBool::new(true)))
    }

    /// One of this version.
    fn version(version: &str) -> Self {
        Self::being(version, || Ok(()), Arc::new(AtomicBool::new(true)))
    }

    /// One that is started only while launchd knows it.
    fn known(
        is_it: impl Fn() -> Result<(), String> + Send + Sync + 'static,
        known: Arc<AtomicBool>,
    ) -> Self {
        Self::being("0.3.0", is_it, known)
    }

    fn being(
        version: &str,
        is_it: impl Fn() -> Result<(), String> + Send + Sync + 'static,
        known: Arc<AtomicBool>,
    ) -> Self {
        let is = Arc::new(Mutex::new(format!("thirdhand={version}")));
        let registers = known.clone();
        let dir = tempfile::tempdir().unwrap();
        let callers = Arc::<Callers>::default();
        let at = dir.path().join("hand.sock");
        let wanted = Arc::<Mutex<Vec<String>>>::default();
        let runs = Arc::<Mutex<Option<tokio::task::JoinHandle<()>>>>::default();
        let starts = {
            let runtime = tokio::runtime::Handle::current();
            let (at, log) = (at.clone(), dir.path().join("log"));
            let (wanted, runs, is) = (wanted.clone(), runs.clone(), is.clone());
            move || {
                if !known.load(Ordering::Relaxed) {
                    return Err("launchd doesn't know it".into());
                }
                // As launchd does it: one that runs isn't started again.
                let mut runs = lock(&runs);
                if runs.is_some() {
                    return Ok(());
                }
                let _entered = runtime.enter();
                let listener = tokio::net::UnixListener::bind(&at).unwrap();
                let serves = serves(listener, log.clone(), wanted.clone(), is.clone());
                *runs = Some(runtime.spawn(serves));
                Ok(())
            }
        };
        let hand = thirdhand::Thirdhand::at(
            &at,
            starts,
            move || {
                registers.store(true, Ordering::Relaxed);
                Ok(())
            },
            move |_| is_it(),
        );
        let tools = open_with(dir.path(), &callers, Some(hand));
        let world = World {
            tools,
            callers,
            dir,
        };
        world.tools.set_computer(Trust::Full);
        let runs_it = Runs::Server {
            command: thirdhand::PROGRAM.into(),
            args: vec!["mcp".into()],
            env: Default::default(),
            folder: None,
        };
        let hand = OwnTool::new("fake", runs_it);
        let saved = world.tools.save(hand, Secrets::new(), None, None, true);
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
        Self {
            world,
            wanted,
            runs,
            is,
        }
    }

    /// Its process ends, and every connection with it.
    async fn ends(&self) {
        let _ = std::fs::remove_file(self.world.dir.path().join("hand.sock"));
        let runs = lock(&self.runs).take().unwrap();
        runs.abort();
        let _ = runs.await;
    }
}

async fn serves(
    listener: tokio::net::UnixListener,
    log: PathBuf,
    wanted: Arc<Mutex<Vec<String>>>,
    is: Arc<Mutex<String>>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    // Dropped with this, they end.
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((mut socket, _)) = listener.accept().await {
        let (log, wanted, is) = (log.clone(), wanted.clone(), is.clone());
        connections.spawn(async move {
            let mut line = Vec::new();
            while let Ok(byte) = socket.read_u8().await
                && byte != b'\n'
            {
                line.push(byte);
            }
            if line.is_empty() {
                return;
            }
            let hello: Value = serde_json::from_slice(&line).unwrap();
            assert_eq!(hello["thirdhand"], 1);
            let want = hello["want"].as_str().unwrap().to_owned();
            assert_eq!(want, "mcp");
            lock(&wanted).push(want);
            let answer = b"{\"ok\":true,\"text\":\"\"}\n";
            socket.write_all(answer).await.unwrap();
            let is = format!("--is={}", lock(&is));
            let mut serves = tokio::process::Command::new("python3")
                .args(["-u", FAKE, "--speaks", "new", "--computer", &is, "--log"])
                .arg(log)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (mut input, mut output) =
                (serves.stdin.take().unwrap(), serves.stdout.take().unwrap());
            let (mut from, mut to) = socket.split();
            tokio::select! {
                _ = tokio::io::copy(&mut from, &mut input) => {}
                _ = tokio::io::copy(&mut output, &mut to) => {}
            }
        });
    }
}

#[tokio::test]
async fn given_thirdhand_should_join_its_process_and_start_it_when_none_answers() {
    let hand = Stays::new(|| Ok(()));
    let (got, result, asked) = with_the_person(&hand.world, json!({}), &[PersonAnswer::Once]).await;
    assert_eq!(got[0]["action"], "accept", "{result}");
    assert_eq!(asked[0].says, "Send it?");
    // It is told whose rules count.
    let told = echoed(&hand.world.call("echo", json!({})).await);
    assert_eq!(told["caller"]["layers"][0]["level"], "full", "{told}");
    let same = echoed(&hand.world.call("echo", json!({})).await);
    assert_eq!(same["pid"], told["pid"]);
    // The look at what it offers, that saving began, may still be under way.
    until("nothing starts", || {
        let copies = lock(&hand.world.tools.copies);
        copies
            .values()
            .all(|copy| !matches!(&*lock(&copy.now), Now::Starts))
    })
    .await;
    // One that began again is joined by the next call.
    hand.ends().await;
    until("the daemon knows that it ended", || {
        let copies = lock(&hand.world.tools.copies);
        copies.values().all(|copy| match &*lock(&copy.now) {
            Now::Runs(server) => server.upgrade().is_none_or(|it| it.has_ended()),
            _ => true,
        })
    })
    .await;
    let again = echoed(&hand.world.call("echo", json!({})).await);
    assert_ne!(again["pid"], told["pid"]);
}

/// The one that is joined is held to the same version as one that is started.
#[tokio::test]
async fn given_an_older_thirdhand_that_is_joined_should_call_nothing_until_it_is_updated() {
    let hand = Stays::version("0.2.0");
    let refused = hand.world.call("echo", json!({})).await;
    assert_eq!(refused["isError"], true);
    let why = "PurePoint works with 0.3.0 and newer, and this one is 0.2.0";
    assert!(said(&refused).contains(why), "{refused}");
    // It was the one that is joined that said so.
    assert!(!lock(&hand.wanted).is_empty());
    let log = hand.world.log();
    assert!(!log.iter().any(|it| it.starts_with("tools/call")));

    // The person updates it, and changes nothing here but to try it again:
    // what didn't start is left alone for a while.
    *lock(&hand.is) = "thirdhand=0.3.0".into();
    hand.ends().await;
    let Response::OwnTool { tool } = hand.world.tools.try_out("fake").await else {
        panic!("it isn't there any more")
    };
    assert_eq!(tool.problem, None);
    let told = echoed(&hand.world.call("echo", json!({})).await);
    assert!(told["pid"].is_i64(), "{told}");
}

/// It may keep a yes for as long as a connection lasts.
#[tokio::test]
async fn given_two_agents_should_join_thirdhand_once_for_each() {
    let hand = Stays::new(|| Ok(()));
    let echo = |chat: &str| OwnToolCall {
        chat: chat.into(),
        ..call("echo", json!({}))
    };
    let mut pids = Vec::new();
    for id in ["ag-1", "ag-2", "ag-1"] {
        let result = hand.world.call_as(&agent(id), echo(id)).await;
        pids.push(echoed(&result)["pid"].as_i64().unwrap());
    }
    assert_eq!(pids[0], pids[2]);
    assert_ne!(pids[0], pids[1]);
}

#[tokio::test]
async fn given_another_program_in_its_place_should_tell_it_nothing() {
    let hand = Stays::new(|| Err("it has another signature".into()));
    let result = hand.world.call("echo", json!({})).await;
    assert_eq!(result["isError"], true);
    assert!(said(&result).contains("another signature"), "{result}");
    assert!(lock(&hand.wanted).is_empty());
}

#[tokio::test]
async fn given_a_thirdhand_that_ends_while_the_person_is_asked_should_withdraw_the_question() {
    let hand = Stays::new(|| Ok(()));
    let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
    let agent = agent("ag-1");
    let ask = call("only_the_person", json!({}));
    let calls = hand.world.call_with(&agent, ask, &person);
    let ends = async {
        let mut ask = asked.recv().await.unwrap();
        hand.ends().await;
        ask.answer.closed().await;
    };
    let both = async { tokio::join!(calls, ends).0 };
    let result = tokio::time::timeout(Duration::from_secs(20), both).await;
    assert_eq!(result.unwrap()["isError"], true);
    assert!(!hand.world.log().iter().any(|it| it.starts_with("got ")));
}

#[test]
fn given_an_entry_should_join_thirdhand_only_where_it_is_the_one_here() {
    let runs = |command: &str, args: &[&str]| {
        let args = args.iter().map(|it| it.to_string()).collect();
        let (env, folder) = Default::default();
        thirdhand::is_it(&OwnTool::new(
            "hand",
            Runs::Server {
                command: command.into(),
                args,
                env,
                folder,
            },
        ))
    };
    assert!(runs(thirdhand::PROGRAM, &["mcp"]));
    assert!(!runs(thirdhand::PROGRAM, &["mcp", "--more"]));
    // One the person built, or found by its name alone, stays as they set it.
    assert!(!runs(
        "/src/thirdhand.app/Contents/MacOS/thirdhand",
        &["mcp"]
    ));
    assert!(!runs("thirdhand", &["mcp"]));
    // On another computer.
    assert!(!runs("ssh", &["laptop", "thirdhand", "mcp"]));
}

/// Nothing is started, and nothing is looked for elsewhere.
#[tokio::test]
async fn given_no_thirdhand_in_applications_should_say_that_it_is_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    let hand = thirdhand::Thirdhand::at(
        &dir.path().join("hand.sock"),
        || panic!("it was started"),
        || panic!("it was mended"),
        |_| panic!("nobody was joined"),
    );
    let why = hand.missing().join().await.unwrap_err();
    assert!(why.starts_with("it isn't installed: there is no "), "{why}");
}

/// As after an update that was cut off, with nobody at the computer.
#[tokio::test]
async fn given_a_thirdhand_that_launchd_does_not_know_should_have_it_registered() {
    let known = Arc::new(AtomicBool::new(false));
    let hand = Stays::known(|| Ok(()), known.clone());
    let told = echoed(&hand.world.call("echo", json!({})).await);
    assert!(told["pid"].is_i64(), "{told}");
    assert!(known.load(Ordering::Relaxed));
}

/// What people have today: nothing of the new way touches it.
#[tokio::test]
async fn given_a_thirdhand_from_elsewhere_should_run_it_as_any_tool() {
    use std::os::unix::fs::PermissionsExt as _;
    let hand = Stays::new(|| panic!("nobody was joined"));
    let world = &hand.world;
    let program = world.dir.path().join("thirdhand");
    let log = world.dir.path().join("log");
    let runs = format!(
        "#!/bin/sh\n[ \"$1\" = mcp ] && exec python3 -u '{FAKE}' --speaks old --log '{}'\n",
        log.display()
    );
    std::fs::write(&program, runs).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runs = Runs::Server {
        command: program.display().to_string(),
        args: vec!["mcp".into()],
        env: Default::default(),
        folder: None,
    };
    let saved = OwnTool::new("mine", runs);
    let saved = world.tools.save(saved, Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    world.tools.try_out("mine").await;
    let mut pids = Vec::new();
    for id in ["ag-1", "ag-2"] {
        let echo = OwnToolCall {
            chat: id.into(),
            entry: "mine".into(),
            ..call("echo", json!({}))
        };
        pids.push(echoed(&world.call_as(&agent(id), echo).await)["pid"].clone());
    }
    // One for all, as it was.
    assert_eq!(pids[0], pids[1]);
    assert!(lock(&hand.wanted).is_empty());
}

/// The person may still be at it, and a chat isn't filled with it.
#[tokio::test]
async fn given_windows_should_give_them_time_and_tell_of_so_many() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    let mut tool = uses_the_computer(&world, "new");
    tool.time_limit = Some(1);
    world.save(tool);
    let mut heard = Vec::new();
    let mut report = |update: Update| heard.extend(update.window);
    let (caller, nobody, here) = (agent("ag-1"), nobody(), Calling::default());
    let arguments = json!({"windows": 20, "waits": 2, "seconds": 4_000_000_000_u32});
    let asks = call("in_its_window", arguments);
    let done = world.tools.call(&caller, asks, &mut report, &nobody, &here);
    let Response::OwnToolResult { result } = done.await else {
        panic!("no result");
    };
    assert_eq!(said(&result), "no");
    assert!((1..=16).contains(&heard.len()), "{}", heard.len());
    assert!(heard.iter().all(|it| it.seconds == 600));
}

/// Its answer has the question, so the request itself is over by then.
#[tokio::test]
async fn given_an_agent_stopped_while_the_person_is_asked_should_tell_the_server() {
    for speaks in ["new", "old"] {
        let world = World::new();
        world.save(world.tool(speaks));
        let (person, mut asked) = tokio::sync::mpsc::channel::<person::Ask>(1);
        let agent = agent("ag-1");
        let calls = world.call_with(&agent, call("only_the_person", json!({})), &person);
        let mut ask = tokio::select! {
            ask = asked.recv() => ask.unwrap(),
            ended = calls => panic!("{speaks}: {ended}"),
        };
        // The call went with that, as when who made it hangs up.
        ask.answer.closed().await;
        world.logged("cancelled only_the_person").await;
        // One from before 2026-07-28 may hear a no first.
        let log = world.log();
        let mut got = log.iter().filter(|line| line.starts_with("got "));
        assert!(got.all(|line| line.contains("cancel")), "{log:?}");
    }
}

#[tokio::test]
async fn given_an_answer_should_not_tell_the_server_that_nobody_waits() {
    let world = World::new();
    world.save(world.tool("new"));
    let (got, _, _) = with_the_person(&world, json!({}), &[PersonAnswer::Once]).await;
    assert_eq!(got[0]["action"], "accept");
    // What it was told before this, it has by then.
    world.call("echo", json!({})).await;
    assert!(!world.log().iter().any(|it| it.starts_with("cancelled")));
}

/// One agent's yes for its job would else be everyone's.
#[tokio::test]
async fn given_a_tool_that_uses_the_apps_should_give_each_agent_its_own() {
    let world = World::new();
    world.tools.set_computer(Trust::Full);
    let tool = uses_the_computer(&world, "new");
    assert!(!tool.per_chat, "as it is unless the person chooses it");
    world.save(tool);
    // By then it has said that it uses them.
    world.tools.try_out("fake").await;
    let mut pids = Vec::new();
    for id in ["ag-1", "ag-2", "ag-1"] {
        let echo = OwnToolCall {
            chat: id.into(),
            ..call("echo", json!({}))
        };
        let result = world.call_as(&agent(id), echo).await;
        pids.push(echoed(&result)["pid"].as_i64().unwrap());
    }
    assert_ne!(pids[0], pids[1]);
    assert_eq!(pids[0], pids[2]);
}

/// Only a tool that uses the apps has a window that the chat tells of.
#[tokio::test]
async fn given_a_tool_that_asks_in_its_own_window_should_say_why_at_once() {
    let window = Window {
        why: "PurePoint's app hasn't introduced it yet".into(),
        seconds: 60,
    };
    for speaks in ["new", "old"] {
        for shown in [Some(window.clone()), None] {
            let world = World::new();
            world.tools.set_computer(Trust::Full);
            world.save(match shown {
                Some(_) => uses_the_computer(&world, speaks),
                None => world.tool(speaks),
            });
            let mut heard = Vec::new();
            let mut report = |update: Update| heard.push(update.window);
            let (caller, nobody) = (agent("ag-1"), nobody());
            let here = Calling::default();
            let asks = call("in_its_window", json!({}));
            let done = world.tools.call(&caller, asks, &mut report, &nobody, &here);
            assert!(matches!(done.await, Response::OwnToolResult { .. }));
            assert_eq!(heard, [shown], "{speaks}");
        }
    }
}

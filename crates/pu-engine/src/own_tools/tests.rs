#![cfg(unix)]

use std::time::Duration;

use pu_core::protocol::own_tools::Secrets;
use pu_core::protocol::{OwnTool, OwnToolCall, OwnToolInfo, OwnToolState, Response, Runs, Secret};
use serde_json::{Value, json};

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
        let saved = self.tools.save(tool, secrets(), None, None);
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
        match self.tools.call(caller, call, &mut |_| {}, person).await {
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
    let env = Arc::new(tokio::sync::OnceCell::new());
    let path = std::env::var("PATH").unwrap();
    let ours = [("PATH", path.as_str()), ("PU_AGENT_ID", "ag-daemon")];
    env.set(ours.map(|(k, v)| (k.to_owned(), v.to_owned())).to_vec())
        .unwrap();
    OwnTools::new(Some(dir.join("kept")), callers.clone(), env, dir.to_owned())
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
    serde_json::from_str(said(result)).unwrap()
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
        assert_eq!(answer["token"], "sesame-open");
        assert_eq!(answer["key"], "key-value");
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
    assert!(problem.contains("no settings [secret]"), "{problem}");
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
    world.tools.save(missing, Secrets::new(), None, None);
    let Response::OwnTool { tool } = world.tools.try_out("absent").await else {
        panic!()
    };
    assert!(tool.problem.unwrap().contains("isn't installed"));
    assert!(world.names().await.is_empty());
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
    let (agent, nobody) = (agent("ag-1"), nobody());
    let slow = world
        .tools
        .call(&agent, call("slow", json!({})), &mut report, &nobody);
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
        .save(changed, Secrets::new(), Some("fake"), None);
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
        .save(elsewhere(&world), Secrets::new(), Some("fake"), by());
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
        let told = world.tools.save(tool, given, Some("fake"), by());
        assert!(
            matches!(&told, Response::Error { code, .. } if code == "SECRET_KEPT"),
            "{told:?}"
        );
    }
    let mut explained = world.tool("new");
    explained.guide = Some("How to use it.".into());
    let told = world
        .tools
        .save(explained, Secrets::new(), Some("fake"), by());
    assert!(matches!(told, Response::OwnTool { .. }), "{told:?}");

    let given = world
        .tools
        .save(elsewhere(&world), secrets(), Some("fake"), by());
    assert!(matches!(given, Response::OwnTool { .. }));
    let person = world
        .tools
        .save(world.tool("new"), Secrets::new(), Some("fake"), None);
    assert!(matches!(person, Response::OwnTool { .. }));

    let listed = format!("{:?}", world.tools.list());
    assert!(!listed.contains("sesame-open"), "{listed}");
    let file = world.dir.path().join("kept/secrets.json");
    pu_core::private_fs::check_private(&file).unwrap();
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
    world.tools.save(tool, Secrets::new(), Some("fake"), None);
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
    /// A program that starts something that stays, and then does `next`.
    fn leaves(&self, next: &str) -> std::path::PathBuf {
        let pid = self.dir.path().join("pid");
        let script = STAYS.replace("PID", &pid.display().to_string());
        let runs = Runs::Program {
            command: "/bin/sh".into(),
            args: ["-c".to_owned(), format!("{script}; {next}")].into(),
            env: Default::default(),
        };
        let tool = OwnTool::new("fake", runs);
        self.tools.save(tool, Secrets::new(), None, None);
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
    let pid = world.leaves("echo done");
    let answer = world.call("run", json!({})).await;
    assert_eq!(said(&answer), "done\n");
    assert_eq!(answer["isError"], false);
    let pid = pid_in(&pid).await;
    until("what it left ends", || !lives(pid)).await;
}

#[tokio::test]
async fn given_a_daemon_that_ends_should_end_programs_and_start_nothing() {
    let world = World::new();
    let pid = world.leaves("echo begun; wait");
    let tools = world.tools.clone();
    let running = tokio::spawn(async move {
        let caller = agent("ag-1");
        tools
            .call(&caller, call("run", json!({})), &mut |_| {}, &nobody())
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
    caller.access = Arc::new(role.within("held", &pu_core::roles::Access::full()));
    let Response::OwnToolCatalog { sets, .. } = world.tools.catalog(&held, None, &[]).await else {
        panic!()
    };
    assert_eq!(sets[0].tools.len(), 1);
    let refused = world
        .tools
        .call(&held, call("slow", json!({})), &mut |_| {}, &nobody())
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
    peer.within.access = Arc::new(role.within("held", &pu_core::roles::Access::full()));
    let Response::OwnToolCatalog { sets, .. } = world.tools.catalog(&from, None, &[]).await else {
        panic!()
    };
    let named: Vec<_> = sets[0].tools.iter().map(|it| &it["name"]).collect();
    assert_eq!(named, ["echo"]);
    let refused = world
        .tools
        .call(&from, call("slow", json!({})), &mut |_| {}, &nobody())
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
        let saved = world
            .tools
            .save(at(&web, "mcp", &["X-Key"]), Secrets::new(), None, None);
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
                .save(at(&web, path, &["X-Key"]), key(), Some("fake"), None);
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
            .save(at(&web, "mcp", &["X-Key"]), key(), Some("fake"), None);
        drop(web);
        let gone = world.info().await.problem.unwrap();
        assert!(gone.contains("can't be reached"), "{gone}");
        assert!(gone.to_lowercase().contains("refused"), "{gone}");
        assert!(!gone.contains("rmcp"), "{gone}");
    }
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
        let saved = world.tools.save(tool, Secrets::new(), change, None);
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
        .save(at(&web, "mcp", &[]), Secrets::new(), None, None);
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
    let saved = tools.save(world.tool("new"), secrets(), None, None);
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
    let saved = world.tools.save(world.tool("fake"), secrets(), None, None);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    let path = world.dir.path().join("kept/secrets.json");
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, "{ \"sesame-open").unwrap();

    let tools = open(world.dir.path(), &world.callers);
    for told in [
        tools.list(),
        tools.save(world.tool("other"), Secrets::new(), None, None),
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
                "10 minutes",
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
        assert!(!world.log().iter().any(|line| line.starts_with("got ")));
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
    // One that never has enough is ended.
    let often = json!({"says": vec!["Again?"; 40]});
    let (_, result, asked) = with_the_person(&world, often, &[PersonAnswer::Once; 16]).await;
    assert_eq!(asked.len(), 16);
    assert_eq!(result["isError"], true, "{result}");
}

use pu_core::mesh::machine_address::Target;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

use serde_json::json;

use super::*;

fn machine(name: &str, local: bool) -> Machine {
    let socket = Path::new("unused");
    Machine {
        member_id: Some(format!("m-{name}")),
        name: name.into(),
        local,
        daemon: crate::Route::new(socket, Target::Local).daemon(),
    }
}

fn set(entry: &str, bound: bool, tools: &[&str]) -> OwnToolset {
    OwnToolset {
        entry: entry.into(),
        same: format!("same-{entry}"),
        bound,
        has_guide: false,
        tools: tools
            .iter()
            .map(|name| json!({"name": name, "description": "Does it.", "inputSchema": {"type": "object"}}))
            .collect(),
    }
}

/// What a chat on the first of `machines` has, as `name machine`.
fn names(machines: Vec<(&str, Vec<OwnToolset>)>, has: &[&str], hub: &str) -> Vec<String> {
    let followed: Vec<_> = machines
        .into_iter()
        .enumerate()
        .map(|(index, (name, sets))| Followed {
            machine: machine(name, index == 0),
            says: Some(Catalog {
                sets,
                has: match index {
                    0 => has.iter().map(ToString::to_string).collect(),
                    _ => Vec::new(),
                },
            }),
            _task: Task(tokio::spawn(async {})),
        })
        .collect();
    let offers = offers(&followed, Some(&format!("m-{hub}")));
    let line = |it: &Offer| format!("{} {}", it.tool.name, it.machine.name);
    offers.iter().map(line).collect()
}

#[tokio::test]
async fn given_an_entry_on_several_machines_should_have_it_once_and_the_nearest() {
    let on = |entry| vec![set(entry, false, &["a"])];
    let both = |x, y| on(x).into_iter().chain(on(y)).collect();
    let machines = vec![
        ("here", on("notes")),
        ("alpha", both("db", "notes")),
        ("hub", both("db", "Notes")),
    ];
    assert_eq!(names(machines, &[], "hub"), ["db__a hub", "notes__a here"]);
}

/// The simulator on another Mac is another simulator.
#[tokio::test]
async fn given_a_bound_entry_should_name_each_other_machine() {
    let on = || vec![set("phone", true, &["tap"])];
    let machines = vec![("here", on()), ("My_Mac.local", on())];
    let expected = ["phone-on-My-Mac-local__tap My_Mac.local", "phone__tap here"];
    assert_eq!(names(machines, &[], ""), expected);
}

/// Its harness has the same server, whatever either calls it and wherever the
/// entry is.
#[tokio::test]
async fn given_what_the_harness_has_should_leave_it_out_from_every_machine() {
    let machines = vec![
        ("here", vec![set("linear", false, &["a"])]),
        (
            "hub",
            vec![set("linear", false, &["a"]), set("notes", false, &["a"])],
        ),
    ];
    let has = ["same-linear"];
    assert_eq!(names(machines, &has, "hub"), ["notes__a hub"]);
}

/// Codex and OpenAI's models take 64 characters of `[A-Za-z0-9_-]`.
#[test]
fn given_any_name_should_make_one_that_every_harness_takes() {
    let longest = "e".repeat(32);
    let cases = [
        ("linear", "create_issue"),
        ("linear", "issues/create"),
        ("linear", "issues.create"),
        ("linear", "suche_nach_größe"),
        ("linear", &"x".repeat(200)),
        (&longest, "a"),
        (&longest, &"y".repeat(60)),
        (&*format!("{longest}-on-{longest}"), "a"),
        ("linear", "__a__"),
    ];
    let mut seen = HashSet::new();
    for (entry, tool) in cases {
        let name = name(entry, tool);
        assert!(name.len() <= LONGEST_NAME, "{name}");
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        assert!(
            name.chars().all(plain) && name.contains(SEPARATOR),
            "{name}"
        );
        assert!(seen.insert(name.clone()), "{name} twice");
    }
    assert_eq!(name("linear", "create_issue"), "linear__create_issue");
}

/// A daemon that answers each request by `answer`, a line for each value.
/// None of them: it never does. It hears `hung_up` when a connection ends.
fn daemon(
    answer: impl Fn(&Value) -> Vec<Value> + Send + Sync + 'static,
) -> (tempfile::TempDir, OwnTools) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
    let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    if request["type"] == "identify" {
                        continue;
                    }
                    for line in answer(&request) {
                        let line = format!("{line}\n");
                        let _ = writer.write_all(line.as_bytes()).await;
                    }
                }
                answer(&json!({"type": "hung_up"}));
            });
        }
    });
    let tools = OwnTools::new(socket, dir.path());
    (dir, tools)
}

fn catalog(revision: &str, sets: &[OwnToolset]) -> Vec<Value> {
    vec![json!({"type": "own_tool_catalog", "revision": revision, "sets": sets})]
}

fn call(name: &str) -> Call {
    Call {
        name: name.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn given_a_call_should_pass_on_progress_the_answer_and_where_it_works() {
    let (dir, tools) = daemon(|request| match request["type"].as_str().unwrap() {
        "own_tool_catalog" if request["after"].is_null() => {
            catalog("1", &[set("db", false, &["issues/query"])])
        }
        "own_tool_call" => vec![
            json!({"type": "own_tool_progress", "progress": 1.0, "message": "half"}),
            json!({"type": "own_tool_result", "result": {
                "content": [], "structuredContent": request["call"]}}),
        ],
        _ => Vec::new(),
    });
    let listed = tools.tools(&Caller::default()).await.unwrap();
    let name = listed[0].name.to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let answer = tools
        .call(Call {
            progress: Progress::to(move |update| lock(&record).push(update.message)),
            can_ask: true,
            ..call(&name)
        })
        .await
        .unwrap();
    let CallToolResponse::Complete(result) = answer else {
        panic!("{answer:?}");
    };
    let sent = result.structured_content.unwrap();
    assert_eq!(sent["entry"], "db");
    assert_eq!(sent["tool"], "issues/query", "by the server's own name");
    assert_eq!(sent["can_ask"], true);
    assert_eq!(sent["folder"], json!(dir.path()));
    assert_eq!(*lock(&seen), [Some("half".to_owned())]);
    assert!(tools.call(call("db__nothing")).await.is_err());
}

/// Its question to the person goes then, and a later yes does nothing.
#[tokio::test]
async fn given_a_call_that_the_agent_ends_should_hang_up_on_the_daemon() {
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (_dir, tools) = daemon(move |request| {
        let what = request["type"].as_str().unwrap();
        let _ = tell.send(what.to_owned());
        match what {
            "own_tool_catalog" if request["after"].is_null() => {
                catalog("1", &[set("db", false, &["query"])])
            }
            _ => Vec::new(),
        }
    });
    let name = tools.tools(&Caller::default()).await.unwrap()[0]
        .name
        .to_string();
    let called = tokio::spawn(async move { tools.call(call(&name)).await });
    let mut until = async |what: &str| {
        let comes = async { while heard.recv().await.is_some_and(|it| it != what) {} };
        let comes = tokio::time::timeout(std::time::Duration::from_secs(5), comes);
        comes.await.unwrap_or_else(|_| panic!("no {what}"));
    };
    until("own_tool_call").await;
    called.abort();
    until("hung_up").await;
}

/// A call may have been done when its answer is lost, so it is made once.
#[tokio::test]
async fn given_a_lost_answer_should_say_that_it_may_be_done() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let (_dir, tools) = daemon(move |request| match request["type"].as_str().unwrap() {
        "own_tool_catalog" if request["after"].is_null() => {
            catalog("1", &[set("db", false, &["query"])])
        }
        "own_tool_call" => {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            vec![json!({"type": "error", "code": "ANSWER_LOST", "message": "lost"})]
        }
        _ => Vec::new(),
    });
    let answer = tools.call(call("db__query")).await.unwrap();
    let said = format!("{answer:?}");
    assert!(
        said.contains("ANSWER_LOST") && said.contains("may have been done"),
        "{said}"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[tokio::test]
async fn given_a_new_tool_should_tell_of_it_and_have_it() {
    let (_dir, tools) = daemon(|request| match request["after"].as_str() {
        None => catalog("1", &[]),
        Some("1") => catalog("2", &[set("db", false, &["query"])]),
        _ => Vec::new(),
    });
    let mut changes = tools.changes().unwrap();
    let caller = Caller::default();
    assert!(tools.tools(&caller).await.unwrap().is_empty());
    let told = tokio::time::timeout(Duration::from_secs(10), changes.changed()).await;
    told.unwrap().unwrap();
    assert_eq!(tools.tools(&caller).await.unwrap()[0].name, "db__query");
}

/// A daemon that is away for a moment takes no tools from a chat, and one
/// that never answers holds none up for long.
#[tokio::test]
async fn given_a_silent_daemon_should_have_none_and_not_wait_for_ever() {
    let (_dir, tools) = daemon(|_| Vec::new());
    let listed = tokio::time::timeout(FIRST * 2, tools.offers()).await;
    assert!(listed.unwrap().is_empty());
}

/// One that is too old to know of tools says so at once: nobody waits for it.
#[tokio::test]
async fn given_an_older_daemon_should_have_none_at_once() {
    let (_dir, tools) = daemon(|_| {
        vec![json!({"type": "error", "code": "PARSE_ERROR", "message": "unknown variant"})]
    });
    lock(&tools.0.known).looked = true;
    let machine = Machine {
        daemon: crate::client::Daemon::new(&tools.0.socket, None),
        ..machine("old", false)
    };
    tools.0.these(vec![machine], None);
    let started = std::time::Instant::now();
    let mut heard = tools.0.heard.subscribe();
    while lock(&tools.0.known).machines[0].says.is_none() {
        let next = tokio::time::timeout(FIRST, heard.changed()).await;
        next.expect("an answer").unwrap();
    }
    assert!(started.elapsed() < FIRST_OF_OTHERS);
    assert!(lock(&tools.0.known).offers.is_empty());
}

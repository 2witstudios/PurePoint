//! Questions that a phone answers with a signature (HAND-5.3), over real
//! sockets, with the worked example of thirdhand's contract.

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;

use super::*;
use crate::own_tools::signed::example::{ID, KEY, KEY_ID, Q, SIGNATURE};

/// The tool as thirdhand is on Windows: it says that it uses the apps.
fn give_thirdhand(daemon: &Daemon) -> std::path::PathBuf {
    give_thirdhand_as(daemon, |_| {})
}

fn give_thirdhand_as(daemon: &Daemon, change: impl FnOnce(&mut OwnTool)) -> std::path::PathBuf {
    give_thirdhand_to(&daemon.engine, daemon.dir.path(), change)
}

fn give_thirdhand_to(
    engine: &Engine,
    dir: &std::path::Path,
    change: impl FnOnce(&mut OwnTool),
) -> std::path::PathBuf {
    let log = dir.join("hand.log");
    let log_at = log.to_string_lossy().into_owned();
    let args = [
        "-u",
        FAKE,
        "--speaks",
        "new",
        "--computer",
        "--log",
        &log_at,
    ];
    let runs = Runs::Server {
        command: "python3".into(),
        args: args.map(String::from).into(),
        env: Default::default(),
        folder: None,
    };
    let mut tool = OwnTool::new("hand", runs);
    change(&mut tool);
    let saved = (engine.own_tools()).save(tool, Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    let full = pu_core::roles::Trust::Full;
    engine.own_tools().set_computer(full);
    log
}

fn asks_for_a_phone(more: Value) -> Request {
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    let mut arguments = json!({"question": BASE64.encode(Q), "keys": [KEY_ID], "id": ID});
    let fields = arguments.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    call.tool = "signed".into();
    call.arguments = fields.clone();
    Request::OwnToolCall { call }
}

fn signs(agent_id: &str, request_id: &str, signature: &str) -> Request {
    Request::ConversationSign {
        agent_id: agent_id.into(),
        request_id: request_id.into(),
        allow: "once".into(),
        key: KEY.into(),
        signature: signature.into(),
    }
}

/// A chat whose agent calls the tool, with `more` beside the example.
async fn asked(daemon: &Daemon, more: Value) -> (String, Client, RuntimeRequest) {
    let id = chat(&daemon.engine, daemon.dir.path(), "").await;
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(&daemon.engine, RUN, &id)))
        .await;
    calling.say(&asks_for_a_phone(more)).await;
    let asked = question(&daemon.engine, &id).await;
    (id, calling, asked)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_question_for_a_phone_should_take_its_signature_alone() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    // It answers none of these.
    daemon.engine.own_tools().set_never_ask(true, None);
    let (id, mut calling, asked) = asked(&daemon, json!({})).await;
    assert!(pu_core::conversation::is_person_signed(&asked.id));
    assert_eq!(options(&asked), ["no"]);
    let held = format!(
        "{:?}",
        daemon.engine.chat(&id).await.unwrap().snapshot().await
    );
    for part in ["Tidy up", "Release notes", BASE64.encode(Q).as_str()] {
        assert!(!held.contains(part), "{part}: {held}");
    }

    let fetch = Request::ConversationSigned {
        agent_id: id.clone(),
        request_id: asked.id.clone(),
    };
    let shown = daemon.ask(&fetch).await;
    let Response::ConversationSigned {
        question,
        keys,
        entry,
        machine,
    } = shown
    else {
        panic!("{shown:?}");
    };
    assert_eq!(BASE64.decode(question).unwrap(), Q.as_bytes());
    assert_eq!((keys, &*entry), (vec![KEY_ID.to_owned()], "hand"));
    assert_eq!(machine, daemon.engine.machine_name(None));

    // A yes without a signature, a wrong one, and an agent that has the right
    // one: the question stays.
    let once = daemon.ask(&answers(&id, &asked.id, "once")).await;
    assert_eq!(code(&once), "INVALID_STATE");
    let wrong = SIGNATURE.replacen('r', "s", 1);
    let wrong = daemon.ask(&signs(&id, &asked.id, &wrong)).await;
    assert_eq!(code(&wrong), "INVALID_STATE");
    let right = signs(&id, &asked.id, SIGNATURE);
    let mut agent = daemon.dial().await;
    agent
        .say(&with_credential(run_of(&daemon.engine, FRIENDS_RUN, &id)))
        .await;
    assert_eq!(code(&agent.ask(&right).await), PERSON_ONLY);
    let session = daemon.engine.chat(&id).await.unwrap();
    let still = session.snapshot().await;
    assert_eq!(still.requests, std::slice::from_ref(&asked));

    let said = daemon.ask(&right).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    let signed = json!({"key": KEY_ID, "signature": SIGNATURE});
    let yes = json!({
        "action": "accept",
        "content": {"allow": "once"},
        "_meta": {"dev.thirdhand/signed": signed},
    });
    assert_eq!(got(&mut calling).await, yes);
    let after = until(&daemon.engine, &id, |it| says(it, "sent from your phone")).await;
    assert!(after.requests.is_empty());
    assert_eq!(code(&daemon.ask(&right).await), "NOT_FOUND");
    assert!(std::fs::read_to_string(log).unwrap().contains("signs True"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_no_should_decline_it_in_nobodys_name() {
    let daemon = Daemon::start().await;
    give_thirdhand(&daemon);
    let (id, mut calling, asked) = asked(&daemon, json!({})).await;
    let said = daemon.ask(&answers(&id, &asked.id, "no")).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut calling).await, json!({"action": "decline"}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_word_that_it_is_over_should_say_why_and_fetch_what_came_of_it() {
    let daemon = Daemon::start().await;
    give_thirdhand(&daemon);
    for (how, says_so) in [
        ("window", "answered on that computer"),
        ("time", "Nobody answered in 10 minutes"),
        ("stopped", "Agents were stopped"),
        ("locked", "was locked"),
    ] {
        let (id, mut calling, asked) = asked(&daemon, json!({"how": how})).await;
        let ended = json!({"action": "cancel", "_meta": {"dev.thirdhand/ended": ID}});
        assert_eq!(got(&mut calling).await, ended, "{how}");
        let after = until(&daemon.engine, &id, |it| says(it, says_so)).await;
        assert!(after.requests.is_empty(), "{how}");
        let late = daemon.ask(&signs(&id, &asked.id, SIGNATURE)).await;
        assert_eq!(code(&late), "NOT_FOUND", "{how}");
    }
}

/// An agent on one machine that uses the apps of another, which the person
/// confirmed nowhere: the signature is what counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_tool_on_another_machine_should_take_the_signature_from_here() {
    let there = MeshComputer::create();
    let here = MeshComputer::join(&there, "here");
    let (dir, dir_there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    give_thirdhand_to(&there.engine, dir_there.path(), |_| {});
    let mine = chat(&here.engine, dir.path(), "").await;
    let credential = run_of(&here.engine, RUN, &mine);
    let (path, _held) = socket_to(&there, &here).await;
    let calls = async |more: Value| {
        let mut calling = Client::dial(&path).await;
        calling.say(&with_credential(credential.clone())).await;
        calling.say(&asks_for_a_phone(more)).await;
        let asked = question(&here.engine, &mine).await;
        (calling, asked)
    };

    let (mut calling, asked) = calls(json!({})).await;
    let fetch = Request::ConversationSigned {
        agent_id: mine.clone(),
        request_id: asked.id.clone(),
    };
    let named = here.engine.machine_name(Some(&there.member_id));
    match here.engine.handle_request(fetch).await {
        Response::ConversationSigned {
            question, machine, ..
        } => {
            assert_eq!(BASE64.decode(question).unwrap(), Q.as_bytes());
            assert_eq!(machine, named);
        }
        other => panic!("{other:?}"),
    }
    // Whatever the agent sends after its call stays here.
    let forged = json!({"phone_question": ID, "said": "no"}).to_string() + "\n";
    calling.write.write_all(forged.as_bytes()).await.unwrap();
    let signed = signs(&mine, &asked.id, SIGNATURE);
    let said = here.engine.handle_request(signed).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    let yes = got(&mut calling).await;
    assert_eq!(yes["_meta"]["dev.thirdhand/signed"]["signature"], SIGNATURE);

    let (mut calling, asked) = calls(json!({})).await;
    let no = answers(&mine, &asked.id, "no");
    assert!(matches!(here.engine.handle_request(no).await, Response::Ok));
    assert_eq!(got(&mut calling).await, json!({"action": "decline"}));

    let (mut calling, _) = calls(json!({"how": "locked"})).await;
    let ended = json!({"action": "cancel", "_meta": {"dev.thirdhand/ended": ID}});
    assert_eq!(got(&mut calling).await, ended);
    until(&here.engine, &mine, |it| {
        it.requests.is_empty() && says(it, "was locked")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_phone_should_let_the_person_alone_connect_it() {
    let daemon = Daemon::start().await;
    give_thirdhand(&daemon);
    let connect = |entry: &str, key: &str, name: &str| Request::OwnToolPhoneConnect {
        entry: entry.into(),
        key: key.into(),
        name: name.into(),
    };
    let phones = Request::OwnToolPhones {
        entry: "hand".into(),
    };
    let said = daemon.ask(&connect("hand", KEY, "Another")).await;
    let Response::OwnToolPhone {
        connected: false,
        kept: false,
        why: Some(why),
    } = said
    else {
        panic!("{said:?}");
    };
    assert_eq!(why, "not-open");
    let said = daemon.ask(&connect("hand", KEY, "Mine")).await;
    assert!(
        matches!(
            said,
            Response::OwnToolPhone {
                connected: true,
                kept: false,
                why: None
            }
        ),
        "{said:?}"
    );
    let said = daemon.ask(&phones).await;
    let Response::OwnToolPhones { keys } = said else {
        panic!("{said:?}");
    };
    assert_eq!(keys, [KEY]);

    let id = chat(&daemon.engine, daemon.dir.path(), "").await;
    let mut agent = daemon.dial().await;
    agent
        .say(&with_credential(run_of(&daemon.engine, RUN, &id)))
        .await;
    for asked in [connect("hand", KEY, "Mine"), phones] {
        assert_eq!(code(&agent.ask(&asked).await), PERSON_ONLY);
    }
    let long = daemon.ask(&connect("hand", &"A".repeat(101), "Mine")).await;
    assert_eq!(code(&long), "INVALID_REQUEST");
    let none = daemon.ask(&connect("other", KEY, "Mine")).await;
    assert_eq!(code(&none), "TOOL_NOT_FOUND");
}

/// What the agent reads.
async fn told(calling: &mut Client) -> String {
    match calling.next().await {
        Some(Response::OwnToolResult { result }) => result["content"].to_string(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_question_that_ended_with_no_result_should_say_so_itself() {
    let daemon = Daemon::start().await;
    give_thirdhand(&daemon);
    let same =
        "Nothing was done at that step. The steps before it may have been done, so look first.";
    for (more, why) in [
        (
            json!({"how": "time", "refuses": "all"}),
            "The person was asked and didn't answer in time.",
        ),
        (
            json!({"how": "stopped", "refuses": "all"}),
            "Stopped by the person.",
        ),
        (
            json!({"how": "locked", "refuses": "all"}),
            "The computer was locked before the person answered.",
        ),
        (
            json!({"ends": true}),
            "thirdhand ended while its question waited.",
        ),
    ] {
        let (_, mut calling, _) = asked(&daemon, more).await;
        let said = told(&mut calling).await;
        assert!(said.contains(&format!("{why} {same}")), "{said}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_refused_answer_should_wait_until_the_question_is_over() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    let more = json!({"how": "window", "after": 2, "refuses": "yes"});
    let (id, mut calling, asked) = asked(&daemon, more).await;
    let said = daemon.ask(&signs(&id, &asked.id, SIGNATURE)).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    let ended = json!({"action": "cancel", "_meta": {"dev.thirdhand/ended": ID}});
    assert_eq!(got(&mut calling).await, ended);
    let log = std::fs::read_to_string(log).unwrap();
    assert_eq!(log.matches("said ").count(), 2, "{log}");
}

/// The tool says nothing of an answer that is wrong: it holds the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_answer_that_ends_nothing_should_not_count_the_time_until_the_end() {
    let daemon = Daemon::start().await;
    give_thirdhand_as(&daemon, |tool| tool.time_limit = Some(1));
    let more = json!({"how": "window", "after": 2.5, "holds": 2.8});
    let (id, mut calling, request) = asked(&daemon, more).await;
    let said = daemon.ask(&signs(&id, &request.id, SIGNATURE)).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut calling).await["action"], "accept");
    // From the end on, the step has its time and no more. `phone` says that
    // the answer was taken, and not that the step was done.
    for how in ["window", "phone"] {
        let more = json!({"how": how, "after": 1, "holds": 9});
        let (id, mut calling, request) = asked(&daemon, more).await;
        daemon.ask(&signs(&id, &request.id, SIGNATURE)).await;
        let began = std::time::Instant::now();
        let said = told(&mut calling).await;
        assert!(said.contains("stopped waiting"), "{how}: {said}");
        assert!(began.elapsed() < Duration::from_secs(5), "{how}: {began:?}");
    }
}

/// Its yes in the window waits only seconds for this.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_end_that_crossed_the_answer_should_say_once_that_it_heard() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    let count = |what: &str| {
        let log = std::fs::read_to_string(&log).unwrap();
        log.matches(what).count()
    };
    let (id, mut calling, request) = asked(&daemon, json!({"crosses": true})).await;
    daemon.ask(&signs(&id, &request.id, SIGNATURE)).await;
    let ended = json!({"action": "cancel", "_meta": {"dev.thirdhand/ended": ID}});
    assert_eq!(got(&mut calling).await, ended);
    assert_eq!(count("said "), 2);
    // One that refuses everything isn't asked for ever.
    let more = json!({"crosses": true, "refuses": "all"});
    let (id, mut calling, request) = asked(&daemon, more).await;
    daemon.ask(&signs(&id, &request.id, SIGNATURE)).await;
    let said = told(&mut calling).await;
    assert!(said.contains("refused the call"), "{said}");
    assert_eq!(count("said "), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_stops_after_a_refusal_should_name_the_request_that_asked() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    let read = || std::fs::read_to_string(&log).unwrap();
    let (id, calling, request) = asked(&daemon, json!({"refuses": "yes"})).await;
    daemon.ask(&signs(&id, &request.id, SIGNATURE)).await;
    until_so(|| read().contains("said ")).await;
    // The refusal is on its way.
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(calling);
    let first = read();
    let first = first
        .lines()
        .find_map(|line| line.strip_prefix("asked in "));
    let first = format!("withdrawn {}\n", first.unwrap());
    until_so(|| read().contains(&first)).await;
}

/// Before its first call nobody knows that it uses the apps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_tool_for_each_chat_should_reach_the_phone_with_its_first_call() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand_as(&daemon, |tool| tool.per_chat = true);
    let read = || std::fs::read_to_string(&log).unwrap();
    let (_, _calling, request) = asked(&daemon, json!({})).await;
    assert!(pu_core::conversation::is_person_signed(&request.id));
    // No connection of this chat is left that was told less. The other that
    // runs is nobody's: it said what the tool can do as it was saved.
    let runs = |pid: &str| {
        let mut kill = std::process::Command::new("kill");
        let kill = kill.args(["-0", pid]).stderr(std::process::Stdio::null());
        kill.status().unwrap().success()
    };
    until_so(|| {
        let log = read();
        let pids = log.lines().filter_map(|line| line.strip_prefix("start "));
        pids.filter(|pid| runs(pid)).count() == 2
    })
    .await;
}

/// The signature decides, and not whether PurePoint knows the phone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_phone_that_isnt_confirmed_should_take_its_signature() {
    let daemon = Daemon::start().await;
    give_thirdhand(&daemon);
    let mesh = crate::test_helpers::TestMesh::new();
    mesh.install(&daemon.engine);
    let mut phone = mesh.peer("phone", &["spawn"]);
    if let Principal::Peer(phone) = &mut phone {
        phone.within.person = true;
    }
    let (id, mut calling, request) = asked(&daemon, json!({})).await;
    let once = Decision {
        option_id: Some("once".into()),
        ..Decision::default()
    };
    let engine = &daemon.engine;
    let plain = (engine.handle_conversation_respond(&phone, &id, &request.id, &once)).await;
    assert!(matches!(plain, Response::Error { .. }), "{plain:?}");
    let signed = signs(&id, &request.id, SIGNATURE);
    let said = engine.handle_request_as(&phone, signed).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut calling).await["action"], "accept");
}

async fn until_so(is: impl Fn() -> bool) {
    for _ in 0..500 {
        if is() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_hangs_up_should_withdraw_it_and_tell_the_tool() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    let (id, calling, _) = asked(&daemon, json!({})).await;
    drop(calling);
    until(&daemon.engine, &id, |it| {
        it.requests.is_empty() && says(it, "ended before you answered")
    })
    .await;
    for _ in 0..200 {
        let log = std::fs::read_to_string(&log).unwrap();
        if log.contains("notifications/cancelled") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it wasn't told");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_question_that_cant_be_carried_should_ask_nobody() {
    let daemon = Daemon::start().await;
    let log = give_thirdhand(&daemon);
    let cancelled = |result: Value| {
        let said = result["content"].to_string();
        assert!(said.contains(r#"\"action\": \"cancel\""#), "{said}");
        assert!(!said.contains("Tidy up"), "{said}");
        said
    };
    let result = async |request: &Request, run: Option<&str>| {
        let mut calling = daemon.dial().await;
        if let Some(agent_id) = run {
            let credential = run_of(&daemon.engine, RUN, agent_id);
            calling.say(&with_credential(credential)).await;
        }
        calling.say(request).await;
        match calling.next().await {
            Some(Response::OwnToolResult { result }) => cancelled(result),
            other => panic!("{other:?}"),
        }
    };
    let id = chat(&daemon.engine, daemon.dir.path(), "").await;
    let said = result(&asks_for_a_phone(json!({"keys": []})), Some(&id)).await;
    assert!(said.contains("keys"), "the agent hears why: {said}");
    // Without a chat there is nobody to ask, and the tool isn't told otherwise.
    std::fs::write(&log, "").unwrap();
    result(&asks_for_a_phone(json!({})), None).await;
    let log = std::fs::read_to_string(log).unwrap();
    assert!(
        log.contains("signs False") && !log.contains("signs True"),
        "{log}"
    );
}

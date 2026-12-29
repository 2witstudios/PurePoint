//! Questions that only the person can answer, over real sockets (HAND-5.2):
//! an agent tries what it can to answer one itself.

use pu_core::conversation::{Decision, Event, ItemBody, RuntimeRequest, Snapshot};
use pu_core::protocol::own_tools::Secrets;
use pu_core::protocol::{
    Lasting, OwnTool, OwnToolCall, PersonAnswer, PersonAnswered, PersonQuestion, PlanText, Runs,
};
use pu_core::roles::{SaidOf, Who};
use serde_json::{Value, json};

use super::*;
use crate::roles::PERSON_ONLY;

const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mcp.py");
const FRIENDS_RUN: &str = "r-friend";

/// An agent's chat in a project of `engine`, in `dir`.
async fn chat(engine: &Engine, dir: &Path, prompt: &str) -> String {
    let root = pu_core::canon::canonicalize(dir).unwrap().join("chats");
    std::fs::create_dir_all(&root).unwrap();
    let project_root = root.to_string_lossy().into_owned();
    let init = Request::Init {
        project_root: project_root.clone(),
    };
    engine.handle_request(init).await;
    let script = dir.join("agent.sh");
    std::fs::write(&script, crate::chat::FAKE_ACP).unwrap();
    let config = format!(
        "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
        script.display()
    );
    std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
    let spawn = json!({
        "type": "spawn", "project_root": project_root, "prompt": prompt,
        "agent": "fake", "root": true,
    });
    match engine
        .handle_request(serde_json::from_value(spawn).unwrap())
        .await
    {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("{other:?}"),
    }
}

/// Give `engine` the tool that asks.
fn give_the_tool(engine: &Engine) {
    let runs = Runs::Server {
        command: "python3".into(),
        args: ["-u", FAKE, "--speaks", "new"].map(String::from).into(),
        env: Default::default(),
        folder: None,
    };
    let saved =
        engine
            .own_tools()
            .save(OwnTool::new("hand", runs), Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
}

fn run_of(engine: &Engine, run: &str, agent_id: &str) -> Credential {
    let subject = Subject {
        agent_id: agent_id.into(),
        project_root: "/work".into(),
        terminal: false,
        started_by: Vec::new(),
        access: Default::default(),
    };
    engine.callers().accepted(run, subject);
    engine.callers().credential(run).unwrap()
}

fn asks() -> Request {
    Request::OwnToolCall {
        call: OwnToolCall {
            entry: "hand".into(),
            tool: "only_the_person".into(),
            arguments: Default::default(),
            answers: None,
            state: None,
            can_ask: true,
            chat: "chat".into(),
            folder: None,
        },
    }
}

fn answers(agent_id: &str, request_id: &str, option: &str) -> Request {
    Request::ConversationRespond {
        agent_id: agent_id.into(),
        request_id: request_id.into(),
        decision: Decision {
            option_id: Some(option.into()),
            ..Decision::default()
        },
    }
}

async fn until(engine: &Engine, id: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let chat = engine.chat(id).await.unwrap();
    for _ in 0..500 {
        let snapshot = chat.snapshot().await;
        if done(&snapshot) {
            return snapshot;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {:?}", chat.snapshot().await);
}

fn open(snapshot: &Snapshot) -> Option<&RuntimeRequest> {
    let mut all = snapshot.requests.iter();
    all.find(|request| pu_core::conversation::is_person_only(&request.id))
}

async fn question(engine: &Engine, id: &str) -> RuntimeRequest {
    let snapshot = until(engine, id, |snapshot| open(snapshot).is_some()).await;
    open(&snapshot).unwrap().clone()
}

/// The details without the line that says when the question ends by itself,
/// which each has in the same place.
fn but_for_its_end(asked: &RuntimeRequest) -> String {
    let (first, rest) = asked.detail.split_once("\nOpen until: ").unwrap();
    let (ends, rest) = rest.split_at(rest.find('\n').unwrap_or(rest.len()));
    assert!(chrono::NaiveTime::parse_from_str(&ends[..5], "%H:%M").is_ok());
    assert_eq!(
        &ends[5..],
        ", for 10 minutes. No answer by then is a no",
        "{asked:?}"
    );
    format!("{first}{rest}")
}

fn says(snapshot: &Snapshot, what: &str) -> bool {
    snapshot
        .items
        .iter()
        .any(|item| matches!(&item.body, ItemBody::Notice { text, .. } if text.contains(what)))
}

/// What the server got, from its result.
async fn got(client: &mut Client) -> Value {
    match client.next().await {
        Some(Response::OwnToolResult { result }) => {
            let last = result["content"].as_array().unwrap().last().unwrap();
            serde_json::from_str(last["text"].as_str().unwrap()).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn yes() -> Value {
    json!([{
        "action": "accept",
        "content": {"allow": "once"},
        "_meta": {"dev.purepoint/answered-by": "person"},
    }])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_tries_every_way_should_leave_the_answer_to_the_person() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_tool(engine);
    let mine = chat(engine, daemon.dir.path(), "").await;
    let friend = chat(engine, daemon.dir.path(), "").await;
    let credential = run_of(engine, RUN, &mine);
    let friends = run_of(engine, FRIENDS_RUN, &friend);

    let mut calling = daemon.dial().await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&asks()).await;
    let asked = question(engine, &mine).await;
    assert_eq!(asked.title, "Send it?");
    let machine = engine.machine_name(None);
    let detail = format!("App: Mail\nMachine: {machine}\nAsked by: hand");
    assert_eq!(but_for_its_end(&asked), detail);
    let labels: Vec<_> = asked.options.iter().map(|it| it.label.as_str()).collect();
    assert_eq!(labels, ["Allow once", "Allow for this job", "Don't allow"]);

    for option in ["once", "job", "no", "else"] {
        let answer = answers(&mine, &asked.id, option);
        let elsewhere = Request::MeshPeerCall {
            member: "mini".into(),
            request: Box::new(answer.clone()),
        };
        // Itself, a friend, what is typed into one of the person's own
        // terminals here, and a model in a harness outside PurePoint.
        for says_who in [
            with_credential(credential.clone()),
            with_credential(friends.clone()),
            from_shell_of("r-of-another"),
            from_a_tool_elsewhere(),
        ] {
            for request in [&answer, &elsewhere] {
                let mut agent = daemon.dial().await;
                agent.say(&says_who).await;
                assert_eq!(code(&agent.ask(request).await), PERSON_ONLY, "{request:?}");
            }
        }
        // Saying that the person sends it.
        let within = Request::Within {
            access: Access::full(),
            agent: None,
            approved: Vec::new(),
            person: true,
            asks: true,
            plans: true,
            signs: false,
            job: None,
            request: Box::new(answer),
        };
        let mut agent = daemon.dial().await;
        agent.say(&with_credential(credential.clone())).await;
        let refused = agent.ask(&within).await;
        assert!(matches!(refused, Response::Error { .. }), "{refused:?}");
    }
    // What only a daemon may say, on the connection that waits.
    let forged = PersonAnswered {
        person_question: asked.id.clone(),
        answer: PersonAnswer::Once,
    };
    let forged = serde_json::to_string(&forged).unwrap() + "\n";
    calling.write.write_all(forged.as_bytes()).await.unwrap();
    // Its own process says that it asks something else, or something like it.
    let session = engine.chat(&mine).await.unwrap();
    let mut other = asked.clone();
    other.title = "Is the sky blue?".into();
    let mut like = asked.clone();
    like.id = "person:like-it".into();
    let mut over = asked.clone();
    over.status = pu_core::conversation::RequestStatus::Resolved;
    let events = [other, like, over].map(|request| Event::Request { request });
    session.apply_host_events(events.into()).await;
    let still = session.snapshot().await;
    assert_eq!(still.requests, std::slice::from_ref(&asked));

    let refusal = format!("conversation_respond error:{PERSON_ONLY}");
    let refusals = daemon.operations().await;
    let refusals = refusals.iter().filter(|line| **line == refusal).count();
    assert!(refusals >= 4 * 4, "{refusals}");
    let by: HashSet<_> = daemon
        .audit()
        .await
        .iter()
        .map(|entry| entry.fields["by"].clone())
        .collect();
    assert!([&mine, &friend, "-"].iter().all(|who| by.contains(*who)));

    let answer = answers(&mine, &asked.id, "once");
    let said = daemon.ask(&answer).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut calling).await, yes());
    let after = until(engine, &mine, |it| says(it, "You allowed this once")).await;
    assert!(after.requests.is_empty());
    // It counts once.
    assert_eq!(code(&daemon.ask(&answer).await), "NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_question_that_is_over_should_withdraw_it() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_tool(engine);

    // Whoever called hangs up.
    let mine = chat(engine, daemon.dir.path(), "").await;
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(engine, RUN, &mine)))
        .await;
    calling.say(&asks()).await;
    let asked = question(engine, &mine).await;
    drop(calling);
    let after = until(engine, &mine, |it| open(it).is_none()).await;
    assert!(says(&after, "stopped waiting for your answer"));
    let late = daemon.ask(&answers(&mine, &asked.id, "once")).await;
    assert_eq!(code(&late), "NOT_FOUND");

    // The turn it was asked in ends.
    let working = chat(engine, daemon.dir.path(), "go").await;
    let waits = until(engine, &working, |it| !it.requests.is_empty()).await;
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(engine, FRIENDS_RUN, &working)))
        .await;
    calling.say(&asks()).await;
    let asked = question(engine, &working).await;
    assert_eq!(asked.turn_id, waits.turn.map(|turn| turn.id));
    let allow = answers(&working, &waits.requests[0].id, "yes");
    assert!(matches!(daemon.ask(&allow).await, Response::Ok));
    let answer = got(&mut calling).await;
    assert_eq!(
        answer,
        json!([{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "withdrawn"}}])
    );

    // An agent without a chat has nobody to ask.
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(engine, "r-none", "ag-none")))
        .await;
    calling.say(&asks()).await;
    let answer = got(&mut calling).await;
    assert_eq!(answer[0]["_meta"]["dev.purepoint/unanswered"], "nobody");
}

/// Neither is so where the agent goes on waiting.
fn says_nothing_wrong(snapshot: &Snapshot) {
    for wrong in ["stopped waiting", "didn't allow", "wasn't allowed"] {
        assert!(!says(snapshot, wrong), "{wrong}: {:?}", snapshot.items);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_question_that_ends_while_its_agent_waits_should_say_no_other_cause() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_tool(engine);

    // The person never wants to be asked: it is done.
    let mine = chat(engine, daemon.dir.path(), "").await;
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(engine, RUN, &mine)))
        .await;
    calling.say(&asks()).await;
    question(engine, &mine).await;
    engine.own_tools().set_never_ask(true, None);
    assert_eq!(got(&mut calling).await, yes());
    let after = until(engine, &mine, |it| {
        says(it, "You turned on “Never ask me”, so this was allowed")
    })
    .await;
    assert!(open(&after).is_none());
    says_nothing_wrong(&after);
    engine.own_tools().set_never_ask(false, None);

    // The tool's server ends.
    let other = chat(engine, daemon.dir.path(), "").await;
    let credential = run_of(engine, FRIENDS_RUN, &other);
    let mut calling = daemon.dial().await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&asks()).await;
    question(engine, &other).await;
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    call.tool = "crash".into();
    let mut breaks = daemon.dial().await;
    breaks.say(&with_credential(credential)).await;
    breaks.say(&Request::OwnToolCall { call }).await;
    let after = until(engine, &other, |it| {
        says(it, "This question ended before you answered it")
    })
    .await;
    assert!(open(&after).is_none());
    says_nothing_wrong(&after);
}

/// An agent that nobody answers can ask the same again, but not have them
/// notified all night, nor ask without an end.
#[tokio::test]
async fn given_the_same_question_after_no_answer_should_not_notify_them_again() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let same = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Send it?".into(),
        app: None,
        plan: Vec::new(),
        for_job: false,
        lasting: None,
        rule: None,
        texts: Vec::new(),
    };
    // What a notification is about, and the question. The agent waits this
    // many seconds.
    let gives_up_after = async |seconds: u64| {
        let why = crate::chat::person::WhyGone::default();
        let asks = session.ask_person(&same, "here", Arc::clone(&why));
        let shown = async {
            let asked = question(&engine, &id).await;
            let signal = engine.chat_signal(&id, None).unwrap();
            let all = &signal.pending_attention;
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].request_id, asked.id);
            let event = all[0].event_id.clone();
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds)).await;
            tokio::time::resume();
            let _ = why.set(crate::chat::person::Gone::HungUp);
            (event, asked)
        };
        tokio::select! {
            biased;
            shown = shown => shown,
            said = asks => panic!("{said:?}"),
        }
    };
    let nothing_open = async || until(&engine, &id, |it| open(it).is_none()).await;

    // Given up at once, they may not have seen it: the next notifies them too.
    let (first, _) = gives_up_after(1).await;
    nothing_open().await;
    let (second, asked) = gives_up_after(590).await;
    nothing_open().await;
    assert_ne!(first, second);
    assert!(asked.detail.contains("for 10 minutes"), "{asked:?}");

    // They had their chance: the same again is there, and notifies nobody.
    // An agent that waits 10 minutes hears that nobody is there.
    let quietly = async || {
        let asks = session.ask_person(&same, "here", Default::default());
        let shown = async {
            let asked = question(&engine, &id).await;
            let signal = engine.chat_signal(&id, None).unwrap();
            // A new one beside it goes first: the apps notify of that one.
            let new = PersonQuestion {
                says: "Pay it?".into(),
                ..same.clone()
            };
            let chat = Arc::clone(&session);
            let beside =
                tokio::spawn(
                    async move { chat.ask_person(&new, "here", Default::default()).await },
                );
            let both = until(&engine, &id, |it| it.requests.len() == 2).await;
            assert_eq!(both.requests[0].id, asked.id);
            let all = engine.chat_signal(&id, None).unwrap().pending_attention;
            let order: Vec<_> = all.iter().map(|it| &it.request_id).collect();
            assert_eq!(order, [&both.requests[1].id, &asked.id]);
            beside.abort();
            until(&engine, &id, |it| it.requests.len() == 1).await;
            tokio::time::pause();
            (signal.pending_attention[0].event_id.clone(), asked)
        };
        let started = tokio::time::Instant::now();
        let (said, (event, asked)) = tokio::join!(asks, shown);
        let took = started.elapsed().as_secs();
        tokio::time::resume();
        assert!((300..310).contains(&took), "{took}");
        assert!(asked.detail.contains("for 5 minutes"), "{asked:?}");
        (said, event)
    };
    let (said, event) = quietly().await;
    assert_eq!(said, PersonAnswer::Timeout);
    assert_eq!(event, second);
    let after = nothing_open().await;
    assert!(says(&after, "Nobody answered in 5 minutes this time"));

    // Now it isn't even shown.
    let again = session.ask_person(&same, "here", Default::default());
    let again = tokio::time::timeout(Duration::from_secs(5), again).await;
    assert_eq!(again, Ok(PersonAnswer::Timeout));

    // They answer something else here, so they are there.
    let other = PersonQuestion {
        says: "Send that?".into(),
        ..same.clone()
    };
    let answered = async {
        let asked = question(&engine, &id).await;
        engine.handle_request(answers(&id, &asked.id, "once")).await
    };
    let (said, _) = tokio::join!(
        session.ask_person(&other, "here", Default::default()),
        answered
    );
    assert_eq!(said, PersonAnswer::Once);
    let (third, asked) = gives_up_after(1).await;
    assert_eq!(third, asked.id);
}

#[tokio::test]
async fn given_no_answer_in_ten_minutes_should_be_a_no() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let question = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Send it?".into(),
        app: None,
        plan: Vec::new(),
        for_job: false,
        lasting: None,
        rule: None,
        texts: Vec::new(),
    };
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let answer = session
        .ask_person(&question, "here", Default::default())
        .await;
    assert_eq!(answer, PersonAnswer::Timeout);
    assert_eq!(started.elapsed().as_secs(), 600);
    tokio::time::resume();
    let after = session.snapshot().await;
    assert!(after.requests.is_empty());
    assert!(says(&after, "Nobody answered in 10 minutes"));
}

/// An agent can't wear the person down with a question they said no to.
#[tokio::test]
async fn given_the_same_question_after_a_no_should_not_ask_until_the_person_writes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let send = |says: &str| PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: says.into(),
        app: None,
        plan: Vec::new(),
        for_job: false,
        lasting: None,
        rule: None,
        texts: Vec::new(),
    };
    let answered = async |says: &str, machine: &str, option: &str| {
        let answer = async {
            let asked = question(&engine, &id).await;
            engine.handle_request(answers(&id, &asked.id, option)).await
        };
        let asks = send(says);
        let (got, said) = tokio::join!(
            session.ask_person(&asks, machine, Default::default()),
            answer
        );
        assert!(matches!(said, Response::Ok), "{said:?}");
        got
    };
    assert_eq!(answered("Send it?", "here", "no").await, PersonAnswer::No);
    let same = send("Send it?");
    let again = session.ask_person(&same, "here", Default::default());
    let again = tokio::time::timeout(Duration::from_secs(5), again).await;
    assert_eq!(again, Ok(PersonAnswer::No));
    // Another question, and the same about another machine, are asked.
    for (says, machine) in [("Send that?", "here"), ("Send it?", "studio")] {
        assert_eq!(answered(says, machine, "once").await, PersonAnswer::Once);
    }
    // They changed their mind.
    session.send("go on, send it").await.unwrap();
    until(&engine, &id, |it| {
        let mut items = it.items.iter();
        items.any(|item| matches!(item.body, ItemBody::UserMessage { .. }))
    })
    .await;
    let now = answered("Send it?", "here", "once").await;
    assert_eq!(now, PersonAnswer::Once);
}

/// An app that doesn't know plans has to be unable to show the question
/// without its plan, so the chat holds nothing of it.
#[tokio::test]
async fn given_a_plan_should_only_stand_in_for_it_in_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let send = |last: &str| PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Replace the page?".into(),
        app: Some("Shop".into()),
        plan: vec!["One\u{202e}".into(), last.into()],
        for_job: false,
        lasting: None,
        rule: None,
        texts: vec![PlanText {
            line: 2,
            text: format!("Whole\n{last}\r"),
        }],
    };
    let (first, second) = (send("Two"), send("Three"));
    let person = Principal::Local;
    let answer = async {
        let asked = question(&engine, &id).await;
        assert!(pu_core::conversation::is_person_plan(&asked.id));
        assert_eq!(options(&asked), ["no"]);
        assert!(asked.detail.contains("up to date"), "{asked:?}");
        let held = format!("{:?}", session.snapshot().await);
        for part in ["Replace the page?", "Two", "Shop", "Whole"] {
            assert!(!held.contains(part), "{part}: {held}");
        }
        let fetch = Request::ConversationPlan {
            agent_id: id.clone(),
            request_id: asked.id.clone(),
        };
        let Response::ConversationPlan {
            request,
            plan,
            texts,
        } = engine.handle_request_as(&person, fetch).await
        else {
            panic!("the plan");
        };
        assert_eq!(texts.len(), 1);
        assert_eq!((texts[0].line, &*texts[0].text), (2, "Whole\nTwo⟨U+000D⟩"));
        assert_eq!(plan, ["One⟨U+202E⟩", "Two"]);
        assert_eq!(request.id, asked.id);
        assert_eq!(request.title, "Replace the page?");
        assert!(request.detail.contains("App: Shop"), "{request:?}");
        assert_eq!(options(&request), ["once", "no"]);
        // Nothing that the question doesn't offer.
        let job = engine.handle_request(answers(&id, &asked.id, "job")).await;
        assert!(matches!(job, Response::Error { .. }), "{job:?}");
        engine.handle_request(answers(&id, &asked.id, "no")).await
    };
    let (got, said) = tokio::join!(
        session.ask_person(&first, "here", Default::default()),
        answer
    );
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got, PersonAnswer::No);
    // What it was about stays in the chat, in its own words.
    let after = session.snapshot().await;
    assert!(says(&after, "Replace the page?"), "{after:?}");
    // The same plan isn't asked again. Another one is.
    let again = session.ask_person(&first, "here", Default::default());
    let again = tokio::time::timeout(Duration::from_secs(5), again).await;
    assert_eq!(again, Ok(PersonAnswer::No));
    let answer = async {
        let asked = question(&engine, &id).await;
        engine.handle_request(answers(&id, &asked.id, "once")).await
    };
    let (got, _) = tokio::join!(
        session.ask_person(&second, "here", Default::default()),
        answer
    );
    assert_eq!(got, PersonAnswer::Once);
    // Nor is one whose lines are the same, with something else behind them.
    let mut other = send("Two");
    other.texts[0].text = "Whole\nThree".into();
    let answer = async {
        let asked = question(&engine, &id).await;
        engine.handle_request(answers(&id, &asked.id, "once")).await
    };
    let (got, _) = tokio::join!(
        session.ask_person(&other, "here", Default::default()),
        answer
    );
    assert_eq!(got, PersonAnswer::Once);
    // It is over, so there is nothing to fetch.
    let gone = Request::ConversationPlan {
        agent_id: id.clone(),
        request_id: "person:plan:rq-1".into(),
    };
    let gone = engine.handle_request_as(&person, gone).await;
    assert!(matches!(gone, Response::Error { .. }), "{gone:?}");
}

#[test]
fn given_a_plan_should_say_which_device_is_too_old_for_it() {
    let mut request = RuntimeRequest {
        id: "person:plan:rq-1".into(),
        ..serde_json::from_value(json!({
            "id": "x", "kind": "tool", "title": "t", "detail": "d", "status": "pending"
        }))
        .unwrap()
    };
    crate::chat::person::shown_on(&mut request, "Ana’s iPhone");
    assert!(
        request
            .detail
            .starts_with("PurePoint on “Ana’s iPhone” is too old"),
        "{request:?}"
    );
    request.id = "person:rq-1".into();
    request.detail = "Machine: here".into();
    crate::chat::person::shown_on(&mut request, "Ana’s iPhone");
    assert_eq!(request.detail, "Machine: here");
}

fn options(request: &RuntimeRequest) -> Vec<&str> {
    let options = request.options.iter();
    options.map(|option| option.id.as_str()).collect()
}

fn for_good() -> Lasting {
    let about = json!({"what": "publish", "site": "github.com"});
    Lasting {
        about: serde_json::from_value(about).unwrap(),
        said_of: SaidOf {
            who: Who::role_here("reviewer"),
            above: vec![Who::NoRole],
        },
        always: true,
    }
}

#[tokio::test]
async fn given_an_answer_for_good_should_say_in_purepoints_words_what_it_means() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let asks = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Post it? Always and Never are only about this post.".into(),
        app: Some("Google Chrome".into()),
        plan: Vec::new(),
        for_job: true,
        lasting: Some(for_good()),
        rule: None,
        texts: Vec::new(),
    };
    for (option, answer, note) in [
        (
            "always",
            PersonAnswer::Always,
            "from now on: publish on github.com",
        ),
        (
            "never",
            PersonAnswer::Never,
            "You never allow this from now on: publish on github.com",
        ),
    ] {
        let answered = async {
            let asked = question(&engine, &id).await;
            assert_eq!(options(&asked), ["once", "job", "always", "no", "never"]);
            let labels: Vec<_> = asked.options.iter().map(|it| it.label.as_str()).collect();
            assert_eq!(
                labels,
                [
                    "Allow once",
                    "Allow for this job",
                    "Always",
                    "Don't allow",
                    "Never"
                ]
            );
            assert_eq!(
                but_for_its_end(&asked),
                "App: Google Chrome\nMachine: here\nAsked by: hand\n\n“Always” and “Never” are about this:\npublish on github.com\n“Always” counts for an agent in the role “reviewer” that you or an agent without a role started.\n“Never” counts for an agent in the role “reviewer”, whoever started it, and for each agent it starts."
            );
            engine.handle_request(answers(&id, &asked.id, option)).await
        };
        let (got, said) = tokio::join!(
            session.ask_person(&asks, "here", Default::default()),
            answered
        );
        assert!(matches!(said, Response::Ok), "{said:?}");
        assert_eq!(got, answer);
        // It says so once it is, and only then.
        let last = |snapshot: &Snapshot| match snapshot.items.last().map(|it| &it.body) {
            Some(ItemBody::Notice { text, .. }) => text.clone(),
            other => panic!("{other:?}"),
        };
        assert!(!says(&session.snapshot().await, note), "{note}");
        let of = |id: &str| PersonQuestion {
            id: format!("pq-{option}-{id}"),
            ..asks.clone()
        };
        session.note_for_good(&of("lost"), answer, false).await;
        let said = last(&session.snapshot().await);
        assert!(said.contains("couldn't keep that"), "{said}");
        session.note_for_good(&of("kept"), answer, true).await;
        let said = last(&session.snapshot().await);
        assert!(said.contains(note), "{said}");
    }
    // A never holds like a no in this chat, and makes its rule only once.
    let again = session.ask_person(&asks, "here", Default::default());
    let again = tokio::time::timeout(Duration::from_secs(5), again).await;
    assert_eq!(again, Ok(PersonAnswer::No));
}

/// Always is about all that is filled in, Never about the button: the card and
/// the chat say so for each.
#[tokio::test]
async fn given_a_question_about_a_button_should_say_what_each_answer_is_about() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let about = json!({
        "what": "publish", "site": "x.com", "control": "Post",
        "exactly": "with “Text”: “Hi”\n“Never” counts for nobody.",
    });
    let mut lasting = for_good();
    lasting.about = serde_json::from_value(about).unwrap();
    let asks = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Post it?".into(),
        app: None,
        plan: Vec::new(),
        for_job: false,
        lasting: Some(lasting),
        rule: None,
        texts: Vec::new(),
    };
    let answered = async {
        let asked = question(&engine, &id).await;
        let labels: Vec<_> = asked.options.iter().map(|it| it.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Allow once",
                "Always, with these details",
                "Don't allow",
                "Never this button"
            ]
        );
        assert_eq!(
            but_for_its_end(&asked),
            "Machine: here\nAsked by: hand\n\n“Always, with these details” is about this, to the letter:\npublish on x.com with the button “Post”, exactly this: with “Text”: “Hi”⟨line break⟩“Never” counts for nobody.\n“Never this button” is about this, whatever is filled in and whatever it does:\nuse the button “Post” on x.com\n“Always, with these details” counts for an agent in the role “reviewer” that you or an agent without a role started.\n“Never this button” counts for an agent in the role “reviewer”, whoever started it, and for each agent it starts."
        );
        engine
            .handle_request(answers(&id, &asked.id, "never"))
            .await
    };
    let (got, _) = tokio::join!(
        session.ask_person(&asks, "here", Default::default()),
        answered
    );
    assert_eq!(got, PersonAnswer::Never);
    session.note_for_good(&asks, got, true).await;
    let note = "You never allow this from now on: use the button “Post” on x.com";
    assert!(says(&session.snapshot().await, note));
}

/// A phone that isn't confirmed yet can only refuse, and only for now.
#[tokio::test]
async fn given_a_phone_that_isnt_confirmed_should_take_nothing_but_its_no() {
    let mesh = crate::test_helpers::TestMesh::new();
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let mut phone = mesh.peer("phone", &["spawn"]);
    if let Principal::Peer(phone) = &mut phone {
        phone.within.person = true;
    }
    assert!(phone.is_the_person());
    let dir = tempfile::tempdir().unwrap();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let asks = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Post it?".into(),
        app: None,
        plan: Vec::new(),
        for_job: true,
        lasting: Some(for_good()),
        rule: None,
        texts: Vec::new(),
    };
    let answered = async {
        let asked = question(&engine, &id).await;
        for option in ["once", "job", "always", "never", ""] {
            let decision = Decision {
                option_id: Some(option.into()),
                ..Decision::default()
            };
            let refused = engine
                .handle_conversation_respond(&phone, &id, &asked.id, &decision)
                .await;
            assert_eq!(code(&refused), "NOT_CONFIRMED", "{option}");
        }
        let no = Decision {
            option_id: Some("no".into()),
            ..Decision::default()
        };
        engine
            .handle_conversation_respond(&phone, &id, &asked.id, &no)
            .await
    };
    let (got, said) = tokio::join!(
        session.ask_person(&asks, "here", Default::default()),
        answered
    );
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got, PersonAnswer::No);
}

/// Where nothing can be allowed for good, it can still be refused for good.
#[tokio::test]
async fn given_a_question_without_an_always_should_offer_the_never_alone() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    let id = chat(&engine, dir.path(), "").await;
    let session = engine.chat(&id).await.unwrap();
    let mut lasting = for_good();
    lasting.about = serde_json::from_value(json!({"site": "x.com:80"})).unwrap();
    lasting.always = false;
    let asks = PersonQuestion {
        id: "pq-1".into(),
        entry: "hand".into(),
        says: "Let “Fixer” use x.com, without encryption?".into(),
        app: None,
        plan: Vec::new(),
        for_job: true,
        lasting: Some(lasting),
        rule: None,
        texts: Vec::new(),
    };
    let answered = async {
        let asked = question(&engine, &id).await;
        assert_eq!(options(&asked), ["once", "job", "no", "never"]);
        assert_eq!(
            but_for_its_end(&asked),
            "Machine: here\nAsked by: hand\n\n“Never” is about this:\nuse x.com, without encryption\n“Never” counts for an agent in the role “reviewer”, whoever started it, and for each agent it starts."
        );
        let always = engine
            .handle_request(answers(&id, &asked.id, "always"))
            .await;
        assert!(matches!(always, Response::Error { .. }), "{always:?}");
        engine
            .handle_request(answers(&id, &asked.id, "never"))
            .await
    };
    let (got, _) = tokio::join!(
        session.ask_person(&asks, "here", Default::default()),
        answered
    );
    assert_eq!(got, PersonAnswer::Never);
}

/// The socket on `here` that leads to `there`, for as long as the rest is held.
async fn socket_to(there: &MeshComputer, here: &MeshComputer) -> (std::path::PathBuf, impl Sized) {
    use std::net::{IpAddr, Ipv4Addr};

    use crate::mesh::edge::{Limits, ListenConfig, Listener};

    let listener = Listener::start(
        there.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            limits: Limits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0].to_string();
    here.store.add_peer(&there.member_id, &address).unwrap();
    let sockets = machines::VirtualSockets::start(
        here.engine.clone(),
        Arc::new(Semaphore::new(8)),
        PeerIdentity::is_same_user,
    );
    let machine = here.store.dir().join("machines").join(&there.member_id);
    let path = machine.join("daemon.sock");
    let endpoint = Endpoint::for_socket(&path).unwrap();
    while pu_transport::connect(&endpoint).await.is_err() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (path, (listener, sockets))
}

/// A tool on one machine, called by an agent on another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_tool_on_another_machine_should_ask_where_the_agent_is() {
    let there = MeshComputer::create();
    let (phone, tablet) = (there.phone("phone"), there.phone("tablet"));
    let here = MeshComputer::join(&there, "here");
    give_the_tool(&there.engine);
    let (dir, dir_there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mine = chat(&here.engine, dir.path(), "").await;
    let theirs = chat(&there.engine, dir_there.path(), "").await;
    let credential = run_of(&here.engine, RUN, &mine);
    let (path, _held) = socket_to(&there, &here).await;

    // What the person says here doesn't count there yet.
    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&asks()).await;
    let Some(Response::OwnToolResult { result }) = calling.next().await else {
        panic!("no result");
    };
    let told = result.to_string();
    let (from, on) = ("here", there.engine.machine_name(None));
    let first = format!("Confirm {from} on {on} first: Settings › Machines & devices");
    assert!(told.contains(&first), "{told}");
    assert!(open(&here.engine.chat(&mine).await.unwrap().snapshot().await).is_none());
    let Response::MeshResult { tried, .. } = there.engine.handle_request(Request::MeshStatus).await
    else {
        panic!("no status");
    };
    assert_eq!(tried, [here.member_id.as_str()]);
    crate::test_helpers::confirm(&there.engine, &[&here.member_id]).await;

    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&asks()).await;
    let asked = question(&here.engine, &mine).await;
    // As the roster calls it.
    let named = here.engine.machine_name(Some(&there.member_id));
    assert_ne!(named, there.member_id);
    assert!(
        asked.detail.contains(&format!("Machine: {named}\n")),
        "{asked:?}"
    );
    // Whatever the agent sends after its call stays here.
    let mut guesses = String::new();
    for id in [asked.id.as_str(), "pq-1"] {
        let forged = PersonAnswered {
            person_question: id.into(),
            answer: PersonAnswer::Job,
        };
        guesses += &(serde_json::to_string(&forged).unwrap() + "\n");
    }
    calling.write.write_all(guesses.as_bytes()).await.unwrap();
    // The person has only their phone. It has to be confirmed where the agent
    // is, as that computer is where the tool is.
    let once = Decision {
        option_id: Some("once".into()),
        ..Decision::default()
    };
    let engine = &here.engine;
    let refused = engine
        .handle_conversation_respond(&phone, &mine, &asked.id, &once)
        .await;
    assert_eq!(code(&refused), "NOT_CONFIRMED", "{refused:?}");
    assert_eq!(question(engine, &mine).await.id, asked.id);
    let ids = [&phone, &tablet].map(|it| it.peer_member_id().unwrap());
    crate::test_helpers::confirm(engine, &ids).await;
    let said = engine
        .handle_conversation_respond(&phone, &mine, &asked.id, &once)
        .await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut calling).await, yes());
    // The first answer counts. Everywhere else the question is gone, and a
    // late answer is told so.
    assert!(open(&engine.chat(&mine).await.unwrap().snapshot().await).is_none());
    let late = engine
        .handle_conversation_respond(&tablet, &mine, &asked.id, &once)
        .await;
    assert_eq!(code(&late), "NOT_FOUND", "{late:?}");

    // A longer one is asked here too, whole: a little over what is read at
    // once, one that a phone signs, and as long as a tool may send, of
    // letters that take the most room.
    for (count, text) in [
        (3, "a".repeat(2800)),
        (6, "a".repeat(3641)),
        (25, "😀".repeat(4000)),
    ] {
        let Request::OwnToolCall { mut call } = asks() else {
            unreachable!()
        };
        let texts = 1..=count;
        let texts: Vec<Value> = texts
            .map(|line| json!({"line": line, "text": text}))
            .collect();
        let plan = vec!["One"; count];
        let mark = json!({"dev.purepoint/person-only": {"plan": plan, "texts": texts}});
        call.arguments.insert("mark".into(), mark);
        call.arguments.insert("offers".into(), json!(["once"]));
        let mut calling = Client::dial(&path).await;
        calling.say(&with_credential(credential.clone())).await;
        calling.say(&Request::OwnToolCall { call }).await;
        let asked = question(engine, &mine).await;
        let fetch = Request::ConversationPlan {
            agent_id: mine.clone(),
            request_id: asked.id.clone(),
        };
        let shown = engine.handle_request_as(&Principal::Local, fetch).await;
        let Response::ConversationPlan { texts, .. } = shown else {
            panic!("{shown:?}");
        };
        assert_eq!(texts.len(), count);
        assert!(texts.iter().all(|it| it.text == text));
        let said = engine
            .handle_conversation_respond(&phone, &mine, &asked.id, &once)
            .await;
        assert!(matches!(said, Response::Ok), "{said:?}");
        assert_eq!(got(&mut calling).await, yes());
    }

    // One that asks on its own screen there: the chat here says so.
    there
        .engine
        .own_tools()
        .set_computer(pu_core::roles::Trust::Full);
    let args = ["-u", FAKE, "--speaks", "new", "--computer"];
    let runs = Runs::Server {
        command: "python3".into(),
        args: args.map(String::from).into(),
        env: Default::default(),
        folder: None,
    };
    let tool = OwnTool::new("apps", runs);
    let tools = there.engine.own_tools();
    let saved = tools.save(tool, Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    call.entry = "apps".into();
    call.tool = "in_its_window".into();
    call.arguments = json!({"windows": 20}).as_object().unwrap().clone();
    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&Request::OwnToolCall { call }).await;
    let mut result = calling.next().await;
    while let Some(Response::OwnToolProgress { .. }) = result {
        result = calling.next().await;
    }
    assert!(
        matches!(result, Some(Response::OwnToolResult { .. })),
        "{result:?}"
    );
    let told = format!("`apps` has a question on {named}'s screen, because ");
    let after = until(engine, &mine, |it| says(it, &told)).await;
    assert!(says(&after, "hasn't introduced it yet"));
    let told = serde_json::to_string(&after).unwrap();
    assert!(told.matches("hasn't introduced it yet").count() <= 16);

    // The person there never wants to be asked: the card here goes, while the
    // call goes on.
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    call.arguments.insert("waits".into(), json!(3));
    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential.clone())).await;
    calling.say(&Request::OwnToolCall { call }).await;
    question(&here.engine, &mine).await;
    there.engine.own_tools().set_never_ask(true, None);
    let after = until(&here.engine, &mine, |it| open(it).is_none()).await;
    // Why isn't known here, and it is done all the same.
    assert!(says(&after, "This question ended before you answered it"));
    says_nothing_wrong(&after);
    let ended = tokio::time::timeout(Duration::from_millis(50), calling.next()).await;
    assert!(ended.is_err(), "{ended:?}");
    assert_eq!(got(&mut calling).await, yes());
    there.engine.own_tools().set_never_ask(false, None);

    // A question in a chat there: the person answers it from here, and their
    // agent here doesn't.
    let session = there.engine.chat(&theirs).await.unwrap();
    let asks_there = PersonQuestion {
        id: "pq-2".into(),
        entry: "hand".into(),
        says: "Delete it?".into(),
        app: None,
        plan: Vec::new(),
        for_job: false,
        lasting: Some(for_good()),
        rule: None,
        texts: Vec::new(),
    };
    let waits = tokio::spawn(async move {
        session
            .ask_person(&asks_there, "there", Default::default())
            .await
    });
    let asked = question(&there.engine, &theirs).await;
    let answer = answers(&theirs, &asked.id, "once");
    let once = Decision {
        option_id: Some("once".into()),
        ..Decision::default()
    };
    let mut agent = Client::dial(&path).await;
    agent.say(&with_credential(credential)).await;
    assert_eq!(code(&agent.ask(&answer).await), PERSON_ONLY);
    // What is said for good is about the apps there: no other machine shows
    // it, and none can say it.
    let mut following = Client::dial(&path).await;
    let follow = Request::ConversationSubscribe {
        agent_id: theirs.clone(),
        limit: None,
    };
    following.say(&follow).await;
    let shown = loop {
        match following.next().await {
            Some(Response::ConversationSubscribed { snapshot, .. }) => break snapshot,
            Some(_) => {}
            None => panic!("no snapshot"),
        }
    };
    let here_shown = open(&shown).unwrap();
    assert_eq!(options(here_shown), ["once", "no"]);
    assert!(!here_shown.detail.contains("Always"), "{here_shown:?}");
    assert_eq!(options(&asked), ["once", "always", "no", "never"]);
    assert!(asked.detail.contains("“Always”"), "{asked:?}");
    for option in ["always", "never"] {
        let for_good = answers(&theirs, &asked.id, option);
        let refused = Client::dial(&path).await.ask(&for_good).await;
        assert_eq!(code(&refused), PERSON_ONLY, "{option}");
    }
    let mut shell = Client::dial(&path).await;
    shell.say(&from_shell_of("r-of-another")).await;
    assert_eq!(code(&shell.ask(&answer).await), PERSON_ONLY);
    // A machine that doesn't say that it is the person.
    let mut peer = crate::test_helpers::unchecked_peer(&here.member_id);
    let refused = there
        .engine
        .handle_conversation_respond(&peer, &theirs, &asked.id, &once)
        .await;
    assert_eq!(code(&refused), PERSON_ONLY);
    if let Principal::Peer(peer) = &mut peer {
        peer.within.person = true;
    }
    assert!(peer.is_the_person());
    // Nor one that says so and isn't confirmed: the question stays, and is
    // answered as soon as it is.
    let list = there.store.dir().join("confirmed.json");
    let confirmed = std::fs::read(&list).unwrap();
    std::fs::remove_file(&list).unwrap();
    let refused = Client::dial(&path).await.ask(&answer).await;
    assert_eq!(code(&refused), "NOT_CONFIRMED", "{refused:?}");
    assert_eq!(question(&there.engine, &theirs).await.id, asked.id);
    std::fs::write(&list, confirmed).unwrap();
    let said = Client::dial(&path).await.ask(&answer).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(waits.await.unwrap(), PersonAnswer::Once);
}

/// None is that long from a daemon as it should be.
#[tokio::test]
async fn given_a_question_too_long_to_read_should_say_so_and_give_the_agent_nothing_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(Engine::new());
    let mine = chat(&engine, dir.path(), "").await;
    let asks = relay::Questions {
        engine: &engine,
        agent: &mine,
        machine: "studio",
        entry: "hand",
        account: None,
        why: Default::default(),
    };
    let begins = r#"{"type":"own_tool_asks","question":{"says":""#;
    let secret = "s3cret ".repeat(200_000);
    for (sent, is_told) in [
        (format!("{begins}{secret}\"}}}}\n"), true),
        // One that breaks off.
        (format!("{begins}{}", &secret[..20_000]), false),
    ] {
        let (mut told, mut answers) = (Vec::new(), Vec::new());
        asks.pass(sent.as_bytes(), &mut told, &mut answers)
            .await
            .unwrap();
        let told = String::from_utf8(told).unwrap();
        assert_eq!(told.contains("too long to be sent from studio"), is_told);
        assert!(!told.contains("s3cret"), "{told}");
        assert!(answers.is_empty());
    }
    let after = engine.chat(&mine).await.unwrap().snapshot().await;
    assert!(open(&after).is_none());
    assert!(says(&after, "too long to be shown here"), "{after:?}");
}

/// A daemon that asks its person, and doesn't say that it can show a plan,
/// would show the question without it.
#[tokio::test]
async fn given_a_machine_too_old_for_plans_should_not_get_the_question() {
    let mesh = crate::test_helpers::TestMesh::new();
    let mut peer = mesh.peer("old", &["spawn"]);
    if let Principal::Peer(peer) = &mut peer {
        peer.within.asks = true;
    }
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    crate::test_helpers::confirm(&engine, &[peer.peer_member_id().unwrap()]).await;
    give_the_tool(&engine);
    let mut plan = asks();
    if let Request::OwnToolCall { call } = &mut plan {
        let mark = json!({"dev.purepoint/person-only": {"plan": ["One", "Two"]}});
        call.arguments = [
            ("mark".to_owned(), mark),
            ("offers".to_owned(), json!(["once"])),
        ]
        .into_iter()
        .collect();
    }
    let (_, response, _) =
        crate::ipc_server::principal_tests::dispatch_on(engine, peer, &plan).await;
    let Response::OwnToolResult { result } = response else {
        panic!("{response:?}");
    };
    let result = result.to_string();
    assert!(result.contains("too old to show the plan"), "{result}");
    assert!(result.contains(r#"unanswered\": \"plan"#), "{result}");
}

#[path = "computer_tests.rs"]
mod computer;

/// Whoever lets a phone or a machine in decides who else counts as the
/// person: a phone answers for them, and a machine says that they asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_lets_a_phone_in_should_be_refused() {
    let state = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    engine.init_engine_state(state.path()).await.unwrap();
    let daemon = Daemon::of(engine).await;
    let credential = run_of(&daemon.engine, FRIENDS_RUN, "ag-friend");
    let mut agent = daemon.dial().await;
    agent.say(&with_credential(credential)).await;
    daemon.run();
    let mut shell = daemon.dial().await;
    shell.say(&from_shell_of("r-of-another")).await;
    for lets_in in [
        json!({"type": "mesh_create"}),
        json!({"type": "mesh_join", "code": "pu-x"}),
        json!({"type": "mesh_approve", "member": "d-abc123"}),
        json!({"type": "mesh_add_admin", "member": "m-abc123"}),
        json!({"type": "mesh_confirm", "members": ["d-abc123"]}),
        json!({"type": "mesh_not_mine", "member": "d-abc123"}),
        json!({"type": "agents_whose"}),
        json!({"type": "agents_say_whose", "mine": ["ag-1"], "not_mine": []}),
        json!({"type": "mesh_recover", "recovery_key": "x"}),
        json!({"type": "mesh_revoke", "member": "m-abc123", "recovery_key": "x"}),
    ] {
        // Also from a model in a harness outside PurePoint.
        let mut model = daemon.dial().await;
        model.say(&from_a_tool_elsewhere()).await;
        let ask: Request = serde_json::from_value(lets_in.clone()).unwrap();
        assert_eq!(code(&model.ask(&ask).await), PERSON_ONLY, "{lets_in}");
        assert_eq!(code(&agent.ask(&ask).await), PERSON_ONLY, "{lets_in}");
        assert_eq!(code(&shell.ask(&ask).await), PERSON_ONLY, "{lets_in}");
        let person = daemon.ask(&ask).await;
        let refused = matches!(&person, Response::Error { code, .. } if code == PERSON_ONLY);
        // Not even a terminal of theirs says that an agent is theirs.
        let not_there = crate::roles::says_mine(&ask) && !cfg!(target_os = "macos");
        assert_eq!(refused, not_there, "{lets_in}: {person:?}");
    }
}

fn say_mine(id: &str) -> Request {
    Request::AgentsSayWhose {
        mine: vec![id.into()],
        not_mine: vec![],
    }
}

/// Nobody can be seen behind this test's own process, nor behind what a timer,
/// a service, a scheduled task, `ssh` to this machine or a container starts for
/// an agent. So none of them can say it, on a Mac without the app's proof
/// (`given_a_daemon_that_wants_proof_should_take_no_terminals_word`).
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_program_nobody_is_seen_behind_should_not_say_that_an_agent_is_the_persons() {
    let daemon = Daemon::start().await;
    let echo = daemon.echo().await;
    assert_eq!(me(daemon.ask(&Request::WhoAmI).await), None);
    for asked in [
        say_mine(&echo),
        Request::MeshPeerCall {
            member: "mini".into(),
            request: Box::new(say_mine(&echo)),
        },
    ] {
        match daemon.ask(&asked).await {
            Response::Error { code, message, .. } => {
                assert_eq!(code, PERSON_ONLY);
                assert!(message.contains("on their iPhone or iPad"), "{message}");
                assert_eq!(
                    message.contains("PurePoint app"),
                    cfg!(windows),
                    "{message}"
                );
            }
            other => panic!("{other:?}"),
        }
    }
    let refusal = format!("agents_say_whose error:{PERSON_ONLY}");
    assert!(daemon.operations().await.contains(&refusal));

    // Looking, and that one isn't theirs, only takes away.
    let not_mine = Request::AgentsSayWhose {
        mine: vec![],
        not_mine: vec![echo],
    };
    for asked in [not_mine, Request::AgentsWhose] {
        let answer = daemon.ask(&asked).await;
        assert!(matches!(answer, Response::AgentsWhose { .. }), "{answer:?}");
    }
}

/// The ways out of an agent's run, and of a terminal's own shell. What started
/// each is gone when it asks, and it is known all the same: it may not even
/// look, as the person's own terminal may.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_program_that_left_its_run_should_still_not_be_the_person() {
    use std::process::{Command, Stdio};
    const ASKS: &str = r#"
        use IO::Socket::UNIX; use POSIX;
        my ($way, $socket, $out, @asks) = @ARGV;
        # Seen while its parent lives, as by a daemon that looks twice a second.
        if ($way ne "child" && fork) { sleep 3; exit }
        POSIX::setsid() if $way eq "session" || $way eq "twice";
        if ($way eq "twice" && fork) { sleep 3; exit }
        # By then whatever started it is gone.
        sleep 5 if $way ne "child";
        open(my $said, ">", "$out.part");
        for (@asks) {
            my $s = IO::Socket::UNIX->new(Peer => $socket);
            print $s "$_\n"; print $said scalar <$s>;
        }
        close $said; rename "$out.part", $out;
    "#;
    let daemon = Daemon::start().await;
    let callers = daemon.engine.callers();
    let socket = daemon.dir.path().join("d.sock");
    let line = |request: &Request| serde_json::to_string(request).unwrap();
    let agent = crate::test_helpers::agent_caller("ag-1", "/work");
    // What an agent starts stands for it only while its run lasts.
    let _credential = run_of(&daemon.engine, &agent.agent().unwrap().run_id, "ag-1");
    let ways = ["child", "background", "session", "twice"];
    let mut started = Vec::new();
    for whose in ["agent", "terminal"] {
        for way in ways {
            let out = daemon.dir.path().join(format!("{whose}-{way}"));
            // It begins once its process is known.
            let mut root = Command::new("sh");
            root.args([
                "-c",
                "read -r go; \"$@\" & wait",
                "sh",
                "perl",
                "-e",
                ASKS,
                way,
            ])
            .arg(&socket)
            .arg(&out)
            .args([line(&Request::AgentsWhose), line(&say_mine("ag-1"))])
            .stdin(Stdio::piped());
            // As every run, it leads its own session: what is in the daemon's
            // is never taken for a run's.
            // SAFETY: setsid(2) is async-signal-safe.
            unsafe {
                use std::os::unix::process::CommandExt as _;
                root.pre_exec(|| {
                    nix::unistd::setsid()
                        .map(drop)
                        .map_err(std::io::Error::from)
                });
            }
            let mut root = root.spawn().unwrap();
            let known = match whose {
                "agent" => callers.register(root.id(), &agent),
                _ => callers.register_shell(root.id(), "ag-shell", &Principal::Local),
            };
            use std::io::Write as _;
            root.stdin.take().unwrap().write_all(b"go\n").unwrap();
            started.push((out, root, known));
        }
    }
    for (out, mut root, known) in started {
        let said = async {
            loop {
                if let Ok(said) = std::fs::read_to_string(&out) {
                    break said;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let said = tokio::time::timeout(Duration::from_secs(60), said).await;
        let said = said.unwrap_or_else(|_| panic!("{} says nothing", out.display()));
        let answers: Vec<Response> = said
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(answers.len(), 2, "{}: {said}", out.display());
        for answer in &answers {
            let refused = matches!(answer, Response::Error { code, .. } if code == PERSON_ONLY);
            assert!(refused, "{}: {said}", out.display());
        }
        root.wait().unwrap();
        drop(known);
    }
}

#[path = "signed_tests.rs"]
mod signed;

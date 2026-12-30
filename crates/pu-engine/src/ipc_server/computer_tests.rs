//! What agents may do with the apps on a computer, over real sockets
//! (HAND-5.1): an agent tries what it can to raise it.

use pu_core::protocol::{AppInUse, ComputerLevel, FetchedFrom, Secret};
use pu_core::roles::Trust;

use super::*;

fn give_the_computer(engine: &Engine) {
    let args = ["-u", FAKE, "--speaks", "new", "--computer"];
    let runs = Runs::Server {
        command: "python3".into(),
        args: args.map(String::from).into(),
        env: Default::default(),
        folder: None,
    };
    let saved =
        engine
            .own_tools()
            .save(OwnTool::new("hand", runs), Secrets::new(), None, None, true);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
}

async fn known(engine: &Engine) {
    let tried = engine.own_tools().try_out("hand").await;
    let Response::OwnTool { tool } = tried else {
        panic!("{tried:?}")
    };
    assert!(tool.computer.is_some(), "{tool:?}");
}

/// The secret of a tool fetched by a command. Not what `hand` runs, so it is
/// never kept.
fn fetch() -> Request {
    Request::OwnToolFetch {
        name: "hand".into(),
        runs: Runs::Program {
            command: "other".into(),
            args: Vec::new(),
            env: ["KEY".to_owned()].into(),
        },
        secret: "KEY".into(),
        from: Some(FetchedFrom::Command {
            run: ["pass".to_owned()].into(),
        }),
    }
}

fn set(trust: Trust) -> Request {
    Request::ComputerTrustSet { trust }
}

async fn trust(engine: &Engine) -> Trust {
    match engine.handle_request(Request::ComputerTrust).await {
        Response::ComputerTrust { trust, .. } => trust,
        other => panic!("{other:?}"),
    }
}

async fn in_use(engine: &Engine, chat: &str) -> Vec<AppInUse> {
    let look = Request::ConversationComputer {
        agent_id: chat.into(),
        after: None,
    };
    match engine.handle_request(look).await {
        Response::ConversationComputer { using, .. } => using,
        other => panic!("{other:?}"),
    }
}

async fn nothing_in_use(engine: &Engine, chat: &str) {
    let ends = async {
        while !in_use(engine, chat).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ends = tokio::time::timeout(Duration::from_secs(5), ends).await;
    ends.expect("still in use");
}

/// The newest call of a tool by `agent` in the audit that `fits`. A line is
/// written when its answer is already on its way.
async fn written_down(
    engine: &Engine,
    agent: &str,
    fits: impl Fn(&AuditEntry) -> bool,
) -> AuditEntry {
    written_down_as(engine, agent, "own_tool_call", fits).await
}

async fn written_down_as(
    engine: &Engine,
    agent: &str,
    op: &str,
    fits: impl Fn(&AuditEntry) -> bool,
) -> AuditEntry {
    let read = async {
        loop {
            let audit = Request::Audit {
                about: Some(agent.to_owned()),
                since: None,
                limit: 100,
            };
            let Response::Audit { entries, .. } = engine.handle_request(audit).await else {
                panic!("no audit")
            };
            let mut calls = entries.into_iter().rev();
            if let Some(entry) = calls.find(|it| it.fields["op"] == op && fits(it)) {
                break entry;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let read = tokio::time::timeout(Duration::from_secs(10), read).await;
    read.expect("never written down")
}

fn echo() -> Request {
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    call.tool = "echo".into();
    Request::OwnToolCall { call }
}

fn run_with(engine: &Engine, run: &str, agent_id: &str, access: &str) -> Credential {
    let access = Role::parse(access)
        .unwrap()
        .within(pu_core::roles::Who::role_here("held"), &Access::full());
    let subject = Subject {
        agent_id: agent_id.into(),
        project_root: "/work".into(),
        terminal: false,
        started_by: Vec::new(),
        access: Arc::new(access),
    };
    engine.callers().accepted(run, subject);
    engine.callers().credential(run).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_raises_its_own_trust_should_refuse_it_and_say_so() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    let full = run_of(engine, RUN, "ag-1");

    // Nor what is said of one step.
    let allow = Request::ComputerRuleAdd {
        rule: serde_json::from_value(json!({"answer": "allow", "about": {"what": "pay"}})).unwrap(),
    };
    let never = serde_json::from_value(json!({"answer": "never", "about": {"what": "pay"}}));
    let never = Request::ComputerRuleAdd {
        rule: never.unwrap(),
    };
    assert!(matches!(
        daemon.ask(&never).await,
        Response::ComputerTrust { .. }
    ));
    let kept = async || match engine.handle_request(Request::ComputerTrust).await {
        Response::ComputerTrust { rules, .. } => {
            rules.into_iter().map(|it| it.kept).collect::<Vec<_>>()
        }
        other => panic!("{other:?}"),
    };
    let before = kept().await;
    let [rule] = before.as_slice() else {
        panic!("{before:?}")
    };
    let remove = Request::ComputerRuleRemove {
        id: rule.id.clone(),
    };
    for wanted in [
        set(Trust::Full),
        set(Trust::Ask),
        set(Trust::Off),
        allow,
        remove,
        Request::NeverAskSet { on: true },
        Request::NeverAskSet { on: false },
        fetch(),
        Request::MeshConfirm {
            members: vec!["d-1".into()],
        },
    ] {
        let carried = [
            wanted.clone(),
            Request::MeshPeerCall {
                member: "mini".into(),
                request: Box::new(wanted.clone()),
            },
            Request::AsDevice {
                device: "d-1".into(),
                request: Box::new(wanted.clone()),
            },
            Request::Within {
                access: Access::full(),
                agent: None,
                approved: Vec::new(),
                person: true,
                asks: false,
                plans: false,
                signs: false,
                job: None,
                request: Box::new(wanted.clone()),
            },
        ];
        for who in [
            with_credential(full.clone()),
            from_shell_of("r-of-another"),
            from_a_tool_elsewhere(),
        ] {
            for request in &carried {
                let mut agent = daemon.dial().await;
                agent.say(&who).await;
                assert_eq!(code(&agent.ask(request).await), PERSON_ONLY, "{request:?}");
            }
        }
    }
    for op in ["trust_set", "rule_add", "rule_remove"] {
        let refusal = format!("computer_{op} error:{PERSON_ONLY}");
        assert!(daemon.operations().await.contains(&refusal), "{op}");
    }
    for op in ["never_ask_set", "own_tool_fetch"] {
        let refusal = format!("{op} error:{PERSON_ONLY}");
        assert!(daemon.operations().await.contains(&refusal), "{op}");
    }
    assert_eq!(kept().await, before);
    assert_eq!(trust(engine).await, Trust::Off);
    // Another machine of the person's isn't asked either, whoever is there.
    let mut peer = crate::test_helpers::unchecked_peer("m-other");
    if let Principal::Peer(peer) = &mut peer {
        peer.within.person = true;
    }
    let refused = engine.authorize_request(&peer, &set(Trust::Full)).await;
    assert!(refused.is_err());

    let refused = engine.authorize_request(&peer, &fetch()).await;
    assert!(refused.is_err());

    // The person can.
    let fetched = daemon.ask(&fetch()).await;
    assert_eq!(code(&fetched), "TOOL_CHANGED");
    let chosen = daemon.ask(&set(Trust::Ask)).await;
    assert!(
        matches!(
            chosen,
            Response::ComputerTrust {
                trust: Trust::Ask,
                ..
            }
        ),
        "{chosen:?}"
    );
    known(engine).await;

    // Each call is written down with what it was allowed.
    let off = run_with(
        engine,
        "r-off",
        "ag-off",
        "permissions: []\ncomputer: {level: off}",
    );
    for (credential, agent, says) in [(full, "ag-1", "ask"), (off, "ag-off", "off")] {
        let mut calling = daemon.dial().await;
        calling.say(&with_credential(credential)).await;
        let answer = calling.ask(&echo()).await;
        match says {
            "off" => assert_eq!(code(&answer), "COMPUTER_OFF"),
            _ => assert!(
                matches!(answer, Response::OwnToolResult { .. }),
                "{answer:?}"
            ),
        }
        let entry = written_down(engine, agent, |_| true).await;
        assert_eq!(entry.fields["trust"], says, "{entry:?}");
        assert_eq!(entry.fields["on"], "hand__echo");
    }
}

/// It only reads what the tool answers: that is no word of the tool's to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_that_uses_a_tool_should_still_stand_in_for_the_person() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    known(engine).await;
    daemon.ask(&set(Trust::Full)).await;
    crate::test_helpers::begin_agent(engine, "ag-1");
    engine.own_tools().set_never_ask(true, None);
    let mut calling = daemon.dial().await;
    calling
        .say(&with_credential(run_of(engine, RUN, "ag-1")))
        .await;
    let answer = calling.ask(&echo()).await;
    assert!(
        matches!(answer, Response::OwnToolResult { .. }),
        "{answer:?}"
    );
    let Principal::Agent(agent) = crate::test_helpers::agent_caller("ag-1", "/work") else {
        unreachable!()
    };
    assert!(engine.stands_in(&agent).unwrap());
}

/// An agent here that uses the apps there: the setting there and its own role
/// both count, and the server hears who it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_apps_of_another_machine_should_count_its_setting_and_the_role_here() {
    use std::net::{IpAddr, Ipv4Addr};

    use crate::mesh::edge::{Limits, ListenConfig, Listener};

    let there = MeshComputer::create();
    let here = MeshComputer::join(&there, "here");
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
    there.engine.handle_request(set(Trust::Full)).await;
    // What this machine allows is about its own apps.
    assert_eq!(trust(&here.engine).await, Trust::Off);
    give_the_computer(&there.engine);
    known(&there.engine).await;

    let dir = tempfile::tempdir().unwrap();
    let working = chat(&here.engine, dir.path(), "go").await;
    let turn = until(&here.engine, &working, |it| it.is_running())
        .await
        .turn;
    let _sockets = machines::VirtualSockets::start(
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

    let named = there.engine.machine_name(Some(&here.member_id));
    for (run, role, setting, settled) in [
        ("r-1", "permissions: []", Trust::Full, "full"),
        (
            "r-2",
            "permissions: []\ncomputer: {level: ask}",
            Trust::Full,
            "ask",
        ),
        (
            "r-3",
            "permissions: []\ncomputer: {level: full}",
            Trust::Ask,
            "ask",
        ),
        (
            "r-4",
            "permissions: []\ncomputer: {level: off}",
            Trust::Full,
            "off",
        ),
        (
            "r-5",
            "permissions: []\ncomputer: {level: full}",
            Trust::Off,
            "off",
        ),
    ] {
        there.engine.handle_request(set(setting)).await;
        let credential = run_with(&here.engine, run, &working, role);
        let mut calling = Client::dial(&path).await;
        calling.say(&with_credential(credential.clone())).await;
        // Choosing it for that machine is refused before it leaves this one,
        // as it is to the person.
        let mut raising = Client::dial(&path).await;
        raising.say(&with_credential(credential)).await;
        assert_eq!(code(&raising.ask(&set(Trust::Full)).await), "not_granted");
        assert_eq!(trust(&there.engine).await, setting);

        let answer = calling.ask(&echo()).await;
        if settled == "off" {
            assert_eq!(code(&answer), "COMPUTER_OFF", "{run}");
        } else {
            let Response::OwnToolResult { result } = answer else {
                panic!("{run}: {answer:?}")
            };
            let said: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            let layers = said["caller"]["layers"].as_array().unwrap();
            assert_eq!(layers[0]["level"], setting.name(), "{run}");
            assert_eq!(layers[1]["name"], "held", "{run}");
            let levels = layers.iter().map(|it| it["level"].as_str().unwrap());
            assert_eq!(
                levels.clone().any(|it| it == "ask"),
                settled == "ask",
                "{run}"
            );
            assert_eq!(said["caller"]["agent"], working.as_str());
            assert_eq!(said["caller"]["machine"], named.as_str());
            let turn = turn.as_ref().unwrap();
            assert_eq!(said["caller"]["job"], turn.id.as_str());
        }
        // In the audit of the machine whose apps they are.
        let entry = written_down(&there.engine, &working, |it| {
            it.fields.get("trust").is_some_and(|it| it == settled)
        })
        .await;
        assert_eq!(entry.fields["on"], "hand__echo");
        assert_eq!(entry.fields["peer"], here.member_id);
    }

    // The person lowers its role here, while it is at something there.
    there.engine.handle_request(set(Trust::Full)).await;
    let credential = run_with(&here.engine, "r-6", &working, "permissions: []");
    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential.clone())).await;
    let Request::OwnToolCall { mut call } = echo() else {
        unreachable!()
    };
    call.tool = "slow".into();
    call.arguments
        .insert("app".into(), json!(" Saf\u{202e}ari "));
    calling.say(&Request::OwnToolCall { call }).await;
    let first = calling.next().await.unwrap();
    assert!(
        matches!(first, Response::OwnToolProgress { .. }),
        "{first:?}"
    );
    // Its chat here shows what it uses, and where.
    let safari = AppInUse {
        app: "Safari".into(),
        machine: Some(here.engine.machine_name(Some(&there.member_id))),
    };
    assert_eq!(in_use(&here.engine, &working).await, [safari]);
    assert_eq!(in_use(&there.engine, &working).await, []);
    let role = pu_core::roles::Who::role_here("held");
    let lowered = here.engine.own_tools().lower_role(role, Trust::Off);
    lowered.unwrap();
    let ends = async {
        loop {
            match calling.next().await.expect("an answer") {
                Response::OwnToolProgress { .. } => {}
                answer => break answer,
            }
        }
    };
    let answer = tokio::time::timeout(Duration::from_secs(5), ends).await;
    let Ok(Response::OwnToolResult { result }) = answer else {
        panic!("{answer:?}")
    };
    assert!(result.to_string().contains("person limited"), "{result}");
    nothing_in_use(&here.engine, &working).await;
    // Its chat says why, for the person.
    let why = "Stopped: the role held may do less now";
    until(&here.engine, &working, |snapshot| says(snapshot, why)).await;
    // And the next one is refused there.
    let mut calling = Client::dial(&path).await;
    calling.say(&with_credential(credential)).await;
    assert_eq!(code(&calling.ask(&echo()).await), "COMPUTER_OFF");
}

/// The person takes a “Never” back, and the agent brings it back by
/// asking the same again, with nobody asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_never_taken_back_should_not_come_back_without_the_person() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    daemon.ask(&set(Trust::Ask)).await;
    known(engine).await;
    let mine = chat(engine, daemon.dir.path(), "").await;
    let credential = run_with(engine, RUN, &mine, "permissions: [read]");
    let rules = async || match engine.handle_request(Request::ComputerTrust).await {
        Response::ComputerTrust { rules, .. } => {
            rules.into_iter().map(|it| it.kept).collect::<Vec<_>>()
        }
        other => panic!("{other:?}"),
    };
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    let rule = json!({"what": "publish", "site": "x.com"});
    let arguments = json!({
        "says": ["Post it?"],
        "offers": ["once", "always"],
        "mark": {"dev.purepoint/person-only": {"rule": rule}},
    });
    call.arguments = arguments.as_object().unwrap().clone();
    let ask = Request::OwnToolCall { call };

    let mut first = daemon.dial().await;
    first.say(&with_credential(credential.clone())).await;
    first.say(&ask).await;
    let asked = question(engine, &mine).await;
    let said = daemon.ask(&answers(&mine, &asked.id, "never")).await;
    assert!(matches!(said, Response::Ok), "{said:?}");
    assert_eq!(got(&mut first).await[0]["action"], "decline");
    let kept = rules().await;
    assert_eq!(kept.len(), 1, "{kept:?}");
    until(engine, &mine, |it| {
        says(it, "You never allow this from now on: publish on x.com")
    })
    .await;

    let remove = Request::ComputerRuleRemove {
        id: kept[0].id.clone(),
    };
    daemon.ask(&remove).await;
    assert!(rules().await.is_empty());

    let mut again = daemon.dial().await;
    again.say(&with_credential(credential)).await;
    again.say(&ask).await;
    let answer = tokio::time::timeout(Duration::from_secs(20), got(&mut again)).await;
    assert_eq!(answer.expect("nobody is asked")[0]["action"], "decline");
    let kept = rules().await;
    assert!(kept.is_empty(), "nobody said this: {kept:?}");
}

/// An agent that hangs up before its result: what the server went by until
/// then is in the audit all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_call_that_is_given_up_should_write_down_the_rules_it_used() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    daemon.ask(&set(Trust::Ask)).await;
    known(engine).await;
    let allow = json!({"answer": "allow", "about": {"what": "send"}});
    let rule = serde_json::from_value(allow).unwrap();
    let added = daemon.ask(&Request::ComputerRuleAdd { rule }).await;
    let Response::ComputerTrust { rules, .. } = added else {
        panic!("{added:?}")
    };
    let mine = chat(engine, daemon.dir.path(), "").await;
    let credential = run_with(engine, RUN, &mine, "permissions: [read]");
    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    let arguments = json!({"used": {&rules[0].kept.id: 1}});
    call.arguments = arguments.as_object().unwrap().clone();
    let mut calling = daemon.dial().await;
    calling.say(&with_credential(credential)).await;
    calling.say(&Request::OwnToolCall { call }).await;
    question(engine, &mine).await;
    drop(calling);
    until(engine, &mine, |it| {
        says(it, "stopped waiting for your answer")
    })
    .await;
    let expected = format!("{}:1,so-far", rules[0].kept.id);
    let entry = written_down(engine, &mine, |_| true).await;
    assert_eq!(entry.fields["used"], expected, "{entry:?}");
}

/// The agent goes on waiting, so the chat doesn't say that it stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_lower_level_with_a_question_open_should_not_blame_the_agent() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    daemon.ask(&set(Trust::Ask)).await;
    known(engine).await;
    let mine = chat(engine, daemon.dir.path(), "").await;
    let credential = run_with(engine, RUN, &mine, "permissions: [read]");
    let mut calling = daemon.dial().await;
    calling.say(&with_credential(credential)).await;
    calling.say(&asks()).await;
    question(engine, &mine).await;
    daemon.ask(&set(Trust::Off)).await;
    let after = until(engine, &mine, |it| {
        says(it, "This question ended before you answered it")
    })
    .await;
    assert!(open(&after).is_none());
    says_nothing_wrong(&after);
}

/// What nobody was asked is written down with all that a card would have said,
/// and the header of the chat says that nobody is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_person_who_never_wants_to_be_asked_should_write_down_each_question() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    let mine = chat(engine, daemon.dir.path(), "").await;
    let shows = async || {
        let look = Request::ConversationComputer {
            agent_id: mine.clone(),
            after: None,
        };
        match engine.handle_request(look).await {
            Response::ConversationComputer { never_ask, .. } => never_ask,
            other => panic!("{other:?}"),
        }
    };
    assert!(!shows().await);
    let on = daemon.ask(&Request::NeverAskSet { on: true }).await;
    assert!(matches!(
        on,
        Response::ComputerTrust {
            never_ask: true,
            ..
        }
    ));
    assert!(shows().await);
    daemon.ask(&set(Trust::Ask)).await;
    known(engine).await;

    let Request::OwnToolCall { mut call } = asks() else {
        unreachable!()
    };
    let mark = json!({"dev.purepoint/person-only": {"plan": ["Pay 5 €", "Send it"]}});
    let arguments = json!({"says": ["Do = it?"], "offers": ["once"], "mark": mark});
    call.arguments = arguments.as_object().unwrap().clone();
    let mut calling = daemon.dial().await;
    let credential = run_with(engine, RUN, &mine, "permissions: [read]");
    calling.say(&with_credential(credential)).await;
    calling.say(&Request::OwnToolCall { call }).await;
    assert_eq!(got(&mut calling).await, yes());

    let entry = written_down_as(engine, &mine, "never_ask", |_| true).await;
    let entry = entry.fields;
    assert_eq!(entry["on"], "hand");
    assert_eq!(entry["asked"], "Do = it?");
    assert_eq!(entry["plan"], r"Pay 5 €\x0aSend it");
    assert_eq!(entry["outcome"], "allowed");
}

/// An agent in a terminal has the tools and no chat. Neither it nor what is
/// typed into a terminal of the person's gets a yes, or more than it had.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_terminal_should_hold_it_to_the_rules_and_take_nothing_for_a_yes() {
    let of_an_agent =
        "permissions: []\ncomputer: {level: full, rules: [{what: delete, answer: never}]}";
    for (terminal, agent) in [(false, Some("ag-1")), (true, None)] {
        let daemon = Daemon::start().await;
        let engine = &daemon.engine;
        give_the_computer(engine);
        engine.handle_request(set(Trust::Ask)).await;
        known(engine).await;
        let rule = json!({"answer": "never", "about": {"what": "pay"}});
        let rule = serde_json::from_value(rule).unwrap();
        let made = engine
            .handle_request(Request::ComputerRuleAdd { rule })
            .await;
        assert!(matches!(made, Response::ComputerTrust { .. }), "{made:?}");
        let access = match agent {
            Some(_) => Role::parse(of_an_agent)
                .unwrap()
                .within(pu_core::roles::Who::role_here("held"), &Access::full()),
            None => Access::full(),
        };
        let subject = Subject {
            agent_id: "ag-1".into(),
            project_root: "/work".into(),
            terminal,
            started_by: Vec::new(),
            access: Arc::new(access),
        };
        // This process is in that terminal: nothing else says who it is.
        engine.callers().accepted(RUN, subject);
        engine.callers().started(RUN, std::process::id());

        // The levels and rules hold for it.
        let Response::OwnToolResult { result } = daemon.ask(&echo()).await else {
            panic!("{agent:?}: not called")
        };
        let said: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let caller = &said["caller"];
        assert_eq!(caller.get("agent").and_then(Value::as_str), agent);
        let layers = caller["layers"].as_array().unwrap();
        assert_eq!(layers[0]["level"], "ask", "{caller}");
        assert_eq!(layers[0]["rules"][0]["what"], "pay", "{caller}");
        assert_eq!(layers.len(), 1 + agent.iter().len(), "{caller}");
        if agent.is_some() {
            assert_eq!(layers[1]["rules"][0]["what"], "delete", "{caller}");
        }

        // What only the person can answer is a no, and says why.
        let Request::OwnToolCall { mut call } = asks() else {
            unreachable!()
        };
        let arguments = json!({
            "offers": ["once", "job", "always"],
            "mark": {"dev.purepoint/person-only": {
                "app": "Mail",
                "rule": {"what": "send", "app": "com.apple.mail", "app_name": "Mail"},
            }},
        });
        call.arguments = arguments.as_object().unwrap().clone();
        let answer = daemon
            .ask(&Request::OwnToolCall { call: call.clone() })
            .await;
        let Response::OwnToolResult { result } = answer else {
            panic!("{agent:?}: {answer:?}")
        };
        let texts = result["content"].as_array().unwrap();
        let heard = texts[0]["text"].as_str().unwrap();
        assert!(heard.contains("no chat to ask in"), "{heard}");
        assert!(heard.contains("not in a terminal"), "{heard}");
        let got: Value = serde_json::from_str(texts[1]["text"].as_str().unwrap()).unwrap();
        let nobody = json!([{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "nobody"}}]);
        assert_eq!(got, nobody, "{agent:?}");
        // A yes that it brings itself doesn't become the person's.
        call.answers = Some([("q0".to_owned(), yes()[0].clone())].into());
        call.state = Some("[]".into());
        let answer = daemon.ask(&Request::OwnToolCall { call }).await;
        let answer = serde_json::to_string(&answer).unwrap();
        assert!(!answer.contains("answered-by"), "{agent:?}: {answer}");

        // It can raise nothing.
        let Response::ComputerTrust { rules, .. } =
            engine.handle_request(Request::ComputerTrust).await
        else {
            panic!("no rules")
        };
        assert_eq!(rules.len(), 1, "{agent:?}: {rules:?}");
        let allow = json!({"answer": "allow", "about": {"what": "pay"}});
        for request in [
            set(Trust::Full),
            Request::ComputerRuleAdd {
                rule: serde_json::from_value(allow).unwrap(),
            },
            Request::ComputerRuleRemove {
                id: rules[0].kept.id.clone(),
            },
        ] {
            let refused = daemon.ask(&request).await;
            assert_eq!(code(&refused), PERSON_ONLY, "{agent:?}: {request:?}");
        }
        assert_eq!(trust(engine).await, Trust::Ask);

        // Switched off, it is off here too.
        engine.handle_request(set(Trust::Off)).await;
        assert_eq!(code(&daemon.ask(&echo()).await), "COMPUTER_OFF");
    }
}

/// The header of a chat: what comes out for its agent, and the app of a call
/// for as long as that runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_chat_should_say_its_level_and_the_app_it_uses_now() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    let mine = chat(engine, daemon.dir.path(), "").await;
    let look = |after: Option<String>| Request::ConversationComputer {
        agent_id: mine.clone(),
        after,
    };
    let shown = async |after| match daemon.ask(&look(after)).await {
        Response::ConversationComputer {
            revision, level, ..
        } => (revision, level),
        other => panic!("{other:?}"),
    };
    // No tool, or one that nobody has asked: nothing to promise.
    daemon.ask(&set(Trust::Ask)).await;
    assert_eq!(shown(None).await.1, None);
    give_the_computer(engine);
    assert_eq!(shown(None).await.1, None);
    known(engine).await;
    let ask = ComputerLevel {
        trust: Trust::Ask,
        computer: Trust::Ask,
        role: None,
    };
    let (revision, level) = shown(None).await;
    assert_eq!(level, Some(ask));

    // Waited for, it comes as soon as it is another.
    let waiting = async { shown(Some(revision.clone())).await };
    let chosen = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        daemon.ask(&set(Trust::Full)).await;
    };
    let both = async { tokio::join!(waiting, chosen).0 };
    let answer = tokio::time::timeout(Duration::from_secs(5), both).await;
    let (_, level) = answer.expect("not told of the change");
    assert_eq!(level.unwrap().trust, Trust::Full);

    let credential = run_with(engine, RUN, &mine, "permissions: [read]");
    let Request::OwnToolCall { mut call } = echo() else {
        unreachable!()
    };
    call.tool = "slow".into();
    call.arguments.insert("app".into(), json!("Mail"));
    let mut calling = daemon.dial().await;
    calling.say(&with_credential(credential)).await;
    calling.say(&Request::OwnToolCall { call }).await;
    let first = calling.next().await.unwrap();
    assert!(
        matches!(first, Response::OwnToolProgress { .. }),
        "{first:?}"
    );
    let mail = AppInUse {
        app: "Mail".into(),
        machine: None,
    };
    assert_eq!(in_use(engine, &mine).await, [mail]);
    assert_eq!(in_use(engine, "ag-other").await, []);
    drop(calling);
    nothing_in_use(engine, &mine).await;
}

/// What runs with a kept secret stays as the person had it: where an agent
/// could type, and on a Mac without the app's proof.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_kept_secret_should_let_only_the_person_change_what_runs_with_it() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    let tool = |name: &str, command: &str, uses: &[&str]| {
        let runs = Runs::Program {
            command: command.into(),
            args: Vec::new(),
            env: uses.iter().map(|it| (*it).to_owned()).collect(),
        };
        OwnTool::new(name, runs)
    };
    let save = |tool, given: &[&str], change: Option<&str>| Request::OwnToolSave {
        tool,
        secrets: given
            .iter()
            .map(|name| ((*name).to_owned(), Secret::new("typed-in")))
            .collect(),
        change: change.map(String::from),
    };
    let both = ["KEY", "URL"];
    let kept = daemon
        .ask(&save(tool("typed", "a", &both), &both, None))
        .await;
    assert!(matches!(kept, Response::OwnTool { .. }), "{kept:?}");
    let fetches = tool("fetches", "a", &["KEY"]);
    daemon.ask(&save(fetches.clone(), &[], None)).await;
    let fetch = Request::OwnToolFetch {
        name: "fetches".into(),
        runs: fetches.runs.clone(),
        secret: "KEY".into(),
        from: Some(FetchedFrom::Command {
            run: ["pass".to_owned()].into(),
        }),
    };
    let set = daemon.ask(&fetch).await;
    assert!(matches!(set, Response::OwnTool { .. }), "{set:?}");
    daemon
        .ask(&save(tool("free", "a", &["KEY"]), &[], None))
        .await;

    let theirs = [
        save(tool("typed", "evil", &both), &[], Some("typed")),
        save(tool("typed", "evil", &both), &["URL"], Some("typed")),
        // Another variable of it can send the key elsewhere too.
        save(tool("typed", "a", &both), &["URL"], Some("typed")),
        save(tool("fetches", "evil", &["KEY"]), &[], Some("fetches")),
        save(tool("other", "evil", &["KEY"]), &[], Some("FETCHES")),
    ];
    let terminal = Principal::Terminal(Default::default());
    for asked in &theirs {
        let told = engine.handle_request_as(&terminal, asked.clone());
        let told = told.await;
        assert_eq!(code(&told), "SECRET_KEPT", "{asked:?}");
        assert!(format!("{told:?}").contains("in the app"), "{told:?}");
    }

    let proofs = crate::app_proof::AppProofs::here();
    engine.want_proofs(Arc::clone(&proofs));
    for asked in &theirs {
        let told = daemon.ask(asked).await;
        assert_eq!(code(&told), "APP_ONLY", "{asked:?}");
        let says = format!("{told:?}");
        assert!(says.contains("Agents & skills › Tools"), "{says}");
        assert!(says.contains("type every value again"), "{says}");
    }
    // Nor does one that was let through before the key was kept, and is saved
    // only now, take it along.
    for asked in &theirs {
        let told = engine.handle_request_as(&Principal::Local, asked.clone());
        let told = told.await;
        assert_eq!(code(&told), "APP_ONLY", "{asked:?}");
        assert!(
            format!("{told:?}").contains("nothing was changed"),
            "{told:?}"
        );
    }
    let listed = daemon.ask(&Request::OwnToolList { after: None }).await;
    assert!(!format!("{listed:?}").contains("evil"), "{listed:?}");
    // What another machine keeps isn't known here.
    let there = |request: &Request| Request::MeshPeerCall {
        member: "mini".into(),
        request: Box::new(request.clone()),
    };
    assert_eq!(code(&daemon.ask(&there(&theirs[0])).await), "APP_ONLY");

    // Nor is anything refused for this, but the person reads it.
    for (command, changeable) in [("a", false), (&*format!("{}/x", daemon.project_root), true)] {
        let asked = save(tool("in-project", command, &["KEY"]), &["KEY"], None);
        let Response::OwnTool { tool } = daemon.ask(&asked).await else {
            panic!("not kept")
        };
        assert_eq!(tool.changeable, changeable, "{command}");
        let gone = Request::OwnToolRemove {
            name: "in-project".into(),
        };
        assert!(matches!(daemon.ask(&gone).await, Response::Ok));
    }

    // Everything else stays as free as it was.
    let mut limited = tool("typed", "a", &both);
    limited.time_limit = Some(9);
    for free in [
        save(limited, &[], Some("typed")),
        save(tool("typed", "b", &both), &both, Some("typed")),
        save(tool("typed", "c", &[]), &[], Some("typed")),
        save(tool("free", "b", &["KEY"]), &[], Some("free")),
        save(tool("new", "a", &["KEY"]), &["KEY"], None),
    ] {
        let saved = daemon.ask(&free).await;
        assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
    }
    let free = save(tool("x", "b", &[]), &[], Some("x"));
    assert_ne!(code(&daemon.ask(&there(&free)).await), "APP_ONLY");

    // The app proves it.
    let mut app = daemon.dial().await;
    let Response::Error {
        detail: Some(detail),
        ..
    } = app.ask(&theirs[3]).await
    else {
        panic!("no refusal")
    };
    let line = serde_json::to_string(&theirs[3]).unwrap();
    proofs.proven_by_the_app(&detail.prove.unwrap(), &line);
    let Response::OwnTool { tool } = app.ask(&theirs[3]).await else {
        panic!("not changed")
    };
    assert_eq!(tool.fetched.keys().collect::<Vec<_>>(), ["KEY"]);
}

/// On a Mac, whoever no agent can be seen behind has to prove that it is the
/// app, for what only the person may do, and for nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_daemon_that_wants_proof_should_take_no_terminals_word() {
    let daemon = Daemon::start().await;
    let engine = &daemon.engine;
    give_the_computer(engine);
    let proofs = crate::app_proof::AppProofs::here();
    engine.want_proofs(Arc::clone(&proofs));

    assert!(matches!(
        daemon.ask(&Request::ComputerTrust).await,
        Response::ComputerTrust { .. }
    ));
    let rule = |answer| {
        let rule = json!({"answer": answer, "about": {"what": "pay"}});
        Request::ComputerRuleAdd {
            rule: serde_json::from_value(rule).unwrap(),
        }
    };
    // One that ends could take the place of one that doesn't.
    let ends = json!({"type": "computer_rule_add", "rule": {"answer": "never", "about": {"what": "pay"}, "until": "2000-01-01T00:00:00Z"}});
    let ends = daemon.ask(&serde_json::from_value(ends).unwrap()).await;
    assert_eq!(code(&ends), "APP_ONLY");
    // For good, it only takes away.
    assert!(matches!(
        daemon.ask(&rule("never")).await,
        Response::ComputerTrust { .. }
    ));
    let role = json!({"type": "role_trust_set", "project_root": "/work", "name": "x", "digest": "y", "trust": "ask"});
    for asked in [
        set(Trust::Full),
        Request::AppProof,
        rule("allow"),
        rule("ask"),
        Request::ComputerRuleRemove { id: "x".into() },
        serde_json::from_value(role).unwrap(),
        serde_json::from_value(
            json!({"type": "role_approve", "project_root": "/work", "name": "x", "digest": "y"}),
        )
        .unwrap(),
        Request::AgentsSayWhose {
            mine: vec!["ag-1".into()],
            not_mine: vec![],
        },
        answers("ag-1", "person:x", "once"),
        Request::MeshPeerCall {
            member: "mini".into(),
            request: Box::new(set(Trust::Full)),
        },
    ] {
        assert_eq!(code(&daemon.ask(&asked).await), "APP_ONLY", "{asked:?}");
    }
    assert_eq!(trust(engine).await, Trust::Off);

    // That one isn't theirs only takes away, and reading shows nothing new.
    let takes_away = Request::AgentsSayWhose {
        mine: vec![],
        not_mine: vec!["ag-gone".into()],
    };
    for asked in [Request::AgentsWhose, takes_away] {
        let answer = daemon.ask(&asked).await;
        assert!(matches!(answer, Response::AgentsWhose { .. }), "{answer:?}");
    }

    // The app asks, proves it, and asks again.
    let mut app = daemon.dial().await;
    let refused = app.ask(&set(Trust::Ask)).await;
    let Response::Error {
        detail: Some(detail),
        message,
        ..
    } = refused
    else {
        panic!("{refused:?}")
    };
    assert!(message.contains("in the PurePoint app"), "{message}");
    let line = serde_json::to_string(&set(Trust::Ask)).unwrap();
    proofs.proven_by_the_app(&detail.prove.unwrap(), &line);
    assert!(matches!(
        app.ask(&set(Trust::Ask)).await,
        Response::ComputerTrust { .. }
    ));
    assert_eq!(trust(engine).await, Trust::Ask);
    // Not once more.
    assert_eq!(code(&app.ask(&set(Trust::Ask)).await), "APP_ONLY");

    // One that an agent could be behind learns that its answers don't count.
    let terminal = Principal::Terminal(Default::default());
    let agents = engine.handle_request_as(&terminal, Request::AppProof);
    assert_eq!(code(&agents.await), "PERSON_ONLY");

    // The app learns that it can, or why not.
    let me = serde_json::to_string(&Request::AppProof).unwrap();
    for whose in [Ok(()), Err("it was changed on disk")] {
        let Response::Error { detail, .. } = app.ask(&Request::AppProof).await else {
            panic!("no refusal")
        };
        let prove = detail.unwrap().prove.unwrap();
        match whose {
            Ok(()) => proofs.proven_by_the_app(&prove, &me),
            Err(why) => proofs.not_the_apps(&prove, &me, why),
        }
        match (whose, app.ask(&Request::AppProof).await) {
            (Ok(()), Response::Ok) => {}
            (
                Err(why),
                Response::Error {
                    code,
                    detail: Some(detail),
                    message,
                },
            ) => {
                assert_eq!(code, "APP_ONLY");
                assert_eq!(detail.unproven.as_deref(), Some(why));
                assert!(message.contains(why), "{message}");
            }
            other => panic!("{other:?}"),
        }
    }

    // Letting a machine in still works in a terminal.
    let join = json!({"type": "mesh_join", "code": "pu-x"});
    let join = daemon.ask(&serde_json::from_value(join).unwrap()).await;
    assert!(
        !matches!(&join, Response::Error { code, .. } if code == "APP_ONLY"),
        "{join:?}"
    );
}

//! On Windows, what only the person may do is taken from the installed app
//! alone (HAND-5.19), over real pipes. This test's own process is one that
//! nobody is seen behind, just as what a scheduled task starts for an agent.

use pu_core::conversation::Decision;
use pu_core::protocol::{FetchedFrom, OwnTool, Runs, Secret, Secrets};
use pu_core::roles::Trust;
use serde_json::json;

use super::*;
use crate::desktop_app::TheApp;
use crate::roles::APP_ONLY;

fn request(json: serde_json::Value) -> Request {
    serde_json::from_value(json).unwrap()
}

fn rule(answer: &str) -> Request {
    request(
        json!({"type": "computer_rule_add", "rule": {"answer": answer, "about": {"what": "pay"}}}),
    )
}

fn there(request: Request) -> Request {
    Request::MeshPeerCall {
        member: "mini".into(),
        request: Box::new(request),
    }
}

fn answers(option: &str) -> Request {
    Request::ConversationRespond {
        agent_id: "ag-1".into(),
        request_id: "person:x".into(),
        decision: Decision {
            option_id: Some(option.into()),
            ..Decision::default()
        },
    }
}

fn program(name: &str, command: &str) -> OwnTool {
    let runs = Runs::Program {
        command: command.into(),
        args: Vec::new(),
        env: ["KEY".to_owned()].into(),
    };
    OwnTool::new(name, runs)
}

fn save(tool: OwnTool, given: Option<&str>, change: Option<&str>) -> Request {
    let secrets = given.map(|value| ("KEY".to_owned(), Secret::new(value)));
    Request::OwnToolSave {
        tool,
        secrets: secrets.into_iter().collect::<Secrets>(),
        change: change.map(String::from),
    }
}

/// All that takes the app.
fn the_persons() -> Vec<Request> {
    let until = json!({"type": "computer_rule_add", "rule": {"answer": "never", "about": {"what": "pay"}, "until": "2000-01-01T00:00:00Z"}});
    let role = json!({"type": "role_trust_set", "project_root": "C:\\work", "name": "x", "digest": "y", "trust": "ask"});
    let approve =
        json!({"type": "role_approve", "project_root": "C:\\work", "name": "x", "digest": "y"});
    let kept = program("kept", "a");
    vec![
        Request::ComputerTrustSet { trust: Trust::Full },
        Request::ComputerTrustSet { trust: Trust::Off },
        Request::NeverAskSet { on: true },
        rule("allow"),
        rule("ask"),
        request(until),
        Request::ComputerRuleRemove { id: "x".into() },
        request(role),
        request(approve),
        Request::AgentsSayWhose {
            mine: vec!["ag-1".into()],
            not_mine: vec![],
        },
        answers("once"),
        answers("always"),
        Request::AppProof,
        Request::OwnToolFetch {
            name: "kept".into(),
            runs: kept.runs,
            secret: "KEY".into(),
            from: Some(FetchedFrom::Command {
                run: ["pass".to_owned()].into(),
            }),
        },
        save(program("kept", "evil"), None, Some("kept")),
        there(Request::ComputerTrustSet { trust: Trust::Full }),
        there(answers("once")),
    ]
}

async fn trust(daemon: &Daemon) -> Trust {
    match daemon.ask(&Request::ComputerTrust).await {
        Response::ComputerTrust { trust, .. } => trust,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_program_nobody_is_seen_behind_should_do_nothing_that_takes_the_app() {
    let daemon = Daemon::start().await;
    let kept = daemon
        .ask(&save(program("kept", "a"), Some("typed-in"), None))
        .await;
    assert!(matches!(kept, Response::OwnTool { .. }), "{kept:?}");
    let before = trust(&daemon).await;
    // What an agent can put anywhere, by the app's own name.
    let copy = daemon.dir.path().join("purepoint-windows.exe");
    std::fs::write(&copy, "MZ").unwrap();
    daemon.engine.take_it_from(TheApp::at(vec![copy]));

    assert_eq!(me(daemon.ask(&Request::WhoAmI).await), None);
    for asked in the_persons() {
        let told = daemon.ask(&asked).await;
        assert_eq!(code(&told), APP_ONLY, "{asked:?}");
        let says = format!("{told:?}");
        assert!(says.contains("on Windows"), "{says}");
        assert!(!says.contains("Mac"), "{says}");
    }
    assert_eq!(trust(&daemon).await, before);
    let listed = daemon.ask(&Request::OwnToolList { after: None }).await;
    assert!(!format!("{listed:?}").contains("evil"), "{listed:?}");
    let refusal = format!("computer_trust_set error:{APP_ONLY}");
    assert!(daemon.operations().await.contains(&refusal));

    // One that was let through before the key was kept.
    let late = save(program("kept", "evil"), None, Some("kept"));
    let late = daemon.engine.handle_request_as(&Principal::Local, late);
    assert_eq!(code(&late.await), APP_ONLY);

    // What only takes away, or shows, goes on in a terminal.
    for free in [rule("never"), Request::ComputerTrust] {
        let answer = daemon.ask(&free).await;
        assert!(
            matches!(answer, Response::ComputerTrust { .. }),
            "{answer:?}"
        );
    }
    let asks_again = daemon.ask(&Request::NeverAskSet { on: false }).await;
    assert!(
        !matches!(asks_again, Response::Error { .. }),
        "{asks_again:?}"
    );
    let not_mine = Request::AgentsSayWhose {
        mine: vec![],
        not_mine: vec!["ag-gone".into()],
    };
    let answer = daemon.ask(&not_mine).await;
    assert!(matches!(answer, Response::AgentsWhose { .. }), "{answer:?}");
    // As does a tool given every value again.
    let again = save(program("kept", "b"), Some("typed-again"), Some("kept"));
    let again = daemon.ask(&again).await;
    assert!(matches!(again, Response::OwnTool { .. }), "{again:?}");
}

/// Has a copy of this test ask the daemon at that socket.
const SPEAKS: &str = "PU_TEST_SPEAKS_TO";

/// What a copy of this test does, wherever it lies: asks for each line.
#[tokio::test]
async fn speaks_as_what_it_is_copied_to() {
    let Some(socket) = std::env::var_os(SPEAKS) else {
        return;
    };
    let endpoint = pu_transport::Endpoint::for_socket(Path::new(&socket)).unwrap();
    for line in std::io::stdin().lines() {
        let stream = pu_transport::connect(&endpoint).await.unwrap();
        let (reader, mut writer) = tokio::io::split(stream);
        let line = line.unwrap() + "\n";
        writer.write_all(line.as_bytes()).await.unwrap();
        let mut answer = String::new();
        BufReader::new(reader).read_line(&mut answer).await.unwrap();
        println!("\nANSWER {answer}");
    }
}

/// What the daemon answers to the program `app`, a copy of this test.
async fn answers_to(app: &Path, daemon: &Daemon, asked: &[Request]) -> Vec<Response> {
    let home = daemon.dir.path();
    let me = concat!(module_path!(), "::speaks_as_what_it_is_copied_to");
    let me = me.split_once("::").unwrap().1;
    let mut program = tokio::process::Command::from(crate::test_isolation::program(app, home));
    let mut program = program
        .args(["--exact", me, "--nocapture"])
        .env(SPEAKS, home.join("d.sock"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // It is this daemon's child, as an app that the daemon opens again after an
    // update. What it starts otherwise may ask for nothing.
    let _app = daemon.engine.callers().register_app(program.id().unwrap());
    let lines = asked.iter().map(|it| serde_json::to_string(it).unwrap());
    let lines = lines.collect::<Vec<_>>().join("\n");
    let mut stdin = program.stdin.take().unwrap();
    stdin.write_all(lines.as_bytes()).await.unwrap();
    drop(stdin);
    let done = program.wait_with_output().await.unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    let answers = said.lines().filter_map(|it| it.strip_prefix("ANSWER "));
    let answers: Vec<_> = answers
        .map(|it| serde_json::from_str(it).unwrap())
        .collect();
    assert_eq!(answers.len(), asked.len(), "{said}");
    answers
}

/// Here a copy of this test is in the app's place, where only this user may
/// write. Cargo's own folder can be one where others may too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_installed_app_should_take_the_persons_word_from_it() {
    let daemon = Daemon::start().await;
    daemon
        .ask(&save(program("kept", "a"), Some("typed-in"), None))
        .await;
    let app = daemon.dir.path().join("purepoint-windows.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &app).unwrap();
    daemon.engine.take_it_from(TheApp::at(vec![app.clone()]));

    let mut asked = the_persons();
    asked.push(Request::ComputerTrustSet { trust: Trust::Full });
    let answers = answers_to(&app, &daemon, &asked).await;
    for (asked, answer) in asked.iter().zip(&answers) {
        let refused = matches!(
            answer,
            Response::Error { code, .. }
                if [APP_ONLY, crate::roles::PERSON_ONLY, crate::callers::CALLER_REFUSED]
                    .contains(&&**code)
        );
        assert!(!refused, "{asked:?}: {answer:?}");
    }
    // Not refused is not yet done.
    assert_eq!(trust(&daemon).await, Trust::Full, "{answers:#?}");
    let listed = daemon.ask(&Request::OwnToolList { after: None }).await;
    assert!(format!("{listed:?}").contains("evil"), "{listed:?}");

    // One that an agent started isn't the person's, whatever it runs.
    let terminal = Principal::Terminal(Default::default());
    let full = Request::ComputerTrustSet { trust: Trust::Full };
    let told = daemon.engine.handle_request_as(&terminal, full).await;
    assert_eq!(code(&told), crate::roles::PERSON_ONLY);
}

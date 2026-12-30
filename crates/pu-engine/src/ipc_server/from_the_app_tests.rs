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

/// The folder where a copy of this test finds what to ask, and answers.
const SPEAKS: &str = "PU_TEST_SPEAKS_IN";
/// Set for one that only starts the copy that speaks, and ends.
const STEPS_ASIDE: &str = "PU_TEST_STEPS_ASIDE";
/// None of them is left for longer.
const WITHIN: Duration = Duration::from_secs(60);

/// What a copy of this test does, wherever it lies: asks for each line.
#[tokio::test]
async fn speaks_as_what_it_is_copied_to() {
    let Some(folder) = std::env::var_os(SPEAKS).map(std::path::PathBuf::from) else {
        return;
    };
    if std::env::var_os(STEPS_ASIDE).is_some() {
        let mut speaks = std::process::Command::new(std::env::current_exe().unwrap());
        let speaks = speaks.args(std::env::args_os().skip(1));
        #[allow(clippy::zombie_processes, reason = "it is left with nobody behind it")]
        let _speaker = speaks.env_remove(STEPS_ASIDE).spawn().unwrap();
        return;
    }
    let speaks = async {
        let asked = until("something to ask", || {
            std::fs::read_to_string(folder.join("asked")).ok()
        });
        let socket = folder.with_file_name("d.sock");
        let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
        let mut answers = format!("{}\n", std::process::id());
        for line in asked.await.lines() {
            let stream = pu_transport::connect(&endpoint).await.unwrap();
            let (reader, mut writer) = tokio::io::split(stream);
            let line = format!("{line}\n");
            writer.write_all(line.as_bytes()).await.unwrap();
            let mut reader = BufReader::new(reader);
            reader.read_line(&mut answers).await.unwrap();
        }
        put(&folder, "answers", &answers);
    };
    tokio::time::timeout(WITHIN, speaks).await.unwrap();
}

/// A file that is there once it is whole.
fn put(folder: &Path, name: &str, text: &str) {
    let written = folder.join("written");
    std::fs::write(&written, text).unwrap();
    pu_core::fs_retry::rename(&written, folder.join(name)).unwrap();
}

async fn until<T>(what: &str, is: impl Fn() -> Option<T>) -> T {
    let looks = async {
        loop {
            if let Some(it) = is() {
                return it;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let looked = tokio::time::timeout(WITHIN, looks).await;
    looked.unwrap_or_else(|_| panic!("never: {what}"))
}

/// Nobody holds the process `pid` any more, which began at `began`.
async fn is_gone(pid: u32, began: Option<std::time::SystemTime>) {
    until("a process is gone", || {
        let now = crate::win_proc::process_start_time(pid);
        (now.is_none() || now != began).then_some(())
    })
    .await;
}

/// What the daemon answers to the program `app`, a copy of this test. As one
/// that the person opened, it isn't the daemon's child, which this test's
/// would be: whoever started it is gone before it asks.
async fn answers_to(app: &Path, daemon: &Daemon, asked: &[Request]) -> Vec<Response> {
    let home = daemon.dir.path();
    let folder = tempfile::tempdir_in(home).unwrap();
    let me = concat!(module_path!(), "::speaks_as_what_it_is_copied_to");
    let me = me.split_once("::").unwrap().1;
    let mut between = tokio::process::Command::from(crate::test_isolation::program(app, home));
    let mut between = between
        .args(["--exact", me])
        .env(SPEAKS, folder.path())
        .env(STEPS_ASIDE, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = between.id().unwrap();
    let began = crate::win_proc::process_start_time(pid);
    assert!(between.wait().await.unwrap().success());
    // While anybody holds one that ended, its children are still seen to come
    // from it.
    drop(between);
    is_gone(pid, began).await;

    let lines = asked.iter().map(|it| serde_json::to_string(it).unwrap());
    put(
        folder.path(),
        "asked",
        &lines.collect::<Vec<_>>().join("\n"),
    );
    let answers = until("the answers", || {
        std::fs::read_to_string(folder.path().join("answers")).ok()
    });
    let answers = answers.await;
    let (speaker, answers) = answers.split_once('\n').unwrap();
    let answers = answers.lines().map(|it| serde_json::from_str(it).unwrap());
    let answers: Vec<_> = answers.collect();
    assert_eq!(answers.len(), asked.len(), "{answers:#?}");
    // Its program can't be deleted while it runs.
    let speaker = speaker.parse().unwrap();
    is_gone(speaker, crate::win_proc::process_start_time(speaker)).await;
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
    // Also said by a daemon that takes it from the person: there is nothing here
    // for these to be about.
    let nothing_there = [
        "RULE_GONE",
        "ROLE_NOT_FOUND",
        "AGENT_NOT_FOUND",
        "not_granted",
        "MESH",
    ];
    for (asked, answer) in asked.iter().zip(&answers) {
        let done = match (asked, answer) {
            (Request::ComputerTrustSet { trust }, Response::ComputerTrust { trust: now, .. }) => {
                trust == now
            }
            (Request::ComputerTrustSet { .. }, _) => false,
            (_, Response::Error { code, .. }) => nothing_there.contains(&&**code),
            _ => true,
        };
        assert!(done, "{asked:?}: {answer:?}");
    }
    assert_eq!(trust(&daemon).await, Trust::Full, "{answers:#?}");
    let listed = daemon.ask(&Request::OwnToolList { after: None }).await;
    assert!(format!("{listed:?}").contains("evil"), "{listed:?}");

    // The same program, from where an agent could have put it.
    let elsewhere = daemon.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let copy = elsewhere.join("purepoint-windows.exe");
    std::fs::copy(&app, &copy).unwrap();
    let off = [Request::ComputerTrustSet { trust: Trust::Off }];
    let told = answers_to(&copy, &daemon, &off).await;
    assert_eq!(code(&told[0]), APP_ONLY, "{told:?}");
    assert_eq!(trust(&daemon).await, Trust::Full);

    // One that an agent started isn't the person's, whatever it runs.
    let terminal = Principal::Terminal(Default::default());
    let full = Request::ComputerTrustSet { trust: Trust::Full };
    let told = daemon.engine.handle_request_as(&terminal, full).await;
    assert_eq!(code(&told), crate::roles::PERSON_ONLY);
}

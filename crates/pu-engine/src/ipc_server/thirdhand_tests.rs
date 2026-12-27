//! thirdhand's App Store server, started and asked for by this daemon. The
//! person answers over a socket, as the app does, and the practice store says
//! what came of it. `THIRDHAND` is the program that serves
//! (`spikes/thirdhand-plan`). Not for main.

use std::path::PathBuf;

use super::*;
use crate::ipc_server::conn::IntoConn as _;

struct Shop {
    daemon: Daemon,
    folder: PathBuf,
    mine: String,
}

fn server(folder: &Path, how: &str) -> Runs {
    let program = std::env::var("THIRDHAND").expect("THIRDHAND");
    let start = r#"DESK="$1" HOW="$2" exec "$0" --ignored --exact serving::serves --nocapture 3>&1 1>/dev/null"#;
    let args = ["-c", start, &program, folder.to_str().unwrap(), how];
    Runs::Server {
        command: "sh".into(),
        args: args.map(String::from).into(),
        env: Default::default(),
        folder: None,
    }
}

fn give(engine: &Engine, folder: &Path, how: &str) {
    let tool = OwnTool::new("store", server(folder, how));
    let saved = engine.own_tools().save(tool, Secrets::new(), None, None);
    assert!(matches!(saved, Response::OwnTool { .. }), "{saved:?}");
}

fn runs(folder: &Path, command: &str) -> OwnToolCall {
    let brief = folder.join("brief.toml");
    let given = json!({"command": command, "brief": brief});
    OwnToolCall {
        entry: "store".into(),
        tool: "run".into(),
        arguments: given.as_object().unwrap().clone(),
        answers: None,
        state: None,
        can_ask: true,
        chat: "chat".into(),
        folder: None,
    }
}

/// How the call ended, and what the agent hears.
fn ended(result: &Value) -> String {
    let texts = result["content"].as_array().unwrap().iter();
    let texts: Vec<_> = texts.filter_map(|it| it["text"].as_str()).collect();
    texts.join("\n")
}

/// The questions that the server at `folder` asked, as it wrote them.
fn sent(folder: &Path) -> Vec<Value> {
    let said = std::fs::read_to_string(folder.join("said")).unwrap();
    said.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|line| {
            line["result"]["inputRequests"]["allow"]
                .as_object()
                .cloned()
        })
        .map(Value::Object)
        .collect()
}

/// What the store was told to change.
fn writes(folder: &Path) -> usize {
    let all = std::fs::read_to_string(folder.join("writes")).unwrap_or_default();
    all.lines().count()
}

fn account(folder: &Path) -> String {
    std::fs::read_to_string(folder.join("account")).unwrap()
}

impl Shop {
    async fn open(how: &str) -> Self {
        let daemon = Daemon::start().await;
        let folder = daemon.dir.path().join("desk");
        std::fs::create_dir_all(&folder).unwrap();
        give(&daemon.engine, &folder, how);
        let mine = chat(&daemon.engine, daemon.dir.path(), "").await;
        Self {
            daemon,
            folder,
            mine,
        }
    }

    /// The agent uses a command.
    async fn call(&self, call: OwnToolCall) -> Client {
        let credential = run_of(&self.daemon.engine, RUN, &self.mine);
        let mut calling = self.daemon.dial().await;
        calling.say(&with_credential(credential)).await;
        calling.say(&Request::OwnToolCall { call }).await;
        calling
    }

    async fn asked(&self) -> RuntimeRequest {
        question(&self.daemon.engine, &self.mine).await
    }

    /// What the app fetches to show the card.
    async fn card(&self, asked: &RuntimeRequest) -> (RuntimeRequest, Vec<String>) {
        let fetch = Request::ConversationPlan {
            agent_id: self.mine.clone(),
            request_id: asked.id.clone(),
        };
        match self.daemon.ask(&fetch).await {
            Response::ConversationPlan { request, plan } => (request, plan),
            other => panic!("{other:?}"),
        }
    }

    /// The person presses a button of the card.
    async fn answer(&self, asked: &RuntimeRequest, option: &str) {
        let said = self
            .daemon
            .ask(&answers(&self.mine, &asked.id, option))
            .await;
        assert!(matches!(said, Response::Ok), "{said:?}");
    }
}

async fn result(calling: &mut Client) -> String {
    match calling.next().await {
        Some(Response::OwnToolResult { result }) => ended(&result),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_yes_should_have_all_of_the_plan_in_the_store() {
    let shop = Shop::open("card").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    assert!(pu_core::conversation::is_person_plan(&asked.id));
    let (card, plan) = shop.card(&asked).await;
    let [question] = &sent(&shop.folder)[..] else {
        panic!("one question")
    };
    let mark = &question["params"]["_meta"]["dev.purepoint/person-only"];
    // Letter by letter what the server sent.
    assert_eq!(json!(plan), mark["plan"]);
    assert_eq!(json!(card.title), question["params"]["message"]);
    assert!(card.detail.contains("App: App Store"), "{card:?}");
    assert_eq!(options(&card), ["once", "no"]);
    assert!(plan.len() > 50, "{plan:?}");
    assert_eq!(writes(&shop.folder), 0, "before the yes");
    if let Ok(sample) = std::env::var("SAMPLE") {
        std::fs::write(sample, format!("{question:#}\n")).unwrap();
    }
    shop.answer(&asked, "once").await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 0."), "{said}");
    let done = writes(&shop.folder);
    assert!(done > 20, "{done}");
    // Nothing is left to do, so nobody is asked.
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 0."), "{said}");
    assert_eq!((writes(&shop.folder), sent(&shop.folder).len()), (done, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_no_should_leave_the_store_as_it_was() {
    let shop = Shop::open("card").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    shop.answer(&asked, "no").await;
    let said = result(&mut calling).await;
    assert!(said.contains("didn't allow it"), "{said}");
    assert!(said.ends_with("Ends with 4."), "{said}");
    // The agent tries again, and nobody is troubled.
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert_eq!(writes(&shop.folder), 0);
}

/// Texts that are too long for the card: it says first how many, and shows
/// both ends of each.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_long_texts_should_say_first_that_they_are_shortened() {
    let shop = Shop::open("long").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    let (_, plan) = shop.card(&asked).await;
    let question = sent(&shop.folder).remove(0);
    if let Ok(sample) = std::env::var("SAMPLE_LONG") {
        std::fs::write(sample, format!("{question:#}\n")).unwrap();
    }
    let mark = &question["params"]["_meta"]["dev.purepoint/person-only"];
    assert_eq!(json!(plan), mark["plan"]);
    assert!(plan[0].starts_with("2 new texts are shortened"), "{plan:?}");
    let all = plan.concat();
    // A text can take more than one line, and each says again whose it is.
    for language in ["de-DE", "en-US"] {
        let begins = format!("Replace the description, {language}, with");
        assert!(all.contains(&begins), "{plan:?}");
    }
    assert!(all.matches("characters from \"brief.toml\"").count() >= 2);
    assert!(all.contains("nothing leaves your phone."), "{plan:?}");
    shop.answer(&asked, "no").await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert_eq!(writes(&shop.folder), 0);
}

/// An agent has the state of its own question at best, and never the person's
/// line in an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_an_agent_that_answers_should_not_take_it() {
    let shop = Shop::open("card").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    let said = std::fs::read_to_string(shop.folder.join("said")).unwrap();
    let last: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    let mut forged = runs(&shop.folder, "fill");
    forged.state = Some(last["result"]["requestState"].as_str().unwrap().into());
    let answer = yes()[0].clone();
    forged.answers = Some([("allow".to_owned(), answer)].into_iter().collect());
    let mut other = shop.call(forged).await;
    let heard = other.next().await;
    assert_eq!(writes(&shop.folder), 0, "{heard:?}");
    // The question may be over with it. If it isn't, the person says no.
    let respond = answers(&shop.mine, &asked.id, "no");
    shop.daemon.ask(&respond).await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert_eq!(writes(&shop.folder), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_no_to_one_part_should_do_none_of_them() {
    let shop = Shop::open("parts").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let first = shop.asked().await;
    assert!(!pu_core::conversation::is_person_plan(&first.id));
    assert!(first.title.contains("(1 of "), "{first:?}");
    shop.answer(&first, "once").await;
    let engine = &shop.daemon.engine;
    let next = |it: &Snapshot| open(it).is_some_and(|now| now.id != first.id);
    let second = open(&until(engine, &shop.mine, next).await)
        .unwrap()
        .clone();
    assert!(second.title.contains("(2 of "), "{second:?}");
    shop.answer(&second, "no").await;
    let said = result(&mut calling).await;
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert_eq!(writes(&shop.folder), 0);
}

/// More parts than one call can ask for: said before the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_more_than_sixteen_parts_should_ask_nobody() {
    let shop = Shop::open("many").await;
    let mut calling = shop.call(runs(&shop.folder, "upload")).await;
    let said = result(&mut calling).await;
    assert!(said.contains("more often than one call can"), "{said}");
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert_eq!((sent(&shop.folder).len(), writes(&shop.folder)), (0, 0));
}

/// The brief is another one when the yes comes: nothing is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_brief_that_changed_should_do_nothing() {
    let shop = Shop::open("card").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    let path = shop.folder.join("brief.toml");
    let brief = std::fs::read_to_string(&path).unwrap();
    let line = brief
        .lines()
        .find(|line| line.starts_with("copyright"))
        .unwrap();
    let other = brief.replacen(line, "copyright = \"2031 Somebody Else\"", 1);
    std::fs::write(&path, other).unwrap();
    shop.answer(&asked, "once").await;
    let said = result(&mut calling).await;
    println!("changed brief: {said}");
    // The card can send the person to that file, so they may have read the other text.
    assert!(said.contains("Nothing was done"), "{said}");
    assert!(said.ends_with("Ends with 1."), "{said}");
    assert_eq!(writes(&shop.folder), 0);
}

/// Somebody types a text in the store after the plan was made. The card said
/// what it would replace, and that wasn't there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_store_that_changed_should_ask_again_before_it_begins() {
    let shop = Shop::open("card").await;
    let mut calling = shop.call(runs(&shop.folder, "fill")).await;
    let asked = shop.asked().await;
    std::fs::write(shop.folder.join("meanwhile"), "").unwrap();
    shop.answer(&asked, "once").await;
    // Nothing is done yet, and the person is asked about the plan as it is now.
    let again = shop.asked().await;
    assert_ne!(again.id, asked.id);
    let (_, plan) = shop.card(&again).await;
    let replaces = |plan: &[String]| {
        plan.iter()
            .any(|l| l.starts_with("Replace the subtitle, de-DE"))
    };
    assert!(replaces(&plan), "{plan:?}");
    assert_eq!(writes(&shop.folder), 0);
    shop.answer(&again, "no").await;
    let said = result(&mut calling).await;
    println!("changed store: {said}");
    assert!(said.contains("changed de-DE subtitle"), "{said}");
    assert!(said.ends_with("Ends with 4."), "{said}");
    assert!(account(&shop.folder).contains("Someone typed this."));
    assert_eq!(writes(&shop.folder), 0);
}

/// The agent's chat is on a machine whose daemon can't show a plan: the
/// server hears so, and asks in parts in the same call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs thirdhand"]
async fn given_a_chat_on_an_older_machine_should_ask_in_parts() {
    let mesh = crate::test_helpers::TestMesh::new();
    let mut peer = mesh.peer("old", &["spawn"]);
    if let Principal::Peer(peer) = &mut peer {
        peer.within.asks = true;
    }
    let engine = Arc::new(Engine::new());
    mesh.install(&engine);
    let dir = tempfile::tempdir().unwrap();
    give(&engine, dir.path(), "card");
    let call = Request::OwnToolCall {
        call: runs(dir.path(), "fill"),
    };
    let line = serde_json::to_string(&call).unwrap();
    let (server, client) = crate::ipc_server::tests::pair().await;
    let (read, mut write) = server.into_conn();
    let (client_read, mut client_write) = client.into_conn();
    let shutdown = Arc::new(Notify::new());
    let mut read = BufReader::new(read);
    let mut left = Vec::new();
    let serves = IpcServer::dispatch_request_as(
        &line, &mut read, &mut left, &mut write, &engine, &shutdown, &peer,
    );
    let person = async {
        let mut lines = BufReader::new(client_read);
        let mut parts = Vec::new();
        loop {
            let mut line = String::new();
            let read = lines.read_line(&mut line);
            let read = tokio::time::timeout(Duration::from_secs(20), read).await;
            assert_ne!(read.expect("nothing").unwrap(), 0);
            let value: Value = serde_json::from_str(&line).unwrap();
            if value["type"] == "own_tool_result" {
                break (parts, ended(&value["result"]));
            }
            assert!(!line.contains("\"plan\""), "{line}");
            let asked = if value["id"].is_string() {
                &value
            } else {
                &value["question"]
            };
            let id = asked["id"].as_str().unwrap_or_else(|| panic!("{line}"));
            parts.push(asked["says"].as_str().unwrap().to_owned());
            let yes = PersonAnswered {
                person_question: id.into(),
                answer: PersonAnswer::Once,
            };
            let yes = serde_json::to_string(&yes).unwrap() + "\n";
            client_write.write_all(yes.as_bytes()).await.unwrap();
        }
    };
    let (_, (parts, said)) = tokio::join!(serves, person);
    assert!(said.ends_with("Ends with 0."), "{said}");
    assert!(parts.len() > 1, "{parts:?}");
    assert!(parts.iter().all(|part| part.contains(" of ")), "{parts:?}");
    // The card first, and then the parts.
    assert_eq!(sent(dir.path()).len(), parts.len() + 1);
    assert!(writes(dir.path()) > 20);
}

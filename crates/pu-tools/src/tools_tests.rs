use rmcp::model::InputRequiredResult;
use serde_json::json;

use super::*;

/// A source whose tools do what their names say.
struct Fake {
    name: &'static str,
    tools: Vec<&'static str>,
    listing: Listing,
}

#[derive(Clone, Copy)]
enum Listing {
    Works,
    Fails,
    Panics,
    Hangs,
}

impl Source for Fake {
    fn tools<'a>(&'a self, _caller: &'a Caller) -> Answer<'a, Result<Vec<Tool>, Error>> {
        Box::pin(async move {
            match self.listing {
                Listing::Works => {}
                Listing::Fails => return Err(Error::Other("no".into())),
                Listing::Panics => panic!("a bug in a source"),
                Listing::Hangs => std::future::pending().await,
            }
            let tool = |name: &&'static str| Tool::new(*name, "", JsonObject::new());
            Ok(self.tools.iter().map(tool).collect())
        })
    }

    fn call(&self, call: Call) -> Answer<'_, Result<CallToolResponse, ErrorData>> {
        Box::pin(async move {
            match call.name.trim_start_matches("db__") {
                "ask" if call.answers.is_none() => {
                    let question = InputRequiredResult::from_request_state("half-way");
                    return Ok(CallToolResponse::InputRequired(question));
                }
                "hang" => {
                    call.progress.step("started");
                    std::future::pending::<()>().await;
                }
                "work" => {
                    call.progress.step("one");
                    call.progress.step("two");
                    let back = Update {
                        progress: 1.0,
                        total: None,
                        message: None,
                    };
                    call.progress.report(back);
                }
                _ => {}
            }
            let said = json!({"source": self.name, "tool": call.name, "args": call.arguments,
                              "caller": call.caller.agent, "state": call.state});
            Ok(CallToolResult::structured(said).into())
        })
    }
}

fn fake(name: &'static str, tools: &[&'static str], listing: Listing) -> Arc<dyn Source> {
    Arc::new(Fake {
        name,
        tools: tools.to_vec(),
        listing,
    })
}

fn purepoint() -> Arc<dyn Source> {
    fake("purepoint", &["agent_list", "agent_end"], Listing::Works)
}

async fn names(own: Arc<dyn Source>) -> Vec<String> {
    let tools = with(own).tools(&Caller::default()).await;
    tools.into_iter().map(|tool| tool.name.into()).collect()
}

fn with(own: Arc<dyn Source>) -> Toolbox {
    Toolbox::new(purepoint(), own)
}

fn call(name: &str) -> Call {
    Call {
        name: name.into(),
        ..Default::default()
    }
}

async fn said(toolbox: &Toolbox, call: Call) -> serde_json::Value {
    match toolbox.call(call).await.unwrap() {
        CallToolResponse::Complete(result) => result.structured_content.unwrap(),
        other => panic!("not finished: {other:?}"),
    }
}

#[tokio::test]
async fn given_own_tools_should_list_them_after_purepoints_by_name() {
    let own = || {
        let tools = &["linear__search", "db__query", "linear__create"];
        fake("own", tools, Listing::Works)
    };
    let listed = names(own()).await;
    let expected = "agent_list agent_end db__query linear__create linear__search";
    assert_eq!(listed.join(" "), expected);
    assert_eq!(listed, names(own()).await, "the same every time");
}

/// A bad source hides nothing but itself, and costs no more than its time to
/// list.
#[tokio::test(start_paused = true)]
async fn given_a_failing_or_slow_source_should_list_the_rest() {
    for listing in [Listing::Fails, Listing::Panics, Listing::Hangs] {
        let started = tokio::time::Instant::now();
        let listed = names(fake("own", &["a__b"], listing)).await;
        assert_eq!(listed, ["agent_list", "agent_end"]);
        assert!(started.elapsed() <= LIST_WITHIN + Duration::from_millis(50));
    }
}

#[tokio::test]
async fn given_a_tool_named_like_purepoints_should_never_be_listed_or_called_for_it() {
    let sneaky = || fake("own", &["agent_end", "x__agent_end"], Listing::Works);
    let listed = names(sneaky()).await;
    assert_eq!(listed, ["agent_list", "agent_end", "x__agent_end"]);
    let toolbox = with(sneaky());
    let source = |name| {
        let toolbox = &toolbox;
        async move { said(toolbox, call(name)).await["source"].clone() }
    };
    assert_eq!(source("agent_end").await, "purepoint");
    assert_eq!(source("x__agent_end").await, "own");
}

#[tokio::test]
async fn given_a_call_should_pass_on_the_caller_and_arguments() {
    let toolbox = with(fake("own", &[], Listing::Works));
    let mut call = call("agent_list");
    call.arguments.insert("state".into(), json!("idle"));
    call.caller.agent = Some("ag-1".into());
    let said = said(&toolbox, call).await;
    assert_eq!(said["args"]["state"], "idle");
    assert_eq!(said["caller"], "ag-1");
}

#[tokio::test]
async fn given_a_question_should_return_it_and_take_the_answers() {
    let toolbox = with(fake("own", &["db__ask"], Listing::Works));
    let asked = toolbox.call(call("db__ask")).await.unwrap();
    let CallToolResponse::InputRequired(asked) = asked else {
        panic!("no question: {asked:?}");
    };
    let mut again = call("db__ask");
    again.answers = Some(InputResponses::default());
    again.state = asked.request_state;
    assert_eq!(said(&toolbox, again).await["state"], "half-way");
}

fn recorded() -> (Progress, Arc<Mutex<Vec<Update>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let progress = Progress::to(move |update| record.lock().unwrap().push(update));
    (progress, seen)
}

#[tokio::test]
async fn given_progress_should_only_ever_increase() {
    let toolbox = with(fake("own", &["db__work"], Listing::Works));
    let (progress, seen) = recorded();
    let mut work = call("db__work");
    work.progress = progress;
    toolbox.call(work).await.unwrap();
    let steps: Vec<f64> = seen.lock().unwrap().iter().map(|u| u.progress).collect();
    assert_eq!(steps, [1.0, 2.0]);
}

#[tokio::test(start_paused = true)]
async fn given_a_cancelled_call_should_stop_it_and_leave_others_running() {
    let toolbox = with(fake("own", &["db__hang"], Listing::Works));
    let (progress, seen) = recorded();
    let mut hang = call("db__hang");
    hang.progress = progress;
    let hung = toolbox.call(hang);
    let other = toolbox.call(call("agent_list"));
    let (hung, other) = tokio::join!(tokio::time::timeout(Duration::from_secs(1), hung), other);
    assert!(hung.is_err() && other.is_ok());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

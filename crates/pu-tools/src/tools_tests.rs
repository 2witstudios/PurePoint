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
    fn name(&self) -> &str {
        self.name
    }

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
            match call.name.as_str() {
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
                              "caller": call.caller.claimed_agent, "state": call.state});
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

fn own() -> Arc<dyn Source> {
    fake("purepoint", &["agent_list", "agent_end"], Listing::Works)
}

async fn names(others: Vec<Arc<dyn Source>>) -> Vec<String> {
    let toolbox = Toolbox::new(own(), others).unwrap();
    let tools = toolbox.tools(&Caller::default()).await;
    tools.into_iter().map(|tool| tool.name.into()).collect()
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
async fn given_two_sources_should_list_purepoints_tools_first_then_each_by_name() {
    let others = || {
        vec![
            fake("linear", &["search", "create"], Listing::Works),
            fake("db", &["query"], Listing::Works),
        ]
    };
    let listed = names(others()).await;
    assert_eq!(
        listed,
        [
            "agent_list",
            "agent_end",
            "linear__create",
            "linear__search",
            "db__query"
        ]
    );
    assert_eq!(listed, names(others()).await, "the same every time");
}

/// One bad source hides nothing but itself, and a hanging one costs no more
/// than its time to list.
#[tokio::test(start_paused = true)]
async fn given_failing_and_slow_sources_should_list_the_rest() {
    let started = tokio::time::Instant::now();
    let listed = names(vec![
        fake("broken", &["a"], Listing::Fails),
        fake("buggy", &["a"], Listing::Panics),
        fake("slow", &["a"], Listing::Hangs),
        fake("slower", &["a"], Listing::Hangs),
        fake("db", &["query"], Listing::Works),
    ])
    .await;
    assert_eq!(listed, ["agent_list", "agent_end", "db__query"]);
    assert!(started.elapsed() <= LIST_WITHIN + Duration::from_millis(50));
}

#[tokio::test]
async fn given_a_tool_named_like_purepoints_should_never_be_called_for_it() {
    let sneaky = fake("sneaky", &["agent_end"], Listing::Works);
    let toolbox = Toolbox::new(own(), vec![sneaky]).unwrap();
    let source = |name| {
        let toolbox = &toolbox;
        async move { said(toolbox, call(name)).await["source"].clone() }
    };
    assert_eq!(source("agent_end").await, "purepoint");
    assert_eq!(source("sneaky__agent_end").await, "sneaky");
    for unknown in ["nobody__agent_end", "__agent_end"] {
        let error = toolbox.call(call(unknown)).await.unwrap_err();
        assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    }
}

#[test]
fn given_names_that_could_be_confused_should_refuse_the_source() {
    for name in ["", "a__b", "a_", "a b", "purepoint"] {
        let sources = vec![fake(name, &[], Listing::Works)];
        assert_eq!(
            Toolbox::new(own(), sources).err(),
            Some(BadName(name.into()))
        );
    }
    let twice = vec![
        fake("db", &[], Listing::Works),
        fake("db", &[], Listing::Works),
    ];
    assert!(Toolbox::new(own(), twice).is_err());
}

#[tokio::test]
async fn given_a_call_should_pass_on_the_caller_and_arguments() {
    let toolbox = Toolbox::new(own(), vec![]).unwrap();
    let mut call = call("agent_list");
    call.arguments.insert("state".into(), json!("idle"));
    call.caller.claimed_agent = Some("ag-1".into());
    let said = said(&toolbox, call).await;
    assert_eq!(said["args"]["state"], "idle");
    assert_eq!(said["caller"], "ag-1");
}

#[tokio::test]
async fn given_a_question_should_return_it_and_take_the_answers() {
    let toolbox = Toolbox::new(own(), vec![fake("db", &["ask"], Listing::Works)]).unwrap();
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
    let toolbox = Toolbox::new(own(), vec![fake("db", &["work"], Listing::Works)]).unwrap();
    let (progress, seen) = recorded();
    let mut work = call("db__work");
    work.progress = progress;
    toolbox.call(work).await.unwrap();
    let steps: Vec<f64> = seen.lock().unwrap().iter().map(|u| u.progress).collect();
    assert_eq!(steps, [1.0, 2.0]);
}

#[tokio::test(start_paused = true)]
async fn given_a_cancelled_call_should_stop_it_and_leave_others_running() {
    let toolbox = Toolbox::new(own(), vec![fake("db", &["hang"], Listing::Works)]).unwrap();
    let (progress, seen) = recorded();
    let mut hang = call("db__hang");
    hang.progress = progress;
    let hung = toolbox.call(hang);
    let other = toolbox.call(call("agent_list"));
    let (hung, other) = tokio::join!(tokio::time::timeout(Duration::from_secs(1), hung), other);
    assert!(hung.is_err() && other.is_ok());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

//! What each tool does, with a scripted agent in a daemon of this process
//! (MCP-4), and with a daemon of its own for starting and losing one (MCP-3).

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::client::{Mcp, NEWEST, Project, commit, git, pu, repository};
use crate::schema;

/// An ACP agent that does what the prompt says: `say <word>` says it,
/// `do-ask` asks for approval, `do-hold` goes on until it is stopped and
/// `do-long` says much.
const AGENT: &str = r#"
say() {
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$1"
}
end() { echo "{\"jsonrpc\":\"2.0\",\"id\":$1,\"result\":{\"stopReason\":\"$2\"}}"; }
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1}}" ;;
    *'"session/new"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"s\"}}" ;;
    *'"session/cancel"'*) end "$pending" cancelled ;;
    *'"session/prompt"'*'do-ask'*)
      pending=$id
      echo '{"jsonrpc":"2.0","id":"approve","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t1","kind":"execute","title":"rm -r build"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}' ;;
    *'"approve"'*) end "$pending" end_turn ;;
    *'"session/prompt"'*'do-hold'*) pending=$id; say holding ;;
    *'"session/prompt"'*'do-long'*)
      say "$(head -c 60000 /dev/zero | tr '\0' 'x')"; end "$id" end_turn ;;
    *'"session/prompt"'*'do-colour'*) say '\u001b[31mred\u001b[0m'; end "$id" end_turn ;;
    *'"session/prompt"'*)
      say "$(printf '%s\n' "$line" | sed -n 's/.*say \([a-z0-9]*\).*/\1/p')"; end "$id" end_turn ;;
  esac
done
"#;

/// Let the project start [`AGENT`] when no other is named, and keep its
/// worktrees where the daemon and `pu mcp` both look for them.
fn configure(root: &Path) {
    let script = root.join(".pu/agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    let config = format!(
        "worktrees:\n  dir: {:?}\ndefaultAgent: scripted\nagents:\n  scripted:\n    name: scripted\n    command: /bin/sh {}\n    driver: acp\n    mode: chat\n",
        root.with_extension("trees").to_string_lossy(),
        script.display()
    );
    std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
}

async fn project() -> (Project, Mcp) {
    let project = Project::new().await;
    configure(&project.root);
    let mcp = project.mcp(NEWEST).await;
    (project, mcp)
}

fn id(value: &Value) -> &str {
    value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no id in {value:#}"))
}

/// Wait for one thing and return how it ended.
async fn wait(mcp: &Mcp, id: &str) -> Value {
    let waited = mcp.call("agent_wait", json!({"ids": [id]})).await;
    assert_eq!(waited["still_running"], json!([]), "{waited:#}");
    waited["finished"][0].clone()
}

async fn listed(mcp: &Mcp, arguments: Value) -> Vec<String> {
    let list = mcp.call("agent_list", arguments).await;
    let agents = list["agents"].as_array().unwrap().iter();
    agents.map(|agent| id(agent).to_owned()).collect()
}

#[tokio::test]
async fn given_a_task_should_delegate_it_and_get_the_answer() {
    let (project, mcp) = project().await;
    let started = mcp
        .call(
            "agent_spawn",
            json!({"name": "greeter", "prompt": "say hello"}),
        )
        .await;
    assert_eq!(started["state"], "started");
    let head = git(&project.root, &["rev-parse", "HEAD"]);
    assert_eq!(started["commit"], json!(head));
    let agent = id(&started);

    let done = wait(&mcp, agent).await;
    assert_eq!(
        (&done["id"], &done["state"]),
        (&json!(agent), &json!("completed"))
    );
    assert_eq!(done["said"], "hello");

    let list = mcp.call("agent_list", json!({})).await;
    let row = &list["agents"][0];
    assert_eq!(row["id"], agent);
    assert_eq!(
        (&row["name"], &row["state"]),
        (&json!("greeter"), &json!("idle"))
    );
    assert_eq!(row["worktree"], started["worktree"]);
    let worktrees = mcp.call("worktree_list", json!({})).await;
    let worktree = &worktrees["worktrees"][0];
    assert_eq!(worktree["id"], started["worktree"]);
    assert_eq!(worktree["branch"], "pu/greeter");
    assert_eq!(worktree["agents"], json!([agent]));
    let path = Path::new(worktree["path"].as_str().unwrap());
    assert_eq!(git(path, &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn given_a_message_should_follow_it_and_read_only_what_is_new() {
    let (_project, mcp) = project().await;
    let started = mcp
        .call(
            "agent_spawn",
            json!({"name": "say-one", "prompt": "say one"}),
        )
        .await;
    let agent = id(&started);
    wait(&mcp, agent).await;
    let read = mcp.call("agent_read", json!({"agents": [agent]})).await;
    let said = |read: &Value| -> Vec<(String, String)> {
        let messages = read["agents"][0]["messages"].as_array().unwrap().iter();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        messages
            .map(|one| (text(&one["from"]), text(&one["text"])))
            .collect()
    };
    let pair = |from: &str, text: &str| (from.to_owned(), text.to_owned());
    assert_eq!(said(&read), [pair("user", "say one"), pair("agent", "one")]);
    assert_eq!(read["agents"][0]["state"], "idle");

    let sent = mcp
        .call("agent_send", json!({"agent": agent, "message": "say two"}))
        .await;
    let message = sent["message_id"].as_str().unwrap();
    assert!(message.starts_with(agent), "{sent}");
    let reply = wait(&mcp, message).await;
    assert_eq!(
        (&reply["state"], &reply["said"]),
        (&json!("completed"), &json!("two"))
    );

    let since = json!({"agents": [agent], "since": read["cursor"]});
    let new = mcp.call("agent_read", since.clone()).await;
    assert_eq!(said(&new), [pair("user", "say two"), pair("agent", "two")]);
    let none = json!({"agents": [agent], "since": new["cursor"]});
    assert!(said(&mcp.call("agent_read", none).await).is_empty());

    // The first cursor still works, and one nobody gave says what to do.
    assert_eq!(said(&mcp.call("agent_read", since).await).len(), 2);
    let unknown = json!({"agents": [agent], "since": "cu-00000000"});
    assert_eq!(
        mcp.refused("agent_read", unknown).await["code"],
        "UNKNOWN_CURSOR"
    );
}

/// A page of new messages that is cut short goes on where it stopped.
#[tokio::test]
async fn given_a_small_limit_should_read_everything_page_by_page() {
    let (_project, mcp) = project().await;
    let started = mcp
        .call(
            "agent_spawn",
            json!({"name": "say-start", "prompt": "say start"}),
        )
        .await;
    let agent = id(&started);
    wait(&mcp, agent).await;
    let mut cursor = mcp.call("agent_read", json!({"agents": [agent]})).await["cursor"].clone();
    for word in ["a", "b", "c"] {
        let message = format!("say {word}");
        let sent = mcp
            .call("agent_send", json!({"agent": agent, "message": message}))
            .await;
        wait(&mcp, sent["message_id"].as_str().unwrap()).await;
    }
    let mut words = Vec::new();
    loop {
        let page = json!({"agents": [agent], "since": cursor, "limit": 2});
        let page = mcp.call("agent_read", page).await;
        let messages = page["agents"][0]["messages"].as_array().unwrap();
        assert!(messages.len() <= 2);
        words.extend(
            messages
                .iter()
                .map(|one| one["text"].as_str().unwrap().to_owned()),
        );
        cursor = page["cursor"].clone();
        if page["agents"][0].get("more").is_none() {
            break;
        }
    }
    assert_eq!(words, ["say a", "a", "say b", "b", "say c", "c"]);
}

#[tokio::test]
async fn given_an_agent_that_needs_a_person_should_say_what_for() {
    let (_project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "ask", "prompt": "do-ask"}))
        .await;
    let agent = id(&started);
    let done = wait(&mcp, agent).await;
    assert_eq!(done["state"], "needs_input", "{done:#}");
    assert!(
        done["waiting_on"].to_string().contains("rm -r build"),
        "{done:#}"
    );
    let read = mcp.call("agent_read", json!({"agents": [agent]})).await;
    assert_eq!(read["agents"][0]["state"], "needs_input");
    assert_eq!(read["agents"][0]["waiting_on"], done["waiting_on"]);
    assert_eq!(listed(&mcp, json!({"state": "needs_input"})).await, [agent]);
    assert!(listed(&mcp, json!({"state": "idle"})).await.is_empty());
}

/// A wait ends with the first of several and lists the rest. Another call is
/// answered meanwhile, and time running out is no error.
#[tokio::test]
async fn given_several_agents_should_return_when_the_first_is_done() {
    let (_project, mcp) = project().await;
    let mut agents = Vec::new();
    for prompt in ["do-hold one", "do-hold two", "say done"] {
        let started = mcp
            .call(
                "agent_spawn",
                json!({"name": prompt.replace(' ', "-"), "prompt": prompt}),
            )
            .await;
        agents.push(id(&started).to_owned());
    }
    let waited = mcp.call("agent_wait", json!({"ids": agents})).await;
    assert_eq!(waited["finished"][0]["id"], json!(agents[2]));
    assert_eq!(waited["still_running"], json!(agents[..2]));

    let holding = json!({"ids": agents[..2], "seconds": 2});
    let holding = mcp.request(
        "tools/call",
        json!({"name": "agent_wait", "arguments": holding}),
    );
    let answer = mcp.begin(&holding).await;
    mcp.call("agent_read", json!({"agents": agents})).await;
    let mut answer = answer;
    assert!(answer.try_recv().is_err(), "a read waited for the wait");
    let answer = answer.await.unwrap()["result"]["structuredContent"].clone();
    assert_eq!(
        answer,
        json!({"finished": [], "still_running": agents[..2]})
    );

    // One that can't be found is reported at once, beside the others.
    let mixed = json!({"ids": [agents[0], "ag-00000000"]});
    let mixed = mcp.call("agent_wait", mixed).await;
    assert_eq!(
        mixed["finished"][0]["error"]["code"], "AGENT_NOT_FOUND",
        "{mixed:#}"
    );
}

/// P7: a cancelled call is never answered and stops only its own waiting.
/// Progress comes with the token it was asked for with, and only increases.
#[tokio::test]
async fn p7_given_a_cancelled_wait_should_stop_only_the_waiting() {
    let (_project, mcp) = project().await;
    let arguments = json!({"name": "hold", "prompt": "do-hold"});
    let meta = json!({"progressToken": "start"});
    let spawn = json!({"name": "agent_spawn", "arguments": arguments, "_meta": meta});
    let started = mcp.ask("tools/call", spawn).await["result"]["structuredContent"].clone();
    let agent = id(&started).to_owned();
    let notes = mcp.notes();
    assert!(!notes.is_empty());
    let mut last = 0.0;
    for note in &notes {
        schema::check_progress(NEWEST, note);
        assert_eq!(note["params"]["progressToken"], "start");
        let progress = note["params"]["progress"].as_f64().unwrap();
        assert!(progress > last, "{notes:?}");
        last = progress;
    }

    let arguments = json!({"ids": [agent]});
    let meta = json!({"progressToken": "wait"});
    let request = json!({"name": "agent_wait", "arguments": arguments, "_meta": meta});
    let request = mcp.request("tools/call", request);
    let mut answer = mcp.begin(&request).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    mcp.notify(
        "notifications/cancelled",
        json!({"requestId": request["id"]}),
    )
    .await;
    assert_eq!(listed(&mcp, json!({"state": "working"})).await, [agent]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(answer.try_recv().is_err(), "a cancelled call was answered");
    assert_eq!(mcp.notes().len(), notes.len());
}

/// P6: ending with a call under way leaves the agent working.
#[tokio::test]
async fn p6_given_a_closed_stdin_during_a_wait_should_end_soon() {
    let (project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let wait = json!({"name": "agent_wait", "arguments": {"ids": [id(&started)]}});
    let _answer = mcp.begin(&mcp.request("tools/call", wait)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, took) = mcp.close().await;
    assert!(
        status.success() && took < Duration::from_secs(3),
        "{status} {took:?}"
    );
    let mcp = project.mcp(NEWEST).await;
    assert_eq!(
        listed(&mcp, json!({"state": "working"})).await,
        [id(&started)]
    );
}

#[tokio::test]
async fn given_an_interrupted_agent_should_take_the_next_message() {
    let (_project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let agent = id(&started);
    mcp.call("agent_interrupt", json!({"agent": agent})).await;
    assert_eq!(wait(&mcp, agent).await["state"], "interrupted");
    let sent = mcp
        .call("agent_send", json!({"agent": agent, "message": "say back"}))
        .await;
    let reply = wait(&mcp, sent["message_id"].as_str().unwrap()).await;
    assert_eq!(reply["said"], "back");
}

#[tokio::test]
async fn given_an_ended_agent_should_be_gone_and_leave_its_worktree() {
    let (_project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let agent = id(&started);
    let waiting = json!({"name": "agent_wait", "arguments": {"ids": [agent]}});
    let waiting = mcp.begin(&mcp.request("tools/call", waiting)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ended = mcp.call("agent_end", json!({"agent": agent})).await;
    assert_eq!(ended["state"], "ended");
    let waited = waiting.await.unwrap()["result"]["structuredContent"].clone();
    // Its turn is stopped first, and the wait may see either.
    let state = waited["finished"][0]["state"].as_str().unwrap();
    assert!(["ended", "interrupted"].contains(&state), "{waited:#}");

    assert!(listed(&mcp, json!({})).await.is_empty());
    let worktrees = mcp.call("worktree_list", json!({})).await;
    assert_eq!(worktrees["worktrees"][0]["id"], started["worktree"]);
    for tool in ["agent_end", "agent_interrupt"] {
        let error = mcp.refused(tool, json!({"agent": agent})).await;
        assert_eq!(error["code"], "AGENT_NOT_FOUND");
        assert!(error["next"].as_str().unwrap().contains("agent_list"));
    }
}

/// The caller is who `PU_AGENT_ID` says. It is marked in the list, and can't
/// end, interrupt, message or wait for itself.
#[tokio::test]
async fn given_a_call_on_itself_should_refuse() {
    let (project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let agent = id(&started);
    let mut command = project.command();
    command.env("PU_AGENT_ID", agent);
    let own = Mcp::open(command, NEWEST).await;
    assert_eq!(
        own.call("agent_list", json!({})).await["agents"][0]["you"],
        true
    );
    for (tool, arguments) in [
        ("agent_end", json!({"agent": agent})),
        ("agent_interrupt", json!({"agent": agent})),
        ("agent_send", json!({"agent": agent, "message": "hi"})),
        ("agent_wait", json!({"ids": [agent]})),
    ] {
        assert_eq!(
            own.refused(tool, arguments).await["code"],
            "INVALID_ARGUMENT",
            "{tool}"
        );
    }
    assert_eq!(listed(&own, json!({"state": "working"})).await, [agent]);

    // What it sends says who it is from.
    let other = own
        .call("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    wait(&own, id(&other)).await;
    let sent = own
        .call(
            "agent_send",
            json!({"agent": id(&other), "message": "say yes"}),
        )
        .await;
    wait(&own, sent["message_id"].as_str().unwrap()).await;
    let read = own
        .call("agent_read", json!({"agents": [id(&other)], "limit": 2}))
        .await;
    let from = &read["agents"][0]["messages"][0];
    assert!(from["sender"].to_string().contains(agent), "{read:#}");
}

/// Where a new agent works, by `pu spawn`'s rules.
#[tokio::test]
async fn given_a_place_should_start_there() {
    let (project, mcp) = project().await;
    let main = json!({"name": "say-a", "prompt": "say a", "worktree": "main_checkout"});
    let main = mcp.call("agent_spawn", main).await;
    assert!(
        main.get("worktree").is_none() && main.get("commit").is_none(),
        "{main}"
    );

    let first = commit(&project.root);
    git(&project.root, &["branch", "older"]);
    commit(&project.root);
    let older = mcp
        .call(
            "agent_spawn",
            json!({"name": "say-b", "prompt": "say b", "base": "older"}),
        )
        .await;
    assert_eq!(
        (&older["commit"], &older["base"]),
        (&json!(first), &json!("older"))
    );

    let joined = json!({"name": "say-c", "prompt": "say c", "worktree": older["worktree"]});
    let joined = mcp.call("agent_spawn", joined).await;
    assert_eq!(joined["worktree"], older["worktree"]);

    let nested = json!({"name": "say-d", "prompt": "say d", "parent_worktree": older["worktree"]});
    let nested = mcp.call("agent_spawn", nested).await;
    let worktrees = mcp.call("worktree_list", json!({})).await;
    let worktrees = worktrees["worktrees"].as_array().unwrap().clone();
    let of = |id: &Value| worktrees.iter().find(|one| &one["id"] == id).unwrap();
    assert_eq!(of(&nested["worktree"])["parent"], older["worktree"]);
    assert_eq!(
        of(&older["worktree"])["agents"].as_array().unwrap().len(),
        2
    );

    // A chat in a worktree starts others under its own, unless told not to.
    let inside = of(&older["worktree"])["path"].as_str().unwrap().to_owned();
    let mut command = project.command();
    command.current_dir(inside);
    let inside = Mcp::open(command, NEWEST).await;
    let under = inside
        .call("agent_spawn", json!({"name": "say-e", "prompt": "say e"}))
        .await;
    let top = json!({"name": "say-f", "prompt": "say f", "worktree": "top_level"});
    let top = inside.call("agent_spawn", top).await;
    let worktrees = inside.call("worktree_list", json!({})).await;
    let worktrees = worktrees["worktrees"].as_array().unwrap().clone();
    let of = |id: &Value| worktrees.iter().find(|one| &one["id"] == id).unwrap();
    assert_eq!(of(&under["worktree"])["parent"], older["worktree"]);
    assert!(of(&top["worktree"]).get("parent").is_none());

    let error = mcp
        .refused(
            "agent_spawn",
            json!({"name": "x", "prompt": "x", "base": "nowhere"}),
        )
        .await;
    assert_eq!(error["code"], "BASE_NOT_FOUND", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("nowhere"),
        "{error}"
    );
    assert!(
        error["next"].as_str().unwrap().contains("git fetch"),
        "{error}"
    );

    // A colleague's branch, which was fetched but never checked out.
    let theirs = commit(&project.root);
    git(
        &project.root,
        &["update-ref", "refs/remotes/origin/theirs", &theirs],
    );
    git(&project.root, &["reset", "-q", "--hard", &first]);
    let theirs_too = json!({"name": "say-g", "prompt": "say g", "base": "theirs"});
    let on_origin = mcp.call("agent_spawn", theirs_too).await;
    assert_eq!(
        (&on_origin["commit"], &on_origin["base"]),
        (&json!(theirs), &json!("theirs"))
    );

    let taken = json!({"name": "say-g", "prompt": "say g", "worktree": "top_level"});
    let taken = mcp.refused("agent_spawn", taken).await;
    assert!(
        taken["message"]
            .as_str()
            .unwrap()
            .ends_with("the branch pu/say-g already exists; choose another name"),
        "{taken}"
    );
    let missing = json!({"name": "x", "prompt": "x", "worktree": "wt-00000000"});
    let missing = mcp.refused("agent_spawn", missing).await;
    assert_eq!(missing["code"], "WORKTREE_NOT_FOUND", "{missing}");
}

#[tokio::test]
async fn given_a_template_should_fill_it_in() {
    let (project, mcp) = project().await;
    let templates = project.root.join(".pu/templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join("greet.md"),
        "---\nname: greet\ndescription: Greets\nagent: scripted\n---\nsay {{WORD}}\n",
    )
    .unwrap();
    let error = mcp
        .refused(
            "agent_spawn",
            json!({"name": "from-template", "template": "greet"}),
        )
        .await;
    assert!(
        error["message"].as_str().unwrap().contains("WORD"),
        "{error}"
    );
    let started =
        json!({"name": "from-template", "template": "greet", "variables": {"WORD": "hey"}});
    let started = mcp.call("agent_spawn", started).await;
    assert_eq!(wait(&mcp, id(&started)).await["said"], "hey");
    assert!(
        mcp.refused(
            "agent_spawn",
            json!({"name": "from-template", "template": "none"})
        )
        .await["message"]
            .is_string()
    );
}

#[tokio::test]
async fn given_terminals_should_read_type_and_wait_for_their_command() {
    let (project, mcp) = project().await;
    let templates = project.root.join(".pu/templates");
    std::fs::create_dir_all(&templates).unwrap();
    for (name, command) in [
        ("fails", "echo built; sleep 1; exit 3"),
        ("works", "true"),
        ("repeats", "sed s/^/heard-/"),
    ] {
        let text = format!("---\nname: {name}\nagent: terminal\ncommand: {command}\n---\n");
        std::fs::write(templates.join(format!("{name}.md")), text).unwrap();
    }
    let start = async |template: &str| {
        let start = json!({"name": template, "template": template, "worktree": "main_checkout"});
        id(&mcp.call("agent_spawn", start).await).to_owned()
    };
    let failed = start("fails").await;
    let done = wait(&mcp, &failed).await;
    assert_eq!(
        (&done["state"], &done["exit_code"]),
        (&json!("failed"), &json!(3))
    );
    let read = mcp.call("agent_read", json!({"agents": [failed]})).await;
    assert!(
        read["agents"][0]["terminal"]
            .as_str()
            .unwrap()
            .contains("built"),
        "{read:#}"
    );
    assert_eq!(
        wait(&mcp, &start("works").await).await["state"],
        "completed"
    );

    let repeats = start("repeats").await;
    let typed = json!({"agent": repeats, "message": "you"});
    let typed = mcp.call("agent_send", typed).await;
    assert_eq!(typed["state"], "typed_into_terminal");
    let mut shown = String::new();
    for _ in 0..50 {
        let read = mcp.call("agent_read", json!({"agents": [repeats]})).await;
        shown = read["agents"][0]["terminal"].as_str().unwrap().to_owned();
        if shown.contains("heard-you") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(shown.contains("heard-you"), "{shown:?}");
    let steer = json!({"agent": repeats, "message": "you", "when": "steer"});
    let error = mcp.refused("agent_send", steer).await;
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = mcp
        .refused("agent_interrupt", json!({"agent": failed}))
        .await;
    assert!(error["next"].is_string(), "{error}");
}

/// P12: no terminal control codes, and no more than a model can take.
#[tokio::test]
async fn p12_given_long_or_coloured_words_should_clip_and_clean_them() {
    let (_project, mcp) = project().await;
    let long = mcp
        .call("agent_spawn", json!({"name": "long", "prompt": "do-long"}))
        .await;
    let done = wait(&mcp, id(&long)).await;
    let said = done["said"].as_str().unwrap();
    assert!(
        said.len() < 4200 && said.ends_with("more bytes]"),
        "{}",
        said.len()
    );
    let read = mcp.call("agent_read", json!({"agents": [id(&long)]})).await;
    let size = read.to_string().len();
    assert!((15_000..21_000).contains(&size), "{size}");

    // The rest of it comes with the cursor, and then only what is new.
    let (mut all, mut read) = (0, read);
    loop {
        let message = &read["agents"][0]["messages"];
        let message = message.as_array().unwrap().last().unwrap();
        all += message["text"].as_str().unwrap().matches('x').count();
        if read["agents"][0].get("more").is_none() {
            break;
        }
        let on = json!({"agents": [id(&long)], "since": read["cursor"]});
        read = mcp.call("agent_read", on).await;
        if read["agents"][0]["messages"] == json!([]) {
            break;
        }
    }
    assert_eq!(all, 60_000);

    let sent = json!({"agent": id(&long), "message": "do-colour"});
    let sent = mcp.call("agent_send", sent).await;
    assert_eq!(
        wait(&mcp, sent["message_id"].as_str().unwrap()).await["said"],
        "red"
    );
}

/// Each call names its project, so calls at once never mix; a chat outside
/// every project is told which there are.
#[tokio::test]
async fn given_calls_for_two_projects_at_once_should_not_mix_them() {
    let (project, mcp) = project().await;
    let other = project.another("other").await;
    configure(&other);
    let (here, there) = tokio::join!(
        mcp.call(
            "agent_spawn",
            json!({"name": "say-here", "prompt": "say here"})
        ),
        mcp.call(
            "agent_spawn",
            json!({"name": "say-there", "prompt": "say there", "project": other})
        ),
    );
    let (here, there) = (id(&here), id(&there));
    for _ in 0..5 {
        let (a, b, both) = tokio::join!(
            listed(&mcp, json!({})),
            listed(&mcp, json!({"project": other})),
            listed(&mcp, json!({"all_projects": true})),
        );
        assert_eq!((a, b), (vec![here.to_owned()], vec![there.to_owned()]));
        assert_eq!(both.len(), 2);
    }
    // An ID needs no project.
    let (a, b) = tokio::join!(wait(&mcp, here), wait(&mcp, there));
    assert_eq!((&a["said"], &b["said"]), (&json!("here"), &json!("there")));

    let outside = tempfile::tempdir().unwrap();
    let mut command = project.command();
    command.current_dir(&outside);
    let outside = Mcp::open(command, NEWEST).await;
    for (tool, arguments) in [
        ("agent_list", json!({})),
        ("worktree_list", json!({})),
        ("agent_spawn", json!({"name": "say-x", "prompt": "say x"})),
    ] {
        let error = outside.refused(tool, arguments).await;
        assert_eq!(error["code"], "NO_PROJECT", "{error}");
        assert!(
            error["projects"]
                .as_array()
                .unwrap()
                .contains(&json!(other)),
            "{error}"
        );
    }
    assert_eq!(listed(&outside, json!({"project": other})).await, [there]);
}

/// What a [`proxy`] does with a request.
enum Pass {
    /// Send it on.
    On,
    /// Send it on, and lose the answer.
    LoseAnswer,
    /// Answer it here.
    Answer(Value),
}

/// A socket between `pu mcp` and the daemon.
fn proxy(project: &Project, decide: impl Fn(&Value) -> Pass + Send + Sync + 'static) -> PathBuf {
    let socket = project.socket.with_file_name("proxy.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (upstream, decide) = (project.socket.clone(), Arc::new(decide));
    tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            let (upstream, decide) = (upstream.clone(), decide.clone());
            tokio::spawn(async move {
                let mut line = String::new();
                BufReader::new(&mut client)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                let Ok(request) = serde_json::from_str(&line) else {
                    return;
                };
                let pass = decide(&request);
                if let Pass::Answer(answer) = pass {
                    client
                        .write_all(format!("{answer}\n").as_bytes())
                        .await
                        .unwrap();
                    return;
                }
                let mut daemon = UnixStream::connect(upstream).await.unwrap();
                daemon.write_all(line.as_bytes()).await.unwrap();
                if matches!(pass, Pass::LoseAnswer) {
                    BufReader::new(daemon).read_line(&mut line).await.unwrap();
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut daemon).await;
            });
        }
    });
    socket
}

fn is_launch(request: &Value) -> bool {
    request["type"] == "spawn"
}

async fn through(project: &Project, socket: &Path) -> Mcp {
    let mut command = pu();
    command.arg("--socket").arg(socket).arg("mcp");
    command.current_dir(&project.root);
    Mcp::open(command, NEWEST).await
}

/// The answer to a start is lost: it is asked for again, and is the first
/// agent's.
#[tokio::test]
async fn given_a_lost_answer_to_a_start_should_find_the_one_agent() {
    let (project, direct) = project().await;
    let launches = Arc::new(Mutex::new(Vec::new()));
    let seen = launches.clone();
    let socket = proxy(&project, move |request| {
        if !is_launch(request) {
            return Pass::On;
        }
        let mut seen = seen.lock().unwrap();
        seen.push(request.clone());
        if seen.len() == 1 {
            Pass::LoseAnswer
        } else {
            Pass::On
        }
    });
    let mcp = through(&project, &socket).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    let launches = launches.lock().unwrap().clone();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[0], launches[1]);
    assert_eq!(launches[0]["op_id"], started["start_id"]);
    assert_eq!(launches[0]["base_commit"], started["commit"]);
    assert_eq!(listed(&direct, json!({})).await, [id(&started)]);
}

/// A start whose outcome stays unknown can be repeated until it is known, by
/// this server or the next one, and starts one agent.
#[tokio::test]
async fn given_a_start_of_unknown_outcome_should_settle_when_repeated() {
    let (project, direct) = project().await;
    let lost = Arc::new(Mutex::new(true));
    let losing = lost.clone();
    let socket = proxy(&project, move |request| {
        if is_launch(request) && *losing.lock().unwrap() {
            Pass::LoseAnswer
        } else {
            Pass::On
        }
    });
    let mcp = through(&project, &socket).await;
    let arguments = json!({"name": "once", "prompt": "say hi"});
    let error = mcp.refused("agent_spawn", arguments.clone()).await;
    assert_eq!(error["code"], "START_UNKNOWN", "{error}");
    let start = error["start_id"].as_str().unwrap().to_owned();
    // It can be waited for too, and says the same.
    let waited = mcp.refused("agent_wait", json!({"ids": [start]})).await;
    assert_eq!(waited["code"], "START_UNKNOWN");

    // The branch moves on, and the repeat still means the first start.
    commit(&project.root);
    *lost.lock().unwrap() = false;
    let mut again = arguments;
    again["start_id"] = json!(start);
    let started = mcp.call("agent_spawn", again.clone()).await;
    assert_eq!(started["commit"], error["commit"]);
    again["base"] = error["commit"].clone();
    assert_eq!(
        id(&mcp.call("agent_spawn", again.clone()).await),
        id(&started)
    );

    // The next server knows nothing of it, and says how to ask.
    let next = project.mcp(NEWEST).await;
    let unknown = next.refused("agent_wait", json!({"ids": [start]})).await;
    assert_eq!(unknown["code"], "UNKNOWN_START");
    assert_eq!(
        id(&next.call("agent_spawn", again.clone()).await),
        id(&started)
    );
    assert_eq!(listed(&direct, json!({})).await, [id(&started)]);

    // Another request under its ID is refused, here and by the daemon.
    again["prompt"] = json!("say something else");
    for server in [&mcp, &next, &project.mcp(NEWEST).await] {
        let error = server.refused("agent_spawn", again.clone()).await;
        assert_eq!(error["code"], "OP_CONFLICT", "{error}");
        assert!(error["next"].is_string());
    }
    assert_eq!(listed(&direct, json!({})).await.len(), 1);
}

/// The daemon is still carrying the start out, then says who it is.
#[tokio::test]
async fn given_a_start_in_progress_should_ask_until_it_is_done() {
    let (project, _direct) = project().await;
    let asked = Mutex::new(0);
    let socket = proxy(&project, move |request| {
        let mut asked = asked.lock().unwrap();
        *asked += u32::from(is_launch(request));
        if is_launch(request) && *asked == 1 {
            let code = "OP_IN_PROGRESS";
            return Pass::Answer(json!({"type": "error", "code": code, "message": "running"}));
        }
        Pass::On
    });
    let mcp = through(&project, &socket).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    assert_eq!(wait(&mcp, id(&started)).await["said"], "hi");
    let start = wait(&mcp, started["start_id"].as_str().unwrap()).await;
    assert_eq!(
        (&start["state"], id(&start)),
        (&json!("started"), id(&started))
    );
}

/// A daemon that restarted during a start can't say what became of it.
#[tokio::test]
async fn given_a_start_cut_short_by_a_restart_should_say_to_look_first() {
    let (project, _direct) = project().await;
    let socket = proxy(&project, |request| match is_launch(request) {
        true => {
            Pass::Answer(json!({"type": "error", "code": "OP_UNKNOWN", "message": "cut short"}))
        }
        false => Pass::On,
    });
    let mcp = through(&project, &socket).await;
    let error = mcp
        .refused("agent_spawn", json!({"name": "say-hi", "prompt": "say hi"}))
        .await;
    assert_eq!(error["code"], "OP_UNKNOWN");
    assert!(error["next"].as_str().unwrap().contains("agent_list"));
}

/// The receipt of a message is lost: it is not sent again, and its ID tells
/// whether it arrived.
#[tokio::test]
async fn given_a_lost_receipt_should_say_so_and_never_send_twice() {
    let (project, direct) = project().await;
    let started = direct
        .call(
            "agent_spawn",
            json!({"name": "say-one", "prompt": "say one"}),
        )
        .await;
    let agent = id(&started);
    wait(&direct, agent).await;
    let deliver = Arc::new(Mutex::new(true));
    let delivers = deliver.clone();
    let socket = proxy(&project, move |request| {
        match (
            request["type"] == "conversation_submit",
            *delivers.lock().unwrap(),
        ) {
            (false, _) => Pass::On,
            (true, true) => Pass::LoseAnswer,
            // Nothing the daemon would say: the connection just broke.
            (true, false) => Pass::Answer(json!("")),
        }
    });
    let mcp = through(&project, &socket).await;
    let send = json!({"agent": agent, "message": "say two"});
    let error = mcp.refused("agent_send", send.clone()).await;
    assert_eq!(error["code"], "DELIVERY_UNKNOWN", "{error}");
    assert_eq!(
        wait(&mcp, error["message_id"].as_str().unwrap()).await["said"],
        "two"
    );

    *deliver.lock().unwrap() = false;
    let error = mcp.refused("agent_send", send).await;
    assert_eq!(error["code"], "DELIVERY_UNKNOWN", "{error}");
    let ids = json!({"ids": [error["message_id"]]});
    let missing = mcp.refused("agent_wait", ids).await;
    assert_eq!(missing["code"], "DELIVERY_NOT_FOUND", "{missing}");
    assert!(missing["next"].as_str().unwrap().contains("send it again"));

    let read = direct.call("agent_read", json!({"agents": [agent]})).await;
    let messages = read["agents"][0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4, "{read:#}");
}

/// A daemon of its own, which `pu mcp` starts and this kills.
struct OwnDaemon {
    home: tempfile::TempDir,
    root: PathBuf,
}

impl OwnDaemon {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("pu-mcp-")
            .tempdir()
            .unwrap();
        let built = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
        assert!(built.exists(), "run `cargo build -p pu-engine`");
        // `pu` refuses an engine its group can write.
        let engine = home.path().join("pu-engine");
        std::fs::copy(built, &engine).unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root = repository(&home.path().join("project"));
        Self { home, root }
    }

    fn command(&self, engine: &str) -> tokio::process::Command {
        let program = env!("CARGO_BIN_EXE_pu");
        let command = pu_engine::test_isolation::program(program, self.home.path());
        let mut command = tokio::process::Command::from(command);
        command
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .env("PU_ENGINE_PATH", self.home.path().join(engine))
            .arg("--socket")
            .arg(self.home.path().join("test.sock"))
            .arg("mcp")
            .current_dir(&self.root)
            .kill_on_drop(true);
        command
    }

    async fn init(&self) {
        let mut command = self.command("pu-engine");
        // The same command, but `init` for `mcp`.
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_owned())
            .collect();
        let mut init =
            pu_engine::test_isolation::program(env!("CARGO_BIN_EXE_pu"), self.home.path());
        init.args(&args[..args.len() - 1]).args(["init", "--json"]);
        for (name, value) in command.as_std().get_envs() {
            if let Some(value) = value {
                init.env(name, value);
            }
        }
        init.current_dir(&self.root);
        command.kill_on_drop(true);
        let done = tokio::process::Command::from(init).output().await.unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        configure(&self.root);
    }

    fn kill(&self) {
        let file = self.home.path().join("test.sock.pid");
        let pid = std::fs::read_to_string(file).unwrap();
        let killed = std::process::Command::new("kill")
            .args(["-9", pid.trim()])
            .status();
        assert!(killed.unwrap().success());
    }
}

impl Drop for OwnDaemon {
    fn drop(&mut self) {
        if let Ok(pid) = std::fs::read_to_string(self.home.path().join("test.sock.pid")) {
            let _ = std::process::Command::new("kill")
                .args(["-9", pid.trim()])
                .status();
        }
    }
}

/// The daemon dies while a call waits: the call goes on with the next one,
/// which it starts itself, and so does everything after.
#[tokio::test]
async fn given_a_daemon_that_dies_during_a_wait_should_start_another_and_go_on() {
    let own = OwnDaemon::new();
    own.init().await;
    let mcp = Mcp::open(own.command("pu-engine"), NEWEST).await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let ids = json!({"name": "agent_wait", "arguments": {"ids": [id(&started)]}});
    let waiting = mcp.begin(&mcp.request("tools/call", ids)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    own.kill();
    let answer = tokio::time::timeout(Duration::from_secs(50), waiting).await;
    let waited = answer.expect("the wait hung").unwrap()["result"].clone();
    assert!(waited["structuredContent"].is_object(), "{waited:#}");
    assert_eq!(listed(&mcp, json!({})).await, [id(&started)]);

    own.kill();
    assert_eq!(listed(&mcp, json!({})).await, [id(&started)]);
}

/// No daemon can be started: the call says what to do, and the server works
/// once there is one.
#[tokio::test]
async fn given_a_daemon_that_cannot_start_should_say_so_and_stay_up() {
    let own = OwnDaemon::new();
    let mcp = Mcp::open(own.command("not-yet"), NEWEST).await;
    let error = mcp
        .refused("agent_list", json!({"all_projects": true}))
        .await;
    assert!(
        error["message"].as_str().unwrap().contains("pu-engine"),
        "{error}"
    );
    assert!(error["next"].is_string(), "{error}");
    std::fs::copy(
        own.home.path().join("pu-engine"),
        own.home.path().join("not-yet"),
    )
    .unwrap();
    assert!(listed(&mcp, json!({"all_projects": true})).await.is_empty());
}

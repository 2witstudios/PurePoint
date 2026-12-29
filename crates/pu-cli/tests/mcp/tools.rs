//! What each tool does, with a scripted agent in a daemon of this process
//! (MCP-4).

use std::path::Path;
use std::time::Duration;

use pu_engine::gate::gate_shell;
use serde_json::{Value, json};

use crate::client::{Mcp, NEWEST, Project, commit, git};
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
      printf '%s %s %s\n%s\n' "$PU_AGENT_ID" "$PU_RUN_ID" "$PU_CREDENTIAL" "$line" >> "$(dirname "$0")/opened.log"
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
pub fn configure(root: &Path) {
    let script = root.join(".pu/agent.sh");
    std::fs::write(&script, AGENT).unwrap();
    // Git's own `sh` on Windows.
    let shell = gate_shell();
    assert_eq!(shell.name, "sh", "these tests need sh");
    let plain = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let quote = if cfg!(windows) { "\"" } else { "" };
    let command = format!(
        "{quote}{}{quote} {}",
        plain(shell.program()),
        plain(&script)
    );
    let config = format!(
        "worktrees:\n  dir: {}\ndefaultAgent: scripted\nagents:\n  scripted:\n    name: scripted\n    command: {}\n    driver: acp\n    mode: chat\n",
        json!(root.with_extension("trees")),
        json!(command),
    );
    std::fs::write(root.join(".pu/config.yaml"), config).unwrap();
}

pub async fn project() -> (Project, Mcp) {
    let project = Project::new().await;
    configure(&project.root);
    let mcp = project.mcp(NEWEST).await;
    (project, mcp)
}

pub fn id(value: &Value) -> &str {
    value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no id in {value:#}"))
}

/// Wait for one thing and return how it ended.
pub async fn wait(mcp: &Mcp, id: &str) -> Value {
    let waited = mcp.call("agent_wait", json!({"ids": [id]})).await;
    assert_eq!(waited["still_running"], json!([]), "{waited:#}");
    waited["finished"][0].clone()
}

pub async fn listed(mcp: &Mcp, arguments: Value) -> Vec<String> {
    let list = mcp.call("agent_list", arguments).await;
    let agents = list["agents"].as_array().unwrap().iter();
    agents.map(|agent| id(agent).to_owned()).collect()
}

/// Return once `agent` is the one that works. One that was just started takes
/// a while to on a busy machine.
async fn works(mcp: &Mcp, agent: &str) {
    let started = std::time::Instant::now();
    while listed(mcp, json!({"state": "working"})).await != [agent] {
        if started.elapsed() > Duration::from_secs(20) {
            panic!(
                "never worked: {:#}",
                mcp.call("agent_list", json!({})).await
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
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
    works(&mcp, &agent).await;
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
    works(&mcp, id(&started)).await;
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

/// The run of the scripted `agent`, which it has from its environment.
pub async fn run_of(root: &Path, agent: &str) -> String {
    let started = tokio::time::Instant::now();
    loop {
        let log = std::fs::read_to_string(root.join(".pu/opened.log")).unwrap_or_default();
        let its = |line: &str| Some(line.strip_prefix(agent)?.trim().to_owned());
        if let Some(run) = log.lines().find_map(its) {
            return run;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{agent}: {log}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The caller is the agent whose run it comes from. It is marked in the list, and can't
/// end, interrupt, message or wait for itself.
#[tokio::test]
async fn given_a_call_on_itself_should_refuse() {
    let (project, mcp) = project().await;
    let started = mcp
        .call("agent_spawn", json!({"name": "hold", "prompt": "do-hold"}))
        .await;
    let agent = id(&started);
    let mut command = project.command();
    command.env("PU_RUN_ID", run_of(&project.root, agent).await);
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
    // Run by the person's shell: PowerShell on Windows.
    let (works, repeats) = if cfg!(windows) {
        (
            "cmd /c exit 0",
            "while ($true) { Write-Output ('heard-' + (Read-Host)) }",
        )
    } else {
        ("true", "sed s/^/heard-/")
    };
    for (name, command) in [
        ("fails", "echo built; sleep 1; exit 3"),
        ("works", works),
        ("repeats", repeats),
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

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use pu_core::conversation::Conversation;

use super::*;

/// This machine's daemon as its answers alone. `answer` gives none to a
/// request that is never answered.
pub(super) fn daemon(
    answer: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
) -> (tempfile::TempDir, PurePoint) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
    let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut line = String::new();
                BufReader::new(reader).read_line(&mut line).await.unwrap();
                match answer(&serde_json::from_str(&line).unwrap()) {
                    Some(answer) => {
                        let _ = writer.write_all(format!("{answer}\n").as_bytes()).await;
                    }
                    None => std::future::pending().await,
                }
            });
        }
    });
    let here = Here {
        named: Some(dir.path().to_string_lossy().into_owned()),
        session: None,
        cwd: dir.path().into(),
    };
    let running: StartDaemon = Arc::new(|| Box::pin(async { Ok(()) }));
    (dir, PurePoint::new(socket, here, running))
}

async fn call(tools: &PurePoint, name: &str, arguments: Value) -> Value {
    let call = Call {
        name: name.into(),
        arguments: serde_json::from_value(arguments).unwrap(),
        ..Default::default()
    };
    match tools.call(call).await.unwrap() {
        CallToolResponse::Complete(result) => result.structured_content.unwrap(),
        other => panic!("not finished: {other:?}"),
    }
}

/// Machines in a mesh, each with one agent named after it.
pub(super) fn mesh(request: &Value, machines: &[&str]) -> Option<Value> {
    if request["type"] == "mesh_status" {
        let entry = |name: &&str| {
            json!({"id": format!("m-{name}"), "kind": "computer", "name": name,
                   "cert_serial": "1", "admin": false})
        };
        let members: Vec<_> = machines.iter().map(entry).collect();
        return Some(json!({
            "type": "mesh_result",
            "mesh": {"mesh_id": "mesh", "name": "home", "member_id": format!("m-{}", machines[0]),
                     "admin": true, "policy_version": 1, "cert_expires_at": 0,
                     "root_fingerprint": ""},
            "policy": {"mesh_id": "mesh", "name": "home", "version": 1, "admin_epoch": 1,
                       "issued_at": 0, "hub": null, "members": members, "revoked": [], "grants": []},
        }));
    }
    let (member, request) = match request["type"].as_str() {
        Some("mesh_peer_call") => (request["member"].as_str().unwrap(), &request["request"]),
        _ => (machines[0], request),
    };
    let name = member.trim_start_matches("m-");
    let id = format!("ag-{name}");
    let not_found = json!({"type": "error", "code": "AGENT_NOT_FOUND", "message": "no such agent"});
    Some(match request["type"].as_str().unwrap() {
        "inventory" => {
            let agent = json!({
                "project_root": "/work", "cwd": "/work", "worktree_id": null, "id": id,
                "name": name, "agent_type": "claude", "state": "running", "pid": 1,
                "exit_code": null, "idle_seconds": null, "started_at": "2026-12-25T00:00:00Z",
                "mode": "chat",
            });
            let none = json!({"projects": 0, "worktrees": 0, "agents": 0, "running": 0,
                "suspended": 0, "broken": 0, "unknown": 0, "running_ai_agents": 0,
                "running_terminals": 0});
            json!({"type": "inventory", "observed_at": "2026-12-25T00:00:00Z",
                   "project_root": null, "complete": true, "summary": none, "projects": [],
                   "agents": [agent], "worktrees": []})
        }
        "resolve_agent" if request["agent_id"] == json!(id) => {
            json!({"type": "agent_resolved", "agent_id": id, "project_root": "/work",
                   "worktree_id": null, "mode": "chat"})
        }
        "conversation_submit" if request["agent_id"] == json!(id) => {
            json!({"type": "conversation_receipt", "agent_id": id, "requests": [], "delivery": {
                "request_id": request["request_id"], "message_id": name, "turn_id": "t",
                "state": "queued"}})
        }
        _ => not_found,
    })
}

pub(super) fn join_mesh(dir: &tempfile::TempDir) {
    let marker = pu_core::mesh::store::mesh_dir(dir.path());
    std::fs::create_dir_all(&marker).unwrap();
    std::fs::write(marker.join("root.pem"), "").unwrap();
}

/// A mesh of here and studio, where `special` may answer a request to studio
/// itself.
fn with_studio(
    special: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
) -> (tempfile::TempDir, PurePoint) {
    let (dir, tools) = daemon(move |request| {
        let to_studio = request["type"] == "mesh_peer_call";
        let answer = to_studio.then(|| special(&request["request"])).flatten();
        answer.or_else(|| mesh(request, &["here", "studio"]))
    });
    join_mesh(&dir);
    (dir, tools)
}

fn refusal(code: &str) -> Value {
    json!({"type": "error", "code": code, "message": format!("it said {code}")})
}

/// The session closed after the message had left: it may have arrived, so
/// nobody may be told that it didn't.
#[tokio::test]
async fn given_a_lost_answer_to_a_message_should_say_that_it_may_have_arrived() {
    for code in ["ANSWER_LOST", "REVOKED", "CERT_EXPIRED"] {
        let (_dir, tools) = with_studio(move |request| {
            (request["type"] == "conversation_submit").then(|| refusal(code))
        });
        let message = json!({"agent": "studio:ag-studio", "message": "hi"});
        let error = call(&tools, "agent_send", message).await["error"].clone();
        assert_eq!(error["code"], "DELIVERY_UNKNOWN", "{error:#}");
        let id = error["message_id"].as_str().unwrap();
        assert!(id.starts_with("studio:ag-studio/ms-"), "{id}");
    }
    // Nothing had left.
    let (_dir, tools) = with_studio(|request| {
        (request["type"] == "conversation_submit").then(|| refusal("PEER_UNREACHABLE"))
    });
    let message = json!({"agent": "studio:ag-studio", "message": "hi"});
    let error = call(&tools, "agent_send", message).await["error"].clone();
    assert_eq!(error["code"], "PEER_UNREACHABLE", "{error:#}");
}

/// A terminal has no turns, on another machine too: nothing is typed.
#[tokio::test]
async fn given_a_terminal_on_another_machine_should_refuse_to_steer_or_queue() {
    let (_dir, tools) = with_studio(|request| match request["type"].as_str() {
        Some("resolve_agent") => Some(json!({
            "type": "agent_resolved", "agent_id": "ag-studio", "mode": "terminal",
        })),
        Some("input") => Some(json!({"type": "ok"})),
        _ => None,
    });
    for when in ["steer", "queue"] {
        let message = json!({"agent": "studio:ag-studio", "message": "hi", "when": when});
        let error = call(&tools, "agent_send", message).await["error"].clone();
        assert_eq!(error["code"], "INVALID_ARGUMENT", "{when}: {error:#}");
    }
    let message = json!({"agent": "studio:ag-studio", "message": "hi"});
    let sent = call(&tools, "agent_send", message).await;
    assert_eq!(sent["state"], "typed_into_terminal", "{sent:#}");
}

/// Typing into a terminal can outlast a call. The call ends in time and the
/// typing goes on, once.
#[tokio::test(start_paused = true)]
async fn given_a_message_that_takes_long_should_return_and_let_it_go_on() {
    let typed = Arc::new(Mutex::new(0));
    let count = typed.clone();
    let (_dir, tools) = daemon(move |request| match request["type"].as_str() {
        Some("resolve_agent") => mesh(request, &["here"]),
        Some("conversation_submit") => Some(refusal("NOT_A_CHAT")),
        Some("conversation_send") => Some(refusal("NOT_A_CHAT")),
        Some("input") => {
            *count.lock().unwrap() += 1;
            None
        }
        _ => Some(refusal("AGENT_NOT_FOUND")),
    });
    let began = tokio::time::Instant::now();
    let message = json!({"agent": "ag-here", "message": "hi"});
    let sent = call(&tools, "agent_send", message).await;
    assert_eq!(sent["state"], "sending", "{sent:#}");
    assert!(
        sent["next"]
            .as_str()
            .unwrap()
            .contains("don't send it again")
    );
    assert!(began.elapsed() <= PATIENCE + Duration::from_secs(1));
    assert_eq!(*typed.lock().unwrap(), 1);
}

/// A link that drops for a moment doesn't end a wait; one that stays down
/// ends it with what to do.
#[tokio::test(start_paused = true)]
async fn given_a_dropped_link_should_go_on_waiting_for_a_while() {
    let asked = Arc::new(Mutex::new(0));
    let (_dir, tools) = with_studio(move |request| {
        if request["type"] != "conversation_delivery" {
            return None;
        }
        let mut asked = asked.lock().unwrap();
        *asked += 1;
        Some(match *asked {
            1..=3 => refusal("PEER_UNREACHABLE"),
            _ => json!({"type": "conversation_receipt", "agent_id": "ag-studio", "requests": [],
                "delivery": {"request_id": "ms-1", "message_id": "m", "turn_id": "t",
                             "state": "completed"}}),
        })
    });
    let wait = json!({"ids": ["studio:ag-studio/ms-1"]});
    let waited = call(&tools, "agent_wait", wait).await;
    assert_eq!(waited["finished"][0]["state"], "completed", "{waited:#}");

    let (_dir, tools) = with_studio(|request| {
        let waits = ["conversation_delivery", "conversation_subscribe"];
        let waits = waits.contains(&request["type"].as_str().unwrap());
        waits.then(|| refusal("PEER_UNREACHABLE"))
    });
    for id in ["studio:ag-studio/ms-1", "studio:ag-studio"] {
        let error = call(&tools, "agent_wait", json!({"ids": [id]})).await["error"].clone();
        assert_eq!(error["code"], "PEER_UNREACHABLE", "{id}: {error:#}");
        assert!(error["next"].as_str().unwrap().contains("out of reach"));
    }
}

/// "No agents" must mean that somebody looked.
#[tokio::test]
async fn given_a_machine_the_project_is_not_on_should_say_so() {
    let project = Arc::new(Mutex::new(String::new()));
    let root = project.clone();
    let (dir, tools) = daemon(move |request| {
        if request["type"] == "inventory" && request["kind"] == "projects" {
            let mut answer = mesh(request, &["here", "studio"]).unwrap();
            let root = root.lock().unwrap().clone();
            answer["agents"] = json!([]);
            answer["projects"] = json!([{"project_root": root, "name": "only-here",
                "available": true, "error": null, "counts": answer["summary"]}]);
            return Some(answer);
        }
        mesh(request, &["here", "studio"])
    });
    join_mesh(&dir);
    *project.lock().unwrap() = dir.path().to_string_lossy().into_owned();
    for tool in ["agent_list", "worktree_list"] {
        let list = call(&tools, tool, json!({"machine": "studio"})).await;
        assert_eq!(list["error"]["code"], "NOT_ON_MACHINE", "{tool}: {list:#}");
    }
}

/// Turned away at the door, a start may be tried again under its ID.
#[tokio::test]
async fn given_a_busy_daemon_should_start_when_repeated() {
    let full = Arc::new(Mutex::new(true));
    let still = full.clone();
    let (_dir, tools) = daemon(move |_| {
        Some(if *still.lock().unwrap() {
            refusal("BUSY")
        } else {
            json!({"type": "spawn_result", "worktree_id": null, "agent_id": "ag-one",
                   "status": "running"})
        })
    });
    let mut start = json!({"name": "one", "prompt": "go", "worktree": "main_checkout"});
    let error = call(&tools, "agent_spawn", start.clone()).await["error"].clone();
    assert_eq!(error["code"], "BUSY", "{error:#}");
    *full.lock().unwrap() = false;
    start["start_id"] = error["start_id"].clone();
    let started = call(&tools, "agent_spawn", start).await;
    assert_eq!(started["id"], "ag-one", "{started:#}");
}

/// Calls at once, each for a machine of its own, reach that machine alone.
#[tokio::test]
async fn given_calls_for_several_machines_at_once_should_not_mix_them() {
    const MACHINES: [&str; 4] = ["here", "studio", "mini", "laptop"];
    let (dir, tools) = daemon(|request| mesh(request, &MACHINES));
    join_mesh(&dir);

    let mut calls = tokio::task::JoinSet::new();
    for turn in 0..40 {
        let machine = MACHINES[1 + turn % 3];
        let tools = tools.clone();
        calls.spawn(async move {
            let agent = format!("{machine}:ag-{machine}");
            let (list, sent) = tokio::join!(
                call(
                    &tools,
                    "agent_list",
                    json!({"machine": machine, "all_projects": true})
                ),
                call(
                    &tools,
                    "agent_send",
                    json!({"agent": agent, "message": "hi"})
                ),
            );
            let agents = list["agents"]
                .as_array()
                .unwrap_or_else(|| panic!("{list:#}"));
            assert_eq!(
                (agents.len(), &agents[0]["id"]),
                (1, &json!(agent)),
                "{list:#}"
            );
            assert_eq!(sent["agent"], json!(agent), "{sent:#}");
            assert_eq!(sent["state"], "queued");
        });
    }
    while let Some(done) = calls.join_next().await {
        done.unwrap();
    }

    let all = call(&tools, "agent_list", json!({"all_projects": true})).await;
    let ids: Vec<_> = all["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["id"].clone())
        .collect();
    assert_eq!(
        ids,
        [
            "ag-here",
            "laptop:ag-laptop",
            "mini:ag-mini",
            "studio:ag-studio"
        ]
    );
    let error = call(&tools, "agent_list", json!({"machine": "attic"})).await;
    assert_eq!(error["error"]["code"], machine_address::UNKNOWN_MACHINE);
}

/// A start that takes longer than a call may is not lost: the call returns
/// its ID, and the start goes on.
#[tokio::test(start_paused = true)]
async fn given_a_slow_start_should_return_its_id_and_go_on() {
    let slow = Arc::new(Mutex::new(true));
    let still = slow.clone();
    let (dir, tools) = daemon(move |request| match request["type"].as_str() {
        Some("spawn") if *still.lock().unwrap() => {
            Some(json!({"type": "error", "code": "OP_IN_PROGRESS", "message": "running"}))
        }
        Some("spawn") => Some(json!({
            "type": "spawn_result", "worktree_id": null, "agent_id": "ag-slow", "status": "running",
        })),
        other => panic!("unexpected: {other:?}"),
    });
    std::fs::write(dir.path().join("marker"), "").unwrap();
    let start = json!({"name": "slow", "prompt": "go", "worktree": "main_checkout"});
    let began = tokio::time::Instant::now();
    let starting = call(&tools, "agent_spawn", start).await;
    assert_eq!(starting["state"], "starting", "{starting:#}");
    assert!(began.elapsed() <= PATIENCE + Duration::from_secs(1));
    let id = starting["start_id"].as_str().unwrap();

    let waited = call(&tools, "agent_wait", json!({"ids": [id]})).await;
    assert_eq!(waited["still_running"], json!([id]));
    *slow.lock().unwrap() = false;
    let waited = call(&tools, "agent_wait", json!({"ids": [id]})).await;
    let done = &waited["finished"][0];
    assert_eq!(
        (&done["id"], &done["state"]),
        (&json!("ag-slow"), &json!("started"))
    );
}

/// No page is larger than a model can take, and all of them together have
/// everything once.
#[tokio::test]
async fn given_a_long_list_should_give_it_in_pages() {
    const AGENTS: usize = 150;
    let (_dir, tools) = daemon(|request| {
        let mut answer = mesh(request, &["here"]).unwrap();
        let one = answer["agents"][0].clone();
        let agent = |number: usize| {
            let mut agent = one.clone();
            agent["id"] = json!(format!("ag-{number:08}"));
            agent["started_at"] = json!(format!("2026-12-25T00:{:02}:00Z", number % 60));
            agent
        };
        answer["agents"] = (0..AGENTS).map(agent).collect();
        Some(answer)
    });
    let (mut seen, mut cursor, mut pages) = (Vec::new(), None, 0);
    loop {
        let mut page = json!({"all_projects": true});
        if let Some(cursor) = cursor {
            page["cursor"] = cursor;
        }
        let page = call(&tools, "agent_list", page).await;
        assert!(
            page.to_string().len() <= LIST_SIZE + 300,
            "{}",
            page.to_string().len()
        );
        assert_eq!(page["agents"][0]["state"], "idle", "{page:#}");
        seen.extend(
            page["agents"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["id"].to_string()),
        );
        pages += 1;
        match page.get("next_cursor") {
            Some(next) => cursor = Some(next.clone()),
            None => break,
        }
    }
    assert!(pages > 1);
    assert_eq!(seen[0], "\"ag-00000059\"", "the newest first");
    assert_eq!(seen.len(), AGENTS, "each once");
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), AGENTS);
}

/// The person can change the sandbox at any turn, so what counts is what the
/// chat says at the time of the call.
#[tokio::test]
async fn given_a_sandboxed_chat_should_look_and_not_act() {
    let setting = |current: Value| {
        let mut setting = json!({"id": "sandbox", "label": "Sandbox", "kind": "choice",
                                 "applies": "next_turn"});
        setting["current"] = current;
        json!([setting])
    };
    for (settings, mode, may_act) in [
        (json!([]), json!("plan"), true),
        (setting(json!("danger-full-access")), json!("auto"), true),
        (setting(json!("danger-full-access")), json!("plan"), false),
        (setting(json!("workspace-write")), json!("auto"), false),
        (setting(json!("read-only")), json!(null), false),
        (setting(json!(null)), json!("auto"), false),
    ] {
        let session = json!({"settings": settings, "current_mode": mode});
        let about = session.to_string();
        let (_dir, tools) = daemon(move |request| {
            if request["type"] == "conversation_get" && request["agent_id"] == "ag-me" {
                let thread = serde_json::from_value(json!({"driver": "codex"})).unwrap();
                let blank = Conversation::new("ag-me", thread, Default::default());
                let mut snapshot = serde_json::to_value(blank.snapshot()).unwrap();
                for (key, value) in session.as_object().unwrap() {
                    snapshot["session"][key] = value.clone();
                }
                return Some(json!({"type": "conversation", "agent_id": "ag-me",
                                   "snapshot": snapshot}));
            }
            mesh(request, &["here"])
        });
        let me = Caller {
            permissions: None,
            agent: Some("ag-me".into()),
        };
        let ask = async |name: &str, arguments: Value| {
            let call = Call {
                name: name.into(),
                arguments: serde_json::from_value(arguments).unwrap(),
                caller: me.clone(),
                ..Default::default()
            };
            match tools.call(call).await.unwrap() {
                CallToolResponse::Complete(result) => result.structured_content.unwrap(),
                other => panic!("not finished: {other:?}"),
            }
        };
        let message = json!({"agent": "ag-here", "message": "hi"});
        let sent = ask("agent_send", message).await;
        assert_eq!(
            sent["error"]["code"] != "SANDBOXED",
            may_act,
            "{about}: {sent:#}"
        );
        // It only looks, and yet has the person's sign-ins.
        let tabs = ask("browser_tabs", json!({})).await;
        assert_eq!(
            tabs["error"]["code"] != "SANDBOXED",
            may_act,
            "{about}: {tabs:#}"
        );
        let list = ask("agent_list", json!({})).await;
        assert_ne!(list["error"]["code"], "SANDBOXED", "{about}");
    }
}

/// What `machine` answers about the tool `request` keeps.
fn kept(request: &Value) -> Value {
    json!({"type": "own_tool", "tool": {"tool": request["tool"], "added_at": 0, "state": "ready"}})
}

/// C16: a server on the web is as good for every machine, so it goes to the
/// hub, unless that doesn't take it. All else stays here.
#[tokio::test]
async fn given_a_new_tool_should_put_it_where_it_does_most_good() {
    for (takes, is, expected) in [
        (true, "web", "studio"),
        (false, "web", "local"),
        (true, "server", "local"),
    ] {
        let (dir, tools) = daemon(move |request| {
            let there = request["type"] == "mesh_peer_call";
            let asked = if there { &request["request"] } else { request };
            match asked["type"].as_str().unwrap() {
                "mesh_status" => {
                    let mut status = mesh(request, &["here", "studio"]).unwrap();
                    status["policy"]["hub"] = json!("m-studio");
                    Some(status)
                }
                "own_tool_catalog" => {
                    Some(json!({"type": "own_tool_catalog", "revision": "1", "sets": []}))
                }
                "own_tool_save" if there && !takes => {
                    Some(json!({"type": "error", "code": "not_granted", "message": "no"}))
                }
                "own_tool_save" => Some(kept(asked)),
                // Where it went, it is tried.
                "own_tool_try" => {
                    assert_eq!(there, takes && asked["name"] == "linear" && is == "web");
                    let tool = json!({"name": "linear", "runs": {"kind": "web", "url": "x"}});
                    Some(kept(&json!({"tool": tool})))
                }
                other => panic!("{other}"),
            }
        });
        join_mesh(&dir);
        let mut new = json!({"action": "add", "name": "linear", "is": is});
        match is {
            "web" => new["url"] = json!("https://mcp.linear.app/mcp"),
            _ => new["command"] = json!("npx"),
        }
        let added = call(&tools, "tool_change", new).await;
        let machine = added["machine"].as_str().unwrap_or("local");
        assert_eq!(machine, expected, "{added:#}");
        assert_eq!(added["notes"].is_array(), !takes, "{added:#}");
    }
}

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

/// This machine's daemon as its answers alone. `answer` gives none to a
/// request that is never answered.
fn daemon(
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
fn mesh(request: &Value, machines: &[&str]) -> Option<Value> {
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

/// Calls at once, each for a machine of its own, reach that machine alone.
#[tokio::test]
async fn given_calls_for_several_machines_at_once_should_not_mix_them() {
    const MACHINES: [&str; 4] = ["here", "studio", "mini", "laptop"];
    let (dir, tools) = daemon(|request| mesh(request, &MACHINES));
    let marker = pu_core::mesh::store::mesh_dir(dir.path());
    std::fs::create_dir_all(&marker).unwrap();
    std::fs::write(marker.join("root.pem"), "").unwrap();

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
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), AGENTS);
}

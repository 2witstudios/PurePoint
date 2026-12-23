use super::*;

fn computer(id: &str, name: &str) -> RosterEntry {
    RosterEntry {
        cert_not_after: None,
        id: id.into(),
        kind: MemberKind::Computer,
        name: name.into(),
        cert_serial: "01".into(),
        admin: false,
    }
}

fn health() -> Response {
    serde_json::from_value(json!({
        "type": "health_report", "pid": 1, "uptime_seconds": 1, "protocol_version": 30,
        "projects": [], "agent_count": 0
    }))
    .unwrap()
}

fn inventory() -> Response {
    serde_json::from_value(json!({
        "type": "inventory", "observed_at": "2026-12-14T00:00:00Z", "project_root": null,
        "complete": true,
        "summary": {"projects": 0, "worktrees": 0, "agents": 0, "running": 0, "suspended": 0,
                    "broken": 0, "unknown": 0, "running_ai_agents": 0, "running_terminals": 0},
        "projects": [], "agents": [], "worktrees": []
    }))
    .unwrap()
}

fn stats() -> MachineStats {
    serde_json::from_value(json!({
        "cpu_count": 10, "load_1m": 2.14, "mem_total_bytes": 1000, "mem_used_bytes": 610,
        "disk_free_bytes": 212_000_000_000_u64, "disk_total_bytes": 994_000_000_000_u64,
        "agents_running": 3, "heavy_builds_running": 0,
        "agent_clis": [{"name": "claude", "installed": true}],
        "os": "linux", "sampled_at": "2026-12-21T00:00:00Z"
    }))
    .unwrap()
}

fn answer(request: &Request) -> Response {
    match request {
        Request::Health => health(),
        Request::MachineStats => Response::MachineStats(stats()),
        _ => inventory(),
    }
}

#[test]
fn given_the_router_and_member_codes_should_name_each_state() {
    for (code, state) in [
        ("PEER_UNREACHABLE", State::Unreachable),
        ("not_granted", State::NotGranted),
        ("REVOKED", State::Revoked),
        ("PEER_IDENTITY", State::Identity),
        ("PEER_VERSION", State::Version),
        ("PARSE_ERROR", State::Version),
        ("CERT_EXPIRED", State::Expired),
        ("NOT_IN_ROSTER", State::NotListed),
        ("AGENT_NOT_FOUND", State::Error),
    ] {
        assert_eq!(State::of_code(code), state, "{code}");
    }
}

#[test]
fn given_a_machine_that_does_not_know_this_one_yet_should_say_so_without_a_code() {
    let row = Row::new(&computer("m-b", "bravo"), false).fail("NOT_IN_ROSTER", "refused");
    let shown = table("home", &[row]);
    assert!(shown.contains("not_listed"), "{shown}");
    assert!(
        shown.contains("bravo doesn't know this machine yet."),
        "{shown}"
    );
    assert!(!shown.contains("NOT_IN_ROSTER"), "{shown}");
}

#[tokio::test(start_paused = true)]
async fn given_slow_and_dead_computers_should_bound_each_without_delaying_the_others() {
    let others = vec![
        computer("m-fast", "fast"),
        computer("m-slow", "slow"),
        computer("m-gone", "gone"),
        computer("m-deny", "deny"),
    ];
    let started = tokio::time::Instant::now();
    let rows = fan_out(others, DEFAULT_TIMEOUT, |member, request| async move {
        match member.as_str() {
            "m-slow" => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                Ok(answer(&request))
            }
            "m-gone" => Ok(Response::Error {
                code: "PEER_UNREACHABLE".into(),
                message: "no address is known".into(),
                detail: None,
            }),
            "m-deny" if matches!(request, Request::Inventory { .. }) => Ok(Response::Error {
                code: "not_granted".into(),
                message: "no grant".into(),
                detail: None,
            }),
            _ => Ok(answer(&request)),
        }
    })
    .await;
    // The slow computer costs its deadline once, not per computer.
    assert!(
        started.elapsed() <= DEFAULT_TIMEOUT + Duration::from_millis(50),
        "{:?}",
        started.elapsed()
    );
    let states: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.state))
        .collect();
    assert_eq!(
        states,
        [
            ("fast", State::Ok),
            ("slow", State::Timeout),
            ("gone", State::Unreachable),
            ("deny", State::NotGranted),
        ]
    );
    let gone = row_json(&rows[2]);
    assert_eq!(gone["error"]["code"], "PEER_UNREACHABLE");
    assert_eq!(
        gone["machine"],
        json!({"member_id": "m-gone", "name": "gone", "local": false})
    );
    assert!(gone.get("agents").is_none());
}

#[tokio::test(start_paused = true)]
async fn given_more_computers_than_dials_should_call_at_most_eight_at_once() {
    let others: Vec<_> = (0..20)
        .map(|i| computer(&format!("m-{i}"), &format!("c{i}")))
        .collect();
    let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (l, p) = (live.clone(), peak.clone());
    let rows = fan_out(others, DEFAULT_TIMEOUT, move |_, request| {
        let (live, peak) = (l.clone(), p.clone());
        async move {
            use std::sync::atomic::Ordering::SeqCst;
            let now = live.fetch_add(1, SeqCst) + 1;
            peak.fetch_max(now, SeqCst);
            tokio::time::sleep(Duration::from_millis(100)).await;
            live.fetch_sub(1, SeqCst);
            Ok(answer(&request))
        }
    })
    .await;
    assert_eq!(rows.len(), 20);
    assert!(rows.iter().all(|row| row.state == State::Ok));
    // Three calls per computer, eight computers at a time.
    assert!(peak.load(std::sync::atomic::Ordering::SeqCst) <= 3 * DIALS);
    assert!(peak.load(std::sync::atomic::Ordering::SeqCst) > 2);
}

#[test]
fn given_rows_should_print_a_table_and_remote_agents_as_addresses() {
    let mut inventory: serde_json::Value = serde_json::to_value(inventory()).unwrap();
    inventory["agents"] = json!([{
        "project_root": "/p", "cwd": "/p", "worktree_id": null, "id": "ag-1", "name": "builder",
        "agent_type": "claude", "state": "running", "pid": null, "exit_code": null,
        "idle_seconds": null, "started_at": "2026-12-14T00:00:00Z", "mode": "chat"
    }]);
    let inventory: Response = serde_json::from_value(inventory).unwrap();
    let mut me = Row::new(&computer("m-me", "laptop"), true);
    me.state = State::SelfLocal;
    let mut mini = Row::new(&computer("m-mini", "mini"), false);
    mini.state = State::Ok;
    mini.health = Some(health());
    mini.agents = Some(inventory);
    mini.stats = Some(stats());
    let gone = Row::new(&computer("m-gone", "gone"), false).fail("PEER_UNREACHABLE", "no address");
    let text = table("home", &[me, mini, gone]);
    for part in [
        "mesh home",
        "laptop    self",
        "mini      ok           linux         1        30  load 2.1/10 · mem 61% · 212 GB free · 3 agents  m-mini",
        "gone      unreachable  -             -         -  —                                               m-gone",
        "gone: PEER_UNREACHABLE: no address",
        "mini:ag-1  builder  running",
    ] {
        assert!(text.contains(part), "{part:?} in\n{text}");
    }
}

fn with_project(root: &str, project_id: &str, complete: bool) -> Response {
    let mut value = serde_json::to_value(inventory()).unwrap();
    value["complete"] = json!(complete);
    value["projects"] = json!([{
        "project_root": root, "name": "app", "available": true, "error": null,
        "counts": value["summary"], "project_id": project_id,
        "remote_url": "https://github.com/o/app.git"
    }]);
    serde_json::from_value(value).unwrap()
}

/// MESH-RUN.6: in a project, each machine says whether it has it; a machine
/// that can't read all its projects is not said to lack it.
#[test]
fn given_a_project_should_show_which_machines_have_it() {
    let row = |name: &str, agents: Option<Response>| {
        let mut row = Row::new(&computer(name, name), name == "laptop");
        row.agents = agents;
        row
    };
    let mut rows = vec![
        row("laptop", Some(with_project("/work/app", "p-app", true))),
        row("mini", Some(with_project("/srv/app", "p-app", true))),
        row("tower", Some(with_project("/srv/other", "p-other", true))),
        row("odd", Some(with_project("/srv/other", "p-other", false))),
        row("gone", None),
    ];
    find_checkouts(&mut rows, Path::new("/work/app/src"));

    assert_eq!(row_json(&rows[1])["project_root"], "/srv/app");
    assert_eq!(row_json(&rows[2]).get("project_root"), Some(&Value::Null));
    assert_eq!(row_json(&rows[3]).get("project_root"), None);
    assert_eq!(row_json(&rows[4]).get("project_root"), None);
    let text = table("home", &rows);
    let line = |name: &str| text.lines().find(|l| l.starts_with(name)).unwrap();
    assert!(line("MACHINE").contains("PROJECT"), "{text}");
    assert!(line("mini").contains("  cloned "), "{text}");
    assert!(line("tower").contains("not cloned"), "{text}");
    assert!(!line("odd").contains("cloned"), "{text}");

    // Outside every project there is nothing to say.
    let mut rows = vec![row(
        "laptop",
        Some(with_project("/work/app", "p-app", true)),
    )];
    find_checkouts(&mut rows, Path::new("/work/application"));
    assert_eq!(rows[0].checkout, Checkout::Unknown);
    assert!(!table("home", &rows).contains("PROJECT"));
}

#[tokio::test(start_paused = true)]
async fn given_more_dead_computers_than_dials_should_still_end_within_one_deadline() {
    // Ruling 12.6: 20 computers that never answer take one deadline, not
    // one per wave of eight.
    let others: Vec<_> = (0..20)
        .map(|i| computer(&format!("m-{i}"), &format!("c{i}")))
        .collect();
    let started = tokio::time::Instant::now();
    let rows = fan_out(others, DEFAULT_TIMEOUT, |_, request| async move {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        Ok(answer(&request))
    })
    .await;
    assert!(
        started.elapsed() <= DEFAULT_TIMEOUT + Duration::from_millis(50),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(rows.len(), 20);
    assert!(
        rows.iter().all(|row| row.state == State::Timeout),
        "{rows:?}"
    );
}

#[tokio::test]
async fn given_a_call_that_panics_should_keep_its_row_as_an_error() {
    let rows = fan_out(
        vec![computer("m-ok", "ok"), computer("m-boom", "boom")],
        DEFAULT_TIMEOUT,
        |member, request| async move {
            assert_ne!(member, "m-boom", "the transport panicked");
            Ok(answer(&request))
        },
    )
    .await;
    let states: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.state))
        .collect();
    assert_eq!(states, [("ok", State::Ok), ("boom", State::Error)]);
}

#[test]
fn given_health_but_a_refused_inventory_should_keep_the_protocol() {
    let row = settle(
        Row::new(&computer("m-deny", "deny"), false),
        Ok(health()),
        Ok(Response::Error {
            code: "not_granted".into(),
            message: "no".into(),
            detail: None,
        }),
    );
    assert_eq!(row.state, State::NotGranted);
    assert_eq!(protocol_of(&row), Some(30));
    assert!(table("", &[row]).contains("not_granted"));
}

/// MESH-LOAD.4: each computer's stats come in the same round as its health;
/// one whose daemon doesn't know the request (an older one) keeps its state
/// and shows "—", with no `stats` in JSON.
#[tokio::test(start_paused = true)]
async fn given_a_computer_without_machine_stats_should_show_a_dash_and_keep_its_state() {
    let rows = fan_out(
        vec![computer("m-new", "new"), computer("m-old", "old")],
        DEFAULT_TIMEOUT,
        |member, request| async move {
            if member == "m-old" && matches!(request, Request::MachineStats) {
                return Ok(Response::Error {
                    code: "PARSE_ERROR".into(),
                    message: "unknown variant `machine_stats`".into(),
                    detail: None,
                });
            }
            Ok(answer(&request))
        },
    )
    .await;
    assert_eq!(
        rows.iter().map(|row| row.state).collect::<Vec<_>>(),
        [State::Ok, State::Ok]
    );
    let new = row_json(&rows[0]);
    assert_eq!(new["stats"]["cpu_count"], 10);
    assert_eq!(new["stats"]["agent_clis"][0]["name"], "claude");
    let old = row_json(&rows[1]);
    assert!(old.get("stats").is_none(), "{old}");
    assert!(old.get("error").is_none(), "{old}");
    let text = table("", &rows);
    assert!(
        text.contains("load 2.1/10 · mem 61% · 212 GB free · 3 agents"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("old") && line.contains("—")),
        "{text}"
    );
}

#[test]
fn given_stats_should_summarize_load_memory_disk_and_agents() {
    let mut stats = stats();
    assert_eq!(
        load_summary(&stats),
        "load 2.1/10 · mem 61% · 212 GB free · 3 agents"
    );
    stats.agents_running = 1;
    stats.disk_free_bytes = 4_250_000_000;
    stats.on_battery = Some(true);
    stats.heavy_builds_running = 1;
    assert_eq!(
        load_summary(&stats),
        "load 2.1/10 · mem 61% · 4.2 GB free · 1 agent · on battery · building"
    );
    stats.mem_total_bytes = 0;
    stats.disk_total_bytes = 0;
    assert!(load_summary(&stats).contains("mem ? · disk ?"));
}

/// Review on #669: stats that never answer leave a healthy machine `ok`,
/// with its protocol and agents and "—" for load, within one deadline.
#[tokio::test(start_paused = true)]
async fn given_stats_that_never_answer_should_keep_the_row_ok_within_the_deadline() {
    let started = tokio::time::Instant::now();
    let rows = fan_out(
        vec![computer("m-slow", "slow")],
        DEFAULT_TIMEOUT,
        |_, request| async move {
            if matches!(request, Request::MachineStats) {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            Ok(answer(&request))
        },
    )
    .await;
    assert!(
        started.elapsed() <= DEFAULT_TIMEOUT + Duration::from_millis(50),
        "{:?}",
        started.elapsed()
    );
    let row = &rows[0];
    assert_eq!(row.state, State::Ok, "{row:?}");
    assert_eq!(protocol_of(row), Some(30));
    assert!(row.agents.is_some());
    assert!(row.stats.is_none());
    assert!(
        table("", &rows)
            .lines()
            .any(|line| line.starts_with("slow") && line.contains("—"))
    );
}

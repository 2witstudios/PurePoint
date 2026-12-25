use super::*;
use crate::client::Daemon;

fn row(name: &str, report: Option<InventoryReport>) -> Row {
    let machine = Machine {
        member_id: Some(format!("m-{name}")),
        name: name.into(),
        local: name == "laptop",
        daemon: Daemon::new(Path::new("/nowhere"), None),
    };
    Row {
        report,
        ..Row::new(machine)
    }
}

fn health() -> Response {
    serde_json::from_value(json!({
        "type": "health_report", "pid": 1, "uptime_seconds": 1, "protocol_version": 30,
        "projects": [], "agent_count": 0
    }))
    .unwrap()
}

fn inventory() -> InventoryReport {
    serde_json::from_value(json!({
        "observed_at": "2026-12-14T00:00:00Z", "project_root": null,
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

/// A machine that didn't answer keeps its row, and one that didn't say its
/// load (an older one doesn't know the request) shows "—" and stays `ok`.
#[test]
fn given_rows_should_print_a_table_with_what_each_machine_said() {
    let mini = Row {
        health: Some(health()),
        stats: Some(stats()),
        ..row("mini", Some(inventory()))
    };
    let gone = Row::unanswered(&Unanswered::new(
        row("gone", None).machine,
        &crate::error::CliError::DaemonError {
            code: "PEER_UNREACHABLE".into(),
            message: "no address".into(),
            detail: None,
        },
    ));
    let rows = [row("laptop", Some(inventory())), mini, gone];
    let text = table("home", &rows);
    for part in [
        "mesh home",
        "laptop    self         -             0         -  —",
        "mini      ok           linux         0        30  load 2.1/10 · mem 61% · 212 GB free · 3 agents  m-mini",
        "gone      unreachable  -             -         -  —",
    ] {
        assert!(text.contains(part), "{part:?} in\n{text}");
    }
    assert!(row_json(&rows[0]).get("stats").is_none());
    assert_eq!(row_json(&rows[1])["stats"]["cpu_count"], 10);
    let gone = row_json(&rows[2]);
    assert_eq!(gone["error"]["code"], "PEER_UNREACHABLE");
    assert_eq!(
        gone["machine"],
        json!({"member_id": "m-gone", "name": "gone", "local": false})
    );
}

fn with_project(root: &str, project_id: &str, complete: bool) -> InventoryReport {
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

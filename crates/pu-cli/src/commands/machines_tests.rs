use super::*;
use crate::client::Daemon;

/// A machine whose daemon is never reached.
pub fn machine(name: &str, local: bool) -> Machine {
    Machine {
        member_id: Some(format!("m-{name}")),
        name: name.into(),
        local,
        daemon: Daemon::new(Path::new("/nowhere/daemon.sock"), Some(format!("m-{name}"))),
    }
}

fn checkout(on: &str, root: &str, key: Option<&str>, agent: &str) -> Checkout {
    let mut project = MachineProject::unlisted(root);
    project.remote_key = key.map(Into::into);
    Checkout {
        machine: machine(on, on == "laptop"),
        project,
        answer: Ok(serde_json::from_value(json!({
            "type": "status_report", "worktrees": [],
            "agents": [{"id": agent, "name": agent, "agent_type": "claude", "status": "running",
                        "started_at": "2026-12-14T00:00:00Z"}],
        }))
        .unwrap()),
    }
}

/// One repository on two machines is one project, whose rows name their
/// machine and the root there; folders with no remote stay apart.
#[test]
fn given_one_repository_on_two_machines_should_join_it_and_name_each_row() {
    let checkouts = [
        checkout("laptop", "/work/app", Some("host/o/app"), "ag-1"),
        checkout("laptop", "/work/notes", None, "ag-2"),
        checkout("mini", "/srv/app", Some("host/o/app"), "ag-3"),
        checkout("mini", "/srv/notes", None, "ag-4"),
    ];
    let projects = join(checkouts.iter(), true);
    let sizes: Vec<_> = projects.iter().map(|p| p.checkouts.len()).collect();
    assert_eq!(sizes, [2, 1, 1]);
    let app = projects[0].json();
    assert_eq!(app["project_root"], "/work/app");
    assert_eq!(app["checkouts"][1]["machine"]["name"], "mini");
    assert_eq!(app["checkouts"][1]["project_root"], "/srv/app");
    let rows = projects[0].rows().unwrap();
    assert_eq!(rows["agents"][0]["machine"]["local"], true);
    assert_eq!(rows["agents"][1]["machine"]["name"], "mini");
    assert_eq!(rows["agents"][1]["project_root"], "/srv/app");
    // One machine lists its own two checkouts of a repository as before.
    assert_eq!(join(checkouts.iter(), false).len(), 4);
}

/// `--project` with a root only another machine has takes that repository
/// everywhere.
#[test]
fn given_a_root_from_another_machine_should_pick_its_repository() {
    let all = [
        checkout("laptop", "/work/app", Some("host/o/app"), "ag-1").project,
        checkout("laptop", "/work/other", Some("host/o/other"), "ag-2").project,
        checkout("mini", "/srv/app", Some("host/o/app"), "ag-3").project,
    ];
    let wanted = Pick::Elsewhere("/srv/app".into()).narrow(all.iter());
    assert_eq!(all.each_ref().map(wanted), [true, false, true]);
}

use super::*;

/// A machine whose daemon is never reached.
pub fn machine(name: &str, local: bool) -> Machine {
    Machine {
        member_id: Some(format!("m-{name}")),
        name: name.into(),
        local,
        daemon: Daemon::new(Path::new("/nowhere/daemon.sock"), Some(format!("m-{name}"))),
    }
}

fn machines(count: usize) -> Vec<Machine> {
    (0..count)
        .map(|i| machine(&format!("c{i}"), i == 0))
        .collect()
}

fn refused(code: &str) -> CliError {
    CliError::DaemonError {
        code: code.into(),
        message: "refused".into(),
        detail: None,
    }
}

/// What a request to a machine that never answers does: it ends at the
/// deadline its daemon was given.
async fn silence(machine: &Machine) -> CliError {
    machine.daemon.at_deadline().await
}

/// Silent machines cost one deadline, not one for each group asked at once,
/// and don't take the others' answers with them.
#[tokio::test(start_paused = true)]
async fn given_silent_machines_should_name_them_all_within_one_deadline() {
    let all = machines(20);
    let started = tokio::time::Instant::now();
    let (answered, unanswered) = ask_all(&all, VIEW_WAIT, |machine| async move {
        match machine.name.as_str() {
            "c0" | "c1" => Ok(1),
            "c2" => Err(refused("not_granted")),
            _ => Err(silence(&machine).await),
        }
    })
    .await
    .unwrap();
    assert!(started.elapsed() <= VIEW_WAIT + Duration::from_millis(50));
    let names: Vec<_> = answered.iter().map(|(m, _)| m.name.as_str()).collect();
    assert_eq!(names, ["c0", "c1"]);
    assert_eq!(unanswered.len(), 18);
    assert_eq!(unanswered[0].state, State::NotGranted);
    assert_eq!(unanswered[1].line(), "c3 didn't answer in 1 s");
    assert_eq!(unanswered[1].json()["state"], "timeout");
}

#[tokio::test(start_paused = true)]
async fn given_many_machines_should_ask_eight_at_once() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    let (answered, _) = ask_all(&machines(20), VIEW_WAIT, |_| async {
        PEAK.fetch_max(LIVE.fetch_add(1, SeqCst) + 1, SeqCst);
        tokio::time::sleep(Duration::from_millis(100)).await;
        LIVE.fetch_sub(1, SeqCst);
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(answered.len(), 20);
    assert_eq!(PEAK.load(SeqCst), AT_ONCE);
}

/// This machine's own failure is the command's, not a row in it; another
/// machine's never is, even when its call dies.
#[tokio::test]
async fn given_a_failure_should_end_the_command_only_when_it_is_this_machines() {
    let ask = |bad: &'static str| {
        move |machine: Machine| async move {
            assert!(machine.name != bad || machine.local, "the call died");
            if machine.name == bad {
                Err(refused("STATE_ERROR"))
            } else {
                Ok(())
            }
        }
    };
    let all = machines(3);
    assert!(ask_all(&all, VIEW_WAIT, ask("c0")).await.is_err());
    let (answered, unanswered) = ask_all(&all, VIEW_WAIT, ask("c1")).await.unwrap();
    assert_eq!((answered.len(), unanswered.len()), (2, 1));
    assert_eq!(unanswered[0].state, State::Error);
}

#[test]
fn given_a_machine_that_cannot_know_this_one_should_say_why_without_a_code() {
    let line = |code: &str| Unanswered::new(machine("mini", false), &refused(code)).line();
    assert!(line("NOT_IN_ROSTER").starts_with("mini doesn't know this machine yet."));
    assert_eq!(
        line("PARSE_ERROR"),
        "mini needs a newer PurePoint to work with this machine"
    );
    assert_eq!(line("PEER_UNREACHABLE"), "mini: PEER_UNREACHABLE: refused");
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

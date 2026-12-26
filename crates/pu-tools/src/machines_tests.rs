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

fn refused(code: &str) -> Error {
    Error::DaemonError {
        code: code.into(),
        message: "refused".into(),
        detail: None,
    }
}

/// What a request to a machine that never answers does: it ends at the
/// deadline its daemon was given.
async fn silence(machine: &Machine) -> Error {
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

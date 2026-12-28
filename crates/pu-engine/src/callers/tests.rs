use std::process::{Child, Command, Stdio};

use super::*;

fn subject(agent: &str, started_by: &[&str]) -> Subject {
    Subject {
        agent_id: agent.into(),
        project_root: "/work".into(),
        terminal: false,
        started_by: started_by.iter().map(|id| (*id).to_owned()).collect(),
        access: Default::default(),
    }
}

/// Callers with the run `r-1` of `ag-1`, whose process is `pid`.
fn running(pid: u32) -> Callers {
    let callers = Callers::default();
    callers.accepted("r-1", subject("ag-1", &[]));
    callers.started("r-1", pid);
    callers
}

fn agent_of(caller: Result<Principal, Refusal>) -> Option<String> {
    caller.unwrap().agent().map(|agent| agent.agent_id.clone())
}

fn refusal<T: std::fmt::Debug>(answer: Result<T, Refusal>) -> String {
    match *answer.unwrap_err() {
        Response::Error { code, message, .. } => {
            assert_eq!(code, CALLER_REFUSED);
            message
        }
        other => panic!("{other:?}"),
    }
}

/// Killed with everything in its group.
struct Started(Child);

impl Started {
    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: the child leads its own session, so its own group, and is not reaped yet.
        unsafe {
            libc::kill(-self.0.id().cast_signed(), libc::SIGKILL);
        }
        #[cfg(windows)]
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &self.0.id().to_string()])
            .output();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// As the daemon starts a run: in a session of its own, or on Windows just a
/// child.
fn start(command: &mut Command) -> Started {
    #[cfg(unix)]
    // SAFETY: `setsid` may be called between fork and exec.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(command, || {
            libc::setsid();
            Ok(())
        });
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    Started(command.spawn().unwrap())
}

fn waits() -> Started {
    #[cfg(unix)]
    return start(Command::new("sleep").arg("30"));
    #[cfg(windows)]
    return start(Command::new("ping").args(["-n", "30", "127.0.0.1"]));
}

/// The first line it prints, a process ID.
#[cfg(unix)]
fn printed(started: &mut Started) -> u32 {
    use std::io::BufRead as _;
    let mut line = String::new();
    let out = started.0.stdout.take().unwrap();
    std::io::BufReader::new(out).read_line(&mut line).unwrap();
    line.trim().parse().unwrap_or_else(|_| panic!("{line:?}"))
}

#[tokio::test]
async fn given_a_run_and_what_it_starts_should_be_its_agent() {
    #[cfg(unix)]
    let (run, grandchild) = {
        let mut run =
            start(Command::new("sh").args(["-c", "sh -c 'sleep 30 & echo $!; wait' & wait"]));
        let grandchild = printed(&mut run);
        (run, grandchild)
    };
    #[cfg(windows)]
    let (run, grandchild) = {
        let run = start(Command::new("cmd").args(["/c", "cmd /c ping -n 30 127.0.0.1"]));
        let started = std::time::Instant::now();
        let deepest = loop {
            let tree = crate::win_proc::process_tree().unwrap();
            let child = |pid: u32| Some(*tree.get(&pid.cast_signed())?.first()? as u32);
            if let Some(ping) = child(run.pid()).and_then(child) {
                break ping;
            }
            assert!(started.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        (run, deepest)
    };
    let callers = running(run.pid());
    for pid in [run.pid(), grandchild] {
        let known = callers.by_process(Some(pid)).await.unwrap();
        let agent = known.caller.agent().unwrap();
        assert_eq!((&*agent.agent_id, &*agent.run_id), ("ag-1", "r-1"));
        callers.still(&known.caller).unwrap();
    }
}

/// `(command &)`: its parent is gone, and it is still in the run's group.
#[cfg(unix)]
#[tokio::test]
async fn given_a_process_sent_to_the_background_should_still_be_the_agent() {
    let mut run = start(Command::new("sh").args(["-c", "(sleep 30 & echo $!); sleep 30"]));
    let orphan = printed(&mut run);
    let callers = running(run.pid());
    // The run's own process may even be reaped by now.
    let known = callers.by_process(Some(orphan)).await.unwrap();
    assert_eq!(agent_of(Ok(known.caller)).as_deref(), Some("ag-1"));
}

/// Out of the run's session, group and tree: known because it was seen
/// before it left.
#[cfg(unix)]
#[tokio::test]
async fn given_a_process_in_a_session_of_its_own_should_still_be_the_agent() {
    use crate::guardian::tracker;
    let script = "use POSIX; $|=1; if (fork) { sleep 2; exit } POSIX::setsid(); \
                  print \"$$\\n\"; exec 'sleep', '30'";
    let mut shell = Command::new("sh");
    let quoted = script.replace('\'', "'\\''");
    let mut run = start(shell.args(["-c", &format!("perl -e '{quoted}'; sleep 30")]));
    let detached = printed(&mut run);
    let run_id = format!("r-{}", run.pid());
    let callers = Callers::default();
    callers.accepted(&run_id, subject("ag-1", &[]));
    callers.started(&run_id, run.pid());
    tracker::track(
        &run_id,
        (run.pid(), Process::of(run.pid()).unwrap().started),
    );
    let parent = || Process::of(detached).unwrap().parent;
    while parent() != 1 && !cfg!(target_os = "linux") {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let known = callers.by_process(Some(detached)).await;

    // Its run ends: nobody's, but never the person's.
    callers.ending(&run_id, tracker::seen(&run_id));
    let ending = callers.by_process(Some(detached)).await;
    callers.ended(
        &run_id,
        HashSet::from([(detached, Process::of(detached).unwrap().started)]),
    );
    let survivor = callers.by_process(Some(detached)).await;
    tracker::finish(&run_id);
    // SAFETY: a plain kill of the process this test made.
    unsafe { libc::kill(detached.cast_signed(), libc::SIGKILL) };

    assert_eq!(agent_of(known.map(|k| k.caller)).as_deref(), Some("ag-1"));
    assert_eq!(refusal(ending), ENDED);
    assert_eq!(refusal(survivor), ENDED);
}

#[tokio::test]
async fn given_a_process_the_daemon_did_not_start_should_be_the_person() {
    let callers = running(waits().pid());
    #[cfg(unix)]
    let above = Some(std::os::unix::process::parent_id());
    #[cfg(windows)]
    let above = crate::win_proc::parent_of(std::process::id());
    let known = callers.by_process(above).await.unwrap();
    assert_eq!(known.caller, Principal::Local);
    // Linux can't name one outside this container. Windows can, so there it
    // is one that is gone.
    for pid in [None, Some(0)] {
        match callers.by_process(pid).await {
            Ok(known) => assert!(cfg!(unix) && known.caller == Principal::Local),
            refused => assert!(cfg!(windows) && refusal(refused).contains("ended before")),
        }
    }
}

#[tokio::test]
async fn given_a_process_that_is_gone_should_be_nobody() {
    let run = waits();
    let pid = run.pid();
    drop(run);
    let callers = Callers::default();
    assert!(refusal(callers.by_process(Some(pid)).await).contains("ended before"));
}

#[tokio::test]
async fn given_a_process_the_daemon_just_started_should_wait_to_know_whose_it_is() {
    let run = waits();
    let pid = run.pid();
    let callers = Arc::new(Callers::default());
    let asking = {
        let callers = callers.clone();
        tokio::spawn(async move { callers.by_process(Some(pid)).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!asking.is_finished());
    callers.accepted("r-1", subject("ag-1", &[]));
    callers.started("r-1", pid);
    let known = asking.await.unwrap().unwrap();
    assert_eq!(agent_of(Ok(known.caller)).as_deref(), Some("ag-1"));
}

/// What the daemon starts for itself, such as Git with its hooks.
#[tokio::test]
async fn given_a_process_of_the_daemons_that_nobody_stands_for_should_refuse_it() {
    let run = waits();
    let answer = Callers::default().by_process(Some(run.pid())).await;
    assert!(refusal(answer).contains("PurePoint itself"));
}

#[tokio::test]
async fn given_a_command_the_daemon_runs_for_someone_should_be_them_while_it_runs() {
    let run = waits();
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let asker = crate::test_helpers::agent_caller("ag-1", "/work");
    let registered = callers.register(run.pid(), &asker);
    let known = callers.by_process(Some(run.pid())).await.unwrap();
    assert_eq!(known.caller.agent().unwrap().agent_id, "ag-1");
    callers.still(&known.caller).unwrap();
    drop((run, registered));
    let started = std::time::Instant::now();
    while callers.still(&known.caller).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(20), "never over");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let run = waits();
    let _registered = callers.register(run.pid(), &Principal::Local);
    let known = callers.by_process(Some(run.pid())).await.unwrap();
    assert_eq!(known.caller, Principal::Terminal(Default::default()));
}

/// A setup command that leaves a server running, say.
#[cfg(unix)]
#[tokio::test]
async fn given_what_an_agents_command_left_running_should_still_be_the_agent() {
    let mut run = start(Command::new("sh").args(["-c", "(sleep 30 & echo $!)"]));
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let asker = crate::test_helpers::agent_caller("ag-1", "/work");
    let registered = callers.register(run.pid(), &asker);
    let left = printed(&mut run);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let _ = run.0.try_wait();
    drop(registered);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let known = callers.by_process(Some(left)).await.unwrap();
    assert_eq!(known.caller.agent().unwrap().agent_id, "ag-1");

    // Only as long as the agent's own run lasts.
    callers.ended("r-ag-1", HashSet::new());
    assert_eq!(refusal(callers.still(&known.caller)), ENDED);
    assert_eq!(refusal(callers.by_process(Some(left)).await), ENDED);

    // SAFETY: a plain kill of the process this test made.
    unsafe { libc::kill(left.cast_signed(), libc::SIGKILL) };
    let started = std::time::Instant::now();
    while !callers.runs().live.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never forgotten"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// One that has ended and isn't collected, and what it left running.
#[cfg(unix)]
async fn over_at_once() -> (Started, u32) {
    let mut run = start(Command::new("sh").args(["-c", "(sleep 30 & echo $!)"]));
    let left = printed(&mut run);
    let started = std::time::Instant::now();
    while !crate::os::is_zombie(run.pid().cast_signed()) {
        assert!(started.elapsed() < Duration::from_secs(20), "never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (run, left)
}

/// On a busy machine a short command can be over before the daemon registers it.
#[cfg(unix)]
#[tokio::test]
async fn given_a_command_that_ended_before_it_was_registered_should_still_know_what_it_left() {
    for collected in [false, true] {
        let (mut run, left) = over_at_once().await;
        if collected {
            run.0.wait().unwrap();
        }
        let callers = Arc::new(Callers::default());
        callers.accepted("r-ag-1", subject("ag-1", &[]));
        let asker = crate::test_helpers::agent_caller("ag-1", "/work");
        let registered = callers.register(run.pid(), &asker);
        let lives = registered.lives();
        let known = callers.by_process(Some(left)).await;
        let while_registered = agent_of(known.map(|known| known.caller));
        let _ = run.0.try_wait();
        drop(registered);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let known = callers.by_process(Some(left)).await;
        let after = agent_of(known.map(|known| known.caller));
        // SAFETY: a plain kill of the process this test made.
        unsafe { libc::kill(left.cast_signed(), libc::SIGKILL) };
        assert!(!lives);
        assert_eq!(while_registered.as_deref(), Some("ag-1"), "{collected}");
        assert_eq!(after.as_deref(), Some("ag-1"), "{collected}");
    }
}

/// What it left can also ask before that, and has to wait.
#[cfg(unix)]
#[tokio::test]
async fn given_what_an_ended_command_left_asks_before_it_is_registered_should_wait_for_that() {
    let (run, left) = over_at_once().await;
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let asker = crate::test_helpers::agent_caller("ag-1", "/work");
    let register = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        callers.register(run.pid(), &asker)
    };
    let (known, _registered) = tokio::join!(callers.by_process(Some(left)), register);
    let agent = agent_of(known.map(|known| known.caller));
    let nobodys = Callers::default().by_process(Some(left)).await;
    // SAFETY: a plain kill of the process this test made.
    unsafe { libc::kill(left.cast_signed(), libc::SIGKILL) };
    assert_eq!(agent.as_deref(), Some("ag-1"));
    assert!(refusal(nobodys).contains("PurePoint itself"));
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_process_that_has_ended_should_say_the_same_of_it_as_while_it_ran() {
    let mut run = start(
        Command::new("sh")
            .arg("-c")
            .arg("read x")
            .stdin(Stdio::piped()),
    );
    let ran = Process::of(run.pid()).unwrap();
    drop(run.0.stdin.take());
    // SAFETY: a plain kill of the process this test made.
    unsafe { libc::kill(run.pid().cast_signed(), libc::SIGKILL) };
    let started = std::time::Instant::now();
    while !crate::os::is_zombie(run.pid().cast_signed()) {
        assert!(started.elapsed() < Duration::from_secs(20), "never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let ended = Process::just_started(run.pid());
    assert_eq!(
        (ended.started, ended.parent, ended.group),
        (ran.started, ran.parent, ran.group)
    );
    run.0.wait().unwrap();
    assert_eq!(Process::even_ended(run.pid()), None);
}

/// It names the agent's own run also from a command inside a command, whose
/// own ID nothing knows once it is over.
#[tokio::test]
async fn given_a_command_within_a_command_should_name_the_agents_run() {
    let (outer, inner) = (waits(), waits());
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let asker = crate::test_helpers::agent_caller("ag-1", "/work");
    let _outer = callers.register(outer.pid(), &asker);
    let within = callers.by_process(Some(outer.pid())).await.unwrap().caller;
    let _inner = callers.register(inner.pid(), &within);
    let deepest = callers.by_process(Some(inner.pid())).await.unwrap().caller;
    let named = Some(("PU_RUN_ID".to_owned(), "r-ag-1".to_owned()));
    for caller in [&asker, &within, &deepest] {
        assert_eq!(callers.environment(caller), named);
    }
    assert_eq!(callers.environment(&Principal::Local), None);
    callers.ended("r-ag-1", HashSet::new());
    assert_eq!(refusal(callers.still(&deepest)), ENDED);
}

/// Git runs hooks, and those may run `pu`.
#[tokio::test]
async fn given_what_a_request_starts_should_be_whoever_asked() {
    let run = waits();
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let asker = crate::test_helpers::agent_caller("ag-1", "/work");
    assert!(started_for_the_caller(run.pid()).is_none());
    let answer = async {
        let _registered = started_for_the_caller(run.pid()).unwrap();
        callers.by_process(Some(run.pid())).await
    };
    let known = acting_for(&callers, &asker, answer).await.unwrap();
    assert_eq!(agent_of(Ok(known.caller)).as_deref(), Some("ag-1"));
}

#[tokio::test]
async fn given_a_run_that_left_something_should_know_that_alone() {
    let run = waits();
    let left = waits();
    let callers = running(run.pid());
    let at = Process::of(left.pid()).unwrap().started;
    callers.ended("r-1", HashSet::from([(left.pid(), at)]));
    assert_eq!(refusal(callers.by_process(Some(left.pid())).await), ENDED);
    // Its root's ID is anybody's now.
    let runs = callers.runs();
    assert!(!runs.ending["r-1"].has(&Process::of(run.pid()).unwrap()));
    drop(runs);
    drop(left);
    callers.ended("r-2", HashSet::new());
    assert!(callers.runs().ending.is_empty());
}

fn limited() -> Arc<pu_core::roles::Access> {
    let role = pu_core::roles::Role::parse("permissions: [read]").unwrap();
    Arc::new(role.within(
        pu_core::roles::Who::role_here("tester"),
        &Default::default(),
    ))
}

/// Its member speaks for the person there, and not for their agents.
#[tokio::test]
async fn given_a_command_for_another_machines_agent_should_keep_its_limits() {
    let mut peer = crate::test_helpers::unchecked_peer("m-other");
    for access in [Arc::default(), limited()] {
        if let Principal::Peer(peer) = &mut peer {
            peer.within.access = Arc::clone(&access);
        }
        let callers = Arc::new(Callers::default());
        let command = waits();
        let _registered = callers.register(command.0.id(), &peer);
        let caller = callers
            .by_process(Some(command.0.id()))
            .await
            .unwrap()
            .caller;
        assert_eq!(caller.access(), access);
        // Whose it is stays known where nobody's limits hold.
        let theirs = Principal::Terminal(TerminalCaller {
            agent_id: None,
            started_by: vec!["m-other".into()],
        });
        assert_eq!(caller == theirs, access.is_full());
    }
}

#[test]
fn given_a_terminal_should_be_whoever_opened_it() {
    let terminal = |started_by: &[&str]| {
        let mut subject = subject("ag-term", started_by);
        subject.terminal = true;
        subject.caller("r-1")
    };
    for by in [&[][..], &["m-phone"]] {
        let typed_in = TerminalCaller {
            agent_id: Some("ag-term".into()),
            started_by: by.iter().map(|id| (*id).to_owned()).collect(),
        };
        assert_eq!(terminal(by), Principal::Terminal(typed_in));
    }
    let limited = |started_by: &[&str]| {
        let mut subject = subject("ag-term", started_by);
        subject.terminal = true;
        subject.access = limited();
        subject.caller("r-1").agent().unwrap().clone()
    };
    // An agent of another machine.
    let there = limited(&["m-other"]);
    assert_eq!(
        (&*there.agent_id, &there.access),
        ("ag-term", &self::limited())
    );
    assert_eq!(limited(&["ag-1"]).agent_id, "ag-1");
    let agent = terminal(&["ag-1", "ag-0"]);
    let agent = agent.agent().unwrap().clone();
    assert_eq!(
        (&*agent.agent_id, agent.started_by),
        ("ag-1", vec!["ag-0".into()])
    );
}

fn person() -> Known {
    Known {
        caller: Principal::Local,
        by_daemon: false,
    }
}

#[test]
fn given_a_credential_should_prove_its_agent_until_the_run_ends() {
    let callers = Callers::default();
    callers.accepted("r-1", subject("ag-1", &["ag-0"]));
    let first = callers.credential("r-1").unwrap();
    let proven = callers.by_credential(&person(), &first).unwrap();
    assert_eq!(proven.agent().unwrap().started_by, ["ag-0"]);
    assert!(callers.has_tools("ag-1") && !callers.has_tools("ag-0"));

    // A new one replaces it, and one that proves nothing is nobody's.
    let second = callers.credential("r-1").unwrap();
    for bad in [
        first,
        Credential::new("r-1.".into()),
        Credential::new("r-1".into()),
        Credential::new("r-2.0000".into()),
        Credential::new(String::new()),
    ] {
        assert!(refusal(callers.by_credential(&person(), &bad)).contains("not valid"));
    }

    callers.ended("r-1", HashSet::new());
    refusal(callers.by_credential(&person(), &second));
    assert_eq!(refusal(callers.still(&proven)), ENDED);
    assert!(callers.credential("r-1").is_none());
}

/// A tool may have been given it, and is no more the agent for that.
#[test]
fn given_a_tool_with_its_agents_credential_should_stay_a_tool() {
    let callers = Callers::default();
    callers.accepted("r-1", subject("ag-1", &[]));
    let credential = callers.credential("r-1").unwrap();
    let mut tool = crate::test_helpers::agent_caller("ag-1", "/work");
    if let Principal::Agent(agent) = &mut tool {
        agent.by_a_tool = true;
    }
    let known = Known {
        caller: tool.clone(),
        by_daemon: true,
    };
    assert_eq!(callers.by_credential(&known, &credential).unwrap(), tool);
}

/// What a tool detaches is seen to come from the tool, and its environment
/// names the agent's run.
#[tokio::test]
async fn given_what_a_tool_detached_should_stay_the_tools() {
    let (tool, of_a_terminal) = (waits(), waits());
    let callers = Arc::new(Callers::default());
    callers.accepted("r-ag-1", subject("ag-1", &[]));
    let agent = crate::test_helpers::agent_caller("ag-1", "/work");
    let its = callers.register(tool.pid(), &agent.behind_a_tool());
    let who = |ids: [&str; 2]| {
        let ids = ids.map(str::to_owned);
        callers.runs().that_left(&ids).unwrap().unwrap()
    };
    for ids in [["r-ag-1", &*its.id], [&*its.id, "r-ag-1"]] {
        let who = who(ids);
        assert_eq!(who.agent().unwrap().agent_id, "ag-1");
        assert!(who.is_a_tool());
    }
    assert!(!who(["r-ag-1", "r-unknown"]).is_a_tool());
    // One that is used in a terminal, or from another machine.
    let theirs = callers.register(of_a_terminal.pid(), &Principal::Local.behind_a_tool());
    let known = callers.by_process(Some(of_a_terminal.pid())).await.unwrap();
    assert!(known.caller.is_a_tool() && known.caller.agent().is_none());
    drop(theirs);

    callers.ended("r-ag-1", HashSet::new());
    let ids = [its.id.clone(), "r-ag-1".into()];
    assert_eq!(refusal(callers.runs().that_left(&ids)), ENDED);
}

/// A plain shell's too, once it is closed.
#[cfg(unix)]
#[tokio::test]
async fn given_what_a_terminal_left_running_should_still_be_the_terminal() {
    let mut run = start(Command::new("sh").args(["-c", "(sleep 30 & echo $!)"]));
    let callers = Arc::new(Callers::default());
    let phone = crate::test_helpers::unchecked_peer("d-phone");
    let shell = callers.register_shell(run.pid(), "ag-shell", &phone);
    let left = printed(&mut run);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let _ = run.0.try_wait();
    drop(shell);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let known = callers.by_process(Some(left)).await;
    // SAFETY: a plain kill of the process this test made.
    unsafe { libc::kill(left.cast_signed(), libc::SIGKILL) };
    let theirs = Principal::Terminal(TerminalCaller {
        agent_id: Some("ag-shell".into()),
        started_by: vec!["d-phone".into()],
    });
    assert_eq!(known.unwrap().caller, theirs);
}

#[test]
fn given_another_agents_credential_should_refuse_it() {
    let callers = Callers::default();
    callers.accepted("r-1", subject("ag-1", &[]));
    callers.accepted("r-2", subject("ag-2", &[]));
    let other = Known {
        caller: callers.runs().live["r-2"].who.clone(),
        by_daemon: true,
    };
    let credential = callers.credential("r-1").unwrap();
    assert!(refusal(callers.by_credential(&other, &credential)).contains("another agent"));
}

#[test]
fn given_a_plain_command_should_get_no_credential() {
    let callers = Callers::default();
    let mut terminal = subject("ag-term", &[]);
    terminal.terminal = true;
    callers.accepted("r-1", terminal);
    assert!(callers.credential("r-1").is_none());
}

/// Anyone can set `PU_RUN_ID`: it can make the person an agent, and never an
/// agent the person or another agent.
#[test]
fn given_a_run_in_the_environment_should_only_take_away() {
    let callers = Callers::default();
    callers.accepted("r-1", subject("ag-1", &[]));
    callers.accepted("r-2", subject("ag-2", &[]));
    let by = |known, run| callers.by_environment(known, run);
    assert_eq!(agent_of(by(person(), Some("r-1"))).as_deref(), Some("ag-1"));
    assert_eq!(by(person(), None).unwrap(), Principal::Local);
    assert_eq!(by(person(), Some("r-unknown")).unwrap(), Principal::Local);

    let agent = || Known {
        caller: callers.runs().live["r-2"].who.clone(),
        by_daemon: true,
    };
    for claim in [None, Some("r-1"), Some("r-unknown")] {
        assert_eq!(agent_of(by(agent(), claim)).as_deref(), Some("ag-2"));
    }
    callers.ended("r-1", HashSet::new());
    assert!(refusal(by(person(), Some("r-1"))).contains("open a new one"));
}

/// What was left running in a terminal still names it once that is closed.
/// Whoever had a say there is behind it then too, also when it was removed.
#[test]
fn given_a_terminal_that_is_closed_should_still_know_who_had_a_say_there() {
    let callers = Callers::default();
    let mut terminal = subject("ag-term", &["d-phone"]);
    terminal.terminal = true;
    callers.accepted("r-1", terminal);
    let behind = || match callers.by_environment(person(), Some("r-1")).unwrap() {
        Principal::Terminal(terminal) => (terminal.agent_id, terminal.started_by),
        other => panic!("{other:?}"),
    };
    assert_eq!(behind(), (Some("ag-term".into()), vec!["d-phone".into()]));
    callers.ended("r-1", HashSet::new());
    assert!(!callers.never_had("r-1"));
    callers.removed_terminal("ag-other", &["d-else".into()]);
    callers.removed_terminal("ag-term", &["m-laptop".into()]);
    let both = vec!["d-phone".into(), "m-laptop".into()];
    assert_eq!(behind(), (None, both));
}

/// ROLE-2's cost: it runs for every connection.
#[tokio::test]
async fn given_a_deep_process_should_be_found_at_once() {
    let run = waits();
    let callers = running(run.pid());
    for n in 0..200 {
        callers.accepted(&format!("r-x{n}"), subject("ag-x", &[]));
    }
    let started = std::time::Instant::now();
    const TIMES: u32 = 200;
    for _ in 0..TIMES {
        callers.by_process(Some(run.pid())).await.unwrap();
    }
    let each = started.elapsed() / TIMES;
    println!("{each:?} a connection");
    assert!(each < Duration::from_millis(20), "{each:?}");
}

#[test]
fn given_a_registered_process_should_know_whether_it_still_runs() {
    let callers = Arc::new(Callers::default());
    let run = waits();
    let registered = callers.register(run.pid(), &Principal::Local);
    assert!(registered.lives());
    drop(run);
    assert!(!registered.lives());
}

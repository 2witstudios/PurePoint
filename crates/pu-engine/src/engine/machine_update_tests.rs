//! Updating this machine, with an installer and an app that are fakes: no
//! test runs a real one, opens an app or restarts a daemon.

use std::sync::atomic::AtomicBool;

use super::*;
use crate::test_helpers::TestMesh;

const APP: &str = "/Applications/PurePoint.app";

#[derive(Default)]
struct FakeApp {
    gone: AtomicBool,
    signed_out: AtomicBool,
    /// Each update it was opened for.
    opened: Mutex<Vec<String>>,
}

impl AppHost for FakeApp {
    fn check(&self, path: &Path) -> Result<(), String> {
        let there = path == Path::new(APP) && !self.gone.load(Ordering::SeqCst);
        there.then_some(()).ok_or("not the PurePoint app".into())
    }

    fn open(&self, _path: &Path, id: &str) -> Result<Option<u32>, String> {
        if self.signed_out.load(Ordering::SeqCst) {
            return Err("no screen".into());
        }
        self.opened.lock().unwrap().push(id.into());
        Ok(None)
    }

    fn signed_in(&self) -> bool {
        !self.signed_out.load(Ordering::SeqCst)
    }
}

fn limits() -> Limits {
    Limits {
        quiet: Duration::from_secs(20),
        install: Duration::from_secs(20),
        pickup: Duration::from_millis(300),
        poll: Duration::from_millis(50),
    }
}

/// An engine that keeps its updates in `dir`, whose installer is the shell
/// script `script`.
fn engine(dir: &Path, app: &Arc<FakeApp>, script: &str, limits: Limits) -> Arc<Engine> {
    let script = script.to_string();
    let mut engine = Engine::new();
    engine.updates.tools = Tools {
        app: app.clone(),
        installer: Box::new(move |_| {
            let mut command = Command::from(pu_core::process::command("sh"));
            command.args(["-c", &script]);
            Ok(command)
        }),
        limits,
    };
    engine.keep_updates_in(dir);
    let engine = Arc::new(engine);
    engine.set_mesh_self_for_test();
    engine.watch_kept_update();
    engine
}

fn started(response: Response) -> UpdateState {
    match response {
        Response::UpdateStatus {
            update: Some(state),
            ..
        } => state,
        other => panic!("{other:?}"),
    }
}

fn refused(response: Response) -> (String, String) {
    match response {
        Response::Error { code, message, .. } => (code, message),
        other => panic!("{other:?}"),
    }
}

async fn update(engine: &Engine, version: Option<&str>) -> Response {
    let version = version.map(str::to_string);
    engine.start_update(&Principal::Local, version).await
}

/// The record once `until` holds for it.
async fn record(engine: &Engine, until: impl Fn(&UpdateState) -> bool) -> UpdateState {
    let reached = async {
        loop {
            if let Some(state) = engine.updates.state().filter(&until) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), reached)
        .await
        .unwrap_or_else(|_| panic!("still {:?}", engine.updates.state()))
}

fn report(id: &str, phase: UpdatePhase, to_version: Option<&str>) -> Request {
    Request::ReportAppUpdate {
        id: id.into(),
        phase,
        to_version: to_version.map(str::to_string),
        message: None,
    }
}

async fn register(engine: &Arc<Engine>, can_update: bool) -> AppConnection {
    let app = engine.register_app(APP.into(), VERSION.into(), can_update);
    app.await.map_err(|refusal| *refusal).unwrap()
}

/// What the next daemon, on `version`, makes of the record in `dir`.
fn after_restart(dir: &Path, version: &str) -> UpdateState {
    let Saved { mut state, .. } = read_json(&dir.join("update.json")).unwrap();
    settle(&mut state, version);
    state
}

#[cfg(unix)]
#[tokio::test]
async fn given_an_installer_that_succeeds_should_restart_and_be_done_on_the_new_version() {
    let dir = tempfile::tempdir().unwrap();
    let script = "echo downloading purepoint-9.9.9-x86_64-unknown-linux-musl
                  echo installing purepoint 9.9.9; sleep 0.5";
    let engine = engine(dir.path(), &Arc::default(), script, limits());

    let first = started(update(&engine, None).await);
    assert_eq!(first.phase, UpdatePhase::Downloading);
    assert_eq!(first.from_version, VERSION);
    record(&engine, |state| state.phase == UpdatePhase::Installing).await;
    // C3: a second request answers the one that runs.
    assert_eq!(started(update(&engine, None).await).id, first.id);

    let state = record(&engine, |state| state.phase == UpdatePhase::Restarting).await;
    assert_eq!(state.to_version.as_deref(), Some("9.9.9"));
    tokio::time::timeout(Duration::from_secs(5), engine.restart_wanted())
        .await
        .expect("the daemon is asked to restart");

    let arrived = after_restart(dir.path(), "9.9.9");
    assert_eq!((arrived.phase, arrived.message), (UpdatePhase::Done, None));
    let stayed = after_restart(dir.path(), VERSION);
    assert_eq!(stayed.phase, UpdatePhase::Failed);
    assert!(stayed.message.unwrap().contains("not on 9.9.9"));
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_failing_installer_should_fail_with_its_last_error_line_and_not_restart() {
    let dir = tempfile::tempdir().unwrap();
    let script = "echo 'install.sh: warning: no signature' >&2
                  echo 'install.sh: could not verify the archive' >&2
                  echo 'install.sh: warning: later' >&2; exit 1";
    let engine = engine(dir.path(), &Arc::default(), script, limits());

    let first = started(update(&engine, None).await);
    let state = record(&engine, |state| state.phase.is_over()).await;

    assert_eq!(state.phase, UpdatePhase::Failed);
    let message = state.message.as_deref();
    assert_eq!(message, Some("Could not verify the archive."));
    assert!(!engine.restart_requested());
    // It is over, so the next request starts a new one.
    assert_ne!(started(update(&engine, None).await).id, first.id);
}

#[cfg(unix)]
#[tokio::test]
async fn given_the_latest_version_already_should_be_done_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let script = "[ -n \"$PU_RUNNING_VERSION\" ] && echo 'already up to date (1.0.0)'";
    let engine = engine(dir.path(), &Arc::default(), script, limits());

    update(&engine, None).await;
    let state = record(&engine, |state| state.phase.is_over()).await;
    assert_eq!(state.phase, UpdatePhase::Done);
    assert_eq!(state.to_version.as_deref(), Some(VERSION));

    // Naming it needs no installer.
    let named = started(update(&engine, Some(VERSION)).await);
    assert_eq!(named.phase, UpdatePhase::Done);
    assert!(!engine.restart_requested());
}

/// C6: what stops is failed and its installer stopped with everything it
/// started; what is slow but moves is not.
#[cfg(unix)]
#[tokio::test]
async fn given_a_download_should_fail_it_only_once_it_stops_moving() {
    let quiet = Limits {
        quiet: Duration::from_millis(1500),
        ..limits()
    };
    let slow = tempfile::tempdir().unwrap();
    let script = "for i in 1 2 3 4 5 6 7 8; do echo more >> \"$TMPDIR/archive\"; sleep 0.4; done";
    let moving = engine(slow.path(), &Arc::default(), script, quiet);
    let stopped = tempfile::tempdir().unwrap();
    let late = stopped.path().join("installed-anyway");
    let script = format!("sh -c 'sleep 4; touch \"{}\"'", late.display());
    let stalled = engine(stopped.path(), &Arc::default(), &script, quiet);
    update(&moving, None).await;
    update(&stalled, None).await;

    let state = record(&stalled, |state| state.phase.is_over()).await;
    assert_eq!(state.phase, UpdatePhase::Failed);
    assert!(state.message.unwrap().contains("download stopped"));
    record(&moving, |state| state.phase == UpdatePhase::Restarting).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!late.exists(), "the stopped installer went on");
}

#[tokio::test]
async fn given_a_connected_app_should_ask_it_and_follow_its_reports() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let engine = engine(dir.path(), &app, "exit 9", limits());
    let mut connection = register(&engine, true).await;

    let id = started(update(&engine, None).await).id;
    assert_eq!(connection.next().await, Some(id.clone()));
    let say = |phase, to| engine.report_app_update(report(&id, phase, to));
    started(say(UpdatePhase::Downloading, None));
    let state = started(say(UpdatePhase::Installing, Some("9.9.9")));
    assert_eq!(state.phase, UpdatePhase::Installing);
    // A late report never moves it back.
    let state = started(say(UpdatePhase::Downloading, None));
    assert_eq!(state.phase, UpdatePhase::Installing);
    // Only the new daemon says it is done.
    assert_eq!(
        refused(say(UpdatePhase::Done, Some("9.9.9"))).0,
        "INVALID_ARGUMENT"
    );
    for to in [None, Some(VERSION)] {
        let early = refused(say(UpdatePhase::Done, to)).0;
        assert_eq!(early, "INVALID_ARGUMENT", "{to:?} while 9.9.9 is installed");
    }
    started(say(UpdatePhase::Restarting, None));

    // Past the time an app has to answer, which it did.
    tokio::time::sleep(limits().pickup * 2).await;
    let state = engine.updates.state().unwrap();
    assert_eq!(state.phase, UpdatePhase::Restarting);
    assert!(app.opened.lock().unwrap().is_empty(), "it was already open");
    let arrived = after_restart(dir.path(), "9.9.9");
    assert_eq!(arrived.phase, UpdatePhase::Done);
}

/// A service or a `pu` command starts the old daemon again while the app
/// installs: the update goes on, and ends with the new daemon or at its limit.
#[tokio::test]
async fn given_the_old_daemon_back_during_an_app_install_should_go_on_with_the_update() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let short = Limits {
        install: Duration::from_secs(3),
        ..limits()
    };
    let install = async |engine: &Arc<Engine>| {
        let connection = register(engine, true).await;
        let id = started(update(engine, None).await).id;
        started(engine.report_app_update(report(&id, UpdatePhase::Installing, Some("9.9.9"))));
        drop(connection);
        id
    };

    // The old daemon, then the new one.
    let id = install(&engine(dir.path(), &app, "exit 9", limits())).await;
    let back = engine(dir.path(), &app, "exit 9", limits());
    let state = back.updates.state().unwrap();
    assert_eq!((&state.id, state.phase), (&id, UpdatePhase::Installing));
    assert_eq!(started(update(&back, None).await).id, id, "still that one");
    started(back.report_app_update(report(&id, UpdatePhase::Restarting, None)));
    drop(back);
    let again = engine(dir.path(), &app, "exit 9", limits());
    let state = again.updates.state().unwrap();
    assert_eq!(
        (state.phase, state.message),
        (UpdatePhase::Restarting, None)
    );
    let arrived = after_restart(dir.path(), "9.9.9");
    assert_eq!((arrived.id, arrived.phase), (id, UpdatePhase::Done));

    // The old daemon, and nothing after: what was left of the limit.
    let dir = tempfile::tempdir().unwrap();
    let began = Instant::now();
    let id = install(&engine(dir.path(), &app, "exit 9", short)).await;
    let back = engine(dir.path(), &app, "exit 9", limits());
    assert!(!back.updates.state().unwrap().phase.is_over());
    let state = record(&back, |state| state.phase.is_over()).await;
    assert_eq!((state.id, state.phase), (id.clone(), UpdatePhase::Failed));
    assert_eq!(state.message.as_deref(), Some("Installing took too long."));
    assert!(began.elapsed() < limits().install);
    assert_ne!(started(update(&back, None).await).id, id, "a new one");
}

/// The app takes the update, then hangs or quits partway: it ends with a
/// reason, whichever phase it was in, and the next one can start.
#[tokio::test]
async fn given_an_app_that_goes_silent_partway_should_fail_and_let_the_next_update_start() {
    let app = Arc::new(FakeApp::default());
    let short = Limits {
        quiet: Duration::from_millis(700),
        install: Duration::from_millis(700),
        ..limits()
    };
    for (phase, why) in [
        (
            UpdatePhase::Downloading,
            "The download stopped before it was finished.",
        ),
        (UpdatePhase::Installing, "Installing took too long."),
        (
            UpdatePhase::Restarting,
            "PurePoint on that machine didn't restart.",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), &app, "exit 9", short);
        let mut connection = register(&engine, true).await;
        let id = started(update(&engine, None).await).id;
        assert_eq!(connection.next().await, Some(id.clone()));
        started(engine.report_app_update(report(&id, phase, None)));
        drop(connection);

        let state = record(&engine, |state| state.phase.is_over()).await;
        assert_eq!(state.phase, UpdatePhase::Failed);
        assert_eq!(state.message.as_deref(), Some(why));
        let next = started(update(&engine, None).await);
        assert_ne!(next.id, id);
        assert_eq!(next.phase, UpdatePhase::Downloading);
    }
}

/// The daemon stops while the app or the installer downloads: the next one
/// says so, and its own next update starts.
#[tokio::test]
async fn given_a_daemon_that_restarts_during_a_download_should_fail_it_and_start_the_next() {
    let app = Arc::new(FakeApp::default());
    // The fake installer is a shell script.
    let by: &[bool] = if cfg!(unix) { &[true, false] } else { &[true] };
    for &by_app in by {
        let dir = tempfile::tempdir().unwrap();
        let first = engine(dir.path(), &app, "sleep 5", limits());
        if by_app {
            drop(register(&first, true).await);
        }
        let id = started(update(&first, None).await).id;
        drop(first);

        let next = engine(dir.path(), &app, "sleep 5", limits());
        let state = next.updates.state().unwrap();
        assert_eq!((&state.id, state.phase), (&id, UpdatePhase::Failed));
        assert!(state.message.unwrap().contains("stopped there before"));
        // The app may still be at it: it is told to stop.
        let late = next.report_app_update(report(&id, UpdatePhase::Installing, None));
        assert_eq!(refused(late).0, UPDATE_OVER);
        let again = started(update(&next, None).await);
        assert_ne!(again.id, id);
        assert_eq!(again.phase, UpdatePhase::Downloading);
    }
}

/// The Windows app stops the daemon, its installer can't start, and it starts
/// the old daemon again: the app's reason is the one that is kept.
#[tokio::test]
async fn given_an_app_whose_installer_cannot_start_should_keep_its_reason_after_the_restart() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let first = engine(dir.path(), &app, "exit 9", limits());
    let connection = register(&first, true).await;
    let id = started(update(&first, None).await).id;
    started(first.report_app_update(report(&id, UpdatePhase::Restarting, Some("9.9.9"))));
    drop((connection, first));

    let back = engine(dir.path(), &app, "exit 9", limits());
    let state = started(back.report_app_update(Request::ReportAppUpdate {
        id: id.clone(),
        phase: UpdatePhase::Failed,
        to_version: None,
        message: Some("The installer couldn't start.".into()),
    }));
    assert_eq!((&state.id, state.phase), (&id, UpdatePhase::Failed));
    let kept = Some("The installer couldn't start.");
    assert_eq!(state.message.as_deref(), kept);
    drop(back);
    let later = engine(dir.path(), &app, "exit 9", limits());
    assert_eq!(later.updates.state().unwrap().message.as_deref(), kept);
}

/// The installer is gone by the time its update is called failed, so none
/// installs after it or beside the next one.
#[cfg(unix)]
#[tokio::test]
async fn given_an_installer_out_of_time_should_be_gone_before_the_update_is_failed() {
    use nix::{sys::signal::kill, unistd::Pid};
    let dir = tempfile::tempdir().unwrap();
    let pids = dir.path().join("pids");
    // It and a program it started, both deaf to a polite request to stop.
    let script = format!(
        "trap '' TERM; echo $$ >> '{0}'; sh -c 'trap \"\" TERM; echo $$ >> \"{0}\"; while :; do sleep 1; done'",
        pids.display()
    );
    let slow_poll = Limits {
        quiet: Duration::from_millis(700),
        poll: Duration::from_millis(400),
        ..limits()
    };
    let engine = engine(dir.path(), &Arc::default(), &script, slow_poll);
    let first = started(update(&engine, None).await).id;
    // Until it is over, a second request answers the first.
    let mut seen = Vec::new();
    while engine.updates.running().is_some() {
        seen.push(started(update(&engine, None).await).id);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let installers: Vec<i32> = std::fs::read_to_string(&pids)
        .unwrap()
        .lines()
        .map(|pid| pid.parse().unwrap())
        .collect();
    assert_eq!(installers.len(), 2, "{installers:?}");
    for pid in installers {
        assert!(kill(Pid::from_raw(pid), None).is_err(), "{pid} still runs");
    }
    assert!(seen.iter().all(|id| *id == first), "{seen:?}");
    let state = engine.updates.state().unwrap();
    assert_eq!((state.id, state.phase), (first, UpdatePhase::Failed));
}

/// With no record on disk nobody could learn how it went: nothing starts,
/// and nothing restarts.
#[cfg(unix)]
#[tokio::test]
async fn given_a_record_that_cannot_be_saved_should_not_start_install_or_restart() {
    let root = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let gone = root.path().join("gone");
    let ran = root.path().join("ran");
    let script = format!("touch '{}'", ran.display());
    let first = engine(&gone, &app, &script, limits());
    let (_, why) = refused(update(&first, None).await);
    assert!(why.starts_with("The update wasn't started: "), "{why}");
    assert_eq!(first.updates.state(), None);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!ran.exists(), "the installer ran");

    // It could be saved at the start, but not before the restart.
    let dir = root.path().join("state");
    std::fs::create_dir(&dir).unwrap();
    let script = format!("rm -r '{}'", dir.display());
    let second = engine(&dir, &app, &script, limits());
    started(update(&second, None).await);
    let state = record(&second, |state| state.phase.is_over()).await;
    assert!(state.message.unwrap().contains("installed but not started"));
    assert!(!second.restart_requested());

    // The app hears it before it stops this daemon.
    std::fs::create_dir(&dir).unwrap();
    let third = engine(&dir, &app, "exit 9", limits());
    let _connection = register(&third, true).await;
    let id = started(update(&third, None).await).id;
    std::fs::remove_dir_all(&dir).unwrap();
    started(third.report_app_update(report(&id, UpdatePhase::Downloading, Some("9.9.9"))));
    let (_, why) = refused(third.report_app_update(report(&id, UpdatePhase::Installing, None)));
    assert!(why.starts_with("The update was stopped: "), "{why}");
    let state = third.updates.state().unwrap();
    assert_eq!(
        (state.phase, state.message),
        (UpdatePhase::Failed, Some(why))
    );
}

/// Two daemons in one folder, each on its own socket.
#[tokio::test]
async fn given_a_daemon_on_another_socket_should_leave_this_ones_update_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (mine, other) = (dir.path().join("daemon.sock"), dir.path().join("dev.sock"));
    let state_dir = crate::engine_state::state_dir_for_socket(&mine);
    Engine::new().init_updates(&mine);
    let engine = engine(&state_dir, &Arc::default(), "sleep 5", limits());
    let id = started(update(&engine, None).await).id;

    let beside = Engine::new();
    beside.init_updates(&other);

    assert_eq!(beside.updates.state(), None);
    let kept: Saved = read_json(&state_dir.join("update.json")).unwrap();
    assert_eq!(
        (kept.state.id, kept.state.phase),
        (id, UpdatePhase::Downloading)
    );
}

/// Who asked is still checked by the old daemon that came back.
#[tokio::test]
async fn given_a_caller_revoked_while_the_old_daemon_was_away_should_stop_the_app() {
    let mesh = TestMesh::new();
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let first = engine(dir.path(), &app, "exit 9", limits());
    mesh.install(&first);
    let peer = mesh.peer("laptop", &["daemon_update"]);
    let Principal::Peer(context) = &peer else {
        unreachable!()
    };
    let connection = register(&first, true).await;
    let id = started(first.start_update(&peer, None).await).id;
    started(first.report_app_update(report(&id, UpdatePhase::Installing, None)));
    drop((connection, first));

    let back = engine(dir.path(), &app, "exit 9", limits());
    back.refuse_members(&[context.member_id().to_string()]);
    let answer = back.report_app_update(report(&id, UpdatePhase::Restarting, None));
    assert_eq!(refused(answer).0, REVOKED);
    let state = back.updates.state().unwrap();
    assert!(state.message.unwrap().contains("removed from the mesh"));
}

#[tokio::test]
async fn given_a_closed_app_should_open_it_and_fail_when_it_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    // Registered before this daemon started: remembered on disk.
    drop(register(&engine(dir.path(), &app, "exit 9", limits()), true).await);
    let engine = engine(dir.path(), &app, "exit 9", limits());

    let id = started(update(&engine, None).await).id;
    let state = record(&engine, |state| state.phase.is_over()).await;
    assert_eq!(app.opened.lock().unwrap().as_slice(), [id.as_str()]);
    let message = state.message.as_deref();
    assert_eq!(
        message,
        Some("Open PurePoint on that machine and try again.")
    );
    // It turns up after all: too late.
    let late = engine.report_app_update(report(&id, UpdatePhase::Installing, None));
    assert_eq!(refused(late).0, UPDATE_OVER);

    app.signed_out.store(true, Ordering::SeqCst);
    let second = started(update(&engine, None).await).id;
    let state = record(&engine, |state| state.id == second && state.phase.is_over()).await;
    assert!(state.message.unwrap().starts_with("Nobody is signed in on"));
}

/// The app that was opened connects: it is told on its connection too.
#[tokio::test]
async fn given_an_app_that_connects_during_an_update_should_ask_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let engine = engine(dir.path(), &app, "exit 9", limits());
    drop(register(&engine, true).await);
    let id = started(update(&engine, None).await).id;
    let mut connection = register(&engine, true).await;
    assert_eq!(connection.next().await, Some(id));
}

#[tokio::test]
async fn given_who_installed_the_daemon_should_decide_who_updates_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let engine = engine(dir.path(), &app, "sleep 5", limits());
    let not_purepoint = engine
        .register_app("/bin/sh".into(), "1".into(), true)
        .await;
    assert!(not_purepoint.is_err());
    assert!(!dir.path().join("desktop-app.json").exists());

    let connection = register(&engine, false).await;
    let (code, message) = refused(update(&engine, None).await);
    assert_eq!(code, UPDATE_UNSUPPORTED);
    assert!(message.contains("can't update itself"), "{message}");
    drop(connection);
    let connection = register(&engine, true).await;
    let (code, message) = refused(update(&engine, Some("9.9.9")).await);
    assert_eq!(code, UPDATE_UNSUPPORTED);
    assert!(message.contains("only the latest"), "{message}");
    drop(connection);

    // The app was removed: the installer's turn.
    app.gone.store(true, Ordering::SeqCst);
    started(update(&engine, Some("9.9.9")).await);
    assert!(app.opened.lock().unwrap().is_empty());
}

/// Whoever asked is removed from the mesh meanwhile: nothing more happens.
#[cfg(unix)]
#[tokio::test]
async fn given_a_revoked_caller_should_stop_the_app_and_never_restart() {
    let mesh = TestMesh::new();
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let engine = engine(dir.path(), &app, "sleep 0.5", limits());
    mesh.install(&engine);
    let peer = mesh.peer("laptop", &["daemon_update"]);
    let Principal::Peer(context) = &peer else {
        unreachable!()
    };
    let member = context.member_id().to_string();

    // With the installer: installed, but not started.
    started(engine.start_update(&peer, None).await);
    engine.refuse_members(std::slice::from_ref(&member));
    let state = record(&engine, |state| state.phase.is_over()).await;
    assert!(state.message.unwrap().contains("installed but not started"));
    assert!(!engine.restart_requested());

    // With the app, asked while it was already removed: never told.
    let mut connection = register(&engine, true).await;
    let id = started(engine.start_update(&peer, None).await).id;
    let state = record(&engine, |state| state.id == id && state.phase.is_over()).await;
    assert!(state.message.unwrap().contains("removed from the mesh"));
    let told = tokio::time::timeout(Duration::from_millis(100), connection.next()).await;
    assert!(told.is_err(), "{told:?}");
}

/// Even an admin's machine: the path is this machine's own to say.
#[tokio::test]
async fn given_a_peer_admin_should_refuse_the_apps_own_requests() {
    let mesh = TestMesh::new();
    let engine = Engine::new();
    mesh.install(&engine);
    let peer = mesh.peer("laptop", &["daemon_update"]);
    for request in [
        Request::RegisterApp {
            path: APP.into(),
            version: "1".into(),
            can_update: true,
        },
        report("up-1", UpdatePhase::Failed, None),
    ] {
        let answer = engine.authorize_request(&peer, &request).await;
        let (code, _) = refused(*answer.unwrap_err());
        assert_eq!(code, crate::principal::NOT_GRANTED);
    }
}

#[test]
fn given_an_error_line_should_make_a_short_sentence_of_it() {
    let cases = [
        (
            "install.sh: could not download it",
            "Could not download it.",
        ),
        ("\u{1b}[31minstall.ps1: no\u{1b}[0m\r", "No."),
        ("Is it on?", "Is it on?"),
        ("", ""),
    ];
    for (line, expected) in cases {
        assert_eq!(sentence(line), expected);
    }
    let long = sentence(&"é".repeat(MAX_MESSAGE + 100));
    assert_eq!(long.chars().count(), MAX_MESSAGE + 1);
    assert!(long.ends_with('…'));
}

/// Another machine's record is printed to a terminal here.
#[test]
fn given_a_record_with_an_id_or_version_that_is_not_one_should_drop_it() {
    let state = |id: &str, from: &str, to: Option<&str>| UpdateState {
        id: id.into(),
        phase: UpdatePhase::Failed,
        from_version: from.into(),
        to_version: to.map(str::to_string),
        message: Some("no\u{1b}[2J room".into()),
        started_at: 0,
        updated_at: 0,
    };
    let kept = tidy(state(&pu_core::id::update_id(), "0.19.0", Some("0.20.0"))).unwrap();
    assert_eq!(kept.message.as_deref(), Some("No room."));
    assert!(tidy(state("up-1", "0.19.0", None)).is_some());
    let bad = "0.20.0\u{1b}[2J";
    assert!(tidy(state(bad, "0.19.0", None)).is_none());
    assert!(tidy(state("up-1", bad, None)).is_none());
    assert!(tidy(state("up-1", "0.19.0", Some(bad))).is_none());
}

#[test]
fn given_a_restart_should_settle_the_record_by_the_version_that_runs() {
    let state = |phase, to: Option<&str>| UpdateState {
        id: "up-1".into(),
        phase,
        from_version: "0.19.0".into(),
        to_version: to.map(str::to_string),
        message: None,
        started_at: 0,
        updated_at: 0,
    };
    use UpdatePhase::{Done, Downloading, Failed, Installing, Restarting};
    for (phase, to, now, expected) in [
        (Restarting, Some("0.20.0"), "0.20.0", Done),
        (Restarting, None, "0.20.0", Done),
        // The app was replaced before it could say it restarts.
        (Installing, Some("0.20.0"), "0.20.0", Done),
        (Restarting, Some("0.20.0"), "0.19.0", Failed),
        (Restarting, None, "0.19.0", Failed),
        (Downloading, None, "0.19.0", Failed),
    ] {
        let mut state = state(phase, to);
        settle(&mut state, now);
        assert_eq!(state.phase, expected, "{phase:?} {to:?} on {now}");
        assert_eq!(state.message.is_some(), expected == Failed);
        assert!(expected == Failed || state.to_version.as_deref() == Some(now));
    }
}

/// The Mac app's daemon in v0.20.0 says it is 0.1.0, and so does the record
/// it leaves: that daemon goes on with the update, and the next one, which
/// says its real version, ends it as done.
#[test]
fn given_a_mac_that_leaves_v0_20_0_should_go_on_then_be_done_on_the_release() {
    for phase in [UpdatePhase::Installing, UpdatePhase::Restarting] {
        for to_version in [Some("0.20.1".to_string()), None] {
            let mut saved = Saved {
                state: UpdateState {
                    id: "up-1".into(),
                    phase,
                    from_version: "0.1.0".into(),
                    to_version,
                    message: None,
                    started_at: 0,
                    updated_at: 0,
                },
                run: Some(SavedRun {
                    by: "local".into(),
                    by_app: true,
                    deadline: crate::mesh::unix_now() + 600,
                }),
            };
            assert!(saved.goes_on("0.1.0").is_some(), "the old daemon, back");
            assert!(!arrived(&saved.state, "0.1.0"));

            assert_eq!(saved.goes_on("0.20.1"), None);
            settle(&mut saved.state, "0.20.1");
            assert_eq!(saved.state.phase, UpdatePhase::Done);
            assert_eq!(saved.state.to_version.as_deref(), Some("0.20.1"));
            assert_eq!(saved.state.message, None);
        }
    }
}

/// `MeshUpdate` and `MeshUpdateStatus` over a real session: the other
/// machine's record comes back under its member ID.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_another_machine_should_answer_its_record_over_the_mesh() {
    use crate::mesh::edge::{Limits as EdgeLimits, ListenConfig, Listener};
    use crate::test_helpers::MeshComputer;
    let admin = MeshComputer::create();
    let mut other = MeshComputer::join(&admin, "desk");
    admin.engine.invalidate_mesh_edge();
    let script = "echo 'install.sh: no room left on the disk' >&2; exit 1".to_string();
    Arc::get_mut(&mut other.engine).unwrap().updates.tools = Tools {
        app: Arc::new(FakeApp::default()),
        installer: Box::new(move |_| {
            let mut command = Command::from(pu_core::process::command("sh"));
            command.args(["-c", &script]);
            Ok(command)
        }),
        limits: limits(),
    };
    admin.engine.set_mesh_self_for_test();
    other.engine.set_mesh_self_for_test();
    let listener = Listener::start(
        other.engine.clone(),
        ListenConfig {
            port: 0,
            hosts: Some(vec![std::net::Ipv4Addr::LOCALHOST.into()]),
            limits: EdgeLimits::default(),
            rescan: Duration::from_secs(10),
        },
        None,
    );
    let address = listener.bound().await[0].to_string();
    admin.store.add_peer(&other.member_id, &address).unwrap();
    let member = other.member_id.clone();
    let ask = |request| admin.engine.handle_request(request);
    let status = || Request::MeshUpdateStatus {
        member: "desk".into(),
    };

    let none = ask(status()).await;
    assert!(
        matches!(&none, Response::UpdateStatus { member: Some(m), update: None } if *m == member),
        "{none:?}"
    );
    let first = started(
        ask(Request::MeshUpdate {
            member: "desk".into(),
            version: None,
        })
        .await,
    );
    record(&other.engine, |state| state.phase.is_over()).await;
    let state = started(ask(status()).await);
    assert_eq!((state.id, state.phase), (first.id, UpdatePhase::Failed));
    assert_eq!(state.message.as_deref(), Some("No room left on the disk."));
}

/// The app's connection as the app sees it, over the daemon's own socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_app_on_the_socket_should_answer_ok_then_each_update() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(FakeApp::default());
    let mut engine = Engine::new();
    engine.updates.tools = Tools {
        app: app.clone(),
        installer: Box::new(|_| Err("no installer".into())),
        limits: limits(),
    };
    let socket = dir.path().join("pu.sock");
    let server = crate::ipc_server::IpcServer::bind(&socket, engine).unwrap();
    let engine = server.engine().clone();
    engine.set_mesh_self_for_test();
    let serving = tokio::spawn(async move { server.run().await });
    let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
    let stream = pu_transport::connect(&endpoint).await.unwrap();
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();
    let mut register = serde_json::to_vec(&Request::RegisterApp {
        path: APP.into(),
        version: VERSION.into(),
        can_update: true,
    })
    .unwrap();
    register.push(b'\n');
    writer.write_all(&register).await.unwrap();
    assert_eq!(
        lines.next_line().await.unwrap().unwrap(),
        r#"{"type":"ok"}"#
    );

    let id = started(update(&engine, None).await).id;
    let asked: Response = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert!(matches!(&asked, Response::AppUpdateRequested { id: asked } if *asked == id));

    // The app quits: from now on it is opened instead.
    drop((lines, writer));
    let gone = async {
        while lock(&engine.updates.apps).connected.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .unwrap();
    serving.abort();
}

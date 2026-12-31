//! The rules, against fake engines.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pu_core::protocol::{SimClosedReason, SimInputEvent, SimOrientation};

use super::device::{CLAIM_IDLE, LONGEST_RECORDING, REST_AFTER};
use super::fakes::Fake;
use super::*;

struct World {
    fake: Fake,
    sims: SimManager,
    dir: tempfile::TempDir,
}

fn world(machines: &[(&str, bool)]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::with(machines);
    let sims = fake.manager(dir.path());
    World { fake, sims, dir }
}

fn agent(id: &str) -> Caller {
    Caller::Agent {
        id: id.into(),
        live: true,
    }
}

const A: Asker<'static> = Asker {
    project: "/a",
    peer: false,
};
const B: Asker<'static> = Asker {
    project: "/b",
    peer: false,
};

fn op(json: &str) -> SimOp {
    serde_json::from_str(json).unwrap()
}

impl World {
    async fn run(&self, asker: Asker<'_>, caller: &Caller, json: &str) -> SimResult<Response> {
        self.sims.run(asker, op(json), caller).await
    }

    async fn code(&self, asker: Asker<'_>, caller: &Caller, json: &str) -> &'static str {
        match self.run(asker, caller, json).await {
            Ok(_) => "ok",
            Err(error) => error.code,
        }
    }

    async fn open(&self, asker: Asker<'_>, caller: &Caller, json: &str) -> SimInfo {
        match self.run(asker, caller, json).await {
            Ok(Response::Sim { sim }) => sim,
            other => panic!("{other:?}"),
        }
    }
}

/// Another machine's member, let into project B.
const PEER: Asker<'static> = Asker {
    project: "/b",
    peer: true,
};

const OPEN: &str = r#"{"action":"open"}"#;
const SNAPSHOT: &str = r#"{"action":"snapshot"}"#;
const TAP: &str = r#"{"action":"tap","target":{"by":"point","x":100,"y":200}}"#;

fn touch(phase: SimTouchPhase) -> SimInputEvent {
    SimInputEvent::Touch {
        phase,
        x: 0.5,
        y: 0.25,
        x2: None,
        y2: None,
    }
}

/// Not a test: what `given_no_ca_certificates…` runs this program for.
#[cfg(unix)]
#[test]
fn a_daemon_gets_its_simulators() {
    if std::env::var_os("PU_TEST_NO_ROOTS").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dirs = SimDirs {
        shared: dir.path().join("shared"),
        run: dir.path().join("run"),
    };
    let _ = SimManager::real(dirs, Owner::default());
    println!("it has them");
}

/// Only Linux reads the certificates from files, which a test can take away.
#[cfg(unix)]
#[test]
fn given_no_ca_certificates_should_start_all_the_same() {
    let mut daemon = pu_core::process::command(std::env::current_exe().unwrap());
    let output = daemon
        .args(["--exact", "sim::tests::a_daemon_gets_its_simulators"])
        .arg("--nocapture")
        .env("PU_TEST_NO_ROOTS", "1")
        .env("SSL_CERT_FILE", "/nonexistent/roots.pem")
        .env("SSL_CERT_DIR", "/nonexistent")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("it has them"),
        "{said}"
    );
}

#[tokio::test]
async fn given_a_list_should_boot_and_install_nothing() {
    let w = world(&[("Old", false), ("Used", true)]);
    let Ok(Response::SimList { sims, support }) =
        w.run(A, &Caller::Person, r#"{"action":"list"}"#).await
    else {
        panic!()
    };
    let names: Vec<_> = sims.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Used", "Old"]);
    assert!(support[0].available);
    assert_eq!(w.fake.readied.load(Ordering::SeqCst), 0);
    assert_eq!(w.fake.boots.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn given_an_agent_that_names_none_should_get_purepoints_own_made_once() {
    let w = world(&[("The person's", true)]);
    let (one, two) = tokio::join!(w.sims.own(Some(SimPlatform::Ios)), w.sims.own(None));
    assert_eq!(one.unwrap().id, two.unwrap().id);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    assert!(sim.made_by_purepoint);
    assert_eq!(sim.power, SimPower::On);
    assert_eq!(sim.progress, None);
    assert_eq!(w.fake.prepared.load(Ordering::SeqCst), 1);
    assert_eq!(w.fake.machines.lock().unwrap().len(), 2);
    // Another daemon run finds the same one.
    let again = w.fake.manager(w.dir.path()).own(None).await.unwrap();
    assert_eq!(again.id, sim.sim_id);
}

#[test]
fn given_notes_at_the_same_time_should_never_save_an_older_list() {
    let w = world(&[]);
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let sims = &w.sims;
            scope.spawn(move || {
                for i in 0..25 {
                    let id = format!("ios:{thread}-{i}");
                    sims.remember(|ours| ours.made.push(id.clone()));
                    let saved = std::fs::read(sims.0.dirs.run.join("ours.json")).unwrap();
                    let saved: Ours = serde_json::from_slice(&saved).unwrap();
                    assert!(saved.made.contains(&id), "{id}");
                }
            });
        }
    });
}

#[tokio::test]
async fn given_a_named_simulator_should_use_the_persons_and_ask_which_of_several() {
    let w = world(&[("iPhone", false), ("iPad", false)]);
    let sim = w
        .open(A, &agent("ag-1"), r#"{"action":"open","sim":"ipad"}"#)
        .await;
    assert!(!sim.made_by_purepoint);
    let nameless = r#"{"action":"open","sim":"Pixel"}"#;
    assert_eq!(w.code(A, &agent("ag-1"), nameless).await, "SIM_NOT_FOUND");
    {
        let mut machines = w.fake.machines.lock().unwrap();
        let mut twin = super::fakes::machine("other", false);
        twin.name = "Phone".into();
        machines[0].name = "Phone".into();
        machines.push(twin);
    }
    let twins = r#"{"action":"open","sim":"Phone"}"#;
    assert_eq!(w.code(A, &agent("ag-1"), twins).await, "SIM_AMBIGUOUS");
}

#[tokio::test]
async fn given_one_agents_claim_should_refuse_others_until_it_closes() {
    let w = world(&[]);
    let (one, two) = (agent("ag-1"), agent("ag-2"));
    assert_eq!(w.code(A, &one, SNAPSHOT).await, "SIM_NOT_OPEN");
    let sim = w.open(A, &one, OPEN).await;
    assert_eq!(sim.claim.unwrap().agent_id.as_deref(), Some("ag-1"));
    assert_eq!(w.code(A, &two, OPEN).await, "SIM_IN_USE");
    let look = format!(r#"{{"action":"snapshot","sim_id":"{}"}}"#, sim.sim_id);
    assert_eq!(w.code(A, &two, &look).await, "SIM_IN_USE");
    // The person's terminal may look, not act.
    assert_eq!(w.code(A, &Caller::Person, &look).await, "ok");
    let act = format!(
        r#"{{"action":"press","key":"Enter","sim_id":"{}"}}"#,
        sim.sim_id
    );
    assert_eq!(w.code(A, &Caller::Person, &act).await, "SIM_IN_USE");
    assert_eq!(w.code(A, &one, r#"{"action":"close"}"#).await, "ok");
    assert_eq!(w.code(A, &two, OPEN).await, "ok");
    assert!(w.fake.is_on("made-0"));
}

#[tokio::test]
async fn given_an_agent_that_ended_should_end_its_claim_and_save_its_recording() {
    let w = world(&[]);
    w.open(A, &agent("ag-1"), OPEN).await;
    let record = r#"{"action":"record","on":true}"#;
    assert_eq!(w.code(A, &agent("ag-1"), record).await, "ok");
    assert_eq!(w.code(A, &agent("ag-1"), record).await, "SIM_RECORDING");
    w.sims.upkeep(|_| true).await;
    assert_eq!(w.code(A, &agent("ag-2"), OPEN).await, "SIM_IN_USE");
    w.sims.upkeep(|id| id != "ag-1").await;
    assert_eq!(w.code(A, &agent("ag-2"), OPEN).await, "ok");
    tokio::task::yield_now().await;
    assert_eq!(w.fake.finished.load(Ordering::SeqCst), 1);
    // One this daemon does not run is not known to have ended.
    w.sims.upkeep(|_| false).await;
    let far = Caller::Agent {
        id: "elsewhere/ag-9".into(),
        live: false,
    };
    w.open(A, &far, OPEN).await;
    w.sims.upkeep(|_| false).await;
    assert_eq!(w.code(A, &agent("ag-2"), OPEN).await, "SIM_IN_USE");
}

#[tokio::test(start_paused = true)]
async fn given_ten_idle_minutes_should_end_the_claim_but_not_while_a_person_drives() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let minute = Duration::from_secs(60);
    tokio::time::advance(CLAIM_IDLE - minute).await;
    assert_eq!(w.code(A, &agent("ag-1"), SNAPSHOT).await, "ok");
    tokio::time::advance(CLAIM_IDLE - minute).await;
    w.sims.upkeep(|_| true).await;
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    device.set_driver(SimDriver::Human).unwrap();
    for _ in 0..30 {
        tokio::time::advance(minute).await;
        w.sims.upkeep(|_| true).await;
    }
    assert!(device.info().claim.is_some());
    device.detach(&viewer);
    tokio::time::advance(CLAIM_IDLE + minute).await;
    w.sims.upkeep(|_| true).await;
    assert!(device.info().claim.is_none());
}

#[tokio::test(start_paused = true)]
async fn given_an_idle_simulator_should_turn_off_only_the_boot_it_started() {
    let w = world(&[("Mine", true), ("Two", false)]);
    for name in ["Mine", "Two"] {
        let open = format!(r#"{{"action":"open","sim":"{name}"}}"#);
        w.open(A, &agent("ag-1"), &open).await;
    }
    w.open(A, &agent("ag-1"), OPEN).await;
    // The person restarts the one the daemon had started: it is theirs now.
    w.fake.person_turns("Two", false);
    w.fake.person_turns("Two", true);
    w.sims.upkeep(|_| false).await; // the agent ended
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
    tokio::time::advance(REST_AFTER).await;
    w.sims.upkeep(|_| false).await;
    assert!(w.fake.is_on("Mine") && w.fake.is_on("Two"));
    assert!(!w.fake.is_on("made-2"));
    // With nothing in use, the engines end too.
    w.sims.upkeep(|_| false).await;
    assert!(w.fake.stopped.load(Ordering::SeqCst) > 0);
}

#[tokio::test(start_paused = true)]
async fn given_someone_who_comes_as_it_is_turned_off_for_idleness_should_leave_it_on() {
    let w = world(&[]);
    let sim = w.open(A, &Caller::Person, OPEN).await;
    let device = w.sims.get(&sim.sim_id).unwrap();
    for claims in [false, true] {
        tokio::time::advance(REST_AFTER).await;
        w.fake.list_ms.store(1000, Ordering::SeqCst);
        let ((), viewer) = tokio::join!(w.sims.upkeep(|_| true), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if claims {
                device.claim("ag-1", A, true).unwrap();
                return None;
            }
            Some(w.sims.attach(A, &sim.sim_id).await.unwrap().1)
        });
        assert!(w.fake.is_on("made-0") && device.screen().is_some());
        if let Some(viewer) = viewer {
            device.detach(&viewer);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn given_one_opened_while_another_is_turned_off_should_keep_the_engines() {
    let w = world(&[("First", false)]);
    w.open(A, &Caller::Person, OPEN).await;
    let first = w.sims.get("ios:First").unwrap();
    tokio::time::advance(REST_AFTER).await;
    w.fake.list_ms.store(1000, Ordering::SeqCst);
    tokio::join!(w.sims.upkeep(|_| true), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        first.claim("ag-1", A, true).unwrap();
    });
    assert!(!w.fake.is_on("made-1"));
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn given_a_restarted_daemon_should_still_turn_off_what_it_had_started() {
    let w = world(&[]);
    w.open(A, &agent("ag-1"), OPEN).await;
    w.sims.shutdown(Duration::from_secs(5)).await;
    assert!(w.fake.is_on("made-0"));
    let next = w.fake.manager(w.dir.path());
    next.refresh().await;
    tokio::time::advance(REST_AFTER).await;
    next.upkeep(|_| true).await;
    assert!(!w.fake.is_on("made-0"));
}

#[tokio::test(start_paused = true)]
async fn given_a_daemon_that_ended_during_a_start_should_still_turn_off_only_what_it_started() {
    let day = Duration::from_secs(24 * 60 * 60);
    for came_on in [true, false] {
        let w = world(&[]);
        let boot = if came_on {
            Duration::from_secs(60)
        } else {
            day
        };
        w.fake
            .boot_ms
            .store(boot.as_millis() as u64, Ordering::SeqCst);
        w.open(A, &agent("ag-1"), r#"{"action":"open","wait":false}"#)
            .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(w.fake.machines.lock().unwrap()[0].starting);
        let next = w.fake.manager(w.dir.path());
        if came_on {
            next.resume().await;
            next.upkeep(|_| true).await;
            tokio::time::sleep(boot).await;
        } else {
            // It ended too, and then the person started it.
            w.fake.person_turns("made-0", false);
            next.resume().await;
            w.fake.person_turns("made-0", true);
        }
        next.upkeep(|_| true).await;
        assert!(w.fake.is_on("made-0"));
        tokio::time::advance(REST_AFTER).await;
        next.upkeep(|_| true).await;
        assert_eq!(w.fake.is_on("made-0"), !came_on);
    }
}

#[tokio::test]
async fn given_a_person_driving_should_refuse_agents_acts_until_the_last_pane_goes() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let human = r#"{"action":"control","driver":"human"}"#;
    assert_eq!(w.code(A, &ag, human).await, "SIM_NO_VIEWER");
    let (device, one) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    device.input(&one, touch(SimTouchPhase::Begin)).unwrap();
    assert_eq!(device.info().driver, SimDriver::Human);
    assert_eq!(w.code(A, &ag, TAP).await, "SIM_HUMAN_DRIVING");
    assert_eq!(w.code(A, &ag, SNAPSHOT).await, "ok");
    assert_eq!(w.code(A, &ag, r#"{"action":"screenshot"}"#).await, "ok");
    // The person's own buttons on the pane work.
    let viewer = Caller::Viewer(two.clone());
    let home = format!(
        r#"{{"action":"button","button":"home","sim_id":"{}"}}"#,
        sim.sim_id
    );
    assert_eq!(w.code(A, &viewer, &home).await, "ok");
    device.detach(&one);
    assert_eq!(device.info().driver, SimDriver::Human);
    // The finger it left down was lifted.
    let touches = w.fake.touches();
    assert_eq!(touches.last().unwrap(), &(SimTouchPhase::End, (0.5, 0.25)));
    device.detach(&two);
    assert_eq!(device.info().driver, SimDriver::Agent);
    assert_eq!(w.code(A, &ag, TAP).await, "ok");
}

#[tokio::test(start_paused = true)]
async fn given_a_person_taking_over_during_a_swipe_should_lift_and_stop() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let long =
        r#"{"action":"swipe","from":{"x":0,"y":0},"to":{"x":400,"y":800},"duration_ms":1000}"#;
    let caller = agent("ag-1");
    let (swiped, ()) = tokio::join!(w.code(A, &caller, long), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        device.set_driver(SimDriver::Human).unwrap();
    });
    assert_eq!(swiped, "SIM_HUMAN_DRIVING");
    let touches = w.fake.touches();
    assert_eq!(touches.last().unwrap().0, SimTouchPhase::End);
    assert!(touches.len() < 45, "{}", touches.len());
    device.detach(&viewer);
}

#[tokio::test(start_paused = true)]
async fn given_a_scroll_should_rest_where_it_ends_once_the_phone_has_it_there() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let scroll = r#"{"action":"scroll","direction":"up","amount":0.5}"#;
    for behind in [0, 700] {
        w.fake.touch_ms.store(behind, Ordering::SeqCst);
        w.fake.inputs.lock().unwrap().clear();
        let start = Instant::now();
        let last_move = async {
            while w.fake.touches().last().map(|touch| touch.1) != Some((0.5, 0.75)) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            start.elapsed()
        };
        let (code, moved) = tokio::join!(w.code(A, &ag, scroll), last_move);
        assert_eq!(code, "ok");
        let rested = start.elapsed() - moved - Duration::from_millis(behind);
        assert!(
            (Duration::from_millis(240)..Duration::from_millis(300)).contains(&rested),
            "{rested:?} when {behind} ms behind"
        );
        // All the way at a steady pace, and one lift there.
        let touches = w.fake.touches();
        assert_eq!(touches[0], (SimTouchPhase::Begin, (0.5, 0.25)));
        assert!(touches.windows(2).all(|two| {
            let step = two[1].1.1 - two[0].1.1;
            (-0.001..0.05).contains(&step)
        }));
        // Never quite still, or an iPhone takes the lift for a flick.
        let there = touches.iter().rev().take_while(|t| t.1.1 > 0.749);
        let there: Vec<_> = there.map(|t| t.1).collect();
        assert!(there.len() > 10, "{there:?}");
        assert!(there[1..].windows(2).all(|two| two[0] != two[1]));
        let lifts = touches.iter().filter(|t| t.0 == SimTouchPhase::End);
        assert_eq!(lifts.count(), 1);
        assert_eq!(touches.last(), Some(&(SimTouchPhase::End, (0.5, 0.75))));
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_persons_touch_during_a_swipe_should_lift_the_agents_finger_first() {
    let w = world(&[]);
    let caller = agent("ag-1");
    let sim = w.open(A, &caller, OPEN).await;
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let swipe =
        r#"{"action":"swipe","from":{"x":0,"y":0},"to":{"x":400,"y":800},"duration_ms":1000}"#;
    let hold = r#"{"action":"tap","target":{"by":"point","x":4,"y":8},"hold_ms":1000}"#;
    for act in [swipe, hold] {
        w.fake.inputs.lock().unwrap().clear();
        let (acted, ()) = tokio::join!(w.code(A, &caller, act), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            device.input(&viewer, touch(SimTouchPhase::Begin)).unwrap();
        });
        assert_eq!(acted, "SIM_HUMAN_DRIVING");
        let touches = w.fake.touches();
        let last: Vec<_> = touches.iter().rev().take(2).collect();
        // The person's finger is still down.
        assert_eq!(last[0], &(SimTouchPhase::Begin, (0.5, 0.25)));
        assert_eq!(last[1].0, SimTouchPhase::End);
        let ends = touches
            .iter()
            .filter(|(phase, _)| *phase == SimTouchPhase::End);
        assert_eq!(ends.count(), 1);
        device.set_driver(SimDriver::Agent).unwrap();
    }
}

#[tokio::test]
async fn given_another_projects_agent_should_end_and_refuse_panes_elsewhere() {
    let w = world(&[]);
    w.sims.own(None).await.unwrap();
    let id = w.sims.all()[0].id.clone();
    let (device, theirs) = w.sims.attach(B, &id).await.unwrap();
    device.set_driver(SimDriver::Human).unwrap();
    // Not from under the hands of a person in another project.
    assert_eq!(w.code(A, &agent("ag-1"), OPEN).await, "SIM_HUMAN_DRIVING");
    device.set_driver(SimDriver::Agent).unwrap();
    let mut closed = theirs.closed();
    w.open(A, &agent("ag-1"), OPEN).await;
    assert!(*closed.borrow_and_update());
    assert_eq!(theirs.why().0, SimClosedReason::InUse);
    assert_eq!(w.sims.peek(B, &id).await.unwrap_err().code, "SIM_IN_USE");
    assert!(w.sims.attach(B, &id).await.is_err());
    assert!(w.sims.peek(A, &id).await.is_ok());
}

#[tokio::test]
async fn given_a_peer_should_not_see_who_in_another_project_has_it() {
    let w = world(&[]);
    w.open(A, &agent("ag-1"), OPEN).await;
    let peer = Asker {
        project: "/b",
        peer: true,
    };
    let info = w.sims.all()[0].info();
    let claim = peer.sees(info.clone()).claim.unwrap();
    assert_eq!((claim.agent_id, claim.project_root), (None, None));
    let own = Asker { peer: true, ..A };
    assert_eq!(own.sees(info.clone()), info);
    assert_eq!(B.sees(info.clone()), info);
}

#[tokio::test]
async fn given_a_ref_should_tap_where_the_element_is_now() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("General", 100.0), ("Privacy", 200.0)]);
    let Ok(Response::SimSnapshot { tree, .. }) = w.run(A, &ag, SNAPSHOT).await else {
        panic!()
    };
    assert!(tree.contains("\"Privacy\" [ref=e2]"), "{tree}");
    w.fake.show(&[("General", 300.0), ("Privacy", 380.0)]);
    let tap = |r: &str| format!(r#"{{"action":"tap","target":{{"by":"ref","ref":"{r}"}}}}"#);
    assert_eq!(w.code(A, &ag, &tap("e2")).await, "ok");
    assert_eq!(w.fake.touches()[0], (SimTouchPhase::Begin, (0.5, 0.5)));
    assert_eq!(w.code(A, &ag, &tap("e9")).await, "SIM_STALE_REF");
    // Below the fold: a tap there would land elsewhere.
    w.fake.show(&[("Privacy", 900.0)]);
    assert_eq!(w.code(A, &ag, &tap("e2")).await, "SIM_OFF_SCREEN");
    // A newer snapshot numbers on, so an old ref never means another element.
    w.run(A, &ag, SNAPSHOT).await.unwrap();
    assert_eq!(w.code(A, &ag, &tap("e2")).await, "SIM_STALE_REF");
}

#[tokio::test(start_paused = true)]
async fn given_text_should_replace_the_targets_then_submit() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Email", 100.0)]);
    let into = |text: &str, submit: bool| {
        let target = serde_json::json!({ "by": "label", "label": "Email" });
        serde_json::json!({ "action": "type", "target": target, "text": text, "submit": submit })
            .to_string()
    };
    let key = |action, code: &str| ScreenInput::Key {
        action,
        code: code.into(),
    };
    let (down, up) = (SimKeyAction::Down, SimKeyAction::Up);
    let all = [ScreenInput::SelectAll];
    let after_tap = || {
        let inputs = std::mem::take(&mut *w.fake.inputs.lock().unwrap());
        let taps = inputs
            .iter()
            .filter(|i| matches!(i, ScreenInput::Touch { .. }));
        assert_eq!(taps.count(), 2);
        inputs[2..].to_vec()
    };
    assert_eq!(w.code(A, &ag, &into("--udid x", true)).await, "ok");
    let mut wanted = all.to_vec();
    wanted.push(ScreenInput::Text("--udid x".into()));
    wanted.extend([key(down, "Enter"), key(up, "Enter")]);
    assert_eq!(after_tap(), wanted);
    assert_eq!(w.code(A, &ag, &into("", false)).await, "ok");
    let mut wanted = all.to_vec();
    wanted.extend([key(down, "Backspace"), key(up, "Backspace")]);
    assert_eq!(after_tap(), wanted);
    // What no key types goes another way, which asks the person nothing.
    assert_eq!(w.code(A, &ag, &into("é", false)).await, "ok");
    assert_eq!(after_tap(), all);
    let typed = w.fake.typed.lock().unwrap().clone();
    assert_eq!(typed, [("com.example.app".into(), "é".into())]);
}

#[tokio::test(start_paused = true)]
async fn given_a_person_taking_over_during_a_long_text_should_stop_typing() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    // Slower than the pace it is sent at, as real ones are.
    w.fake.type_ms.store(20, Ordering::SeqCst);
    let long = "Type this. ".repeat(100);
    let into = serde_json::json!({ "action": "type", "text": long }).to_string();
    let typed = || -> String {
        let inputs = w.fake.inputs.lock().unwrap();
        let texts = inputs.iter().filter_map(|input| match input {
            ScreenInput::Text(text) => Some(&**text),
            _ => None,
        });
        texts.collect()
    };
    let (code, ()) = tokio::join!(w.code(A, &ag, &into), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        device.set_driver(SimDriver::Human).unwrap();
    });
    assert_eq!(code, "SIM_HUMAN_DRIVING");
    let before = typed();
    assert!(
        long.starts_with(&before) && (30..80).contains(&before.len()),
        "{before}"
    );
    // Undisturbed, all of it arrives once.
    device.detach(&viewer);
    w.fake.inputs.lock().unwrap().clear();
    assert_eq!(w.code(A, &ag, &into).await, "ok");
    assert_eq!(typed(), long);
}

#[tokio::test(start_paused = true)]
async fn given_a_wait_should_return_when_the_text_shows_or_time_is_up() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let wait = r#"{"action":"wait","text":"Done","timeout_ms":3000}"#;
    assert_eq!(w.code(A, &ag, wait).await, "SIM_TIMEOUT");
    let (waited, ()) = tokio::join!(w.code(A, &ag, wait), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        w.fake.show(&[("All Done", 10.0)]);
    });
    assert_eq!(waited, "ok");
    // Looks that fail while an app starts do not end the wait, unless they never stop.
    w.fake.blind.store(2, Ordering::SeqCst);
    assert_eq!(w.code(A, &ag, wait).await, "ok");
    w.fake.blind.store(usize::MAX, Ordering::SeqCst);
    let brief = r#"{"action":"wait","text":"Done","timeout_ms":600}"#;
    assert_eq!(w.code(A, &ag, brief).await, "SIM_FAILED");
}

#[tokio::test(start_paused = true)]
async fn given_a_wait_for_text_to_go_should_not_take_an_unread_screen_for_it() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Loading", 10.0)]);
    let gone = r#"{"action":"wait","text":"Loading","gone":true,"timeout_ms":3000}"#;
    let late = w.run(A, &ag, gone).await.unwrap_err();
    assert_eq!(late.code, "SIM_TIMEOUT");
    assert!(late.message.contains("did not go away"), "{}", late.message);
    let (waited, ()) = tokio::join!(w.code(A, &ag, gone), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        w.fake.show(&[("Home", 10.0)]);
    });
    assert_eq!(waited, "ok");
    // Nothing to read yet is not an answer.
    *w.fake.nodes.lock().unwrap() = Vec::new();
    assert_eq!(w.code(A, &ag, gone).await, "SIM_TIMEOUT");
}

/// A picture of a whole screen of 400×800 points at two pixels a point, black but for a
/// white button.
fn picture(button: (u32, u32, u32, u32)) -> Vec<u8> {
    let (x, y, width, height) = button;
    let screen = image::GrayImage::from_fn(800, 1600, |px, py| {
        let on = (x..x + width).contains(&(px / 2)) && (y..y + height).contains(&(py / 2));
        image::Luma([if on { 255 } else { 0 }])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    screen.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

#[tokio::test]
async fn given_a_point_should_pick_the_element_there_and_save_its_picture() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Sign in", 100.0), ("Help", 300.0)]);
    *w.fake.png.lock().unwrap() = picture((100, 100, 200, 40));
    let saved = || {
        let folder = std::fs::read_dir(w.dir.path().join("shared/screenshots"));
        folder.map_or(0, |folder| folder.count())
    };
    let seen = format!(r#"{{"action":"picture","sim_id":"{}"}}"#, sim.sim_id);
    let Ok(Response::Pictures {
        of,
        pictures,
        goes_on,
    }) = w.run(A, &ag, &seen).await
    else {
        panic!()
    };
    assert_eq!(
        (of, pictures.len(), goes_on),
        (sim.sim_id.clone(), 1, false)
    );
    assert_eq!(saved(), 0, "it is in the answer, not in a file");
    let pick = |x: f64, y: f64| {
        serde_json::json!({ "action": "pick", "x": x, "y": y, "sim_id": sim.sim_id }).to_string()
    };
    // Reading, whoever drives.
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    device.input(&viewer, touch(SimTouchPhase::Begin)).unwrap();
    for caller in [&ag, &Caller::Viewer(viewer.clone())] {
        let Ok(Response::SimPicked { element, path }) = w.run(A, caller, &pick(0.5, 0.15)).await
        else {
            panic!()
        };
        assert_eq!(element.label.as_deref(), Some("Sign in"));
        assert_eq!((element.kind.as_str(), element.value), ("button", None));
        assert_eq!(
            (element.x, element.y, element.width, element.height),
            (0.25, 0.125, 0.5, 0.05)
        );
        // It, and 16 points around it.
        let picture = image::open(&path).unwrap().to_luma8();
        assert_eq!(picture.dimensions(), (464, 144));
        assert_eq!(picture.get_pixel(31, 31).0, [0]);
        assert_eq!(picture.get_pixel(32, 32).0, [255]);
        assert_eq!(picture.get_pixel(431, 111).0, [255]);
        assert_eq!(picture.get_pixel(432, 112).0, [0]);
    }
    assert_eq!(device.info().driver, SimDriver::Human);
    assert_eq!(saved(), 2);
    for (x, y, code) in [
        (0.5, 0.9, "SIM_NOT_FOUND"),
        (1.5, 0.5, "SIM_OFF_SCREEN"),
        (0.5, -0.1, "SIM_OFF_SCREEN"),
    ] {
        assert_eq!(w.code(A, &ag, &pick(x, y)).await, code);
    }
    *w.fake.png.lock().unwrap() = b"no picture".to_vec();
    assert_eq!(w.code(A, &ag, &pick(0.5, 0.15)).await, "SIM_FAILED");
    assert_eq!(saved(), 2);
}

#[tokio::test(start_paused = true)]
async fn given_a_setting_should_pass_it_on_unless_a_person_drives() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let payload = r#"{"aps":{"alert":"Hi"}}"#;
    let push = serde_json::json!({ "action": "push", "app": "com.x", "payload": payload });
    let ops = [
        r#"{"action":"location","at":{"latitude":-33.861,"longitude":151.209}}"#,
        r#"{"action":"location"}"#,
        r#"{"action":"text_size","size":"extra_large"}"#,
        r#"{"action":"permission","app":"com.x","permission":"photos","decision":"reset"}"#,
        &push.to_string(),
        r#"{"action":"button","button":"shake"}"#,
    ];
    let done = || std::mem::take(&mut *w.fake.done.lock().unwrap());
    for op in ops {
        assert_eq!(w.code(A, &ag, op).await, "ok", "{op}");
    }
    assert_eq!(
        done(),
        [
            "location Some((-33.861, 151.209))",
            "location None",
            "text ExtraLarge",
            "Reset Photos com.x",
            r#"push com.x {"aps":{"alert":"Hi"}}"#,
            "shake",
        ]
    );
    // A person's shake, on their pane's stream, takes over as their touch does.
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let viewer = Caller::Viewer(viewer);
    let shake = r#"{"action":"input","event":{"kind":"button","button":"shake"}}"#;
    let shake = shake.replacen('{', &format!(r#"{{"sim_id":"{}","#, sim.sim_id), 1);
    assert_eq!(w.code(A, &viewer, &shake).await, "ok");
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(done(), ["shake"]);
    assert_eq!(device.info().driver, SimDriver::Human);
    for op in ops {
        assert_eq!(w.code(A, &ag, op).await, "SIM_HUMAN_DRIVING", "{op}");
    }
    assert!(done().is_empty());
}

#[tokio::test]
async fn given_an_install_should_answer_with_the_app_or_with_none_it_can_name() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let app = w.dir.path().join("App.app");
    std::fs::create_dir(&app).unwrap();
    let install = serde_json::json!({ "action": "install", "path": app }).to_string();
    let named = pu_core::protocol::SimApp {
        app_id: "com.x".into(),
        name: "X".into(),
    };
    for app in [None, Some(named)] {
        *w.fake.installs.lock().unwrap() = app.clone();
        let Ok(Response::SimApps { apps, .. }) = w.run(A, &ag, &install).await else {
            panic!()
        };
        assert_eq!(apps, Vec::from_iter(app));
    }
}

/// An iPhone app answers with an application that holds nothing just after it comes up.
#[tokio::test(start_paused = true)]
async fn given_an_outline_with_nothing_in_it_should_look_again_and_never_call_the_screen_empty() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let bare = || {
        *w.fake.nodes.lock().unwrap() = vec![Node {
            kind: "application".into(),
            label: "Settings".into(),
            ..Node::default()
        }];
    };
    let tap = r#"{"action":"tap","target":{"by":"label","label":"Go"}}"#;
    for json in [r#"{"action":"snapshot"}"#, tap] {
        bare();
        let (code, ()) = tokio::join!(w.code(A, &ag, json), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            w.fake.show(&[("Go", 10.0)]);
        });
        assert_eq!(code, "ok", "{json}");
        bare();
        assert_eq!(w.code(A, &ag, json).await, "SIM_FAILED", "{json}");
    }
}

#[tokio::test]
async fn given_a_start_during_the_takeover_should_clear_leftovers_once_and_first() {
    let w = world(&[]);
    std::fs::create_dir_all(&w.sims.0.dirs.run).unwrap();
    let ag = agent("ag-1");
    tokio::join!(w.sims.resume(), w.open(A, &ag, OPEN), w.sims.resume());
    w.sims.resume().await;
    assert_eq!(*w.fake.cleared.lock().unwrap(), [0]);
}

#[tokio::test]
async fn given_engines_that_cannot_install_should_show_why_and_free_the_claim() {
    let w = world(&[]);
    w.fake.cannot_ready.store(true, Ordering::SeqCst);
    assert_eq!(w.code(A, &agent("ag-1"), OPEN).await, "SIM_INSTALL_FAILED");
    let info = w.sims.all()[0].info();
    assert_eq!(info.problem.unwrap().code, "SIM_INSTALL_FAILED");
    assert_eq!((info.claim, info.progress), (None, None));
    // Trying again is all it takes.
    w.fake.cannot_ready.store(false, Ordering::SeqCst);
    let sim = w.open(A, &agent("ag-2"), OPEN).await;
    assert_eq!((sim.problem, sim.power), (None, SimPower::On));
}

/// As `pu sim open` asks: once to show it, then once more to wait.
#[tokio::test(start_paused = true)]
async fn given_an_opening_that_fails_after_its_answer_should_free_the_claim_and_fail_once() {
    let w = world(&[]);
    w.fake.cannot_ready.store(true, Ordering::SeqCst);
    w.fake.ready_ms.store(1000, Ordering::SeqCst);
    let at_once = r#"{"action":"open","wait":false}"#;
    let sim = w.open(A, &agent("ag-1"), at_once).await;
    assert!(sim.claim.is_some());
    assert_eq!(w.code(A, &agent("ag-1"), OPEN).await, "SIM_INSTALL_FAILED");
    assert_eq!(w.fake.readied.load(Ordering::SeqCst), 1);
    assert_eq!(w.sims.all()[0].info().claim, None);
    // And when nobody waits.
    w.open(A, &agent("ag-1"), at_once).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(w.sims.all()[0].info().claim, None);
    w.fake.cannot_ready.store(false, Ordering::SeqCst);
    assert_eq!(w.code(A, &agent("ag-2"), OPEN).await, "ok");
    // A claim it had already stays when the screen cannot be had again.
    w.sims.all()[0].set_screen(None);
    w.fake.cannot_ready.store(true, Ordering::SeqCst);
    assert_eq!(w.code(A, &agent("ag-2"), OPEN).await, "SIM_INSTALL_FAILED");
    assert!(w.sims.all()[0].info().claim.is_some());
}

#[tokio::test]
async fn given_no_wait_should_answer_at_once_and_show_progress_to_a_pane() {
    let w = world(&[]);
    let open = r#"{"action":"open","wait":false}"#;
    let sim = w.open(A, &Caller::Person, open).await;
    assert_eq!(sim.claim, None);
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let mut info = device.subscribe_info();
    info.wait_for(|i| i.power == SimPower::On).await.unwrap();
    assert!(w.fake.video.lock().unwrap().is_some());
    device.detach(&viewer);
    assert_eq!(*w.fake.video.lock().unwrap(), None);
}

#[tokio::test]
async fn given_a_lost_screen_should_reconnect_or_say_it_was_turned_off() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let device = w.sims.get(&sim.sim_id).unwrap();
    let mut info = device.subscribe_info();
    w.fake.emit(ScreenEvent::Lost);
    while w.fake.opened.load(Ordering::SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    info.wait_for(|i| i.progress.is_none()).await.unwrap();
    assert!(device.screen().is_some());
    w.fake.person_turns("made-0", false);
    w.fake.emit(ScreenEvent::Lost);
    let off = info
        .wait_for(|i| i.problem.is_some())
        .await
        .unwrap()
        .clone();
    assert_eq!(off.power, SimPower::Off);
    assert_eq!(off.problem.unwrap().code, "SIM_TURNED_OFF");
    assert_eq!(w.code(A, &agent("ag-1"), TAP).await, "SIM_NOT_READY");
}

#[tokio::test]
async fn given_a_shutdown_should_only_let_agents_turn_off_what_purepoint_turned_on() {
    let w = world(&[("Mine", true)]);
    let ag = agent("ag-1");
    w.open(A, &ag, r#"{"action":"open","sim":"Mine"}"#).await;
    let off = r#"{"action":"shutdown"}"#;
    assert_eq!(w.code(A, &ag, off).await, "SIM_NOT_YOURS");
    w.open(A, &ag, OPEN).await;
    let sim = w.open(A, &ag, off).await;
    assert!(sim.made_by_purepoint && sim.power == SimPower::Off);
    assert!(w.fake.is_on("Mine"));
    // The person may turn off anything, whoever has it.
    let off = r#"{"action":"shutdown","sim_id":"ios:Mine"}"#;
    assert_eq!(w.code(A, &Caller::Person, off).await, "ok");
    assert!(!w.fake.is_on("Mine"));
}

#[tokio::test]
async fn given_a_deleted_simulator_should_end_its_panes() {
    let w = world(&[("Mine", true)]);
    w.sims.refresh().await;
    let (_, viewer) = w.sims.attach(A, "ios:Mine").await.unwrap();
    w.fake.machines.lock().unwrap().clear();
    w.sims.refresh().await;
    assert!(*viewer.closed().borrow());
    assert_eq!(viewer.why().0, SimClosedReason::Removed);
    assert!(w.sims.attach(A, "ios:Mine").await.is_err());
}

/// Until `sim` is connected again, or says why not.
async fn settled(w: &World, sim: &str, opened: usize) -> SimInfo {
    let device = w.sims.get(sim).unwrap();
    let mut info = device.subscribe_info();
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.fake.opened.load(Ordering::SeqCst) < opened {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let done = |i: &SimInfo| i.power == SimPower::On && i.progress.is_none();
        info.wait_for(done).await.unwrap().clone()
    })
    .await
    .expect("it connects again")
}

// The fake engine, as the real one, loses the touches of any boot but the first it knew,
// and `Fake::open` fails the test when that would happen.

#[tokio::test]
async fn given_off_and_on_here_should_end_what_the_engine_kept_before_connecting_again() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let sim = w.open(A, &ag, r#"{"action":"shutdown"}"#).await;
    assert_eq!(sim.power, SimPower::Off);
    assert_eq!(*w.fake.retired.lock().unwrap(), ["made-0"]);
    w.open(A, &ag, OPEN).await;
    assert_eq!(w.code(A, &ag, TAP).await, "ok");
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn given_an_engine_that_kept_an_old_boot_should_restart_it() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.cannot_retire.store(true, Ordering::SeqCst);
    let sim = w.open(A, &ag, r#"{"action":"shutdown"}"#).await;
    // What the engine answered is not what turning it off came to.
    assert_eq!((sim.power, sim.problem), (SimPower::Off, None));
    w.open(A, &ag, OPEN).await;
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 1);
    assert_eq!(w.code(A, &ag, TAP).await, "ok");
}

#[tokio::test]
async fn given_off_outside_should_say_so_and_connect_again_once_it_is_back_on() {
    let w = world(&[("Mine", true)]);
    w.sims.refresh().await;
    let (sim, _viewer) = w.sims.attach(A, "ios:Mine").await.unwrap();
    settled(&w, "ios:Mine", 1).await;
    w.fake.person_turns("Mine", false);
    w.sims.upkeep(|_| true).await;
    let off = sim.info();
    assert_eq!(off.power, SimPower::Off);
    assert_eq!(off.problem.unwrap().code, "SIM_TURNED_OFF");
    assert!(sim.screen().is_none());
    // It is the person's to turn on.
    assert!(!w.fake.is_on("Mine") && w.fake.retired.lock().unwrap().is_empty());
    w.fake.person_turns("Mine", true);
    w.sims.upkeep(|_| true).await;
    assert_eq!(settled(&w, "ios:Mine", 2).await.problem, None);
    assert!(w.fake.is_on("Mine"), "and never turned off for it");
    assert!(w.fake.retired.lock().unwrap().is_empty());
}

#[tokio::test]
async fn given_off_outside_should_end_what_the_engine_kept_before_turning_it_on() {
    let w = world(&[("Mine", true)]);
    let open = r#"{"action":"open","sim":"Mine"}"#;
    w.open(A, &Caller::Person, open).await;
    w.fake.person_turns("Mine", false);
    w.open(A, &Caller::Person, open).await;
    assert_eq!(*w.fake.retired.lock().unwrap(), ["Mine"]);
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn given_a_restart_outside_should_connect_to_the_new_boot() {
    let w = world(&[("Mine", true)]);
    w.sims.refresh().await;
    let (sim, _viewer) = w.sims.attach(A, "ios:Mine").await.unwrap();
    settled(&w, "ios:Mine", 1).await;
    // Too quick for anyone to see it off, and the stream says nothing.
    w.fake.person_turns("Mine", false);
    w.fake.person_turns("Mine", true);
    w.sims.upkeep(|_| true).await;
    settled(&w, "ios:Mine", 2).await;
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 1);
    assert!(sim.screen().is_some() && w.fake.is_on("Mine"));
    // Once is enough.
    w.sims.upkeep(|_| true).await;
    assert_eq!(w.fake.opened.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn given_another_simulator_in_use_should_not_restart_the_engine_under_it() {
    let w = world(&[("Mine", true), ("Two", true)]);
    let ag = agent("ag-1");
    let mine = r#"{"action":"open","sim":"Mine"}"#;
    w.open(A, &ag, mine).await;
    w.open(A, &ag, r#"{"action":"open","sim":"Two"}"#).await;
    w.fake.person_turns("Mine", false);
    w.fake.person_turns("Mine", true);
    let refused = w.run(A, &ag, mine).await.unwrap_err();
    assert_eq!(refused.code, "SIM_NOT_READY");
    assert!(refused.message.contains("Turn it off"), "{refused:?}");
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
    // What it says to do works.
    let off = r#"{"action":"shutdown","sim_id":"ios:Mine"}"#;
    assert_eq!(w.code(A, &Caller::Person, off).await, "ok");
    w.open(A, &ag, mine).await;
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn given_all_restarted_at_once_should_connect_each_again() {
    let w = world(&[("Mine", true), ("Two", true)]);
    let ag = agent("ag-1");
    w.open(A, &ag, r#"{"action":"open","sim":"Mine"}"#).await;
    w.open(A, &ag, r#"{"action":"open","sim":"Two"}"#).await;
    for name in ["Mine", "Two"] {
        w.fake.person_turns(name, false);
        w.fake.person_turns(name, true);
    }
    w.sims.upkeep(|_| true).await;
    for name in ["ios:Mine", "ios:Two"] {
        assert_eq!(settled(&w, name, 4).await.problem, None);
    }
    assert_eq!(w.fake.stopped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn given_a_simulator_deleted_while_shown_should_end_it_all_by_itself() {
    let w = world(&[("Mine", true)]);
    let ag = agent("ag-1");
    w.open(A, &ag, r#"{"action":"open","sim":"Mine"}"#).await;
    let record = r#"{"action":"record","on":true}"#;
    w.run(A, &ag, record).await.unwrap();
    let (sim, viewer) = w.sims.attach(A, "ios:Mine").await.unwrap();
    // A list that fails says nothing about it.
    w.fake.machines.lock().unwrap().clear();
    w.fake.cannot_list.store(true, Ordering::SeqCst);
    w.sims.upkeep(|_| true).await;
    assert!(!*viewer.closed().borrow());
    w.fake.cannot_list.store(false, Ordering::SeqCst);
    w.sims.upkeep(|_| true).await;
    assert!(*viewer.closed().borrow());
    assert_eq!(viewer.why().0, SimClosedReason::Removed);
    assert!(sim.screen().is_none() && sim.claim_used().is_none());
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.fake.finished.load(Ordering::SeqCst) == 0
            || w.fake.kept.lock().unwrap().contains_key("Mine")
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("its recording saved, and the engine's part of it ended");
    assert_eq!(w.code(A, &ag, TAP).await, "SIM_NOT_OPEN");
}

#[tokio::test]
async fn given_a_stream_that_ends_as_its_simulator_is_deleted_should_say_deleted() {
    let w = world(&[("Mine", true)]);
    w.sims.refresh().await;
    let (_, viewer) = w.sims.attach(A, "ios:Mine").await.unwrap();
    settled(&w, "ios:Mine", 1).await;
    w.fake.machines.lock().unwrap().clear();
    w.fake.emit(ScreenEvent::Lost);
    let mut closed = viewer.closed();
    closed.wait_for(|closed| *closed).await.unwrap();
    assert_eq!(viewer.why().0, SimClosedReason::Removed);
}

#[tokio::test(start_paused = true)]
async fn given_an_answer_older_than_the_last_change_should_not_believe_it() {
    let w = world(&[]);
    let asked = Instant::now();
    tokio::time::advance(Duration::from_millis(1)).await;
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let device = w.sims.get(&sim.sim_id).unwrap();
    let start = || lock(&w.sims.0.ours).starting.insert(sim.sim_id.clone());
    start();
    // Asked before it was made, and before it was on.
    w.sims.found(&w.sims.0.platforms[0], asked, &[]);
    let off = [super::fakes::machine("made-0", false)];
    w.sims.found(&w.sims.0.platforms[0], asked, &off);
    assert!(w.sims.get(&sim.sim_id).is_some());
    assert!(device.is_on() && device.screen().is_some());
    assert!(!start(), "nor forget that it is being started");
}

#[tokio::test(start_paused = true)]
async fn given_a_screen_that_is_never_upside_down_should_still_turn_all_the_way_round() {
    use SimOrientation::{LandscapeLeft, LandscapeRight, Portrait};
    const RIGHT: &str = r#"{"action":"rotate"}"#;
    const LEFT: &str = r#"{"action":"rotate","left":true}"#;
    let (l, r, p) = (LandscapeLeft, LandscapeRight, Portrait);
    // An iPhone is not asked; anything else is, and goes on from there the next time.
    for (iphone, turn, shown) in [
        (true, RIGHT, [l, r, p, l, r]),
        (true, LEFT, [r, l, p, r, l]),
        (false, RIGHT, [l, l, r, p, l]),
        (false, LEFT, [r, r, l, p, r]),
    ] {
        let w = world(&[("Mine", true)]);
        w.fake.machines.lock().unwrap()[0].iphone = iphone;
        w.fake.never_upside_down.store(true, Ordering::SeqCst);
        let ag = agent("ag-1");
        w.open(A, &ag, r#"{"action":"open","sim":"Mine"}"#).await;
        let shows = async |json: &str| w.open(A, &ag, json).await.screen.unwrap().orientation;
        for shown in shown {
            assert_eq!(shows(turn).await, shown, "iPhone: {iphone}, {turn}");
        }
        // By name it is asked for as it is, and what is shown is told.
        w.fake.inputs.lock().unwrap().clear();
        let named = r#"{"action":"rotate","orientation":"portrait_upside_down","left":true}"#;
        assert_eq!(shows(named).await, shown[4]);
        let asked = ScreenInput::Turn(SimOrientation::PortraitUpsideDown);
        assert_eq!(*w.fake.inputs.lock().unwrap(), [asked]);
        // Back the other way from the one it did not take.
        let back = if turn == LEFT { RIGHT } else { LEFT };
        let other = if turn == LEFT { r } else { l };
        assert_eq!(shows(back).await, other, "iPhone: {iphone}, {back}");
    }
}

#[tokio::test]
async fn given_text_that_does_not_arrive_should_tell_only_the_pane_that_sent_it() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let (device, one) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (mut told, untold) = (one.failed(), two.failed());
    let text = SimInputEvent::Text { text: "é".into() };
    device.input(&one, text).unwrap();
    w.fake.emit(ScreenEvent::NotTyped("no clipboard".into()));
    let error = told.borrow_and_update().clone().unwrap();
    assert_eq!(error.code, "SIM_FAILED");
    assert!(error.message.ends_with("no clipboard"), "{}", error.message);
    // An agent's text is no pane's.
    w.open(A, &ag, r#"{"action":"control","driver":"agent"}"#)
        .await;
    let typed = r#"{"action":"type","text":"x"}"#;
    assert_eq!(w.code(A, &ag, typed).await, "ok");
    w.fake.emit(ScreenEvent::NotTyped("no keys".into()));
    assert!(!told.has_changed().unwrap());
    assert!(!untold.has_changed().unwrap());
}

#[tokio::test]
async fn given_a_slow_button_that_fails_should_tell_only_the_pane_that_pressed_it() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let (_, one) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (mut told, untold) = (one.failed(), two.failed());
    w.fake.cannot_lock.store(true, Ordering::SeqCst);
    let press = r#"{"action":"input","event":{"kind":"button","button":"lock"}}"#;
    let press = press.replacen('{', &format!(r#"{{"sim_id":"{}","#, sim.sim_id), 1);
    assert_eq!(w.code(A, &Caller::Viewer(one), &press).await, "ok");
    told.changed().await.unwrap();
    let error = told.borrow_and_update().clone().unwrap();
    assert_eq!((error.code, &*error.message), ("SIM_FAILED", "no lock"));
    assert!(!untold.has_changed().unwrap());
}

#[tokio::test(start_paused = true)]
async fn given_a_slow_button_that_waits_should_press_it_once_and_only_while_that_pane_drives() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let press = r#"{"action":"input","event":{"kind":"button","button":"lock"}}"#;
    let press = press.replacen('{', &format!(r#"{{"sim_id":"{}","#, sim.sim_id), 1);
    let (_, other) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    for (gone, back, presses) in [(false, false, 1), (true, false, 0), (false, true, 0)] {
        let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
        w.fake.done.lock().unwrap().clear();
        let held = device.acting.lock().await;
        for _ in 0..3 {
            let caller = Caller::Viewer(viewer.clone());
            assert_eq!(w.code(A, &caller, &press).await, "ok");
        }
        if gone {
            device.detach(&viewer);
        }
        if back {
            device.set_driver(SimDriver::Agent).unwrap();
        }
        drop(held);
        tokio::time::sleep(Duration::from_millis(10)).await;
        let done = w.fake.done.lock().unwrap().clone();
        assert_eq!(done, vec!["lock"; presses], "gone: {gone}, back: {back}");
        // The next one counts again.
        w.code(A, &Caller::Viewer(other.clone()), &press).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(w.fake.done.lock().unwrap().len(), presses + 1);
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_peers_slow_button_that_waits_should_not_press_it_once_another_project_has_it() {
    let w = world(&[]);
    let sim = w.open(PEER, &agent("ag-b"), OPEN).await;
    let (device, peers) = w.sims.attach(PEER, &sim.sim_id).await.unwrap();
    let press = r#"{"action":"input","event":{"kind":"button","button":"lock"}}"#;
    let press = press.replacen('{', &format!(r#"{{"sim_id":"{}","#, sim.sim_id), 1);
    let held = device.acting.lock().await;
    assert_eq!(w.code(PEER, &Caller::Viewer(peers), &press).await, "ok");
    // Let go in B, claimed in A, whose person drives now. The peer's stream has not ended yet.
    device.set_driver(SimDriver::Agent).unwrap();
    device.release(|_, _| true);
    device.claim("ag-a", A, false).unwrap();
    device.attach(A).unwrap();
    device.set_driver(SimDriver::Human).unwrap();
    drop(held);
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(w.fake.done.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn given_an_agents_text_that_does_not_arrive_should_not_answer_ok() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Name", 100.0)]);
    let set = |value: &str| {
        let field = &mut w.fake.nodes.lock().unwrap()[0];
        (field.kind, field.value) = ("text-field".into(), value.into());
    };
    let into = r#"{"action":"type","target":{"by":"label","label":"Name"},"text":"555-1234"}"#;
    set("old");
    assert_eq!(w.code(A, &ag, into).await, "ok");
    // Typed again: it reads the same, formatted or as dots, and that is right.
    w.fake.deaf.store(true, Ordering::SeqCst);
    for value in ["555-1234", "(555) 1234", "••••••"] {
        set(value);
        assert_eq!(w.code(A, &ag, into).await, "ok", "{value}");
    }
    for value in ["old", ""] {
        set(value);
        let error = w.run(A, &ag, into).await.unwrap_err();
        assert_eq!(error.code, "SIM_FAILED");
        assert!(error.message.contains("did not arrive"), "{error:?}");
    }
    // From the middle, the start or the end.
    for value in ["5534", "1234", "555-1"] {
        set(value);
        let error = w.run(A, &ag, into).await.unwrap_err();
        assert_eq!(error.code, "SIM_FAILED");
        assert!(error.message.contains("only part"), "{error:?}");
        assert!(!error.message.contains(value), "{error:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_field_that_kept_its_old_text_should_replace_it_or_say_so() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Name", 100.0)]);
    let into =
        r#"{"action":"type","target":{"by":"label","label":"Name"},"text":"new","submit":true}"#;
    // What it had, what it reads after each time the text is typed, and how that ends.
    for (had, reads, times, wrong) in [
        // Replaced at once.
        ("old", &["new"][..], 1, None),
        ("ne", &["new"], 1, None),
        // The tap came after everything was to be selected.
        ("old", &["newold", "new"], 2, None),
        ("old", &["oldnew", "new"], 2, None),
        // Some of the text was lost as well.
        ("old", &["neold", "new"], 2, None),
        // The field's own, which stays.
        ("$", &["$new", "$new"], 2, None),
        ("$", &["$ne", "$new"], 2, None),
        ("$", &["$ne", "$ne"], 2, Some("only part")),
        ("$", &["$new", "$newnew"], 2, Some("still there")),
        // Of a word nobody can tell whose it is.
        ("USD ", &["USD new", "USD new"], 2, Some("the field's own")),
        ("old", &["newold", "newold"], 2, Some("still there")),
        ("old", &["newold", "newnewold"], 2, Some("still there")),
        // It went back to what it had.
        ("old", &["newold", "old"], 2, Some("did not arrive")),
        ("$", &["$new", "$"], 2, Some("did not arrive")),
    ] {
        w.fake.inputs.lock().unwrap().clear();
        {
            let field = &mut w.fake.nodes.lock().unwrap()[0];
            (field.kind, field.value) = ("text-field".into(), had.into());
        }
        *w.fake.reads_next.lock().unwrap() = reads.iter().map(|read| read.to_string()).collect();
        let result = w.run(A, &ag, into).await;
        match (wrong, result) {
            (None, result) => assert!(result.is_ok(), "{had} {reads:?}: {:?}", result.err()),
            (Some(why), result) => {
                let error = result.unwrap_err();
                assert_eq!(error.code, "SIM_FAILED");
                assert!(error.message.contains(why), "{error:?}");
                assert!(!error.message.contains("newold"), "{error:?}");
            }
        }
        let inputs = w.fake.inputs.lock().unwrap();
        let selected = inputs
            .iter()
            .filter(|i| matches!(i, ScreenInput::SelectAll));
        let texts = inputs.iter().filter(|i| matches!(i, ScreenInput::Text(_)));
        assert_eq!(
            (selected.count(), texts.count()),
            (times, times),
            "{had} {reads:?}"
        );
        // The field may have moved the focus on, so each time it was tapped first.
        let (mut tapped, mut taps) = (false, 0);
        for input in inputs.iter() {
            match input {
                ScreenInput::Touch { .. } => tapped = true,
                ScreenInput::SelectAll => {
                    assert!(tapped, "{had} {reads:?}: {inputs:?}");
                    taps += 1;
                }
                ScreenInput::Text(_) => tapped = false,
                _ => {}
            }
        }
        assert_eq!(taps, times, "{had} {reads:?}");
        let entered =
            |i: &ScreenInput| matches!(i, ScreenInput::Key { code, .. } if code == "Enter");
        assert_eq!(
            inputs.iter().any(entered),
            wrong.is_none(),
            "{had} {reads:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn given_the_same_sign_typed_over_a_sign_should_find_it_there() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Name", 100.0)]);
    {
        let field = &mut w.fake.nodes.lock().unwrap()[0];
        (field.kind, field.value) = ("text-field".into(), "$".into());
    }
    *w.fake.reads_next.lock().unwrap() = ["$$".into(), "$".into()].into();
    let into = r#"{"action":"type","target":{"by":"label","label":"Name"},"text":"$"}"#;
    assert_eq!(w.code(A, &ag, into).await, "ok");
    assert!(w.fake.reads_next.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn given_a_phone_still_behind_should_wait_for_the_old_text_to_go() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Name", 100.0)]);
    w.fake.nodes.lock().unwrap()[0].kind = "text-field".into();
    // Before typing, after it, and after typing again, where one look fails.
    let looks = [
        Some("old"),
        Some("newold"),
        Some("newold"),
        None,
        Some("newold"),
        Some("new"),
    ];
    *w.fake.looks_next.lock().unwrap() = looks.map(|reads| reads.map(String::from)).into();
    let into = r#"{"action":"type","target":{"by":"label","label":"Name"},"text":"new"}"#;
    assert_eq!(w.code(A, &ag, into).await, "ok");
    assert!(w.fake.looks_next.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn given_text_that_may_have_submitted_should_not_be_typed_twice() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    for text in ["new\n", "new\t"] {
        w.fake.show(&[("Name", 100.0)]);
        {
            let field = &mut w.fake.nodes.lock().unwrap()[0];
            (field.kind, field.value) = ("text-field".into(), "old".into());
        }
        w.fake.inputs.lock().unwrap().clear();
        *w.fake.reads_next.lock().unwrap() = ["newold".into()].into();
        let target = serde_json::json!({ "by": "label", "label": "Name" });
        let into = serde_json::json!({ "action": "type", "target": target, "text": text });
        let error = w.run(A, &ag, &into.to_string()).await.unwrap_err();
        assert!(error.message.contains("still there"), "{text:?}: {error:?}");
        let inputs = w.fake.inputs.lock().unwrap();
        let selected = inputs
            .iter()
            .filter(|i| matches!(i, ScreenInput::SelectAll));
        let texts = inputs.iter().filter(|i| matches!(i, ScreenInput::Text(_)));
        assert_eq!((selected.count(), texts.count()), (1, 1), "{text:?}");
    }
}

#[test]
fn given_a_field_should_tell_old_text_beside_the_new_from_the_new_alone() {
    let keeps = outline::keeps_old;
    for (value, was, text) in [
        ("foxwas", "was", "fox"),
        ("wasfox", "was", "fox"),
        ("wfoxas", "was", "fox"),
        ("fowas", "was", "fox"),
        ("é é", " é", "é"),
        ("aa", "a", "a"),
    ] {
        assert!(keeps(value, was, text), "{value} {was} {text}");
    }
    for (value, was, text) in [
        ("fox", "was", "fox"),
        ("fox", "", "fox"),
        ("fox", "x", "fox"),
        ("was", "was", "fox"),
        ("", "was", "fox"),
        ("(555) 1234", "555", "555-1234"),
        ("éa", "é", "b"),
        ("•••••", "•••", "fo"),
    ] {
        assert!(!keeps(value, was, text), "{value} {was} {text}");
    }
}

#[test]
fn given_a_field_should_tell_lost_text_from_what_it_shows_differently() {
    let part = outline::holds_part;
    assert!(part("i1!", "it's -- \"Ok\" #1!"));
    assert!(part("t's here", "It's here"));
    for (value, text) in [
        ("HELLO", "hello"),
        ("(555) 1234", "555-1234"),
        ("•••• 3456", "1234567890123456"),
        ("the quick…", "the quick brown fox"),
        ("the", "teh"),
        ("before hello", "hello"),
        ("", "hello"),
        ("😀", "a 😀"),
    ] {
        assert!(!part(value, text), "{value} {text}");
    }
}

#[tokio::test(start_paused = true)]
async fn given_text_the_phone_refuses_or_loses_should_say_so_and_submit_nothing() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let submit = r#"{"action":"type","text":"x","submit":true}"#;
    let entered = || {
        let inputs = std::mem::take(&mut *w.fake.inputs.lock().unwrap());
        (inputs.iter()).any(|i| matches!(i, ScreenInput::Key { code, .. } if code == "Enter"))
    };
    assert_eq!(w.code(A, &ag, submit).await, "ok");
    assert!(entered());
    let failed = async |why: &str| {
        let error = w.run(A, &ag, submit).await.unwrap_err();
        assert_eq!(error.code, "SIM_FAILED");
        assert!(error.message.contains(why), "{error:?}");
        assert!(!entered(), "{why}");
    };
    *w.fake.refuses_text.lock().unwrap() = Some("no clipboard".into());
    failed("no clipboard").await;
    w.fake.loses_text.store(true, Ordering::SeqCst);
    failed("connection to it was lost").await;
    // Nor when the field stays as it was.
    w.fake.loses_text.store(false, Ordering::SeqCst);
    *w.fake.refuses_text.lock().unwrap() = None;
    w.fake.deaf.store(true, Ordering::SeqCst);
    w.fake.show(&[("Name", 100.0)]);
    w.fake.nodes.lock().unwrap()[0].kind = "text-field".into();
    let into =
        r#"{"action":"type","target":{"by":"label","label":"Name"},"text":"x","submit":true}"#;
    assert_eq!(w.code(A, &ag, into).await, "SIM_FAILED");
    assert!(!entered());
}

#[tokio::test(start_paused = true)]
async fn given_a_long_scroll_should_begin_no_drag_near_an_edge() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    for (direction, drags) in [("up", 2), ("down", 2), ("left", 1)] {
        w.fake.inputs.lock().unwrap().clear();
        let scroll = format!(r#"{{"action":"scroll","direction":"{direction}","amount":0.8}}"#);
        assert_eq!(w.code(A, &ag, &scroll).await, "ok");
        let touches = w.fake.touches();
        let at = |wanted| touches.iter().filter(move |t| t.0 == wanted).map(|t| t.1);
        let (begins, ends) = (at(SimTouchPhase::Begin), at(SimTouchPhase::End));
        let moved: f64 = begins
            .clone()
            .zip(ends)
            .map(|(from, to)| (to.0 - from.0).hypot(to.1 - from.1))
            .sum();
        assert_eq!(begins.clone().count(), drags, "{direction}");
        assert!((moved - 0.8).abs() < 1e-9, "{direction}: {moved}");
        assert!(begins.clone().all(|(_, y)| (0.25..=0.75).contains(&y)));
    }
}

#[tokio::test]
async fn given_a_turn_should_swap_the_screen_and_tell_how_to_show_the_picture() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let frames = device.subscribe_frames();
    w.fake.picture("upright");
    assert_eq!(frames.borrow().as_ref().unwrap().rotation, 0);
    let turned = w.open(A, &ag, r#"{"action":"rotate"}"#).await;
    let screen = turned.screen.unwrap();
    assert_eq!((screen.width, screen.height), (800.0, 400.0));
    assert_eq!(screen.orientation, SimOrientation::LandscapeLeft);
    w.fake.picture("turned");
    let frame = frames.borrow().clone().unwrap();
    assert_eq!((frame.seq, frame.rotation), (2, 90));
    device.detach(&viewer);
    // Nobody watches: no picture is kept to be stale later.
    w.fake.picture("unseen");
    assert!(frames.borrow().is_none());
}

#[tokio::test]
async fn given_pane_sizes_should_send_pictures_for_the_largest() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let (device, one) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach(A, &sim.sim_id).await.unwrap();
    let video = || *w.fake.video.lock().unwrap();
    device.resize(&one, 200, 433);
    device.resize(&two, 400, 866);
    assert_eq!(video(), Some(1000));
    device.detach(&two);
    assert_eq!(video(), Some(600));
    device.resize(&one, u32::MAX, u32::MAX);
    assert_eq!(video(), Some(1200));
}

#[tokio::test]
async fn given_unsafe_names_addresses_and_paths_should_refuse_them() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    for (json, code) in [
        (r#"{"action":"launch","app_id":"--console"}"#, "SIM_BAD_APP"),
        (r#"{"action":"terminate","app_id":"a b"}"#, "SIM_BAD_APP"),
        (r#"{"action":"open_url","url":"-x"}"#, "SIM_BAD_URL"),
        (r#"{"action":"open_url","url":"myapp://item/1"}"#, "ok"),
        (r#"{"action":"install","path":"App.app"}"#, "SIM_BAD_PATH"),
        (
            r#"{"action":"install","path":"/no/App.app"}"#,
            "SIM_BAD_PATH",
        ),
        (
            r#"{"action":"permission","app":"a b","permission":"camera","decision":"grant"}"#,
            "SIM_BAD_APP",
        ),
        (
            r#"{"action":"push","app":"-x","payload":"{\"aps\":{}}"}"#,
            "SIM_BAD_APP",
        ),
        (
            r#"{"action":"push","app":"com.x","payload":"{}"}"#,
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"push","app":"com.x","payload":"hi"}"#,
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"location","at":{"latitude":91,"longitude":0}}"#,
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"location","at":{"latitude":0,"longitude":-181}}"#,
            "INVALID_ARGUMENT",
        ),
        (r#"{"action":"press","key":"Hyper"}"#, "SIM_NO_KEY"),
        (r#"{"action":"button","button":"back"}"#, "SIM_NO_BUTTON"),
        (r#"{"action":"frame_ack","seq":1}"#, "ATTACH_REQUIRED"),
    ] {
        assert_eq!(w.code(A, &ag, json).await, code, "{json}");
    }
}

// --- Who may do what to whose ---

#[tokio::test]
async fn given_another_projects_agent_id_should_not_pass_as_that_agent() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    // The same id, from another project: an id is only what the caller says.
    for asker in [B, PEER] {
        assert_eq!(w.code(asker, &agent("ag-1"), OPEN).await, "SIM_IN_USE");
        assert_eq!(w.code(asker, &agent("ag-1"), TAP).await, "SIM_NOT_OPEN");
        let tap = format!(
            r#"{{"action":"tap","target":{{"by":"point","x":1,"y":2}},"sim_id":"{}"}}"#,
            sim.sim_id
        );
        assert_eq!(w.code(asker, &agent("ag-1"), &tap).await, "SIM_IN_USE");
    }
    assert!(w.fake.touches().is_empty());
    // A peer may name only an agent this daemon runs in the project it was let into.
    let named = |home, asker| Caller::agent("ag-1".into(), home, asker).map_err(|e| e.code);
    assert!(named(Some("/b"), PEER).is_ok());
    assert_eq!(named(Some("/a"), PEER).err(), Some("SIM_NOT_YOUR_AGENT"));
    assert_eq!(named(None, PEER).err(), Some("SIM_NOT_YOUR_AGENT"));
    assert!(matches!(
        named(None, B),
        Ok(Caller::Agent { live: false, .. })
    ));
}

#[tokio::test]
async fn given_a_peer_should_do_nothing_to_another_projects_simulator() {
    let w = world(&[]);
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    let on_it = |rest: &str| format!(r#"{{{rest},"sim_id":"{}"}}"#, sim.sim_id);
    let ops = [
        r#""action":"snapshot""#,
        r#""action":"screenshot""#,
        r#""action":"picture""#,
        r#""action":"location","at":{"latitude":1,"longitude":2}"#,
        r#""action":"text_size","size":"large""#,
        r#""action":"permission","app":"com.x","permission":"camera","decision":"grant""#,
        r#""action":"push","app":"com.x","payload":"{\"aps\":{}}""#,
        r#""action":"button","button":"shake""#,
        r#""action":"pick","x":0.5,"y":0.5"#,
        r#""action":"logs""#,
        r#""action":"apps""#,
        r#""action":"wait","text":"x""#,
        r#""action":"record","on":true"#,
        r#""action":"record","on":false"#,
        r#""action":"press","key":"Enter""#,
        r#""action":"control","driver":"human""#,
        r#""action":"close""#,
        r#""action":"shutdown""#,
    ];
    for rest in ops {
        let code = w.code(PEER, &Caller::Person, &on_it(rest)).await;
        assert_eq!(code, "SIM_IN_USE", "{rest}");
    }
    assert_eq!(w.code(PEER, &Caller::Person, OPEN).await, "SIM_IN_USE");
    assert!(w.fake.is_on("made-0"));
    assert!(w.sims.all()[0].info().claim.is_some());
    // This machine's own person may, from any project.
    let close = on_it(r#""action":"close""#);
    assert_eq!(w.code(B, &Caller::Person, &close).await, "ok");
    let off = on_it(r#""action":"shutdown""#);
    assert_eq!(w.code(B, &Caller::Person, &off).await, "ok");
}

#[tokio::test]
async fn given_a_refused_or_closed_peer_should_not_learn_who_has_it() {
    let w = world(&[]);
    w.sims.own(None).await.unwrap();
    let id = w.sims.all()[0].id.clone();
    let (_, peers) = w.sims.attach(PEER, &id).await.unwrap();
    let (_, own) = w.sims.attach(B, &id).await.unwrap();
    w.open(A, &agent("ag-1"), OPEN).await;
    let refused = w.run(PEER, &agent("ag-2"), OPEN).await.unwrap_err();
    let attach = w.sims.attach(PEER, &id).await.err().unwrap();
    for message in [refused.message, attach.message, peers.why().1] {
        assert!(
            !message.contains("ag-1") && !message.contains("/a"),
            "{message}"
        );
    }
    // On this machine it helps to know.
    assert!(own.why().1.contains("/a"));
    let refused = w.run(B, &agent("ag-2"), OPEN).await.unwrap_err();
    assert!(refused.message.contains("ag-1"));
}

#[tokio::test]
async fn given_the_persons_simulator_should_hide_it_from_a_peer_unless_its_project_has_it() {
    let w = world(&[("Mine", true)]);
    w.sims.own(None).await.unwrap();
    let listed = async |asker| match w.run(asker, &Caller::Person, r#"{"action":"list"}"#).await {
        Ok(Response::SimList { sims, .. }) => sims.into_iter().map(|s| s.name).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(listed(B).await.len(), 2);
    assert_eq!(listed(PEER).await, ["made-1"]);
    let look = r#"{"action":"screenshot","sim_id":"ios:Mine"}"#;
    let open = r#"{"action":"open","sim":"Mine"}"#;
    assert_eq!(w.code(PEER, &Caller::Person, look).await, "SIM_NOT_FOUND");
    assert_eq!(w.code(PEER, &agent("ag-2"), open).await, "SIM_NOT_FOUND");
    let code = |result: SimResult<SimInfo>| result.err().map(|e| e.code);
    assert_eq!(
        code(w.sims.peek(PEER, "ios:Mine").await),
        Some("SIM_NOT_FOUND")
    );
    assert!(w.sims.attach(PEER, "ios:Mine").await.is_err());
    // An agent of its project opened it, on this machine.
    w.open(B, &agent("ag-2"), open).await;
    assert_eq!(listed(PEER).await.len(), 2);
    let (_, viewer) = w.sims.attach(PEER, "ios:Mine").await.unwrap();
    assert_eq!(w.code(PEER, &Caller::Person, look).await, "ok");
    // Once it lets go, the peer's pane ends too.
    assert_eq!(
        w.code(B, &agent("ag-2"), r#"{"action":"close"}"#).await,
        "ok"
    );
    assert!(*viewer.closed().borrow());
    assert_eq!(listed(PEER).await, ["made-1"]);
}

fn key(action: SimKeyAction, code: &str) -> SimInputEvent {
    SimInputEvent::Key {
        action,
        code: code.into(),
    }
}

#[tokio::test]
async fn given_what_a_viewer_has_down_should_lift_it_when_it_stops_driving() {
    use SimKeyAction::{Down, Up};
    let ends = ["it leaves", "an agent gets control", "another viewer types"];
    for end in ends {
        let w = world(&[]);
        let ag = agent("ag-1");
        let sim = w.open(A, &ag, OPEN).await;
        let (device, one) = w.sims.attach(A, &sim.sim_id).await.unwrap();
        let (_, two) = w.sims.attach(A, &sim.sim_id).await.unwrap();
        for event in [
            key(Down, "ShiftLeft"),
            key(Down, "KeyA"),
            // It repeats while it is down.
            key(Down, "KeyA"),
            key(Down, "KeyB"),
            key(Up, "KeyB"),
            touch(SimTouchPhase::Begin),
        ] {
            device.input(&one, event).unwrap();
        }
        let sent = || std::mem::take(&mut *w.fake.inputs.lock().unwrap());
        assert_eq!(sent().len(), 6);
        let up = |code: &str| ScreenInput::Key {
            action: Up,
            code: code.into(),
        };
        let mut lifted = vec![
            ScreenInput::Touch {
                phase: SimTouchPhase::End,
                at: (0.5, 0.25),
                second: None,
            },
            up("KeyA"),
            up("ShiftLeft"),
        ];
        let driver = match end {
            "it leaves" => {
                device.detach(&one);
                SimDriver::Human
            }
            "an agent gets control" => {
                device.set_driver(SimDriver::Agent).unwrap();
                SimDriver::Agent
            }
            _ => {
                device.input(&two, key(Down, "KeyC")).unwrap();
                lifted.push(ScreenInput::Key {
                    action: Down,
                    code: "KeyC".into(),
                });
                SimDriver::Human
            }
        };
        assert_eq!(sent(), lifted, "{end}");
        if end == "it leaves" {
            continue;
        }
        // The rest of what was lifted comes late: it takes no control and lifts no other's.
        for event in [
            touch(SimTouchPhase::Move),
            touch(SimTouchPhase::End),
            key(Up, "KeyA"),
            key(Up, "ShiftLeft"),
        ] {
            device.input(&one, event).unwrap();
        }
        assert_eq!(sent(), [], "{end}");
        assert_eq!(device.info().driver, driver);
        // What it does anew works.
        device.input(&one, key(Down, "KeyA")).unwrap();
        assert_eq!(device.info().driver, SimDriver::Human);
        assert!(!sent().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_right_lost_during_a_read_should_answer_nothing_of_it() {
    let reads = [
        SNAPSHOT,
        r#"{"action":"screenshot","path":"PATH"}"#,
        r#"{"action":"apps"}"#,
        r#"{"action":"logs"}"#,
        r#"{"action":"wait","text":"Email"}"#,
        r#"{"action":"pick","x":0.5,"y":0.15}"#,
    ];
    let half = Duration::from_millis(150);
    for json in reads {
        let w = world(&[]);
        let shot = w.dir.path().join("shot.png");
        // As JSON writes it: a Windows path is full of escapes.
        let path = serde_json::to_string(&shot).unwrap();
        let json = json.replace("\"PATH\"", &path);
        let ag = agent("ag-1");
        let sim = w.open(A, &ag, OPEN).await;
        w.fake.show(&[("Email", 100.0)]);
        w.fake.look_ms.store(300, Ordering::SeqCst);
        // An agent whose claim ends meanwhile.
        let (read, ()) = tokio::join!(w.code(A, &ag, &json), async {
            tokio::time::sleep(half).await;
            w.sims.get(&sim.sim_id).unwrap().release(|_, _| true);
        });
        assert_eq!(read, "SIM_NOT_OPEN", "{json}");
        assert!(!shot.exists());
        // Another machine's person, when another project claims it meanwhile.
        let project = w.dir.path().to_string_lossy().into_owned();
        let peer = Asker {
            project: &project,
            peer: true,
        };
        let named = json.replacen('{', &format!(r#"{{"sim_id":"{}","#, sim.sim_id), 1);
        let (read, ()) = tokio::join!(w.code(peer, &Caller::Person, &named), async {
            tokio::time::sleep(half).await;
            w.open(A, &ag, r#"{"action":"open","wait":false}"#).await;
        });
        assert_eq!(read, "SIM_IN_USE", "{json}");
        assert!(!shot.exists());
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_person_taking_over_while_an_agent_looks_should_touch_and_type_nothing() {
    let into = r#"{"action":"type","target":{"by":"label","label":"Email"},"text":"hi"}"#;
    let tap = r#"{"action":"tap","target":{"by":"label","label":"Email"}}"#;
    let press = r#"{"action":"press","key":"Enter"}"#;
    for json in [tap, into, press, TAP] {
        for ends in [false, true] {
            let w = world(&[]);
            let ag = agent("ag-1");
            let sim = w.open(A, &ag, OPEN).await;
            w.fake.show(&[("Email", 100.0)]);
            w.fake.look_ms.store(1000, Ordering::SeqCst);
            let (device, viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
            // The snapshot holds the screen, so even what needs no look waits its turn.
            let (looked, acted, ()) =
                tokio::join!(w.code(A, &ag, SNAPSHOT), w.code(A, &ag, json), async {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    if ends {
                        device.release(|_, _| true);
                    } else {
                        device.set_driver(SimDriver::Human).unwrap();
                    }
                });
            let refused = match ends {
                true => ("SIM_NOT_OPEN", "SIM_NOT_OPEN"),
                false => ("ok", "SIM_HUMAN_DRIVING"),
            };
            assert_eq!((looked, acted), refused, "{json}");
            assert!(w.fake.inputs.lock().unwrap().is_empty(), "{json}");
            assert!(w.fake.typed.lock().unwrap().is_empty(), "{json}");
            device.detach(&viewer);
        }
        // And in the middle of its own look.
        if json == tap || json == into {
            let w = world(&[]);
            let ag = agent("ag-1");
            let sim = w.open(A, &ag, OPEN).await;
            w.fake.show(&[("Email", 100.0)]);
            w.fake.look_ms.store(1000, Ordering::SeqCst);
            let (device, _viewer) = w.sims.attach(A, &sim.sim_id).await.unwrap();
            let (acted, ()) = tokio::join!(w.code(A, &ag, json), async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                device.set_driver(SimDriver::Human).unwrap();
            });
            assert_eq!(acted, "SIM_HUMAN_DRIVING", "{json}");
            assert!(w.fake.inputs.lock().unwrap().is_empty(), "{json}");
            assert!(w.fake.typed.lock().unwrap().is_empty(), "{json}");
        }
    }
}

// --- Files ---

#[tokio::test]
async fn given_a_file_address_should_open_it_only_for_this_machine() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(B, &ag, OPEN).await;
    let sim_id = w.sims.all()[0].id.clone();
    let viewer = Caller::Viewer(w.sims.attach(PEER, &sim_id).await.unwrap().1);
    for (asker, caller, url, code) in [
        (B, &ag, "file:///etc/hosts", "ok"),
        (PEER, &ag, "file:///etc/hosts", "SIM_BAD_URL"),
        (PEER, &viewer, "FiLe:/etc/hosts", "SIM_BAD_URL"),
        (PEER, &ag, "https://example.com/file:x", "ok"),
    ] {
        let open = serde_json::json!({ "action": "open_url", "url": url, "sim_id": sim_id });
        assert_eq!(
            w.code(asker, caller, &open.to_string()).await,
            code,
            "{url}"
        );
    }
}

fn shot(path: &Path) -> String {
    serde_json::json!({ "action": "screenshot", "path": path }).to_string()
}

#[tokio::test]
async fn given_a_file_that_exists_should_never_replace_it() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let taken = w.dir.path().join("taken.png");
    std::fs::write(&taken, "mine").unwrap();
    assert_eq!(w.code(A, &ag, &shot(&taken)).await, "SIM_FILE_EXISTS");
    let nowhere = w.dir.path().join("no/folder/x.png");
    assert_eq!(w.code(A, &ag, &shot(&nowhere)).await, "SIM_BAD_PATH");
    assert!(!w.dir.path().join("no").exists());
    let free = w.dir.path().join("free.png");
    assert_eq!(w.code(A, &ag, &shot(&free)).await, "ok");
    assert_eq!(std::fs::read(&free).unwrap(), b"png");
    // One that appears while it records is kept, and so is the recording.
    let movie = w.dir.path().join("movie.mp4");
    let record = serde_json::json!({ "action": "record", "on": true, "path": movie }).to_string();
    assert_eq!(w.code(A, &ag, &record).await, "ok");
    std::fs::write(&movie, "mine").unwrap();
    let stop = r#"{"action":"record","on":false}"#;
    let error = w.run(A, &ag, stop).await.unwrap_err();
    assert_eq!(error.code, "SIM_FILE_EXISTS");
    let left = error.message.rsplit("left at ").next().unwrap();
    assert_eq!(std::fs::read(left).unwrap(), b"mp4");
    for file in [&taken, &movie] {
        assert_eq!(std::fs::read(file).unwrap(), b"mine");
    }
}

#[tokio::test]
async fn given_a_recording_that_does_not_end_well_should_keep_what_there_is() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    let record = r#"{"action":"record","on":true}"#;
    assert_eq!(w.code(A, &ag, record).await, "ok");
    w.fake.cannot_finish.store(true, Ordering::SeqCst);
    let stop = r#"{"action":"record","on":false}"#;
    let error = w.run(A, &ag, stop).await.unwrap_err();
    assert_eq!(error.code, "SIM_FAILED");
    let left = error.message.rsplit("left at ").next().unwrap();
    assert_eq!(std::fs::read(left).unwrap(), b"mp4");
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_peers_path_should_stay_inside_its_project_wherever_links_lead() {
    let w = world(&[]);
    let (root, outside) = (w.dir.path().join("project"), w.dir.path().join("outside"));
    std::fs::create_dir_all(root.join("App.app")).unwrap();
    std::fs::create_dir_all(outside.join("App.app")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    std::os::unix::fs::symlink(outside.join("new.png"), root.join("dangling.png")).unwrap();
    let root_name = root.to_string_lossy().into_owned();
    let peer = Asker {
        project: &root_name,
        peer: true,
    };
    let ag = agent("ag-1");
    w.open(peer, &ag, OPEN).await;
    let install = |path: std::path::PathBuf| {
        serde_json::json!({ "action": "install", "path": path }).to_string()
    };
    for (json, code) in [
        (shot(&root.join("in.png")), "ok"),
        (shot(&outside.join("out.png")), "SIM_BAD_PATH"),
        (shot(&root.join("../outside/out.png")), "SIM_BAD_PATH"),
        (shot(&root.join("link/out.png")), "SIM_BAD_PATH"),
        (shot(&root.join("dangling.png")), "SIM_FILE_EXISTS"),
        (install(root.join("App.app")), "ok"),
        (install(outside.join("App.app")), "SIM_BAD_PATH"),
        (install(root.join("link/App.app")), "SIM_BAD_PATH"),
        (install(outside.join("nothing")), "SIM_BAD_PATH"),
    ] {
        assert_eq!(w.code(peer, &ag, &json).await, code, "{json}");
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
}

#[tokio::test(start_paused = true)]
async fn given_a_forgotten_recording_should_end_when_idle_or_too_long() {
    let w = world(&[("Mine", true)]);
    let record = r#"{"action":"record","on":true,"sim_id":"ios:Mine"}"#;
    let finished = || w.fake.finished.load(Ordering::SeqCst);
    let open = r#"{"action":"open","sim":"Mine"}"#;
    // The person's own, without a claim: it stays on, its recording does not.
    w.open(A, &Caller::Person, open).await;
    assert_eq!(w.code(A, &Caller::Person, record).await, "ok");
    w.sims.upkeep(|_| true).await;
    assert_eq!(finished(), 0);
    tokio::time::advance(REST_AFTER).await;
    w.sims.upkeep(|_| true).await;
    tokio::task::yield_now().await;
    assert_eq!(finished(), 1);
    assert!(w.fake.is_on("Mine"));
    // In use all along, but far too long.
    let ag = agent("ag-1");
    w.open(A, &ag, open).await;
    assert_eq!(w.code(A, &ag, record).await, "ok");
    let mut left = LONGEST_RECORDING;
    let step = Duration::from_secs(300);
    while left > Duration::ZERO {
        assert_eq!(finished(), 1);
        assert_eq!(w.code(A, &ag, SNAPSHOT).await, "ok");
        tokio::time::advance(step).await;
        left = left.saturating_sub(step);
        w.sims.upkeep(|_| true).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(finished(), 2);
    assert!(!w.sims.get("ios:Mine").unwrap().info().recording);
}

#[tokio::test(start_paused = true)]
async fn given_a_persons_recording_should_be_saved_before_the_idle_simulator_goes_off() {
    let w = world(&[]);
    let sim = w.open(A, &Caller::Person, OPEN).await;
    let movie = w.dir.path().join("movie.mp4");
    let record = serde_json::json!({
        "action": "record", "on": true, "sim_id": sim.sim_id, "path": movie,
    });
    assert_eq!(w.code(A, &Caller::Person, &record.to_string()).await, "ok");
    w.fake.finish_ms.store(5000, Ordering::SeqCst);
    tokio::time::advance(REST_AFTER).await;
    let ((), ()) = tokio::join!(w.sims.upkeep(|_| true), async {
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(w.fake.is_on("made-0"));
    });
    assert!(movie.exists() && !w.fake.is_on("made-0"));
}

#[tokio::test]
async fn given_another_projects_claim_should_end_a_recording_begun_before_it() {
    let w = world(&[]);
    w.open(B, &Caller::Person, OPEN).await;
    let id = w.sims.all()[0].id.clone();
    let record = format!(r#"{{"action":"record","on":true,"sim_id":"{id}"}}"#);
    let (one, two) = tokio::join!(
        w.code(B, &Caller::Person, &record),
        w.code(B, &Caller::Person, &record)
    );
    assert_eq!((one, two), ("ok", "SIM_RECORDING"));
    let sim = w.open(A, &agent("ag-1"), OPEN).await;
    assert!(!sim.recording);
    tokio::task::yield_now().await;
    assert_eq!(w.fake.finished.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn given_a_simulator_that_does_not_exist_should_say_not_found_to_attach_and_every_op() {
    let w = world(&[("Mine", true)]);
    w.open(A, &agent("ag-1"), OPEN).await;
    let ops = [
        r#""action":"open","sim":"ID""#,
        r#""action":"close""#,
        r#""action":"shutdown""#,
        r#""action":"snapshot""#,
        r#""action":"tap","target":{"by":"point","x":1,"y":2}"#,
        r#""action":"type","text":"a""#,
        r#""action":"swipe","from":{"x":1,"y":2},"to":{"x":1,"y":9}"#,
        r#""action":"scroll","direction":"down""#,
        r#""action":"press","key":"Enter""#,
        r#""action":"button","button":"home""#,
        r#""action":"rotate""#,
        r#""action":"appearance","appearance":"dark""#,
        r#""action":"screenshot""#,
        r#""action":"picture""#,
        r#""action":"location","at":{"latitude":1,"longitude":2}"#,
        r#""action":"text_size","size":"large""#,
        r#""action":"permission","app":"com.x","permission":"camera","decision":"grant""#,
        r#""action":"push","app":"com.x","payload":"{\"aps\":{}}""#,
        r#""action":"button","button":"shake""#,
        r#""action":"pick","x":0.5,"y":0.5"#,
        r#""action":"record","on":true"#,
        r#""action":"install","path":"/b/App.app""#,
        r#""action":"apps""#,
        r#""action":"launch","app_id":"com.x""#,
        r#""action":"terminate","app_id":"com.x""#,
        r#""action":"open_url","url":"https://example.com""#,
        r#""action":"logs""#,
        r#""action":"wait","text":"x""#,
        r#""action":"control","driver":"human""#,
    ];
    let on = |rest: &str, id: &str| match rest.contains(r#""sim""#) {
        true => format!("{{{}}}", rest.replace("ID", id)),
        false => format!(r#"{{{rest},"sim_id":"{id}"}}"#),
    };
    for asker in [B, PEER] {
        for caller in [&Caller::Person, &agent("ag-2")] {
            for rest in ops {
                let code = w.code(asker, caller, &on(rest, "ios:Nope")).await;
                assert_eq!(code, "SIM_NOT_FOUND", "{rest}");
            }
        }
        let refused = w.sims.attach(asker, "ios:Nope").await.err().unwrap();
        assert_eq!(refused.code, "SIM_NOT_FOUND");
    }
    // Only a pane's stream takes these, and it is attached to one: no simulator is looked for.
    let panes = [
        r#""action":"input","event":{"kind":"text","text":"a"}"#,
        r#""action":"resize","width":600,"height":1300"#,
        r#""action":"frame_ack","seq":4"#,
    ];
    for rest in panes {
        for id in ["ios:Nope", "ios:Mine"] {
            let code = w.code(PEER, &Caller::Person, &on(rest, id)).await;
            assert_eq!(code, "ATTACH_REQUIRED", "{rest}");
        }
    }
    // A peer cannot tell one it may not know of from one that is not there.
    for rest in ops {
        let hidden = w.run(PEER, &Caller::Person, &on(rest, "ios:Mine")).await;
        let absent = w.run(PEER, &Caller::Person, &on(rest, "ios:Nope")).await;
        let (hidden, absent) = (hidden.unwrap_err(), absent.unwrap_err());
        assert_eq!(
            (hidden.code, hidden.message),
            (absent.code, absent.message),
            "{rest}"
        );
    }
    let hidden = w.sims.attach(PEER, "ios:Mine").await.err().unwrap();
    let absent = w.sims.attach(PEER, "ios:Nope").await.err().unwrap();
    assert_eq!((hidden.code, hidden.message), (absent.code, absent.message));
}

/// Clients read the codes where the wire types are, so that list is the whole one.
#[test]
fn given_every_code_the_engine_answers_should_be_listed_with_the_wire_types_and_in_the_docs() {
    fn codes(text: &str, quote: char) -> std::collections::BTreeSet<String> {
        text.split(quote)
            .filter(|word| {
                word.strip_prefix("SIM_").is_some_and(|rest| {
                    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_uppercase() || c == '_')
                })
            })
            .map(str::to_owned)
            .collect()
    }
    fn sources(dir: &std::path::Path, into: &mut String) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, into);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                into.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
    }
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut engine = String::new();
    sources(&here.join("src"), &mut engine);
    let answered = codes(&engine, '"');
    assert!(answered.len() > 20, "{answered:?}");
    for list in [
        "../pu-core/src/protocol/sim.rs",
        "../../docs/reference/ipc-api.md",
    ] {
        let listed = std::fs::read_to_string(here.join(list)).unwrap();
        assert_eq!(codes(&listed, '`'), answered, "{list}");
    }
}

#[tokio::test]
async fn given_simulators_that_cannot_be_listed_should_not_call_one_deleted() {
    let w = world(&[("Mine", true)]);
    w.fake.cannot_list.store(true, Ordering::SeqCst);
    // A daemon that just started knows none yet.
    let refused = w.sims.attach(B, "ios:Mine").await.err().unwrap();
    assert_eq!(refused.code, "SIM_UNAVAILABLE");
    assert!(refused.message.contains("took too long"));
    assert!(w.sims.peek(B, "ios:Mine").await.is_err());
    assert_eq!(
        w.sims.peek(B, "S1").await.unwrap_err().code,
        "SIM_NOT_FOUND"
    );
    w.fake.cannot_list.store(false, Ordering::SeqCst);
    assert!(w.sims.attach(B, "ios:Mine").await.is_ok());
    // One it knows stays known.
    w.fake.cannot_list.store(true, Ordering::SeqCst);
    assert!(w.sims.attach(B, "ios:Mine").await.is_ok());
}

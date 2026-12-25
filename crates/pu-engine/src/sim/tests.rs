//! The rules, against fake engines.

use std::sync::atomic::Ordering;
use std::time::Duration;

use pu_core::protocol::{SimClosedReason, SimInputEvent};

use super::device::CLAIM_IDLE;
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
    assert_eq!(w.fake.machines.lock().unwrap().len(), 2);
    // Another daemon run finds the same one.
    let again = w.fake.manager(w.dir.path()).own(None).await.unwrap();
    assert_eq!(again.id, sim.sim_id);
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
    let (device, viewer) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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
async fn given_a_restarted_daemon_should_still_turn_off_what_it_had_started() {
    let w = world(&[]);
    w.open(A, &agent("ag-1"), OPEN).await;
    w.sims.shutdown().await;
    assert!(w.fake.is_on("made-0"));
    let next = w.fake.manager(w.dir.path());
    next.refresh().await;
    tokio::time::advance(REST_AFTER).await;
    next.upkeep(|_| true).await;
    assert!(!w.fake.is_on("made-0"));
}

#[tokio::test]
async fn given_a_person_driving_should_refuse_agents_acts_until_the_last_pane_goes() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let human = r#"{"action":"control","driver":"human"}"#;
    assert_eq!(w.code(A, &ag, human).await, "SIM_NO_VIEWER");
    let (device, one) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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
    let (device, viewer) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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

#[tokio::test]
async fn given_another_projects_agent_should_end_and_refuse_panes_elsewhere() {
    let w = world(&[]);
    w.sims.own(None).await.unwrap();
    let id = w.sims.all()[0].id.clone();
    let (device, theirs) = w.sims.attach("/b", &id).await.unwrap();
    device.set_driver(SimDriver::Human).unwrap();
    // Not from under the hands of a person in another project.
    assert_eq!(w.code(A, &agent("ag-1"), OPEN).await, "SIM_HUMAN_DRIVING");
    device.set_driver(SimDriver::Agent).unwrap();
    let mut closed = theirs.closed();
    w.open(A, &agent("ag-1"), OPEN).await;
    assert!(*closed.borrow_and_update());
    assert_eq!(theirs.why().0, SimClosedReason::InUse);
    assert_eq!(w.sims.peek(B, &id).await.unwrap_err().code, "SIM_IN_USE");
    assert!(w.sims.attach("/b", &id).await.is_err());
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

#[tokio::test]
async fn given_text_should_type_into_the_target_then_submit() {
    let w = world(&[]);
    let ag = agent("ag-1");
    w.open(A, &ag, OPEN).await;
    w.fake.show(&[("Email", 100.0)]);
    let into = r#"{"action":"type","target":{"by":"label","label":"Email"},"text":"--udid x","submit":true}"#;
    assert_eq!(w.code(A, &ag, into).await, "ok");
    let typed = w.fake.typed.lock().unwrap().clone();
    assert_eq!(typed, [(Some("@e1".into()), "--udid x".into())]);
    let inputs = w.fake.inputs.lock().unwrap().clone();
    let enter = |action| ScreenInput::Key {
        action,
        code: "Enter".into(),
    };
    assert_eq!(inputs, [enter(SimKeyAction::Down), enter(SimKeyAction::Up)]);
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

#[tokio::test]
async fn given_no_wait_should_answer_at_once_and_show_progress_to_a_pane() {
    let w = world(&[]);
    let open = r#"{"action":"open","wait":false}"#;
    let sim = w.open(A, &Caller::Person, open).await;
    assert_eq!(sim.claim, None);
    let (device, viewer) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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
    let (_, viewer) = w.sims.attach("/a", "ios:Mine").await.unwrap();
    w.fake.machines.lock().unwrap().clear();
    w.sims.refresh().await;
    assert!(*viewer.closed().borrow());
    assert_eq!(viewer.why().0, SimClosedReason::Removed);
    assert!(w.sims.attach("/a", "ios:Mine").await.is_err());
}

#[tokio::test]
async fn given_a_turn_should_swap_the_screen_and_tell_how_to_show_the_picture() {
    let w = world(&[]);
    let ag = agent("ag-1");
    let sim = w.open(A, &ag, OPEN).await;
    let (device, viewer) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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
    let (device, one) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
    let (_, two) = w.sims.attach("/a", &sim.sim_id).await.unwrap();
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
        (r#"{"action":"press","key":"Hyper"}"#, "SIM_NO_KEY"),
        (r#"{"action":"button","button":"back"}"#, "SIM_NO_BUTTON"),
        (r#"{"action":"frame_ack","seq":1}"#, "ATTACH_REQUIRED"),
    ] {
        assert_eq!(w.code(A, &ag, json).await, code, "{json}");
    }
}

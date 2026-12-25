//! `pu sim` against real simulators: the real `pu` and `pu-engine`, on a socket and in a
//! home of their own, and a pane that watches and drives beside them.
//!
//! Both are ignored: they need a phone simulator, minutes, and gigabytes of disk.
//!
//! - iOS, on a Mac with Xcode. Makes a simulator and deletes it, and downloads the engines:
//!   `cargo test -p pu-cli --test sim_e2e ios -- --ignored --nocapture`
//! - Android, with an SDK that has an emulator and a phone image. CI runs it
//!   (`simulator.yml`): `PU_SIM_TEST_APK=<fixtures/sim-app/build.sh's> cargo test -p pu-cli
//!   --test sim_e2e android -- --ignored --nocapture`
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use pu_core::canon::CanonicalPath as _;
use pu_engine::{engine_state, test_isolation};
use serde_json::{Value, json};
use tempfile::TempDir;

const AGENT: &str = "ag-simtest";
const APP: &str = "com.purepoint.simtest";

/// A daemon of the test's own, with one project.
struct World {
    home: PathBuf,
    project: PathBuf,
    socket: PathBuf,
    daemon: Child,
    _dir: TempDir,
}

impl World {
    fn start() -> Self {
        // Short: a socket's path has to be.
        let dir = tempfile::Builder::new()
            .prefix("pusim")
            .tempdir_in("/tmp")
            .unwrap();
        let home = dir.path().canonical().unwrap();
        let project = home.join("project");
        std::fs::create_dir_all(home.join(".pu")).unwrap();
        std::fs::create_dir(&project).unwrap();
        let made = test_isolation::git()
            .args(["init", "-q"])
            .arg(&project)
            .status();
        assert!(made.unwrap().success());
        let engine = Path::new(env!("CARGO_BIN_EXE_pu")).with_file_name("pu-engine");
        assert!(engine.exists(), "run `cargo build -p pu-engine` first");
        let socket = home.join(".pu/daemon.sock");
        let log = std::fs::File::create(home.join("daemon.log")).unwrap();
        let daemon = test_isolation::program(engine, &home)
            .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
            .env("PU_MACHINE_KEY", "file")
            .env("PU_MESH_DISCOVERY", "off")
            .env("RUST_LOG", "info,pu_engine::sim=debug")
            .arg("--socket")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let world = Self {
            home,
            project,
            socket,
            daemon,
            _dir: dir,
        };
        let up = || UnixStream::connect(&world.socket).is_ok();
        eventually("the daemon", Duration::from_secs(30), up);
        world
    }

    fn try_pu(&self, args: &[&str]) -> Result<String, String> {
        self.try_pu_as(AGENT, args)
    }

    fn try_pu_as(&self, agent: &str, args: &[&str]) -> Result<String, String> {
        let start = Instant::now();
        let output = test_isolation::program(env!("CARGO_BIN_EXE_pu"), &self.home)
            .arg("--socket")
            .arg(&self.socket)
            .arg("sim")
            .args(args)
            .env("PU_AGENT_ID", agent)
            .env("PU_PROJECT_ROOT", &self.project)
            .current_dir(&self.project)
            .output()
            .unwrap();
        let took = start.elapsed().as_secs_f64();
        println!("[{took:6.2}s] pu sim {}", args.join(" "));
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success() {
            return Ok(said);
        }
        Err(format!("{said}{}", String::from_utf8_lossy(&output.stderr)))
    }

    #[track_caller]
    fn pu(&self, args: &[&str]) -> String {
        self.try_pu(args).unwrap_or_else(|error| {
            let screen = self.try_pu(&["snapshot"]);
            panic!("pu sim {args:?}: {error}\non the screen: {screen:?}")
        })
    }

    /// The code `pu sim` refuses with.
    #[track_caller]
    fn refusal(&self, args: &[&str]) -> String {
        self.refusal_as(AGENT, args)
    }

    #[track_caller]
    fn refusal_as(&self, agent: &str, args: &[&str]) -> String {
        let said = self.try_pu_as(agent, args).expect_err("it should refuse");
        let code = said.split(['[', ']']).nth(1);
        code.unwrap_or_else(|| panic!("no code in {said:?}")).into()
    }

    /// Waits for `text` in the outline, and returns the outline.
    #[track_caller]
    fn see(&self, text: &str) -> String {
        self.pu(&["wait", text, "--timeout", "30000"]);
        self.pu(&["snapshot"])
    }

    /// Waits until `text` is gone.
    #[track_caller]
    fn see_no(&self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let outline = self.pu(&["snapshot"]);
            if !outline.contains(text) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{text} is still there:\n{outline}"
            );
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let logs = engine_state::state_dir_for_socket(&self.socket).join("sim/android");
            let logs = std::fs::read_dir(logs).into_iter().flatten().flatten();
            for log in [self.home.join("daemon.log")]
                .into_iter()
                .chain(logs.map(|entry| entry.path()))
            {
                let said = std::fs::read_to_string(&log).unwrap_or_default();
                let lines: Vec<&str> = said.lines().collect();
                let tail = lines[lines.len().saturating_sub(60)..].join("\n");
                eprintln!("--- {} ---\n{tail}", log.display());
            }
        }
        let _ = self.try_pu(&["shutdown"]);
        let pid = self.daemon.id().to_string();
        let _ = std::process::Command::new("kill").arg(pid).status();
        for _ in 0..100 {
            if let Ok(Some(_)) = self.daemon.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

#[track_caller]
fn eventually(what: &str, patience: Duration, mut happens: impl FnMut() -> bool) {
    let deadline = Instant::now() + patience;
    while !happens() {
        assert!(Instant::now() < deadline, "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Default)]
struct Seen {
    frames: u64,
    bytes: usize,
    last: Value,
    /// The first frame that differed since this was cleared.
    changed: Option<Instant>,
    sim: Value,
    /// Why the stream ended, once it has.
    closed: String,
}

/// What an app's pane does: shows the newest frame, says so, and sends input.
struct Pane {
    to: UnixStream,
    project: String,
    seen: Arc<Mutex<Seen>>,
}

impl Pane {
    fn attach(world: &World, sim_id: &str) -> Self {
        let mut to = UnixStream::connect(&world.socket).unwrap();
        let project = world.project.to_string_lossy().into_owned();
        let attach = json!({"type": "sim_attach", "project_root": project, "sim_id": sim_id});
        writeln!(to, "{attach}").unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (reader, mut acks) = (to.try_clone().unwrap(), to.try_clone().unwrap());
        let (shared, root) = (seen.clone(), project.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                let said: Value = serde_json::from_str(&line).unwrap();
                let mut seen = shared.lock().unwrap();
                match said["type"].as_str() {
                    Some("sim_frame") => {
                        let op = json!({"action": "frame_ack", "seq": said["seq"]});
                        let ack = json!({"type": "sim", "project_root": root, "op": op});
                        let _ = writeln!(acks, "{ack}");
                        seen.frames += 1;
                        seen.bytes += said["data"].as_str().unwrap().len() * 3 / 4;
                        if said["data"] != seen.last["data"] {
                            seen.changed.get_or_insert_with(Instant::now);
                        }
                        seen.last = said;
                    }
                    Some("sim_state" | "sim_attached") => seen.sim = said["sim"].clone(),
                    Some("sim_closed") => {
                        seen.closed = said["reason"].as_str().unwrap().into();
                    }
                    Some("ok") => {}
                    _ => println!("the pane was told {said}"),
                }
            }
        });
        Self { to, project, seen }
    }

    fn op(&mut self, op: Value) {
        let request = json!({"type": "sim", "project_root": self.project, "op": op});
        writeln!(self.to, "{request}").unwrap();
    }

    fn input(&mut self, event: Value) {
        self.op(json!({"action": "input", "event": event}));
    }

    fn touch(&mut self, phase: &str, x: f64, y: f64) {
        self.input(json!({"kind": "touch", "phase": phase, "x": x, "y": y}));
    }

    fn tap(&mut self, x: f64, y: f64) {
        self.touch("begin", x, y);
        std::thread::sleep(Duration::from_millis(40));
        self.touch("end", x, y);
    }

    fn drag(&mut self, from: f64, to: f64) {
        self.touch("begin", 0.5, from);
        for step in 1..=12 {
            std::thread::sleep(Duration::from_millis(16));
            self.touch("move", 0.5, from + (to - from) * f64::from(step) / 12.0);
        }
        std::thread::sleep(Duration::from_millis(100));
        self.touch("end", 0.5, to);
    }

    fn frame(&self) -> Value {
        self.seen.lock().unwrap().last.clone()
    }

    /// From `act` to the first frame that differs.
    #[track_caller]
    fn until_it_changes(&mut self, act: impl FnOnce(&mut Self)) -> Duration {
        let seen = self.seen.clone();
        seen.lock().unwrap().changed = None;
        let start = Instant::now();
        act(self);
        let mut when = None;
        eventually("a changed frame", Duration::from_secs(20), || {
            when = seen.lock().unwrap().changed;
            when.is_some()
        });
        when.unwrap() - start
    }

    /// Waits until the picture has stood still, so the next change answers the next touch.
    fn settles(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.seen.lock().unwrap().changed = None;
            std::thread::sleep(Duration::from_millis(400));
            let still = self.seen.lock().unwrap().changed.is_none();
            if still || Instant::now() > deadline {
                return;
            }
        }
    }

    /// How long `places`, tapped in turn, take to show: the middle one, the slowest but
    /// for one in twenty, and each slow one with what came in meanwhile.
    fn times_taps(&mut self, count: usize, places: &[(f64, f64)]) {
        let mut times = Vec::new();
        for n in 0..count {
            self.settles();
            let before = self.seen.lock().unwrap().frames;
            let (x, y) = places[n % places.len()];
            let took = self.until_it_changes(|pane| pane.tap(x, y));
            if took > Duration::from_millis(300) {
                let frames = self.seen.lock().unwrap().frames - before;
                println!("slow tap {n} at {x},{y}: {took:?}, {frames} frames by then");
            }
            times.push(took);
        }
        times.sort();
        let (middle, p95) = (times[count / 2], times[(count * 95).div_ceil(100) - 1]);
        println!(
            "{count} taps to a changed frame: median {middle:?}, p95 {p95:?}, longest {:?}",
            times[count - 1]
        );
    }

    /// The first frame is a JPEG of the size asked for.
    #[track_caller]
    fn shows(&mut self) {
        self.op(json!({"action": "resize", "width": 400, "height": 800}));
        let seen = self.seen.clone();
        eventually(
            "a frame of the pane's size",
            Duration::from_secs(60),
            || {
                let height = seen.lock().unwrap().last["height"].as_u64();
                height.is_some_and(|height| height <= 800)
            },
        );
        let frame = self.frame();
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(frame["data"].as_str().unwrap())
            .unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]));
        assert!(frame["height"].as_u64() > frame["width"].as_u64());
    }

    fn report(&self) {
        let seen = self.seen.lock().unwrap();
        println!(
            "the pane got {} frames, {} KB each on average",
            seen.frames,
            seen.bytes / 1024 / seen.frames.max(1) as usize
        );
    }
}

/// Its reader has a copy of the connection, which this ends too.
impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.to.shutdown(std::net::Shutdown::Both);
    }
}

fn png_size(path: &Path) -> (u32, u32) {
    let png = std::fs::read(path).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (side(16), side(20))
}

/// The ref on the first line of `outline` with `text`.
#[track_caller]
fn element(outline: &str, text: &str) -> String {
    let line = outline.lines().find(|line| line.contains(text));
    let line = line.unwrap_or_else(|| panic!("no {text} in {outline}"));
    let element = line.split("ref=").nth(1).unwrap();
    element.trim_end_matches(']').to_string()
}

fn sim(world: &World) -> Value {
    let listed: Value = serde_json::from_str(&world.pu(&["list", "--json"])).unwrap();
    let sims = listed["sims"].as_array().unwrap();
    let ours = sims.iter().find(|sim| sim["made_by_purepoint"] == true);
    ours.expect("PurePoint's own").clone()
}

/// A test in parts. Each runs though an earlier one failed, so one run reports every problem:
/// a run on CI takes 20 minutes.
struct Parts<'a> {
    world: &'a World,
    failed: Vec<&'static str>,
    /// The last one failed, and may have left the phone in any state.
    astray: bool,
}

impl<'a> Parts<'a> {
    fn of(world: &'a World) -> Self {
        Self {
            world,
            failed: Vec::new(),
            astray: false,
        }
    }

    fn run(&mut self, name: &'static str, part: impl FnOnce()) {
        if self.astray {
            self.start_over();
        }
        println!("--- {name} ---");
        // What went wrong is printed where it does.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(part));
        self.astray = ran.is_err();
        if self.astray {
            println!("--- {name} FAILED ---");
            self.failed.push(name);
        }
    }

    /// The test app on an upright phone that is on, as far as that can be had.
    fn start_over(&self) {
        let pu = |args: &[&str]| self.world.try_pu(args);
        let _ = self.world.try_pu_as("ag-other", &["close"]);
        let _ = pu(&["open", "--platform", "android", "--no-show"]);
        let _ = pu(&["record", "stop"]);
        let _ = pu(&["control", "agent"]);
        if pu(&["snapshot"]).is_err_and(|why| why.contains("the lock button turns it on")) {
            let _ = pu(&["button", "lock"]);
        }
        let _ = pu(&["rotate", "portrait"]);
        let _ = pu(&["launch", APP, "--relaunch"]);
        let _ = pu(&["wait", "Greet", "--timeout", "30000"]);
    }

    #[track_caller]
    fn end(self) {
        assert!(self.failed.is_empty(), "these failed: {:?}", self.failed);
    }
}

fn is_mp4(path: &Path) -> bool {
    let bytes = std::fs::read(path).unwrap();
    bytes.len() > 1000 && bytes[4..8] == *b"ftyp"
}

#[test]
#[ignore = "needs an Android SDK with an emulator and a phone image"]
fn android_simulator_through_pu_sim() {
    let apk = std::env::var("PU_SIM_TEST_APK").expect("PU_SIM_TEST_APK names the test app");
    let world = World::start();
    let open = ["open", "--platform", "android", "--no-show"];
    world.pu(&open);
    let info = sim(&world);
    assert_eq!(
        (&info["power"], &info["platform"]),
        (&json!("on"), &json!("android"))
    );
    let sim_id = info["sim_id"].as_str().unwrap().to_string();

    // Install, launch, look.
    assert!(world.pu(&["install", &apk]).contains(APP));
    assert!(world.pu(&["apps"]).contains(APP));
    assert_eq!(world.refusal(&["launch", "com.example.none"]), "SIM_NO_APP");
    world.pu(&["launch", APP]);
    let outline = world.see("Ready");
    assert!(outline.contains("button \"Greet\""), "{outline}");
    // An empty field shows its hint. This Android gives it as text, without saying which it is.
    let empty = "text-field value=\"Name\" (maybe its hint)";
    assert!(outline.contains(empty), "{outline}");

    let mut parts = Parts::of(&world);
    let size = &info["screen"];
    let (width, height) = (
        size["width"].as_f64().unwrap(),
        size["height"].as_f64().unwrap(),
    );
    let at = |x: f64, y: f64| format!("{:.0},{:.0}", x * width, y * height);
    parts.run("text", || {
        // Text arrives as it was written, whether keys can type it or not; a second one
        // replaces the first.
        for name in ["it's -- \"Ok\" #1!", "Zoë 😀"] {
            let field = element(&world.pu(&["snapshot"]), "text-field");
            world.pu(&["type", &field, name]);
            world.pu(&["tap", "Greet"]);
            let greeting = format!("Hello, {name}");
            let outline = world.see(&greeting);
            let whole = serde_json::to_string(&greeting).unwrap();
            assert!(outline.contains(&whole), "{outline}");
        }
        assert!(world.pu(&["logs", APP]).contains("Hello, Zoë"));
    });
    parts.run("refs and lists", || {
        // A ref, a point, and lists that move.
        world.pu(&["tap", &element(&world.pu(&["snapshot"]), "\"Row 2\"")]);
        world.see("Tapped Row 2");
        world.pu(&["swipe", &at(0.5, 0.85), &at(0.5, 0.35)]);
        world.see_no("\"Row 1\"");
        // The swipe may fling, so any number of rows. One drag this long would begin above the
        // list and move nothing.
        let back = (0..10).any(|_| {
            world.pu(&["scroll", "up", "0.8"]);
            world.pu(&["snapshot"]).contains("\"Row 1\"")
        });
        assert!(back, "no Row 1:\n{}", world.pu(&["snapshot"]));
        assert_eq!(world.refusal(&["tap", "5000,5000"]), "SIM_OFF_SCREEN");
    });
    parts.run("a pane", || {
        // A pane: frames, touches, the wheel, keys, and taking over.
        let mut pane = Pane::attach(&world, &sim_id);
        pane.shows();
        // Now and then a frame changes by itself (the clock, a cursor), so of several.
        let mut times: Vec<_> = (0..6)
            .map(|n| {
                std::thread::sleep(Duration::from_millis(1500));
                pane.until_it_changes(|pane| {
                    if n % 2 == 0 {
                        pane.drag(0.85, 0.45);
                    } else {
                        pane.drag(0.45, 0.85);
                    }
                })
            })
            .collect();
        times.sort();
        println!("touch to a changed frame, after a drag began: {times:?}");
        assert_eq!(world.refusal(&["tap", "Greet"]), "SIM_HUMAN_DRIVING");
        // A tap on a list that still moves only stops it.
        pane.settles();
        pane.tap(0.5, 0.6);
        world.see("Tapped Row");
        pane.input(json!({"kind": "scroll", "x": 0.5, "y": 0.6, "dx": 0.0, "dy": 0.4}));
        world.see_no("\"Row 1\"");
        pane.input(json!({"kind": "button", "button": "home"}));
        world.see_no("Greet");
        world.pu(&["control", "agent"]);
        world.pu(&["launch", APP]);
        world.see("Greet");
        pane.report();
    });
    parts.run("turning", || {
        // Turned: what is tapped is what is seen, and the pane is told how to turn its picture.
        let mut pane = Pane::attach(&world, &sim_id);
        pane.shows();
        world.pu(&["tap", "Greet"]);
        let turned = world.pu(&["rotate", "landscape-left"]);
        assert!(turned.contains("landscape"), "{turned}");
        world.see("Ready");
        world.pu(&["tap", "Row 1"]);
        world.see("Tapped Row 1");
        let turn = || pane.frame()["rotation"].as_u64();
        eventually("a turned frame", Duration::from_secs(10), || {
            turn() == Some(90)
        });
        world.pu(&["rotate", "portrait"]);
        eventually("an upright frame", Duration::from_secs(10), || {
            turn() == Some(0)
        });
    });
    parts.run("buttons", || {
        // Buttons.
        world.see("Greet");
        world.pu(&["button", "home"]);
        world.see_no("Greet");
        world.pu(&["launch", APP]);
        world.see("Greet");
        world.pu(&["button", "back"]);
        world.see_no("Greet");
        world.pu(&["button", "app-switcher"]);
        // The launcher's own buttons there; it does not name the apps it shows.
        let switcher = world.see("Screenshot");
        assert!(switcher.contains("\"Select\""), "{switcher}");
        world.pu(&["open-url", "pusimtest://hello"]);
        world.see("Opened pusimtest://hello");
        assert_eq!(world.refusal(&["open-url", "nosuch:thing"]), "SIM_BAD_URL");
    });
    parts.run("a phone that is off", || {
        world.pu(&["button", "lock"]);
        std::thread::sleep(Duration::from_secs(2));
        // A phone that is off shows nothing to read, and says so.
        let dark = world.try_pu(&["snapshot"]).unwrap_err();
        assert!(dark.contains("the lock button turns it on"), "{dark}");
        world.pu(&["button", "lock"]);
        world.see("Greet");
    });
    parts.run("a screenshot", || {
        world.pu(&["appearance", "dark"]);
        let shot = world.pu(&["screenshot", "shot.png"]);
        assert_eq!(png_size(Path::new(shot.trim())), (1080, 2400));
        assert_eq!(
            world.refusal(&["screenshot", "shot.png"]),
            "SIM_FILE_EXISTS"
        );
    });
    parts.run("a recording", || {
        world.pu(&["record", "start", "film.mp4"]);
        world.pu(&["scroll", "down"]);
        std::thread::sleep(Duration::from_secs(2));
        world.pu(&["record", "stop"]);
        assert!(is_mp4(&world.project.join("film.mp4")));
    });
    parts.run("ending an app", || {
        world.pu(&["terminate", APP]);
        world.see_no("Greet");
    });
    parts.run("claims", || {
        assert_eq!(world.refusal_as("ag-other", &open), "SIM_IN_USE");
        world.pu(&["close"]);
        assert_eq!(world.refusal(&["snapshot"]), "SIM_NOT_OPEN");
        world.try_pu_as("ag-other", &open).unwrap();
        assert_eq!(world.refusal(&open), "SIM_IN_USE");
        world.try_pu_as("ag-other", &["close"]).unwrap();
        world.pu(&open);
    });
    parts.run("shutdown", || {
        world.pu(&["shutdown"]);
        assert_eq!(sim(&world)["power"], "off");
    });
    parts.end();
}

/// Deletes the simulator the test had made, whatever happened.
struct Delete {
    sim: String,
    home: PathBuf,
}

impl Drop for Delete {
    fn drop(&mut self) {
        for step in ["shutdown", "delete"] {
            let _ = test_isolation::program("xcrun", &self.home)
                .args(["simctl", step, &self.sim])
                .status();
        }
    }
}

#[test]
#[ignore = "needs a Mac with Xcode and an iOS simulator runtime"]
fn ios_simulator_through_pu_sim() {
    const SETTINGS: &str = "com.apple.Preferences";
    let world = World::start();
    // Its id first, so it is deleted even when it does not start.
    let opened = world.pu(&["open", "--platform", "ios", "--no-show"]);
    let info = sim(&world);
    let sim_id = info["sim_id"].as_str().unwrap().to_string();
    let _delete = Delete {
        sim: sim_id.trim_start_matches("ios:").into(),
        home: world.home.clone(),
    };
    assert!(opened.contains("on"), "{opened}");

    world.pu(&["launch", SETTINGS]);
    world.see("General");
    // A scroll goes as far as it says and no further: a fling would end where the long one does,
    // with Accessibility gone. The same one back shows the top again.
    for (amount, stays) in [("0.5", true), ("0.8", false)] {
        world.pu(&["scroll", "down", amount]);
        let outline = world.pu(&["snapshot"]);
        assert!(!outline.contains("\"Apple Account"), "{amount}: {outline}");
        assert_eq!(
            outline.contains("\"Accessibility\""),
            stays,
            "{amount}: {outline}"
        );
        world.pu(&["scroll", "up", amount]);
        world.see("Apple Account");
    }
    world.pu(&["tap", "General"]);
    world.see("About");
    world.pu(&["tap", "Keyboard"]);
    let haptic = "check-box \"Haptic Feedback\" value=";
    let outline = world.see("Haptic Feedback");
    assert!(outline.contains(&format!("{haptic}\"0\"")), "{outline}");
    world.pu(&["tap", "Haptic Feedback"]);
    let on = format!("{haptic}\"1\"");
    eventually("the switch", Duration::from_secs(10), || {
        world.pu(&["snapshot"]).contains(&on)
    });

    // Text arrives as it was written.
    world.pu(&["launch", SETTINGS, "--relaunch"]);
    for text in ["teh -- 'a' \"B\"", "Zoë 😀"] {
        let outline = world.see("General");
        world.pu(&["type", &element(&outline, "text-field"), text]);
        let value = format!("value={}", serde_json::to_string(text).unwrap());
        eventually(text, Duration::from_secs(10), || {
            world.pu(&["snapshot"]).contains(&value)
        });
        world.pu(&["launch", SETTINGS, "--relaunch"]);
    }

    // What a person pastes in a pane arrives too, once they allow it.
    let outline = world.see("General");
    world.pu(&["tap", &element(&outline, "text-field")]);
    let mut pane = Pane::attach(&world, &sim_id);
    pane.shows();
    pane.input(json!({"kind": "text", "text": "Zoë 🎈"}));
    let pasted = || world.pu(&["snapshot"]).contains("value=\"Zoë 🎈\"");
    eventually("the paste", Duration::from_secs(30), || {
        if world.pu(&["snapshot"]).contains("\"Allow Paste\"") {
            world.pu(&["control", "agent"]);
            world.pu(&["tap", "Allow Paste"]);
        }
        pasted()
    });
    world.pu(&["control", "agent"]);
    world.pu(&["launch", SETTINGS, "--relaunch"]);
    world.see("General");

    let mut times: Vec<_> = (0..6)
        .map(|n| {
            std::thread::sleep(Duration::from_millis(1500));
            pane.until_it_changes(|pane| {
                if n % 2 == 0 {
                    pane.drag(0.8, 0.4);
                } else {
                    pane.drag(0.4, 0.8);
                }
            })
        })
        .collect();
    times.sort();
    println!("touch to a changed frame, after a drag began: {times:?}");
    assert_eq!(world.refusal(&["tap", "General"]), "SIM_HUMAN_DRIVING");
    // A row of Settings, then the button back from its page.
    pane.times_taps(50, &[(0.5, 0.6), (0.08, 0.09)]);
    pane.input(json!({"kind": "button", "button": "home"}));
    world.see_no("General");
    pane.report();
    drop(pane);

    let app = world.home.join("SimTest.app");
    let build = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/sim-app-ios/build.sh"
    );
    let built = test_isolation::program(build, &world.home)
        .arg(&app)
        .status();
    assert!(built.unwrap().success());
    assert!(world.pu(&["install", app.to_str().unwrap()]).contains(APP));
    assert!(world.pu(&["apps"]).contains(APP));
    assert_eq!(world.refusal(&["launch", "com.example.none"]), "SIM_NO_APP");

    // An app that just came to the front is never told as an empty screen.
    for _ in 0..8 {
        for (id, text) in [(APP, "Greet"), (SETTINGS, "General")] {
            world.pu(&["launch", id]);
            let first = world.pu(&["snapshot"]);
            assert!(first.lines().count() > 1, "an empty screen: {first:?}");
            world.see(text);
        }
    }
    let log = std::fs::read_to_string(world.home.join("daemon.log")).unwrap();
    let bare = log.matches("has nothing in it yet").count();
    println!("looks that found nothing to read yet: {bare}");

    // Turned: what is tapped is what is seen.
    world.pu(&["launch", APP]);
    world.see("Ready");
    let turned = world.pu(&["rotate", "landscape-left"]);
    assert!(turned.contains("landscape"), "{turned}");
    world.see("Greet");
    let (width, height) = png_size(Path::new(world.pu(&["screenshot", "wide.png"]).trim()));
    assert!(width > height);
    world.pu(&["tap", "Greet"]);
    world.see("Greeted");
    // Each press turns it on, past upside down, which no iPhone app follows.
    let turns = ["landscape right", "portrait", "landscape left"];
    for (press, wanted) in turns.iter().enumerate() {
        world.pu(&["rotate"]);
        let shown = sim(&world)["screen"]["orientation"].clone();
        assert_eq!(shown, wanted.replace(' ', "_"), "press {press}");
    }
    world.pu(&["rotate", "portrait"]);
    world.see("Greeted");

    // Locked, it shows the lock screen; the same button opens it again.
    world.pu(&["button", "lock"]);
    world.see("Swipe up to unlock");
    world.pu(&["button", "lock"]);
    world.see("Greeted");
    world.pu(&["button", "home"]);
    world.see_no("Greeted");
    world.pu(&["launch", APP]);
    world.see("Greeted");

    let shot = world.pu(&["screenshot", "shot.png"]);
    let (width, height) = png_size(Path::new(shot.trim()));
    assert!(height > width);
    world.pu(&["record", "start", "film.mp4"]);
    world.pu(&["launch", SETTINGS]);
    std::thread::sleep(Duration::from_secs(2));
    world.pu(&["record", "stop"]);
    assert!(is_mp4(&world.project.join("film.mp4")));
    assert!(!world.pu(&["logs", SETTINGS]).is_empty());

    // Touches land in each boot, whoever turned it off and on.
    let simctl = |step: &str| {
        let done = test_isolation::program("xcrun", &world.home)
            .args(["simctl", step, sim_id.trim_start_matches("ios:")])
            .status();
        assert!(done.unwrap().success(), "simctl {step}");
    };
    // Watched throughout: the server then holds on to the simulator.
    let mut pane = Pane::attach(&world, &sim_id);
    pane.shows();
    for turn in ["off and on here", "restarted outside", "off outside"] {
        println!("{turn}");
        match turn {
            "off and on here" => {
                world.pu(&["shutdown"]);
                assert_eq!(sim(&world)["power"], "off");
            }
            // `bootstatus` returns once it can start apps.
            "restarted outside" => ["shutdown", "boot", "bootstatus"]
                .into_iter()
                .for_each(simctl),
            _ => simctl("shutdown"),
        }
        world.pu(&["open", &sim_id, "--no-show"]);
        world.pu(&["launch", SETTINGS, "--relaunch"]);
        world.see("General");
        world.pu(&["tap", "General"]);
        world.see("About");
    }
    // Deleted as from Xcode, while it is on and shown.
    simctl("delete");
    let deleted = Instant::now();
    eventually("the pane to end", Duration::from_secs(30), || {
        pane.seen.lock().unwrap().closed == "removed"
    });
    println!(
        "a deleted simulator's pane ended after {:?}",
        deleted.elapsed()
    );
    assert_eq!(world.refusal(&["snapshot"]), "SIM_NOT_OPEN");
    assert!(!world.pu(&["list", "--json"]).contains(&sim_id));
}

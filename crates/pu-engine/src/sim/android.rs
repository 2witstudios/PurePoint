//! Android emulators through the person's own Android SDK: `emulator` runs them and `adb`
//! does the rest. Nothing is downloaded, and phones on a cable are left alone.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{
    SimApp, SimAppearance, SimButton, SimDecision, SimPermission, SimPlace, SimPlatform,
    SimTextSize,
};
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdout, Command};

use super::android_screen::Emulators;
use super::device::LONGEST_RECORDING;
use super::procs::{self, Output, Owner, Recorded};
use super::seams::{Control, Fut, Host, Machine, Platform, Recording};
use super::{SimError, SimResult};

const QUICK: Duration = Duration::from_secs(60);
/// The first boot of a new one prepares its data, which takes minutes on a slow machine.
const BOOT: Duration = Duration::from_secs(10 * 60);
const INSTALL: Duration = Duration::from_secs(5 * 60);
/// Something that listens on this machine takes a connection at once. Windows takes seconds
/// to say that nothing does.
const LISTENS: Duration = Duration::from_millis(300);
const LOOK_EVERY: Duration = Duration::from_secs(1);
const NAME: &str = "PurePoint Phone";
const AVD: &str = "PurePoint_Phone";
/// Images of a phone, best first. The Play Store's lets the person sign in.
const TAGS: [&str; 3] = ["google_apis_playstore", "google_apis", "default"];
/// AVDs that are no phone or tablet.
const OTHERS: [&str; 6] = ["wear", "tv", "automotive", "desktop", "xr", "glass"];
/// The first Android whose recorder takes a limit of more than three minutes.
const RECORDS_ON: u32 = 34;
/// Where a new emulator says it is. It always says something.
const HOME_PLACE: SimPlace = SimPlace {
    latitude: 37.421998,
    longitude: -122.084,
};
/// A shake: this many pushes from side to side, in m/s², each this long. Apps look for
/// several changes of direction, and may look only ten times a second.
const PUSHES: usize = 16;
const PUSH: f64 = 25.0;
const PUSH_FOR: Duration = Duration::from_millis(100);

fn failed(what: impl std::fmt::Display) -> SimError {
    SimError::new("SIM_FAILED", what.to_string())
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    }
}

fn home() -> PathBuf {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// `text` as one word of the phone's shell.
fn word(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The person's Android SDK.
#[derive(Debug, Clone)]
struct Sdk(PathBuf);

impl Sdk {
    /// Where the environment says, or where Android Studio puts it: a daemon started by
    /// the app has none of the person's shell settings.
    fn find() -> Option<Self> {
        let named = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].map(std::env::var_os);
        let usual = if cfg!(target_os = "macos") {
            home().join("Library/Android/sdk")
        } else if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join("Android/Sdk")
        } else {
            home().join("Android/Sdk")
        };
        let places = named.into_iter().flatten().map(PathBuf::from);
        places
            .chain([usual])
            .map(Self)
            .find(|sdk| sdk.adb().exists() && sdk.emulator().exists())
    }

    fn adb(&self) -> PathBuf {
        self.0.join("platform-tools").join(exe("adb"))
    }

    fn emulator(&self) -> PathBuf {
        self.0.join("emulator").join(exe("emulator"))
    }
}

/// Where AVDs are kept.
fn avd_home() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).map(PathBuf::from);
    set("ANDROID_AVD_HOME")
        .or_else(|| Some(set("ANDROID_USER_HOME")?.join("avd")))
        .unwrap_or_else(|| home().join(".android/avd"))
}

/// The value of `key` in an AVD's settings.
fn setting<'a>(ini: &'a str, key: &str) -> Option<&'a str> {
    ini.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then_some(value.trim())
    })
}

/// "android-36.1" as (36, 1). Previews have names, not numbers, and are left out.
fn api(folder: &str) -> Option<(u32, u32)> {
    let version = folder.strip_prefix("android-")?;
    let version = version.split('-').next()?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The phones and tablets whose settings are in `folder`, all off.
fn avds(folder: &Path) -> Vec<Machine> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut machines = Vec::new();
    for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        let (Some(id), Some("ini")) = (
            path.file_stem().and_then(|name| name.to_str()),
            path.extension().and_then(|end| end.to_str()),
        ) else {
            continue;
        };
        let Ok(pointer) = std::fs::read_to_string(&path) else {
            continue;
        };
        let place = setting(&pointer, "path")
            .map_or_else(|| folder.join(format!("{id}.avd")), PathBuf::from);
        let Ok(config) = std::fs::read_to_string(place.join("config.ini")) else {
            continue;
        };
        let tag = setting(&config, "tag.id").unwrap_or_default();
        if OTHERS.iter().any(|other| tag.contains(other)) {
            continue;
        }
        let image = setting(&config, "image.sysdir.1").unwrap_or_default();
        let version = image
            .split(['/', '\\'])
            .find_map(|part| part.strip_prefix("android-"));
        let name = setting(&config, "avd.ini.displayname");
        machines.push(Machine {
            id: id.into(),
            name: name.map_or_else(|| id.replace('_', " "), Into::into),
            os_version: version.map_or_else(String::new, |v| format!("API {v}")),
            on: false,
            starting: false,
            iphone: false,
            boot: None,
        });
    }
    machines
}

/// The newest phone image in `sdk` for this machine: its folder's three names.
fn newest_image(sdk: &Path) -> Option<[String; 3]> {
    let abi = if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else {
        "x86_64"
    };
    let versions = std::fs::read_dir(sdk.join("system-images")).ok()?;
    let mut found = Vec::new();
    for version in versions.flatten() {
        let name = version.file_name().to_string_lossy().into_owned();
        let Some(api) = api(&name) else { continue };
        for (rank, tag) in TAGS.iter().enumerate() {
            if version
                .path()
                .join(tag)
                .join(abi)
                .join("system.img")
                .exists()
            {
                let image = [name.clone(), (*tag).to_string(), abi.to_string()];
                found.push(((api, std::cmp::Reverse(rank)), image));
            }
        }
    }
    found.sort();
    found.pop().map(|(_, image)| image)
}

/// The settings of PurePoint's own phone on `image`.
fn config([version, tag, abi]: &[String; 3]) -> String {
    let cpu = if abi == "x86_64" { "x86_64" } else { "arm64" };
    let store = if tag.ends_with("playstore") {
        "true"
    } else {
        "false"
    };
    let settings = [
        ("AvdId", AVD),
        ("avd.ini.displayname", NAME),
        ("avd.ini.encoding", "UTF-8"),
        ("PlayStore.enabled", store),
        ("abi.type", abi),
        ("hw.cpu.arch", cpu),
        ("hw.cpu.ncore", "4"),
        ("hw.ramSize", "2048"),
        ("vm.heapSize", "256"),
        ("hw.lcd.width", "1080"),
        ("hw.lcd.height", "2400"),
        ("hw.lcd.density", "420"),
        ("hw.initialOrientation", "portrait"),
        ("hw.keyboard", "yes"),
        ("hw.mainKeys", "no"),
        ("hw.gpu.enabled", "yes"),
        ("hw.gpu.mode", "auto"),
        ("disk.dataPartition.size", "6G"),
        ("showDeviceFrame", "no"),
        ("tag.id", tag),
    ];
    let mut text = String::new();
    for (name, value) in settings {
        text.push_str(&format!("{name}={value}\n"));
    }
    text.push_str(&format!(
        "image.sysdir.1=system-images/{version}/{tag}/{abi}/\n"
    ));
    text
}

/// Makes PurePoint's phone in `folder` and returns its id.
fn make_avd(folder: &Path, image: &[String; 3]) -> std::io::Result<String> {
    let id = (1..)
        .map(|n| match n {
            1 => AVD.to_string(),
            n => format!("{AVD}_{n}"),
        })
        .find(|id| {
            let taken = |end: &str| folder.join(format!("{id}.{end}")).exists();
            !taken("ini") && !taken("avd")
        })
        .expect("one of them is free");
    let place = folder.join(format!("{id}.avd"));
    std::fs::create_dir_all(&place)?;
    std::fs::write(
        place.join("config.ini"),
        config(image).replacen(AVD, &id, 1),
    )?;
    let pointer = format!(
        "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{id}.avd\ntarget={}\n",
        place.display(),
        image[0]
    );
    // Last: with it the phone exists.
    std::fs::write(folder.join(format!("{id}.ini")), pointer)?;
    Ok(id)
}

/// An emulator that runs.
struct Running {
    /// What `adb` calls it.
    serial: String,
    avd: String,
    /// Once Android is up; another at every boot.
    boot: Option<String>,
}

/// The emulators in what `adb devices` printed, and whether each answers.
fn serials(listed: &str) -> Vec<(String, bool)> {
    let rows = listed.lines().filter_map(|line| line.split_once('\t'));
    rows.filter(|(serial, _)| serial.starts_with("emulator-"))
        .map(|(serial, state)| (serial.to_string(), state.trim() == "device"))
        .collect()
}

/// `adb`, asked of one emulator by its AVD's name.
#[derive(Clone)]
pub struct Adb {
    /// Something listens on one of these when `adb` can know of an emulator.
    signs: Vec<u16>,
}

impl Default for Adb {
    fn default() -> Self {
        let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok();
        let server = port.and_then(|port| port.parse().ok()).unwrap_or(5037);
        // Those a new server of `adb` looks for emulators on. An emulator on another port
        // is known only to a server that ran before it.
        let consoles = (5554..=5584).step_by(2);
        Self {
            signs: std::iter::once(server).chain(consoles).collect(),
        }
    }
}

impl Adb {
    fn command(&self) -> SimResult<Command> {
        let sdk = Sdk::find().ok_or_else(|| SimError::new("SIM_UNAVAILABLE", NO_SDK))?;
        let mut command = Command::from(pu_core::process::command(sdk.adb()));
        // The server it may start stays for good, and in this folder.
        command.current_dir(&sdk.0);
        Ok(command)
    }

    /// Whether an emulator may be there. Asking `adb` would start its server.
    async fn may_find(&self) -> bool {
        let tries = self
            .signs
            .iter()
            .map(|port| Box::pin(TcpStream::connect((Ipv4Addr::LOCALHOST, *port))));
        let first = futures_util::future::select_ok(tries);
        matches!(tokio::time::timeout(LISTENS, first).await, Ok(Ok(_)))
    }

    async fn try_run(&self, args: &[&str], patience: Duration) -> SimResult<Output> {
        let mut command = self.command()?;
        command.args(args);
        procs::run(command, patience).await
    }

    async fn run(&self, args: &[&str], patience: Duration) -> SimResult<Output> {
        let output = self.try_run(args, patience).await?;
        if output.ok {
            return Ok(output);
        }
        Err(failed(output.complaint()))
    }

    async fn running(&self) -> SimResult<Vec<Running>> {
        if !self.may_find().await {
            return Ok(Vec::new());
        }
        let listed = self.run(&["devices"], QUICK).await?.text();
        let ask = serials(&listed)
            .into_iter()
            .map(|(serial, answers)| async move {
                // Its console answers before Android does.
                let named = ["-s", &serial, "emu", "avd", "name"];
                let up = async {
                    if !answers {
                        return None;
                    }
                    let script = "[ \"$(getprop sys.boot_completed)\" = 1 ] && \
                    cat /proc/sys/kernel/random/boot_id";
                    let said = self.try_run(&["-s", &serial, "shell", script], QUICK).await;
                    let boot = said.ok().filter(|said| said.ok)?.text().trim().to_string();
                    (!boot.is_empty()).then_some(boot)
                };
                let (named, boot) = tokio::join!(self.try_run(&named, QUICK), up);
                let avd = named.ok()?.text().lines().next()?.trim().to_string();
                Some(Running { serial, avd, boot })
            });
        let all = futures_util::future::join_all(ask).await;
        Ok(all.into_iter().flatten().collect())
    }

    /// What `adb` calls `avd` now.
    pub async fn serial(&self, avd: &str) -> SimResult<String> {
        let running = self.running().await?;
        let this = running.into_iter().find(|r| r.avd == avd);
        this.map(|r| r.serial)
            .ok_or_else(|| SimError::new("SIM_NOT_READY", "it is off; open it first"))
    }

    pub async fn try_shell(&self, serial: &str, script: &str) -> SimResult<Output> {
        self.try_run(&["-s", serial, "shell", script], QUICK).await
    }

    pub async fn shell(&self, serial: &str, script: &str) -> SimResult<String> {
        Ok(self
            .run(&["-s", serial, "shell", script], QUICK)
            .await?
            .text())
    }

    /// Runs a script nobody else may read: it is on no command line of this computer, and what
    /// it says is left out if it fails.
    pub async fn feed(&self, serial: &str, script: &str) -> SimResult<()> {
        let mut command = self.command()?;
        command.args(["-s", serial, "shell", "sh"]);
        let output = procs::run_fed(command, script, QUICK).await?;
        if output.ok {
            return Ok(());
        }
        Err(failed("Android did not take it"))
    }

    /// A script that keeps running on the phone, and what it says.
    pub fn follow(
        &self,
        serial: &str,
        script: &str,
    ) -> SimResult<(Child, Lines<BufReader<ChildStdout>>)> {
        let mut command = self.command()?;
        command
            .args(["-s", serial, "shell", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().map_err(failed)?;
        let lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        Ok((child, lines))
    }

    /// The upright screen's size in pixels, and how many of them a point has.
    pub async fn panel(&self, serial: &str) -> SimResult<((f64, f64), f64)> {
        let said = self.shell(serial, "wm size; wm density").await?;
        panel(&said).ok_or_else(|| failed("Android did not say how large the screen is"))
    }

    /// The app in front.
    pub async fn front(&self, serial: &str) -> SimResult<Option<String>> {
        let script = "dumpsys activity activities | \
            grep -m1 -E 'topResumedActivity=|mResumedActivity:'";
        Ok(front(&self.try_shell(serial, script).await?.text()))
    }
}

/// The first Android whose apps must ask before they show notifications.
const ASKS_TO_TELL: u32 = 33;
const NO_SDK: &str = "Android emulators need the Android SDK: install Android Studio, and add \
    a phone in its Device Manager once.";

/// From `wm size; wm density`. A size or density someone set counts, not the panel's own.
fn panel(said: &str) -> Option<((f64, f64), f64)> {
    let last = |what: &str| {
        let mut lines = said.lines().filter(|line| line.contains(what));
        lines.next_back()?.rsplit(':').next().map(str::trim)
    };
    let (width, height) = last("size:")?.split_once('x')?;
    let density: f64 = last("density:")?.parse().ok()?;
    let size = (width.parse().ok()?, height.parse().ok()?);
    (density > 0.0).then_some((size, density / 160.0))
}

/// `com.example` from `... u0 com.example/.Main t12}`.
fn front(said: &str) -> Option<String> {
    let activity = said.split_whitespace().find(|word| word.contains('/'))?;
    let (package, _) = activity.split_once('/')?;
    Some(package.trim_start_matches('{').to_string())
}

/// The package changed last, from `dumpsys package packages`.
fn newest_package(dump: &str) -> Option<String> {
    let mut package = None;
    let mut newest: Option<(&str, &str)> = None;
    for line in dump.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Package [") {
            package = rest.split(']').next();
        } else if let Some(when) = line.strip_prefix("lastUpdateTime=")
            && let Some(package) = package
            && newest.is_none_or(|(latest, _)| when > latest)
        {
            newest = Some((when, package));
        }
    }
    newest.map(|(_, package)| package.to_string())
}

/// An app by its package: Android's shell does not tell what its icon is called.
fn called(package: &str) -> SimApp {
    SimApp {
        app_id: package.into(),
        name: package.into(),
    }
}

struct Filming {
    adb: Adb,
    serial: String,
    child: Child,
    owner: Owner,
    recorded: Recorded,
    /// The recorder's process on the phone, and its file there.
    pid: String,
    there: String,
    here: PathBuf,
}

impl Recording for Filming {
    fn finish(mut self: Box<Self>) -> Fut<'static, ()> {
        Box::pin(async move {
            // It writes the file's end when interrupted. One that stopped by itself has.
            let stop = format!("kill -INT {}", self.pid);
            let _ = self.adb.try_shell(&self.serial, &stop).await;
            let ended = tokio::time::timeout(QUICK, self.child.wait()).await;
            if ended.is_err() {
                let _ = self.child.kill().await;
            }
            self.owner.forget(self.recorded).await;
            let here = self.here.to_string_lossy();
            let pull = ["-s", &self.serial, "pull", &self.there, &here];
            if let Err(why) = self.adb.run(&pull, INSTALL).await {
                let there = format!("{}. The phone still has it at {}", why.message, self.there);
                return Err(SimError::new(why.code, there));
            }
            let remove = format!("rm -f {}", self.there);
            let _ = self.adb.try_shell(&self.serial, &remove).await;
            Ok(())
        })
    }
}

/// The emulators' power, apps and files.
struct Android {
    adb: Adb,
    owner: Owner,
    /// What the emulators print goes here, one file for each.
    logs: PathBuf,
}

impl Android {
    async fn list_now(&self) -> SimResult<Vec<Machine>> {
        let mut machines = avds(&avd_home());
        for running in self.adb.running().await? {
            if let Some(machine) = machines.iter_mut().find(|m| m.id == running.avd) {
                machine.on = running.boot.is_some();
                machine.starting = !machine.on;
                machine.boot = running.boot;
            }
        }
        Ok(machines)
    }

    /// Starts the emulator without a window of its own: the pane shows it.
    fn spawn(&self, id: &str, log: &Path) -> SimResult<Child> {
        let sdk = Sdk::find().ok_or_else(|| SimError::new("SIM_UNAVAILABLE", NO_SDK))?;
        std::fs::create_dir_all(&self.logs).map_err(super::files::unwritable)?;
        let out = std::fs::File::create(log).map_err(super::files::unwritable)?;
        let err = out.try_clone().map_err(super::files::unwritable)?;
        let mut command = Command::from(pu_core::process::command(sdk.emulator()));
        command
            .args(["-avd", id])
            .args(["-no-window", "-no-audio", "-no-boot-anim", "-no-metrics"])
            .env("ANDROID_SDK_ROOT", &sdk.0)
            .env("ANDROID_HOME", &sdk.0)
            // It outlives the daemon, and starts `adb` too.
            .current_dir(&sdk.0)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        // It stays on when the daemon stops, as iOS simulators do; the next one finds it.
        #[cfg(unix)]
        command.process_group(0);
        command.spawn().map_err(failed)
    }

    async fn boot_now(&self, id: &str) -> SimResult<()> {
        let deadline = tokio::time::Instant::now() + BOOT;
        let log = self.logs.join(format!("emulator-{id}.log"));
        let mut started = None;
        loop {
            let running = self.adb.running().await?;
            match running.iter().find(|r| r.avd == id) {
                Some(this) if this.boot.is_some() => return Ok(()),
                Some(_) => {}
                None if started.is_none() => started = Some(self.spawn(id, &log)?),
                None => {}
            }
            if let Some(child) = started.as_mut()
                && let Ok(Some(_)) = child.try_wait()
            {
                let said = std::fs::read_to_string(&log).unwrap_or_default();
                return Err(failed(format!(
                    "the emulator did not start: {}",
                    complaint(&said)
                )));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(SimError::new(
                    "SIM_TIMEOUT",
                    format!("Android did not start in {} minutes", BOOT.as_secs() / 60),
                ));
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    async fn record_now(&self, id: &str, to: &Path) -> SimResult<Box<dyn Recording>> {
        let serial = self.adb.serial(id).await?;
        let sdk = self
            .adb
            .shell(&serial, "getprop ro.build.version.sdk")
            .await?;
        let endless = sdk.trim().parse().is_ok_and(|sdk: u32| sdk >= RECORDS_ON);
        // Always one: it goes on without the daemon. Older ones stop by themselves after
        // three minutes, and keep what they have.
        let limit = if endless {
            LONGEST_RECORDING.as_secs()
        } else {
            180
        };
        let there = format!("/data/local/tmp/pu-{:016x}.mp4", rand::random::<u64>());
        let script = format!("echo $$; exec screenrecord --time-limit {limit} {there}");
        let (child, mut lines) = self.adb.follow(&serial, &script)?;
        let recorded = match child.id() {
            Some(pid) => self.owner.record(pid).await,
            None => Recorded::default(),
        };
        let pid = tokio::time::timeout(QUICK, lines.next_line()).await;
        let pid = match pid {
            Ok(Ok(Some(pid))) if pid.trim().parse::<u32>().is_ok() => pid.trim().to_string(),
            _ => return Err(failed("the recorder did not start")),
        };
        // It says nothing when it starts, but ends at once when it cannot.
        let ended = tokio::time::timeout(Duration::from_secs(1), lines.next_line()).await;
        if let Ok(said) = ended {
            let why = said.ok().flatten().unwrap_or("it stopped at once".into());
            return Err(failed(format!("could not record: {why}")));
        }
        Ok(Box::new(Filming {
            adb: self.adb.clone(),
            serial,
            child,
            owner: self.owner.clone(),
            recorded,
            pid,
            there,
            here: to.to_path_buf(),
        }))
    }

    async fn install_now(&self, id: &str, app: &Path) -> SimResult<Option<SimApp>> {
        let is_apk = app
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
        if !is_apk || !app.is_file() {
            return Err(SimError::new(
                "SIM_BAD_APP",
                "an Android app is an .apk file",
            ));
        }
        let serial = self.adb.serial(id).await?;
        let args = ["-s", &serial, "install", "-r", "-t"];
        let path = app.to_string_lossy();
        self.adb
            .run(&[&args[..], &[&path]].concat(), INSTALL)
            .await?;
        let script = "dumpsys package packages | grep -E '^ *(Package \\[|lastUpdateTime=)'";
        // It is installed by now, whatever this says.
        let said = self.adb.try_shell(&serial, script).await.ok();
        let package = said.and_then(|said| newest_package(&said.text()));
        Ok(package.map(|package| called(&package)))
    }

    async fn launch_now(&self, id: &str, app: &str, relaunch: bool) -> SimResult<()> {
        let serial = self.adb.serial(id).await?;
        let find = format!(
            "cmd package resolve-activity --brief -a android.intent.action.MAIN \
             -c android.intent.category.LAUNCHER {app}"
        );
        let said = self.adb.try_shell(&serial, &find).await?.text();
        let activity = said.lines().map(str::trim).rfind(|line| line.contains('/'));
        let Some(activity) = activity else {
            let there = self
                .adb
                .try_shell(&serial, &format!("pm path {app}"))
                .await?;
            return Err(if there.ok && !there.stdout.is_empty() {
                failed(format!("{app} has nothing to open"))
            } else {
                no_app(app)
            });
        };
        let stop = if relaunch { "-S " } else { "" };
        let start = format!("am start -W {stop}-n {}", word(activity));
        let started = self.adb.try_shell(&serial, &start).await?;
        refusal(&started).map_or(Ok(()), |why| Err(failed(why)))
    }

    /// Asks the emulator's console, which says so when it refuses but ends well.
    async fn console(&self, serial: &str, words: &[&str]) -> SimResult<String> {
        let args = [&["-s", serial, "emu"], words].concat();
        let said = self.adb.run(&args, QUICK).await?.text();
        match said.lines().find_map(|line| line.trim().strip_prefix("KO")) {
            Some(why) => Err(failed(why.trim_start_matches(':').trim())),
            None => Ok(said),
        }
    }

    async fn permission_now(
        &self,
        id: &str,
        app: &str,
        permission: SimPermission,
        decision: SimDecision,
    ) -> SimResult<()> {
        let serial = self.adb.serial(id).await?;
        let dump = format!("dumpsys package {app}");
        let dump = self.adb.shell(&serial, &dump).await?;
        if !dump.contains(&format!("Package [{app}]")) {
            return Err(no_app(app));
        }
        let version = self
            .adb
            .shell(&serial, "getprop ro.build.version.sdk")
            .await?;
        let version = version.trim().parse().unwrap_or(u32::MAX);
        let names = asked_for(&dump, &permissions(permission, version));
        if names.is_empty() {
            if version < ASKS_TO_TELL && permission == SimPermission::Notifications {
                return Err(SimError::new(
                    "SIM_UNSUPPORTED",
                    "Android before 13 has no permission for notifications: apps may send them",
                ));
            }
            return Err(failed(format!(
                "{app} does not ask for that permission in its manifest, as this Android names it"
            )));
        }
        let script = settle(app, &names, decision);
        let done = self.adb.try_shell(&serial, &script).await?;
        if done.ok {
            return Ok(());
        }
        let said = format!("{}\n{}", done.stderr, done.text());
        // Below it is only where in Android that was.
        let why = said.lines().find(|line| line.contains("Exception:"));
        Err(failed(
            why.map_or_else(|| done.complaint(), |why| why.trim().into()),
        ))
    }

    async fn shake_now(&self, id: &str) -> SimResult<()> {
        let serial = self.adb.serial(id).await?;
        let get = ["sensor", "get", "acceleration"];
        let still = self.console(&serial, &get).await?;
        let still = acceleration(&still)
            .ok_or_else(|| failed("the emulator did not say how it is held"))?;
        let set = async |[x, y, z]: [f64; 3]| {
            let to = format!("{x:.3}:{y:.3}:{z:.3}");
            self.console(&serial, &["sensor", "set", "acceleration", &to])
                .await
        };
        let [x, y, z] = still;
        let mut shaken = Ok(());
        for push in 0..PUSHES {
            let side = if push % 2 == 0 { PUSH } else { -PUSH };
            shaken = set([x + side, y, z]).await.map(|_| ());
            if shaken.is_err() {
                break;
            }
            tokio::time::sleep(PUSH_FOR).await;
        }
        // Held still again, whatever happened.
        shaken.and(set(still).await.map(|_| ()))
    }

    async fn logs_now(&self, id: &str, app: Option<&str>, lines: usize) -> SimResult<Vec<String>> {
        let serial = self.adb.serial(id).await?;
        let script = match app {
            None => format!("logcat -d -v threadtime -t {lines}"),
            Some(app) => {
                // By its user, which a crashed app still has.
                let find = format!("pm list packages -U {app}");
                let listed = self.adb.shell(&serial, &find).await?;
                let uid = uid(&listed, app).ok_or_else(|| no_app(app))?;
                format!("logcat -d -v threadtime --uid={uid}")
            }
        };
        let said = self.adb.shell(&serial, &script).await?;
        let said: Vec<&str> = said
            .lines()
            .filter(|line| !line.starts_with("--------- beginning of "))
            .collect();
        let from = said.len().saturating_sub(lines);
        Ok(said[from..]
            .iter()
            .map(|line| (*line).to_string())
            .collect())
    }
}

/// The names a permission has in Android `version`, by SDK. An app's manifest may have newer
/// ones too, which `pm` refuses.
fn permissions(permission: SimPermission, version: u32) -> Vec<&'static str> {
    let names: &[(&str, u32)] = match permission {
        SimPermission::Camera => &[("CAMERA", 0)],
        SimPermission::Microphone => &[("RECORD_AUDIO", 0)],
        SimPermission::Photos => &[
            ("READ_MEDIA_IMAGES", 33),
            ("READ_MEDIA_VIDEO", 33),
            ("READ_MEDIA_VISUAL_USER_SELECTED", 34),
            ("READ_EXTERNAL_STORAGE", 0),
        ],
        SimPermission::Contacts => &[("READ_CONTACTS", 0), ("WRITE_CONTACTS", 0)],
        SimPermission::Calendar => &[("READ_CALENDAR", 0), ("WRITE_CALENDAR", 0)],
        SimPermission::Location => &[("ACCESS_FINE_LOCATION", 0), ("ACCESS_COARSE_LOCATION", 0)],
        SimPermission::Notifications => &[("POST_NOTIFICATIONS", ASKS_TO_TELL)],
    };
    let known = names.iter().filter(|(_, since)| *since <= version);
    known.map(|(name, _)| *name).collect()
}

/// Those of `names` that `dumpsys package` says the app asks for.
fn asked_for(dump: &str, names: &[&'static str]) -> Vec<&'static str> {
    let requested = dump
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "requested permissions:")
        .skip(1)
        // Until the next heading. A name may have remarks after it.
        .take_while(|line| line.contains('.'))
        .map(|line| line.split(':').next().unwrap_or(line));
    let requested: Vec<&str> = requested
        .filter_map(|name| name.strip_prefix("android.permission."))
        .collect();
    let mut names = names.to_vec();
    names.retain(|name| requested.contains(name));
    names
}

/// What settles `names` for `app`. Once revoked it may not ask again, as on an iPhone, until
/// it is reset.
fn settle(app: &str, names: &[&str], decision: SimDecision) -> String {
    let steps = names.iter().map(|name| {
        let to = format!("{app} android.permission.{name}");
        // Android before 11 has no such flags, and does without.
        let flags = |set: &str| format!("pm {set}-permission-flags {to} user-set user-fixed");
        match decision {
            SimDecision::Grant => format!("pm grant {to}"),
            SimDecision::Revoke => {
                format!(
                    "pm revoke {to} && {{ {} 2>/dev/null; true; }}",
                    flags("set")
                )
            }
            SimDecision::Reset => {
                format!(
                    "pm revoke {to} && {{ {} 2>/dev/null; true; }}",
                    flags("clear")
                )
            }
        }
    });
    steps.collect::<Vec<_>>().join(" && ")
}

/// The three numbers in `acceleration = 0:9.77:0.81`.
fn acceleration(said: &str) -> Option<[f64; 3]> {
    let (_, numbers) = said.split_once("acceleration =")?;
    let numbers = numbers.lines().next()?.split(':');
    let numbers: Vec<f64> = numbers.filter_map(|n| n.trim().parse().ok()).collect();
    numbers.try_into().ok()
}

fn no_app(app: &str) -> SimError {
    SimError::new(
        "SIM_NO_APP",
        format!("{app} is not installed (`pu sim apps`)"),
    )
}

/// `app`'s user from `pm list packages -U`, which also lists longer names.
fn uid<'a>(listed: &'a str, app: &str) -> Option<&'a str> {
    listed.lines().find_map(|line| {
        let (package, uid) = line.strip_prefix("package:")?.split_once(" uid:")?;
        (package == app).then(|| uid.split(',').next().unwrap_or(uid).trim())
    })
}

/// Why `am` did not do it; it says so and still ends well.
fn refusal(output: &Output) -> Option<String> {
    let said = format!("{}\n{}", output.text(), output.stderr);
    let error = said.lines().map(str::trim).find(|l| l.starts_with("Error"));
    match error {
        Some(error) => Some(error.trim_start_matches("Error:").trim().to_string()),
        None => (!output.ok).then(|| output.complaint()),
    }
}

/// What an emulator that ended said was wrong.
fn complaint(log: &str) -> String {
    let bad = |line: &&str| ["ERROR", "FATAL", "PANIC"].iter().any(|w| line.contains(w));
    let mut lines = log.lines().map(str::trim).filter(|line| !line.is_empty());
    let last = lines.clone().next_back();
    let why = lines.find(bad).or(last);
    why.unwrap_or("it did not say why").to_string()
}

impl Host for Android {
    fn platform(&self) -> SimPlatform {
        SimPlatform::Android
    }

    fn missing(&self) -> Option<String> {
        Sdk::find().is_none().then(|| NO_SDK.into())
    }

    fn buttons(&self) -> Vec<SimButton> {
        super::buttons(SimPlatform::Android)
    }

    fn list(&self) -> Fut<'_, Vec<Machine>> {
        Box::pin(self.list_now())
    }

    fn create(&self) -> Fut<'_, String> {
        Box::pin(async {
            let sdk = Sdk::find().ok_or_else(|| SimError::new("SIM_UNAVAILABLE", NO_SDK))?;
            let image = newest_image(&sdk.0).ok_or_else(|| {
                SimError::new(
                    "SIM_UNAVAILABLE",
                    "Android Studio has no phone image yet: add a phone in its Device Manager",
                )
            })?;
            make_avd(&avd_home(), &image).map_err(super::files::unwritable)
        })
    }

    fn boot<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(self.boot_now(id))
    }

    fn shutdown<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let running = self.adb.running().await?;
            let Some(this) = running.into_iter().find(|r| r.avd == id) else {
                return Ok(());
            };
            self.adb
                .run(&["-s", &this.serial, "emu", "kill"], QUICK)
                .await?;
            // It may save its state first, for a quick start.
            let deadline = tokio::time::Instant::now() + QUICK;
            while tokio::time::Instant::now() < deadline {
                let listed = self.adb.run(&["devices"], QUICK).await?.text();
                if !serials(&listed).iter().any(|(s, _)| *s == this.serial) {
                    return Ok(());
                }
                tokio::time::sleep(LOOK_EVERY).await;
            }
            Err(failed("the emulator did not turn off"))
        })
    }

    fn prepare<'a>(&'a self, id: &'a str, ours: bool) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            // Awake while it runs: nobody watches a phone that sleeps after a minute.
            let awake = if ours { "svc power stayon true; " } else { "" };
            // The keyboard on the screen would cover where a swipe or a scroll begins.
            let script = format!(
                "{awake}input keyevent WAKEUP; wm dismiss-keyguard; \
                 settings put secure show_ime_with_hard_keyboard 0"
            );
            self.adb.try_shell(&serial, &script).await.map(|_| ())
        })
    }

    fn size<'a>(&'a self, id: &'a str) -> Fut<'a, (f64, f64)> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let ((width, height), scale) = self.adb.panel(&serial).await?;
            Ok(((width / scale).round(), (height / scale).round()))
        })
    }

    fn appearance<'a>(&'a self, id: &'a str) -> Fut<'a, SimAppearance> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let said = self.adb.shell(&serial, "cmd uimode night").await?;
            Ok(if said.trim().ends_with("yes") {
                SimAppearance::Dark
            } else {
                SimAppearance::Light
            })
        })
    }

    fn set_appearance<'a>(&'a self, id: &'a str, appearance: SimAppearance) -> Fut<'a, ()> {
        Box::pin(async move {
            let night = match appearance {
                SimAppearance::Light => "no",
                SimAppearance::Dark => "yes",
            };
            let serial = self.adb.serial(id).await?;
            let script = format!("cmd uimode night {night}");
            self.adb.shell(&serial, &script).await.map(|_| ())
        })
    }

    fn screenshot<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let taken = ["-s", &serial, "exec-out", "screencap", "-p"];
            let png = self.adb.run(&taken, QUICK).await?.stdout;
            if !png.starts_with(b"\x89PNG") {
                return Err(failed("Android took no screenshot"));
            }
            std::fs::write(to, png).map_err(super::files::unwritable)
        })
    }

    fn record<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, Box<dyn Recording>> {
        Box::pin(self.record_now(id, to))
    }

    fn install<'a>(&'a self, id: &'a str, app: &'a Path) -> Fut<'a, Option<SimApp>> {
        Box::pin(self.install_now(id, app))
    }

    fn apps<'a>(&'a self, id: &'a str) -> Fut<'a, Vec<SimApp>> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let listed = self.adb.shell(&serial, "pm list packages -3").await?;
            let packages = listed
                .lines()
                .filter_map(|l| l.trim().strip_prefix("package:"));
            let mut apps: Vec<SimApp> = packages.map(called).collect();
            apps.sort_by(|a, b| a.app_id.cmp(&b.app_id));
            Ok(apps)
        })
    }

    fn launch<'a>(&'a self, id: &'a str, app: &'a str, relaunch: bool) -> Fut<'a, ()> {
        Box::pin(self.launch_now(id, app, relaunch))
    }

    fn terminate<'a>(&'a self, id: &'a str, app: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let script = format!("am force-stop {app}");
            self.adb.shell(&serial, &script).await.map(|_| ())
        })
    }

    fn open_url<'a>(&'a self, id: &'a str, url: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let script = format!("am start -W -a android.intent.action.VIEW -d {}", word(url));
            let opened = self.adb.try_shell(&serial, &script).await?;
            refusal(&opened).map_or(Ok(()), |why| {
                Err(SimError::new(
                    "SIM_BAD_URL",
                    format!("nothing on it opens that address: {why}"),
                ))
            })
        })
    }

    fn set_location<'a>(&'a self, id: &'a str, at: Option<SimPlace>) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.adb.serial(id).await?;
            let at = at.unwrap_or(HOME_PLACE);
            // East first.
            let (east, north) = (
                format!("{:.7}", at.longitude),
                format!("{:.7}", at.latitude),
            );
            self.console(&serial, &["geo", "fix", &east, &north])
                .await
                .map(|_| ())
        })
    }

    fn set_text_size<'a>(&'a self, id: &'a str, size: SimTextSize) -> Fut<'a, ()> {
        Box::pin(async move {
            // The steps of Android's own settings.
            let scale = match size {
                SimTextSize::Small => "0.85",
                SimTextSize::Default => "1.0",
                SimTextSize::Large => "1.15",
                SimTextSize::ExtraLarge => "1.3",
                SimTextSize::Accessibility => "2.0",
            };
            let serial = self.adb.serial(id).await?;
            let script = format!("settings put system font_scale {scale}");
            self.adb.shell(&serial, &script).await.map(|_| ())
        })
    }

    fn set_permission<'a>(
        &'a self,
        id: &'a str,
        app: &'a str,
        permission: SimPermission,
        decision: SimDecision,
    ) -> Fut<'a, ()> {
        Box::pin(self.permission_now(id, app, permission, decision))
    }

    fn push<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> Fut<'a, ()> {
        Box::pin(async {
            Err(SimError::new(
                "SIM_UNSUPPORTED",
                "an Android emulator cannot be handed a push: only Google's servers send them, \
                 to an app that registered there; send one from your own server",
            ))
        })
    }

    fn shake<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(self.shake_now(id))
    }

    fn logs<'a>(&'a self, id: &'a str, app: Option<&'a str>, lines: usize) -> Fut<'a, Vec<String>> {
        Box::pin(self.logs_now(id, app, lines))
    }
}

impl Control for Adb {
    fn type_text<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> Fut<'a, ()> {
        // `Screen::can_type` says the screen types everything here.
        Box::pin(async { Err(failed("this text cannot be typed")) })
    }

    fn lock<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let serial = self.serial(id).await?;
            let script = "if dumpsys power | grep -q mWakefulness=Awake && \
                ! dumpsys window | grep -qE 'mDreamingLockscreen=true|isKeyguardShowing=true'; \
                then input keyevent SLEEP; \
                else input keyevent WAKEUP; wm dismiss-keyguard; fi";
            self.shell(&serial, script).await.map(|_| ())
        })
    }

    fn release<'a>(&'a self, _: &'a str) -> Fut<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// The Android tools, for the platform's three. `run` is the daemon's own folder.
pub fn platform(run: &Path, owner: Owner) -> Platform {
    Platform {
        host: Arc::new(Android {
            adb: Adb::default(),
            owner,
            logs: run.join("android"),
        }),
        screens: Arc::new(Emulators::new(Adb::default())),
        control: Arc::new(Adb::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `adb` with one phone on it, whose recorder runs until it is interrupted. It notes
    /// what it is asked in `said`, and where when that is not the SDK, and pulls nothing until there is a file `pulls`.
    #[cfg(unix)]
    const PHONE: &str = r#"#!/bin/sh
from=$(pwd -P); cd "$ANDROID_HOME"; echo "$*" >> said
[ "$from" = "$(pwd -P)" ] || echo "asked in $from" >> said
case "$*" in
    devices) printf 'List of devices attached\nemulator-5554\tdevice\n';;
    *"emu avd name") echo Phone;;
    *boot_completed*) echo boot-1;;
    *version.sdk*) echo 34;;
    *"sensor get"*) printf 'acceleration = 0:9.77:0.81\r\nOK\r\n';;
    *"geo fix 9"*) printf 'KO: no such place\r\n';;
    *"kill -INT"*) touch interrupted;;
    *screenrecord*) echo 4242; while [ ! -e interrupted ]; do sleep 0.02; done; rm interrupted;;
    *" pull "*) [ -e pulls ] || { echo 'no space left' >&2; exit 1; };;
esac
"#;

    /// Not a test: what `given_a_recording…` runs this program for, with an SDK of its own.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_phone_records() {
        use crate::engine_state::{EngineState, Limits};
        let Some(dir) = std::env::var_os("PU_TEST_PHONE").map(PathBuf::from) else {
            return;
        };
        let said = || std::fs::read_to_string(dir.join("said")).unwrap();
        let state = EngineState::open(&dir, "none", None, Limits::default()).unwrap();
        let owner = Owner::default();
        owner.record_in(state.clone());
        // With nothing there, `adb` is not run: that would start its server.
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let nowhere = Adb { signs: vec![port] };
        assert!(nowhere.running().await.unwrap().is_empty());
        assert!(!dir.join("said").exists());
        let emulator = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let adb = Adb {
            signs: vec![port, emulator.local_addr().unwrap().port()],
        };
        assert_eq!(adb.running().await.unwrap()[0].avd, "Phone");
        let host = Android {
            adb,
            owner,
            logs: dir.join("run"),
        };
        // The person's own sleeps when they set it to.
        host.prepare("Phone", false).await.unwrap();
        assert!(said().contains("WAKEUP") && !said().contains("stayon"));
        host.prepare("Phone", true).await.unwrap();
        assert!(said().contains("stayon true"));
        // Shaken, and then held as it was.
        host.shake("Phone").await.unwrap();
        let moves = said();
        let moves: Vec<_> = moves.lines().filter(|l| l.contains("sensor set")).collect();
        assert_eq!(moves.len(), PUSHES + 1);
        assert!(moves[0].ends_with("acceleration 25.000:9.770:0.810"));
        assert!(moves[PUSHES].ends_with("acceleration 0.000:9.770:0.810"));
        // The console ends well when it refuses, too.
        let at = |longitude| SimPlace {
            latitude: -33.861,
            longitude,
        };
        host.set_location("Phone", Some(at(151.209))).await.unwrap();
        assert!(said().contains("geo fix 151.2090000 -33.8610000"));
        let refused = host.set_location("Phone", Some(at(9.0))).await.unwrap_err();
        assert_eq!(refused.message, "no such place");
        let to = dir.join("new.mp4");
        let recording = host.record("Phone", &to).await.unwrap();
        // Neither the daemon's death nor its own leaves it running for good.
        assert_eq!(state.owned_processes().await.unwrap().len(), 1);
        assert!(said().contains("--time-limit 1800 "), "{}", said());
        // The phone's copy is the only one until it was pulled.
        let error = recording.finish().await.unwrap_err();
        assert!(
            error.message.contains("/data/local/tmp/pu-"),
            "{}",
            error.message
        );
        assert!(!said().contains("rm -f /data/local/tmp/pu-"));
        std::fs::write(dir.join("pulls"), "").unwrap();
        let recording = host.record("Phone", &to).await.unwrap();
        recording.finish().await.unwrap();
        assert!(said().contains("rm -f /data/local/tmp/pu-"));
        assert!(state.owned_processes().await.unwrap().is_empty());
        assert!(!said().contains("asked in"), "{}", said());
        println!("it recorded");
    }

    #[cfg(unix)]
    #[test]
    fn given_a_recording_should_be_the_daemons_own_and_have_an_end() {
        use std::os::unix::fs::PermissionsExt;
        let sdk = tempfile::tempdir().unwrap();
        for (tool, script) in [("platform-tools/adb", PHONE), ("emulator/emulator", "")] {
            let tool = sdk.path().join(tool);
            std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
            std::fs::write(&tool, script).unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let output = pu_core::process::command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sim::android::tests::a_phone_records",
                "--nocapture",
            ])
            .env("PU_TEST_PHONE", sdk.path())
            .env("ANDROID_HOME", sdk.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        let why = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("it recorded"), "{said}{why}");
    }

    fn image() -> [String; 3] {
        ["android-35", "google_apis", "x86_64"].map(Into::into)
    }

    #[test]
    fn given_a_made_phone_should_list_it_and_never_take_anothers_place() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(make_avd(dir.path(), &image()).unwrap(), AVD);
        assert_eq!(make_avd(dir.path(), &image()).unwrap(), "PurePoint_Phone_2");
        let mut listed = avds(dir.path());
        listed.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(listed.len(), 2);
        assert_eq!((listed[0].id.as_str(), &*listed[0].name), (AVD, NAME));
        assert_eq!(listed[0].os_version, "API 35");
        // A watch is no phone.
        let place = dir.path().join("PurePoint_Phone_2.avd/config.ini");
        std::fs::write(place, "tag.id=android-wear\n").unwrap();
        assert_eq!(avds(dir.path()).len(), 1);
    }

    #[test]
    fn given_installed_images_should_take_the_newest_for_this_machine() {
        let sdk = tempfile::tempdir().unwrap();
        let abi = config_abi();
        for image in [
            format!("android-9/default/{abi}"),
            format!("android-35/google_apis/{abi}"),
            format!("android-35/google_apis_playstore/{abi}"),
            format!("android-36/android-tv/{abi}"),
            "android-36/google_apis/other".into(),
            format!("android-Baklava/google_apis/{abi}"),
        ] {
            let folder = sdk.path().join("system-images").join(image);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("system.img"), "").unwrap();
        }
        let newest = newest_image(sdk.path()).unwrap();
        assert_eq!(newest[..2], ["android-35", "google_apis_playstore"]);
        assert!(api("android-36.1") > api("android-36"));
        assert_eq!(newest_image(&sdk.path().join("none")), None);
    }

    fn config_abi() -> &'static str {
        if cfg!(target_arch = "aarch64") {
            "arm64-v8a"
        } else {
            "x86_64"
        }
    }

    #[test]
    fn given_no_settings_should_look_where_adb_finds_emulators() {
        let signs = Adb::default().signs;
        assert_eq!(signs.len(), 17);
        assert_eq!((signs[1], signs[16]), (5554, 5584));
    }

    #[test]
    fn given_what_adb_lists_should_take_only_emulators() {
        let listed = "List of devices attached\nemulator-5554\tdevice\n\
            emulator-5556\toffline\nR58M12\tdevice\n\n";
        let serials = serials(listed);
        assert_eq!(serials.len(), 2);
        assert_eq!(serials[0], ("emulator-5554".into(), true));
        assert!(!serials[1].1);
    }

    #[test]
    fn given_what_android_says_should_read_the_screen_the_app_and_its_user() {
        let said = "Physical size: 1080x2400\nOverride size: 720x1600\nPhysical density: 320\n";
        assert_eq!(panel(said), Some(((720.0, 1600.0), 2.0)));
        assert_eq!(panel("error"), None);
        let said = "  topResumedActivity=ActivityRecord{a1 u0 com.example.app/.Main t12}";
        assert_eq!(front(said).as_deref(), Some("com.example.app"));
        assert_eq!(front(""), None);
        let listed = "package:com.a.b uid:10200\npackage:com.a uid:10100\n";
        assert_eq!(uid(listed, "com.a"), Some("10100"));
        assert_eq!(uid(listed, "com"), None);
    }

    #[test]
    fn given_an_install_should_find_the_package_changed_last() {
        let dump = "  Package [com.a] (1):\n    lastUpdateTime=2026-01-02 10:00:00\n\
              Package [com.b] (2):\n    lastUpdateTime=2026-01-03 09:00:00\n\
              Package [com.c] (3):\n    lastUpdateTime=2025-12-31 23:00:00\n";
        assert_eq!(newest_package(dump).as_deref(), Some("com.b"));
    }

    #[test]
    fn given_an_older_android_should_leave_out_the_names_it_does_not_know() {
        let photos = |version| permissions(SimPermission::Photos, version);
        assert_eq!(photos(32), ["READ_EXTERNAL_STORAGE"]);
        assert_eq!(photos(33).len(), 3);
        assert!(!photos(33).contains(&"READ_MEDIA_VISUAL_USER_SELECTED"));
        assert_eq!(photos(34).len(), 4);
        assert!(permissions(SimPermission::Notifications, 32).is_empty());
    }

    #[test]
    fn given_a_permission_should_settle_only_what_the_app_asks_for() {
        let dump = "  Package [com.a] (1):\n    declared permissions:\n      android.permission.CAMERA: prot=normal\n    \
            requested permissions:\n      android.permission.INTERNET\n      \
            android.permission.READ_CONTACTS\n      \
            android.permission.READ_EXTERNAL_STORAGE: restricted=true\n    \
            install permissions:\n      android.permission.RECORD_AUDIO: granted=true\n";
        let asked = |permission| asked_for(dump, &permissions(permission, 34));
        assert_eq!(asked(SimPermission::Contacts), ["READ_CONTACTS"]);
        assert_eq!(asked(SimPermission::Photos), ["READ_EXTERNAL_STORAGE"]);
        assert!(asked(SimPermission::Camera).is_empty());
        assert!(asked(SimPermission::Microphone).is_empty());
        let settle = |decision| settle("com.a", &["CAMERA"], decision);
        let to = "com.a android.permission.CAMERA";
        assert_eq!(settle(SimDecision::Grant), format!("pm grant {to}"));
        for (decision, flags) in [(SimDecision::Revoke, "set"), (SimDecision::Reset, "clear")] {
            let script = settle(decision);
            assert!(
                script.starts_with(&format!("pm revoke {to} && ")),
                "{script}"
            );
            let flags = format!("pm {flags}-permission-flags {to} user-set user-fixed");
            assert!(script.contains(&flags), "{script}");
        }
    }

    #[test]
    fn given_what_the_console_says_should_read_how_the_phone_is_held() {
        let said = "acceleration = 0:9.77622:-0.813417\r\nOK\r\n";
        assert_eq!(acceleration(said), Some([0.0, 9.77622, -0.813417]));
        assert_eq!(acceleration("KO: unknown sensor"), None);
    }

    #[test]
    fn given_a_word_for_the_shell_should_keep_it_one_word() {
        assert_eq!(word("a'; reboot; '$x"), r"'a'\''; reboot; '\''$x'");
    }

    #[test]
    fn given_an_emulator_that_ended_should_say_what_was_wrong() {
        let log = "INFO | hello\nERROR | x86_64 emulation needs KVM\nINFO | bye\n";
        assert_eq!(complaint(log), "ERROR | x86_64 emulation needs KVM");
        assert_eq!(complaint("only this\n"), "only this");
    }
}

//! iOS simulators through Xcode's own `simctl`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::{
    SimApp, SimAppearance, SimButton, SimDecision, SimPermission, SimPlace, SimPlatform,
    SimTextSize,
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use super::kit::Kits;
use super::procs::{self, Output, Owner, Recorded};
use super::seams::{Fut, Host, Machine, Recording};
use super::{SimError, SimResult};

const QUICK: Duration = Duration::from_secs(60);
/// The first boot of a new simulator prepares its data, which takes minutes on a busy Mac.
const BOOT: Duration = Duration::from_secs(10 * 60);
const INSTALL: Duration = Duration::from_secs(5 * 60);
const RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-";
/// How far back `logs` looks: reading more takes `log` too long.
const LOG_WINDOW: &str = "5m";
const IPHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone";
const NAME: &str = "PurePoint iPhone";
/// A program of the hub's that runs on the simulator and settles permissions. `simctl privacy`
/// has no notifications, and grants photos in an old form that apps do not see.
const PERMISSIONS: &str = "expo-device-hub/vendor/serve-sim/dist/simperm/serve-sim-permissions";

/// The Xcode in use: the selected one, or the one in Applications when only the command
/// line tools are selected.
pub fn developer_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let chosen = [
        std::env::var_os("DEVELOPER_DIR").map(PathBuf::from),
        std::fs::read_link("/var/db/xcode_select_link").ok(),
        Some("/Applications/Xcode.app/Contents/Developer".into()),
    ];
    let has_simctl = |dir: &PathBuf| dir.join("usr/bin/simctl").exists();
    chosen.into_iter().flatten().find(has_simctl)
}

pub struct Simctl {
    owner: Owner,
    kits: Arc<Kits>,
    /// Screen sizes in points, which never change.
    sizes: Mutex<HashMap<String, (f64, f64)>>,
}

#[derive(Deserialize)]
struct Devices {
    devices: HashMap<String, Vec<Device>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    udid: String,
    name: String,
    state: String,
    #[serde(default)]
    device_type_identifier: String,
    #[serde(default)]
    is_available: bool,
}

#[derive(Deserialize)]
struct Runtimes {
    runtimes: Vec<Runtime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Runtime {
    identifier: String,
    version: String,
    #[serde(default)]
    is_available: bool,
    #[serde(default)]
    supported_device_types: Vec<DeviceType>,
}

#[derive(Deserialize)]
struct DeviceType {
    name: String,
    identifier: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct Installed {
    #[serde(rename = "CFBundleDisplayName")]
    display_name: Option<String>,
    #[serde(rename = "CFBundleName")]
    name: Option<String>,
    #[serde(rename = "CFBundleExecutable")]
    executable: Option<String>,
    application_type: Option<String>,
}

/// The simulators `simctl list -j devices` tells of, all with no boot yet.
fn machines(json: &[u8]) -> SimResult<Vec<Machine>> {
    let listed: Devices = serde_json::from_slice(json).map_err(unreadable)?;
    let mut machines = Vec::new();
    for (runtime, devices) in listed.devices {
        let Some(version) = runtime.strip_prefix(RUNTIME) else {
            continue;
        };
        for device in devices.into_iter().filter(|d| d.is_available) {
            machines.push(Machine {
                id: device.udid,
                name: device.name,
                os_version: version.replace('-', "."),
                on: device.state == "Booted",
                starting: device.state == "Booting",
                iphone: device.device_type_identifier.starts_with(IPHONE),
                boot: None,
            });
        }
    }
    Ok(machines)
}

/// The newest iOS and its newest plain iPhone, as `simctl create` wants them.
fn newest(json: &[u8]) -> SimResult<(String, String)> {
    let listed: Runtimes = serde_json::from_slice(json).map_err(unreadable)?;
    let version = |runtime: &Runtime| -> Vec<u32> {
        let parts = runtime.version.split('.');
        parts.map(|part| part.parse().unwrap_or(0)).collect()
    };
    let runtime = listed
        .runtimes
        .iter()
        .filter(|r| r.is_available && r.identifier.starts_with(RUNTIME))
        .max_by_key(|r| version(r))
        .ok_or_else(|| {
            SimError::new(
                "SIM_UNAVAILABLE",
                "Xcode has no iOS simulator yet: add one in Xcode > Settings > Components",
            )
        })?;
    let plain = |t: &&DeviceType| -> Option<u32> { t.name.strip_prefix("iPhone ")?.parse().ok() };
    let types = &runtime.supported_device_types;
    let phone = types
        .iter()
        .filter(|t| plain(t).is_some())
        .max_by_key(plain)
        .or_else(|| types.iter().find(|t| t.name.starts_with("iPhone")))
        .ok_or_else(|| SimError::new("SIM_UNAVAILABLE", "Xcode has no iPhone simulator"))?;
    Ok((phone.identifier.clone(), runtime.identifier.clone()))
}

/// Width and height in points of the built-in screen, from `simctl io enumerate`.
fn points(ports: &str) -> Option<(f64, f64)> {
    let screen = ports
        .split("Port:")
        .find(|port| port.contains("Screen Type: Integrated"))?;
    let after = |name: &str| Some(screen.split_once(name)?.1.lines().next()?.trim());
    let (width, height) = after("Pixel Size:")?
        .trim_matches(|c| "{}".contains(c))
        .split_once(',')?;
    let scale: f64 = after("Preferred UI Scale:")?.parse().ok()?;
    let point = |pixels: &str| Some(pixels.trim().parse::<f64>().ok()? / scale);
    (scale > 0.0).then_some((point(width)?, point(height)?))
}

/// What `log show` printed, without its own remarks: the last `lines`.
fn log_lines(text: &str, lines: usize) -> Vec<String> {
    let said: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with("Timestamp ") && !line.starts_with("getpwuid_r"))
        .collect();
    let from = said.len().saturating_sub(lines);
    said[from..]
        .iter()
        .map(|line| (*line).to_string())
        .collect()
}

fn unreadable(error: serde_json::Error) -> SimError {
    SimError::new(
        "SIM_FAILED",
        format!("Xcode's simctl said something unexpected: {error}"),
    )
}

fn refused(output: &Output) -> SimError {
    SimError::new("SIM_FAILED", output.complaint())
}

fn tool(program: &str) -> Command {
    let mut command = Command::from(pu_core::process::command(program));
    if let Some(dir) = developer_dir() {
        command.env("DEVELOPER_DIR", dir);
    }
    command
}

fn no_app(app: &str) -> SimError {
    SimError::new(
        "SIM_NO_APP",
        format!("{app} is not installed (`pu sim apps`)"),
    )
}

/// `simctl` takes settings for apps that are not there, and says nothing.
async fn has(id: &str, app: &str) -> SimResult<()> {
    match installed(id).await?.contains_key(app) {
        true => Ok(()),
        false => Err(no_app(app)),
    }
}

/// How the system names a size. The steps are those of Android's font sizes: 0.85, 1, 1.15,
/// 1.3 and 2 times the usual.
fn category(size: SimTextSize) -> &'static str {
    match size {
        SimTextSize::Small => "small",
        SimTextSize::Default => "large",
        SimTextSize::Large => "extra-large",
        SimTextSize::ExtraLarge => "extra-extra-extra-large",
        SimTextSize::Accessibility => "accessibility-large",
    }
}

/// What the program of [`PERMISSIONS`] calls it: a kind, and that kind's service. Not the
/// location, which another part of the system keeps.
fn service(permission: SimPermission) -> Option<(&'static str, Option<&'static str>)> {
    let service = match permission {
        SimPermission::Notifications => return Some(("notifications", None)),
        SimPermission::Location => return None,
        SimPermission::Camera => "kTCCServiceCamera",
        SimPermission::Microphone => "kTCCServiceMicrophone",
        SimPermission::Photos => "kTCCServicePhotos",
        SimPermission::Contacts => "kTCCServiceAddressBook",
        SimPermission::Calendar => "kTCCServiceCalendar",
    };
    Some(("tcc", Some(service)))
}

async fn try_simctl(args: &[&str], patience: Duration) -> SimResult<Output> {
    let mut command = tool("/usr/bin/xcrun");
    command.arg("simctl").args(args);
    procs::run(command, patience).await
}

async fn simctl(args: &[&str], patience: Duration) -> SimResult<Output> {
    let output = try_simctl(args, patience).await?;
    if output.ok {
        Ok(output)
    } else {
        Err(refused(&output))
    }
}

/// `plist` (a file) as JSON.
/// Whether the screen of `id` is off, which an always-on one is not yet while it dims.
pub async fn screen_is_off(id: &str) -> SimResult<bool> {
    let name = "com.apple.springboard.hasBlankedScreen";
    let args = ["spawn", id, "notifyutil", "-g", name];
    let output = simctl(&args, Duration::from_secs(10)).await?;
    let said = String::from_utf8_lossy(&output.stdout);
    Ok(said.split_whitespace().last() == Some("1"))
}

async fn as_json(plist: &Path) -> SimResult<Vec<u8>> {
    let mut command = tool("/usr/bin/plutil");
    command.args(["-convert", "json", "-o", "-"]).arg(plist);
    let output = procs::run(command, QUICK).await?;
    if output.ok {
        Ok(output.stdout)
    } else {
        Err(refused(&output))
    }
}

async fn installed(id: &str) -> SimResult<HashMap<String, Installed>> {
    let listed = simctl(&["listapps", id], QUICK).await?.stdout;
    let file = tempfile::NamedTempFile::new().map_err(super::files::unwritable)?;
    std::fs::write(file.path(), listed).map_err(super::files::unwritable)?;
    serde_json::from_slice(&as_json(file.path()).await?).map_err(unreadable)
}

impl Installed {
    fn called(self, app_id: String) -> SimApp {
        let name = self.display_name.or(self.name);
        SimApp {
            name: name.filter(|n| !n.is_empty()).unwrap_or(app_id.clone()),
            app_id,
        }
    }
}

/// The one app folder in an unpacked `.ipa`.
fn payload(unpacked: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(unpacked.join("Payload")).ok()?;
    let mut paths = entries.filter_map(|entry| Some(entry.ok()?.path()));
    paths.find(|path| path.extension().is_some_and(|end| end == "app"))
}

struct Filming {
    child: Child,
    owner: Owner,
    recorded: Recorded,
}

impl Recording for Filming {
    fn finish(mut self: Box<Self>) -> Fut<'static, ()> {
        Box::pin(async move {
            // It writes the file's end when interrupted, as with Control-C.
            #[cfg(unix)]
            if let Some(pid) = self.child.id().and_then(|pid| i32::try_from(pid).ok()) {
                let pid = nix::unistd::Pid::from_raw(pid);
                let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT);
            }
            let ended = tokio::time::timeout(QUICK, self.child.wait()).await;
            if ended.is_err() {
                let _ = self.child.kill().await;
            }
            self.owner.forget(self.recorded).await;
            match ended {
                Ok(Ok(_)) => Ok(()),
                _ => Err(SimError::new("SIM_FAILED", "the recording did not finish")),
            }
        })
    }
}

impl Simctl {
    pub fn new(owner: Owner, kits: Arc<Kits>) -> Self {
        Self {
            owner,
            kits,
            sizes: Mutex::default(),
        }
    }

    async fn list_now(&self) -> SimResult<Vec<Machine>> {
        let mut machines = machines(&simctl(&["list", "-j", "devices"], QUICK).await?.stdout)?;
        let on: Vec<&mut Machine> = machines.iter_mut().filter(|m| m.on).collect();
        let marks = on
            .iter()
            .map(|m| ["launchd_sim".into(), format!("/Devices/{}/", m.id)])
            .collect();
        for (machine, boot) in on.into_iter().zip(procs::boots(marks).await) {
            machine.boot = boot;
        }
        Ok(machines)
    }

    async fn permission_now(
        &self,
        id: &str,
        app: &str,
        permission: SimPermission,
        decision: SimDecision,
    ) -> SimResult<()> {
        has(id, app).await?;
        let to = match decision {
            SimDecision::Grant => "grant",
            SimDecision::Revoke => "revoke",
            SimDecision::Reset => "reset",
        };
        let Some((kind, service)) = service(permission) else {
            simctl(&["privacy", id, to, "location", app], QUICK).await?;
            return Ok(());
        };
        let program = self.kits.installed()?.module(PERMISSIONS);
        let program = program.to_string_lossy();
        let mut args = vec!["spawn", id, &program, kind, to, app];
        if let Some(service) = service {
            // Before it a value, which none of these has.
            args.extend(["", service]);
        }
        let done = try_simctl(&args, QUICK).await?;
        if done.ok {
            return Ok(());
        }
        let why = done.complaint();
        Err(match why.contains("unavailable on this Simulator") {
            true => SimError::new("SIM_UNSUPPORTED", format!("this iOS cannot do it: {why}")),
            false => SimError::new("SIM_FAILED", why),
        })
    }

    async fn record_now(&self, id: &str, to: &Path) -> SimResult<Box<dyn Recording>> {
        let mut command = tool("/usr/bin/xcrun");
        command
            .args(["simctl", "io", id, "recordVideo", "--codec", "h264"])
            .arg(to)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let failed = |why: String| SimError::new("SIM_FAILED", format!("could not record: {why}"));
        let mut child = command.spawn().map_err(|e| failed(e.to_string()))?;
        let recorded = match child.id() {
            Some(pid) => self.owner.record(pid).await,
            None => Recorded::default(),
        };
        let mut said = BufReader::new(child.stderr.take().expect("piped")).lines();
        let started = tokio::time::timeout(QUICK, async {
            let mut last = String::new();
            while let Ok(Some(line)) = said.next_line().await {
                if line.contains("Recording started") {
                    return Ok(());
                }
                last = line;
            }
            Err(last)
        });
        match started.await {
            Ok(Ok(())) => {
                // Kept read, or a full pipe would stop it.
                tokio::spawn(async move { while let Ok(Some(_)) = said.next_line().await {} });
                Ok(Box::new(Filming {
                    child,
                    owner: self.owner.clone(),
                    recorded,
                }))
            }
            other => {
                let _ = child.kill().await;
                self.owner.forget(recorded).await;
                Err(failed(match other {
                    Ok(Err(why)) => why,
                    _ => "it did not start".into(),
                }))
            }
        }
    }
}

impl Host for Simctl {
    fn platform(&self) -> SimPlatform {
        SimPlatform::Ios
    }

    fn missing(&self) -> Option<String> {
        if !cfg!(target_os = "macos") {
            return Some("iOS simulators run only on a Mac with Xcode.".into());
        }
        developer_dir().is_none().then(|| {
            "iOS simulators need Xcode: install it from the App Store and open it once.".into()
        })
    }

    fn buttons(&self) -> Vec<SimButton> {
        super::buttons(SimPlatform::Ios)
    }

    fn list(&self) -> Fut<'_, Vec<Machine>> {
        Box::pin(self.list_now())
    }

    fn create(&self) -> Fut<'_, String> {
        Box::pin(async {
            let runtimes = simctl(&["list", "-j", "runtimes"], QUICK).await?;
            let (phone, runtime) = newest(&runtimes.stdout)?;
            let made = simctl(&["create", NAME, &phone, &runtime], QUICK).await?;
            Ok(made.text().trim().to_string())
        })
    }

    fn boot<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            // One already on or on its way is fine: what counts is that it gets there.
            let boot = try_simctl(&["boot", id], BOOT).await?;
            if !boot.ok && !boot.stderr.contains("current state: Boot") {
                return Err(refused(&boot));
            }
            simctl(&["bootstatus", id], BOOT).await.map(|_| ())
        })
    }

    fn shutdown<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let off = try_simctl(&["shutdown", id], QUICK).await?;
            if off.ok || off.stderr.contains("current state: Shutdown") {
                return Ok(());
            }
            Err(refused(&off))
        })
    }

    fn prepare<'a>(&'a self, id: &'a str, _: bool) -> Fut<'a, ()> {
        Box::pin(async move {
            // Without the first two an app started later has an empty outline; Xcode's own
            // tests turn them on too. The rest would change what is typed: straight quotes
            // into curly ones, `--` into a dash.
            let set = |domain: &'static str, key: &'static str, to: &'static str| async move {
                let args = ["spawn", id, "defaults", "write", domain, key, "-bool", to];
                simctl(&args, QUICK).await
            };
            let (access, typing) = ("com.apple.Accessibility", "com.apple.keyboard.preferences");
            tokio::try_join!(
                set(access, "AccessibilityEnabled", "true"),
                set(access, "ApplicationAccessibilityEnabled", "true"),
                set(typing, "SmartQuotesEnabled", "false"),
                set(typing, "KeyboardAutocorrection", "false"),
                set(typing, "KeyboardAutocapitalization", "false"),
                set(typing, "KeyboardPeriodShortcut", "false"),
            )?;
            // Written is not told: a home screen that had read them before, as on a slow
            // first boot, would never have an outline.
            let told =
                ["cache.app.ax", "cache.ax"].map(|what| format!("com.apple.accessibility.{what}"));
            simctl(
                &["spawn", id, "notifyutil", "-p", &told[0], "-p", &told[1]],
                QUICK,
            )
            .await?;
            Ok(())
        })
    }

    fn size<'a>(&'a self, id: &'a str) -> Fut<'a, (f64, f64)> {
        Box::pin(async move {
            let known = super::lock(&self.sizes).get(id).copied();
            if let Some(size) = known {
                return Ok(size);
            }
            let ports = simctl(&["io", id, "enumerate"], QUICK).await?.text();
            let size = points(&ports).ok_or_else(|| {
                SimError::new("SIM_FAILED", "Xcode did not say how large the screen is")
            })?;
            super::lock(&self.sizes).insert(id.into(), size);
            Ok(size)
        })
    }

    fn appearance<'a>(&'a self, id: &'a str) -> Fut<'a, SimAppearance> {
        Box::pin(async move {
            let said = simctl(&["ui", id, "appearance"], QUICK).await?.text();
            Ok(match said.trim() {
                "dark" => SimAppearance::Dark,
                _ => SimAppearance::Light,
            })
        })
    }

    fn set_appearance<'a>(&'a self, id: &'a str, appearance: SimAppearance) -> Fut<'a, ()> {
        Box::pin(async move {
            let to = match appearance {
                SimAppearance::Light => "light",
                SimAppearance::Dark => "dark",
            };
            simctl(&["ui", id, "appearance", to], QUICK).await?;
            Ok(())
        })
    }

    fn screenshot<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, ()> {
        Box::pin(async move {
            let to = to.to_string_lossy();
            simctl(&["io", id, "screenshot", "--type=png", &to], QUICK).await?;
            Ok(())
        })
    }

    fn record<'a>(&'a self, id: &'a str, to: &'a Path) -> Fut<'a, Box<dyn Recording>> {
        Box::pin(self.record_now(id, to))
    }

    fn install<'a>(&'a self, id: &'a str, app: &'a Path) -> Fut<'a, Option<SimApp>> {
        Box::pin(async move {
            let ends = |end: &str| app.extension().is_some_and(|e| e.eq_ignore_ascii_case(end));
            let unpacked = tempfile::tempdir().map_err(super::files::unwritable)?;
            let bundle = if ends("ipa") && app.is_file() {
                let mut unpack = tool("/usr/bin/ditto");
                unpack.args(["-x", "-k"]).arg(app).arg(unpacked.path());
                let output = procs::run(unpack, INSTALL).await?;
                payload(unpacked.path())
                    .filter(|_| output.ok)
                    .ok_or_else(|| SimError::new("SIM_BAD_APP", "that .ipa holds no app"))?
            } else if ends("app") && app.is_dir() {
                app.to_path_buf()
            } else {
                return Err(SimError::new(
                    "SIM_BAD_APP",
                    "an iOS app is a .app folder built for the simulator, or an .ipa",
                ));
            };
            simctl(&["install", id, &bundle.to_string_lossy()], INSTALL).await?;
            let mut read = tool("/usr/bin/plutil");
            read.args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
                .arg(bundle.join("Info.plist"));
            let app_id = match procs::run(read, QUICK).await {
                Ok(output) if output.ok => output.text().trim().to_string(),
                _ => return Ok(None),
            };
            // It is installed by now, whatever listing them says.
            let app = installed(id)
                .await
                .ok()
                .and_then(|mut apps| apps.remove(&app_id));
            Ok(app.map(|app| app.called(app_id)))
        })
    }

    fn apps<'a>(&'a self, id: &'a str) -> Fut<'a, Vec<SimApp>> {
        Box::pin(async move {
            let theirs = |app: &Installed| app.application_type.as_deref() == Some("User");
            let mut apps: Vec<SimApp> = installed(id)
                .await?
                .into_iter()
                .filter(|(app_id, app)| theirs(app) && app_id != super::agent_device::RUNNER)
                .map(|(app_id, app)| app.called(app_id))
                .collect();
            apps.sort_by_key(|app| (app.name.to_lowercase(), app.app_id.clone()));
            Ok(apps)
        })
    }

    fn launch<'a>(&'a self, id: &'a str, app: &'a str, relaunch: bool) -> Fut<'a, ()> {
        Box::pin(async move {
            let mut args = vec!["launch"];
            if relaunch {
                args.push("--terminate-running-process");
            }
            args.extend([id, app]);
            let launched = try_simctl(&args, QUICK).await?;
            if launched.ok {
                return Ok(());
            }
            has(id, app).await?;
            Err(refused(&launched))
        })
    }

    fn terminate<'a>(&'a self, id: &'a str, app: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let ended = try_simctl(&["terminate", id, app], QUICK).await?;
            if ended.ok || ended.stderr.contains("found nothing to terminate") {
                return Ok(());
            }
            Err(refused(&ended))
        })
    }

    fn open_url<'a>(&'a self, id: &'a str, url: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            let opened = try_simctl(&["openurl", id, url], QUICK).await?;
            if opened.ok {
                return Ok(());
            }
            Err(SimError::new(
                "SIM_BAD_URL",
                format!("nothing on it opens that address: {}", opened.complaint()),
            ))
        })
    }

    fn set_location<'a>(&'a self, id: &'a str, at: Option<SimPlace>) -> Fut<'a, ()> {
        Box::pin(async move {
            match at {
                Some(SimPlace {
                    latitude,
                    longitude,
                }) => {
                    let at = format!("{latitude:.7},{longitude:.7}");
                    simctl(&["location", id, "set", &at], QUICK).await?;
                }
                None => {
                    simctl(&["location", id, "clear"], QUICK).await?;
                }
            }
            Ok(())
        })
    }

    fn set_text_size<'a>(&'a self, id: &'a str, size: SimTextSize) -> Fut<'a, ()> {
        Box::pin(async move {
            simctl(&["ui", id, "content_size", category(size)], QUICK).await?;
            Ok(())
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

    fn push<'a>(&'a self, id: &'a str, app: &'a str, payload: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            has(id, app).await?;
            let mut command = tool("/usr/bin/xcrun");
            command.args(["simctl", "push", id, app, "-"]);
            let sent = procs::run_fed(command, payload, QUICK).await?;
            if sent.ok { Ok(()) } else { Err(refused(&sent)) }
        })
    }

    fn shake<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            // What the Simulator app's own Shake says to the phone.
            let shake = "com.apple.UIKit.SimulatorShake";
            simctl(&["spawn", id, "notifyutil", "-p", shake], QUICK).await?;
            Ok(())
        })
    }

    fn logs<'a>(&'a self, id: &'a str, app: Option<&'a str>, lines: usize) -> Fut<'a, Vec<String>> {
        Box::pin(async move {
            let mut args = vec!["spawn", id, "log", "show", "--style", "compact"];
            args.extend(["--last", LOG_WINDOW]);
            let predicate;
            if let Some(app) = app {
                let found = installed(id).await?.remove(app);
                let process = found.and_then(|a| a.executable);
                let process = process.ok_or_else(|| no_app(app))?;
                let process = process.replace('\\', "\\\\").replace('"', "\\\"");
                predicate = format!("process == \"{process}\"");
                args.extend(["--predicate", &predicate]);
            }
            Ok(log_lines(&simctl(&args, QUICK).await?.text(), lines))
        })
    }
}

/// The iOS tools, for the platform's three.
pub fn host(owner: Owner, kits: Arc<Kits>) -> Arc<dyn Host> {
    Arc::new(Simctl::new(owner, kits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_what_simctl_lists_should_take_usable_ios_simulators() {
        let json = br#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-26-3":[
                {"udid":"A","name":"Mine","state":"Booted","isAvailable":true,
                 "deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-17"},
                {"udid":"D","name":"iPhone, not","state":"Shutdown","isAvailable":true,
                 "deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPad-A16"},
                {"udid":"B","name":"Broken","state":"Shutdown","isAvailable":false}],
            "com.apple.CoreSimulator.SimRuntime.watchOS-26-2":[
                {"udid":"C","name":"Watch","state":"Shutdown","isAvailable":true}]}}"#;
        let listed = machines(json).unwrap();
        let seen: Vec<_> = listed.iter().map(|m| (&*m.id, m.on, m.iphone)).collect();
        assert_eq!(seen, [("A", true, true), ("D", false, false)]);
        assert_eq!(listed[0].os_version, "26.3");
    }

    #[test]
    fn given_a_permission_should_know_who_keeps_it() {
        assert_eq!(service(SimPermission::Location), None);
        assert_eq!(
            service(SimPermission::Notifications),
            Some(("notifications", None))
        );
        assert_eq!(
            service(SimPermission::Contacts),
            Some(("tcc", Some("kTCCServiceAddressBook")))
        );
    }

    #[test]
    fn given_the_runtimes_should_make_the_newest_plain_iphone_on_the_newest_ios() {
        let json = br#"{"runtimes":[
            {"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-9-0","version":"9.0","isAvailable":true,
             "supportedDeviceTypes":[{"name":"iPhone 6","identifier":"t6"}]},
            {"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-26-3","version":"26.3.1","isAvailable":true,
             "supportedDeviceTypes":[{"name":"iPhone 17 Pro","identifier":"p17"},
                {"name":"iPhone 17","identifier":"t17"},{"name":"iPhone 16","identifier":"t16"},
                {"name":"iPad Air","identifier":"i"}]},
            {"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-27-0","version":"27.0","isAvailable":false}]}"#;
        let (phone, runtime) = newest(json).unwrap();
        assert_eq!((phone.as_str(), &runtime[RUNTIME.len()..]), ("t17", "26-3"));
        let none = newest(br#"{"runtimes":[]}"#).unwrap_err();
        assert_eq!(none.code, "SIM_UNAVAILABLE");
    }

    #[test]
    fn given_the_ports_should_read_the_built_in_screen_in_points() {
        let ports = "Port:\n  Screen Type: External\n  Pixel Size: {1, 1}\n  Preferred UI Scale: 1\n\
            Port:\n  Pixel Size: {1206, 2622}\n  Preferred UI Scale: 3\n  Screen Type: Integrated\n";
        assert_eq!(points(ports), Some((402.0, 874.0)));
        assert_eq!(points("Port:\n Screen Type: Integrated\n"), None);
    }

    #[test]
    fn given_a_log_should_drop_its_remarks_and_keep_the_last_lines() {
        let log = "getpwuid_r did not find\nTimestamp   Ty Process\none\ntwo\nthree\n";
        assert_eq!(log_lines(log, 2), ["two", "three"]);
        assert_eq!(log_lines(log, 9), ["one", "two", "three"]);
    }
}

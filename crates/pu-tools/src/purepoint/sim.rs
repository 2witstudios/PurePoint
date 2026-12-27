//! The `sim_*` tools: phones and tablets the machine runs. The daemon gives an
//! agent the one it opened, so naming it is only needed for a second one.

use std::time::Duration;

use pu_core::protocol::{
    Request, Response, SimAppearance, SimButton, SimDecision, SimDirection, SimDriver, SimInfo,
    SimOp, SimOrientation, SimPermission, SimPlace, SimPlatform, SimPoint, SimPower, SimTarget,
    SimTextSize, WorkspaceCommand,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::place::Place;
use super::{Failure, LIST_SIZE, Outcome, PATIENCE, READ_SIZE, Session, clip};
use crate::Error;
use crate::ops::agent::unexpected;

/// How long the screen has to change after a touch.
const SETTLE: Duration = Duration::from_millis(500);
/// Log lines shown when it isn't said how many.
const LINES: u32 = 100;
/// The most of one, in characters.
const LINE: usize = 2000;
/// Between two looks at one that is starting.
const LOOK: Duration = Duration::from_secs(1);

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

fn missing(field: &str) -> Failure {
    wrong(
        format!("this action takes `{field}`"),
        "Add it and call again.",
    )
}

/// One simulator, or the one this agent opened, and how to ask for it.
struct Phone {
    place: Place,
    caller: Option<String>,
    /// As the daemon there knows it.
    id: Option<String>,
    /// [`Session::due`].
    due: Instant,
}

impl Session {
    async fn phone(&self, sim: Option<&str>) -> Result<Phone, Failure> {
        let (place, id) = match sim {
            Some(sim) => {
                let (place, id) = self.at(sim).await?;
                (place, Some(id.to_owned()))
            }
            None => (self.place(None).await?, None),
        };
        Ok(self.phone_at(place, id))
    }

    fn phone_at(&self, place: Place, id: Option<String>) -> Phone {
        // Another machine's daemon doesn't run this agent, so there it asks
        // as the person.
        let caller = self.agent().filter(|_| !place.route.is_remote());
        Phone {
            caller: caller.map(str::to_owned),
            place,
            id,
            due: self.due,
        }
    }
}

impl Phone {
    /// Ask on its own, so that what was begun goes on when this call gives
    /// up: the first look at a screen, or an install, can take minutes.
    async fn ask(&self, op: SimOp) -> Result<Response, Failure> {
        self.ask_until(op, self.due).await
    }

    async fn ask_until(&self, op: SimOp, due: Instant) -> Result<Response, Failure> {
        let request = Request::Sim {
            project_root: self.place.project.clone(),
            caller: self.caller.clone(),
            op,
        };
        let daemon = self.place.daemon();
        let asked = crate::client::same_call(async move { daemon.ask(&request).await });
        match tokio::time::timeout_at(due, tokio::spawn(asked)).await {
            Ok(Ok(answer)) => Ok(answer?),
            Ok(Err(error)) => Err(Error::Other(error.to_string()).into()),
            Err(_) => Err(Failure::new(
                "STILL_WORKING",
                "it takes longer than one call may, and goes on without this one",
                "The first time with a simulator is slow. Look with sim_snapshot in half a minute before you repeat something that acts.",
            )),
        }
    }

    fn label(&self, sim: &SimInfo) -> String {
        self.place.label(&sim.sim_id)
    }

    fn row(&self, sim: &SimInfo) -> Value {
        let mut row = json!({
            "sim": self.label(sim),
            "name": sim.name,
            "platform": sim.platform,
            "version": sim.os_version,
            "state": match sim.power {
                SimPower::Off => "off",
                SimPower::Booting => "starting",
                SimPower::On => "on",
                SimPower::ShuttingDown => "turning_off",
            },
        });
        if let Some(screen) = &sim.screen {
            row["screen"] = json!(format!("{}x{}", screen.width, screen.height));
        }
        if let Some(progress) = &sim.progress {
            row["progress"] = json!(progress.message);
        }
        if let Some(problem) = &sim.problem {
            row["problem"] = json!(problem.message);
        }
        if let Some(claim) = &sim.claim {
            let by = claim.agent_id.as_deref();
            row["used_by"] = match by {
                Some(by) if self.caller.as_deref() == Some(by) => json!("you"),
                Some(by) => json!(self.place.label(by)),
                None => json!("another agent"),
            };
        }
        for (name, on) in [
            ("the_persons_own", !sim.made_by_purepoint),
            ("recording", sim.recording),
            ("person_driving", sim.driver == SimDriver::Human),
        ] {
            if on {
                row[name] = json!(true);
            }
        }
        row
    }

    /// What is on its screen.
    async fn screen(&self, session: &Session, most: usize) -> Outcome {
        let op = SimOp::Snapshot {
            sim_id: self.id.clone(),
        };
        match self.ask(op).await? {
            Response::SimSnapshot { sim, tree } => {
                let mut value = self.row(&sim);
                session.shared.outlines.put(&mut value, &tree, most);
                Ok(value)
            }
            other => Err(unexpected("a screen's outline", &other).into()),
        }
    }
}

/// List simulators.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Name of the machine to ask. Default: the one you are on.
    machine: Option<String>,
    /// List the apps installed on this simulator instead.
    apps_of: Option<String>,
}

pub async fn list(session: Session, args: List) -> Outcome {
    if let Some(sim) = &args.apps_of {
        let phone = session.phone(Some(sim)).await?;
        let sim_id = phone.id.clone();
        return match phone.ask(SimOp::Apps { sim_id }).await? {
            Response::SimApps { apps, .. } => Ok(json!({"sim": sim, "apps": apps})),
            other => Err(unexpected("the apps", &other).into()),
        };
    }
    let place = session.place(args.machine.as_deref()).await?;
    let phone = session.phone_at(place, None);
    match phone.ask(SimOp::List).await? {
        Response::SimList { sims, support } => {
            let sims: Vec<_> = sims.iter().map(|sim| phone.row(sim)).collect();
            let missing = support.iter().filter(|one| !one.available);
            let missing: Vec<_> = missing
                .map(|one| json!({"platform": one.platform, "why": one.reason}))
                .collect();
            let mut value = json!({"sims": sims});
            if !missing.is_empty() {
                value["not_available_here"] = json!(missing);
            }
            Ok(value)
        }
        other => Err(unexpected("the simulators", &other).into()),
    }
}

/// Turn a simulator on or off.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Power {
    action: PowerAction,
    /// Its ID, or its name to open one of the person's own. Default: the one
    /// you opened, or PurePoint's own when you open one.
    sim: Option<String>,
    /// For `open`. Default: ios where the machine can run it.
    platform: Option<Platform>,
    /// For `open`: name of the machine to run it on. Default: the one you are
    /// on.
    machine: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    /// Start it, take it for yourself and show it to the person.
    Open,
    /// Let go of it. It turns off by itself once idle.
    Close,
    /// The person uses it, and you can't until it is given back.
    ToPerson,
    TakeBack,
    Shutdown,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Ios,
    Android,
}

pub async fn power(session: Session, args: Power) -> Outcome {
    let phone = match (&args.machine, &args.sim) {
        (Some(machine), sim) => {
            let place = session.place(Some(machine)).await?;
            // Its ID there may say the machine too.
            let sim = sim.as_deref().map(|sim| {
                let own = sim.strip_prefix(machine.as_str());
                own.and_then(|sim| sim.strip_prefix(':')).unwrap_or(sim)
            });
            let sim = sim.map(str::to_owned);
            session.phone_at(place, sim)
        }
        (None, sim) => session.phone(sim.as_deref()).await?,
    };
    let sim_id = phone.id.clone();
    match args.action {
        PowerAction::Close => {
            phone.ask(SimOp::Close { sim_id }).await?;
            return Ok(json!({"state": "let_go"}));
        }
        PowerAction::Shutdown => {
            return match phone.ask(SimOp::Shutdown { sim_id }).await? {
                Response::Sim { sim } => Ok(phone.row(&sim)),
                other => Err(unexpected("turning it off", &other).into()),
            };
        }
        PowerAction::ToPerson | PowerAction::TakeBack => {
            let driver = match args.action {
                PowerAction::ToPerson => SimDriver::Human,
                _ => SimDriver::Agent,
            };
            return match phone.ask(SimOp::Control { sim_id, driver }).await? {
                Response::Sim { sim } => Ok(phone.row(&sim)),
                other => Err(unexpected("handing it over", &other).into()),
            };
        }
        PowerAction::Open => {}
    }
    let at_once = SimOp::Open {
        sim: sim_id,
        platform: args.platform.map(|platform| match platform {
            Platform::Ios => SimPlatform::Ios,
            Platform::Android => SimPlatform::Android,
        }),
        wait: false,
    };
    let sim = match phone.ask(at_once).await? {
        Response::Sim { sim } => sim,
        other => return Err(unexpected("opening a simulator", &other).into()),
    };
    // Shown while it starts, so the person sees how far it is. It works as
    // well with no app to show it in.
    if phone.caller.is_some() {
        let command = WorkspaceCommand::ShowSim {
            sim_id: sim.sim_id.clone(),
        };
        if let Err(why) = session.arrange(None, command).await {
            session.note(&format!("the person isn't shown it: {}", why.message));
        }
    }
    let phone = session.phone_at(phone.place, Some(sim.sim_id.clone()));
    is_on(&phone, &sim, session.due).await
}

/// Watch `sim` until it is on or has failed, or say how far it is. Only looks:
/// opening it again would take it for the caller.
async fn is_on(phone: &Phone, sim: &SimInfo, due: Instant) -> Outcome {
    let mut last = phone.row(sim);
    if matches!(sim.power, SimPower::On) {
        return Ok(last);
    }
    let mut starting = matches!(sim.power, SimPower::Booting);
    // Just opened, it may not have begun.
    let mut looks = 0;
    while (starting || looks < 2) && Instant::now() + LOOK < due {
        tokio::time::sleep(LOOK).await;
        looks += 1;
        let sims = match phone.ask_until(SimOp::List, due).await {
            Ok(Response::SimList { sims, .. }) => sims,
            Ok(other) => return Err(unexpected("the simulators", &other).into()),
            Err(failure) if failure.code == "STILL_WORKING" => break,
            Err(failure) => return Err(failure),
        };
        let Some(now) = sims.iter().find(|one| one.sim_id == sim.sim_id) else {
            return Err(gone(&sim.sim_id));
        };
        last = phone.row(now);
        starting = matches!(now.power, SimPower::Booting);
        if matches!(now.power, SimPower::On) || now.problem.is_some() {
            return Ok(last);
        }
    }
    if starting {
        last["next"] = json!(
            "It goes on starting without this call; the first time takes minutes. sim_wait without `text` waits until it is on."
        );
    }
    Ok(last)
}

fn gone(id: &str) -> Failure {
    Failure::new(
        "SIM_NOT_FOUND",
        format!("there is no simulator {id}"),
        super::next("SIM_NOT_FOUND"),
    )
}

/// Read a screen.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    /// `rest` of an earlier outline of it, to read on there. Its refs still
    /// work.
    rest: Option<String>,
}

pub async fn snapshot(session: Session, args: Snapshot) -> Outcome {
    if let Some(rest) = &args.rest {
        return session.shared.outlines.go_on(rest, READ_SIZE);
    }
    let phone = session.phone(args.sim.as_deref()).await?;
    phone.screen(&session, READ_SIZE).await
}

/// Touch a screen.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Act {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    action: Action,
    /// The element to tap or type in, as e3 for [ref=e3] in the latest
    /// outline. `type` without it types where the focus is.
    #[serde(rename = "ref")]
    element: Option<String>,
    /// Or the element by its label, when only one has it.
    label: Option<String>,
    /// Or a point to tap, and where a `swipe` starts. Points are as in
    /// `screen`, not pixels of a picture.
    at: Option<Point>,
    /// For `swipe`: where it ends.
    to: Option<Point>,
    /// For `tap`: hold this long. For `swipe`: how long it takes.
    milliseconds: Option<u32>,
    /// For `type`: replaces the text of the field.
    text: Option<String>,
    /// For `type`: press Return after.
    #[serde(default)]
    submit: bool,
    /// For `press`: as Enter, Backspace, Escape or a.
    key: Option<String>,
    /// For `button`. Back and the volume are Android's alone.
    button: Option<Button>,
    /// For `scroll`. Default: down.
    direction: Option<Direction>,
    /// For `scroll`: how much of the screen, from 0 to 1. Default 0.6.
    amount: Option<f64>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Tap,
    Type,
    Swipe,
    Scroll,
    Press,
    Button,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Point {
    x: f64,
    y: f64,
}

impl From<Point> for SimPoint {
    fn from(Point { x, y }: Point) -> Self {
        Self { x, y }
    }
}

/// A choice a model has, and the daemon's name for it.
macro_rules! choices {
    ($name:ident => $wire:ident { $($choice:ident),+ }) => {
        #[derive(Clone, Copy, Deserialize, JsonSchema)]
        #[schemars(crate = "rmcp::schemars")]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($choice),+ }

        impl From<$name> for $wire {
            fn from(chosen: $name) -> Self {
                match chosen { $($name::$choice => Self::$choice),+ }
            }
        }
    };
}

choices!(Direction => SimDirection { Up, Down, Left, Right });
choices!(Button => SimButton { Home, Back, AppSwitcher, Lock, VolumeUp, VolumeDown, Shake });
choices!(TextSize => SimTextSize { Small, Default, Large, ExtraLarge, Accessibility });
choices!(Decision => SimDecision { Grant, Revoke, Reset });
choices!(Asked => SimPermission {
    Camera, Microphone, Photos, Contacts, Calendar, Location, Notifications
});
choices!(Appearance => SimAppearance { Light, Dark });
choices!(Orientation => SimOrientation { Portrait, PortraitUpsideDown, LandscapeLeft, LandscapeRight });

pub async fn act(session: Session, args: Act) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let op = touch(phone.id.clone(), args)?;
    phone.ask(op).await?;
    tokio::time::sleep(SETTLE).await;
    // It is done, so a screen that can't be read now is no failure of it.
    match phone.screen(&session, LIST_SIZE).await {
        Ok(screen) => Ok(screen),
        Err(failure) => Ok(json!({"state": "done", "screen_unread": failure.json()})),
    }
}

fn touch(sim_id: Option<String>, args: Act) -> Result<SimOp, Failure> {
    let target = |at: Option<Point>| match (args.element.clone(), args.label.clone(), at) {
        (None, None, None) => Ok(None),
        (Some(element), None, None) => Ok(Some(SimTarget::Ref { element })),
        (None, Some(label), None) => Ok(Some(SimTarget::Label { label })),
        (None, None, Some(at)) => Ok(Some(SimTarget::Point { point: at.into() })),
        _ => Err(wrong(
            "`ref`, `label` and `at` each say where",
            "Give one of them.",
        )),
    };
    Ok(match args.action {
        Action::Tap => SimOp::Tap {
            sim_id,
            target: target(args.at)?.ok_or_else(|| missing("ref"))?,
            hold_ms: args.milliseconds,
        },
        Action::Type => SimOp::Type {
            sim_id,
            target: target(args.at)?,
            text: args.text.ok_or_else(|| missing("text"))?,
            submit: args.submit,
        },
        Action::Swipe => SimOp::Swipe {
            sim_id,
            from: args.at.ok_or_else(|| missing("at"))?.into(),
            to: args.to.ok_or_else(|| missing("to"))?.into(),
            duration_ms: args.milliseconds,
        },
        Action::Scroll => SimOp::Scroll {
            sim_id,
            direction: args.direction.unwrap_or(Direction::Down).into(),
            amount: args.amount,
        },
        Action::Press => SimOp::Press {
            sim_id,
            key: args.key.ok_or_else(|| missing("key"))?,
        },
        Action::Button => SimOp::Button {
            sim_id,
            button: args.button.ok_or_else(|| missing("button"))?.into(),
        },
    })
}

/// See or record a screen.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Capture {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    /// Default: `picture`. `stop_recording` returns the path of the film.
    action: Option<CaptureAction>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum CaptureAction {
    Picture,
    /// Save a PNG in PurePoint's folder for screenshots and return its path.
    PictureFile,
    StartRecording,
    StopRecording,
}

pub async fn capture(session: Session, args: Capture) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let sim_id = phone.id.clone();
    let on = match args.action.unwrap_or(CaptureAction::Picture) {
        CaptureAction::Picture => {
            let answer = phone.ask(SimOp::Picture { sim_id }).await?;
            let Response::Pictures { of, .. } = &answer else {
                return Err(unexpected("a picture", &answer).into());
            };
            let of = phone.place.label(of);
            let mut value = session.pictures(answer)?;
            value["sim"] = json!(of);
            return Ok(value);
        }
        CaptureAction::PictureFile => {
            let op = SimOp::Screenshot { sim_id, path: None };
            return match phone.ask(op).await? {
                Response::SimScreenshot { sim_id, path } => {
                    Ok(json!({"sim": phone.place.label(&sim_id), "path": path}))
                }
                other => Err(unexpected("a picture", &other).into()),
            };
        }
        CaptureAction::StartRecording => true,
        CaptureAction::StopRecording => false,
    };
    let op = SimOp::Record {
        sim_id,
        on,
        path: None,
    };
    match phone.ask(op).await? {
        Response::Sim { sim } => {
            let mut row = phone.row(&sim);
            row["next"] = json!("It ends by itself after 30 minutes.");
            Ok(row)
        }
        Response::SimRecording { sim_id, path } => {
            Ok(json!({"sim": phone.place.label(&sim_id), "path": path}))
        }
        other => Err(unexpected("recording", &other).into()),
    }
}

/// Install, start and quit apps.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    action: AppAction,
    /// For `launch` and `quit`: its bundle ID or package name. sim_list with
    /// `apps_of` shows them.
    app: Option<String>,
    /// For `install`: full path of a built .app folder, .ipa or .apk on the
    /// simulator's machine.
    path: Option<String>,
    /// For `open_url`: a web address or an app's own link.
    url: Option<String>,
    /// For `launch`: quit it first if it runs.
    #[serde(default)]
    relaunch: bool,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum AppAction {
    Install,
    Launch,
    Quit,
    OpenUrl,
}

pub async fn app(session: Session, args: App) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let sim_id = phone.id.clone();
    let op = match args.action {
        AppAction::Install => SimOp::Install {
            sim_id,
            path: args.path.ok_or_else(|| missing("path"))?,
        },
        AppAction::Launch => SimOp::Launch {
            sim_id,
            app_id: args.app.ok_or_else(|| missing("app"))?,
            relaunch: args.relaunch,
        },
        AppAction::Quit => SimOp::Terminate {
            sim_id,
            app_id: args.app.ok_or_else(|| missing("app"))?,
        },
        AppAction::OpenUrl => SimOp::OpenUrl {
            sim_id,
            url: args.url.ok_or_else(|| missing("url"))?,
        },
    };
    match phone.ask(op).await? {
        Response::SimApps { apps, .. } => match apps.as_slice() {
            [] => Ok(json!({
                "state": "installed",
                "next": "It didn't say which app it is: sim_list with `apps_of` lists them.",
            })),
            [app, ..] => Ok(json!({"state": "installed", "app": app.app_id, "name": app.name})),
        },
        _ => Ok(json!({"state": "done", "next": "sim_snapshot shows what is on the screen."})),
    }
}

/// Change how a phone is set up. Several things can be changed at once.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Set {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    orientation: Option<Orientation>,
    appearance: Option<Appearance>,
    text_size: Option<TextSize>,
    /// Where the phone says it is, in degrees.
    location: Option<Location>,
    /// Settle a permission of an app before it asks. The app may be quit.
    permission: Option<Permission>,
    /// Deliver a notification. iOS only.
    push: Option<Push>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Location {
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Permission {
    /// Its bundle ID or package name.
    app: String,
    to_use: Asked,
    decision: Decision,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Push {
    /// Its bundle ID.
    app: String,
    /// As Apple's servers would send it: {"aps": {"alert": "Hello"}}.
    payload: serde_json::Map<String, Value>,
}

pub async fn set(session: Session, args: Set) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let sim_id = || phone.id.clone();
    let mut changes = Vec::new();
    if let Some(orientation) = args.orientation {
        changes.push((
            "orientation",
            SimOp::Rotate {
                sim_id: sim_id(),
                orientation: Some(orientation.into()),
                left: false,
            },
        ));
    }
    if let Some(appearance) = args.appearance {
        changes.push((
            "appearance",
            SimOp::Appearance {
                sim_id: sim_id(),
                appearance: appearance.into(),
            },
        ));
    }
    if let Some(size) = args.text_size {
        changes.push((
            "text_size",
            SimOp::TextSize {
                sim_id: sim_id(),
                size: size.into(),
            },
        ));
    }
    if let Some(at) = args.location {
        changes.push((
            "location",
            SimOp::Location {
                sim_id: sim_id(),
                at: Some(SimPlace {
                    latitude: at.latitude,
                    longitude: at.longitude,
                }),
            },
        ));
    }
    if let Some(it) = args.permission {
        changes.push((
            "permission",
            SimOp::Permission {
                sim_id: sim_id(),
                app: it.app,
                permission: it.to_use.into(),
                decision: it.decision.into(),
            },
        ));
    }
    if let Some(push) = args.push {
        changes.push((
            "push",
            SimOp::Push {
                sim_id: sim_id(),
                app: push.app,
                payload: Value::Object(push.payload).to_string(),
            },
        ));
    }
    if changes.is_empty() {
        return Err(wrong("there is nothing to change", "Say what to change."));
    }
    let mut done = Vec::new();
    for (name, op) in changes {
        if let Err(failure) = phone.ask(op).await {
            return Err(failure.with("failed_at", name).with("done", done));
        }
        done.push(name);
    }
    Ok(json!({"done": done}))
}

/// Read an app's log.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Logs {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    /// Its bundle ID or package name. Default: the app in front.
    app: Option<String>,
    /// How many of the last lines. Default 100.
    #[schemars(range(min = 1, max = 2000))]
    lines: Option<u32>,
}

pub async fn logs(session: Session, args: Logs) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let op = SimOp::Logs {
        sim_id: phone.id.clone(),
        app_id: args.app,
        lines: Some(args.lines.unwrap_or(LINES)),
    };
    match phone.ask(op).await? {
        Response::SimLogs { app_id, lines, .. } => {
            // The last ones matter: what doesn't fit is left out before them.
            let (mut size, mut from) = (0, lines.len());
            let lines: Vec<_> = lines.iter().map(|line| clip(line, LINE)).collect();
            for line in lines.iter().rev() {
                size += line.len() + 1;
                if size > READ_SIZE && from < lines.len() {
                    break;
                }
                from -= 1;
            }
            let mut value = json!({"app": app_id, "log": lines[from..].join("\n")});
            if from > 0 {
                value["earlier_lines_left_out"] = json!(from);
            }
            Ok(value)
        }
        other => Err(unexpected("a log", &other).into()),
    }
}

/// Wait for a simulator.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// Simulator ID. Default: the one you opened.
    sim: Option<String>,
    /// Wait until this text is on the screen. Without it, until a simulator
    /// that is starting is on; that takes `sim`.
    text: Option<String>,
    /// Wait until the text is gone instead.
    #[serde(default)]
    gone: bool,
    /// The longest to wait. Default 10, and 45 for one that is starting.
    #[schemars(range(min = 1, max = 45))]
    seconds: Option<u64>,
}

pub async fn wait(session: Session, args: Wait) -> Outcome {
    let phone = session.phone(args.sim.as_deref()).await?;
    let most = PATIENCE.as_secs();
    let seconds = |usual: u64| args.seconds.unwrap_or(usual).clamp(1, most);
    let Some(text) = args.text else {
        let Some(id) = &phone.id else {
            return Err(missing("sim"));
        };
        let known = match phone.ask(SimOp::List).await? {
            Response::SimList { sims, .. } => sims,
            other => return Err(unexpected("the simulators", &other).into()),
        };
        let sim = known.iter().find(|one| &one.sim_id == id);
        let sim = sim.ok_or_else(|| gone(id))?;
        // Waiting is not opening: one that is off stays off.
        return match sim.power {
            SimPower::On => Ok(phone.row(sim)),
            SimPower::Booting => {
                let until = Instant::now() + Duration::from_secs(seconds(most));
                is_on(&phone, sim, until.min(session.due)).await
            }
            SimPower::Off | SimPower::ShuttingDown => {
                let mut row = phone.row(sim);
                row["next"] = json!("It isn't starting: sim_power opens it.");
                Ok(row)
            }
        };
    };
    let op = SimOp::Wait {
        sim_id: phone.id.clone(),
        text,
        gone: args.gone,
        timeout_ms: Some(seconds(10).min(most - 2) * 1000),
    };
    phone.ask(op).await?;
    Ok(json!({"state": if args.gone { "gone" } else { "there" }}))
}

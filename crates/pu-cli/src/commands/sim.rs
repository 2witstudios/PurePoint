//! `pu sim`: show and drive a phone simulator on the daemon's machine.

use std::io::Read;
use std::path::Path;

use clap::{Subcommand, ValueEnum};
use pu_core::protocol::{
    Request, Response, SimAppearance, SimButton, SimDecision, SimDirection, SimDriver, SimOp,
    SimOrientation, SimPermission, SimPlace, SimPlatform, SimPoint, SimTarget, SimTextSize,
    WorkspaceCommand, WorkspaceOutcome,
};

use crate::client;
use crate::commands::workspace;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum SimAction {
    /// List this machine's simulators. Starts nothing
    List,
    /// Start a simulator, take it for this agent and show it to the person in your
    /// workspace. Without a name you get PurePoint's own, made on first use
    Open {
        /// One of the person's, by name or id (from `pu sim list`)
        name: Option<String>,
        /// Which kind of phone (default: iOS where this machine can run it)
        #[arg(long)]
        platform: Option<Platform>,
        /// Do not show it in your workspace
        #[arg(long)]
        no_show: bool,
    },
    /// Let go of it. It stays on for the next agent, and turns off once idle
    Close,
    /// Turn it off
    Shutdown,
    /// Print the screen as an outline; what can be used carries [ref=eN]
    Snapshot,
    /// Tap an element or a point
    Tap {
        /// A ref from the latest snapshot (e3), a point (120,400), or an element's label
        target: String,
        /// Hold for this many milliseconds instead (a long press)
        #[arg(long)]
        hold: Option<u32>,
    },
    /// Replace a field's text, or type into the field that has focus
    Type {
        /// A ref (e5), a label, or "focused"
        target: String,
        /// Or "-" to read it from standard input, for what no process list or shell history
        /// should show
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// Press Return afterwards
        #[arg(long)]
        submit: bool,
    },
    /// Drag one finger from one point to another, e.g. 200,600 200,200
    Swipe {
        from: String,
        to: String,
        /// Milliseconds
        #[arg(long)]
        duration: Option<u32>,
    },
    /// Show what is further in a direction
    Scroll {
        direction: Direction,
        /// How far, as a part of the screen from 0 to 1
        #[arg(default_value_t = 0.6)]
        amount: f64,
    },
    /// Press a key: Enter, Backspace, Tab, Escape, ArrowDown, a
    Press { key: String },
    /// Press one of the phone's buttons, or shake it ("back" and the volume are Android only)
    Button { button: Button },
    /// Turn it (without an orientation, a quarter turn clockwise)
    Rotate {
        orientation: Option<Orientation>,
        /// A quarter turn the other way
        #[arg(long, conflicts_with = "orientation")]
        left: bool,
    },
    /// Switch between light and dark
    Appearance { appearance: Appearance },
    /// Choose how large text is, for apps that follow the phone's setting
    TextSize { size: TextSize },
    /// Say where the phone is
    Location {
        /// Latitude and longitude, e.g. -33.861,151.209, or "clear"
        #[arg(allow_hyphen_values = true)]
        at: String,
    },
    /// Let an app use something, or not, as if it had asked ("reset": it asks again)
    Permission {
        decision: Decision,
        permission: Permission,
        /// Its bundle id or package name (`pu sim apps`)
        app: String,
    },
    /// Deliver a notification to an app (iOS only)
    Push {
        /// Its bundle id (`pu sim apps`)
        app: String,
        /// A JSON file like {"aps":{"alert":"Hello"}}, or "-" for standard input
        payload: String,
    },
    /// Save a PNG on the daemon's machine and print its path
    Screenshot {
        /// Where to save it (default: ~/.pu/sim/screenshots/). Never replaces a file
        path: Option<String>,
    },
    /// Record the screen
    Record {
        #[command(subcommand)]
        action: RecordAction,
    },
    /// Install a built app from the daemon's machine: a .app folder, .ipa or .apk
    Install { path: String },
    /// List the installed apps
    Apps,
    /// Start an app, or bring it forward
    Launch {
        /// Its bundle id or package name (`pu sim apps`)
        app: String,
        /// Quit it first
        #[arg(long)]
        relaunch: bool,
    },
    /// Quit an app
    Terminate { app: String },
    /// Open a web address or an app's link
    OpenUrl { url: String },
    /// Print the last log lines of an app (default: the one in front)
    Logs {
        app: Option<String>,
        /// At most 2000
        #[arg(short = 'n', long, default_value_t = 200)]
        lines: u32,
    },
    /// Wait until some text is on the screen
    Wait {
        text: String,
        /// Wait until it is no longer there instead
        #[arg(long)]
        gone: bool,
        /// Give up after this many milliseconds (default 10000, max 60000)
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Hand it to a person ("human") or back to agents ("agent")
    Control { driver: Driver },
}

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum RecordAction {
    /// Start recording; it ends by itself after 30 minutes
    Start {
        /// Where to save it (default: ~/.pu/sim/recordings/). Never replaces a file
        path: Option<String>,
    },
    /// Stop, save the MP4 and print its path
    Stop,
}

/// Clap's name for each value of a wire enum.
macro_rules! choices {
    ($name:ident => $wire:ident { $($choice:ident),+ }) => {
        #[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($choice),+ }

        impl From<$name> for $wire {
            fn from(chosen: $name) -> Self {
                match chosen { $($name::$choice => Self::$choice),+ }
            }
        }
    };
}

choices!(Platform => SimPlatform { Ios, Android });
choices!(Direction => SimDirection { Up, Down, Left, Right });
choices!(Button => SimButton { Home, Back, AppSwitcher, Lock, VolumeUp, VolumeDown, Shake });
choices!(TextSize => SimTextSize { Small, Default, Large, ExtraLarge, Accessibility });
choices!(Decision => SimDecision { Grant, Revoke, Reset });
choices!(Permission => SimPermission {
    Camera, Microphone, Photos, Contacts, Calendar, Location, Notifications
});
choices!(Appearance => SimAppearance { Light, Dark });
choices!(Driver => SimDriver { Human, Agent });
choices!(Orientation => SimOrientation { Portrait, PortraitUpsideDown, LandscapeLeft, LandscapeRight });

fn point(text: &str) -> Option<SimPoint> {
    let (x, y) = text.split_once(',')?;
    let side = |side: &str| side.trim().parse().ok().filter(|n: &f64| n.is_finite());
    Some(SimPoint {
        x: side(x)?,
        y: side(y)?,
    })
}

/// What a person or agent means by `text`: `e3`, `120,400` or a label.
fn target(text: &str) -> SimTarget {
    let number = text.strip_prefix('e').unwrap_or_default();
    if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) {
        return SimTarget::Ref {
            element: text.into(),
        };
    }
    match point(text) {
        Some(point) => SimTarget::Point { point },
        None => SimTarget::Label { label: text.into() },
    }
}

/// Puts what `-` or a file stands for in its place. None of it is ever printed.
fn read_input(action: SimAction, mut input: impl Read) -> Result<SimAction, CliError> {
    let mut all = |what: &str| {
        let mut text = String::new();
        let read = input.read_to_string(&mut text);
        read.map_err(|error| CliError::Other(format!("cannot read the {what}: {error}")))?;
        Ok::<_, CliError>(text)
    };
    Ok(match action {
        SimAction::Type {
            target,
            text,
            submit,
        } if text == "-" => {
            let mut text = all("text")?;
            // The end of the line is the pipe's, not the text's.
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            SimAction::Type {
                target,
                text,
                submit,
            }
        }
        SimAction::Push { app, payload } => {
            let payload = match payload.as_str() {
                "-" => all("notification")?,
                file => std::fs::read_to_string(file)
                    .map_err(|error| CliError::Other(format!("cannot read {file}: {error}")))?,
            };
            SimAction::Push { app, payload }
        }
        other => other,
    })
}

/// The daemon op for a subcommand, once [`read_input`] has seen it. `cwd` makes a relative path absolute; with
/// `--machine` it is `None` and paths are sent as given.
pub fn op_for(
    action: SimAction,
    sim: Option<String>,
    cwd: Option<&Path>,
) -> Result<SimOp, CliError> {
    let sim_id = sim;
    let place = |path: String| match cwd {
        Some(cwd) if !Path::new(&path).is_absolute() => {
            cwd.join(path).to_string_lossy().into_owned()
        }
        _ => path,
    };
    let at = |text: &str| {
        let wrong = || CliError::Other(format!("{text:?} is not a point like 120,400"));
        point(text).ok_or_else(wrong)
    };
    Ok(match action {
        SimAction::List => SimOp::List,
        SimAction::Open { name, platform, .. } => SimOp::Open {
            sim: name.or(sim_id),
            platform: platform.map(Into::into),
            wait: true,
        },
        SimAction::Close => SimOp::Close { sim_id },
        SimAction::Shutdown => SimOp::Shutdown { sim_id },
        SimAction::Snapshot => SimOp::Snapshot { sim_id },
        SimAction::Tap { target: on, hold } => SimOp::Tap {
            sim_id,
            target: target(&on),
            hold_ms: hold,
        },
        SimAction::Type {
            target: into,
            text,
            submit,
        } => SimOp::Type {
            sim_id,
            target: (into != "focused").then(|| target(&into)),
            text,
            submit,
        },
        SimAction::Swipe { from, to, duration } => SimOp::Swipe {
            sim_id,
            from: at(&from)?,
            to: at(&to)?,
            duration_ms: duration,
        },
        SimAction::Scroll { direction, amount } => SimOp::Scroll {
            sim_id,
            direction: direction.into(),
            amount: Some(amount),
        },
        SimAction::Press { key } => SimOp::Press { sim_id, key },
        SimAction::Button { button } => SimOp::Button {
            sim_id,
            button: button.into(),
        },
        SimAction::Rotate { orientation, left } => SimOp::Rotate {
            sim_id,
            orientation: orientation.map(Into::into),
            left,
        },
        SimAction::Appearance { appearance } => SimOp::Appearance {
            sim_id,
            appearance: appearance.into(),
        },
        SimAction::TextSize { size } => SimOp::TextSize {
            sim_id,
            size: size.into(),
        },
        SimAction::Location { at } => SimOp::Location {
            sim_id,
            at: match at.as_str() {
                "clear" => None,
                at => {
                    let place = point(at).ok_or_else(|| {
                        CliError::Other(format!("{at:?} is not a place like -33.861,151.209"))
                    })?;
                    Some(SimPlace {
                        latitude: place.x,
                        longitude: place.y,
                    })
                }
            },
        },
        SimAction::Permission {
            decision,
            permission,
            app,
        } => SimOp::Permission {
            sim_id,
            app,
            permission: permission.into(),
            decision: decision.into(),
        },
        SimAction::Push { app, payload } => SimOp::Push {
            sim_id,
            app,
            payload,
        },
        SimAction::Screenshot { path } => SimOp::Screenshot {
            sim_id,
            path: path.map(place),
        },
        SimAction::Record { action } => match action {
            RecordAction::Start { path } => SimOp::Record {
                sim_id,
                on: true,
                path: path.map(place),
            },
            RecordAction::Stop => SimOp::Record {
                sim_id,
                on: false,
                path: None,
            },
        },
        SimAction::Install { path } => SimOp::Install {
            sim_id,
            path: place(path),
        },
        SimAction::Apps => SimOp::Apps { sim_id },
        SimAction::Launch { app, relaunch } => SimOp::Launch {
            sim_id,
            app_id: app,
            relaunch,
        },
        SimAction::Terminate { app } => SimOp::Terminate {
            sim_id,
            app_id: app,
        },
        SimAction::OpenUrl { url } => SimOp::OpenUrl { sim_id, url },
        SimAction::Logs { app, lines } => SimOp::Logs {
            sim_id,
            app_id: app,
            lines: Some(lines),
        },
        SimAction::Wait {
            text,
            gone,
            timeout,
        } => SimOp::Wait {
            sim_id,
            text,
            gone,
            timeout_ms: timeout,
        },
        SimAction::Control { driver } => SimOp::Control {
            sim_id,
            driver: driver.into(),
        },
    })
}

pub async fn run(
    socket: &Path,
    action: SimAction,
    sim: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let action = read_input(action, std::io::stdin())?;
    daemon_ctrl::ensure_daemon(socket).await?;
    daemon_ctrl::ensure_protocol(socket, daemon_ctrl::SIM_PROTOCOL, "simulators").await?;
    let project_root = crate::commands::project_root_string()?;
    if crate::commands::machine_view::root_is_cwd_fallback() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let remote = crate::address::is_remote();
    let cwd = (!remote).then(|| std::env::current_dir().ok()).flatten();
    // Another machine's daemon does not run this agent, so there it asks as a person.
    let caller = workspace::caller().filter(|_| !remote);
    let ask = async |op: SimOp| {
        let request = Request::Sim {
            project_root: project_root.clone(),
            caller: caller.clone(),
            op,
        };
        output::check_response(client::send_request(socket, &request).await?, json)
    };
    // An agent's simulator is shown while it starts, so the person sees how far it is.
    let show = matches!(action, SimAction::Open { no_show: false, .. }) && caller.is_some();
    let mut op = op_for(action, sim, cwd.as_deref())?;
    if show && let SimOp::Open { sim, platform, .. } = &op {
        let at_once = SimOp::Open {
            sim: sim.clone(),
            platform: *platform,
            wait: false,
        };
        let Response::Sim { sim } = ask(at_once).await? else {
            return Err(CliError::Other("unexpected reply to `open`".into()));
        };
        let command = WorkspaceCommand::ShowSim {
            sim_id: sim.sim_id.clone(),
        };
        // Opening works without an app to show it in.
        let not_shown = match workspace::send(socket, project_root.clone(), None, command).await {
            Ok(answer) => match answer.outcome {
                WorkspaceOutcome::Applied | WorkspaceOutcome::Unchanged => None,
                WorkspaceOutcome::Refused | WorkspaceOutcome::NotFound => Some(answer.message),
            },
            Err(error) => Some(error.to_string()),
        };
        if let Some(why) = not_shown {
            eprintln!("Not shown in your workspace: {why}");
        }
        op = SimOp::Open {
            sim: Some(sim.sim_id),
            platform: None,
            wait: true,
        };
    }
    let installs = matches!(op, SimOp::Install { .. });
    let resp = ask(op).await?;
    if !json && installs && matches!(&resp, Response::SimApps { apps, .. } if apps.is_empty()) {
        println!("Installed. It did not say which app it is; `pu sim apps` lists them.");
        return Ok(());
    }
    if !json && matches!(resp, Response::Ok) {
        return Ok(());
    }
    output::print_response(&resp, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_target_should_tell_refs_points_and_labels_apart() {
        let label = |label: &str| SimTarget::Label {
            label: label.into(),
        };
        assert_eq!(
            target("e12"),
            SimTarget::Ref {
                element: "e12".into()
            }
        );
        let point = SimPoint { x: 12.5, y: 400.0 };
        assert_eq!(target("12.5, 400"), SimTarget::Point { point });
        for text in ["email", "e", "Hello, world", "e1x", "inf,1"] {
            assert_eq!(target(text), label(text));
        }
    }

    #[test]
    fn given_a_relative_path_should_resolve_it_locally_only() {
        let action = || SimAction::Install {
            path: "build/App.app".into(),
        };
        let local = op_for(action(), None, Some(Path::new("/work"))).unwrap();
        let expected = Path::new("/work").join("build/App.app");
        assert!(matches!(local, SimOp::Install { path, .. } if Path::new(&path) == expected));
        let remote = op_for(action(), None, None).unwrap();
        assert!(matches!(remote, SimOp::Install { path, .. } if path == "build/App.app"));
    }

    #[test]
    fn given_focused_should_type_without_a_target() {
        let typed = |into: &str| SimAction::Type {
            target: into.into(),
            text: "--x".into(),
            submit: false,
        };
        let op = op_for(typed("focused"), Some("ios:A".into()), None).unwrap();
        assert!(matches!(op, SimOp::Type { target: None, sim_id: Some(id), .. } if id == "ios:A"));
        assert!(matches!(
            op_for(typed("Email"), None, None).unwrap(),
            SimOp::Type {
                target: Some(SimTarget::Label { .. }),
                ..
            }
        ));
    }

    #[test]
    fn given_a_dash_should_type_what_is_on_standard_input() {
        let read = |text: &str, input: &str| {
            let action = SimAction::Type {
                target: "focused".into(),
                text: text.into(),
                submit: true,
            };
            match op_for(read_input(action, input.as_bytes()).unwrap(), None, None) {
                Ok(SimOp::Type { text, .. }) => text,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(read("-", "pass word\n"), "pass word");
        assert_eq!(read("-", "two\r\nlines\r\n"), "two\r\nlines");
        assert_eq!(read("--", "no"), "--");
        let bad = SimAction::Type {
            target: "focused".into(),
            text: "-".into(),
            submit: false,
        };
        let error = read_input(bad, &b"secret\xff"[..]).unwrap_err().to_string();
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn given_a_notification_should_read_its_file_or_standard_input() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("push.json");
        std::fs::write(&file, "from a file").unwrap();
        for (from, wanted) in [
            (file.to_str().unwrap(), "from a file"),
            ("-", "from a pipe"),
        ] {
            let action = SimAction::Push {
                app: "com.x".into(),
                payload: from.into(),
            };
            let read = read_input(action, &b"from a pipe"[..]).unwrap();
            assert!(matches!(read, SimAction::Push { payload, .. } if payload == wanted));
        }
    }

    #[test]
    fn given_left_should_turn_the_other_way_but_not_beside_an_orientation() {
        #[derive(clap::Parser, Debug)]
        struct Sim {
            #[command(subcommand)]
            action: SimAction,
        }
        let rotate = |args: &[&str]| {
            <Sim as clap::Parser>::try_parse_from([&["sim", "rotate"], args].concat())
        };
        for (args, wanted) in [(&["--left"][..], true), (&[][..], false)] {
            let op = op_for(rotate(args).unwrap().action, None, None).unwrap();
            assert!(matches!(op, SimOp::Rotate { orientation: None, left, .. } if left == wanted));
        }
        assert!(rotate(&["portrait", "--left"]).is_err());
    }

    #[test]
    fn given_a_place_should_take_two_numbers_or_clear() {
        let place = |at: &str| op_for(SimAction::Location { at: at.into() }, None, None);
        assert!(matches!(
            place("-33.861,151.209").unwrap(),
            SimOp::Location { at: Some(at), .. }
                if (at.latitude, at.longitude) == (-33.861, 151.209)
        ));
        assert!(matches!(
            place("clear").unwrap(),
            SimOp::Location { at: None, .. }
        ));
        assert!(place("Sydney").is_err());
    }

    #[test]
    fn given_no_point_to_swipe_from_should_say_so() {
        let swipe = SimAction::Swipe {
            from: "here".into(),
            to: "1,2".into(),
            duration: None,
        };
        assert!(op_for(swipe, None, None).is_err());
    }
}

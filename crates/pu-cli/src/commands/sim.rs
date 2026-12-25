//! `pu sim`: show and drive a phone simulator on the daemon's machine.

use std::path::Path;

use clap::{Subcommand, ValueEnum};
use pu_core::protocol::{
    Request, Response, SimAppearance, SimButton, SimDirection, SimDriver, SimOp, SimOrientation,
    SimPlatform, SimPoint, SimTarget, WorkspaceCommand, WorkspaceOutcome,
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
    /// Press one of the phone's buttons ("back" is Android only)
    Button { button: Button },
    /// Turn it (without an orientation, a quarter turn clockwise)
    Rotate { orientation: Option<Orientation> },
    /// Switch between light and dark
    Appearance { appearance: Appearance },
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
choices!(Button => SimButton { Home, Back, AppSwitcher, Lock });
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

/// The daemon op for a subcommand. `cwd` makes a relative path absolute; with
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
        SimAction::Rotate { orientation } => SimOp::Rotate {
            sim_id,
            orientation: orientation.map(Into::into),
        },
        SimAction::Appearance { appearance } => SimOp::Appearance {
            sim_id,
            appearance: appearance.into(),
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
        SimAction::Wait { text, timeout } => SimOp::Wait {
            sim_id,
            text,
            gone: false,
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
    let resp = ask(op).await?;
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
    fn given_no_point_to_swipe_from_should_say_so() {
        let swipe = SimAction::Swipe {
            from: "here".into(),
            to: "1,2".into(),
            duration: None,
        };
        assert!(op_for(swipe, None, None).is_err());
    }
}

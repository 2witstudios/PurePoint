//! The `browser_*` tools: pages in the machine's own browser. Every call names
//! its tab, because the daemon's idea of a default is the whole project's, and
//! another agent's page may be it.

use std::time::Duration;

use pu_core::protocol::{
    BrowserConsoleEntry, BrowserDriver, BrowserHistory, BrowserOp, BrowserTabInfo, Request,
    Response,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::place::Place;
use super::{Failure, LIST_SIZE, Outcome, PATIENCE, READ_SIZE, Session, clip};
use crate::Error;
use crate::ops::agent::unexpected;
use crate::ops::browser::page_address;

/// How long a page has to begin going elsewhere after a click.
const BEGIN: Duration = Duration::from_millis(250);
/// And then to load, before what is there is shown.
const LOADED: u64 = 8_000;
/// The most console messages shown, and of one.
const MESSAGES: usize = 50;
const MESSAGE: usize = 1000;
/// Pixels scrolled when it isn't said how far.
const SCROLL: u32 = 600;

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

impl Place {
    async fn browse(&self, op: BrowserOp) -> Result<Response, Error> {
        let request = Request::Browser {
            project_root: self.project.clone(),
            op,
        };
        self.daemon().ask(&request).await
    }

    fn tab(&self, tab: &BrowserTabInfo) -> Value {
        let mut value = json!({
            "tab": self.label(&tab.tab_id),
            "url": clip(&tab.url, MESSAGE),
            "title": clip(&tab.title, MESSAGE),
        });
        if tab.loading {
            value["loading"] = json!(true);
        }
        if tab.driver == BrowserDriver::Human {
            value["person_driving"] = json!(true);
        }
        if let Some(needed) = &tab.sign_in_needed {
            value["sign_in_needed"] = json!(needed.site);
            value["next"] = json!(
                "Only the person can sign in here. Show them the page with page_show, and ask them to click Sign In… above it."
            );
        }
        value
    }

    /// The tab and its page's outline, once it has settled.
    async fn page(&self, session: &Session, tab_id: &str, most: usize) -> Outcome {
        let read = self.settled(session, tab_id, most);
        tokio::time::timeout_at(session.due, read)
            .await
            .unwrap_or_else(|_| {
                Err(Failure::new(
                    "BROWSER_TIMEOUT",
                    "the page couldn't be read in time",
                    "browser_snapshot tries again.",
                ))
            })
    }

    async fn settled(&self, session: &Session, tab_id: &str, most: usize) -> Outcome {
        for last in [false, true] {
            let op = BrowserOp::Wait {
                tab_id: Some(tab_id.into()),
                text: None,
                timeout_ms: Some(LOADED),
            };
            match self.browse(op).await {
                // A page may load for ever, and still be of use.
                Err(Error::DaemonError { code, .. }) if code == "BROWSER_TIMEOUT" => {}
                other => drop(other?),
            }
            let op = BrowserOp::Snapshot {
                tab_id: Some(tab_id.into()),
            };
            match self.browse(op).await {
                Ok(Response::BrowserSnapshot { tab, tree }) => {
                    let mut value = self.tab(&tab);
                    session.shared.outlines.put(&mut value, &tree, most);
                    return Ok(value);
                }
                Ok(other) => return Err(unexpected("a page's outline", &other).into()),
                Err(Error::DaemonError { code, .. }) if !last && code == "BROWSER_PAGE_CHANGED" => {
                }
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!("the last one returns")
    }
}

/// Open a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Open {
    /// Address, or the path of a file on this machine.
    url: Option<String>,
    /// Go there in this tab instead of a new one.
    tab: Option<String>,
    /// Move this `tab` in its history instead.
    go: Option<Go>,
    /// Name of the machine whose browser opens it, for what only that one can
    /// reach. Default: the one you are on.
    machine: Option<String>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Go {
    Back,
    Forward,
    Reload,
}

pub async fn open(session: Session, args: Open) -> Outcome {
    if args.tab.is_some() && args.machine.is_some() {
        return Err(wrong(
            "a tab's ID already says its machine",
            "Leave out `machine`.",
        ));
    }
    let (place, tab_id) = match &args.tab {
        Some(tab) => {
            let (place, id) = session.at(tab).await?;
            (place, Some(id.to_owned()))
        }
        None => (session.place(args.machine.as_deref()).await?, None),
    };
    let cwd = (!place.route.is_remote()).then_some(&*session.shared.here.cwd);
    let url = args.url.map(|url| page_address(&url, cwd));
    let op = match (tab_id, url, args.go) {
        (None, Some(url), None) => BrowserOp::Open {
            url: Some(url),
            opener: session
                .agent()
                .filter(|_| !place.route.is_remote())
                .map(str::to_owned),
        },
        (Some(tab), Some(url), None) => BrowserOp::Navigate {
            tab_id: Some(tab),
            url,
        },
        (Some(tab), None, Some(go)) => BrowserOp::History {
            tab_id: Some(tab),
            direction: match go {
                Go::Back => BrowserHistory::Back,
                Go::Forward => BrowserHistory::Forward,
                Go::Reload => BrowserHistory::Reload,
            },
        },
        _ => {
            return Err(wrong(
                "it isn't clear what to open",
                "Give `url` for a new tab, `url` and `tab` to go there in that tab, or `tab` and `go`.",
            ));
        }
    };
    match place.browse(op).await? {
        Response::BrowserTab { tab, reused } => {
            // It is open, so a page that can't be read now is no failure of it.
            let mut value = match place.page(&session, &tab.tab_id, LIST_SIZE).await {
                Ok(page) => page,
                Err(failure) => {
                    let mut value = place.tab(&tab);
                    value["state"] = json!("open");
                    value["page_unread"] = failure.json();
                    value
                }
            };
            if reused {
                value["reused"] = json!(true);
            }
            Ok(value)
        }
        other => Err(unexpected("opening a page", &other).into()),
    }
}

/// List tabs.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Tabs {
    /// Name of the machine to ask. Default: the one you are on.
    machine: Option<String>,
}

pub async fn tabs(session: Session, args: Tabs) -> Outcome {
    let place = session.place(args.machine.as_deref()).await?;
    match place.browse(BrowserOp::List).await? {
        Response::BrowserTabs { tabs } => {
            let row = |tab: &BrowserTabInfo| {
                let mut row = place.tab(tab);
                if let Some(opener) = &tab.opener {
                    row["opened_by"] = json!(place.label(opener));
                }
                row
            };
            Ok(json!({"tabs": tabs.iter().map(row).collect::<Vec<_>>()}))
        }
        other => Err(unexpected("the tabs", &other).into()),
    }
}

/// Close a tab.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Close {
    /// Tab ID.
    tab: String,
}

pub async fn close(session: Session, args: Close) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    let tab_id = Some(tab.to_owned());
    place.browse(BrowserOp::Close { tab_id }).await?;
    Ok(json!({"tab": args.tab, "state": "closed"}))
}

/// Read a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Tab ID.
    tab: String,
    /// `rest` of an earlier outline of it, to read on there. Its refs still
    /// work.
    rest: Option<String>,
}

pub async fn snapshot(session: Session, args: Snapshot) -> Outcome {
    if let Some(rest) = &args.rest {
        return session.shared.outlines.go_on(rest, READ_SIZE);
    }
    let (place, tab) = session.at(&args.tab).await?;
    place.page(&session, tab, READ_SIZE).await
}

/// Act on a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Act {
    /// Tab ID.
    tab: String,
    action: Action,
    /// The element to click or type in, as e3 for [ref=e3] in the latest
    /// outline. `type` without it types where the focus is.
    #[serde(rename = "ref")]
    element: Option<String>,
    /// For `type`: replaces the text of the element.
    text: Option<String>,
    /// For `type`: press Enter after.
    #[serde(default)]
    submit: bool,
    /// For `press`: as Enter, Escape, ArrowDown, Shift+Tab or Control+a.
    key: Option<String>,
    /// For `scroll`. Default: down.
    direction: Option<Direction>,
    /// For `scroll`: pixels. Default 600.
    amount: Option<u32>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Click,
    Type,
    Press,
    Scroll,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

pub async fn act(session: Session, args: Act) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    let tab_id = Some(tab.to_owned());
    let missing = |field: &str| {
        wrong(
            format!("this action takes `{field}`"),
            "Add it and call again.",
        )
    };
    let op = match args.action {
        Action::Click => BrowserOp::Click {
            tab_id,
            element: args.element.ok_or_else(|| missing("ref"))?,
        },
        Action::Type => BrowserOp::Type {
            tab_id,
            element: args.element,
            text: args.text.ok_or_else(|| missing("text"))?,
            submit: args.submit,
        },
        Action::Press => BrowserOp::Press {
            tab_id,
            key: args.key.ok_or_else(|| missing("key"))?,
        },
        Action::Scroll => {
            let amount = f64::from(args.amount.unwrap_or(SCROLL));
            let (dx, dy) = match args.direction.unwrap_or(Direction::Down) {
                Direction::Up => (0.0, -amount),
                Direction::Down => (0.0, amount),
                Direction::Left => (-amount, 0.0),
                Direction::Right => (amount, 0.0),
            };
            BrowserOp::Scroll { tab_id, dx, dy }
        }
    };
    place.browse(op).await?;
    tokio::time::sleep(BEGIN).await;
    // It is done, so a page that can't be read now is no failure of it.
    match place.page(&session, tab, LIST_SIZE).await {
        Ok(page) => Ok(page),
        Err(failure) => Ok(json!({
            "tab": args.tab,
            "state": "done",
            "page_unread": failure.json(),
        })),
    }
}

/// See a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Screenshot {
    /// Tab ID.
    tab: String,
    /// The whole page from top to bottom, in up to four pictures, instead of
    /// the part in view.
    #[serde(default)]
    full_page: bool,
    /// Instead of showing it to you, save it as a PNG in PurePoint's folder
    /// for screenshots and return its path.
    #[serde(default)]
    file: bool,
}

pub async fn screenshot(session: Session, args: Screenshot) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    if args.file {
        // Where it goes isn't the caller's to choose: this runs outside its
        // sandbox.
        let op = BrowserOp::Screenshot {
            tab_id: Some(tab.into()),
            path: None,
            full_page: args.full_page,
        };
        return match place.browse(op).await? {
            Response::BrowserScreenshot { path, .. } => Ok(json!({"tab": args.tab, "path": path})),
            other => Err(unexpected("a picture", &other).into()),
        };
    }
    let op = BrowserOp::Picture {
        tab_id: Some(tab.into()),
        full_page: args.full_page,
    };
    let mut value = session.pictures(place.browse(op).await?)?;
    value["tab"] = json!(args.tab);
    Ok(value)
}

/// Hand a page over.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct HandOver {
    action: Hand,
    /// Tab ID. For `sign_in`, `url` does as well.
    tab: Option<String>,
    /// For `sign_in`: the page to sign in on. Default: the tab's.
    url: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Hand {
    /// The person uses the page, and agents can't until it is given back.
    ToPerson,
    TakeBack,
    /// Open a window on this machine for the person to sign in to a site.
    /// Until it is closed, no agent can use the browser.
    SignIn,
    /// The person says they have signed in: close that window.
    SignedIn,
}

pub async fn hand_over(session: Session, args: HandOver) -> Outcome {
    let signs = matches!(args.action, Hand::SignIn | Hand::SignedIn);
    let (place, tab_id) = match &args.tab {
        Some(tab) => {
            let (place, id) = session.at(tab).await?;
            (place, Some(id.to_owned()))
        }
        None if signs => (session.place(None).await?, None),
        None => return Err(wrong("this action takes `tab`", "browser_tabs shows them.")),
    };
    if args.action == Hand::SignIn && tab_id.is_none() && args.url.is_none() {
        return Err(wrong(
            "it isn't clear where to sign in",
            "Give `tab` or `url`.",
        ));
    }
    let cwd = (!place.route.is_remote()).then_some(&*session.shared.here.cwd);
    let drive = |driver| BrowserOp::Control {
        tab_id: tab_id.clone(),
        driver,
    };
    let (op, next) = match args.action {
        Hand::ToPerson => (
            drive(BrowserDriver::Human),
            "Tell them what to do there. browser_tabs shows `person_driving` until they give it back.",
        ),
        Hand::TakeBack => (
            drive(BrowserDriver::Agent),
            "browser_snapshot shows what is there now.",
        ),
        Hand::SignIn => (
            BrowserOp::SignIn {
                tab_id: tab_id.clone(),
                url: args.url.map(|url| page_address(&url, cwd)),
                done: false,
            },
            "Ask the person to sign in in the window that opened, and to close it then.",
        ),
        Hand::SignedIn => (
            BrowserOp::SignIn {
                tab_id: None,
                url: None,
                done: true,
            },
            "browser_tabs shows the pages, which keep their IDs.",
        ),
    };
    let mut value = match place.browse(op).await? {
        Response::BrowserTab { tab, .. } => place.tab(&tab),
        _ => json!({"state": "done"}),
    };
    value["next"] = json!(next);
    Ok(value)
}

/// Read a page's console.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Console {
    /// Tab ID.
    tab: String,
    /// Forget them after this, so that the next call shows only new ones.
    #[serde(default)]
    clear: bool,
}

pub async fn console(session: Session, args: Console) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    let read = async |clear: bool| {
        let op = BrowserOp::Console {
            tab_id: Some(tab.into()),
            clear,
        };
        match place.browse(op).await? {
            Response::BrowserConsole { entries, .. } => Ok(entries),
            other => Err(Failure::from(unexpected("the console", &other))),
        }
    };
    let mut entries = read(false).await?;
    let mut shown = latest(&entries);
    let all = shown.len() == entries.len();
    if args.clear && all {
        // With what was written since.
        entries = read(true).await?;
        shown = latest(&entries);
    }
    let mut value = json!({"tab": args.tab, "messages": shown});
    if shown.len() < entries.len() {
        value["earlier_left_out"] = json!(entries.len() - shown.len());
    }
    if args.clear && !all {
        value["not_cleared"] =
            json!("Some aren't shown. browser_eval of `console.clear()` forgets them unseen.");
    }
    Ok(value)
}

/// The last of `entries` that one answer holds.
fn latest(entries: &[BrowserConsoleEntry]) -> Vec<Value> {
    let (mut size, mut shown) = (0, Vec::new());
    for entry in entries.iter().rev().take(MESSAGES) {
        let row = json!({"level": entry.level, "text": clip(&entry.text, MESSAGE)});
        size += row.to_string().len();
        if size > READ_SIZE {
            break;
        }
        shown.push(row);
    }
    shown.reverse();
    shown
}

/// Run a script in a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Eval {
    /// Tab ID.
    tab: String,
    /// A JavaScript expression. A promise is awaited.
    expression: String,
}

pub async fn eval(session: Session, args: Eval) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    let op = BrowserOp::Eval {
        tab_id: Some(tab.into()),
        expression: args.expression,
    };
    match place.browse(op).await? {
        Response::BrowserEvalResult { value, .. } => {
            let text = value.to_string();
            let mut answer = json!({"tab": args.tab});
            if text.len() <= READ_SIZE {
                answer["value"] = value;
            } else {
                answer["value_start"] = json!(clip(value.as_str().unwrap_or(&text), READ_SIZE));
                answer["next"] = json!("It is too long. Have the expression return less.");
            }
            Ok(answer)
        }
        other => Err(unexpected("a script's value", &other).into()),
    }
}

/// Wait for a page.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// Tab ID.
    tab: String,
    /// Wait until this text is on the page. Without it, until the page has
    /// loaded.
    text: Option<String>,
    /// The longest to wait. Default 10.
    #[schemars(range(min = 1, max = 45))]
    seconds: Option<u64>,
}

pub async fn wait(session: Session, args: Wait) -> Outcome {
    let (place, tab) = session.at(&args.tab).await?;
    let seconds = args.seconds.unwrap_or(10).clamp(1, PATIENCE.as_secs());
    let op = BrowserOp::Wait {
        tab_id: Some(tab.into()),
        text: args.text,
        timeout_ms: Some(seconds * 1000),
    };
    match place.browse(op).await? {
        Response::BrowserTab { tab, .. } => {
            let mut value = place.tab(&tab);
            value["state"] = json!("there");
            Ok(value)
        }
        other => Err(unexpected("waiting for a page", &other).into()),
    }
}

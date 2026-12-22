//! `pu browser`: drive the project's tabs in the machine browser, on the daemon's machine.

use std::path::Path;

use clap::{Subcommand, ValueEnum};
use pu_core::protocol::{
    BrowserDriver, BrowserHistory, BrowserOp, Request, Response, WorkspaceCommand,
};

use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum BrowserAction {
    /// Open a page off screen, for your own checks (starts the machine's browser if needed).
    /// Opening an address you already have open reloads that page instead of adding one
    Open {
        /// Address or local file, e.g. localhost:3000, https://example.com, ./index.html
        url: Option<String>,
    },
    /// Show a page to the person in your workspace: brings it forward if it is already
    /// shown, else adds it beside your other pages, in a new pane to the right of your
    /// chat, or as a tab beside your chat when there is no room. Keeps their focus
    Show {
        /// Address or local file to open first (without one, give the page with --tab)
        url: Option<String>,
    },
    /// List open tabs (the last is the default tab)
    Tabs,
    /// Close a tab; closing the last of any project stops the machine's browser
    Close,
    /// Load an address in the tab and wait for it
    #[command(alias = "navigate")]
    Goto { url: String },
    /// Go back in the tab's history
    Back,
    /// Go forward in the tab's history
    Forward,
    /// Reload the page
    Reload,
    /// Print the page as an outline; interactive elements carry [ref=eN]
    Snapshot,
    /// Click an element by its ref from the latest snapshot
    Click {
        /// e.g. e3
        #[arg(value_name = "REF")]
        element: String,
    },
    /// Replace an element's text (ref from the latest snapshot, or "focused")
    Type {
        /// e.g. e5, or "focused" for the element that has focus
        #[arg(value_name = "REF")]
        element: String,
        text: String,
        /// Press Enter afterwards
        #[arg(long)]
        submit: bool,
    },
    /// Press a key or chord: Enter, Tab, Escape, ArrowDown, Control+a
    Press { key: String },
    /// Scroll the page
    Scroll {
        direction: ScrollDirection,
        /// CSS pixels
        #[arg(default_value_t = 600)]
        amount: u32,
    },
    /// Save a PNG on the daemon's machine and print its path
    Screenshot {
        /// Where to save it (default: ~/.pu/browser/screenshots/)
        path: Option<String>,
        /// Capture the whole page, not just the viewport
        #[arg(long)]
        full_page: bool,
    },
    /// Print console messages, uncaught exceptions and dialogs
    Console {
        /// Clear them after printing
        #[arg(long)]
        clear: bool,
    },
    /// Evaluate a JavaScript expression and print its value
    Eval { expression: String },
    /// Wait for text to appear, or for loading to finish
    Wait {
        /// Text to wait for
        #[arg(long)]
        text: Option<String>,
        /// Give up after this many milliseconds (default 10000, max 120000)
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Hand the tab to a person ("human") or back to agents ("agent")
    Control { driver: Driver },
    /// Sign in to a site (Google, passkeys, password managers) in a visible window of this
    /// machine's browser. Every project is then signed in, and waits until the window closes.
    /// With --tab, that page moves to the window; it is refused from another machine
    #[command(name = "sign-in")]
    SignIn {
        /// The page to sign in on (default: the tab's page)
        url: Option<String>,
        /// Close the sign-in window and go back to the headless browser
        #[arg(long, conflicts_with = "url")]
        done: bool,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    Human,
    Agent,
}

/// The daemon op for a subcommand. `cwd` makes a relative screenshot path
/// absolute; with `--machine` it is `None` and paths are sent as given.
pub fn op_for(action: BrowserAction, tab: Option<String>, cwd: Option<&Path>) -> BrowserOp {
    let tab_id = tab;
    match action {
        BrowserAction::Open { url } | BrowserAction::Show { url: url @ Some(_) } => {
            BrowserOp::Open {
                url: url.map(|url| page_address(&url, cwd)),
                opener: crate::commands::workspace::caller(),
            }
        }
        // Shows the open page named by --tab: the list confirms it exists.
        BrowserAction::Show { url: None } => BrowserOp::List,
        BrowserAction::Tabs => BrowserOp::List,
        BrowserAction::Close => BrowserOp::Close { tab_id },
        BrowserAction::Goto { url } => BrowserOp::Navigate { tab_id, url },
        BrowserAction::Back => BrowserOp::History {
            tab_id,
            direction: BrowserHistory::Back,
        },
        BrowserAction::Forward => BrowserOp::History {
            tab_id,
            direction: BrowserHistory::Forward,
        },
        BrowserAction::Reload => BrowserOp::History {
            tab_id,
            direction: BrowserHistory::Reload,
        },
        BrowserAction::Snapshot => BrowserOp::Snapshot { tab_id },
        BrowserAction::Click { element } => BrowserOp::Click { tab_id, element },
        BrowserAction::Type {
            element,
            text,
            submit,
        } => BrowserOp::Type {
            tab_id,
            element: (!matches!(element.as_str(), "focused" | "-")).then_some(element),
            text,
            submit,
        },
        BrowserAction::Press { key } => BrowserOp::Press { tab_id, key },
        BrowserAction::Scroll { direction, amount } => {
            let amount = f64::from(amount);
            let (dx, dy) = match direction {
                ScrollDirection::Up => (0.0, -amount),
                ScrollDirection::Down => (0.0, amount),
                ScrollDirection::Left => (-amount, 0.0),
                ScrollDirection::Right => (amount, 0.0),
            };
            BrowserOp::Scroll { tab_id, dx, dy }
        }
        BrowserAction::Screenshot { path, full_page } => BrowserOp::Screenshot {
            tab_id,
            path: path.map(|p| match cwd {
                Some(cwd) if !Path::new(&p).is_absolute() => {
                    cwd.join(p).to_string_lossy().into_owned()
                }
                _ => p,
            }),
            full_page,
        },
        BrowserAction::Console { clear } => BrowserOp::Console { tab_id, clear },
        BrowserAction::Eval { expression } => BrowserOp::Eval { tab_id, expression },
        BrowserAction::Wait { text, timeout } => BrowserOp::Wait {
            tab_id,
            text,
            timeout_ms: timeout,
        },
        BrowserAction::SignIn { url, done } => BrowserOp::SignIn {
            tab_id,
            url: url.map(|url| page_address(&url, cwd)),
            done,
        },
        BrowserAction::Control { driver } => BrowserOp::Control {
            tab_id,
            driver: match driver {
                Driver::Human => BrowserDriver::Human,
                Driver::Agent => BrowserDriver::Agent,
            },
        },
    }
}

/// A local file the user named (`./index.html`, `~/.pu/designs/x/index.html`) as a
/// `file://` URL; anything else is sent as typed. Only on this machine (`cwd` set).
fn page_address(url: &str, cwd: Option<&Path>) -> String {
    let Some(cwd) = cwd else {
        return url.to_string();
    };
    let expanded = match url.strip_prefix("~/") {
        Some(rest) => match pu_core::paths::home_dir() {
            Ok(home) => home.join(rest),
            Err(_) => return url.to_string(),
        },
        None => cwd.join(url),
    };
    match pu_core::canon::canonicalize(&expanded) {
        Ok(path) if path.is_file() => file_url(&path),
        _ => url.to_string(),
    }
}

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let encoded: String = path
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '?' => "%3F".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

pub async fn run(
    socket: &Path,
    action: BrowserAction,
    tab: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = crate::commands::project_root_string()?;
    if crate::commands::machine_view::root_is_cwd_fallback() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let show = matches!(action, BrowserAction::Show { .. });
    if show {
        daemon_ctrl::ensure_protocol(
            socket,
            daemon_ctrl::WORKSPACE_PROTOCOL,
            "workspace commands",
        )
        .await?;
    }
    let chosen = tab.clone();
    if matches!(action, BrowserAction::Show { url: None }) && chosen.is_none() {
        return Err(CliError::Other(
            "give an address to show, or the page with --tab <id> (from `pu browser tabs`)".into(),
        ));
    }
    let cwd = if crate::address::is_remote() {
        None
    } else {
        std::env::current_dir().ok()
    };
    let op = op_for(action, tab, cwd.as_deref());
    let resp = client::send_request(
        socket,
        &Request::Browser {
            project_root: project_root.clone(),
            op,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    if show {
        let tab = match &resp {
            Response::BrowserTab { tab, .. } => Some(tab),
            Response::BrowserTabs { tabs } => match &chosen {
                Some(id) => tabs.iter().find(|t| &t.tab_id == id),
                None => tabs.last(),
            },
            _ => None,
        };
        let Some(tab) = tab else {
            return Err(CliError::Other(
                "no page to show; give an address, or open one first with `pu browser open`".into(),
            ));
        };
        let page = tab.tab_id.clone();
        let answer = crate::commands::workspace::send(
            socket,
            project_root,
            None,
            WorkspaceCommand::ShowPage {
                browser_tab: page.clone(),
            },
        )
        .await
        .map_err(|error| {
            CliError::Other(format!(
                "page {page} is open in the browser but was not shown: {error}"
            ))
        })?;
        crate::commands::workspace::print_answer(&answer, json)?;
        if !json && let Some(hint) = output::sign_in_hint(tab) {
            println!("{hint}");
        }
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
    fn given_type_with_focused_should_type_into_the_focused_element() {
        let op = op_for(
            BrowserAction::Type {
                element: "focused".into(),
                text: "hi".into(),
                submit: true,
            },
            None,
            None,
        );
        assert_eq!(
            op,
            BrowserOp::Type {
                tab_id: None,
                element: None,
                text: "hi".into(),
                submit: true
            }
        );
    }

    #[test]
    fn given_a_relative_screenshot_path_should_resolve_it_locally_only() {
        let action = || BrowserAction::Screenshot {
            path: Some("shot.png".into()),
            full_page: false,
        };
        let local = op_for(action(), None, Some(Path::new("/work")));
        let expected = Path::new("/work")
            .join("shot.png")
            .to_string_lossy()
            .into_owned();
        assert!(matches!(local, BrowserOp::Screenshot { path: Some(p), .. } if *p == expected));
        let remote = op_for(action(), None, None);
        assert!(matches!(remote, BrowserOp::Screenshot { path: Some(p), .. } if p == "shot.png"));
    }

    #[test]
    fn given_scroll_directions_should_sign_the_deltas() {
        let up = op_for(
            BrowserAction::Scroll {
                direction: ScrollDirection::Up,
                amount: 300,
            },
            Some("T".into()),
            None,
        );
        assert_eq!(
            up,
            BrowserOp::Scroll {
                tab_id: Some("T".into()),
                dx: 0.0,
                dy: -300.0
            }
        );
    }

    #[test]
    fn given_a_local_file_should_open_it_as_a_file_url() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("my page.html"), "<p>hi</p>").unwrap();
        let address = page_address("my page.html", Some(dir.path()));
        assert!(address.starts_with("file:///"), "{address}");
        assert!(address.ends_with("/my%20page.html"), "{address}");
        assert_eq!(
            page_address("localhost:3000", Some(dir.path())),
            "localhost:3000"
        );
        assert_eq!(page_address("my page.html", None), "my page.html");
    }

    #[test]
    fn given_sign_in_should_name_the_tab_that_moves_to_the_window() {
        let action = |url: Option<&str>, done| BrowserAction::SignIn {
            url: url.map(str::to_string),
            done,
        };
        assert_eq!(
            op_for(action(None, false), Some("T1".into()), None),
            BrowserOp::SignIn {
                tab_id: Some("T1".into()),
                url: None,
                done: false
            }
        );
        assert_eq!(
            op_for(action(Some("example.com"), false), None, None),
            BrowserOp::SignIn {
                tab_id: None,
                url: Some("example.com".into()),
                done: false
            }
        );
    }

    #[test]
    fn given_show_with_an_address_should_open_it_as_the_caller() {
        let op = op_for(
            BrowserAction::Show {
                url: Some("localhost:3000".into()),
            },
            None,
            None,
        );
        assert!(matches!(op, BrowserOp::Open { url: Some(u), .. } if u == "localhost:3000"));
        let op = op_for(BrowserAction::Show { url: None }, Some("T1".into()), None);
        assert_eq!(op, BrowserOp::List);
    }
}

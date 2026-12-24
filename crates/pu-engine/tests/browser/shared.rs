//! One browser for every project (BSI-1 to BSI-6): shared logins, separate tabs, and a
//! sign-in that puts everything back. The sign-in window runs headless here, so these
//! tests need no display; the one that opens a real window is in the parent module.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pu_core::protocol::BrowserTabInfo;
use pu_engine::browser::{BrowserManager, Caller};

use super::*;

const A: &str = "/a";
const B: &str = "/b";

macro_rules! browser_or_skip {
    () => {
        match browser_test_permit().await {
            Some(permit) => permit,
            None => {
                eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
                return;
            }
        }
    };
}

fn manager(tmp: &TempDir) -> BrowserManager {
    BrowserManager::new(Some(tmp.path().join("browser"))).with_windowless_sign_in()
}

async fn open_in(manager: &BrowserManager, project: &str, url: &str) -> BrowserTabInfo {
    let op = BrowserOp::Open {
        url: Some(url.into()),
        opener: Some(format!("ag{project}")),
    };
    match manager.handle(project, op, Caller::Agent).await {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("open in {project}: {other:?}"),
    }
}

async fn tabs(manager: &BrowserManager, project: &str) -> Vec<BrowserTabInfo> {
    match manager
        .handle(project, BrowserOp::List, Caller::Agent)
        .await
    {
        Response::BrowserTabs { tabs } => tabs,
        other => panic!("list {project}: {other:?}"),
    }
}

async fn eval(
    manager: &BrowserManager,
    (project, caller): (&str, Caller),
    tab_id: Option<&str>,
    expression: &str,
) -> Response {
    let op = BrowserOp::Eval {
        tab_id: tab_id.map(str::to_string),
        expression: expression.into(),
    };
    manager.handle(project, op, caller).await
}

fn value(reply: Response) -> serde_json::Value {
    match reply {
        Response::BrowserEvalResult { value, .. } => value,
        other => panic!("eval: {other:?}"),
    }
}

fn code(reply: &Response) -> &str {
    match reply {
        Response::Error { code, .. } => code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn close(tab: &BrowserTabInfo) -> BrowserOp {
    BrowserOp::Close {
        tab_id: Some(tab.tab_id.clone()),
    }
}

fn sign_in_op(tab_id: Option<&str>, url: Option<&str>, done: bool) -> BrowserOp {
    BrowserOp::SignIn {
        tab_id: tab_id.map(str::to_string),
        url: url.map(str::to_string),
        done,
    }
}

/// The browser's process, while it runs.
#[cfg(unix)]
fn running(tmp: &TempDir) -> Option<String> {
    std::fs::read_link(tmp.path().join("browser/profile/SingletonLock"))
        .ok()
        .map(|target| target.to_string_lossy().into_owned())
}

/// The number of the latest frame a pane on `tab` has.
fn newest(tab: &pu_engine::browser::tab::Tab) -> Option<u64> {
    tab.subscribe_frames()
        .borrow()
        .as_ref()
        .map(|frame| frame.seq)
}

async fn eventually(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !done().await {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// BSI-1, BSI-2
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_two_projects_should_share_one_browser_and_its_logins() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    #[cfg(unix)]
    let pid = running(&tmp).expect("a browser on the shared profile");
    let set = eval(
        &manager,
        (A, Caller::Agent),
        Some(&a.tab_id),
        "document.cookie = 'pu_session=signed-in; path=/'; localStorage.setItem('pu_token', 'kept'); 1",
    )
    .await;
    assert_eq!(value(set), 1);

    open_in(&manager, B, &url).await;
    let state = eval(
        &manager,
        (B, Caller::Agent),
        None,
        "document.cookie + ' | ' + localStorage.getItem('pu_token')",
    )
    .await;
    assert_kept(value(state).as_str().unwrap(), "another project opened it");
    #[cfg(unix)]
    assert_eq!(running(&tmp), Some(pid), "one browser for both");
    let profiles: Vec<_> = std::fs::read_dir(tmp.path().join("browser"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().join("Default").exists())
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(profiles, ["profile"], "one profile for both");
    manager.shutdown().await;
}

// BSI-1: Chromium draws only the tab in front, unless told otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_panes_in_two_projects_should_both_stay_live() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let mut panes = Vec::new();
    for project in [A, B] {
        let tab = open_in(&manager, project, &url).await;
        let pane = manager.attach(project, Some(&tab.tab_id)).await.unwrap();
        pane.add_viewer();
        panes.push((project, pane));
    }
    for (project, pane) in &panes {
        eventually("a first frame", async || newest(pane).is_some()).await;
        let seen = newest(pane);
        // Repeated, as the first change may be in a frame already on its way.
        eventually("a frame of the changed page", async || {
            let changed = eval(
                &manager,
                (*project, Caller::Agent),
                None,
                "document.body.append(' more'); document.visibilityState",
            )
            .await;
            value(changed) == "visible" && newest(pane) > seen
        })
        .await;
    }
    for (_, pane) in &panes {
        pane.remove_viewer();
    }
    manager.shutdown().await;
}

// BSI-3
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_another_projects_tab_should_answer_as_if_it_did_not_exist() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;

    assert!(tabs(&manager, B).await.is_empty());
    let default = eval(&manager, (B, Caller::Agent), None, "1").await;
    assert_eq!(code(&default), "BROWSER_NO_TAB");
    assert!(manager.attach(B, None).await.is_err());

    // Whatever B does with A's id, it gets the answer an unknown id gets.
    let ops = |id: &str| {
        let tab_id = Some(id.to_string());
        vec![
            BrowserOp::Snapshot {
                tab_id: tab_id.clone(),
            },
            BrowserOp::Navigate {
                tab_id: tab_id.clone(),
                url: url.clone(),
            },
            BrowserOp::Eval {
                tab_id: tab_id.clone(),
                expression: "1".into(),
            },
            BrowserOp::Screenshot {
                tab_id: tab_id.clone(),
                path: None,
                full_page: false,
            },
            BrowserOp::Console {
                tab_id: tab_id.clone(),
                clear: true,
            },
            sign_in_op(Some(id), None, false),
            BrowserOp::Close { tab_id },
        ]
    };
    for (theirs, unknown) in ops(&a.tab_id).into_iter().zip(ops("no-such-tab")) {
        let what = format!("{theirs:?}");
        for caller in [Caller::Agent, Caller::Viewer] {
            let theirs = manager.handle(B, theirs.clone(), caller).await;
            let unknown = manager.handle(B, unknown.clone(), caller).await;
            assert_eq!(code(&theirs), "BROWSER_TAB_NOT_FOUND", "{what}");
            assert_eq!(
                format!("{theirs:?}").replace(&a.tab_id, "no-such-tab"),
                format!("{unknown:?}"),
                "{what}"
            );
        }
    }
    let attached = manager.attach(B, Some(&a.tab_id)).await;
    assert_eq!(
        attached.err().map(|error| error.code),
        Some("BROWSER_TAB_NOT_FOUND")
    );

    // The same agent id and address in another project is another page.
    let op = BrowserOp::Open {
        url: Some(url.clone()),
        opener: Some(format!("ag{A}")),
    };
    match manager.handle(B, op, Caller::Agent).await {
        Response::BrowserTab { tab, reused } => {
            assert!(!reused);
            assert_ne!(tab.tab_id, a.tab_id);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tabs(&manager, A).await.len(), 1);
    manager.shutdown().await;
}

// BSI-3
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_page_opening_a_page_should_give_it_to_the_same_project() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    open_in(&manager, B, &url).await;
    // B's tab is the last one used, so the new page cannot get its project from that.
    let click = "(() => { const link = document.createElement('a'); link.href = '/second'; \
                 link.target = '_blank'; link.rel = 'opener'; document.body.append(link); \
                 link.click(); return 1; })()";
    let clicked = eval(&manager, (A, Caller::Agent), Some(&a.tab_id), click).await;
    assert_eq!(value(clicked), 1);
    eventually("the page's new tab in its project", async || {
        tabs(&manager, A)
            .await
            .iter()
            .any(|tab| tab.url.ends_with("/second"))
    })
    .await;
    assert_eq!(tabs(&manager, B).await.len(), 1);
    manager.shutdown().await;
}

// BSI-4
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_projects_last_tab_closing_should_stop_the_browser_only_when_no_project_has_one() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let b = open_in(&manager, B, &url).await;
    #[cfg(unix)]
    let pid = running(&tmp);
    assert!(matches!(
        manager.handle(A, close(&a), Caller::Agent).await,
        Response::Ok
    ));
    assert!(tabs(&manager, A).await.is_empty());
    let alive = eval(&manager, (B, Caller::Agent), Some(&b.tab_id), "1 + 1").await;
    assert_eq!(value(alive), 2);
    #[cfg(unix)]
    assert_eq!(running(&tmp), pid);

    assert!(matches!(
        manager.handle(B, close(&b), Caller::Agent).await,
        Response::Ok
    ));
    assert!(tabs(&manager, B).await.is_empty());
    #[cfg(unix)]
    assert_eq!(running(&tmp), None, "nothing uses the browser");
    manager.shutdown().await;
}

// BSI-5: the adopted profile is the one Chromium then runs on, logins and all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_old_profile_should_still_be_signed_in_after_the_move() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().join("browser");
    let before = manager(&tmp);
    sign_in(&before, &url).await;
    set_session_cookie(&before, &url).await;
    before.shutdown().await;
    drop(before);
    // As an older version left it: under `profiles`, beside one never signed in to.
    std::fs::create_dir_all(base.join("profiles/unused/Default")).unwrap();
    std::fs::rename(base.join("profile"), base.join("profiles/p-0123")).unwrap();

    let after = manager(&tmp);
    after.adopt_old_profiles().await;
    assert!(!base.join("profiles").exists());
    let state = signed_in_state(&after, &url).await;
    assert!(state.contains("pu_sid=session-only"), "{state}");
    assert_kept(&state, "the move");
    after.shutdown().await;
}

// BSI-6
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_should_pause_every_project_and_then_put_every_tab_back() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let second = format!("http://{url}/second");
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let b = open_in(&manager, B, &second).await;
    // B's pane, and a ref from before the sign-in.
    let pane = manager.attach(B, Some(&b.tab_id)).await.unwrap();
    pane.add_viewer();
    eventually("B's first frame", async || newest(&pane).is_some()).await;
    let snapshot = BrowserOp::Snapshot {
        tab_id: Some(a.tab_id.clone()),
    };
    let tree = match manager.handle(A, snapshot, Caller::Agent).await {
        Response::BrowserSnapshot { tree, .. } => tree,
        other => panic!("{other:?}"),
    };
    let start = tree.find("[ref=").expect("a ref") + 5;
    let old_ref = tree[start..start + tree[start..].find(']').unwrap()].to_string();
    #[cfg(unix)]
    let headless = running(&tmp);

    let window = match manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("sign-in: {other:?}"),
    };
    assert_eq!(window.tab_id, a.tab_id, "the tab moved into the window");
    assert!(window.sign_in && window.sign_in_owner);
    #[cfg(unix)]
    assert_ne!(running(&tmp), headless, "another browser, same profile");

    // Every project's agents wait. B's pane keeps its stream and last frame, without Done.
    for (project, tab) in [(A, &a), (B, &b)] {
        let refused = eval(&manager, (project, Caller::Agent), Some(&tab.tab_id), "1").await;
        assert_eq!(code(&refused), "BROWSER_SIGNING_IN", "{project}");
        let open = BrowserOp::Open {
            url: Some(url.clone()),
            opener: Some("ag-1".into()),
        };
        let refused = manager.handle(project, open, Caller::Agent).await;
        assert_eq!(code(&refused), "BROWSER_SIGNING_IN", "{project}");
    }
    let waiting = tabs(&manager, B).await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].tab_id, b.tab_id);
    assert!(waiting[0].sign_in && !waiting[0].sign_in_owner);
    assert!(!pane.is_closed() && pane.page().is_none());
    let paused_at = newest(&pane);
    assert!(paused_at.is_some());
    let done = manager
        .handle(B, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert_eq!(code(&done), "BROWSER_SIGNING_IN");

    // A second sign-in, from B, uses the window that is open.
    #[cfg(unix)]
    let window_pid = running(&tmp);
    let more = match manager
        .handle(B, sign_in_op(None, Some(&second), false), Caller::Agent)
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("second sign-in: {other:?}"),
    };
    assert_ne!(more.tab_id, a.tab_id);
    #[cfg(unix)]
    assert_eq!(running(&tmp), window_pid, "the window was not restarted");

    // The person signs in, and ends up on another page.
    let login = eval(
        &manager,
        (A, Caller::Viewer),
        Some(&a.tab_id),
        "document.cookie = 'pu_session=signed-in; path=/'; localStorage.setItem('pu_token', 'kept'); 1",
    )
    .await;
    assert_eq!(value(login), 1);
    let moved = BrowserOp::Navigate {
        tab_id: Some(a.tab_id.clone()),
        url: second.clone(),
    };
    manager.handle(A, moved, Caller::Viewer).await;
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(matches!(done, Response::Ok), "{done:?}");

    // Same ids, last addresses, new login, and B's pane is live again.
    for (project, tab) in [(A, &a), (B, &b), (B, &more)] {
        let listed = tabs(&manager, project).await;
        let back = listed
            .iter()
            .find(|listed| listed.tab_id == tab.tab_id)
            .unwrap_or_else(|| panic!("{project}'s tab is back: {listed:?}"));
        assert!(!back.sign_in && !back.sign_in_owner);
        assert_eq!(back.url, second);
        let state = eval(
            &manager,
            (project, Caller::Agent),
            Some(&tab.tab_id),
            "document.cookie + ' | ' + localStorage.getItem('pu_token')",
        )
        .await;
        assert_kept(value(state).as_str().unwrap(), "the window closed");
    }
    eventually("a new frame in B's pane", async || {
        newest(&pane) > paused_at
    })
    .await;
    // A ref from the old page is refused, never matched to the new one's elements.
    let click = BrowserOp::Click {
        tab_id: Some(a.tab_id.clone()),
        element: old_ref,
    };
    assert!(matches!(
        manager.handle(A, click, Caller::Agent).await,
        Response::Error { .. }
    ));
    // Tabs still belong to their projects.
    let theirs = eval(&manager, (B, Caller::Agent), Some(&a.tab_id), "1").await;
    assert_eq!(code(&theirs), "BROWSER_TAB_NOT_FOUND");
    pane.remove_viewer();
    manager.shutdown().await;
}

// BSI-6: closed by hand rather than with Done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_window_closed_by_hand_should_put_every_tab_back() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let b = open_in(&manager, B, &url).await;
    manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    // A tab a person opens in a pane meanwhile waits for the browser with the rest.
    let op = BrowserOp::Open {
        url: Some(format!("http://{url}/second")),
        opener: None,
    };
    let waiting = match manager.handle(B, op, Caller::Agent).await {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("{other:?}"),
    };
    assert!(waiting.sign_in);
    // What closing the window does: its last page goes.
    let window = manager.attach(A, Some(&a.tab_id)).await.unwrap();
    let page = window.page().expect("in the window");
    page.cdp.send(
        None,
        "Target.closeTarget",
        serde_json::json!({ "targetId": page.target_id }),
    );
    eventually("back to headless", async || {
        let mut all = tabs(&manager, A).await;
        all.extend(tabs(&manager, B).await);
        all.iter().all(|tab| !tab.sign_in)
    })
    .await;
    for (project, tab, title) in [
        (A, &a, "Fixture"),
        (B, &b, "Fixture"),
        (B, &waiting, "Second"),
    ] {
        eventually("agents may go on", async || {
            let reply = eval(
                &manager,
                (project, Caller::Agent),
                Some(&tab.tab_id),
                "document.title",
            )
            .await;
            matches!(&reply, Response::BrowserEvalResult { value, .. } if value == title)
        })
        .await;
    }
    manager.shutdown().await;
}

/// Runs `expression` in the tab's page itself, as no op could while others wait.
async fn look(tab: &pu_engine::browser::tab::Tab, expression: &str) -> serde_json::Value {
    let page = tab.page().expect("a page");
    let reply = page
        .call(
            "Runtime.evaluate",
            serde_json::json!({ "expression": expression, "returnByValue": true }),
        )
        .await
        .unwrap();
    reply["result"]["value"].clone()
}

// BSI-6: the window ends with its last page, so only the person may close one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_should_let_nobody_else_close_or_drive_the_window() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let b = open_in(&manager, B, &url).await;
    manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;

    // The window's only page, and a tab waiting outside it.
    for (project, tab) in [(A, &a), (B, &b)] {
        for caller in [Caller::Agent, Caller::Viewer, Caller::RemoteViewer] {
            let refused = manager.handle(project, close(tab), caller).await;
            assert_eq!(code(&refused), "BROWSER_SIGNING_IN", "{project} {caller:?}");
        }
    }
    // From another machine the window can be watched, not used: its pane's ops
    // (`RemoteViewer`), and plain requests, which count as an agent's.
    let tab_id = Some(a.tab_id.clone());
    let drives = [
        BrowserOp::Click {
            tab_id: tab_id.clone(),
            element: "e1".into(),
        },
        BrowserOp::Type {
            tab_id: tab_id.clone(),
            element: None,
            text: "x".into(),
            submit: true,
        },
        BrowserOp::Navigate {
            tab_id: tab_id.clone(),
            url: format!("http://{url}/second"),
        },
        BrowserOp::Input {
            tab_id: tab_id.clone(),
            event: BrowserInputEvent::Text { text: "x".into() },
        },
        BrowserOp::Eval {
            tab_id,
            expression: "1".into(),
        },
    ];
    for op in drives {
        for caller in [Caller::RemoteViewer, Caller::Agent] {
            let refused = manager.handle(A, op.clone(), caller).await;
            assert_eq!(code(&refused), "BROWSER_SIGNING_IN", "{caller:?}: {op:?}");
        }
    }
    let address = eval(
        &manager,
        (A, Caller::Viewer),
        Some(&a.tab_id),
        "location.pathname",
    )
    .await;
    assert_eq!(value(address), "/", "nobody moved the person's page");
    // Longer than a closed window takes to be noticed.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let typing = eval(&manager, (A, Caller::Viewer), Some(&a.tab_id), "1 + 1").await;
    assert_eq!(value(typing), 2, "the person's page is still there");

    manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    manager.shutdown().await;
}

// BSI-6: panes offer Done from the moment the sign-in starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_done_before_the_window_is_open_should_still_end_the_sign_in() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let start = manager.handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer);
    let done = async {
        eventually("signing in", async || tabs(&manager, A).await[0].sign_in).await;
        manager
            .handle(A, sign_in_op(None, None, true), Caller::Viewer)
            .await
    };
    let (_, done) = tokio::join!(start, done);
    assert!(matches!(done, Response::Ok), "{done:?}");
    let back = tabs(&manager, A).await;
    assert!(
        back.len() == 1 && back[0].tab_id == a.tab_id && !back[0].sign_in,
        "{back:?}"
    );
    manager.shutdown().await;
}

// Done says so when the browser does not go away, rather than answering OK with no tabs left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_browser_that_does_not_exit_should_tell_done() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    // A zero exit wait never confirms an exit.
    let manager = manager(&tmp).with_exit_wait(Duration::ZERO);
    let window = manager
        .handle(A, sign_in_op(None, Some(&url), false), Caller::Viewer)
        .await;
    assert!(matches!(window, Response::BrowserTab { .. }), "{window:?}");
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    match &done {
        Response::Error { code, message, .. } => {
            assert_eq!(code, "BROWSER_LAUNCH_FAILED");
            assert!(message.contains("has not exited"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(tabs(&manager, A).await.is_empty());
    manager.shutdown().await;
}

// The same when the headless browser does not start again.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_does_not_start_after_a_sign_in_should_tell_done() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let browser = wrapper(
        tmp.path(),
        &format!("exec '{}' \"$@\"", installed_browser().display()),
    );
    let manager = manager(&tmp).with_executable(browser.clone());
    open_in(&manager, B, &url).await;
    let window = manager
        .handle(A, sign_in_op(None, Some(&url), false), Caller::Viewer)
        .await;
    assert!(matches!(window, Response::BrowserTab { .. }), "{window:?}");
    std::fs::remove_file(&browser).unwrap();
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    match &done {
        Response::Error { message, .. } => {
            assert!(message.contains("did not start again"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(tabs(&manager, B).await.is_empty());
    // Nobody is signing in any more: a second Done has nothing to end.
    let again = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(matches!(again, Response::Ok), "{again:?}");
    manager.shutdown().await;
}

// A sign-in that is lost on the way back to the headless browser is not an OK.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_session_cookies_that_cannot_be_kept_should_tell_done_and_still_bring_tabs_back() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    let set = "document.cookie = 'pu_sid=1; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Viewer), Some(&a.tab_id), set).await);
    // Nothing can be saved where a folder is in the way.
    let file = tmp
        .path()
        .join("browser/profile")
        .join(pu_engine::browser::session_cookies::FILE);
    std::fs::create_dir_all(file.join("in-the-way")).unwrap();
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert_eq!(code(&done), "BROWSER_SIGN_IN_NOT_KEPT", "{done:?}");
    let back = tabs(&manager, A).await;
    assert!(
        back.len() == 1 && back[0].tab_id == a.tab_id && !back[0].sign_in,
        "{back:?}"
    );
    manager.shutdown().await;
}

// Killed before it could write its cookies: Done says so, and they are kept all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_browser_that_has_to_be_killed_should_tell_done_and_keep_the_cookies() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp).with_graceful_exit(Duration::ZERO);
    let a = open_in(&manager, A, &url).await;
    // The headless browser had to be killed too: that is said as the window opens.
    let started = manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    assert_eq!(code(&started), "BROWSER_SIGN_IN_NOT_KEPT", "{started:?}");
    let set = "document.cookie = 'pu_kept=1; max-age=86400; path=/'; \
               document.cookie = 'pu_sid=1; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Viewer), Some(&a.tab_id), set).await);
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert_eq!(code(&done), "BROWSER_SIGN_IN_NOT_KEPT", "{done:?}");
    let kept = eval(
        &manager,
        (A, Caller::Agent),
        Some(&a.tab_id),
        "document.cookie",
    );
    let kept = value(kept.await).to_string();
    assert!(
        kept.contains("pu_kept=1") && kept.contains("pu_sid=1"),
        "{kept}"
    );
    manager.shutdown().await;
}

// Chromium exits in time, but none of its cookies are on disk: every start here finds them
// gone. They are carried from the headless browser to the window and back, and what is on
// disk meanwhile (each start here copies it) holds only the session cookie.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_did_not_write_its_cookies_should_still_be_signed_in() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let forgets = format!(
        "for arg in \"$@\"; do case \"$arg\" in --user-data-dir=*) \
         rm -f \"${{arg#*=}}\"/Default/Cookies* \"${{arg#*=}}\"/Default/Network/Cookies*; \
         cp \"${{arg#*=}}/{}\" '{}'/on-disk.$$ 2>/dev/null;; esac; done\n\
         exec '{}' \"$@\"",
        pu_engine::browser::session_cookies::FILE,
        tmp.path().display(),
        installed_browser().display()
    );
    let manager = manager(&tmp).with_executable(wrapper(tmp.path(), &forgets));
    let a = open_in(&manager, A, &url).await;
    let set = |caller, name: &str| {
        let script = format!("document.cookie = '{name}=1; max-age=86400; path=/'; 'ok'");
        let (manager, tab) = (&manager, &a.tab_id);
        async move { value(eval(manager, (A, caller), Some(tab), &script).await) }
    };
    set(Caller::Agent, "before").await;
    let session = "document.cookie = 'pu_sid=1; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Agent), Some(&a.tab_id), session).await);
    let started = manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    assert!(
        matches!(started, Response::BrowserTab { .. }),
        "{started:?}"
    );
    set(Caller::Viewer, "in_window").await;
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(matches!(done, Response::Ok), "{done:?}");
    let kept = eval(
        &manager,
        (A, Caller::Agent),
        Some(&a.tab_id),
        "document.cookie",
    );
    let kept = value(kept.await).to_string();
    assert!(
        ["before=1", "in_window=1", "pu_sid=1"]
            .iter()
            .all(|cookie| kept.contains(cookie)),
        "{kept}"
    );
    let on_disk: Vec<String> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("on-disk."))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    assert_eq!(on_disk.len(), 2, "one for each hand-over: {on_disk:?}");
    for file in on_disk {
        assert!(file.contains("pu_sid"), "{file}");
        assert!(
            !["before", "in_window", "expires"]
                .iter()
                .any(|p| file.contains(p)),
            "{file}"
        );
    }
    manager.shutdown().await;
}

// The same on every system, Windows too: with a folder where Chromium keeps its cookies, no
// browser here can write one, so each knows only those it was given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_cannot_write_its_cookies_should_still_be_signed_in() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("browser/profile/Default");
    let databases = [profile.join("Cookies"), profile.join("Network/Cookies")];
    for database in &databases {
        std::fs::create_dir_all(database.join("in-the-way")).unwrap();
    }
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let set = "document.cookie = 'before=1; max-age=86400; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Agent), Some(&a.tab_id), set).await);
    let started = manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    assert!(
        matches!(started, Response::BrowserTab { .. }),
        "{started:?}"
    );
    let set = "document.cookie = 'in_window=1; max-age=86400; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Viewer), Some(&a.tab_id), set).await);
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(matches!(done, Response::Ok), "{done:?}");
    let kept = eval(
        &manager,
        (A, Caller::Agent),
        Some(&a.tab_id),
        "document.cookie",
    );
    let kept = value(kept.await).to_string();
    assert!(
        kept.contains("before=1") && kept.contains("in_window=1"),
        "{kept}"
    );
    manager.shutdown().await;
    assert!(
        databases.iter().all(|d| d.join("in-the-way").is_dir()),
        "Chromium could write its cookies after all"
    );
}

// An agent asked to close the only tab meanwhile, so none comes back. A browser still starts,
// to take the cookies, and is gone again when Done answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_done_with_no_tab_left_should_keep_the_cookies_and_leave_no_browser() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    #[cfg(unix)]
    let starts = tmp.path().join("starts");
    #[cfg(unix)]
    let manager = manager.with_executable(wrapper(
        tmp.path(),
        &format!(
            "echo start >> '{}'\nexec '{}' \"$@\"",
            starts.display(),
            installed_browser().display()
        ),
    ));
    let a = open_in(&manager, A, &url).await;
    manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    let set = "document.cookie = 'pu_kept=1; max-age=86400; path=/'; \
               document.cookie = 'pu_sid=1; path=/'; 'ok'";
    value(eval(&manager, (A, Caller::Viewer), Some(&a.tab_id), set).await);
    let refused = manager.handle(A, close(&a), Caller::Agent).await;
    assert_eq!(code(&refused), "BROWSER_SIGNING_IN");
    let done = manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(matches!(done, Response::Ok), "{done:?}");
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_to_string(&starts).unwrap().lines().count(),
        3,
        "the headless browser, the window, and the one that took the cookies"
    );
    assert!(tabs(&manager, A).await.is_empty());
    // Its session cookies are saved as it closes: written only once it has been asked.
    let file = tmp
        .path()
        .join("browser/profile")
        .join(pu_engine::browser::session_cookies::FILE);
    let saved = std::fs::read_to_string(file).expect("saved by the browser that took them");
    assert!(
        saved.contains("pu_sid") && !saved.contains("pu_kept"),
        "{saved}"
    );
    let b = open_in(&manager, A, &url).await;
    let kept = eval(
        &manager,
        (A, Caller::Agent),
        Some(&b.tab_id),
        "document.cookie",
    );
    let kept = value(kept.await).to_string();
    assert!(
        kept.contains("pu_kept=1") && kept.contains("pu_sid=1"),
        "{kept}"
    );
    manager.shutdown().await;
}

// Closed by hand, so nobody was told: the Done that comes after it says so, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_window_closed_by_hand_that_does_not_exit_should_tell_the_next_done() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp).with_exit_wait(Duration::ZERO);
    let opened = manager
        .handle(A, sign_in_op(None, Some(&url), false), Caller::Viewer)
        .await;
    assert!(matches!(opened, Response::BrowserTab { .. }), "{opened:?}");
    let tab = manager.attach(A, None).await.unwrap();
    let page = tab.page().expect("in the window");
    page.cdp.send(
        None,
        "Target.closeTarget",
        serde_json::json!({ "targetId": page.target_id }),
    );
    // Another project's Done is refused until the sign-in has ended.
    eventually("the sign-in has ended", async || {
        let other = manager.handle(B, sign_in_op(None, None, true), Caller::Viewer);
        matches!(other.await, Response::Ok)
    })
    .await;
    let done = async || {
        manager
            .handle(A, sign_in_op(None, None, true), Caller::Viewer)
            .await
    };
    assert_eq!(code(&done().await), "BROWSER_LAUNCH_FAILED");
    assert!(matches!(done().await, Response::Ok), "said once");
    manager.shutdown().await;
}

/// A page that loads once, and never answers again.
async fn serve_once() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = Arc::new(AtomicBool::new(false));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let served = served.clone();
            // Each on its own: Chromium opens spare connections, and may send the page's
            // request on one of them much later.
            tokio::spawn(async move {
                let mut line = String::new();
                let read = BufReader::new(&mut socket).read_line(&mut line).await;
                if read.is_ok()
                    && line.starts_with("GET / ")
                    && !served.swap(true, Ordering::SeqCst)
                {
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\nonce")
                        .await;
                } else {
                    // Never answered, and kept open.
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    addr.to_string()
}

// BSI-6: a slow page in one project holds the end of the sign-in back; a pane resized
// meanwhile must not keep the wrong size.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_resize_while_tabs_come_back_should_reach_the_page() {
    let _permit = browser_or_skip!();
    let slow = serve_once().await;
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    open_in(&manager, A, &slow).await;
    let b = open_in(&manager, B, &url).await;
    let pane = manager.attach(B, Some(&b.tab_id)).await.unwrap();
    pane.add_viewer();
    manager
        .handle(B, sign_in_op(Some(&b.tab_id), None, false), Caller::Viewer)
        .await;
    let done = manager.handle(B, sign_in_op(None, None, true), Caller::Viewer);
    let resize = async {
        eventually("B's tab is back", async || {
            !tabs(&manager, B).await[0].sign_in
        })
        .await;
        let held = eval(&manager, (B, Caller::Agent), Some(&b.tab_id), "1").await;
        assert_eq!(
            code(&held),
            "BROWSER_SIGNING_IN",
            "A's page is still loading"
        );
        let op = BrowserOp::Resize {
            tab_id: Some(b.tab_id.clone()),
            width: 640,
            height: 480,
            scale: 1.0,
        };
        manager.handle(B, op, Caller::Viewer).await
    };
    let (_, resized) = tokio::join!(done, resize);
    assert!(matches!(resized, Response::Ok), "{resized:?}");
    eventually("the page has the pane's size", async || {
        look(&pane, "innerWidth").await == 640
    })
    .await;
    pane.remove_viewer();
    manager.shutdown().await;
}

// BSI-6: a pane closed during a sign-in must not leave its tab open with nothing showing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_close_refused_during_a_sign_in_should_close_the_tab_after_unless_used() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let a = open_in(&manager, A, &url).await;
    let closed = open_in(&manager, B, &url).await;
    let reused = open_in(&manager, B, &format!("http://{url}/second")).await;
    manager
        .handle(A, sign_in_op(Some(&a.tab_id), None, false), Caller::Viewer)
        .await;
    for (project, tab) in [(A, &a), (B, &closed), (B, &reused)] {
        let refused = manager.handle(project, close(tab), Caller::Agent).await;
        assert_eq!(code(&refused), "BROWSER_SIGNING_IN", "{project}");
    }
    assert_eq!(tabs(&manager, B).await.len(), 2, "not closed yet");
    // The person shows one of them again.
    let pane = manager.attach(B, Some(&reused.tab_id)).await.unwrap();
    pane.add_viewer();
    pane.remove_viewer();

    manager
        .handle(A, sign_in_op(None, None, true), Caller::Viewer)
        .await;
    assert!(tabs(&manager, A).await.is_empty(), "the window's own tab");
    let left = tabs(&manager, B).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].tab_id, reused.tab_id);
    manager.shutdown().await;
}

// REQ-BROWSER-047: a page draws behind the others while it is used, and only then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_tab_nobody_uses_should_let_it_sleep_until_it_is_used_again() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp).with_rest_after(Duration::from_millis(500));
    let mut open = Vec::new();
    for project in [A, B, "/front"] {
        let tab = open_in(&manager, project, &url).await;
        open.push(manager.attach(project, Some(&tab.tab_id)).await.unwrap());
    }
    let (watched, unused) = (&open[0], &open[1]);
    watched.add_viewer();
    eventually("an unused tab sleeps", async || {
        look(unused, "document.visibilityState").await == "hidden"
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        look(watched, "document.visibilityState").await,
        "visible",
        "a watched tab stays awake"
    );
    eventually("an agent wakes its tab", async || {
        let seen = eval(
            &manager,
            (B, Caller::Agent),
            None,
            "document.visibilityState",
        )
        .await;
        value(seen) == "visible"
    })
    .await;
    watched.remove_viewer();
    manager.shutdown().await;
}

// Tabs share one window: when its front tab closes, Chromium draws the others at the
// window's size, and a pane showed its page squashed until it was reloaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_another_projects_tab_closing_should_keep_a_panes_picture_its_size() {
    let _permit = browser_or_skip!();
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = manager(&tmp);
    let shown = open_in(&manager, A, &url).await;
    let pane = manager.attach(A, Some(&shown.tab_id)).await.unwrap();
    pane.add_viewer();
    let size = BrowserOp::Resize {
        tab_id: Some(shown.tab_id.clone()),
        width: 640,
        height: 900,
        scale: 1.0,
    };
    let resized = manager.handle(A, size, Caller::Viewer).await;
    assert!(matches!(resized, Response::Ok), "{resized:?}");
    let mut frames = pane.subscribe_frames();
    let picture = |frames: &tokio::sync::watch::Receiver<
        Option<Arc<pu_engine::browser::tab::Frame>>,
    >| { frames.borrow().as_ref().map(|f| (f.width, f.height)) };
    eventually("the pane's picture has its size", async || {
        picture(&frames) == Some((640.0, 900.0))
    })
    .await;

    let other = open_in(&manager, B, &url).await;
    let closed = manager.handle(B, close(&other), Caller::Agent).await;
    assert!(matches!(closed, Response::Ok), "{closed:?}");
    // The page keeps drawing, and every picture of it the pane gets is the pane's size.
    let drawing =
        "setInterval(() => { document.body.style.paddingTop = (Date.now() % 97) + 'px' }, 50); 1";
    look(&pane, drawing).await;
    let mut seen = 0;
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while seen < 20 {
        tokio::time::timeout_at(until, frames.changed())
            .await
            .expect("the pane keeps getting pictures")
            .unwrap();
        assert_eq!(picture(&frames), Some((640.0, 900.0)), "picture {seen}");
        seen += 1;
    }
    pane.remove_viewer();
    manager.shutdown().await;
}

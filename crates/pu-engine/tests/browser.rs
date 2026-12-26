//! Drives a real headless Chromium through the daemon socket, the way the
//! CLI (agents) and a browser pane (viewers) do. Skipped when the machine has
//! no Chrome/Chromium (set `PU_BROWSER` to point at one).
#![cfg(any(unix, windows))]

#[cfg(windows)]
#[path = "browser/windows.rs"]
mod windows;

#[path = "browser/shared.rs"]
mod shared;

use std::time::Duration;

use pu_core::protocol::{
    BrowserDriver, BrowserInputEvent, BrowserMouseAction, BrowserMouseButton, BrowserOp,
    BrowserSignInNeeded, BrowserSignInReason, Request, Response,
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, SemaphorePermit};

const PAGE: &str = r#"<!doctype html>
<html><head><title>Fixture</title></head>
<body style="margin:0">
  <h1>Sign in</h1>
  <label>Email <input id="email" type="text"></label>
  <button id="go" style="position:absolute;left:0;top:200px;width:200px;height:60px"
    onclick="document.getElementById('out').textContent = 'Hello ' + document.getElementById('email').value; console.log('clicked', 2)">Continue</button>
  <p id="out"></p>
  <a href="/second">Next page</a>
</body></html>"#;

// Each fixture starts its own multi-process Chromium instance. Cap the live
// fixtures so a small CI runner can start them within the production timeout.
static BROWSER_TEST_SLOTS: Semaphore = Semaphore::const_new(2);

/// Set once Chromium has started and answered on this machine.
static BROWSER_WARM: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

/// How long the first start may take, across retries. A freshly provisioned CI
/// runner has been seen to take longer than one DevTools call allows (30 s) for
/// its first few Chromium starts: the browser's files are not cached yet and are
/// scanned as they load. After one start completes, later ones take seconds.
const WARM_UP_BUDGET: Duration = Duration::from_secs(240);

/// Starts Chromium once, alone, until it answers, so its one-time cold start is
/// not charged to whichever tests happen to run first. Each attempt runs under
/// the production timeouts, on a fresh profile; nothing here changes them.
async fn warm_up_browser() {
    use pu_engine::browser::{BrowserManager, Caller};
    let deadline = tokio::time::Instant::now() + WARM_UP_BUDGET;
    let mut attempt = 0;
    loop {
        attempt += 1;
        let tmp = TempDir::new().unwrap();
        let manager = BrowserManager::new(Some(tmp.path().join("browser")));
        let opened = manager
            .handle(
                "/warm-up",
                BrowserOp::Open {
                    url: Some("about:blank".into()),
                    opener: None,
                },
                Caller::Agent,
            )
            .await;
        manager.shutdown().await;
        match opened {
            Response::BrowserTab { .. } => return,
            other if tokio::time::Instant::now() < deadline => {
                eprintln!("browser warm-up attempt {attempt} did not start: {other:?}");
            }
            other => panic!(
                "Chromium did not start within {WARM_UP_BUDGET:?} ({attempt} attempts): {other:?}"
            ),
        }
    }
}

async fn browser_test_permit() -> Option<SemaphorePermit<'static>> {
    // The daemon's warnings (a browser killed because it did not close in
    // time, which can lose a sign-in) reach the CI log beside a failure.
    static LOGS: std::sync::Once = std::sync::Once::new();
    LOGS.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .try_init();
    });
    let path = std::env::var_os("PATH");
    let explicit = std::env::var_os("PU_BROWSER");
    let found = pu_engine::browser::launch::find_browser(explicit.as_deref(), path.as_deref())
        .is_some_and(|p| p.is_file());
    assert!(
        found || std::env::var_os("PU_BROWSER_REQUIRED").is_none(),
        "no Chromium browser installed on the test runner"
    );
    if !found {
        return None;
    }
    BROWSER_WARM.get_or_init(warm_up_browser).await;
    Some(
        BROWSER_TEST_SLOTS
            .acquire()
            .await
            .expect("browser test slots open"),
    )
}

/// A tiny HTTP server: `/second` gets a second page, everything else `PAGE`.
async fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut reader = BufReader::new(&mut socket);
                let mut request = String::new();
                if reader.read_line(&mut request).await.is_err() {
                    return;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).await.unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                if request.contains("/moved") {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    return;
                }
                let body = if request.contains("/second") {
                    "<!doctype html><title>Second</title><p>Second page</p>"
                } else {
                    PAGE
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("localhost:{}", addr.port())
}

struct Client {
    reader: BufReader<pu_transport::ReadHalf>,
    writer: pu_transport::WriteHalf,
}

impl Client {
    async fn connect(sock: &std::path::Path) -> Self {
        let endpoint = pu_transport::Endpoint::for_socket(sock).unwrap();
        let stream = pu_transport::connect(&endpoint).await.unwrap();
        let (reader, writer) = stream.into_split();
        Self {
            reader: BufReader::new(reader),
            writer,
        }
    }

    async fn write(&mut self, request: &Request) {
        let json = serde_json::to_string(request).unwrap();
        self.writer
            .write_all(format!("{json}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn read(&mut self) -> Response {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(30), self.reader.read_line(&mut line))
            .await
            .expect("daemon answered in time")
            .unwrap();
        serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    async fn call(&mut self, request: &Request) -> Response {
        self.write(request).await;
        self.read().await
    }

    /// The browser stream multiplexes replies with frames and state updates.
    async fn browser_reply(&mut self, root: &str) -> Response {
        loop {
            match self.read().await {
                Response::BrowserFrame { seq, .. } => {
                    self.write(&browser(root, BrowserOp::FrameAck { tab_id: None, seq }))
                        .await;
                }
                Response::BrowserTabState { .. } => {}
                reply => return reply,
            }
        }
    }
}

async fn driver_of(agent: &mut Client, root: &str) -> BrowserDriver {
    match agent.call(&browser(root, BrowserOp::List)).await {
        Response::BrowserTabs { tabs } => tabs[0].driver,
        other => panic!("list: {other:?}"),
    }
}

/// Opens `url` as an agent, failing with the reply when no tab comes back.
async fn open(manager: &pu_engine::browser::BrowserManager, url: &str) {
    let opened = manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some(url.into()),
                opener: None,
            },
            pu_engine::browser::Caller::Agent,
        )
        .await;
    assert!(
        matches!(opened, Response::BrowserTab { .. }),
        "open: {opened:?}"
    );
}

async fn snapshot_tree(manager: &pu_engine::browser::BrowserManager) -> String {
    match manager
        .handle(
            "/p",
            BrowserOp::Snapshot { tab_id: None },
            pu_engine::browser::Caller::Agent,
        )
        .await
    {
        Response::BrowserSnapshot { tree, .. } => tree,
        other => panic!("snapshot: {other:?}"),
    }
}

fn browser(root: &str, op: BrowserOp) -> Request {
    Request::Browser {
        project_root: root.to_string(),
        op,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_and_a_viewer_should_share_one_live_tab() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let project = tmp.path().join("app");
    std::fs::create_dir_all(&project).unwrap();
    let engine = pu_engine::engine::Engine::new().with_browser_dir(tmp.path().join("browser"));
    let server = pu_engine::ipc_server::IpcServer::bind(&sock, engine).unwrap();
    let engine = server.engine().clone();
    tokio::spawn(async move { server.run().await.ok() });
    let site = serve().await;
    let root = pu_core::canon::canonicalize(&project)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut agent = Client::connect(&sock).await;

    // Nothing runs until a tab is opened.
    assert!(matches!(
        agent.call(&browser(&root, BrowserOp::List)).await,
        Response::BrowserTabs { tabs } if tabs.is_empty()
    ));

    // An agent opens the dev server, reads it, fills the form and clicks.
    let tab = match agent
        .call(&browser(
            &root,
            BrowserOp::Open {
                url: Some(site.clone()),
                opener: None,
            },
        ))
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("open: {other:?}"),
    };
    assert_eq!(tab.url, format!("http://{site}/"));
    assert_eq!(tab.title, "Fixture");

    let tree = match agent
        .call(&browser(&root, BrowserOp::Snapshot { tab_id: None }))
        .await
    {
        Response::BrowserSnapshot { tree, .. } => tree,
        other => panic!("snapshot: {other:?}"),
    };
    assert!(tree.contains("heading \"Sign in\""), "{tree}");
    let line_ref = |needle: &str| {
        let line = tree
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} in {tree}"));
        let start = line.find("[ref=").unwrap() + 5;
        line[start..line[start..].find(']').unwrap() + start].to_string()
    };
    let email = line_ref("textbox \"Email\"");
    let go = line_ref("button \"Continue\"");

    let typed = agent
        .call(&browser(
            &root,
            BrowserOp::Type {
                tab_id: None,
                element: Some(email.clone()),
                text: "ada".into(),
                submit: false,
            },
        ))
        .await;
    assert!(matches!(typed, Response::Ok), "{typed:?}");
    let clicked = agent
        .call(&browser(
            &root,
            BrowserOp::Click {
                tab_id: None,
                element: go.clone(),
            },
        ))
        .await;
    assert!(matches!(clicked, Response::Ok), "{clicked:?}");
    let waited = agent
        .call(&browser(
            &root,
            BrowserOp::Wait {
                tab_id: None,
                text: Some("Hello ada".into()),
                timeout_ms: Some(5000),
            },
        ))
        .await;
    assert!(matches!(waited, Response::BrowserTab { .. }), "{waited:?}");

    // Typing into the field again replaces its contents.
    agent
        .call(&browser(
            &root,
            BrowserOp::Type {
                tab_id: None,
                element: Some(email),
                text: "grace".into(),
                submit: false,
            },
        ))
        .await;
    match agent
        .call(&browser(
            &root,
            BrowserOp::Eval {
                tab_id: None,
                expression: "document.getElementById('email').value".into(),
            },
        ))
        .await
    {
        Response::BrowserEvalResult { value, .. } => assert_eq!(value, "grace"),
        other => panic!("eval: {other:?}"),
    }

    match agent
        .call(&browser(
            &root,
            BrowserOp::Console {
                tab_id: None,
                clear: false,
            },
        ))
        .await
    {
        Response::BrowserConsole { entries, .. } => {
            assert!(entries.iter().any(|e| e.text == "clicked 2"), "{entries:?}")
        }
        other => panic!("console: {other:?}"),
    }

    match agent
        .call(&browser(
            &root,
            BrowserOp::Screenshot {
                tab_id: None,
                path: None,
                full_page: false,
            },
        ))
        .await
    {
        Response::BrowserScreenshot { path, .. } => {
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        }
        other => panic!("screenshot: {other:?}"),
    }

    // For a model: in the answer, and no file.
    for full_page in [false, true] {
        let picture = BrowserOp::Picture {
            tab_id: Some(tab.tab_id.clone()),
            full_page,
        };
        match agent.call(&browser(&root, picture)).await {
            Response::Pictures { of, pictures, .. } => {
                assert_eq!(of, tab.tab_id);
                assert!(!pictures.is_empty());
                assert!(pictures.iter().all(|one| one.width.max(one.height) <= 1568));
            }
            other => panic!("picture: {other:?}"),
        }
    }

    // A viewer attaches and gets the tab, then live frames.
    let mut viewer = Client::connect(&sock).await;
    match viewer
        .call(&Request::BrowserAttach {
            project_root: root.clone(),
            tab_id: Some(tab.tab_id.clone()),
        })
        .await
    {
        Response::BrowserAttached { tab: attached } => assert_eq!(attached.tab_id, tab.tab_id),
        other => panic!("attach: {other:?}"),
    }
    viewer
        .write(&browser(
            &root,
            BrowserOp::Resize {
                tab_id: None,
                width: 640,
                height: 480,
                scale: 2.0,
            },
        ))
        .await;
    let frame = loop {
        match viewer.read().await {
            Response::BrowserFrame {
                seq,
                data,
                width,
                height,
                ..
            } => break (seq, data, width, height),
            Response::BrowserTabState { .. } => continue,
            other => panic!("expected a frame, got {other:?}"),
        }
    };
    assert!(!frame.1.is_empty());
    assert!(frame.2 > 0.0 && frame.3 > 0.0);
    viewer
        .write(&browser(
            &root,
            BrowserOp::FrameAck {
                tab_id: None,
                seq: frame.0,
            },
        ))
        .await;

    // The person takes over: agent actions are refused, viewer input works.
    viewer
        .write(&browser(
            &root,
            BrowserOp::Control {
                tab_id: None,
                driver: BrowserDriver::Human,
            },
        ))
        .await;
    let control = viewer.browser_reply(&root).await;
    assert!(
        matches!(&control, Response::BrowserTab { tab, .. } if tab.driver == BrowserDriver::Human),
        "{control:?}"
    );
    let refused = agent
        .call(&browser(
            &root,
            BrowserOp::Press {
                tab_id: None,
                key: "Tab".into(),
            },
        ))
        .await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_HUMAN_DRIVING"),
        "{refused:?}"
    );
    // The viewer clicks the button by its position: the click lands in the page.
    agent
        .call(&browser(
            &root,
            BrowserOp::Eval {
                tab_id: None,
                expression: "1".into(),
            },
        ))
        .await; // refused too, but reading still works:
    for action in [BrowserMouseAction::Down, BrowserMouseAction::Up] {
        viewer
            .write(&browser(
                &root,
                BrowserOp::Input {
                    tab_id: None,
                    event: BrowserInputEvent::Mouse {
                        action,
                        x: 100.0,
                        y: 230.0,
                        button: BrowserMouseButton::Left,
                        click_count: 1,
                        modifiers: 0,
                    },
                },
            ))
            .await;
    }
    // Drain frames until the stream has processed the input preceding this snapshot.
    viewer
        .write(&browser(&root, BrowserOp::Snapshot { tab_id: None }))
        .await;
    let reply = viewer.browser_reply(&root).await;
    assert!(
        matches!(reply, Response::BrowserSnapshot { .. }),
        "{reply:?}"
    );
    let mut agent_reader = Client::connect(&sock).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let console = agent_reader
            .call(&browser(
                &root,
                BrowserOp::Console {
                    tab_id: None,
                    clear: false,
                },
            ))
            .await;
        let clicks = match console {
            Response::BrowserConsole { entries, .. } => {
                entries.iter().filter(|e| e.text == "clicked 2").count()
            }
            other => panic!("console: {other:?}"),
        };
        if clicks == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "viewer click never landed"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Navigation shows in the viewer's tab state.
    viewer
        .write(&browser(
            &root,
            BrowserOp::Navigate {
                tab_id: None,
                url: format!("{site}/second"),
            },
        ))
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "navigation never showed"
        );
        match viewer.read().await {
            Response::BrowserTabState { tab } if tab.title == "Second" && !tab.loading => {
                assert!(tab.can_go_back, "{tab:?}");
                break;
            }
            Response::BrowserFrame { seq, .. } => {
                viewer
                    .write(&browser(&root, BrowserOp::FrameAck { tab_id: None, seq }))
                    .await;
            }
            _ => {}
        }
    }

    // Closing the tab ends the viewer's stream and stops the browser.
    let closed = agent
        .call(&browser(
            &root,
            BrowserOp::Close {
                tab_id: Some(tab.tab_id.clone()),
            },
        ))
        .await;
    assert!(matches!(closed, Response::Ok), "{closed:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "viewer never saw the close"
        );
        if let Response::BrowserTabClosed { tab_id } = viewer.read().await {
            assert_eq!(tab_id, tab.tab_id);
            break;
        }
    }
    assert!(matches!(
        agent.call(&browser(&root, BrowserOp::List)).await,
        Response::BrowserTabs { tabs } if tabs.is_empty()
    ));
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_unused_browser_should_stop_it_and_start_fresh_on_next_use() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")))
        .with_idle_stop(Duration::from_secs(5));
    let open = || BrowserOp::Open {
        url: None,
        opener: None,
    };
    let first = manager.handle("/p", open(), Caller::Agent).await;
    assert!(matches!(first, Response::BrowserTab { .. }), "{first:?}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let tabs = manager.handle("/p", BrowserOp::List, Caller::Agent).await;
        if matches!(&tabs, Response::BrowserTabs { tabs } if tabs.is_empty()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "idle browser kept running: {tabs:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let second = manager.handle("/p", open(), Caller::Agent).await;
    assert!(matches!(second, Response::BrowserTab { .. }), "{second:?}");
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_open_whose_page_fails_to_load_should_leave_no_tab_behind() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    // Nothing listens on port 1, so the load fails.
    let open = BrowserOp::Open {
        url: Some("http://127.0.0.1:1/".into()),
        opener: None,
    };
    for _ in 0..2 {
        match manager.handle("/p", open.clone(), Caller::Agent).await {
            Response::Error { code, .. } => assert_eq!(code, "BROWSER_NAVIGATION_FAILED"),
            other => panic!("expected a failed load, got {other:?}"),
        }
    }
    assert!(matches!(
        manager.handle("/p", BrowserOp::List, Caller::Agent).await,
        Response::BrowserTabs { tabs } if tabs.is_empty()
    ));
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_altgr_text_from_a_viewer_should_type_it_in_chromium() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_core::protocol::{BrowserKeyAction, modifiers};
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let open = BrowserOp::Open {
        url: Some("data:text/html,<input id=f autofocus>".into()),
        opener: None,
    };
    assert!(matches!(
        manager.handle("/p", open, Caller::Agent).await,
        Response::BrowserTab { .. }
    ));
    manager
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: None,
                expression: "document.getElementById('f').focus()".into(),
            },
            Caller::Agent,
        )
        .await;
    // A Windows viewer on a German layout: AltGr+Q types `@`, reported as Ctrl+Alt.
    for action in [BrowserKeyAction::Down, BrowserKeyAction::Up] {
        manager
            .handle(
                "/p",
                BrowserOp::Input {
                    tab_id: None,
                    event: BrowserInputEvent::Key {
                        action,
                        key: "@".into(),
                        code: Some("KeyQ".into()),
                        text: Some("@".into()),
                        modifiers: modifiers::CTRL | modifiers::ALT,
                    },
                },
                Caller::Viewer,
            )
            .await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    match manager
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: None,
                expression: "document.getElementById('f').value".into(),
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserEvalResult { value, .. } => assert_eq!(value, "@"),
        other => panic!("eval: {other:?}"),
    }
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_the_last_tab_closed_should_open_again_on_a_fresh_browser() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let open = || BrowserOp::Open {
        url: Some("about:blank".into()),
        opener: None,
    };
    for round in 0..3 {
        let tab = match manager.handle("/p", open(), Caller::Agent).await {
            Response::BrowserTab { tab, .. } => tab,
            other => panic!("round {round}: open failed: {other:?}"),
        };
        // Closing the last tab retires the browser and waits for it to exit,
        // so the next open (same profile) always starts cleanly.
        let closed = manager
            .handle(
                "/p",
                BrowserOp::Close {
                    tab_id: Some(tab.tab_id),
                },
                Caller::Agent,
            )
            .await;
        assert!(matches!(closed, Response::Ok), "round {round}: {closed:?}");
        assert!(matches!(
            manager.handle("/p", BrowserOp::List, Caller::Agent).await,
            Response::BrowserTabs { tabs } if tabs.is_empty()
        ));
    }
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_opening_a_page_it_has_open_should_reuse_that_page() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let page = "data:text/html,<title>Card</title>";
    let open = |opener: Option<&str>| BrowserOp::Open {
        url: Some(page.into()),
        opener: opener.map(Into::into),
    };
    let opened = |resp: Response| match resp {
        Response::BrowserTab { tab, reused } => (tab, reused),
        other => panic!("open failed: {other:?}"),
    };

    let (first, reused) = opened(
        manager
            .handle("/p", open(Some("ag-a")), Caller::Agent)
            .await,
    );
    assert!(!reused);
    assert_eq!(first.opener.as_deref(), Some("ag-a"));
    let (again, reused) = opened(
        manager
            .handle("/p", open(Some("ag-a")), Caller::Agent)
            .await,
    );
    assert!(reused, "the same agent and page reuse the tab");
    assert_eq!(again.tab_id, first.tab_id);
    let (other_agent, reused) = opened(
        manager
            .handle("/p", open(Some("ag-b")), Caller::Agent)
            .await,
    );
    assert!(!reused, "another agent gets its own tab");
    assert_ne!(other_agent.tab_id, first.tab_id);
    let (person, reused) = opened(manager.handle("/p", open(None), Caller::Agent).await);
    assert!(!reused, "an open without an opener always makes a tab");
    assert_ne!(person.tab_id, first.tab_id);
    assert!(matches!(
        manager.handle("/p", BrowserOp::List, Caller::Agent).await,
        Response::BrowserTabs { tabs } if tabs.len() == 3
    ));

    // A page that redirects is still the page the agent asked for.
    let moved = format!("{}/moved", serve().await);
    let open_moved = || BrowserOp::Open {
        url: Some(moved.clone()),
        opener: Some("ag-a".into()),
    };
    let (redirected, _) = opened(manager.handle("/p", open_moved(), Caller::Agent).await);
    assert!(redirected.url.ends_with("/second"), "{}", redirected.url);
    let (again, reused) = opened(manager.handle("/p", open_moved(), Caller::Agent).await);
    assert!(reused, "the redirected page is reused");
    assert_eq!(again.tab_id, redirected.tab_id);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_take_control_then_an_immediate_disconnect_should_hand_the_tab_back_to_agents() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let project = tmp.path().join("app");
    std::fs::create_dir_all(&project).unwrap();
    let engine = pu_engine::engine::Engine::new().with_browser_dir(tmp.path().join("browser"));
    let server = pu_engine::ipc_server::IpcServer::bind(&sock, engine).unwrap();
    let engine = server.engine().clone();
    tokio::spawn(async move { server.run().await.ok() });
    let root = pu_core::canon::canonicalize(&project)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut agent = Client::connect(&sock).await;
    let tab = match agent
        .call(&browser(
            &root,
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
        ))
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("open: {other:?}"),
    };
    // The daemon's own handle on the tab: whether a viewer is still attached.
    let handle = engine
        .browsers()
        .attach(&root, Some(&tab.tab_id))
        .await
        .expect("the tab is open");

    // A pane takes control and its connection ends right after. Even rounds
    // verify the Control ran. Odd rounds close immediately after sending it.
    // Either way the Control must never land after the viewer is gone.
    for round in 0..10 {
        let mut viewer = Client::connect(&sock).await;
        assert!(matches!(
            viewer
                .call(&Request::BrowserAttach {
                    project_root: root.clone(),
                    tab_id: Some(tab.tab_id.clone()),
                })
                .await,
            Response::BrowserAttached { .. }
        ));
        // The daemon replies to the attach before it registers the viewer: wait for
        // the registration, so "no viewers" below can only mean the teardown ran.
        tokio::time::timeout(Duration::from_secs(10), async {
            while !handle.has_viewers() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the viewer registered");
        viewer
            .write(&browser(
                &root,
                BrowserOp::Control {
                    tab_id: None,
                    driver: BrowserDriver::Human,
                },
            ))
            .await;
        if round % 2 == 0 {
            #[cfg(unix)]
            {
                // A Unix socket can send EOF and still read the Control reply.
                viewer.writer.shutdown().await.unwrap();
                let reply = loop {
                    match viewer.read().await {
                        Response::BrowserFrame { .. } | Response::BrowserTabState { .. } => {}
                        reply => break reply,
                    }
                };
                assert!(
                    matches!(reply, Response::BrowserTab { tab, .. } if tab.driver == BrowserDriver::Human),
                    "round {round}: Control was not processed"
                );
                let mut rest = Vec::new();
                use tokio::io::AsyncReadExt;
                tokio::time::timeout(
                    Duration::from_secs(10),
                    viewer.reader.read_to_end(&mut rest),
                )
                .await
                .expect("the daemon ends the half-closed stream")
                .unwrap();
            }
            #[cfg(windows)]
            {
                // Named pipes have no half-close. Observe the reply first, then
                // closing both halves below delivers EOF to the daemon.
                let reply = viewer.browser_reply(&root).await;
                assert!(
                    matches!(reply, Response::BrowserTab { tab, .. } if tab.driver == BrowserDriver::Human),
                    "round {round}: Control was not processed"
                );
            }
        }
        drop(viewer);
        // The viewer's teardown has run...
        let detached = tokio::time::timeout(Duration::from_secs(10), async {
            while handle.has_viewers() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(detached.is_ok(), "round {round}: the viewer never detached");
        // ...and, with the Control already applied before it, left the tab to agents.
        assert_eq!(handle.driver(), BrowserDriver::Agent, "round {round}");
        assert_eq!(
            driver_of(&mut agent, &root).await,
            BrowserDriver::Agent,
            "round {round}"
        );
    }
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_disabled_target_should_refuse_to_type_rather_than_type_elsewhere() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let page = "data:text/html,<input aria-label=First id=a autofocus><input aria-label=Locked id=b disabled>";
    open(&manager, page).await;
    let eval = |expression: &str| BrowserOp::Eval {
        tab_id: None,
        expression: expression.into(),
    };
    manager
        .handle(
            "/p",
            eval("document.getElementById('a').focus()"),
            Caller::Agent,
        )
        .await;
    // The setup holds: the enabled field has focus before typing is tried elsewhere.
    match manager
        .handle(
            "/p",
            eval("document.activeElement && document.activeElement.id"),
            Caller::Agent,
        )
        .await
    {
        Response::BrowserEvalResult { value, .. } => assert_eq!(value, serde_json::json!("a")),
        other => panic!("eval: {other:?}"),
    }
    let tree = match manager
        .handle("/p", BrowserOp::Snapshot { tab_id: None }, Caller::Agent)
        .await
    {
        Response::BrowserSnapshot { tree, .. } => tree,
        other => panic!("snapshot: {other:?}"),
    };
    let locked = tree
        .lines()
        .find(|l| l.contains("\"Locked\""))
        .and_then(|l| l.split("[ref=").nth(1))
        .and_then(|r| r.split(']').next())
        .unwrap_or_else(|| panic!("no ref for Locked in\n{tree}"))
        .to_string();
    let typed = manager
        .handle(
            "/p",
            BrowserOp::Type {
                tab_id: None,
                element: Some(locked),
                text: "secret".into(),
                submit: false,
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&typed, Response::Error { code, .. } if code == "BROWSER_NOT_FOCUSABLE"),
        "{typed:?}"
    );
    // Nothing landed in the field that kept focus.
    match manager
        .handle(
            "/p",
            eval("document.getElementById('a').value"),
            Caller::Agent,
        )
        .await
    {
        Response::BrowserEvalResult { value, .. } => assert_eq!(value, serde_json::json!("")),
        other => panic!("eval: {other:?}"),
    }
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_ref_from_an_earlier_snapshot_of_the_same_page_should_refuse_it() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let page = "data:text/html,<button>One</button><button>Two</button>";
    open(&manager, page).await;
    let first = snapshot_tree(&manager).await;
    assert!(first.contains("[ref=e1]"), "{first}");
    let second = snapshot_tree(&manager).await;
    // The same page again: new numbers, so the old e1 names nothing now.
    assert!(!second.contains("[ref=e1]"), "{second}");
    let clicked = manager
        .handle(
            "/p",
            BrowserOp::Click {
                tab_id: None,
                element: "e1".into(),
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&clicked, Response::Error { code, .. } if code == "BROWSER_REF_NOT_FOUND"),
        "{clicked:?}"
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_no_pane_watching_should_refuse_to_hand_the_tab_to_a_person() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    open(&manager, "about:blank").await;
    // Nobody could hand it back: agents would be locked out.
    let refused = manager
        .handle(
            "/p",
            BrowserOp::Control {
                tab_id: None,
                driver: BrowserDriver::Human,
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_NO_VIEWER"),
        "{refused:?}"
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_pane_stream_should_act_only_on_the_tab_it_attached_to() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let project = tmp.path().join("app");
    std::fs::create_dir_all(&project).unwrap();
    let engine = pu_engine::engine::Engine::new().with_browser_dir(tmp.path().join("browser"));
    let server = pu_engine::ipc_server::IpcServer::bind(&sock, engine).unwrap();
    let engine = server.engine().clone();
    tokio::spawn(async move { server.run().await.ok() });
    let root = pu_core::canon::canonicalize(&project)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut agent = Client::connect(&sock).await;
    let mut open = async || match agent
        .call(&browser(
            &root,
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
        ))
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("open: {other:?}"),
    };
    let shown = open().await;
    let other = open().await;

    let mut viewer = Client::connect(&sock).await;
    assert!(matches!(
        viewer
            .call(&Request::BrowserAttach {
                project_root: root.clone(),
                tab_id: Some(shown.tab_id.clone()),
            })
            .await,
        Response::BrowserAttached { .. }
    ));
    // Driving another tab is refused, and the other tab is untouched.
    viewer
        .write(&browser(
            &root,
            BrowserOp::Close {
                tab_id: Some(other.tab_id.clone()),
            },
        ))
        .await;
    let refused = viewer.browser_reply(&root).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_OTHER_TAB"),
        "{refused:?}"
    );
    // So is opening a tab from the pane's stream.
    viewer
        .write(&browser(
            &root,
            BrowserOp::Open {
                url: None,
                opener: None,
            },
        ))
        .await;
    let refused = viewer.browser_reply(&root).await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_NOT_ON_STREAM"),
        "{refused:?}"
    );
    match agent.call(&browser(&root, BrowserOp::List)).await {
        Response::BrowserTabs { tabs } => assert_eq!(tabs.len(), 2, "{tabs:?}"),
        other => panic!("list: {other:?}"),
    }

    // Its own tab, named or not, still answers.
    viewer
        .write(&browser(
            &root,
            BrowserOp::Snapshot {
                tab_id: Some(shown.tab_id.clone()),
            },
        ))
        .await;
    let answered = viewer.browser_reply(&root).await;
    assert!(
        matches!(&answered, Response::BrowserSnapshot { .. }),
        "{answered:?}"
    );
    engine.kill_all_sessions(Duration::from_millis(10)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_pane_that_left_before_its_resize_turn_should_leave_the_size_alone() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    use std::sync::atomic::AtomicBool;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let size = async |manager: &BrowserManager| match manager
        .handle("/p", BrowserOp::List, Caller::Agent)
        .await
    {
        Response::BrowserTabs { tabs } => (tabs[0].width, tabs[0].height),
        other => panic!("list: {other:?}"),
    };
    open(&manager, "about:blank").await;
    let resize = |width| BrowserOp::Resize {
        tab_id: None,
        width,
        height: 500,
        scale: 1.0,
    };
    // A live pane's resize applies...
    let live = AtomicBool::new(false);
    assert!(matches!(
        manager.resize_for_viewer("/p", resize(700), &live).await,
        Response::Ok
    ));
    assert_eq!(size(&manager).await, (700, 500));
    // ...one whose stream ended before its turn does not.
    let ended = AtomicBool::new(true);
    assert!(matches!(
        manager.resize_for_viewer("/p", resize(900), &ended).await,
        Response::Ok
    ));
    assert_eq!(size(&manager).await, (700, 500));
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_shutdown_while_the_last_tab_closes_should_wait_for_the_browser_to_exit() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    for round in 0..5 {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().join("browser");
        let manager = std::sync::Arc::new(BrowserManager::new(Some(base.clone())));
        let tab = match manager
            .handle(
                "/p",
                BrowserOp::Open {
                    url: Some("about:blank".into()),
                    opener: None,
                },
                Caller::Agent,
            )
            .await
        {
            Response::BrowserTab { tab, .. } => tab,
            other => panic!("open: {other:?}"),
        };
        let profile = base.join("profile");
        #[cfg(unix)]
        let pid: i32 = std::fs::read_link(profile.join("SingletonLock"))
            .expect("Chromium's SingletonLock")
            .to_string_lossy()
            .rsplit('-')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        #[cfg(windows)]
        let processes = windows::process_tree(&profile).await;
        // Closing the last tab retires the browser (and waits for it) while shutdown
        // runs: shutdown must not return before that browser is gone.
        let closing = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .handle(
                        "/p",
                        BrowserOp::Close {
                            tab_id: Some(tab.tab_id),
                        },
                        Caller::Agent,
                    )
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(round * 10)).await;
        manager.shutdown().await;
        #[cfg(unix)]
        {
            // A zombie still "exists" to kill(0); it is gone once reaped, which
            // the manager does before reporting an exit.
            assert_ne!(
                unsafe { libc::kill(pid, 0) },
                0,
                "round {round}: shutdown returned with browser {pid} still running"
            );
        }
        #[cfg(windows)]
        windows::assert_exited(&processes);
        let _ = closing.await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn given_shutdown_during_a_launch_whose_exit_is_unconfirmed_should_keep_the_profile_locked() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().join("browser");
    // A zero exit wait never confirms an exit: a browser that might still be running.
    let first =
        std::sync::Arc::new(BrowserManager::new(Some(base.clone())).with_exit_wait(Duration::ZERO));
    let opening = tokio::spawn({
        let first = first.clone();
        async move {
            first
                .handle(
                    "/p",
                    BrowserOp::Open {
                        url: Some("about:blank".into()),
                        opener: None,
                    },
                    Caller::Agent,
                )
                .await
        }
    });
    // The launch has begun once the daemon owns the profile (just before Chromium starts).
    let owned = base.join("profile.lock");
    tokio::time::timeout(Duration::from_secs(20), async {
        while !owned.exists() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the launch took the profile");
    first.shutdown().await;
    // However the open ended (refused as shutting down, or finished just before),
    // its browser's exit was never confirmed, so the profile stays locked.
    let _ = opening.await.unwrap();
    let second = BrowserManager::new(Some(base.clone()));
    let refused = second
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_PROFILE_IN_USE"),
        "{refused:?}"
    );
    drop(first);
    second.shutdown().await;
}

/// A stand-in browser: a shell script run in place of Chromium.
#[cfg(unix)]
fn wrapper(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("browser-wrapper");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
fn installed_browser() -> std::path::PathBuf {
    let path = std::env::var_os("PATH");
    let explicit = std::env::var_os("PU_BROWSER");
    pu_engine::browser::launch::find_browser(explicit.as_deref(), path.as_deref())
        .expect("a browser, since the permit found one")
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_slower_to_start_than_a_command_timeout_should_still_open_first_time() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    // given: a cold machine, where Chromium answers only after 35 s, longer
    // than the 30 s an ordinary DevTools command may take
    let tmp = TempDir::new().unwrap();
    let browser = installed_browser();
    let slow = wrapper(
        tmp.path(),
        &format!("sleep 35\nexec '{}' \"$@\"", browser.display()),
    );
    let manager = BrowserManager::new(Some(tmp.path().join("browser"))).with_executable(slow);

    // when: an agent opens its first page
    let started = std::time::Instant::now();
    let opened = manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await;

    // then: the first open waits for the browser and succeeds
    assert!(
        matches!(opened, Response::BrowserTab { .. }),
        "open after {:?}: {opened:?}",
        started.elapsed()
    );
    assert!(started.elapsed() >= Duration::from_secs(35));
    manager.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_browser_that_exits_while_starting_should_fail_the_open_at_once() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    // given: a browser that crashes at startup, leaving behind a process
    // that still holds its DevTools pipe open
    let tmp = TempDir::new().unwrap();
    let crashing = wrapper(tmp.path(), "sleep 300 >/dev/null 2>&1 &\nexit 1");
    let manager = BrowserManager::new(Some(tmp.path().join("browser"))).with_executable(crashing);

    // when: an agent opens a page
    let started = std::time::Instant::now();
    let opened = manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some("about:blank".into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await;

    // then: it fails as soon as the browser exits, not after the startup budget
    assert!(
        matches!(&opened, Response::Error { code, message, .. }
            if code == "BROWSER_LAUNCH_FAILED" && message.contains("exited while starting")),
        "{opened:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    manager.shutdown().await;
}

/// Sets a persistent cookie and a localStorage value on `url`'s page in `manager`'s
/// project `/p`, returning the tab id.
async fn sign_in(manager: &pu_engine::browser::BrowserManager, url: &str) -> String {
    use pu_engine::browser::Caller;
    let tab = match manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some(url.into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserTab { tab, .. } => tab.tab_id,
        other => panic!("open: {other:?}"),
    };
    let set = manager
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: Some(tab.clone()),
                expression: "document.cookie = 'pu_session=signed-in; max-age=86400; path=/'; \
                    localStorage.setItem('pu_token', 'kept'); document.cookie"
                    .into(),
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&set, Response::BrowserEvalResult { value, .. }
            if value.as_str().is_some_and(|c| c.contains("pu_session=signed-in"))),
        "set: {set:?}"
    );
    tab
}

/// Opens `url` again in `manager` and reads back what `sign_in` stored.
async fn signed_in_state(manager: &pu_engine::browser::BrowserManager, url: &str) -> String {
    use pu_engine::browser::Caller;
    let tab = match manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some(url.into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserTab { tab, .. } => tab.tab_id,
        other => panic!("reopen: {other:?}"),
    };
    match manager
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: Some(tab),
                expression: "document.cookie + ' | ' + localStorage.getItem('pu_token')".into(),
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserEvalResult { value, .. } => value.as_str().unwrap_or_default().to_string(),
        other => panic!("read: {other:?}"),
    }
}

fn assert_kept(state: &str, how: &str) {
    assert!(
        state.contains("pu_session=signed-in") && state.ends_with("| kept"),
        "a sign-in made under 2 s before {how} was lost: {state:?}"
    );
}

// Chromium writes cookies to disk only every ~30 s: a browser killed right after
// a sign-in loses it. Each way the daemon stops a browser must close it instead.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_just_before_the_last_tab_closes_should_keep_it() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let tab = sign_in(&manager, &url).await;
    let closed = manager
        .handle("/p", BrowserOp::Close { tab_id: Some(tab) }, Caller::Agent)
        .await;
    assert!(matches!(closed, Response::Ok), "close: {closed:?}");
    assert_kept(
        &signed_in_state(&manager, &url).await,
        "the last tab closed",
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_just_before_the_daemon_stops_should_keep_it() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::BrowserManager;
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().join("browser");
    let manager = BrowserManager::new(Some(base.clone()));
    sign_in(&manager, &url).await;
    manager.shutdown().await;
    drop(manager);
    let restarted = BrowserManager::new(Some(base));
    assert_kept(
        &signed_in_state(&restarted, &url).await,
        "the daemon stopped",
    );
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_just_before_an_idle_stop_should_keep_it() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")))
        .with_idle_stop(Duration::from_secs(3));
    sign_in(&manager, &url).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let tabs = manager.handle("/p", BrowserOp::List, Caller::Agent).await;
        if matches!(&tabs, Response::BrowserTabs { tabs } if tabs.is_empty()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "idle browser kept running: {tabs:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_kept(&signed_in_state(&manager, &url).await, "the idle stop");
    manager.shutdown().await;
}

/// Sets a session cookie (no expiry) on `url` in project `/p`.
/// Returns the tab it set the cookie in.
async fn set_session_cookie(manager: &pu_engine::browser::BrowserManager, url: &str) -> String {
    use pu_engine::browser::Caller;
    let tab = match manager
        .handle(
            "/p",
            BrowserOp::Open {
                url: Some(url.into()),
                opener: None,
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserTab { tab, .. } => tab.tab_id,
        other => panic!("open: {other:?}"),
    };
    let set = manager
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: Some(tab.clone()),
                expression: "document.cookie = 'pu_sid=session-only; path=/'; document.cookie"
                    .into(),
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&set, Response::BrowserEvalResult { value, .. }
            if value.as_str().is_some_and(|c| c.contains("pu_sid=session-only"))),
        "set: {set:?}"
    );
    tab
}

// Chromium drops session cookies when it exits, and the machine browser exits
// after 30 idle minutes: a site whose sign-in is a session cookie would sign the
// person out each time. The daemon keeps them across its own browser restarts.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_session_cookie_should_keep_it_across_a_browser_restart() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().join("browser");
    let manager = BrowserManager::new(Some(base.clone()));
    set_session_cookie(&manager, &url).await;
    manager.shutdown().await;
    drop(manager);

    let saved = base
        .join("profile")
        .join(pu_engine::browser::session_cookies::FILE);
    assert!(saved.exists(), "session cookies saved in the profile");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "saved session cookies must be private");
    }

    let restarted = BrowserManager::new(Some(base));
    let state = signed_in_state(&restarted, &url).await;
    assert!(
        state.contains("pu_sid=session-only"),
        "a session cookie was lost across a browser restart: {state:?}"
    );
    assert!(!saved.exists(), "the saved cookies are consumed on restore");
    // Still a session cookie: Chromium reports no expiry for it.
    let session = restarted
        .handle(
            "/p",
            BrowserOp::Eval {
                tab_id: None,
                expression: "cookieStore.get('pu_sid').then((c) => c && c.expires === null)".into(),
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&session, Response::BrowserEvalResult { value, .. } if value == true),
        "restored as a session cookie: {session:?}"
    );
    restarted.shutdown().await;
}

// Closing the last tab stops the browser. On Windows and Linux Chromium quits
// on its own once its last tab closes, which used to beat the daemon's graceful
// close: session cookies went unsaved, and a cookie set just before could be
// lost (MESH-ISSUE.75). The last tab now closes with the browser, gracefully.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_session_cookie_when_the_last_tab_closes_should_keep_it() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    let tab = set_session_cookie(&manager, &url).await;
    let closed = manager
        .handle("/p", BrowserOp::Close { tab_id: Some(tab) }, Caller::Agent)
        .await;
    assert!(matches!(closed, Response::Ok), "close: {closed:?}");
    let state = signed_in_state(&manager, &url).await;
    assert!(
        state.contains("pu_sid=session-only"),
        "a session cookie was lost when the last tab closed: {state:?}"
    );
    manager.shutdown().await;
}

// The sign-in window: a visible browser on the same profile, for sites that refuse
// the headless one. What is signed in there must be there when it goes headless.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_sign_in_window_should_hand_its_sign_ins_back_to_the_headless_browser() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    if !pu_engine::browser::launch::has_display() {
        eprintln!("skipping: no display for a browser window");
        return;
    }
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    open(&manager, &url).await;

    let window = match manager
        .handle(
            "/p",
            BrowserOp::SignIn {
                tab_id: None,
                url: Some(url.clone()),
                done: false,
            },
            Caller::Agent,
        )
        .await
    {
        Response::BrowserTab { tab, .. } => tab,
        other => panic!("sign-in: {other:?}"),
    };
    assert!(window.sign_in, "the tab is marked as the sign-in window's");
    let eval = |caller, expression: &str| {
        manager.handle(
            "/p",
            BrowserOp::Eval {
                tab_id: Some(window.tab_id.clone()),
                expression: expression.into(),
            },
            caller,
        )
    };
    // Agents wait while the person signs in.
    let refused = eval(Caller::Agent, "1").await;
    assert!(
        matches!(&refused, Response::Error { code, .. } if code == "BROWSER_SIGNING_IN"),
        "{refused:?}"
    );
    // Google refuses a browser that reports automation or a headless user agent.
    let reported = eval(
        Caller::Viewer,
        "JSON.stringify([navigator.webdriver, /Headless/.test(navigator.userAgent)])",
    )
    .await;
    assert!(
        matches!(&reported, Response::BrowserEvalResult { value, .. } if value == "[false,false]"),
        "{reported:?}"
    );
    let set = eval(
        Caller::Viewer,
        "document.cookie = 'pu_kept=1; max-age=86400; path=/'; \
         document.cookie = 'pu_sid=1; path=/'; localStorage.setItem('pu_token', 'kept'); 'ok'",
    )
    .await;
    assert!(matches!(set, Response::BrowserEvalResult { .. }), "{set:?}");

    let done = manager
        .handle(
            "/p",
            BrowserOp::SignIn {
                tab_id: None,
                url: None,
                done: true,
            },
            Caller::Agent,
        )
        .await;
    assert!(matches!(done, Response::Ok), "{done:?}");
    let state = signed_in_state(&manager, &url).await;
    assert!(
        state.contains("pu_kept=1") && state.contains("pu_sid=1") && state.ends_with("| kept"),
        "a sign-in made in the window was lost going headless: {state:?}"
    );
    let tabs = manager.handle("/p", BrowserOp::List, Caller::Agent).await;
    assert!(
        matches!(&tabs, Response::BrowserTabs { tabs } if tabs.iter().all(|t| !t.sign_in)),
        "back to headless: {tabs:?}"
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_passkey_request_should_refuse_it_at_once_and_tell_the_panes() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser on this machine (set PU_BROWSER)");
        return;
    };
    use pu_engine::browser::{BrowserManager, Caller};
    let url = serve().await;
    let tmp = TempDir::new().unwrap();
    let manager = BrowserManager::new(Some(tmp.path().join("browser")));
    open(&manager, &url).await;
    let eval = |expression: &str| {
        manager.handle(
            "/p",
            BrowserOp::Eval {
                tab_id: None,
                expression: expression.into(),
            },
            Caller::Agent,
        )
    };
    let value = |reply: Response| match reply {
        Response::BrowserEvalResult { value, .. } => value,
        other => panic!("eval: {other:?}"),
    };
    // Headless, a real request would wait out its timeout (here a minute) with
    // nowhere to show its prompt.
    let outcome = value(
        eval(
            "Promise.race([
              navigator.credentials.create({ publicKey: {
                challenge: new Uint8Array(32), rp: { name: 'Fixture' },
                user: { id: new Uint8Array(16), name: 'u', displayName: 'u' },
                pubKeyCredParams: [{ type: 'public-key', alg: -7 }], timeout: 60000 } })
                .then(() => 'created', (e) => e.name),
              new Promise((r) => setTimeout(() => r('still pending'), 5000)),
            ])",
        )
        .await,
    );
    assert_eq!(outcome, "NotAllowedError");
    assert_eq!(
        value(eval("PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable()").await),
        false
    );
    let refused = || async {
        match manager.handle("/p", BrowserOp::List, Caller::Agent).await {
            Response::BrowserTabs { tabs } => tabs[0].sign_in_needed.clone(),
            other => panic!("list: {other:?}"),
        }
    };
    let asked = Some(BrowserSignInNeeded {
        site: "localhost".into(),
        reason: BrowserSignInReason::Passkey,
        url: format!("http://{url}/"),
    });
    assert_eq!(refused().await, asked);
    let console = manager
        .handle(
            "/p",
            BrowserOp::Console {
                tab_id: None,
                clear: false,
            },
            Caller::Agent,
        )
        .await;
    assert!(
        matches!(&console, Response::BrowserConsole { entries, .. }
            if entries.iter().any(|e| e.text.contains("asked to create a passkey"))),
        "console: {console:?}"
    );
    // Another page of the same site keeps the notice; another site ends it.
    let navigate = |to: String| {
        manager.handle(
            "/p",
            BrowserOp::Navigate {
                tab_id: None,
                url: to,
            },
            Caller::Agent,
        )
    };
    navigate(format!("http://{url}/second")).await;
    assert_eq!(refused().await, asked);
    navigate(format!("http://{}", url.replace("localhost", "127.0.0.1"))).await;
    assert_eq!(refused().await, None);
    manager.shutdown().await;
}

# Browser

**Maturity: SPECIFIED** | ID Prefix: BROWSER | Dependencies: `architecture/ipc-api.md`, `architecture/daemon-engine.md`, `product/machines.md`, `product/desktop-app.md`, `product/ipad-app.md`, `product/windows-app.md`, `product/cli.md`

## Purpose

Give agents and the person directing them a shared web browser, running on the machine where the project's agents run. Agents use it to check the pages they build (a dev server on `localhost:3000`) and to do web tasks; the person watches the same tab live in a browser pane and can take over at any moment. Because the browser runs on the project's own machine, `localhost` means the same thing to the agent and to the pane, and a pane works the same whether the project is on this machine or on another machine in the mesh. A person signs in to a site once per machine, and every project there has it.

## Conceptual Model

- **Machine browser** = the one headless Chromium a daemon runs for all its projects, started on first use and stopped when no project has a tab, after 30 idle minutes, or when the daemon stops. Its profile (cookies, logins, storage) lives in `~/.pu/browser/profile` on that machine and survives restarts. A daemon on a socket of its own (a development build) uses `~/.pu/browser/profile-<hash of the socket's path>` instead.
- **Tab** = a page in the machine browser. It belongs to one project, and its id is the daemon's own. Any agent in that project, the CLI there and every pane on the project can use it; to any other project it doesn't exist. Ops that name no tab use the project's most recently opened or used tab. Logins are shared between projects, tabs are not.
- **Sign-in window** = the machine browser restarted as a visible window on the same profile, for a person to sign in.
- **Browser pane** = a pane tab (`SurfaceContent.browser(tabId, url)`) showing one tab: a live screencast plus the person's input. The pane remembers the tab id and its last URL, so it reattaches after an app relaunch and reopens the page if the tab is gone.
- **Driver** = who is in control of a tab: `agent` (default) or `human`. While a person drives, ops that act on the page from anywhere but a viewer stream are refused; reading the page still works.
- **Viewer stream** = a `browser_attach` connection: frames and tab state out, viewer ops in.
- **iPhone view** = the same viewer stream over the phone's mesh device session. The phone watches a tab with View and drives it with Control (Agents and terminals grant); a workspace holding only browser tabs gets its own sidebar row.

```
agent in a worktree ── pu browser click e3 ──┐
                                               ├─► machine's pu-engine ──DevTools pipe──► headless Chromium
browser pane (Mac / iPad / Windows) ──────────┤        ▲
iPhone ── mesh device session ── browser_attach ┘        │                                              (one profile, tabs per project)
   └── over the machine's existing daemon connection (its own socket, or a mesh machine's)
```

## Research Notes

**Researched: 2026-11-29.** Chromium's DevTools protocol is available over `--remote-debugging-pipe`: the browser reads NUL-terminated JSON commands from one pipe and writes replies and events to the other. On Unix these are fd 3 and 4. Unlike `--remote-debugging-port`, this opens no TCP port, so no other local user or process can reach DevTools directly: only the daemon holds the pipe ends. That is a boundary on DevTools, not on the browser: any client the daemon accepts (the same user's `pu`, agents and panes, per IPC-004 and MACH-002) can drive the browser through the daemon's browser ops, by design. When the pipe closes (the daemon exits or is killed) Chromium exits. Flat session mode (`Target.attachToTarget {flatten: true}`) multiplexes every tab over the one pipe. `Page.startScreencast` emits JPEG frames only when the page changes, and waits for each `Page.screencastFrameAck` before the next. `Accessibility.getFullAXTree` gives a compact page outline whose nodes carry backend DOM ids, which `DOM.getContentQuads` / `DOM.resolveNode` turn back into click points and elements. Verified end to end against Chromium 1243 (`crates/pu-engine/tests/browser.rs`).

**Windows research, 2026-12-02.** Chromium supports CRT descriptors 3 and 4, which Node/libuv maps using the file descriptor table in `STARTUPINFO.lpReserved2`. Chromium also accepts `--remote-debugging-io-pipes=<read HANDLE>,<write HANDLE>` with `--remote-debugging-pipe`. ChromeDriver uses that switch and passes two inherited handles as decimal unsigned 32-bit values in browser input/output order. Chromium checks that each handle is a pipe, adopts it into the CRT and uses synchronous Win32 I/O. PurePoint uses ChromeDriver’s mechanism for the shared Chromium implementation in Chrome, Edge and Brave. The switch also works across different daemon and browser pointer widths. Windows CI exercises the installed Chrome and Edge builds. [Chromium’s handle parser](https://chromium.googlesource.com/chromium/src/+/main/content/browser/devtools/devtools_agent_host_impl.cc) · [ChromeDriver pipe setup](https://chromium.googlesource.com/chromium/src/+/main/chrome/test/chromedriver/net/pipe_builder.cc) · [libuv’s CRT table](https://github.com/libuv/libuv/blob/v1.x/src/win/process-stdio.c) · [Puppeteer pipe option](https://pptr.dev/api/puppeteer.launchoptions) · [Microsoft Edge DevTools Protocol](https://learn.microsoft.com/en-us/microsoft-edge/devtools/protocol) · [Brave stable releases](https://github.com/brave/brave-browser/releases/latest)

The daemon creates two local-only, single-instance pipes with a private DACL and keeps overlapped endpoints for Tokio. It duplicates Chromium’s synchronous endpoints as inheritable only in a suspended staging process. The browser names that process as its parent and inherits only its two endpoints through `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`. The staging process shares a kill-on-close Job Object with the browser and is terminated immediately after launch. This keeps concurrent unrelated launches from inheriting the endpoints and makes Windows terminate the whole browser tree when the daemon dies. A controlled shutdown stops new processes from joining the job, retains handles to the browser and its descendants, and checks that they have exited before releasing the profile. The active process count can reach zero while Windows is still completing a process’s exit. [Win32 process attributes](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute) · [Microsoft’s inheritance isolation pattern](https://devblogs.microsoft.com/oldnewthing/20260511-00/?p=112313) · [Win32 process-termination semantics](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)

Alternatives considered:
- *Browser in the app, driven remotely by agents* (a WKWebView or WebView2 per pane, with agent commands relayed to the app): needs the app open for agents to browse, gives each viewer a different browser, and WKWebView has no DevTools protocol. Rejected.
- *Forward the machine's localhost ports to the viewing device and browse there*: solves viewing, not agent use, and puts dev servers on a second machine's loopback. Rejected for the core; a later port relay can still offer "open in my browser".
- *VNC / WebRTC streaming of a full browser window*: a second protocol and transport beside the daemon's (MACH-002). Rejected.

## Decisions

! [BROWSER-001] The browser runs on the daemon's machine, one Chromium for all its projects on one profile (`~/.pu/browser/profile`), driven over `--remote-debugging-pipe`. No DevTools port is ever opened.
! [BROWSER-002] Everything goes through the daemon protocol: agents use `Request::Browser`, panes use `Request::BrowserAttach` on the same connection the app already holds to that machine. Remote projects need no new transport.
! [BROWSER-003] The browser is found as `PU_BROWSER`, else Chrome, Chromium, Edge or Brave in their usual install locations and on `PATH`, else `~/.pu/browser/chrome/chrome` (`chrome.exe` on Windows). Windows searches the native and x86 Program Files directories and Local AppData. PurePoint does not ship a browser.
! [BROWSER-004] Frames are JPEG (quality 70) at the viewer's pixel density (Chromium is started at `--force-device-scale-factor=2`, because its screencast captures at the browser's own scale, not the emulated one; each viewer's frames are capped at its width × scale), sent with ack-based flow control: at most two frames un-acknowledged per viewer, newer frames replacing undrawn ones, so a slow link drops frames instead of queueing them.
! [BROWSER-005] The viewport follows the pane: a viewer's `resize` sets the page's CSS viewport and device scale, so pages lay out for the pane and clicks map 1:1. With several viewers the last resize wins.
! [BROWSER-006] A person can take control of a tab (`driver: human`); agent ops that act on the page are refused with `BROWSER_HUMAN_DRIVING` until they hand it back, or until the last pane watching the tab closes or disconnects: control belongs to a person at a pane, so a closed pane never locks agents out. A `control` to `human` for a tab no pane is watching is refused with `BROWSER_NO_VIEWER`, whoever sends it. Viewer input is always accepted.
! [BROWSER-007] Agents address elements by `[ref=eN]` from the latest `snapshot`, an indented accessibility outline. Refs are invalidated by the next snapshot and by top-level navigation. Ref numbers continue across a tab's snapshots (a new snapshot never reuses an earlier `eN`), so a stale ref can never name a different element.
! [BROWSER-008] JavaScript dialogs are accepted automatically and recorded in the console, so neither agents nor viewers can be stuck behind one.
! [BROWSER-009] Pages opened by another page (`window.open`, `target=_blank`) become tabs of the project whose page opened them.
! [BROWSER-010] Closing the last pane tab that shows a browser tab closes that tab; closing the last tab of any project stops the browser. Closing one project's last tab leaves the others alone.
! [BROWSER-011] A remote agent's terminal links to loopback addresses (`localhost`, `*.localhost`, `127.0.0.0/8`, `0.0.0.0`, `[::1]`) open in a browser pane of that agent's project, because they name the agent's machine. A local agent's links open in the system browser as before.
! [BROWSER-013] The machine browser is stopped when no op in any project has used it, and no pane has watched it, for 30 minutes. Its panes reopen their last page when shown again, and agents open a new tab (`BROWSER_NO_TAB` tells them to).
! [BROWSER-012] The browser runs on macOS, Linux and Windows daemons. The create dialog and empty pane offer Browser for local and remote projects. A pane whose daemon answers `BROWSER_UNSUPPORTED` shows that the project’s daemon needs an update and restart.
! [BROWSER-014] A pane's attach stream acts only on the tab it attached to: an op naming another tab is refused with `BROWSER_OTHER_TAB`, and `open` with `BROWSER_NOT_ON_STREAM` (a pane opens tabs with a plain `browser` request). At most 8 of a stream's replying ops (navigate, snapshot, click, …) may be running or waiting to be written; past that they are refused with `BROWSER_BUSY`. Acks, input and resizes are never refused, and only a stream's newest resize is applied.
! [BROWSER-015] Passkey (WebAuthn) requests are refused at once with `NotAllowedError`, the error a site gets when a person cancels, so it offers another way to sign in. A headless browser has no window for Chromium's passkey dialog or the system's (iCloud Keychain, Windows Hello, security keys), so a request would otherwise hang until the site's timeout. A script installed in every page (`Page.addScriptToEvaluateOnNewDocument`) refuses `navigator.credentials.create/get` with `publicKey`, answers `false` to the platform-authenticator checks, and leaves conditional (autofill) requests pending. It reports each refusal through a `Runtime.addBinding` binding: the tab's `sign_in_needed` ([BROWSER-018]) names the site and the page, and the tab's console records a warning for agents. Cross-origin iframes run in their own targets and do not get the script yet. The sign-in window ([BROWSER-016]) does not refuse them: it has Chrome's own passkey prompt.
! [BROWSER-016] The machine browser can be restarted as a visible window on the same profile, for sites that refuse the headless browser (Google: a `HeadlessChrome` user agent or `navigator.webdriver`) or need the browser's own interface (passkeys, password managers, extensions). A person starts it from any project with **Sign In…** in a pane's banner, the key button in a Mac or Windows pane, or `pu browser sign-in [url]`. The window is launched without `--headless` and with `--disable-blink-features=AutomationControlled`; the DevTools pipe otherwise sets `navigator.webdriver` even in a window. The headless browser is closed gracefully first. On macOS every launch uses `--use-mock-keychain`, because headless and windowed Chrome otherwise encrypt cookies with different keys. On macOS the window is started with `posix_spawn` and the responsibility-disclaim attribute (the pipe stays on fds 3 and 4), so Chrome answers for its own Bluetooth permission instead of the daemon, which has none; without that, Chrome offers no phone-passkey QR code, only security keys. Refused with `BROWSER_NO_WINDOW` when the machine cannot show a window: no display on Linux, or only `chrome-headless-shell`. Only a client on the daemon's own socket may start or end a sign-in: a peer or device is refused, whatever its grant. Anyone with a shell on the machine as that user counts as local, over SSH too: they already have the whole account.
! [BROWSER-017] A sign-in pauses every project, then puts everything back. The window shows only the page of the project that started it. Meanwhile every tab reports `sign_in`, agents in every project are refused with `BROWSER_SIGNING_IN`, and panes keep their stream and last frame under a notice; the starting project's panes also have Done (`sign_in_owner`). A second sign-in opens its page as another tab of the same window. Until it ends no tab closes (one that was asked to closes afterwards), and peers and devices can't act on any page. They can watch, resize their own pane, and with Control open a tab, which waits and loads when the sign-in ends. The window's session cookies are saved every second, without touching its pages. The pane asks the person to click Done when finished, rather than close the window (REQ-BROWSER-052). When the person closes the window, or uses Done, its browser is closed gracefully and the headless one opens every project's tabs at their last address with the ids they had, so panes and agents carry on. A tab left on a Google sign-in page returns to the site page that led there, because Google's sign-in addresses don't restart cleanly. Pages opened by hand in the window belong to the project that started the sign-in; they come back after Done, and are gone if the person closed them.
! [BROWSER-018] One signal says a page needs the window: `sign_in_needed: {site, reason, url}` on the tab. `passkey`: the page asked for a passkey; `url` is that page. `google`: the page is a Google sign-in or OAuth page (`accounts.google.com`), told by its address as it loads and before anyone types an email, but not the chooser or consent page Google shows someone already signed in; `url` is the site page that led there. It clears when the tab leaves the origin.
! [BROWSER-019] A grant is checked for the project a request names, and the tab must be that project's. A peer or device granted one project therefore never reaches another's tabs, by any op, attach, or op on an attached stream, before or after a sign-in, and the refusal doesn't say whether the tab exists. What it can reach is that project's pages as the signed-in person: logins are the machine's.
! [BROWSER-020] Profiles from before v0.18, one per project in `~/.pu/browser/profiles/`, are replaced once. As the daemon on the default socket starts, and before any launch, it takes `profile.lock`, renames the old profile whose cookies changed last (`Default/Network/Cookies` or `Default/Cookies`) to `profile`, then deletes the others and `profiles/`. The rename is the only commit point: nothing is deleted before it is on disk, and nothing is adopted once `profile` exists, so it can stop anywhere and finish at the next start. If no old profile has a cookie file, there are no sign-ins to keep: none is adopted and all are deleted. If the newest is in use, nothing changes and opening a page fails with `BROWSER_PROFILE_IN_USE`; another one in use is deleted at a later start. Links are removed, never followed. Profiles are not merged.

## Requirements

### Daemon and agents
- REQ-BROWSER-001: Given `pu browser open localhost:3000` in a project with no browser running, should start the machine's browser, open a tab on `http://localhost:3000`, wait up to 15 s for it to load, and print the tab id, URL and title.
- REQ-BROWSER-002: Given `pu browser tabs` with no browser running, should print no tabs and not start one.
- REQ-BROWSER-003: Given `pu browser snapshot`, should print the page as an indented outline with `[ref=eN]` on links, buttons, fields and other interactive elements.
- REQ-BROWSER-004: Given `pu browser click e3` after a snapshot, should scroll the element into view and click its center.
- REQ-BROWSER-005: Given `pu browser type e5 "text"`, should focus the element, replace its contents with the text, and with `--submit` press Enter.
- REQ-BROWSER-006: Given a ref from before the latest snapshot or navigation, should fail with `BROWSER_REF_NOT_FOUND` and ask for a new snapshot, even when the page is unchanged.
- REQ-BROWSER-007: Given `pu browser wait --text "Saved"`, should succeed once the text is on the page, or fail with `BROWSER_TIMEOUT` after the timeout (default 10 s, max 120 s).
- REQ-BROWSER-008: Given `pu browser screenshot [path]`, should save a PNG on the daemon's machine (a relative path resolves against the CLI's directory; with `--machine` it must be absolute) and print its path.
- REQ-BROWSER-009: Given `pu browser console`, should print console messages, uncaught exceptions and dialogs since the tab opened, oldest first.
- REQ-BROWSER-010: Given `pu browser show URL`, should open the page, then ask the app to show it in the caller's workspace (`WorkspaceCommand::ShowPage`) and print the app's answer: already shown → bring it forward; a pane already showing the caller's pages → a tab there; room → a new pane right of the caller's chat; no room → a tab beside the chat. It never moves the person's focus.
- REQ-BROWSER-011: Given an agent in a worktree, should use the project's tabs (the CLI resolves the project from `PU_PROJECT_ROOT`).
- REQ-BROWSER-012: Given no browser found by any of the ways in [BROWSER-003] (no `PU_BROWSER`, no Chrome, Chromium, Edge or Brave in its usual install location or on `PATH`, and no `~/.pu/browser/chrome/chrome` or its Windows `chrome.exe` equivalent), should fail with `BROWSER_NOT_FOUND` naming `PU_BROWSER`.
- REQ-BROWSER-013: Given the daemon is killed, should leave no browser processes behind.
- REQ-BROWSER-014: Given a daemon restart, should start a new browser on the same profile, so logins persist.
- REQ-BROWSER-035: Given a sign-in made just before the browser stops (its last tab closed, the idle stop, or the daemon stopping), should keep it: the browser is asked to close (`Browser.close`), which writes cookies and storage to the profile, and is killed only if it has not exited within 5 s. Chromium writes cookies to disk only about every 30 s, so a kill loses recent sign-ins.
- REQ-BROWSER-036: Given a session cookie (no expiry), should keep it when the daemon stops and restarts the machine's browser (idle stop, last tab closed, daemon restart). As it closes the browser, the daemon first reads `document.cookie` in every open page, because Chromium hands a page's own cookie writes over without waiting and only that read waits for them, then saves the session cookies (`Storage.getCookies`) to `.pu-session-cookies.json` in the profile, readable only by the user (0600 on Unix, the profile's private DACL on Windows). The next browser on that profile sets them (`Storage.setCookies`) before any tab opens, one by one if Chromium refuses them together, and then deletes the file. `--restore-last-session` is not used, because it would also reopen old tabs. A browser that is killed rather than closed keeps none.
- REQ-BROWSER-015: Given a browser unused and unwatched for 30 minutes, should stop it; the next `open` starts it again.
- REQ-BROWSER-039: Given `pu browser sign-in URL` on a machine with a display, should close the headless browser gracefully, open URL in a visible window on the same profile with `navigator.webdriver` false and no `HeadlessChrome` user agent, mark every project's tabs `sign_in`, and refuse every project's agents with `BROWSER_SIGNING_IN`.
- REQ-BROWSER-040: Given the sign-in window is closed (by the person, or with `--done` or the pane's Done), should close it gracefully and reopen every project's tabs in the headless browser at their last address, with the same ids and the cookies, including session cookies, and storage set in the window. Refs from before are refused.
- REQ-BROWSER-048: Given a sign-in window is open, should refuse `close` on every tab with `BROWSER_SIGNING_IN`, whoever asks, so nothing but the person ends the sign-in, and close that tab when the sign-in ends, unless a pane shows it or something has used it since.
- REQ-BROWSER-049: Given a pane on another machine or a device while a sign-in window is open, should let it watch and resize, and refuse its input and other actions on the page with `BROWSER_SIGNING_IN`, whatever its grant. A tab it opens waits, and loads when the sign-in ends.
- REQ-BROWSER-050: Given a sign-in whose browser does not exit, or after which the headless browser does not start again, should close every project's tabs, so panes offer to reopen their page, and answer Done with an error that says so, never `ok`, also when the window was closed by hand first (the next Done from that project says it, once).
- REQ-BROWSER-051: Given cookies that could not be saved or set again as a sign-in began or ended, or a browser that had to be killed then because it did not close within 20 s, should bring the tabs back and answer Done with `BROWSER_SIGN_IN_NOT_KEPT`, never `ok`. A sign-in that lost something as it began, for any project, answers with the same code at once: its window is open all the same.
- REQ-BROWSER-052: Given a sign-in window open, should ask the person, in the pane of the project that started it, to click Done when finished, and save the session cookies every second, for a browser that exits before the daemon can ask it for them. Known limits: on Windows and Linux, Chromium exits with its last window, so closing the window by hand can lose session cookies set since the last save, about a second (MESH-ISSUE.83); Done does not. On every system, a cookie set in the last moment by a script in a frame of another site, or by a page that does not answer within 3 s (one with a dialog open), can be missed.
- REQ-BROWSER-053: Given a sign-in that begins or ends with the browser still running, should keep the persistent cookies even if Chromium did not write them: it does so itself only every 30 s or so and as it exits, and can lose the last ones even then. The daemon holds them in memory, never on disk, until the next browser starts, then sets back those it does not have and that have not expired, with their expiry and attributes, before any tab opens. One that browser has keeps its value, which may be newer.
- REQ-BROWSER-041: Given a sign-in window on macOS, should start it responsible for its own privacy permissions, in its own process group, with only stdin, stdout, stderr and the DevTools pipe inherited.
- REQ-BROWSER-042: Given a page that asks for a passkey (`navigator.credentials.create` or `get` with `publicKey`), should reject it at once with `NotAllowedError`, set the tab's `sign_in_needed` with reason `passkey`, and log a console warning. A later page of the same origin keeps the notice; navigating to another origin clears it.
- REQ-BROWSER-043: Given a tab with `sign_in_needed`, a Mac or Windows pane on a project of its own machine should show "*site* needs a browser window to sign in. You'll stay signed in here afterwards." (for Google, "Google only allows sign-in in a browser window. …") with **Sign In…**, which opens the window on `url`, and a dismiss. On the iPhone, the iPad and panes of another machine it should say to sign in on that machine, by name when known, with no button. A dismissed notice returns for another site (for Google, another site that led there).
- REQ-BROWSER-044: Given a Google sign-in page, in a tab or a popup, should set `sign_in_needed` with reason `google` as it loads.
- REQ-BROWSER-045: Given a tab of another project, should not list it, default to it, reuse it, attach to it, act on it or close it, and should answer as for a tab that doesn't exist.
- REQ-BROWSER-046: Given `sign_in_needed` on a page an agent opens, shows or reads, `pu browser` should tell it to ask the person to use Sign In… in the pane.
- REQ-BROWSER-047: Given tabs of several projects in the one browser, should keep every page that a pane shows, or that was used in the last 3 minutes, visible and drawing, whichever tab is in front, so a pane or an agent in one project never freezes because another opened a tab. Other pages rest, as background tabs do.
- REQ-BROWSER-027: Given `pu browser open URL` or `show URL` from an agent that already has a page open at that URL, should reload and return that page (`reused: true`) instead of opening another. Opens without an agent (`opener` unset) always open a new page.

### Panes
- REQ-BROWSER-016: Given "Open Browser" in an empty tab, should open a new tab in the project and focus the address field.
- REQ-BROWSER-017: Given a browser pane on screen, should show the tab live, with back, forward, reload, the address and who is driving.
- REQ-BROWSER-018: Given a pane resize, should resize the page's viewport to match, at the display's pixel density.
- REQ-BROWSER-019: Given clicks, drags, scrolling, typing, paste (Cmd/Ctrl+V) and copy (Cmd/Ctrl+C) in the pane, should apply them to the page.
- REQ-BROWSER-020: Given "Take Control", should refuse agents' page actions until "Hand Back", or until the last pane showing the tab closes or disconnects.
- REQ-BROWSER-021: Given a pane whose tab was closed elsewhere, should say so and offer to reopen it on its last page.
- REQ-BROWSER-022: Given an app relaunch, should reattach each browser pane to its tab, or reopen its last page if the tab is gone.
- REQ-BROWSER-023: Given a project on a remote machine, should behave the same, running the browser on that machine.
- REQ-BROWSER-024: Given `pu browser show` while the page is already in a pane of the workspace, should select that pane tab instead of opening another.
- REQ-BROWSER-025: Given the pane is not on screen (another tab selected), should stop the screencast for it.
- REQ-BROWSER-026: Given an op on a pane's attach stream that names another tab, or an `open`, should refuse it and leave the other tab untouched.

### iPhone
- REQ-BROWSER-028: Given a browser tab selected on the iPhone with Agents and terminals: View, should show the page live with its title, host and who is driving, and let the person zoom and pan the picture without touching the page.
- REQ-BROWSER-029: Given Agents and terminals: Control, should offer Take Control; while this phone drives, taps, drags, typing, back, forward, reload and the address field act on the page, and the page is resized to the phone's view.
- REQ-BROWSER-030: Given View only, should explain that taking control needs Control, and the daemon should refuse every driving op.
- REQ-BROWSER-031: Given the grant drops to View while the phone drives, should hand the tab back to agents; dropping to Off should close the stream.
- REQ-BROWSER-032: Given a saved workspace that holds only browser tabs, should list it in the sidebar and open its browser tabs.
- REQ-BROWSER-038: Given the phone drives a tab, the driving bar should offer Paste, which types the clipboard's text into the focused field (a copied password or code, without its trailing line break). It reads the clipboard only when tapped, with no system prompt; text over 64 KiB is refused with a notice.
- REQ-BROWSER-033: Given a daemon that predates browser streams, should say the machine needs an update instead of failing.
- REQ-BROWSER-034: Given the app goes to the background or the screen is left, should close the stream, and reopen it on return.

## Sum Sheet

```
browser(machine) := Chromium(~/.pu/browser/profile), lazily started, one per daemon
tab.project fixed at open; tabs(project) := {tab | tab.project = project}; default tab := most recently used in tabs(project)
op(project, tab) ∧ tab ∉ tabs(project) → BROWSER_TAB_NOT_FOUND, as for no tab at all
op(agent, tab) acts_on_page ∧ driver(tab) = human → BROWSER_HUMAN_DRIVING
op(viewer, tab) → always applied
viewer: frames with ≤ 2 un-acked; newest replaces undrawn
pane(surface) := (tabId?, lastUrl?) ; tab gone → open(lastUrl)
closed(last pane showing tab) → close(tab) ; ∀ project: tabs(project) = ∅ → stop(browser)
sign_in(any project) → headless closes, window opens ; window closes → headless reopens every tab, same id, last address
remote terminal link ∧ loopback(link) → open in browser pane of project
```

## Interfaces

- Protocol 20: `Request::Browser { project_root, op: BrowserOp }`, `Request::BrowserAttach { project_root, tab_id? }`; responses `browser_tab` (with `reused`), `browser_tabs`, `browser_snapshot`, `browser_screenshot`, `browser_console`, `browser_eval_result`, `browser_attached`, `browser_frame`, `browser_tab_state`, `browser_tab_closed`; `BrowserOp::Open` carries `opener` (the calling agent), recorded on the tab; `WorkspaceCommand::ShowPage` places a page on screen. See [ipc-api.md](../reference/ipc-api.md#browser).
- CLI: `pu browser open|show|tabs|close|goto|back|forward|reload|snapshot|click|type|press|scroll|screenshot|console|eval|wait|control|sign-in`, with `--tab`, `--json` and the global `--machine`/`--project`. See [cli-reference.md](../guide/cli-reference.md#browser).
- Files on the daemon's machine: `~/.pu/browser/profile/` (0700, a private DACL on Windows), `~/.pu/browser/profile.lock`, `~/.pu/browser/screenshots/`, `~/.pu/browser/chromium.log`.
- Code: `crates/pu-engine/src/browser/` (manager, tabs, profile, DevTools client, launcher, snapshot outline, keys), `crates/pu-engine/src/ipc_server/streams.rs` (`handle_browser_stream`), `crates/pu-cli/src/commands/browser.rs`; macOS/iPad `State/BrowserSession.swift`, `Views/Browser/`; shared iOS canvas `apps/shared/Browser/`; iPhone `apps/purepoint-mobile/PurePoint/PhoneBrowserView.swift`; Windows `apps/purepoint-windows`.

Managed agents' [workspace context](configuration.md#inspecting-managed-workspace-context) includes basic `pu browser` commands, the shared workspace guidance (`pu workspace`, `pu browser show`, keeping the workspace usable) and a pointer to the `pu-design` [skill](skills.md) when the daemon can locate a supported browser executable and has a profile directory. This check does not launch Chromium. Agents use the machine browser through the CLI on their daemon host. ACP sessions continue to use the same CLI path.

## Security

- **An agent acts as the person** on every site they signed in to in this browser, from any project on the machine. That is the point of sharing it, and also why agents must never be given a password: the person signs in.
- **Peers and devices** granted Control of agents and terminals for one project can drive that project's tabs, which are signed in with the machine's logins ([BROWSER-019]).
- **Cookies are not separated by port**, as in any browser. Two projects' dev servers on `localhost` now share cookies, so signing in to one can sign the other out. Give them different host names (`one.localhost`, `two.localhost`) to keep them apart.
- The profile, screenshots and logs are readable by the user only.

## Edge Cases

- **Stale profile lock.** On Unix a daemon killed with `SIGKILL` can leave `SingletonLock` and companion files. The next daemon takes the PurePoint profile lock before removing them. On Windows Chromium opens `lockfile` with delete-on-close. PurePoint holds its own exclusive lock on `profile.lock`, beside the profile, leaves Chromium’s file alone and allows Windows time to release it after a crash. Profiles, screenshots and browser logs inherit the private DACL on `%USERPROFILE%\.pu\browser`. [Chromium’s Windows singleton](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/process_singleton_win.cc)
- **Running as root** (containers, some servers): Chromium refuses its sandbox, so the daemon adds `--no-sandbox` only when its effective uid is 0.
- **Slow pages.** Navigation waits up to 15 s for the load event and then reports the page as it is; `wait` is there for anything slower.
- **Same-document navigation** (`#fragment`): has no load event; navigation returns immediately.
- **Several viewers** of one tab share one screencast; the last resize sets the viewport for all.
- **Keyboard shortcuts.** Cmd/Ctrl+C and +V are handled by the pane (clipboard on the viewing device); other chords are sent to the page with their modifiers, so editing shortcuts follow the browser's platform (Ctrl on a Linux machine). AltGr (Ctrl+Alt on Windows layouts) types its character.
- **IME composition is not supported yet.** No pane is a text-input client (macOS has no `NSTextInputClient`, the iPad canvas is `UIKeyInput` without `UITextInput`, the Windows canvas is a non-editable element), so CJK and other composed input does not reach the page. Paste works as a workaround.
- **No audio or video capture**, file pickers and downloads are not surfaced in v1.
- **Passkeys and Google** don't work in a pane; see [BROWSER-015] and [BROWSER-018]. The person signs in in the window instead ([BROWSER-016]).
- **Signing in reloads every tab.** Something typed in a page but not sent, in any project, is lost, as in any reload.
- **If the headless browser can't start again** after a sign-in, every tab closes and its panes offer to reopen their page.

## Future Work

Deferred from v1 by decision, not open questions: the spec is complete without them.

- IME composition in all three panes: a composition-capable input target that sends committed text as a `text` event and holds key forwarding while composing (see Edge Cases).
- Per-project site allowlist for agent navigation, with approval in the pane.
- Gating `eval` behind approval for agents.
- An "open in my browser" port relay for pages a person wants in their own browser.
- Surfacing downloads and file choosers.

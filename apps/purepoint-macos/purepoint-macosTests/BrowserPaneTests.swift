import Foundation
import Testing

@testable import PurePoint

/// Browser panes: the wire format they share with the daemon, how a browser tab persists,
/// and which terminal links open in one.
struct BrowserPaneTests {

    /// A tab as the daemon sends it, with `extra` fields.
    private func tab(_ extra: String = "") throws -> BrowserTabInfo {
        let fields = #""tab_id":"T","url":"https://a.example/","title":"","loading":false,"driver":"agent","#
            + #""can_go_back":false,"can_go_forward":false,"width":1280,"height":800"#
        return try JSONDecoder().decode(BrowserTabInfo.self, from: Data("{\(fields)\(extra)}".utf8))
    }

    private func needing(_ site: String, _ reason: String, from url: String) throws -> BrowserTabInfo {
        try tab(#","sign_in_needed":{"site":"\#(site)","reason":"\#(reason)","url":"\#(url)"}"#)
    }

    @Test func aPageThatNeedsTheWindowSaysWhyAndWhereToSignIn() throws {
        let plain = try tab()
        #expect(plain.signInNeeded == nil)
        #expect(plain.signInNotice(on: .here, dismissed: nil) == nil)

        let passkey = try needing("example.com", "passkey", from: "https://example.com/login")
        #expect(
            passkey.signInNotice(on: .here, dismissed: nil)
                == "example.com needs a browser window to sign in. You'll stay signed in here afterwards.")
        #expect(
            passkey.signInNotice(on: .machine("studio"), dismissed: nil)
                == "example.com needs a browser window to sign in. Sign in on studio, from this page in PurePoint.")

        let google = try needing("accounts.google.com", "google", from: "https://app.test/")
        #expect(
            google.signInNotice(on: .here, dismissed: nil)
                == "Google only allows sign-in in a browser window. You'll stay signed in here afterwards.")
        #expect(
            google.signInNotice(on: .machine(nil), dismissed: nil)?
                .contains("Sign in on the machine this project is on") == true)
    }

    @Test func aDismissedSignInBannerReturnsForAnotherSite() throws {
        let first = try needing("example.com", "passkey", from: "https://example.com/login")
        let dismissed = try #require(first.signInNeeded?.dismissalKey)
        #expect(first.signInNotice(on: .here, dismissed: dismissed) == nil)
        let again = try needing("example.com", "passkey", from: "https://example.com/again")
        #expect(again.signInNotice(on: .here, dismissed: dismissed) == nil)
        let other = try needing("other.com", "passkey", from: "https://other.com/login")
        #expect(other.signInNotice(on: .here, dismissed: dismissed) != nil)

        // Google's site is always Google: what differs is the site that sent the person there.
        let app = try needing("accounts.google.com", "google", from: "https://app.test/login")
        let two = try needing("accounts.google.com", "google", from: "https://two.test/login")
        #expect(two.signInNotice(on: .here, dismissed: app.signInNeeded?.dismissalKey) != nil)
    }

    @Test func onlyTheProjectThatStartedASignInHereMayFinishIt() throws {
        #expect(try tab().signingIn(on: .here) == nil)
        let waiting = try tab(#","sign_in":true"#)
        let owner = try tab(#","sign_in":true,"sign_in_owner":true"#)
        #expect(owner.signingIn(on: .here)?.canFinish == true)
        #expect(owner.signingIn(on: .here)?.text.contains("Click Done here when you're finished") == true)
        #expect(waiting.signingIn(on: .here)?.canFinish == false)
        #expect(waiting.signingIn(on: .here)?.text.contains("from another project") == true)
        let away = try #require(owner.signingIn(on: .machine("studio")))
        #expect(!away.canFinish)
        #expect(away.text == "Someone is signing in on studio. This page comes back when they finish.")
    }

    @Test func signInNamesTheTabAndTheAddress() throws {
        let start = try json(BrowserOp.signIn(tabId: "T1", url: "https://app.test/login", done: false))
        #expect(start["action"] as? String == "sign_in")
        #expect(start["tab_id"] as? String == "T1")
        #expect(start["url"] as? String == "https://app.test/login")
        #expect(start["done"] == nil)

        let done = try json(BrowserOp.signIn(tabId: nil, url: nil, done: true))
        #expect(done["done"] as? Bool == true)
        #expect(done["tab_id"] == nil)
        #expect(done["url"] == nil)
    }

    @Test @MainActor func paletteFillsTheTargetSurfaceOfARemoteWorkspace() throws {
        let registry = WorkspaceRegistry()
        let appState = AppState(followsLocalDaemon: false)
        let machineId = UUID()
        let endpoint = DaemonEndpoint.machine(machineId)
        let project = ProjectState(
            projectRoot: "/srv/project", service: DaemonWorkspaceService(), registry: registry,
            endpoint: endpoint, host: DaemonProjectHost(client: endpoint.makeClient(), machineId: machineId))
        appState.projects = [project]
        appState.activeProjectRoot = "/another/project"

        var workspace = Workspace.adopting(agentId: "ag-terminal", container: .projectRoot)
        let emptyPaneId = workspace.split(leafId: 0, axis: .vertical)
        let emptyPane = try #require(emptyPaneId)
        let emptySurface = try #require(workspace.focusedSurface?.id)
        let id = workspace.id
        registry.registerRemoteProject(project.projectId, restored: [workspace]) { _, _ in }
        defer { registry.forgetProject(project.projectId) }

        let newTab = try #require(registry.newTab(workspaceId: id, leafId: 0))
        registry.split(workspaceId: id, leafId: 0, axis: .horizontal)
        let splitSurface = try #require(registry.workspace(id: id)?.focusedSurface?.id)
        let splitPane = try #require(registry.workspace(id: id)?.focusedLeafId)

        for target in [emptySurface, newTab, splitSurface] {
            PaneCellView.fillSurface(.openBrowserPane, workspaceId: id, surfaceId: target, at: nil,
                                     appState: appState, registry: registry)
        }

        let result = try #require(registry.workspace(id: id))
        let browser = SurfaceContent.browser(tabId: nil, url: nil)
        #expect(result.panes[emptyPane]?.activeTab == Surface(id: emptySurface, content: browser))
        #expect(result.panes[0]?.tabs == [Surface(id: 0, content: .agent("ag-terminal")),
                                          Surface(id: newTab, content: browser)])
        #expect(result.panes[splitPane]?.activeTab == Surface(id: splitSurface, content: browser))

        PaneCellView.fillSurface(.openSimulatorPane, workspaceId: id, surfaceId: newTab, at: nil,
                                 appState: appState, registry: registry)
        #expect(registry.workspace(id: id)?.surface(id: newTab)?.content == .simulator(simId: nil, name: nil))
        #expect(appState.projectState(forWorkspace: id, registry: registry)?.endpoint.machineId == machineId)
    }

    private func json(_ value: some Encodable) throws -> [String: Any] {
        let data = try JSONEncoder().encode(value)
        return try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    @Test func attachAndOpsEncodeAsTheDaemonReadsThem() throws {
        let attach = try json(DaemonRequest.browserAttach(projectRoot: "/p", tabId: "T1"))
        #expect(attach["type"] as? String == "browser_attach")
        #expect(attach["project_root"] as? String == "/p")
        #expect(attach["tab_id"] as? String == "T1")

        let click = try json(
            DaemonRequest.browser(
                projectRoot: "/p",
                op: .input(
                    tabId: nil,
                    event: .mouse(action: .down, x: 3, y: 4, button: .left, clickCount: 2, modifiers: 8))))
        #expect(click["type"] as? String == "browser")
        let op = try #require(click["op"] as? [String: Any])
        #expect(op["action"] as? String == "input")
        #expect(op["tab_id"] == nil)
        let event = try #require(op["event"] as? [String: Any])
        #expect(event["kind"] as? String == "mouse")
        #expect(event["action"] as? String == "down")
        #expect(event["button"] as? String == "left")
        #expect(event["click_count"] as? Int == 2)
        #expect(event["modifiers"] as? Int == 8)

        let ack = try json(BrowserOp.frameAck(tabId: nil, seq: 7))
        #expect(ack["action"] as? String == "frame_ack")
        #expect(ack["seq"] as? Int == 7)

        let resize = try json(BrowserOp.resize(tabId: "T", width: 800, height: 600, scale: 2))
        #expect(resize["width"] as? Int == 800)
        #expect(resize["scale"] as? Double == 2)
    }

    @Test func framesTabStateAndCloseDecode() {
        let frame = DaemonClient.parse(
            Data(#"{"type":"browser_frame","tab_id":"T","seq":3,"data":"AAAA","width":1280.0,"height":800.0}"#.utf8))
        guard case .browserFrame(let payload) = frame else {
            Issue.record("expected a frame, got \(frame)")
            return
        }
        #expect(payload.seq == 3)
        #expect(payload.width == 1280)

        let state = DaemonClient.parse(
            Data(
                #"{"type":"browser_tab_state","tab":{"tab_id":"T","url":"http://localhost:3000/","title":"App","loading":true,"driver":"human","can_go_back":true,"can_go_forward":false,"width":800,"height":600}}"#
                    .utf8))
        guard case .browserTabState(let tab) = state else {
            Issue.record("expected tab state, got \(state)")
            return
        }
        #expect(tab.isHumanDriving)
        #expect(tab.canGoBack)
        #expect(tab.loading)

        let closed = DaemonClient.parse(Data(#"{"type":"browser_tab_closed","tab_id":"T"}"#.utf8))
        guard case .browserTabClosed(let tabId) = closed else {
            Issue.record("expected closed, got \(closed)")
            return
        }
        #expect(tabId == "T")
    }

    @Test func showPageCommandRoundTrips() throws {
        let command = WorkspaceCommand.showPage(browserTab: "T9")
        let data = try JSONEncoder().encode(command)
        let object = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(object["action"] as? String == "show_page")
        #expect(object["browser_tab"] as? String == "T9")
        #expect(try JSONDecoder().decode(WorkspaceCommand.self, from: data) == command)
    }

    @Test func browserTabsPersistTheirTabAndPage() throws {
        let surface = Surface(id: 4, content: .browser(tabId: "T1", url: "http://localhost:5173/"))
        let data = try JSONEncoder().encode(PersistedSurface(surface))
        let restored = try JSONDecoder().decode(PersistedSurface.self, from: data).surface
        #expect(restored == surface)

        // Files written before browser tabs have neither field.
        let old = try JSONDecoder().decode(
            PersistedSurface.self, from: Data(#"{"id":1,"kind":"file","path":"/a"}"#.utf8))
        #expect(old.surface == Surface(id: 1, content: .file(path: "/a")))
    }

    @Test func tabsPersistWhoOpenedThem() throws {
        let surface = Surface(
            id: 3, content: .browser(tabId: "T1", url: nil), openedBy: "ag-a", openedAtMs: 1_700_000_000_000)
        let data = try JSONEncoder().encode(PersistedSurface(surface))
        let object = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        // camelCase like the rest of `.pu/workspaces.json`, which Windows reads and writes too.
        #expect(object["openedBy"] as? String == "ag-a")
        #expect((object["openedAtMs"] as? NSNumber)?.int64Value == 1_700_000_000_000)
        #expect(try JSONDecoder().decode(PersistedSurface.self, from: data).surface == surface)

        // A tab the person opened has neither key.
        let plain = try JSONEncoder().encode(PersistedSurface(Surface(id: 1, content: .empty)))
        let plainObject = try #require(JSONSerialization.jsonObject(with: plain) as? [String: Any])
        #expect(plainObject["openedBy"] == nil && plainObject["openedAtMs"] == nil)
    }

    @Test func workspaceDocumentRoundTripsTheOpener() throws {
        var workspace = Workspace.adopting(agentId: "ag-a", container: .projectRoot)
        let opened = workspace.newTab(leafId: 0, content: .browser(tabId: "T1", url: nil))
        let page = try #require(opened)
        workspace.markOpened(page, by: "ag-a", at: 42)
        let data = try #require(WorkspacePersistence.documentData([workspace], activeWorkspaceId: nil))
        let restored = WorkspacePersistence.workspaces(from: data)
        #expect(restored.first?.surface(id: page)?.openedBy == "ag-a")
        #expect(restored.first?.surface(id: page)?.openedAtMs == 42)
        #expect(restored == [workspace])
    }

    @Test func onlyLoopbackWebLinksCountAsTheMachines() throws {
        for link in [
            "http://localhost:3000", "https://app.localhost/x", "http://127.0.0.1:8080", "http://127.0.1.1:5173",
            "http://0.0.0.0:4000",
        ] {
            #expect(BrowserLinks.isLoopback(try #require(URL(string: link))), "\(link)")
        }
        for link in [
            "https://example.com", "file:///tmp/a", "ssh://localhost", "http://192.168.1.4",
            "http://127.0.0.256", "http://127.example.com",
        ] {
            #expect(!BrowserLinks.isLoopback(try #require(URL(string: link))), "\(link)")
        }
    }

    @Test @MainActor func aRemoteTerminalsLoopbackLinkOpensInABrowserPane() throws {
        var opened: [String] = []
        var fellBack: [URL] = []
        // Restores whatever opener the app installed, so other tests see it unchanged.
        let installed = BrowserLinks.open
        defer { BrowserLinks.open = installed }
        BrowserLinks.open = { agentId, url in
            opened.append("\(agentId) \(url.absoluteString)")
            return true
        }
        let remote = BrowserLinks.handler(agentId: "ag-1", isRemote: { true }, fallback: { fellBack.append($0) })
        remote(try #require(URL(string: "http://localhost:3000")))
        remote(try #require(URL(string: "https://example.com")))
        #expect(opened == ["ag-1 http://localhost:3000"])
        #expect(fellBack.map(\.absoluteString) == ["https://example.com"])

        let local = BrowserLinks.handler(agentId: "ag-2", isRemote: { false }, fallback: { fellBack.append($0) })
        local(try #require(URL(string: "http://localhost:3000")))
        #expect(opened.count == 1)
        #expect(fellBack.count == 2)
    }

    @Test func tabTitlesNameTheHost() {
        #expect(BrowserAddress.tabTitle(for: nil) == "Browser")
        #expect(BrowserAddress.tabTitle(for: "about:blank") == "Browser")
        #expect(BrowserAddress.tabTitle(for: "http://localhost:3000/login") == "localhost:3000")
        #expect(BrowserAddress.tabTitle(for: "https://docs.rs/tokio") == "docs.rs")
        #expect(BrowserAddress.fieldText(for: "about:blank") == "")
    }

    @Test func aStoppedAttachNeverDisplacesItsReplacementsStream() async throws {
        let writer = ViewerStreamWriter()
        let replacement = RecordingByteStream()
        let stale = RecordingByteStream()
        // The replacement attach registers first; the stopped one resumes late.
        #expect(await writer.use(replacement, for: 2))
        #expect(!(await writer.use(stale, for: 1)))
        let op = DaemonRequest.browser(projectRoot: "/p", op: .frameAck(tabId: nil, seq: 1))
        // An op bound to the old attach never reaches the replacement's stream.
        await writer.send(op, on: 1)
        #expect(replacement.written.isEmpty)
        await writer.send(op, on: 2)
        #expect(replacement.written.count == 1)
        #expect(stale.written.isEmpty)
    }
}

/// A stream that records what is written to it and never receives anything.
private final class RecordingByteStream: DaemonByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var chunks: [Data] = []

    var written: [Data] { lock.withLock { chunks } }

    func send(_ data: Data) async throws { lock.withLock { chunks.append(data) } }
    func receive() async throws -> Data { throw CancellationError() }
    func close() {}
}

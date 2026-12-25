import CoreGraphics
import Foundation
import Observation

/// Text helpers for browser panes.
nonisolated enum BrowserAddress {
    /// A pane tab's title: the page's host (and port), or "Browser" before a page loads.
    static func tabTitle(for url: String?) -> String {
        guard let url, !url.isEmpty, url != "about:blank" else { return "Browser" }
        guard let components = URLComponents(string: url), let host = components.host, !host.isEmpty else {
            return url
        }
        if let port = components.port { return "\(host):\(port)" }
        return host
    }

    /// What the address field shows: blank for a blank page.
    static func fieldText(for url: String?) -> String {
        guard let url, url != "about:blank" else { return "" }
        return url
    }
}

/// Where a remote terminal's loopback links go. `http://localhost:3000` printed by an agent on
/// another machine means that machine, so it opens in a browser pane of the agent's project
/// (whose browser runs there) instead of this device's browser.
@MainActor
enum BrowserLinks {
    /// Opens `url` in a browser pane beside the agent's terminal; false if it could not.
    static var open: ((_ agentId: String, _ url: URL) -> Bool)?

    nonisolated static func isLoopback(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
            let host = url.host?.lowercased()
        else { return false }
        return host == "localhost" || host.hasSuffix(".localhost") || isLoopbackIPv4(host) || host == "0.0.0.0"
            || host == "::1" || host == "[::1]"
    }

    /// Any of 127.0.0.0/8, written as a dotted quad.
    nonisolated private static func isLoopbackIPv4(_ host: String) -> Bool {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4, parts.first == "127" else { return false }
        return parts.allSatisfy { part in
            !part.isEmpty && part.count <= 3 && part.allSatisfy(\.isASCII) && part.allSatisfy(\.isNumber)
                && (Int(part) ?? 256) <= 255
        }
    }

    /// The terminal link handler: loopback links of a remote agent go to a browser pane.
    static func handler(agentId: String, isRemote: @escaping () -> Bool, fallback: @escaping (URL) -> Void)
        -> (URL) -> Void
    {
        { url in
            if isRemote(), isLoopback(url), open?(agentId, url) == true { return }
            fallback(url)
        }
    }
}

/// One browser pane's live view of one of the project's tabs in its machine's browser.
///
/// The browser runs on the project's daemon's machine; a `ViewerStream` holds the
/// `browser_attach` stream to that daemon, and this draws its frames and sends the person's
/// input on it. A pane opened without a tab opens one first. A tab keeps its id
/// and its stream through a sign-in; one that is gone (the browser stopped or the daemon
/// restarted) is reopened on its last page.
@MainActor @Observable
final class BrowserSession: ViewerStreamOwner {
    enum Phase: Equatable {
        case connecting
        case live
        /// The tab closed (from `pu browser close`, or the browser exited).
        case closed
        case failed(String)
    }

    private(set) var phase: Phase = .connecting
    private(set) var tab: BrowserTabInfo?
    private(set) var frame: CGImage?
    /// The CSS viewport the current frame shows, for mapping input coordinates.
    private(set) var frameSize = CGSize(width: 1280, height: 800)
    /// A transient problem to show over the page (a failed navigation, a refused action).
    var notice: String? { notices.content }

    private let notices = ViewerNotice<String>()
    @ObservationIgnored let projectRoot: String
    @ObservationIgnored private let stream: ViewerStream
    @ObservationIgnored private var tabId: String?
    @ObservationIgnored private var lastURL: String?
    @ObservationIgnored private let onTabChange: @MainActor (String, String?) -> Void
    @ObservationIgnored private var viewport: (width: Int, height: Int, scale: Double)?
    /// Copy requests sent on the live stream and not yet answered. Every eval this pane
    /// sends is a copy, so each eval result answers one of them, in whatever order.
    @ObservationIgnored private var pendingCopies = 0

    init(
        client: DaemonClient, projectRoot: String, tabId: String?, url: String?,
        onTabChange: @escaping @MainActor (String, String?) -> Void
    ) {
        self.stream = ViewerStream(client: client)
        self.projectRoot = projectRoot
        self.tabId = tabId
        self.lastURL = url
        self.onTabChange = onTabChange
        stream.owner = self
    }

    var isHumanDriving: Bool { tab?.isHumanDriving ?? false }

    func start() { stream.start() }
    func stop() { stream.stop() }

    /// Opens a fresh tab on the last page, after the tab closed.
    func reopen() {
        stop()
        tabId = nil
        start()
    }

    // MARK: - Actions

    /// Opens this tab in a visible browser window on this machine, where the person can sign in
    /// with Google, a passkey or a password manager. The tab keeps its id: the pane's stream
    /// says while the window is open, and shows the page again when it closes.
    func signIn() {
        guard let tab else { return }
        sendRequest(.signIn(tabId: tab.tabId, url: tab.signInNeeded?.url, done: false))
    }

    /// Closes the sign-in window, for every project's tabs.
    func finishSignIn() {
        sendRequest(.signIn(tabId: nil, url: nil, done: true))
    }

    private func sendRequest(_ op: BrowserOp) {
        Task { [weak self] in
            guard let self else { return }
            do {
                let reply = try await stream.client.send(.browser(projectRoot: projectRoot, op: op))
                if case .error(_, let message, _) = reply { notices.show(message) }
            } catch {
                notices.show(error.localizedDescription)
            }
        }
    }

    func navigate(to address: String) {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty else { return }
        send(.navigate(tabId: nil, url: address))
    }

    func goBack() { send(.history(tabId: nil, direction: "back")) }
    func goForward() { send(.history(tabId: nil, direction: "forward")) }
    func reload() { send(.history(tabId: nil, direction: "reload")) }

    /// Take the tab from agents, or hand it back to them.
    func setHumanDriving(_ human: Bool) {
        send(.control(tabId: nil, driver: human ? "human" : "agent"))
    }

    func input(_ event: BrowserInputEvent) { send(.input(tabId: nil, event: event)) }

    /// Copy the page's selected text to the clipboard (`copy` is called with it).
    func copySelection() {
        guard stream.isLive else { return }
        pendingCopies += 1
        send(.eval(tabId: nil, expression: "String(getSelection ? getSelection() : '')"))
    }

    @ObservationIgnored var copy: ((String) -> Void)?

    /// The pane's size in points and its pixel density; the page's viewport follows it.
    func resize(width: Int, height: Int, scale: Double) {
        guard width > 0, height > 0 else { return }
        if let viewport, viewport.width == width, viewport.height == height, viewport.scale == scale { return }
        viewport = (width, height, scale)
        send(.resize(tabId: nil, width: width, height: height, scale: scale))
    }

    private func send(_ op: BrowserOp) { stream.send(.browser(projectRoot: projectRoot, op: op)) }

    // MARK: - Stream

    var attachRequest: DaemonRequest { .browserAttach(projectRoot: projectRoot, tabId: tabId) }

    func streamChanged(_ state: ViewerStream.State) {
        phase =
            switch state {
            case .connecting: .connecting
            case .live: .live
            case .failed(let reason): .failed(reason)
            }
    }

    func prepareToAttach() async throws {
        pendingCopies = 0
        guard tabId == nil else { return }
        let opened = try await stream.client.send(.browser(projectRoot: projectRoot, op: .open(url: lastURL)))
        // A session stopped (or reopened) while this waited must not adopt the reply.
        try Task.checkCancellation()
        switch opened {
        case .browserTab(let info): adopt(info)
        case .error(let code, let message, _): throw ViewerStreamError.daemon(code, message)
        default: throw ViewerStreamError.unexpected
        }
    }

    func attached(_ reply: DaemonResponse) throws -> [DaemonRequest] {
        switch reply {
        case .browserAttached(let info):
            adopt(info)
        case .error(let code, _, _) where code == "BROWSER_TAB_NOT_FOUND" || code == "BROWSER_NO_TAB":
            // The tab is gone (browser or daemon restarted): open a new one on its last page.
            tabId = nil
            throw ViewerStreamError.retry
        case .error(let code, let message, _):
            throw ViewerStreamError.daemon(code, message)
        default:
            throw ViewerStreamError.unexpected
        }
        guard let viewport else { return [] }
        return [
            .browser(
                projectRoot: projectRoot,
                op: .resize(tabId: nil, width: viewport.width, height: viewport.height, scale: viewport.scale))
        ]
    }

    func received(_ response: DaemonResponse) async -> Bool {
        switch response {
        case .browserFrame(let payload):
            let decoded = await ViewerFrame.decoded(payload.data)
            // A session stopped while the frame decoded must not touch the pane.
            guard !Task.isCancelled else { return false }
            if let image = decoded.image {
                frame = image
                frameSize = CGSize(width: payload.width, height: payload.height)
            }
            // Acked once drawn: the daemon sends at most two frames ahead of the screen.
            send(.frameAck(tabId: nil, seq: payload.seq))
        case .browserTabState(let info), .browserTab(let info):
            adopt(info)
        case .browserTabClosed:
            frame = nil
            phase = .closed
            return false
        case .browserEvalResult(let value):
            // Each result answers one copy request (they may arrive out of order).
            if pendingCopies > 0 {
                pendingCopies -= 1
                if let value, !value.isEmpty { copy?(value) }
            }
        case .error(_, let message, _):
            notices.show(message)
        default:
            break
        }
        return true
    }

    private func adopt(_ info: BrowserTabInfo) {
        let changed = tab?.tabId != info.tabId || tab?.url != info.url
        tab = info
        tabId = info.tabId
        if info.url != "about:blank" { lastURL = info.url }
        if changed { onTabChange(info.tabId, lastURL) }
    }

    func describe(code: String, message: String) -> String {
        switch code {
        case "BROWSER_NOT_FOUND":
            "No Chrome, Chromium, Edge or Brave on the project's machine. Install one there, or set PU_BROWSER for its daemon."
        case "BROWSER_UNSUPPORTED":
            "This daemon does not support browser panes. Update PurePoint on the project’s machine and restart its daemon."
        default:
            message
        }
    }
}

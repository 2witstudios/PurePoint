import CoreGraphics
import Foundation
import ImageIO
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

/// One browser pane's live view of a tab of the project's browser.
///
/// The browser runs on the project's daemon's machine; this holds a `browser_attach` stream to
/// that daemon (local, or a machine's over SSH), draws its frames, and sends the person's
/// input on the same stream. A pane opened without a tab opens one first. A tab that is gone
/// (the browser or daemon restarted) is reopened on its last page.
@MainActor @Observable
final class BrowserSession {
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
    private(set) var notice: String?

    @ObservationIgnored let projectRoot: String
    @ObservationIgnored private let client: DaemonClient
    @ObservationIgnored private var tabId: String?
    @ObservationIgnored private var lastURL: String?
    @ObservationIgnored private let onTabChange: @MainActor (String, String?) -> Void
    @ObservationIgnored private var streamTask: Task<Void, Never>?
    @ObservationIgnored private let writer = BrowserStreamWriter()
    @ObservationIgnored private var viewport: (width: Int, height: Int, scale: Double)?
    /// Copy requests sent on the live stream and not yet answered. Every eval this pane
    /// sends is a copy, so each eval result answers one of them, in whatever order.
    @ObservationIgnored private var pendingCopies = 0
    /// Counts attach attempts. A stream is registered only by the latest one, so an
    /// attempt that was stopped can never displace a replacement's stream.
    @ObservationIgnored private var latestAttach = 0
    /// The attach whose stream is live (its reply read), or nil while (re)attaching:
    /// ops are sent only on a live stream, never queued for the next one.
    @ObservationIgnored private var liveAttach: Int?
    @ObservationIgnored private var noticeTask: Task<Void, Never>?
    @ObservationIgnored private var attachedStream: (any DaemonByteStream)?
    @ObservationIgnored private var lastSend: Task<Void, Never>?

    init(
        client: DaemonClient, projectRoot: String, tabId: String?, url: String?,
        onTabChange: @escaping @MainActor (String, String?) -> Void
    ) {
        self.client = client
        self.projectRoot = projectRoot
        self.tabId = tabId
        self.lastURL = url
        self.onTabChange = onTabChange
    }

    var isHumanDriving: Bool { tab?.isHumanDriving ?? false }

    func start() {
        guard streamTask == nil else { return }
        phase = .connecting
        streamTask = Task { [weak self] in await self?.run() }
    }

    func stop() {
        streamTask?.cancel()
        streamTask = nil
        // Nothing more goes out on the stopped attach, even before its task unwinds.
        liveAttach = nil
        // The stream this session attached; a reopen's new stream is never closed by it.
        // With none attached yet (still connecting) there is nothing to close here: the
        // cancelled attach closes its own stream, and `writer.close(nil)` would pick
        // whichever stream is current by then, possibly a replacement's.
        guard let stream = attachedStream else { return }
        attachedStream = nil
        Task { [writer] in await writer.close(stream) }
    }

    /// Opens a fresh tab on the last page, after the tab closed.
    func reopen() {
        stop()
        tabId = nil
        start()
    }

    // MARK: - Actions

    /// Opens this page in a visible browser window on the project's machine, where the
    /// person can sign in with Google, a passkey or a password manager. The pane follows the
    /// window's tab, and returns to the headless browser when the window closes.
    func signIn() {
        sendRequest(.signIn(url: tab?.url ?? lastURL, done: false), adoptTab: true)
    }

    /// Closes the sign-in window; the pane reopens the page headless.
    func finishSignIn() {
        sendRequest(.signIn(url: nil, done: true), adoptTab: false)
    }

    private func sendRequest(_ op: BrowserOp, adoptTab: Bool) {
        Task { [weak self] in
            guard let self else { return }
            do {
                let reply = try await client.send(.browser(projectRoot: projectRoot, op: op))
                switch reply {
                case .browserTab(let info) where adoptTab:
                    // The old tab closed with the headless browser: follow the window's tab.
                    stop()
                    tabId = info.tabId
                    start()
                case .error(_, let message, _):
                    show(notice: message)
                default:
                    break
                }
            } catch {
                show(notice: error.localizedDescription)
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
        guard liveAttach != nil else { return }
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

    /// Writes in call order: each send waits for the one before it, so a click's
    /// mouse-up can never reach the daemon ahead of its mouse-down. An op is bound to the
    /// stream live when it was made: one made while (re)attaching is dropped (the next
    /// attach replays the size), and one still queued when its stream ends never reaches
    /// the replacement.
    private func send(_ op: BrowserOp) {
        guard let attach = liveAttach else { return }
        let previous = lastSend
        lastSend = Task { [writer, projectRoot] in
            await previous?.value
            await writer.send(.browser(projectRoot: projectRoot, op: op), on: attach)
        }
    }

    private func show(notice text: String) {
        notice = text
        noticeTask?.cancel()
        noticeTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(4))
            guard !Task.isCancelled else { return }
            self?.notice = nil
        }
    }

    // MARK: - Stream

    private func run() async {
        var failures = 0
        while !Task.isCancelled {
            do {
                try await attachOnce()
                return  // the tab closed; the pane offers to reopen it
            } catch is CancellationError {
                return
            } catch BrowserSessionError.daemon(let code, let message) {
                // Unrecoverable without the person: say why.
                phase = .failed(BrowserSession.describe(code: code, message: message))
                return
            } catch {
                // A stopped session's stream fails as it closes; that is not a reconnect.
                guard !Task.isCancelled else { return }
                #if os(iOS)
                if AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    failures = 0
                    continue
                }
                #endif
                failures += 1
                phase = failures > 3 ? .failed(error.localizedDescription) : .connecting
                let delay: Duration = failures <= 3 ? .milliseconds(300) : .seconds(2)
                try? await Task.sleep(for: delay)
            }
        }
    }

    /// How long the daemon may take to answer an attach; the live stream after it may
    /// rightly stay quiet, so only this first reply is bounded.
    nonisolated static let attachTimeout: Duration = .seconds(30)

    private func attachOnce() async throws {
        latestAttach += 1
        let attach = latestAttach
        liveAttach = nil
        pendingCopies = 0
        if tabId == nil {
            let opened = try await client.send(.browser(projectRoot: projectRoot, op: .open(url: lastURL)))
            // A session stopped (or reopened) while this waited must not adopt the reply.
            try Task.checkCancellation()
            switch opened {
            case .browserTab(let info):
                adopt(info)
            case .error(let code, let message, _):
                throw BrowserSessionError.daemon(code, message)
            default:
                throw BrowserSessionError.unexpected
            }
        }
        let (stream, reader) = try await client.connect()
        // Stopped while connecting: `stop()` found no stream to close, so this one
        // is closed here, before the writer could take it in place of a replacement's.
        if Task.isCancelled {
            stream.close()
            throw CancellationError()
        }
        defer {
            Task { [writer] in await writer.close(stream) }
            if attachedStream === stream { attachedStream = nil }
            if liveAttach == attach { liveAttach = nil }
        }
        // The writer takes a stream only from a newer attach than its current one, and only
        // the latest attach records it: a stopped attempt resuming late never displaces a
        // replacement's stream, here or in `stop()`.
        let registered = await writer.use(stream, for: attach)
        guard registered, attach == latestAttach, !Task.isCancelled else { throw CancellationError() }
        attachedStream = stream

        // Bounded from the request on: a daemon that stops reading (so the write never
        // finishes) or never answers the attach leads to a retry. A deadline cancelled
        // before it fires ends without expiring the attach.
        let answered = BrowserAttachDeadline()
        let deadline = Task { [answered] in
            do { try await Task.sleep(for: BrowserSession.attachTimeout) } catch { return }
            if await answered.expire() { stream.close() }
        }
        let first: Data
        do {
            try await DaemonClient.write(.browserAttach(projectRoot: projectRoot, tabId: tabId), to: stream)
            first = try await reader.readLine()
            deadline.cancel()
            guard await answered.answer() else { throw BrowserSessionError.attachTimedOut }
        } catch {
            deadline.cancel()
            if await answered.expired { throw BrowserSessionError.attachTimedOut }
            throw error
        }
        try Task.checkCancellation()
        switch DaemonClient.parse(first) {
        case .browserAttached(let info):
            adopt(info)
        case .error(let code, _, _) where code == "BROWSER_TAB_NOT_FOUND" || code == "BROWSER_NO_TAB":
            // The tab is gone (browser or daemon restarted): open a new one on its last page.
            tabId = nil
            throw BrowserSessionError.retry
        case .error(let code, let message, _):
            throw BrowserSessionError.daemon(code, message)
        default:
            throw BrowserSessionError.unexpected
        }
        phase = .live
        liveAttach = attach
        if let viewport {
            await writer.send(
                .browser(
                    projectRoot: projectRoot,
                    op: .resize(tabId: nil, width: viewport.width, height: viewport.height, scale: viewport.scale)),
                on: attach)
        }

        while !Task.isCancelled {
            let line = try await reader.readLine()
            // A read that finished after this session stopped (or reopened) belongs to
            // the old stream: it must not close, clear or update the pane now.
            try Task.checkCancellation()
            switch DaemonClient.parse(line) {
            case .browserFrame(let payload):
                let decoded = await Task.detached(priority: .userInitiated) {
                    DecodedFrame(image: BrowserSession.decode(payload.data))
                }.value
                // A session stopped while the frame decoded must not touch the pane.
                guard !Task.isCancelled else { return }
                if let image = decoded.image {
                    frame = image
                    frameSize = CGSize(width: payload.width, height: payload.height)
                }
                // Acked once drawn: the daemon sends at most two frames ahead of the screen.
                await writer.send(
                    .browser(projectRoot: projectRoot, op: .frameAck(tabId: nil, seq: payload.seq)), on: attach)
            case .browserTabState(let info):
                adopt(info)
            case .browserTabClosed:
                frame = nil
                if tab?.isSigningIn == true {
                    // The sign-in window closed: show the page again in the headless browser,
                    // which now has what the person signed in to.
                    phase = .connecting
                    Task { [weak self] in self?.reopen() }
                } else {
                    phase = .closed
                }
                return
            case .browserTab(let info):
                adopt(info)
            case .browserEvalResult(let value):
                // Each result answers one copy request (they may arrive out of order).
                if pendingCopies > 0 {
                    pendingCopies -= 1
                    if let value, !value.isEmpty { copy?(value) }
                }
            case .error(_, let message, _):
                show(notice: message)
            default:
                break
            }
        }
    }

    private func adopt(_ info: BrowserTabInfo) {
        let changed = tab?.tabId != info.tabId || tab?.url != info.url
        tab = info
        tabId = info.tabId
        if info.url != "about:blank" { lastURL = info.url }
        if changed { onTabChange(info.tabId, lastURL) }
    }

    nonisolated static func decode(_ base64: String) -> CGImage? {
        guard let data = Data(base64Encoded: base64),
            let source = CGImageSourceCreateWithData(data as CFData, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    static func describe(code: String, message: String) -> String {
        switch code {
        case "BROWSER_NOT_FOUND":
            "No Chrome, Chromium, Edge or Brave on the project's machine. Install one there, or set PU_BROWSER for its daemon."
        case "BROWSER_UNSUPPORTED":
            "This daemon does not support project browsers. Update PurePoint on the project’s machine and restart its daemon."
        default:
            message
        }
    }
}

/// A decoded frame handed back from the decoding task; a CGImage is immutable.
nonisolated struct DecodedFrame: @unchecked Sendable {
    let image: CGImage?
}

nonisolated enum BrowserSessionError: Error, LocalizedError {
    case daemon(String, String)
    case unexpected
    /// The tab was gone; try again with a new one.
    case retry
    /// The daemon accepted the attach but did not answer it in time; try again.
    case attachTimedOut

    var errorDescription: String? {
        switch self {
        case .daemon(_, let message): message
        case .unexpected: "Unexpected reply from the daemon"
        case .retry: "Reopening the tab"
        case .attachTimedOut: "The daemon did not answer in time"
        }
    }
}

/// Whether an attach was answered before its deadline closed the stream.
actor BrowserAttachDeadline {
    private var settled = false
    private(set) var expired = false

    /// The reply arrived; false if the deadline had already expired.
    func answer() -> Bool {
        if settled { return !expired }
        settled = true
        return true
    }

    /// The deadline passed; true if no reply had arrived (the caller closes the stream).
    func expire() -> Bool {
        if settled { return false }
        settled = true
        expired = true
        return true
    }
}

/// Serializes writes to a pane's attach stream so JSON lines never interleave.
actor BrowserStreamWriter {
    private var stream: (any DaemonByteStream)?
    /// The attach `stream` belongs to; a stream from an older attach is refused.
    private var attach = 0

    /// Makes `stream` current if `attach` is newer than the current one's.
    func use(_ stream: any DaemonByteStream, for attach: Int) -> Bool {
        guard attach > self.attach else { return false }
        self.attach = attach
        self.stream = stream
        return true
    }

    /// Writes `request` if `attach`'s stream is still the current one.
    func send(_ request: DaemonRequest, on attach: Int) async {
        guard let stream, attach == self.attach else { return }
        try? await DaemonClient.write(request, to: stream)
    }

    /// Closes `which` (or, given none, the current stream), forgetting it if it is current.
    func close(_ which: (any DaemonByteStream)? = nil) {
        guard let target = which ?? stream else { return }
        target.close()
        if stream === target { stream = nil }
    }
}

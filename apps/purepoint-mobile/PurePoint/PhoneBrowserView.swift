import ImageIO
import SwiftUI
import UIKit

/// One browser tab watched from the iPhone (PHBR-3..8): opens the stream, draws frames as they
/// arrive and acknowledges each once drawn, sends operations in order, and reconnects with backoff
/// when the connection drops. Leaving the screen or the app closes the stream; coming back
/// reopens it.
@MainActor final class PhoneBrowserSession: ObservableObject {
    enum Phase: Equatable { case opening, live, closed(String) }

    @Published private(set) var phase: Phase = .opening
    @Published private(set) var tab: BrowserTabInfo?
    @Published private(set) var frame: CGImage?
    @Published private(set) var frameSize = CGSize(width: 1280, height: 800)
    /// Whether this phone took control; a person at the machine can drive too.
    @Published private(set) var drivingMine = false
    @Published private(set) var notice: String?

    let place: BrowserPlace
    var machine: String { place.machine }
    /// The daemon's tab, which is another one after its page was opened again.
    private(set) var tabId: String
    private weak var model: AgentControlModel?
    private var stream: (any AgentBrowserStream)?
    private var wanted = false
    private var task: Task<Void, Never>?
    private var decoding = false
    private var waitingFrame: BrowserFramePayload?
    private var ops: [BrowserOp] = []
    private var sending = false
    private var noticeTask: Task<Void, Never>?
    private static let retryDelays: [Double] = [1, 2, 4, 8, 15]

    init(model: AgentControlModel, place: BrowserPlace, tabId: String) {
        self.model = model
        self.place = place
        self.tabId = tabId
    }

    /// Whether there is a page, which someone drives.
    var hasPage: Bool {
        if case .closed = phase { return false }
        return tab != nil
    }

    // MARK: Lifecycle

    func start() {
        wanted = true
        guard task == nil else { return }
        task = Task { [weak self] in await self?.watch() }
    }

    /// Leaves the stream; `handBack` also returns the tab to agents when this phone drove it.
    func stop(handBack: Bool) {
        wanted = false
        task?.cancel()
        task = nil
        ops = []
        guard let stream else { return }
        self.stream = nil
        let wasDriving = drivingMine
        drivingMine = false
        Task {
            if handBack, wasDriving { try? await stream.send(.control(tabId: nil, driver: "agent")) }
            stream.close()
        }
    }

    func reopen() {
        stop(handBack: false)
        start()
    }

    /// The layout names another tab here, such as one a desktop opened. The tab this session opened
    /// itself is already the one shown.
    func follow(_ tabId: String) {
        guard tabId != self.tabId else { return }
        let watching = wanted
        stop(handBack: true)
        self.tabId = tabId
        (tab, frame) = (nil, nil)
        if watching { start() }
    }

    /// Whether opening the tab again could help without the person doing something first.
    nonisolated static func passes(_ error: Error) -> Bool {
        guard let failure = error as? AgentControlFailure else { return true }
        return failure.code.map { $0.hasPrefix("PEER_") || MeshErrors.passingCodes.contains($0) } ?? false
    }

    /// Opens the stream and shows it, again whenever the connection drops.
    private func watch() async {
        var attempt = 0
        while wanted, !Task.isCancelled {
            phase = .opening
            var lost = false, reason = "Browser closed."
            do {
                guard let model else { return }
                let opened = try await model.openBrowser(at: place, tab: tabId)
                guard wanted, !Task.isCancelled else { opened.stream.close(); return }
                attempt = 0
                stream = opened.stream
                tabId = opened.tab.tabId
                adopt(opened.tab)
                phase = .live
                while let event = await opened.stream.next() {
                    guard stream === opened.stream else { return }
                    if case let .closed(why, dropped) = event { (reason, lost) = (why, dropped) } else { receive(event) }
                }
                guard stream === opened.stream else { return }
                stream = nil
                drivingMine = false
                ops = []
            } catch {
                guard !Task.isCancelled else { return }
                reason = error.localizedDescription
                // A machine's refusal (permission, missing tab) waits for Reopen; a drop retries.
                lost = model?.connected == false || Self.passes(error)
            }
            guard lost, attempt < Self.retryDelays.count else {
                phase = .closed(reason)
                task = nil
                return
            }
            try? await Task.sleep(for: .seconds(Self.retryDelays[attempt]))
            attempt += 1
        }
    }

    // MARK: Events

    private func receive(_ event: AgentBrowserEvent) {
        switch event {
        case let .frame(next):
            if decoding { waitingFrame = next } else { draw(next) }
        case let .state(info): adopt(info)
        case let .error(message):
            // Control that was refused isn't held.
            if tab?.isHumanDriving != true { drivingMine = false }
            show(notice: message)
        case .closed: break
        }
    }

    /// Below Control this phone no longer drives: the tab goes back to its agents.
    func permissionChanged(_ permission: AgentTerminalPermission) {
        if permission != .control, drivingMine { handBack() }
    }

    private func adopt(_ info: BrowserTabInfo) {
        tab = info
        if !info.isHumanDriving { drivingMine = false }
    }

    private func draw(_ next: BrowserFramePayload) {
        decoding = true
        let stream = stream
        Task { [weak self] in
            let image = await Task.detached(priority: .userInitiated) { Self.decode(next.data) }.value
            guard let self else { return }
            if let image {
                self.frame = image
                self.frameSize = CGSize(width: next.width, height: next.height)
            }
            // Acknowledge once the frame is on screen, so the machine paces to this phone.
            await Task.yield()
            if let stream { Task { try? await stream.send(.frameAck(tabId: nil, seq: next.seq)) } }
            self.decoding = false
            if let waiting = self.waitingFrame {
                self.waitingFrame = nil
                self.draw(waiting)
            }
        }
    }

    nonisolated static func decode(_ base64: String) -> CGImage? {
        guard let data = Data(base64Encoded: base64),
              let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    // MARK: Driving

    func takeControl() {
        guard stream != nil else { return }
        drivingMine = true
        send(.control(tabId: nil, driver: "human"))
    }

    func handBack() {
        drivingMine = false
        send(.control(tabId: nil, driver: "agent"))
    }

    func navigate(to text: String) {
        guard let url = PhoneBrowserAddress.normalized(text) else {
            show(notice: "Enter a web address, such as localhost:3000 or example.com.")
            return
        }
        send(.navigate(tabId: nil, url: url))
    }

    func history(_ direction: String) { send(.history(tabId: nil, direction: direction)) }

    func resize(width: Int, height: Int, scale: Double) {
        guard drivingMine else { return }
        send(.resize(tabId: nil, width: min(4000, max(200, width)), height: min(4000, max(200, height)), scale: min(3, max(1, scale))))
    }

    /// Types what the person pasted into the page, while this phone drives.
    func paste(_ strings: [String]) {
        guard drivingMine else { return }
        guard let text = PhoneBrowserPaste.text(from: strings) else {
            if strings.first.map({ $0.utf8.count > PhoneBrowserPaste.maxBytes }) == true {
                show(notice: PhoneBrowserPaste.tooLong)
            }
            return
        }
        input(.text(text))
    }

    func input(_ event: BrowserInputEvent) {
        guard drivingMine else { return }
        send(.input(tabId: nil, event: event))
    }

    /// Operations go one at a time, in order; scrolls waiting behind a slow one merge.
    private func send(_ op: BrowserOp) {
        guard stream != nil else { return }
        if case let .input(_, .wheel(x, y, dx, dy, modifiers)) = op,
           case let .input(_, .wheel(_, _, lastDx, lastDy, lastModifiers))? = ops.last, lastModifiers == modifiers {
            ops[ops.count - 1] = .input(tabId: nil, event: .wheel(x: x, y: y, dx: lastDx + dx, dy: lastDy + dy, modifiers: modifiers))
        } else {
            ops.append(op)
        }
        guard !sending else { return }
        sending = true
        Task { [weak self] in
            while let self, !self.ops.isEmpty, let stream = self.stream {
                let next = self.ops.removeFirst()
                do { try await stream.send(next) } catch { self.ops = []; self.show(error) }
            }
            self?.sending = false
        }
    }

    private func show(_ error: Error) {
        show(notice: error.localizedDescription)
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
}

/// A browser tab on the iPhone: the page, who drives it, and, while this phone drives,
/// back, forward, reload and an address field.
struct PhoneBrowserView: View {
    @ObservedObject var model: AgentControlModel
    /// The daemon's tab, as the layout names it.
    private let tabId: String
    @StateObject private var session: PhoneBrowserSession
    @State private var address = ""
    @FocusState private var addressFocused: Bool
    /// The sign-in banner the person closed; it returns for another site.
    @State private var dismissedSignIn: String?
    @Environment(\.scenePhase) private var scenePhase

    init(model: AgentControlModel, place: BrowserPlace, tabId: String, url: String?) {
        self.model = model
        self.tabId = tabId
        _session = StateObject(wrappedValue: PhoneBrowserSession(model: model, place: place, tabId: tabId))
        _address = State(initialValue: url ?? "")
    }

    private var canControl: Bool { model.permission(on: session.machine) == .control }
    /// The machine whose browser this is, for the sign-in banners.
    private var signInHost: BrowserHost { .machine(model.machines.first { $0.id == session.machine }?.name) }
    private var drives: Bool { canControl && session.drivingMine && session.tab?.isHumanDriving == true }

    var body: some View {
        VStack(spacing: 0) {
            topBar
            Divider().overlay(Theme.line)
            ZStack(alignment: .top) {
                Color.black
                switch session.phase {
                case .closed(let reason):
                    closed(reason)
                case .opening where session.frame == nil:
                    ProgressView("Opening browser…").tint(Theme.muted).foregroundStyle(Theme.muted)
                default:
                    canvas
                }
                if let signingIn = session.tab?.signingIn(on: signInHost) {
                    signInBanner(signingIn.text)
                } else if let tab = session.tab, let text = tab.signInNotice(on: signInHost, dismissed: dismissedSignIn) {
                    signInBanner(text) { dismissedSignIn = tab.signInNeeded?.dismissalKey }
                }
                if let notice = session.notice {
                    Text(notice)
                        .font(.footnote).foregroundStyle(Theme.ink)
                        .padding(.horizontal, 12).padding(.vertical, 6)
                        .background(Theme.raised, in: Capsule())
                        .padding(.top, 8).padding(.horizontal, 12)
                        .transition(.opacity)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            if session.hasPage {
                Divider().overlay(Theme.line)
                bottomBar
            }
        }
        .background(Theme.ground)
        .onAppear { if scenePhase == .active { session.start() } }
        .onDisappear { session.stop(handBack: true) }
        .onChange(of: tabId) { _, tabId in session.follow(tabId) }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { session.start() } else if phase == .background { session.stop(handBack: false) }
        }
        .onChange(of: model.permission(on: session.machine)) { _, permission in session.permissionChanged(permission) }
        .onChange(of: session.tab?.url) { _, url in if !addressFocused, let url { address = url } }
    }

    /// A page that needs a browser window to sign in, or a sign-in that is under way. Text only:
    /// the window opens on the machine's own screen, so it is started and ended there.
    private func signInBanner(_ text: String, dismiss: (() -> Void)? = nil) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "key").foregroundStyle(Theme.warning)
            Text(text)
                .font(.footnote).foregroundStyle(Theme.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
            if let dismiss {
                Button(action: dismiss) {
                    Image(systemName: "xmark").font(.footnote.weight(.semibold)).foregroundStyle(Theme.muted)
                }
                .accessibilityLabel("Dismiss")
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(Theme.raised)
        .overlay(alignment: .bottom) { Divider().overlay(Theme.line) }
    }

    @ViewBuilder private var canvas: some View {
        let browser = BrowserCanvas(
            image: session.frame, cssSize: session.frameSize, drives: drives,
            onInput: { session.input($0) },
            onResize: { session.resize(width: $0, height: $1, scale: $2) },
            onCopy: {}, onFocus: { addressFocused = false })
        if drives {
            browser
        } else {
            // Watching keeps the page's own size: letterbox it rather than stretch it.
            browser.aspectRatio(
                CGSize(width: max(1, session.frameSize.width), height: max(1, session.frameSize.height)),
                contentMode: .fit)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var topBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.subheadline.weight(.semibold)).foregroundStyle(Theme.ink).lineLimit(1)
                    Text(host).font(.caption).foregroundStyle(Theme.muted).lineLimit(1)
                }
                Spacer(minLength: 4)
                if session.tab?.loading == true { ProgressView().controlSize(.small).tint(Theme.muted) }
                if drives {
                    Button { session.history("back") } label: { Image(systemName: "chevron.left") }
                        .disabled(session.tab?.canGoBack != true).accessibilityLabel("Back")
                    Button { session.history("forward") } label: { Image(systemName: "chevron.right") }
                        .disabled(session.tab?.canGoForward != true).accessibilityLabel("Forward")
                    Button { session.history("reload") } label: { Image(systemName: "arrow.clockwise") }
                        .accessibilityLabel("Reload")
                }
            }
            if drives {
                TextField("Address, e.g. localhost:3000", text: $address)
                    .font(.callout).textFieldStyle(.roundedBorder)
                    .focused($addressFocused)
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                    .keyboardType(.URL).submitLabel(.go)
                    .onSubmit { session.navigate(to: address); addressFocused = false }
            }
        }
        .buttonStyle(.borderless).tint(Theme.ink)
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(Theme.chrome)
    }

    private var title: String {
        guard let tab = session.tab else { return "Browser" }
        return tab.title.isEmpty ? (tab.url.isEmpty ? "Browser" : PhoneBrowserAddress.host(of: tab.url)) : tab.title
    }

    private var host: String {
        guard let url = session.tab?.url, !url.isEmpty else { return "No page open" }
        return PhoneBrowserAddress.host(of: url)
    }

    private var bottomBar: some View {
        let human = session.tab?.isHumanDriving == true
        let mine = human && session.drivingMine
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Image(systemName: human ? "person.fill" : "sparkles").foregroundStyle(mine ? Theme.accentText : Theme.muted)
                Text(PhoneBrowserDriver.label(driver: human ? "human" : "agent", mine: mine))
                    .font(.footnote).foregroundStyle(Theme.ink)
                Spacer()
                if mine {
                    // The canvas has no edit menu: paste a password or code copied elsewhere.
                    // PasteButton reads the clipboard only on this tap, without a prompt.
                    PasteButton(payloadType: String.self) { strings in
                        Task { @MainActor in session.paste(strings) }
                    }
                    .labelStyle(.iconOnly)
                    .buttonBorderShape(.capsule)
                    .tint(Theme.muted)
                    .accessibilityLabel("Paste into the page")
                    Button("Hand Back") { session.handBack() }
                        .buttonStyle(.bordered).tint(Theme.muted)
                } else {
                    Button("Take Control") { session.takeControl() }
                        .buttonStyle(.borderedProminent).tint(Theme.accent)
                        .disabled(!canControl || session.phase != .live)
                }
            }
            if !canControl {
                Text(PhoneBrowserDriver.viewOnlyReason).font(.caption).foregroundStyle(Theme.faint)
            }
        }
        .controlSize(.small)
        .padding(.horizontal, 12).padding(.vertical, 8)
        .backgroundUnderKeyboard(Theme.chrome)
    }

    private func closed(_ reason: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "globe").font(.title).foregroundStyle(Theme.faint)
            Text(reason).font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            Button(canControl ? "Reopen" : "Try Again") { session.reopen() }.buttonStyle(.bordered).tint(Theme.ink)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// A saved workspace that holds browser tabs and no agent, opened from its sidebar row (PHBR-12).
struct PhoneBrowserRoute: Hashable {
    let machine: String
    let project: String
    let workspaceId: String
}

/// The browser-only workspace screen: its browser tabs, one shown at a time.
struct PhoneBrowserWorkspaceScreen: View {
    @ObservedObject var model: AgentControlModel
    let route: PhoneBrowserRoute
    /// Nil until the layout is read.
    @State private var tabs: [AgentWorkspaceLayout.Tab]?
    @State private var selected: Int?
    @State private var error: String?

    private func label(_ tab: AgentWorkspaceLayout.Tab, _ index: Int, of count: Int) -> String {
        if let url = tab.url, !url.isEmpty { return PhoneBrowserAddress.host(of: url) }
        return count > 1 ? "Browser \(index + 1)" : "Browser"
    }

    var body: some View {
        let tabs = tabs ?? []
        let current = tabs.first { $0.id == selected } ?? tabs.first
        VStack(spacing: 0) {
            if tabs.count > 1 {
                Picker("Browser tab", selection: Binding(get: { current?.id ?? 0 }, set: { selected = $0 })) {
                    ForEach(Array(tabs.enumerated()), id: \.element.id) { index, tab in
                        Text(label(tab, index, of: tabs.count)).tag(tab.id)
                    }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Theme.chrome)
            }
            if let current, let browserTab = current.browserTab {
                let place = BrowserPlace(
                    machine: route.machine, project: route.project, workspace: route.workspaceId, surface: current.id)
                PhoneBrowserView(model: model, place: place, tabId: browserTab, url: current.url).id(place)
            } else if let error {
                message(error) { Button("Try Again") { Task { await load() } }.buttonStyle(.bordered).tint(Theme.ink) }
            } else if self.tabs == nil, model.connected {
                ProgressView("Opening browser…").tint(Theme.muted).foregroundStyle(Theme.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                message(self.tabs == nil ? "Not connected to that machine." : "This workspace has no browser tab open.") {}
            }
        }
        .background(Theme.ground)
        .navigationTitle("Browser")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.chrome, for: .navigationBar).toolbarBackground(.visible, for: .navigationBar)
        .task(id: model.connected) { await load() }
    }

    private func load() async {
        guard model.connected else { return }
        do {
            let layout = try await model.workspaceLayout(machine: route.machine, project: route.project, workspaceId: route.workspaceId)
            tabs = layout.panes.flatMap(\.tabs).filter { $0.kind == "browser" && $0.browserTab != nil }
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func message(_ text: String, @ViewBuilder action: () -> some View) -> some View {
        VStack(spacing: 12) {
            Text(text).font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            action()
        }
        .padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

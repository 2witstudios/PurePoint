import ImageIO
import SwiftUI
import UIKit

/// One browser tab watched from the iPhone over the bridge (PHBR-3..8): opens the stream,
/// draws frames as they arrive and acknowledges each once drawn, sends input in order, and
/// reconnects with backoff when the connection drops. Leaving the screen or the app closes
/// the stream; coming back reopens it.
@MainActor final class PhoneBrowserSession: ObservableObject, PhoneBrowserStream {
    enum Phase: Equatable { case opening, live, closed(String) }

    @Published private(set) var phase: Phase = .opening
    @Published private(set) var tab: BrowserTabInfo?
    @Published private(set) var frame: CGImage?
    @Published private(set) var frameSize = CGSize(width: 1280, height: 800)
    /// Whether this phone took control; a person at the computer can drive too.
    @Published private(set) var drivingMine = false
    @Published private(set) var notice: String?

    let machine: String
    let project: String
    let tabId: String
    private weak var model: AgentControlModel?
    private var streamId: String?
    private var wanted = false
    private var openTask: Task<Void, Never>?
    private var decoding = false
    private var waitingFrame: (seq: Int, data: String, size: CGSize)?
    private var inputs: [BrowserInputEvent] = []
    private var sendingInput = false
    private var noticeTask: Task<Void, Never>?
    private static let retryDelays: [Double] = [1, 2, 4, 8, 15]

    init(model: AgentControlModel, machine: String, project: String, tabId: String) {
        self.model = model
        self.machine = machine
        self.project = project
        self.tabId = tabId
    }

    // MARK: Lifecycle

    func start() {
        wanted = true
        guard streamId == nil, openTask == nil else { return }
        openTask = Task { [weak self] in await self?.open() }
    }

    /// Leaves the stream; `handBack` also returns the tab to agents when this phone drove it.
    func stop(handBack: Bool) {
        wanted = false
        openTask?.cancel()
        openTask = nil
        guard let id = streamId else { return }
        streamId = nil
        model?.forgetBrowser(streamId: id)
        let wasDriving = drivingMine
        drivingMine = false
        Task { [weak model] in
            if handBack, wasDriving {
                _ = try? await model?.browserRequest("browser.control", ["streamId": id, "driver": "agent"])
            }
            _ = try? await model?.browserRequest("browser.close", ["streamId": id])
        }
    }

    func reopen() {
        stop(handBack: false)
        start()
    }

    private func open() async {
        defer { openTask = nil }
        var attempt = 0
        while wanted, !Task.isCancelled {
            phase = .opening
            do {
                guard let model else { return }
                let value = try await model.browserRequest(
                    "browser.open", ["machine": machine, "projectId": project, "tabId": tabId], opening: self)
                guard let id = value["streamId"].text else { throw AgentControlFailure(message: "Browser stream missing") }
                guard wanted, !Task.isCancelled else {
                    model.forgetBrowser(streamId: id)
                    _ = try? await model.browserRequest("browser.close", ["streamId": id])
                    return
                }
                streamId = id
                if let info = try? value["tab"].decode(BrowserTabInfo.self) { adopt(info) }
                phase = .live
                return
            } catch {
                let message = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
                // Refusals (permission, missing tab, old computer) wait for Reopen; drops retry.
                let transient = model.map { !$0.connected || !$0.browserSupported } ?? false
                guard transient || Self.retryable(message), attempt < Self.retryDelays.count else {
                    phase = .closed(message)
                    return
                }
                try? await Task.sleep(for: .seconds(Self.retryDelays[attempt]))
                attempt += 1
            }
        }
    }

    nonisolated static func retryable(_ message: String) -> Bool {
        let lower = message.lowercased()
        return lower.contains("connection") || lower.contains("timed out") || lower.contains("offline")
            || lower.contains("not connected") || lower.contains("lost")
    }

    // MARK: Events from the bridge

    func receive(_ event: PhoneBrowserEvent) {
        guard event.streamId == streamId else { return }
        switch event.kind {
        case let .frame(seq, data, width, height):
            let size = CGSize(width: width, height: height)
            if decoding { waitingFrame = (seq, data, size) } else { draw(seq: seq, data: data, size: size) }
        case let .state(value):
            if let info = try? value.decode(BrowserTabInfo.self) { adopt(info) }
        case let .error(_, message):
            show(notice: message)
        case let .closed(reason):
            streamId = nil
            drivingMine = false
            if wanted, Self.retryable(reason) {
                start()
            } else {
                phase = .closed(reason)
            }
        }
    }

    func transportChanged() {
        streamId = nil
        drivingMine = false
        guard wanted else { return }
        openTask?.cancel()
        openTask = nil
        start()
    }

    /// Permission dropped below Control: the bridge has handed the tab back.
    func permissionChanged(_ permission: AgentTerminalPermission) {
        if permission != .control { drivingMine = false }
    }

    private func adopt(_ info: BrowserTabInfo) {
        tab = info
        if !info.isHumanDriving { drivingMine = false }
    }

    private func draw(seq: Int, data: String, size: CGSize) {
        decoding = true
        Task { [weak self] in
            let image = await Task.detached(priority: .userInitiated) { Self.decode(data) }.value
            guard let self else { return }
            if let image {
                self.frame = image
                self.frameSize = size
            }
            // Acknowledge once the frame is on screen, so the computer paces to this phone.
            await Task.yield()
            if let id = self.streamId, let model = self.model {
                Task { _ = try? await model.browserRequest("browser.ack", ["streamId": id, "seq": seq]) }
            }
            self.decoding = false
            if let next = self.waitingFrame {
                self.waitingFrame = nil
                self.draw(seq: next.seq, data: next.data, size: next.size)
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
        guard let id = streamId else { return }
        drivingMine = true
        Task { [weak self] in
            do { _ = try await self?.model?.browserRequest("browser.control", ["streamId": id, "driver": "human"]) }
            catch { self?.drivingMine = false; self?.show(error) }
        }
    }

    func handBack() {
        guard let id = streamId else { return }
        drivingMine = false
        Task { [weak self] in
            do { _ = try await self?.model?.browserRequest("browser.control", ["streamId": id, "driver": "agent"]) }
            catch { self?.show(error) }
        }
    }

    func navigate(to text: String) {
        guard let url = PhoneBrowserAddress.normalized(text) else {
            show(notice: "Enter a web address, such as localhost:3000 or example.com.")
            return
        }
        send("browser.navigate", ["url": url])
    }

    func history(_ direction: String) { send("browser.history", ["direction": direction]) }

    func resize(width: Int, height: Int, scale: Double) {
        guard drivingMine else { return }
        send("browser.resize", [
            "width": min(4000, max(200, width)), "height": min(4000, max(200, height)),
            "scale": min(3, max(1, scale)),
        ])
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

    /// Input goes one request at a time, in order; scrolls queued behind a slow request merge.
    func input(_ event: BrowserInputEvent) {
        guard drivingMine else { return }
        if case let .wheel(x, y, dx, dy, modifiers) = event,
           case let .wheel(_, _, lastDx, lastDy, lastModifiers)? = inputs.last, lastModifiers == modifiers {
            inputs[inputs.count - 1] = .wheel(x: x, y: y, dx: lastDx + dx, dy: lastDy + dy, modifiers: modifiers)
        } else {
            inputs.append(event)
        }
        guard !sendingInput else { return }
        sendingInput = true
        Task { [weak self] in
            while let self, !self.inputs.isEmpty {
                let next = self.inputs.removeFirst()
                guard let id = self.streamId, let model = self.model,
                      let data = try? JSONEncoder().encode(next),
                      let object = try? JSONSerialization.jsonObject(with: data) else { continue }
                do { _ = try await model.browserRequest("browser.input", ["streamId": id, "event": object]) }
                catch { self.inputs.removeAll(); self.show(error) }
            }
            self?.sendingInput = false
        }
    }

    private func send(_ operation: String, _ fields: [String: Any]) {
        guard let id = streamId, let model else { return }
        var fields = fields
        fields["streamId"] = id
        let request = fields
        Task { [weak self] in
            do { _ = try await model.browserRequest(operation, request) } catch { self?.show(error) }
        }
    }

    private func show(_ error: Error) {
        show(notice: (error as? LocalizedError)?.errorDescription ?? error.localizedDescription)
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
    @StateObject private var session: PhoneBrowserSession
    @State private var address = ""
    @FocusState private var addressFocused: Bool
    /// The site whose passkey banner the person closed; it returns for another site.
    @State private var dismissedPasskeySite: String?
    @Environment(\.scenePhase) private var scenePhase

    init(model: AgentControlModel, machine: String, project: String, tabId: String, url: String?) {
        self.model = model
        _session = StateObject(wrappedValue: PhoneBrowserSession(model: model, machine: machine, project: project, tabId: tabId))
        _address = State(initialValue: url ?? "")
    }

    private var canControl: Bool { model.permission == .control }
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
                if let tab = session.tab, let text = tab.passkeyNotice(dismissedSite: dismissedPasskeySite) {
                    passkeyBanner(text) { dismissedPasskeySite = tab.passkeyRefused }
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
            Divider().overlay(Theme.line)
            bottomBar
        }
        .background(Theme.ground)
        .onAppear { if scenePhase == .active { session.start() } }
        .onDisappear { session.stop(handBack: true) }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { session.start() } else if phase == .background { session.stop(handBack: false) }
        }
        .onChange(of: model.permission) { _, permission in session.permissionChanged(permission) }
        .onChange(of: session.tab?.url) { _, url in if !addressFocused, let url { address = url } }
    }

    /// Why a passkey sign-in did nothing: the computer's browser is headless, with no window
    /// for the prompt, and this phone's own passkeys cannot reach it.
    private func passkeyBanner(_ text: String, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "key").foregroundStyle(Theme.warning)
            Text(text)
                .font(.footnote).foregroundStyle(Theme.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
            Button(action: dismiss) {
                Image(systemName: "xmark").font(.footnote.weight(.semibold)).foregroundStyle(Theme.muted)
            }
            .accessibilityLabel("Dismiss")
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
        .background(Theme.chrome)
    }

    private func closed(_ reason: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "globe").font(.title).foregroundStyle(Theme.faint)
            Text(reason).font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            Button("Reopen") { session.reopen() }.buttonStyle(.bordered).tint(Theme.ink)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// A saved workspace that holds browser tabs and no agent, opened from its sidebar row (PHBR-12).
struct PhoneBrowserRoute: Hashable {
    /// The session of the computer the workspace is on.
    let host: String
    let machine: String
    let project: String
    let workspaceId: String
    let browserTabs: [String]
}

/// The browser-only workspace screen: its browser tabs, one shown at a time.
struct PhoneBrowserWorkspaceScreen: View {
    @ObservedObject var model: AgentControlModel
    let route: PhoneBrowserRoute
    @State private var tabs: [AgentWorkspaceLayout.Tab] = []
    @State private var selected: String?
    @State private var error: String?

    private var choices: [(id: String, label: String)] {
        let known = tabs.compactMap { tab in tab.browserTab.map { ($0, tab.url) } }
        let ids = known.isEmpty ? route.browserTabs.map { ($0, String?.none) } : known
        return ids.enumerated().map { index, item in
            let host = item.1.flatMap { $0.isEmpty ? nil : PhoneBrowserAddress.host(of: $0) }
            return (item.0, host ?? (ids.count > 1 ? "Browser \(index + 1)" : "Browser"))
        }
    }

    var body: some View {
        let current = selected ?? choices.first?.id
        VStack(spacing: 0) {
            if choices.count > 1 {
                Picker("Browser tab", selection: Binding(get: { current ?? "" }, set: { selected = $0 })) {
                    ForEach(choices, id: \.id) { Text($0.label).tag($0.id) }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Theme.chrome)
            }
            if !model.browserSupported {
                message(PhoneBrowserDriver.updateNeeded)
            } else if let current {
                PhoneBrowserView(model: model, machine: route.machine, project: route.project, tabId: current,
                                 url: tabs.first { $0.browserTab == current }?.url)
                    .id(current)
            } else {
                message(error ?? "This workspace has no browser tab open.")
            }
        }
        .background(Theme.ground)
        .navigationTitle("Browser")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.chrome, for: .navigationBar).toolbarBackground(.visible, for: .navigationBar)
        .task(id: model.connected) { await load() }
    }

    private func load() async {
        guard model.connected, model.browserSupported else { return }
        do {
            let layout = try await model.workspaceLayout(machine: route.machine, project: route.project, workspaceId: route.workspaceId)
            tabs = layout.panes.flatMap(\.tabs).filter { $0.kind == "browser" && $0.browserTab != nil }
            error = nil
        } catch {
            self.error = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
        }
    }

    private func message(_ text: String) -> some View {
        Text(text).font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            .padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

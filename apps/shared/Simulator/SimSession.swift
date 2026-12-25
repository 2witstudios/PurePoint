import CoreGraphics
import Foundation
import Observation

/// One simulator pane: the machine's simulators to choose from, then a live view of one.
///
/// The simulator runs on the project's machine. A `ViewerStream` holds the `sim_attach` stream
/// to its daemon; this draws the frames and sends the person's input, which takes control from
/// an agent. Control goes back when the person hands it back, or when the last pane showing the
/// simulator is gone (the daemon sees to that).
@MainActor @Observable
final class SimSession: ViewerStreamOwner {
    enum Phase: Equatable {
        /// No simulator chosen yet: the pane lists the machine's.
        case choosing
        case connecting
        case live
        /// The daemon ended the stream: the simulator is gone, or another project has it.
        case closed(String)
        case failed(String)
    }

    /// What the pane says over the picture for a moment.
    enum Notice: Equatable {
        case text(String)
        /// A screenshot or recording saved on the simulator's machine.
        case saved(path: String, recording: Bool)
    }

    private(set) var phase: Phase
    private(set) var sim: SimInfo?
    /// The latest picture, already upright. It changes many times a second: a view that reads it
    /// is drawn again each time, so only the canvas should. `hasPicture` is for the rest.
    private(set) var frame: CGImage? {
        didSet { if hasPicture != (frame != nil) { hasPicture = frame != nil } }
    }
    private(set) var hasPicture = false
    /// This pane's person took control (another pane's may have).
    private(set) var isDrivingHere = false
    /// The daemon refused an op because this device or machine may only watch.
    private(set) var isRefused = false
    /// Whether this person may do more than watch, as far as the app knows. A viewer that only
    /// watches sends nothing but frame acks: the daemon refuses even its size.
    var mayDrive = true {
        didSet {
            guard mayDrive, !oldValue else { return }
            isRefused = false
            sendSize()
        }
    }
    /// The person did something here, so a refusal is worth a notice.
    @ObservationIgnored private var acted = false
    /// The machine can't run this simulator's platform, so choosing another won't help.
    private var isUnavailable = false
    /// The machine's simulators and what it can run; nil until it said.
    private(set) var list: SimListPayload?
    private(set) var listError: String?
    /// A simulator is being turned on or off by request.
    private(set) var isAsking = false
    /// Select Element, and what was picked.
    private(set) var selection = SimSelection.off
    var notice: Notice? { notices.content }

    private let notices = ViewerNotice<Notice>()
    @ObservationIgnored let projectRoot: String
    @ObservationIgnored private let stream: ViewerStream
    @ObservationIgnored private(set) var simId: String?
    /// The simulator's name as last seen, for before the daemon answers.
    @ObservationIgnored private(set) var knownName: String?
    @ObservationIgnored private let onChoice: @MainActor (_ simId: String, _ name: String) -> Void
    @ObservationIgnored private var drawnSize: (width: Int, height: Int)?
    /// Input went out that takes control; the state that says so has not come back.
    @ObservationIgnored private var tookControl = false
    /// This attach sent a state or a picture, which a stream that works does at once. Nothing
    /// goes out before, so an error that comes first is about the attach and not an op.
    @ObservationIgnored private var hasBegun = false
    /// The newest pick; an older one's answer is dropped.
    @ObservationIgnored private var picks = 0
    /// The app file being installed.
    @ObservationIgnored private var installing: String?

    init(
        client: DaemonClient, projectRoot: String, simId: String?, name: String?,
        onChoice: @escaping @MainActor (_ simId: String, _ name: String) -> Void
    ) {
        self.stream = ViewerStream(client: client)
        self.projectRoot = projectRoot
        self.simId = simId
        self.knownName = name
        self.onChoice = onChoice
        self.phase = simId == nil ? .choosing : .connecting
        stream.owner = self
    }

    var name: String { sim?.name ?? knownName ?? "Simulator" }
    var isHumanDriving: Bool { sim?.isHumanDriving ?? false }
    var isOn: Bool { sim?.power == .on }

    /// The size of the upright screen, for its proportions.
    var screenSize: CGSize? {
        sim?.screen?.size ?? frame.map { CGSize(width: $0.width, height: $0.height) }
    }

    /// The stream is over, and only `tryAgain` brings it back.
    var hasEnded: Bool { simId != nil && !stream.isRunning }
    /// This pane's person has control, or did something that takes it.
    var holdsControl: Bool { isDrivingHere || tookControl }

    // MARK: - Lifecycle

    func start() {
        guard simId != nil else { return }
        isUnavailable = false
        stream.start()
    }

    func stop() { stream.stop() }

    func tryAgain() {
        stop()
        start()
    }

    /// The app reached the machine over a new connection, which the old client can't use.
    func use(_ client: DaemonClient) { stream.client = client }

    func reconnect(over client: DaemonClient) {
        use(client)
        tryAgain()
    }

    /// The pane's saved layout names another simulator now.
    func follow(_ simId: String?, name: String?) {
        guard let simId, simId != self.simId else { return }
        show(simId, name: name, info: nil)
    }

    private func show(_ simId: String, name: String?, info: SimInfo?) {
        stop()
        self.simId = simId
        knownName = name
        (sim, frame) = (info, nil)
        (isDrivingHere, tookControl) = (false, false)
        stopSelecting()
        start()
    }

    // MARK: - Choosing

    func refreshList() async {
        do {
            switch try await stream.client.send(.sim(projectRoot: projectRoot, op: .list)) {
            case .simList(let answer): (list, listError) = (answer, nil)
            case .error(let code, let message, _): listError = describe(code: code, message: message)
            default: listError = ViewerStreamError.unexpected.localizedDescription
            }
        } catch is CancellationError {
        } catch {
            listError = error.localizedDescription
        }
    }

    /// Shows `chosen` in this pane, turning it on first when it is off.
    func choose(_ chosen: SimInfo) async {
        if chosen.power == .off, let failure = await open(sim: chosen.simId) {
            say(failure)
            return
        }
        adopt(choice: chosen)
    }

    /// PurePoint's own simulator of `platform`, made on first use.
    func chooseOwn(_ platform: SimPlatform) async {
        var made: SimInfo?
        if let failure = await open(platform: platform, { made = $0 }) { say(failure) }
        if let made { adopt(choice: made) }
    }

    private func adopt(choice: SimInfo) {
        guard choice.simId != simId || !stream.isRunning else { return }
        onChoice(choice.simId, choice.name)
        show(choice.simId, name: choice.name, info: nil)
    }

    /// Turns this pane's simulator on; its stream shows the progress.
    func turnOn() async {
        guard let simId else { return }
        if let failure = await open(sim: simId, { [weak self] info in self?.adopt(info) }) { say(failure) }
        if !stream.isRunning { start() }
    }

    func turnOff(_ target: SimInfo) async {
        if let failure = await request(.turnOff(simId: target.simId), { _ in }) { say(failure) }
        await refreshList()
    }

    private func open(
        sim: String? = nil, platform: SimPlatform? = nil, _ take: @MainActor (SimInfo) -> Void = { _ in }
    ) async -> String? {
        await request(.open(sim: sim, platform: platform), take)
    }

    /// Asks outside the stream. Returns what went wrong, in words.
    private func request(_ op: SimOp, _ take: @MainActor (SimInfo) -> Void) async -> String? {
        isAsking = true
        defer { isAsking = false }
        do {
            switch try await stream.client.send(.sim(projectRoot: projectRoot, op: op)) {
            case .sim(let info):
                take(info)
                return nil
            case .ok: return nil
            case .error(let code, let message, _):
                noteRefusal(code)
                return describe(code: code, message: message)
            default: return ViewerStreamError.unexpected.localizedDescription
            }
        } catch {
            return error is CancellationError ? nil : error.localizedDescription
        }
    }

    // MARK: - Driving

    func input(_ event: SimInputEvent) {
        guard isOn, hasBegun else { return }
        takeControl()
        send(.input(event))
    }

    func paste(_ text: String) {
        guard !text.isEmpty else { return }
        guard text.utf8.count <= PhoneBrowserPaste.maxBytes else {
            say("That\u{2019}s too much text to paste at once.")
            return
        }
        input(.text(text))
    }

    func setHumanDriving(_ human: Bool) {
        guard hasBegun else { return }
        if human {
            takeControl()
        } else {
            (isDrivingHere, tookControl) = (false, false)
        }
        send(.control(human ? .human : .agent))
    }

    private func takeControl() {
        if isHumanDriving { isDrivingHere = true } else { tookControl = true }
    }

    func rotate() { send(.rotate()) }
    func rotateLeft() { send(.rotate(left: true)) }

    func has(_ button: SimButton) -> Bool { sim?.buttons.contains(button) == true }

    func perform(_ shortcut: SimShortcut) {
        guard isOn else { return }
        switch shortcut {
        case .home: if has(.home) { input(.button(.home)) }
        case .lock: if has(.lock) { input(.button(.lock)) }
        case .rotateLeft: rotateLeft()
        case .rotateRight: rotate()
        case .screenshot: screenshot()
        case .record: setRecording(sim?.recording != true)
        }
    }

    /// Opens what a person typed: a web page or an app's deep link.
    func openLink(_ typed: String) {
        guard let link = SimEntry.link(typed) else { return }
        send(.openURL(link))
    }

    func setLocation(_ typed: String) {
        guard let location = SimEntry.location(typed) else {
            say("Type a location as latitude, longitude: 51.5074, -0.1278")
            return
        }
        send(.location(location))
    }

    func clearLocation() { send(.location(nil)) }
    func setTextSize(_ size: SimTextSize) { send(.textSize(size)) }

    /// An app file dropped here is installed and started. The daemon reads it from its own disk,
    /// so only a simulator on this computer (`isLocal`) can take one.
    func install(_ files: [URL], isLocal: Bool, machine: String?) {
        guard let file = files.first(where: SimEntry.isApp) else {
            say("Drop an app here: a .app, .ipa or .apk file.")
            return
        }
        guard isLocal else {
            say("This simulator is on \(machine ?? "another machine"). Only one on this computer can take a dropped app.")
            return
        }
        guard isOn, hasBegun else {
            say("Start the simulator first, then drop the app again.")
            return
        }
        installing = file.lastPathComponent
        notices.show(.text("Installing \(file.lastPathComponent)\u{2026}"), for: .seconds(600))
        send(.install(path: file.path))
    }

    /// Only an install is answered with apps here, and with none when it could not tell which
    /// app it was. "ok" says nothing: it may be the answer to anything else sent meanwhile.
    private func installed(_ apps: [SimApp]) {
        let name = apps.first?.name ?? installing ?? "the app"
        installing = nil
        say("Installed \(name).")
        if apps.count == 1 { send(.launch(appId: apps[0].appId)) }
    }

    // MARK: - Selecting

    func startSelecting() {
        guard isOn, hasPicture else { return }
        selection = .aiming
    }

    func stopSelecting() {
        picks += 1
        selection = .off
    }

    /// Asks what is at `point`. Beside the stream, so the answer is surely this pick's.
    func select(at point: CGPoint) async {
        guard selection.isOn, let simId else { return }
        picks += 1
        let pick = picks
        selection = .asking
        let failure: String?
        var picked: SimPicked?
        do {
            switch try await stream.client.send(.sim(projectRoot: projectRoot, op: .pick(simId: simId, at: point))) {
            case .simPicked(let answer): (picked, failure) = (answer, nil)
            case .error(code: "SIM_NOT_FOUND", _, _): failure = "There is nothing to select there."
            case .error(let code, let message, _): failure = describe(code: code, message: message)
            default: failure = ViewerStreamError.unexpected.localizedDescription
            }
        } catch {
            failure = error is CancellationError ? nil : error.localizedDescription
        }
        guard pick == picks else { return }
        selection = picked.map(SimSelection.picked) ?? .aiming
        if let failure { say(failure) }
    }

    /// Puts what is selected in `chat`'s message box.
    func addSelection(to chat: SimChat?) {
        guard case .picked(let picked) = selection else { return }
        guard let chat else {
            say("There is no chat in this workspace. Open one here, then add this again.")
            return
        }
        chat.add(picked.text(on: name, withPicture: chat.sharesFiles))
        stopSelecting()
        say("Added to \(chat.name)\u{2019}s message box.")
    }

    func screenshot() { send(.screenshot) }
    func setRecording(_ on: Bool) { send(.record(on: on)) }

    func toggleAppearance() {
        guard let appearance = sim?.appearance else { return }
        send(.appearance(appearance == .dark ? .light : .dark))
    }

    /// How large the pane draws the screen, in physical pixels; frames come no larger.
    func resize(width: Int, height: Int) {
        guard width > 0, height > 0, drawnSize.map({ $0 != (width, height) }) ?? true else { return }
        drawnSize = (width, height)
        sendSize()
    }

    private func sendSize() {
        guard let drawnSize, mayDrive, !isRefused else { return }
        send(.resize(width: drawnSize.width, height: drawnSize.height))
    }

    private func begin() {
        guard !hasBegun else { return }
        hasBegun = true
        sendSize()
    }

    private func send(_ op: SimOp) {
        guard hasBegun else { return }
        switch op {
        case .resize, .frameAck: break
        default: acted = true
        }
        stream.send(.sim(projectRoot: projectRoot, op: op)) { waiting in
            guard case .sim(let root, let last) = waiting else { return nil }
            return op.joined(to: last).map { .sim(projectRoot: root, op: $0) }
        }
    }

    private func say(_ text: String) { notices.show(.text(text)) }
    func hideNotice() { notices.hide() }

    // MARK: - Stream

    var attachRequest: DaemonRequest { .simAttach(projectRoot: projectRoot, simId: simId ?? "") }

    func prepareToAttach() async throws {}

    func streamChanged(_ state: ViewerStream.State) {
        phase =
            switch state {
            case .connecting: .connecting
            case .live: .live
            case .failed(let reason): .failed(reason)
            }
        // Control is the stream's: the daemon gives it back when the connection drops.
        if state != .live {
            (isDrivingHere, tookControl, hasBegun) = (false, false, false)
            // Its answer is lost with the stream.
            if installing != nil { notices.hide() }
            installing = nil
            stopSelecting()
        }
    }

    func attached(_ reply: DaemonResponse) throws -> [DaemonRequest] {
        hasBegun = false
        switch reply {
        case .simAttached(let info): adopt(info)
        case .error(let code, let message, _):
            isUnavailable = code == "SIM_UNAVAILABLE"
            throw ViewerStreamError.daemon(code, message)
        default: throw ViewerStreamError.unexpected
        }
        return []
    }

    func received(_ response: DaemonResponse) async -> Bool {
        switch response {
        case .simFrame(let payload):
            begin()
            let decoded = await ViewerFrame.decoded(payload.data, turned: payload.rotation)
            // A session stopped while the frame decoded must not touch the pane.
            guard !Task.isCancelled else { return false }
            // Kept even before the state that says it is on: a still screen may send no other,
            // and until then the cover hides it.
            if let image = decoded.image { frame = image }
            // Acked once drawn: the daemon sends at most two frames ahead of the screen.
            send(.frameAck(seq: payload.seq))
        case .simState(let info), .sim(let info):
            begin()
            adopt(info)
        case .simScreenshot(let path):
            notices.show(.saved(path: path, recording: false), for: .seconds(8))
        case .simRecording(let path):
            notices.show(.saved(path: path, recording: true), for: .seconds(8))
        case .simApps(let apps): installed(apps)
        case .simClosed(let closed):
            (sim, frame) = (nil, nil)
            (isDrivingHere, tookControl) = (false, false)
            phase = .closed(closed.message)
            return false
        case .error(let code, let message, _):
            tookControl = false
            if !hasBegun, code.hasPrefix("SIM_") {
                // Attached, then refused after all: the daemon sends nothing more.
                isUnavailable = code == "SIM_UNAVAILABLE"
                phase = .failed(describe(code: code, message: message))
                return false
            }
            noteRefusal(code)
            if code != "not_granted" || acted { say(describe(code: code, message: message)) }
        default:
            break
        }
        return true
    }

    private func noteRefusal(_ code: String) {
        if code == "not_granted" { isRefused = true }
    }

    private func adopt(_ info: SimInfo) {
        guard info.simId == simId else { return }
        let renamed = info.name != knownName
        let turned = info.screen?.orientation != sim?.screen?.orientation
        sim = info
        if info.power != .on { stopSelecting() } else if turned, selection.isOn { startAgain() }
        knownName = info.name
        // Kept while it starts: the first picture may come before the state that says it is on,
        // and a still screen sends no other.
        if info.power == .off || info.power == .shuttingDown { frame = nil }
        if info.isHumanDriving {
            if tookControl { (isDrivingHere, tookControl) = (true, false) }
        } else {
            isDrivingHere = false
        }
        if renamed { onChoice(info.simId, info.name) }
    }

    /// The screen turned: what was outlined is elsewhere now.
    private func startAgain() {
        picks += 1
        selection = .aiming
    }

    func describe(code: String, message: String) -> String { message }

    // MARK: - Words

    /// Who is driving, for the header. `agent` names the agent holding the simulator.
    func driverText(agent: String?) -> String {
        guard let sim else { return "" }
        if sim.isHumanDriving { return isDrivingHere ? "You\u{2019}re driving" : "A person is driving" }
        guard sim.claim != nil else { return "No agent is using it" }
        return "\(agent ?? "An agent") is driving"
    }

    /// What the pane shows instead of a picture; nil while there is one (or none is due).
    var cover: Cover? {
        switch phase {
        case .choosing: return nil
        case .closed(let message): return Cover(text: message, action: .tryAgain)
        case .failed(let message): return Cover(text: message, action: .tryAgain, offersOthers: !isUnavailable)
        case .connecting where !hasPicture: return Cover(text: "Connecting to \(name)\u{2026}", isWorking: true)
        case .connecting: return nil
        case .live: break
        }
        guard let sim else { return nil }
        if let problem = sim.problem { return Cover(text: problem.message, action: .turnOn) }
        switch sim.power {
        case .off: return Cover(text: "\(sim.name) is off.", action: .turnOn)
        case .booting:
            return Cover(
                text: sim.progress?.message ?? "Starting \(sim.name)\u{2026}", isWorking: true,
                percent: sim.progress?.percent)
        case .shuttingDown: return Cover(text: "Turning off \(sim.name)\u{2026}", isWorking: true)
        case .on: return !hasPicture ? Cover(text: sim.progress?.message ?? "Waiting for the picture\u{2026}", isWorking: true, percent: sim.progress?.percent) : nil
        }
    }

    struct Cover: Equatable {
        enum Action: Equatable { case tryAgain, turnOn }

        var text: String
        var isWorking = false
        var percent: Int? = nil
        var action: Action? = nil
        var offersOthers = true
    }
}

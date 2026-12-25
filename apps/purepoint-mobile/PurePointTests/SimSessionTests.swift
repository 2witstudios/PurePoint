import XCTest
@testable import PurePoint

/// A simulator pane's session, against a daemon that answers from a script. The Mac and iPad app
/// use the same session.
@MainActor final class SimSessionTests: XCTestCase {
    private let machine = ScriptedMachine()
    private var chosen: [String] = []
    private var session: SimSession!

    /// A 2 by 1 PNG; the session reads any picture the same way.
    private static let picture = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAADElEQVR4nGP4zwACAAYBAQB/9VxdAAAAAElFTkSuQmCC"

    override func tearDown() async throws {
        session?.stop()
        session = nil
    }

    private func sim(_ id: String = "S1", power: String = "on", driver: String = "agent", extra: String = "") -> String {
        #"{"sim_id":"\#(id)","name":"iPhone 17","platform":"ios","kind":"simulator","os_version":"26.3","power":"\#(power)","driver":"\#(driver)","viewers":1,"buttons":["home"]\#(extra)}"#
    }
    private func state(power: String = "on", driver: String = "agent", extra: String = "") -> String {
        #"{"type":"sim_state","sim":\#(sim(power: power, driver: driver, extra: extra))}"#
    }

    private func open(_ simId: String? = "S1") {
        session = SimSession(client: machine.daemon.client(), projectRoot: "/repo", simId: simId, name: nil) { [weak self] id, name in
            self?.chosen.append("\(id) \(name)")
        }
        session.start()
    }
    /// Attached and, as from a daemon that lets it, told the state. A size asks for the first
    /// thing the session sends, which says it read that.
    private func attach(power: String = "on", extra: String = "", begins: Bool = true) async {
        machine.always("sim") { _ in nil }
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim(power: power, extra: extra))}"#)
        open()
        if begins { session.resize(width: 1, height: 1) }
        await until("live") { self.session.phase == .live }
        guard begins else { return }
        machine.push("sim_attach", state(power: power, extra: extra))
        await until("begun") { self.sent("resize").count == 1 }
    }
    private func until(_ what: String, line: UInt = #line, _ met: () -> Bool) async {
        for _ in 0..<400 {
            if met() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("never \(what)", line: line)
    }
    private func ops() -> [[String: Any]] { machine.requests("sim").compactMap { $0["op"] as? [String: Any] } }
    private func sent(_ action: String) -> [[String: Any]] { ops().filter { $0["action"] as? String == action } }

    func testGivenAFrameItShouldBeTurnedUprightDrawnAndAcknowledged() async {
        await attach()
        XCTAssertEqual(session.cover?.isWorking, true, "on, and no picture yet")
        machine.push("sim_attach", #"{"type":"sim_frame","sim_id":"S1","seq":7,"data":"\#(Self.picture)","width":2,"height":1,"rotation":90}"#)
        await until("acknowledged") { !self.sent("frame_ack").isEmpty }
        XCTAssertEqual(sent("frame_ack").first?["seq"] as? Int, 7)
        XCTAssertEqual(session.frame.map { [$0.width, $0.height] }, [1, 2])
        XCTAssertNil(session.cover)
        XCTAssertEqual(chosen, ["S1 iPhone 17"], "the name is kept for the next launch")
    }

    // MARK: - Select Element

    private static let element = #"{"type":"sim_picked","element":{"kind":"button","label":"Save","enabled":true,"x":0,"y":0,"width":1,"height":1},"path":"/s/1.png"}"#

    private func showPicture() async {
        machine.push("sim_attach", #"{"type":"sim_frame","sim_id":"S1","seq":1,"data":"\#(Self.picture)","width":2,"height":1,"rotation":0}"#)
        await until("a picture") { self.session.hasPicture }
    }

    func testGivenAPickItShouldGoToTheChatAndTakeNoControl() async throws {
        await attach(extra: #","claim":{"agent_id":"ag-1","project_root":"/repo"}"#)
        await showPicture()
        machine.always("sim") { request in
            (request["op"] as? [String: Any])?["action"] as? String == "pick" ? [ScriptedMachine.frame(Self.element)] : nil
        }
        session.startSelecting()
        XCTAssertEqual(session.selection, .aiming)
        await session.select(at: CGPoint(x: 0.5, y: 0.25))
        guard case .picked(let picked) = session.selection else { return XCTFail("nothing picked") }
        XCTAssertEqual(picked.element.label, "Save")
        XCTAssertEqual(sent("pick").first?["x"] as? Double, 0.5)
        XCTAssertFalse(session.holdsControl)
        XCTAssertTrue(sent("input").isEmpty && sent("control").isEmpty)

        session.addSelection(to: nil)
        guard case .picked = session.selection else { return XCTFail("lost without a chat") }
        guard case .text(let said) = session.notice else { return XCTFail("said nothing") }
        XCTAssertTrue(said.contains("no chat"))

        var added: [String] = []
        session.addSelection(to: SimChat(name: "Fixer", add: { added.append($0) }))
        XCTAssertEqual(added, [#"On iPhone 17: button "Save". Picture: /s/1.png"#])
        XCTAssertEqual(session.selection, .off)
    }

    func testGivenNothingAtThePointItShouldSaySoAndGoOnSelecting() async {
        await attach()
        await showPicture()
        machine.always("sim") { _ in [["type": "error", "code": "SIM_NOT_FOUND", "message": "nothing"]] }
        session.startSelecting()
        await session.select(at: .zero)
        XCTAssertEqual(session.selection, .aiming)
        XCTAssertEqual(session.notice, .text("There is nothing to select there."))
        session.stopSelecting()
        await session.select(at: .zero)
        XCTAssertEqual(sent("pick").count, 1, "not selecting: nothing is asked")
    }

    func testGivenTheScreenTurnsOrGoesOffWhatWasSelectedShouldGo() async {
        await attach(extra: #","screen":{"width":402,"height":874,"orientation":"portrait"}"#)
        await showPicture()
        machine.always("sim") { _ in [ScriptedMachine.frame(Self.element)] }
        session.startSelecting()
        await session.select(at: .zero)
        machine.push("sim_attach", state(extra: #","screen":{"width":874,"height":402,"orientation":"landscape_left"}"#))
        await until("aims again") { self.session.selection == .aiming }
        machine.push("sim_attach", state(power: "off"))
        await until("stopped") { self.session.selection == .off }
    }

    // MARK: - Installing

    func testGivenADroppedAppItShouldInstallAndThenLaunchIt() async {
        await attach()
        session.install([URL(fileURLWithPath: "/a/readme.txt"), URL(fileURLWithPath: "/a/B.app")], isLocal: true, machine: nil)
        await until("the install") { self.sent("install").first?["path"] as? String == "/a/B.app" }
        session.openLink("example.com")
        await until("the link") { self.sent("open_url").count == 1 }
        // The link's answer, not the install's. A state after it, to know that it was read.
        machine.push("sim_attach", #"{"type":"ok"}"#)
        machine.push("sim_attach", state(extra: #","recording":true"#))
        await until("read") { self.session.sim?.recording == true }
        XCTAssertEqual(session.notice, .text("Installing B.app\u{2026}"))
        XCTAssertTrue(sent("launch").isEmpty)
        machine.push("sim_attach", #"{"type":"sim_apps","sim_id":"S1","apps":[{"app_id":"a.b","name":"B"}]}"#)
        await until("the launch") { self.sent("launch").first?["app_id"] as? String == "a.b" }
        XCTAssertEqual(session.notice, .text("Installed B."))
    }

    func testGivenAnotherOpFailsDuringAnInstallItShouldStillLaunchTheApp() async {
        await attach()
        session.install([URL(fileURLWithPath: "/a/B.app")], isLocal: true, machine: nil)
        session.screenshot()
        await until("both") { self.sent("install").count == 1 && self.sent("screenshot").count == 1 }
        machine.push("sim_attach", #"{"type":"error","code":"SIM_FAILED","message":"No picture."}"#)
        await until("told") { self.session.notice == .text("No picture.") }
        machine.push("sim_attach", #"{"type":"sim_apps","sim_id":"S1","apps":[{"app_id":"a.b","name":"B"}]}"#)
        await until("the launch") { self.sent("launch").first?["app_id"] as? String == "a.b" }
    }

    func testGivenAnInstallThatNamesNoAppOrFailsItShouldLaunchNothing() async {
        await attach()
        session.install([URL(fileURLWithPath: "/a/B.apk")], isLocal: true, machine: nil)
        await until("the install") { self.sent("install").count == 1 }
        machine.push("sim_attach", #"{"type":"sim_apps","sim_id":"S1","apps":[]}"#)
        await until("said") { self.session.notice == .text("Installed B.apk.") }
        session.install([URL(fileURLWithPath: "/a/C.apk")], isLocal: true, machine: nil)
        await until("the next") { self.sent("install").count == 2 }
        machine.push("sim_attach", #"{"type":"error","code":"SIM_FAILED","message":"It is for another chip."}"#)
        await until("told why") { self.session.notice == .text("It is for another chip.") }
        XCTAssertTrue(sent("launch").isEmpty)
    }

    func testGivenAnAppDroppedOnASimulatorElsewhereItShouldSaySoAndSendNothing() async {
        await attach()
        session.install([URL(fileURLWithPath: "/a/B.app")], isLocal: false, machine: "Studio")
        guard case .text(let said) = session.notice else { return XCTFail("said nothing") }
        XCTAssertTrue(said.contains("Studio"))
        session.install([URL(fileURLWithPath: "/a/B.zip")], isLocal: true, machine: nil)
        session.setLocation("here")
        session.setLocation("51.5, -0.125")
        await until("the location") { self.sent("location").count == 1 }
        XCTAssertTrue(sent("install").isEmpty)
    }

    func testGivenAppleSimulatorsShortcutsItShouldDoWhatTheySay() async {
        await attach(extra: #","screen":{"width":402,"height":874,"orientation":"portrait"}"#)
        for shortcut in [SimShortcut.home, .lock, .rotateLeft, .rotateLeft, .rotateRight, .screenshot, .record] {
            session.perform(shortcut)
        }
        await until("all sent") { self.sent("record").count == 1 }
        XCTAssertEqual(sent("input").count, 1, "Home; it has no Lock")
        XCTAssertEqual(sent("rotate").map { $0["left"] as? Bool }, [true, true, nil])
        XCTAssertEqual(sent("screenshot").count, 1)
    }

    func testGivenATouchThisPersonShouldDriveUntilTheyHandBack() async {
        await attach(extra: #","claim":{"agent_id":"ag-1","project_root":"/repo"}"#)
        XCTAssertEqual(session.driverText(agent: "Fixer"), "Fixer is driving")
        session.input(.touch(.begin, CGPoint(x: 0.5, y: 0.5)))
        session.input(.touch(.end, CGPoint(x: 0.5, y: 0.5)))
        await until("sent") { self.sent("input").count == 2 }
        XCTAssertTrue(sent("control").isEmpty, "input takes control by itself")
        machine.push("sim_attach", state(driver: "human"))
        await until("driving") { self.session.isDrivingHere }
        XCTAssertEqual(session.driverText(agent: nil), "You\u{2019}re driving")
        session.setHumanDriving(false)
        await until("handed back") { self.sent("control").first?["driver"] as? String == "agent" }
        machine.push("sim_attach", state())
        await until("agent drives") { !self.session.isHumanDriving }
        // Another pane's person takes it: this one is not driving.
        machine.push("sim_attach", state(driver: "human"))
        await until("someone drives") { self.session.isHumanDriving }
        XCTAssertFalse(session.isDrivingHere)
        XCTAssertEqual(session.driverText(agent: nil), "A person is driving")
    }

    func testGivenARefusalItShouldTurnToWatching() async {
        await attach()
        session.input(.button(.home))
        machine.push("sim_attach", #"{"type":"error","code":"not_granted","message":"Watching only."}"#)
        await until("refused") { self.session.isRefused }
        XCTAssertNotNil(session.notice, "it says so")
        XCTAssertEqual(session.phase, .live, "it can still be watched")
    }

    func testGivenAViewerWhoMayOnlyWatchItShouldSendNoSizeUntilItMayDrive() async {
        machine.always("sim") { _ in nil }
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim())}"#)
        session = SimSession(client: machine.daemon.client(), projectRoot: "/repo", simId: "S1", name: nil) { _, _ in }
        session.mayDrive = false
        session.resize(width: 600, height: 1300)
        session.start()
        await until("live") { self.session.phase == .live }
        session.resize(width: 700, height: 1500)
        machine.push("sim_attach", #"{"type":"sim_frame","sim_id":"S1","seq":1,"data":"\#(Self.picture)","width":2,"height":1,"rotation":0}"#)
        await until("acknowledged") { !self.sent("frame_ack").isEmpty }
        XCTAssertTrue(sent("resize").isEmpty)
        session.mayDrive = true
        await until("sized") { self.sent("resize").first?["width"] as? Int == 700 }
    }

    func testGivenARefusedSizeItShouldTurnToWatchingWithoutANotice() async {
        await attach()
        session.resize(width: 600, height: 1300)
        machine.push("sim_attach", #"{"type":"error","code":"not_granted","message":"Watching only."}"#)
        await until("refused") { self.session.isRefused }
        XCTAssertNil(session.notice, "the person did nothing")
    }

    func testGivenItTurnsOffThePictureShouldGoAndTheReasonShow() async {
        await attach()
        machine.push("sim_attach", state(power: "booting", extra: #","progress":{"message":"Downloading","percent":40}"#))
        await until("progress") { self.session.cover?.percent == 40 }
        XCTAssertEqual(session.cover?.text, "Downloading")
        machine.push("sim_attach", state(power: "off", extra: #","problem":{"code":"SIM_OFF","message":"It was turned off."}"#))
        await until("off") { self.session.cover?.action == .turnOn }
        XCTAssertEqual(session.cover?.text, "It was turned off.")
        session.input(.button(.home))
        XCTAssertTrue(sent("input").isEmpty, "nothing to press while it is off")
        XCTAssertEqual(session.phase, .live, "the stream stays, to show it starting again")
    }

    func testGivenAFrameAheadOfTheStateThatItIsOnItShouldShowOnceOn() async {
        await attach(power: "booting")
        machine.push("sim_attach", #"{"type":"sim_frame","sim_id":"S1","seq":1,"data":"\#(Self.picture)","width":2,"height":1,"rotation":0}"#)
        await until("acknowledged") { !self.sent("frame_ack").isEmpty }
        XCTAssertEqual(session.cover?.isWorking, true, "still starting")
        machine.push("sim_attach", state())
        await until("on") { self.session.isOn }
        XCTAssertNotNil(session.frame)
        XCTAssertNil(session.cover)
    }

    func testGivenAFrameWhileItStartsTheNextStartingStateShouldKeepIt() async {
        await attach(power: "booting")
        machine.push("sim_attach", #"{"type":"sim_frame","sim_id":"S1","seq":1,"data":"\#(Self.picture)","width":2,"height":1,"rotation":0}"#)
        await until("acknowledged") { !self.sent("frame_ack").isEmpty }
        machine.push("sim_attach", state(power: "booting", extra: #","appearance":"dark""#))
        await until("dark") { self.session.sim?.appearance == .dark }
        XCTAssertEqual(session.cover?.isWorking, true, "still starting")
        machine.push("sim_attach", state())
        await until("on") { self.session.isOn }
        XCTAssertNil(session.cover, "a still screen sends no second picture")
        machine.push("sim_attach", state(power: "shutting_down"))
        await until("turning off") { self.session.sim?.power == .shuttingDown }
        XCTAssertNil(session.frame)
    }

    func testGivenAClosedStreamItShouldHaveEndedUntilTriedAgain() async {
        await attach()
        XCTAssertFalse(session.hasEnded)
        machine.push("sim_attach", #"{"type":"sim_closed","sim_id":"S1","reason":"in_use","message":"Another project has it."}"#)
        await until("ended") { self.session.hasEnded }
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim())}"#)
        session.tryAgain()
        await until("live again") { self.session.phase == .live }
        XCTAssertFalse(session.hasEnded)
    }

    func testGivenAKeyHeldItShouldRepeatUntilLetGoAndOnlyTheLastOne() async {
        let held = SimKeyRepeat(wait: .milliseconds(20), rate: .milliseconds(5))
        var typed: [String] = []
        held.hold(1) { typed.append("a") }
        XCTAssertEqual(typed, [], "the press itself is sent by the canvas")
        await until("repeats") { typed.count >= 3 }
        held.hold(2) { typed.append("b") }
        held.release(1)
        await until("the last key repeats") { typed.last == "b" }
        held.release(2)
        let count = typed.count
        try? await Task.sleep(for: .milliseconds(60))
        XCTAssertEqual(typed.count, count)
    }

    func testGivenTheSimulatorIsClosedItShouldSayWhyAndNotReconnect() async {
        await attach()
        machine.push("sim_attach", #"{"type":"sim_closed","sim_id":"S1","reason":"in_use","message":"Another project has it."}"#)
        await until("closed") { self.session.phase == .closed("Another project has it.") }
        try? await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(machine.requests("sim_attach").count, 1)
        // Try Again attaches afresh.
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim())}"#)
        session.tryAgain()
        await until("live") { self.session.phase == .live }
    }

    func testGivenADroppedConnectionItShouldAttachAgainAndAskForItsSize() async {
        await attach()
        session.resize(width: 600, height: 1300)
        session.resize(width: 600, height: 1300)
        await until("sized") { self.sent("resize").count == 2 }
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim())}"#)
        machine.streams("sim_attach").forEach { $0.close() }
        await until("attached again") { self.machine.requests("sim_attach").count == 2 && self.session.phase == .live }
        machine.push("sim_attach", state())
        await until("sized again") { self.sent("resize").count == 3 }
        XCTAssertEqual(machine.requests("sim_attach").count, 2)
        XCTAssertEqual(session.phase, .live)
    }

    func testGivenARefusedAttachItShouldOfferAnotherOnlyWhereOneCouldRun() async {
        machine.fail("sim_attach", "That simulator is gone.", code: "SIM_NOT_FOUND")
        open()
        await until("failed") { self.session.phase == .failed("That simulator is gone.") }
        XCTAssertEqual(session.cover?.offersOthers, true)
        machine.fail("sim_attach", "Simulators need Xcode.", code: "SIM_UNAVAILABLE")
        session.tryAgain()
        await until("unavailable") { self.session.phase == .failed("Simulators need Xcode.") }
        XCTAssertEqual(session.cover?.offersOthers, false)
    }

    func testGivenNoStateYetItShouldSendNothingAndThenItsSize() async {
        await attach(begins: false)
        session.resize(width: 600, height: 1300)
        session.input(.button(.home))
        session.rotate()
        session.setHumanDriving(true)
        XCTAssertFalse(session.holdsControl)
        machine.push("sim_attach", state())
        await until("sized") { !self.sent("resize").isEmpty }
        XCTAssertEqual(ops().map { $0["action"] as? String }, ["resize"])
        session.rotate()
        await until("turned") { !self.sent("rotate").isEmpty }
    }

    func testGivenARefusalRightAfterAttachingItShouldSayWhyAndOfferToTryAgain() async {
        await attach(begins: false)
        machine.push("sim_attach", #"{"type":"error","code":"SIM_UNAVAILABLE","message":"Simulators can\u2019t be listed right now."}"#)
        await until("failed") { self.session.phase == .failed("Simulators can\u{2019}t be listed right now.") }
        XCTAssertEqual(session.cover?.action, .tryAgain)
        await until("ended") { self.session.hasEnded }
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim())}"#)
        session.tryAgain()
        await until("live again") { self.session.phase == .live }
        // Once it has begun, an error is about something the person did, and the stream goes on.
        machine.push("sim_attach", state(driver: "human"))
        await until("begun") { self.session.isHumanDriving }
        machine.push("sim_attach", #"{"type":"error","code":"SIM_FAILED","message":"It would not turn."}"#)
        await until("told") { self.session.notice == .text("It would not turn.") }
        XCTAssertEqual(session.phase, .live)
    }

    func testGivenNoSimulatorOneShouldBeChosenTurnedOnAndShown() async {
        open(nil)
        XCTAssertEqual(session.phase, .choosing)
        machine.next("sim", #"{"type":"sim_list","sims":[\#(sim("S2", power: "off"))],"support":[{"platform":"ios","available":true}]}"#)
        await session.refreshList()
        guard let off = session.list?.sims.first else { return XCTFail("no list") }
        machine.next("sim", #"{"type":"sim","sim":\#(sim("S2", power: "booting"))}"#)
        machine.next("sim_attach", #"{"type":"sim_attached","sim":\#(sim("S2", power: "booting"))}"#)
        await session.choose(off)
        await until("live") { self.session.phase == .live }
        XCTAssertEqual(sent("open").first?["sim"] as? String, "S2")
        XCTAssertEqual(sent("open").first?["wait"] as? Bool, false)
        XCTAssertEqual(machine.requests("sim_attach").first?["sim_id"] as? String, "S2")
        XCTAssertEqual(chosen.first, "S2 iPhone 17")
        XCTAssertEqual(session.cover?.isWorking, true)
    }

    func testGivenItCannotBeTurnedOnTheListShouldStayAndSayWhy() async {
        open(nil)
        machine.next("sim", #"{"type":"sim_list","sims":[\#(sim("S2", power: "off"))],"support":[]}"#)
        await session.refreshList()
        machine.fail("sim", "Not enough memory.", code: "SIM_FAILED")
        if let off = session.list?.sims.first { await session.choose(off) }
        XCTAssertEqual(session.phase, .choosing)
        XCTAssertEqual(session.notice, .text("Not enough memory."))
        XCTAssertTrue(chosen.isEmpty)
    }

    func testGivenTooMuchTextToPasteItShouldSaySoAndSendNothing() async {
        await attach()
        session.paste(String(repeating: "x", count: PhoneBrowserPaste.maxBytes + 1))
        XCTAssertNotNil(session.notice)
        session.paste("hello")
        await until("typed") { !self.sent("input").isEmpty }
        XCTAssertEqual((sent("input").first?["event"] as? [String: Any])?["text"] as? String, "hello")
        XCTAssertEqual(sent("input").count, 1)
    }
}

/// The simulator and browser canvases are told what to do from inside a SwiftUI update. Showing,
/// changing or dropping the keyboard there lays the window out again within that update, which
/// left SwiftUI going round in circles: hiding the simulator's keyboard hung the app for good.
/// So each has to wait until the update is over.
@MainActor final class ViewerKeyboardTests: XCTestCase {
    private final class CountingCanvas: SimCanvasUIView {
        var reloads = 0
        override func reloadInputViews() {
            reloads += 1
            super.reloadInputViews()
        }
    }

    private var window: UIWindow!

    override func tearDown() async throws {
        window?.isHidden = true
        window = nil
    }

    private func show(_ view: UIView) throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        window = UIWindow(windowScene: scene)
        window.rootViewController = UIViewController()
        window.makeKeyAndVisible()
        view.frame = CGRect(x: 0, y: 0, width: 200, height: 400)
        window.rootViewController?.view.addSubview(view)
    }

    private func until(_ what: String, line: UInt = #line, _ met: () -> Bool) async {
        for _ in 0..<400 {
            if met() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("never \(what)", line: line)
    }

    func testGivenTheSimulatorKeyboardIsShownOrHiddenItShouldChangeAfterTheUpdate() async throws {
        let canvas = CountingCanvas()
        try show(canvas)

        canvas.showsKeyboard = true
        XCTAssertFalse(canvas.isFirstResponder, "taken within the update")
        await until("took the keyboard") { canvas.isFirstResponder && canvas.reloads > 0 }

        let shown = canvas.reloads
        canvas.showsKeyboard = false
        XCTAssertEqual(canvas.reloads, shown, "hidden within the update")
        await until("hid the keyboard") { canvas.reloads > shown }
        XCTAssertNotNil(canvas.inputView, "a hardware keyboard still types, with no keyboard on screen")
    }

    func testGivenDrivingEndsOnASimulatorTheKeyboardShouldGoAfterTheUpdate() async throws {
        let canvas = SimCanvasUIView()
        try show(canvas)
        XCTAssertTrue(canvas.becomeFirstResponder())

        canvas.drives = false
        XCTAssertTrue(canvas.isFirstResponder, "dropped within the update")
        await until("dropped the keyboard") { !canvas.isFirstResponder }
    }

    func testGivenDrivingEndsOnABrowserPageTheKeyboardShouldGoAfterTheUpdate() async throws {
        let canvas = BrowserCanvasUIView()
        try show(canvas)
        XCTAssertTrue(canvas.becomeFirstResponder())

        canvas.drives = false
        XCTAssertTrue(canvas.isFirstResponder, "dropped within the update")
        await until("dropped the keyboard") { !canvas.isFirstResponder }
    }
}

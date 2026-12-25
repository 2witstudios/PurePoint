#if os(macOS)
import AppKit
#endif
import CoreGraphics
import Foundation
import Testing

@testable import PurePoint

/// What a simulator pane sends and reads, and how it turns pictures, fingers and keys into them.
struct SimulatorInputTests {
    private func json(_ value: some Encodable) throws -> NSDictionary {
        try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(value)) as? NSDictionary)
    }

    // MARK: - Wire

    @Test func opsEncodeAsTheDaemonReadsThem() throws {
        let cases: [(SimOp, NSDictionary)] = [
            (.list, ["action": "list"]),
            (.open(sim: "S1"), ["action": "open", "sim": "S1", "wait": false]),
            (.open(sim: nil, platform: .android), ["action": "open", "platform": "android", "wait": false]),
            (.turnOff(simId: "S1"), ["action": "shutdown", "sim_id": "S1"]),
            (.rotate(), ["action": "rotate"]),
            (.rotate(left: true), ["action": "rotate", "left": true]),
            (.pick(simId: "S1", at: CGPoint(x: 0.5, y: 0.25)), ["action": "pick", "sim_id": "S1", "x": 0.5, "y": 0.25]),
            (.openURL("app://a"), ["action": "open_url", "url": "app://a"]),
            (.location(SimPlace(latitude: 51.5, longitude: -0.125)),
             ["action": "location", "at": ["latitude": 51.5, "longitude": -0.125] as NSDictionary]),
            (.location(nil), ["action": "location"]),
            (.textSize(.normal), ["action": "text_size", "size": "default"]),
            (.textSize(.extraLarge), ["action": "text_size", "size": "extra_large"]),
            (.install(path: "/a/B.app"), ["action": "install", "path": "/a/B.app"]),
            (.launch(appId: "a.b"), ["action": "launch", "app_id": "a.b"]),
            (.input(.button(.volumeUp)), ["action": "input", "event": ["kind": "button", "button": "volume_up"] as NSDictionary]),
            (.appearance(.dark), ["action": "appearance", "appearance": "dark"]),
            (.record(on: true), ["action": "record", "on": true]),
            (.control(.agent), ["action": "control", "driver": "agent"]),
            (.resize(width: 600, height: 1300), ["action": "resize", "width": 600, "height": 1300]),
            (.frameAck(seq: 4), ["action": "frame_ack", "seq": 4]),
            (.input(.touch(.begin, CGPoint(x: 0.5, y: 0.25))),
             ["action": "input", "event": ["kind": "touch", "phase": "begin", "x": 0.5, "y": 0.25] as NSDictionary]),
            (.input(.touch(.move, CGPoint(x: 0.25, y: 0.5), second: CGPoint(x: 0.75, y: 0.5))),
             ["action": "input",
              "event": ["kind": "touch", "phase": "move", "x": 0.25, "y": 0.5, "x2": 0.75, "y2": 0.5] as NSDictionary]),
            (.input(.scroll(CGPoint(x: 0.5, y: 0.5), dx: 0, dy: 0.125)),
             ["action": "input", "event": ["kind": "scroll", "x": 0.5, "y": 0.5, "dx": 0, "dy": 0.125] as NSDictionary]),
            (.input(.key(down: true, code: "KeyA")),
             ["action": "input", "event": ["kind": "key", "action": "down", "code": "KeyA"] as NSDictionary]),
            (.input(.text("hé")), ["action": "input", "event": ["kind": "text", "text": "hé"] as NSDictionary]),
            (.input(.button(.appSwitcher)),
             ["action": "input", "event": ["kind": "button", "button": "app_switcher"] as NSDictionary]),
        ]
        for (op, expected) in cases { #expect(try json(op) == expected) }

        #expect(try json(DaemonRequest.simAttach(projectRoot: "/p", simId: "S1"))
            == ["type": "sim_attach", "project_root": "/p", "sim_id": "S1"])
        let request = try json(DaemonRequest.sim(projectRoot: "/p", op: .list))
        #expect(request["type"] as? String == "sim")
        #expect(request["project_root"] as? String == "/p")
    }

    @Test func repliesDecode() throws {
        func parse(_ line: String) -> DaemonResponse { DaemonClient.parse(Data(line.utf8)) }
        guard case .simList(let list) = parse(
            #"{"type":"sim_list","sims":[{"sim_id":"S1","name":"iPhone 17","platform":"ios","kind":"simulator","os_version":"26.3","made_by_purepoint":true,"power":"on","driver":"human","claim":{"agent_id":"ag-1","project_root":"/test"},"viewers":1,"screen":{"width":402.0,"height":874.0,"orientation":"portrait"},"appearance":"light","buttons":["home","app_switcher","lock"]},{"sim_id":"pixel","name":"Pixel 9","platform":"android","kind":"simulator","os_version":"16","power":"shutting_down","driver":"agent","viewers":0,"buttons":[]}],"support":[{"platform":"ios","available":true},{"platform":"android","available":false,"reason":"Needs the SDK."}]}"#)
        else { Issue.record("expected a list"); return }
        #expect(list.sims.map(\.simId) == ["S1", "pixel"])
        #expect(list.sims[0].isHumanDriving && list.sims[0].claim?.agentId == "ag-1")
        #expect(list.sims[0].buttons == [.home, .appSwitcher, .lock])
        #expect(list.sims[0].system == "iOS 26.3" && list.sims[1].system == "Android 16")
        #expect(list.sims[1].power == .shuttingDown && list.sims[1].screen == nil)
        #expect(list.support[1].reason == "Needs the SDK.")

        guard case .simFrame(let frame) = parse(
            #"{"type":"sim_frame","sim_id":"S1","seq":3,"data":"/9j/","width":552,"height":1200,"rotation":90}"#)
        else { Issue.record("expected a frame"); return }
        #expect(frame.seq == 3 && frame.rotation == 90)

        guard case .simPicked(let picked) = parse(
            #"{"type":"sim_picked","element":{"kind":"button","label":"Save","enabled":false,"x":0.25,"y":0.5,"width":0.5,"height":0.125},"path":"/s/1.png"}"#)
        else { Issue.record("expected an element"); return }
        #expect(picked.path == "/s/1.png" && picked.element.label == "Save" && picked.element.value == nil)
        #expect(!picked.element.enabled && picked.element.frame == CGRect(x: 0.25, y: 0.5, width: 0.5, height: 0.125))

        guard case .simApps(let apps) = parse(#"{"type":"sim_apps","sim_id":"S1","apps":[{"app_id":"a.b","name":"B"}]}"#)
        else { Issue.record("expected apps"); return }
        #expect(apps == [SimApp(appId: "a.b", name: "B")])

        guard case .simClosed(let closed) = parse(
            #"{"type":"sim_closed","sim_id":"S1","reason":"in_use","message":"Another project has it."}"#)
        else { Issue.record("expected closed"); return }
        #expect(closed.reason == .inUse && closed.message == "Another project has it.")
    }

    // MARK: - Select Element

    /// What Add to Chat inserts, as every app does it (`docs/reference/fixtures/sim-pick-text.json`).
    @Test func aPickedElementIsToldAsInTheSharedTable() throws {
        struct Table: Decodable {
            struct Case: Decodable {
                let name: String
                let simulator: String
                let element: SimElement
                let path: String?
                let text: String
            }
            let cases: [Case]
        }
        // <repo>/apps/purepoint-macos/purepoint-macosTests/<this file>
        let repository = (0..<4).reduce(URL(fileURLWithPath: #filePath)) { url, _ in url.deletingLastPathComponent() }
        let data = try Data(contentsOf: repository.appendingPathComponent("docs/reference/fixtures/sim-pick-text.json"))
        let cases = try JSONDecoder().decode(Table.self, from: data).cases
        #expect(!cases.isEmpty)
        for one in cases {
            let picked = SimPicked(element: one.element, path: one.path ?? "/not/told.png")
            let text = picked.text(on: one.simulator, withPicture: one.path != nil)
            // Swift calls é and e with an accent equal, so the code points are compared.
            #expect(Array(text.unicodeScalars) == Array(one.text.unicodeScalars), "\(one.name)")
        }
    }

    @Test func theCardShowsTheIdentifierUnlessItIsTheTitle() throws {
        func details(_ texts: String) throws -> String {
            let element = #"{"kind":"text-field","enabled":false,"x":0,"y":0,"width":1,"height":1\#(texts)}"#
            return SimSelectionView.details(try JSONDecoder().decode(SimElement.self, from: Data(element.utf8)))
        }
        #expect(try details(#","label":"Email","identifier":"login\nemail""#) == "Text field, disabled \u{00B7} login email")
        #expect(try details(#","identifier":"login""#) == "Text field, disabled")
        #expect(try details(#","label":"Email""#) == "Text field, disabled")
    }

    @Test func addingToADraftLosesNothingTypedThere() {
        #expect(SimPicked.draft("", adding: "it") == "it\n")
        #expect(SimPicked.draft("Look at", adding: "it") == "Look at\nit\n")
        #expect(SimPicked.draft("Look at\n", adding: "it") == "Look at\nit\n")
    }

    @Test func theChatUsedLastTakesAnElementElseOneOnScreen() {
        let day = Date(timeIntervalSince1970: 0)
        func chat(_ used: [String: Date], shown: Set<String> = []) -> String? {
            SimPicked.chat(of: ["a", "b", "c"], usedAt: { used[$0] }, isShown: shown.contains)
        }
        #expect(chat(["a": day, "c": day.addingTimeInterval(1)], shown: ["b"]) == "c")
        #expect(chat([:], shown: ["b"]) == "b")
        #expect(chat([:]) == "a")
        #expect(SimPicked.chat(of: [String](), usedAt: { _ in day }, isShown: { _ in true }) == nil)
    }

    @Test func anOutlineSitsAroundItsElementAndStaysOnThePicture() {
        let picture = CGRect(x: 10, y: 20, width: 100, height: 200)
        #expect(SimSelectionView.outline(CGRect(x: 0.5, y: 0.5, width: 0.2, height: 0.1), in: picture)
            == CGRect(x: 58, y: 118, width: 24, height: 24))
        #expect(SimSelectionView.outline(CGRect(x: 0, y: 0, width: 1, height: 1), in: picture) == picture)
        #expect(SimSelectionView.outline(CGRect(x: 2, y: 2, width: 1, height: 1), in: picture) == .zero)
    }

    #if os(macOS)
    @MainActor @Test func whileSelectingAClickPicksAndNothingIsSent() throws {
        let view = SimCanvasNSView(frame: NSRect(x: 0, y: 0, width: 100, height: 200))
        view.image = CGContext(
            data: nil, width: 1, height: 2, bitsPerComponent: 8, bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)?.makeImage()
        var sent: [SimInputEvent] = [], points: [CGPoint] = [], cancelled = 0
        view.onInput = { sent.append($0) }
        view.onSelect = { points.append($0) }
        view.onCancel = { cancelled += 1 }
        view.selects = true
        func mouse(_ kind: NSEvent.EventType) throws -> NSEvent {
            try #require(NSEvent.mouseEvent(
                with: kind, location: NSPoint(x: 50, y: 150), modifierFlags: [], timestamp: 0, windowNumber: 0,
                context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        let window = NSWindow(contentRect: view.frame, styleMask: [], backing: .buffered, defer: true)
        window.contentView = view
        view.mouseDown(with: try mouse(.leftMouseDown))
        view.mouseDragged(with: try mouse(.leftMouseDragged))
        view.mouseUp(with: try mouse(.leftMouseUp))
        #expect(points == [CGPoint(x: 0.5, y: 0.25)])
        func key(_ code: UInt16, _ text: String) throws -> NSEvent {
            try #require(NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code))
        }
        view.keyDown(with: try key(0, "a"))
        view.keyDown(with: try key(53, "\u{1B}"))
        #expect(sent.isEmpty && cancelled == 1)
    }
    #endif

    // MARK: - What a person types

    @Test func aLinkWithoutASchemeIsAWebPage() {
        let links = [
            "example.com/a": "https://example.com/a", "https://a.b": "https://a.b", "myapp://open?x=1": "myapp://open?x=1",
            " myapp:item/3 ": "myapp:item/3", "tel:5551234": "tel:5551234", "mailto:a@b.c": "mailto:a@b.c",
            "localhost:3000/x": "http://localhost:3000/x", "127.0.0.1:8080": "http://127.0.0.1:8080",
            "example.com:8443": "https://example.com:8443",
        ]
        for (typed, link) in links { #expect(SimEntry.link(typed) == link) }
        #expect(SimEntry.link("  ") == nil)
    }

    @Test func aLocationIsLatitudeThenLongitude() {
        let place = SimPlace(latitude: 51.5, longitude: -0.12)
        #expect(SimEntry.location("51.5, -0.12") == place && SimEntry.location(" 51.5 -0.12 ") == place)
        for wrong in ["", "51.5", "91, 0", "0, 181", "a, b", "1, 2, 3", "nan, 0"] { #expect(SimEntry.location(wrong) == nil) }
    }

    @Test func onlyAppFilesInstall() {
        let files = ["a/B.app", "B.ipa", "b.APK", "b.zip", "app"].map { URL(fileURLWithPath: "/\($0)") }
        #expect(files.map(SimEntry.isApp) == [true, true, true, false, false])
    }

    // MARK: - Apple's shortcuts

    @Test func appleSimulatorsShortcutsAreTheSimulators() {
        func press(_ code: String, _ text: String = "", shift: Bool = false, option: Bool = false) -> SimShortcut? {
            SimKeyPress(code: code, characters: text, shift: shift, option: option, command: true).simShortcut
        }
        #expect(press("KeyH", "h", shift: true) == .home && press("KeyH", "h") == nil)
        #expect(press("KeyL", "l") == .lock && press("KeyL", "l", shift: true) == nil)
        #expect(press("KeyS", "s") == .screenshot && press("KeyR", "r") == .record)
        #expect(press("ArrowLeft") == .rotateLeft && press("ArrowRight") == .rotateRight)
        #expect(press("ArrowLeft", option: true) == nil, "PurePoint moves between panes with these")
        #expect(press("KeyC", "c") == nil && press("KeyW", "w") == nil && press("KeyT", "t") == nil)
        #expect(SimKeyPress(code: "KeyS", characters: "s").simShortcut == nil)
    }

    @Test func waitingOpsJoinOnlyWhereNothingIsLost() {
        func at(_ x: Double) -> CGPoint { CGPoint(x: x, y: 0.5) }
        let move = SimOp.input(.touch(.move, at(0.2)))
        #expect(SimOp.input(.touch(.move, at(0.3))).joined(to: move) == .input(.touch(.move, at(0.3))))
        #expect(SimOp.input(.touch(.end, at(0.3))).joined(to: move) == nil)
        #expect(SimOp.input(.touch(.move, at(0.3), second: at(0.7))).joined(to: move) == nil)
        #expect(SimOp.input(.scroll(at(0.3), dx: 0.25, dy: 0.5)).joined(to: .input(.scroll(at(0.2), dx: 0.25, dy: -0.25)))
            == .input(.scroll(at(0.3), dx: 0.5, dy: 0.25)))
        #expect(SimOp.resize(width: 2, height: 2).joined(to: .resize(width: 1, height: 1)) == .resize(width: 2, height: 2))
        #expect(SimOp.input(.key(down: true, code: "KeyA")).joined(to: .input(.key(down: true, code: "KeyA"))) == nil)
        #expect(SimOp.frameAck(seq: 2).joined(to: .frameAck(seq: 1)) == nil)
    }

    // MARK: - Where the picture is

    @Test func aLetterboxedScreenMapsPointsOnThePictureOnly() throws {
        // A tall screen in a wide pane has empty sides.
        let picture = SimGeometry.fit(CGSize(width: 400, height: 800), in: CGRect(x: 0, y: 0, width: 1000, height: 400))
        #expect(picture == CGRect(x: 400, y: 0, width: 200, height: 400))
        #expect(SimGeometry.fraction(CGPoint(x: 500, y: 100), in: picture) == CGPoint(x: 0.5, y: 0.25))
        #expect(SimGeometry.fraction(CGPoint(x: 399, y: 100), in: picture) == nil)
        #expect(SimGeometry.clamped(CGPoint(x: 0, y: 900), in: picture) == CGPoint(x: 0, y: 1))

        // Turned on its side in the same pane, it is wider and touches the same edges.
        let turned = SimGeometry.fit(CGSize(width: 800, height: 400), in: CGRect(x: 0, y: 0, width: 1000, height: 400))
        #expect(turned == CGRect(x: 100, y: 0, width: 800, height: 400))
        #expect(SimGeometry.fraction(CGPoint(x: 100, y: 0), in: turned) == .zero)

        #expect(SimGeometry.fit(.zero, in: picture) == .zero)
        #expect(SimGeometry.clamped(.zero, in: .zero) == nil)
        let pixels = try #require(SimGeometry.pixels(CGSize(width: 400, height: 800), in: CGRect(x: 0, y: 0, width: 1000, height: 400), scale: 2))
        #expect(pixels == (400, 800))
        #expect(SimGeometry.pixels(CGSize(width: 400, height: 800), in: .zero, scale: 2) == nil)
    }

    /// A 3 by 2 picture with one marked corner pixel, turned each way.
    @Test func framesTurnClockwise() throws {
        let marked = try picture(width: 3, height: 2, markX: 0, markY: 0)
        #expect(try mark(in: #require(ViewerFrame.turn(marked, by: 90))) == [2, 3, 1, 0])
        #expect(try mark(in: #require(ViewerFrame.turn(marked, by: 180))) == [3, 2, 2, 1])
        #expect(try mark(in: #require(ViewerFrame.turn(marked, by: 270))) == [2, 3, 0, 2])
        #expect(try mark(in: #require(ViewerFrame.turn(marked, by: 0))) == [3, 2, 0, 0])
        #expect(ViewerFrame.decode("not a picture") == nil)
    }

    private func picture(width: Int, height: Int, markX: Int, markY: Int) throws -> CGImage {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        bytes[(markY * width + markX) * 4] = 255
        let provider = try #require(CGDataProvider(data: Data(bytes) as CFData))
        return try #require(CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent))
    }

    /// The size, and where the marked (red) pixel is, counted from the top left.
    private func mark(in image: CGImage) throws -> [Int] {
        var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
        try bytes.withUnsafeMutableBytes { buffer in
            let context = try #require(CGContext(
                data: buffer.baseAddress, width: image.width, height: image.height, bitsPerComponent: 8,
                bytesPerRow: image.width * 4, space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
            context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        }
        let index = try #require((0..<(image.width * image.height)).first { bytes[$0 * 4] > 128 })
        return [image.width, image.height, index % image.width, index / image.width]
    }

    // MARK: - Fingers

    private let a = CGPoint(x: 0.25, y: 0.25), b = CGPoint(x: 0.75, y: 0.75), c = CGPoint(x: 0.5, y: 0.5)

    @Test func aQuickTapIsWholeAndAHeldFingerBeginsAfterTheWait() {
        var tap = SimTouchTracker()
        #expect(tap.began(1, at: a) == [] && tap.isWaiting)
        #expect(tap.ended(1, at: a) == [.touch(.begin, a), .touch(.end, a)])
        #expect(!tap.isWaiting)

        var held = SimTouchTracker()
        _ = held.began(1, at: a)
        #expect(held.flush() == [.touch(.begin, a)] && held.flush() == [])
        #expect(held.moved([1: b]) == [.touch(.move, b)])
        #expect(held.ended(1, at: b) == [.touch(.end, b)])
    }

    @Test func aDragBeginsWhereTheFingerLandedAndTremorIsNotADrag() {
        var tracker = SimTouchTracker()
        _ = tracker.began(1, at: a)
        #expect(tracker.moved([1: CGPoint(x: 0.255, y: 0.25)]) == [])
        #expect(tracker.moved([1: c]) == [.touch(.begin, a), .touch(.move, c)])
    }

    @Test func twoFingersPinchAndTheLastOneLiftingAddsNoTap() {
        var tracker = SimTouchTracker()
        _ = tracker.began(1, at: a)
        #expect(tracker.began(2, at: b) == [.touch(.begin, a, second: b)])
        #expect(tracker.moved([2: c]) == [.touch(.move, a, second: c)])
        #expect(tracker.ended(1, at: a) == [.touch(.end, a, second: c)])
        #expect(tracker.moved([2: b]) == [] && tracker.ended(2, at: b) == [] && tracker.flush() == [])
        _ = tracker.began(3, at: c)
        #expect(tracker.ended(3, at: c) == [.touch(.begin, c), .touch(.end, c)])
    }

    @Test func aLateSecondFingerEndsTheFirstGestureBeforeItsOwn() {
        var tracker = SimTouchTracker()
        _ = tracker.began(1, at: a)
        _ = tracker.flush()
        #expect(tracker.began(2, at: b) == [.touch(.end, a), .touch(.begin, a, second: b)])
        #expect(tracker.cancelled() == [.touch(.end, a, second: b)])
        #expect(tracker.cancelled() == [])
    }

    // MARK: - Keys

    @Test func keysGoByPlaceWhenThisLayoutAgreesAndAsTextOtherwise() {
        func down(_ code: String) -> SimInputEvent { .key(down: true, code: code) }
        func up(_ code: String) -> SimInputEvent { .key(down: false, code: code) }
        #expect(SimKeyPress(code: "KeyA", characters: "a").events(on: .ios) == [down("KeyA"), up("KeyA")])
        #expect(SimKeyPress(code: "KeyA", characters: "A", shift: true).events(on: .ios)
            == [down("ShiftLeft"), down("KeyA"), up("KeyA"), up("ShiftLeft")])
        // A French keyboard types "a" with the key a US one types "q" with; Option types "å".
        #expect(SimKeyPress(code: "KeyQ", characters: "a").events(on: .ios) == [.text("a")])
        #expect(SimKeyPress(code: "KeyA", characters: "å", option: true).events(on: .ios) == [.text("å")])
        // Return, and arrows, which AppKit reports as private-use characters.
        #expect(SimKeyPress(code: "Enter", characters: "\r").events(on: .ios) == [down("Enter"), up("Enter")])
        #expect(SimKeyPress(code: "ArrowUp", characters: "\u{F700}").events(on: .ios) == [down("ArrowUp"), up("ArrowUp")])
        #expect(SimKeyPress(code: nil, characters: "\u{F704}").events(on: .ios) == [])
        // Command on an iPhone is Control on Android.
        let copy = SimKeyPress(code: "KeyC", characters: "c", command: true)
        #expect(copy.events(on: .ios) == [down("MetaLeft"), down("KeyC"), up("KeyC"), up("MetaLeft")])
        #expect(copy.events(on: .android) == [down("ControlLeft"), down("KeyC"), up("KeyC"), up("ControlLeft")])
    }

    @Test func anAccentWaitingForItsLetterTypesNothingAndOtherShortcutsAreNotTheSimulators() {
        // ^ on a German keyboard, and Option-E on a US one.
        #expect(SimKeyPress(code: "Backquote").events(on: .ios) == [])
        #expect(SimKeyPress(code: "KeyE", option: true).events(on: .ios) == [])
        #expect(!SimKeyPress(code: "ArrowUp").isDead)
        #expect(!SimKeyPress(code: "KeyE", control: true).isDead)
        #expect(SimKeyPress(code: "KeyJ", characters: "j", command: true).isAppShortcut)
        #expect(!SimKeyPress(code: "KeyC", characters: "c", command: true).isAppShortcut)
        #expect(!SimKeyPress(code: "KeyJ", characters: "j").isAppShortcut)
    }

    @Test func shortcutsGoByTheLetterTypedAndNotByWhereItsKeyIs() {
        func sent(_ code: String, _ typed: String, shift: Bool = false) -> [SimInputEvent]? {
            let press = SimKeyPress(code: code, characters: typed, shift: shift, command: true)
            return press.isAppShortcut ? nil : press.events(on: .ios)
        }
        func chord(_ code: String) -> [SimInputEvent] {
            [.key(down: true, code: "MetaLeft"), .key(down: true, code: code),
                .key(down: false, code: code), .key(down: false, code: "MetaLeft")]
        }
        // French: Q and A, and W and Z, have each other's places. Quit and Close are the app's.
        #expect(sent("KeyA", "q") == nil && sent("KeyZ", "w") == nil)
        #expect(sent("KeyQ", "a") == chord("KeyA") && sent("KeyW", "z") == chord("KeyZ"))
        // Dvorak: Z is where a US keyboard has a slash, and a semicolon where that has Z.
        #expect(sent("Slash", "z") == chord("KeyZ") && sent("KeyZ", ";") == nil)
        // Caps Lock, and Redo.
        #expect(sent("KeyC", "C") == chord("KeyC"))
        #expect(sent("KeyW", "Z", shift: true) == [
            .key(down: true, code: "MetaLeft"), .key(down: true, code: "ShiftLeft"), .key(down: true, code: "KeyZ"),
            .key(down: false, code: "KeyZ"), .key(down: false, code: "ShiftLeft"), .key(down: false, code: "MetaLeft"),
        ])
        // Russian types no Latin letter: by place.
        #expect(sent("KeyC", "\u{441}") == chord("KeyC") && sent("KeyQ", "\u{439}") == nil)
        #expect(SimKeyPress(code: "KeyV", characters: "\u{43C}", command: true).isPaste)
        #expect(SimKeyPress(code: "Period", characters: "v", command: true).isPaste)
        #expect(!SimKeyPress(code: "KeyV", characters: "k", command: true).isPaste)
        // With Option or Control it is another shortcut.
        #expect(SimKeyPress(code: "KeyA", characters: "\u{E5}", option: true, command: true).isAppShortcut)
        #expect(SimKeyPress(code: "KeyA", characters: "\u{1}", control: true, command: true).isAppShortcut)
    }

    #if os(macOS)
    @MainActor @Test func aFrenchKeyboardsQuitIsLeftToTheAppAndItsSelectAllIsSent() throws {
        let window = NSWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        let view = SimCanvasNSView(frame: .zero)
        window.contentView = view
        #expect(window.makeFirstResponder(view))
        var sent: [SimInputEvent] = []
        view.onInput = { sent.append($0) }
        func press(_ key: UInt16, _ text: String) throws -> Bool {
            let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
                windowNumber: window.windowNumber, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: key)
            return view.performKeyEquivalent(with: try #require(event))
        }
        #expect(try !press(0, "q") && !press(6, "w"))
        #expect(sent == [])
        #expect(try press(12, "a"))
        #expect(sent.contains(.key(down: true, code: "KeyA")) && sent.count == 4)
    }

    @MainActor @Test func composedTextIsSentOnceItIsFinished() {
        let view = SimCanvasNSView(frame: .zero)
        var sent: [SimInputEvent] = []
        view.onInput = { sent.append($0) }
        let anywhere = NSRange(location: NSNotFound, length: 0)
        view.setMarkedText("^", selectedRange: anywhere, replacementRange: anywhere)
        #expect(view.hasMarkedText())
        #expect(sent == [])
        view.insertText("ê", replacementRange: anywhere)
        #expect(!view.hasMarkedText())
        #expect(sent == [.text("ê")])
        view.drives = false
        view.insertText("x", replacementRange: anywhere)
        #expect(sent.count == 1, "a person who only watches types nothing")
    }

    @MainActor @Test func aShortcutTheAppDoesNotHaveIsNotSent() throws {
        let view = SimCanvasNSView(frame: .zero)
        var sent: [SimInputEvent] = []
        view.onInput = { sent.append($0) }
        func press(_ key: UInt16, _ text: String, _ flags: NSEvent.ModifierFlags) throws {
            let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: key)
            view.keyDown(with: try #require(event))
        }
        try press(38, "j", .command)
        #expect(sent == [])
        try press(38, "j", [])
        #expect(sent == [.key(down: true, code: "KeyJ"), .key(down: false, code: "KeyJ")])
    }
    #endif

    @Test func bothKeyboardsNameTheSameKeys() {
        #expect(SimKeyPress.code(macKey: 0) == "KeyA" && SimKeyPress.code(hidUsage: 0x04) == "KeyA")
        #expect(SimKeyPress.code(macKey: 6) == "KeyZ" && SimKeyPress.code(hidUsage: 0x1D) == "KeyZ")
        #expect(SimKeyPress.code(macKey: 18) == "Digit1" && SimKeyPress.code(hidUsage: 0x1E) == "Digit1")
        #expect(SimKeyPress.code(macKey: 29) == "Digit0" && SimKeyPress.code(hidUsage: 0x27) == "Digit0")
        #expect(SimKeyPress.code(macKey: 51) == "Backspace" && SimKeyPress.code(hidUsage: 0x2A) == "Backspace")
        #expect(SimKeyPress.code(macKey: 126) == "ArrowUp" && SimKeyPress.code(hidUsage: 0x52) == "ArrowUp")
        #expect(SimKeyPress.code(macKey: 999) == nil && SimKeyPress.code(hidUsage: 0xE0) == nil)
    }
}

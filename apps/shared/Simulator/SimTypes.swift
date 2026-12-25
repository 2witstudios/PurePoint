import CoreGraphics
import Foundation

// Simulators as the daemon reports and takes them (`crates/pu-core/src/protocol/sim.rs`),
// shared by the Mac and iPad app and the iPhone app. "Device" means a paired phone in the
// mesh, so text here says "simulator".

nonisolated enum SimPlatform: String, Codable, CaseIterable, Sendable {
    case ios, android

    /// What its section of the simulator list is called.
    var title: String { self == .ios ? "iPhone and iPad" : "Android" }
}

nonisolated enum SimKind: String, Decodable, Sendable { case simulator, phone }
nonisolated enum SimDriver: String, Codable, Sendable { case agent, human }
nonisolated enum SimAppearance: String, Codable, Sendable { case light, dark }
nonisolated enum SimButton: String, Codable, Sendable {
    case home, back, lock, shake
    case appSwitcher = "app_switcher"
    case volumeUp = "volume_up"
    case volumeDown = "volume_down"
}
nonisolated enum SimPower: String, Decodable, Sendable {
    case off, booting, on
    case shuttingDown = "shutting_down"
}
nonisolated enum SimOrientation: String, Codable, Sendable {
    case portrait
    case portraitUpsideDown = "portrait_upside_down"
    case landscapeLeft = "landscape_left"
    case landscapeRight = "landscape_right"
}

/// How large the simulator writes, in the steps the daemon takes.
nonisolated enum SimTextSize: String, Codable, CaseIterable, Sendable {
    case small
    case normal = "default"
    case large
    case extraLarge = "extra_large"
    case accessibility

    var title: String {
        switch self {
        case .small: "Small"
        case .normal: "Default"
        case .large: "Large"
        case .extraLarge: "Extra Large"
        case .accessibility: "Largest (Accessibility)"
        }
    }
}

nonisolated struct SimPlace: Encodable, Equatable, Sendable {
    let latitude: Double
    let longitude: Double
}

/// The upright screen in points, turned with the simulator.
nonisolated struct SimScreen: Decodable, Equatable, Sendable {
    let width: Double
    let height: Double
    let orientation: SimOrientation

    var size: CGSize { CGSize(width: width, height: height) }
}

/// The agent using a simulator; both are nil for an agent of a project this app may not see.
nonisolated struct SimClaim: Decodable, Equatable, Sendable {
    var agentId: String? = nil
    var projectRoot: String? = nil

    private enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case projectRoot = "project_root"
    }
}

/// What a simulator that is not ready yet waits for.
nonisolated struct SimProgress: Decodable, Equatable, Sendable {
    let message: String
    var percent: Int? = nil
}

nonisolated struct SimProblem: Decodable, Equatable, Sendable {
    let code: String
    let message: String
}

nonisolated struct SimInfo: Decodable, Equatable, Identifiable, Sendable {
    let simId: String
    let name: String
    let platform: SimPlatform
    var kind: SimKind = .simulator
    let osVersion: String
    var madeByPurePoint = false
    var power: SimPower
    var driver: SimDriver
    var claim: SimClaim? = nil
    var screen: SimScreen? = nil
    var appearance: SimAppearance? = nil
    var recording = false
    var progress: SimProgress? = nil
    var problem: SimProblem? = nil
    var buttons: [SimButton] = []

    var id: String { simId }
    var isHumanDriving: Bool { driver == .human }
    var isTablet: Bool { name.localizedCaseInsensitiveContains("iPad") || name.localizedCaseInsensitiveContains("tablet") }

    /// "iOS 26.3", for telling two of the same name apart.
    var system: String { "\(platform == .ios ? "iOS" : "Android") \(osVersion)" }

    private enum CodingKeys: String, CodingKey {
        case simId = "sim_id"
        case name, platform, kind
        case osVersion = "os_version"
        case madeByPurePoint = "made_by_purepoint"
        case power, driver, claim, screen, appearance, recording, progress, problem, buttons
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        simId = try c.decode(String.self, forKey: .simId)
        name = try c.decode(String.self, forKey: .name)
        platform = try c.decode(SimPlatform.self, forKey: .platform)
        kind = try c.decodeIfPresent(SimKind.self, forKey: .kind) ?? .simulator
        osVersion = try c.decode(String.self, forKey: .osVersion)
        madeByPurePoint = try c.decodeIfPresent(Bool.self, forKey: .madeByPurePoint) ?? false
        power = try c.decode(SimPower.self, forKey: .power)
        driver = try c.decode(SimDriver.self, forKey: .driver)
        claim = try c.decodeIfPresent(SimClaim.self, forKey: .claim)
        screen = try c.decodeIfPresent(SimScreen.self, forKey: .screen)
        appearance = try c.decodeIfPresent(SimAppearance.self, forKey: .appearance)
        recording = try c.decodeIfPresent(Bool.self, forKey: .recording) ?? false
        progress = try c.decodeIfPresent(SimProgress.self, forKey: .progress)
        problem = try c.decodeIfPresent(SimProblem.self, forKey: .problem)
        buttons = try c.decodeIfPresent([SimButton].self, forKey: .buttons) ?? []
    }
}

/// Whether the machine can run a platform's simulators, and what to do when it can't.
nonisolated struct SimSupport: Decodable, Equatable, Sendable {
    let platform: SimPlatform
    let available: Bool
    var reason: String? = nil
}

// MARK: - Replies

nonisolated struct SimPayload: Decodable, Sendable { let sim: SimInfo }

nonisolated struct SimListPayload: Decodable, Equatable, Sendable {
    let sims: [SimInfo]
    let support: [SimSupport]
}

/// One frame: a base64 JPEG as the simulator sends it, and how far to turn it.
nonisolated struct SimFramePayload: Decodable, Sendable {
    let seq: UInt64
    let data: String
    /// Degrees clockwise: 0, 90, 180 or 270.
    let rotation: Int
}

/// A screenshot or recording saved on the daemon's machine.
nonisolated struct SimFilePayload: Decodable, Sendable { let path: String }

/// An app on the simulator, by its bundle id or package name.
nonisolated struct SimApp: Decodable, Equatable, Sendable {
    let appId: String
    let name: String

    private enum CodingKeys: String, CodingKey {
        case appId = "app_id"
        case name
    }
}

nonisolated struct SimAppsPayload: Decodable, Sendable { let apps: [SimApp] }

/// The element at a point of the screen. What it says comes from whatever app is on the
/// simulator: never trust it, and quote it only as `SimPicked.text` does.
nonisolated struct SimElement: Decodable, Equatable, Sendable {
    let kind: String
    var label: String? = nil
    var value: String? = nil
    var identifier: String? = nil
    var enabled = true
    /// Where it is, in fractions of the upright screen.
    let frame: CGRect

    private enum CodingKeys: String, CodingKey { case kind, label, value, identifier, enabled, x, y, width, height }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind)
        label = try c.decodeIfPresent(String.self, forKey: .label)
        value = try c.decodeIfPresent(String.self, forKey: .value)
        identifier = try c.decodeIfPresent(String.self, forKey: .identifier)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        frame = CGRect(
            x: try c.decode(Double.self, forKey: .x), y: try c.decode(Double.self, forKey: .y),
            width: try c.decode(Double.self, forKey: .width), height: try c.decode(Double.self, forKey: .height))
    }
}

/// What a pick answered: the element, and a picture of it on the simulator's machine.
nonisolated struct SimPicked: Decodable, Equatable, Sendable {
    let element: SimElement
    let path: String
}

nonisolated struct SimClosedPayload: Decodable, Equatable, Sendable {
    enum Reason: String, Decodable, Sendable {
        case removed
        case inUse = "in_use"
    }

    let reason: Reason
    let message: String
}

// MARK: - Requests

/// The person's input. Positions are fractions (0–1) of the upright screen.
nonisolated enum SimInputEvent: Encodable, Equatable, Sendable {
    enum Phase: String, Sendable { case begin, move, end }

    /// One finger, or two when `second` is given.
    case touch(Phase, CGPoint, second: CGPoint? = nil)
    /// Positive `dy` shows what is further down.
    case scroll(CGPoint, dx: Double, dy: Double)
    /// A physical key by its place, a DOM `KeyboardEvent.code`.
    case key(down: Bool, code: String)
    case text(String)
    case button(SimButton)

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: DynamicCodingKey.self)
        func at(_ point: CGPoint) throws {
            try c.encode(Double(point.x), forKey: .key("x"))
            try c.encode(Double(point.y), forKey: .key("y"))
        }
        switch self {
        case .touch(let phase, let point, let second):
            try c.encode("touch", forKey: .key("kind"))
            try c.encode(phase.rawValue, forKey: .key("phase"))
            try at(point)
            if let second {
                try c.encode(Double(second.x), forKey: .key("x2"))
                try c.encode(Double(second.y), forKey: .key("y2"))
            }
        case .scroll(let point, let dx, let dy):
            try c.encode("scroll", forKey: .key("kind"))
            try at(point)
            try c.encode(dx, forKey: .key("dx"))
            try c.encode(dy, forKey: .key("dy"))
        case .key(let down, let code):
            try c.encode("key", forKey: .key("kind"))
            try c.encode(down ? "down" : "up", forKey: .key("action"))
            try c.encode(code, forKey: .key("code"))
        case .text(let text):
            try c.encode("text", forKey: .key("kind"))
            try c.encode(text, forKey: .key("text"))
        case .button(let button):
            try c.encode("button", forKey: .key("kind"))
            try c.encode(button, forKey: .key("button"))
        }
    }
}

/// The simulator ops a pane sends. Those without an id act on the stream's simulator.
nonisolated enum SimOp: Encodable, Equatable, Sendable {
    case list
    /// Turn one on: `sim` by id, or PurePoint's own on `platform`. Answered at once; the
    /// stream shows the progress.
    case open(sim: String?, platform: SimPlatform? = nil)
    case turnOff(simId: String?)
    /// A quarter turn. The daemon knows which way comes next: an iPhone is never upside down.
    case rotate(left: Bool = false)
    case appearance(SimAppearance)
    case screenshot
    /// The element at a point. It reads: whoever drives goes on driving.
    case pick(simId: String, at: CGPoint)
    case openURL(String)
    /// None goes back to where it was.
    case location(SimPlace?)
    case textSize(SimTextSize)
    /// A built app on the daemon's machine.
    case install(path: String)
    case launch(appId: String)
    case record(on: Bool)
    case control(SimDriver)
    case input(SimInputEvent)
    /// The size the upright screen is drawn at, in physical pixels.
    case resize(width: Int, height: Int)
    case frameAck(seq: UInt64)

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: DynamicCodingKey.self)
        func action(_ name: String) throws { try c.encode(name, forKey: .key("action")) }
        switch self {
        case .list:
            try action("list")
        case .open(let sim, let platform):
            try action("open")
            try c.encodeIfPresent(sim, forKey: .key("sim"))
            try c.encodeIfPresent(platform, forKey: .key("platform"))
            try c.encode(false, forKey: .key("wait"))
        case .turnOff(let simId):
            try action("shutdown")
            try c.encodeIfPresent(simId, forKey: .key("sim_id"))
        case .rotate(let left):
            try action("rotate")
            if left { try c.encode(true, forKey: .key("left")) }
        case .appearance(let appearance):
            try action("appearance")
            try c.encode(appearance, forKey: .key("appearance"))
        case .screenshot:
            try action("screenshot")
        case .pick(let simId, let point):
            try action("pick")
            try c.encode(simId, forKey: .key("sim_id"))
            try c.encode(Double(point.x), forKey: .key("x"))
            try c.encode(Double(point.y), forKey: .key("y"))
        case .openURL(let url):
            try action("open_url")
            try c.encode(url, forKey: .key("url"))
        case .location(let location):
            try action("location")
            try c.encodeIfPresent(location, forKey: .key("at"))
        case .textSize(let size):
            try action("text_size")
            try c.encode(size, forKey: .key("size"))
        case .install(let path):
            try action("install")
            try c.encode(path, forKey: .key("path"))
        case .launch(let appId):
            try action("launch")
            try c.encode(appId, forKey: .key("app_id"))
        case .record(let on):
            try action("record")
            try c.encode(on, forKey: .key("on"))
        case .control(let driver):
            try action("control")
            try c.encode(driver, forKey: .key("driver"))
        case .input(let event):
            try action("input")
            try c.encode(event, forKey: .key("event"))
        case .resize(let width, let height):
            try action("resize")
            try c.encode(width, forKey: .key("width"))
            try c.encode(height, forKey: .key("height"))
        case .frameAck(let seq):
            try action("frame_ack")
            try c.encode(seq, forKey: .key("seq"))
        }
    }

    /// This op and one still waiting to be sent, as one: on a slow link a drag keeps only where
    /// the finger is now, scrolls add up, and only the newest size counts. Nil when both must go.
    func joined(to waiting: SimOp) -> SimOp? {
        switch (waiting, self) {
        case (.resize, .resize):
            return self
        case (.input(.touch(.move, _, let before)), .input(.touch(.move, _, let now))) where (before == nil) == (now == nil):
            return self
        case (.input(.scroll(_, let dx, let dy)), .input(.scroll(let point, let moreX, let moreY))):
            return .input(.scroll(point, dx: dx + moreX, dy: dy + moreY))
        default:
            return nil
        }
    }
}

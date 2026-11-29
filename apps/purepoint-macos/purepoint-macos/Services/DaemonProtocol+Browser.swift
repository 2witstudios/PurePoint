import Foundation

// Browser wire types (protocol 15): `crates/pu-core/src/protocol/browser.rs`.
// The project's headless browser runs on the daemon's machine; a browser pane
// watches one tab over a `browser_attach` stream and drives it with ops.

/// One tab as the daemon reports it.
nonisolated struct BrowserTabInfo: Decodable, Equatable, Sendable {
    let tabId: String
    let url: String
    let title: String
    let loading: Bool
    /// `agent` or `human`.
    let driver: String
    let canGoBack: Bool
    let canGoForward: Bool
    /// The page viewport in CSS pixels.
    let width: Int
    let height: Int

    var isHumanDriving: Bool { driver == "human" }

    enum CodingKeys: String, CodingKey {
        case tabId = "tab_id"
        case url, title, loading, driver
        case canGoBack = "can_go_back"
        case canGoForward = "can_go_forward"
        case width, height
    }
}

nonisolated struct BrowserTabPayload: Decodable {
    let tab: BrowserTabInfo
}

/// One screencast frame: a base64 JPEG and the CSS viewport it shows.
nonisolated struct BrowserFramePayload: Decodable, Sendable {
    let tabId: String
    let seq: UInt64
    let data: String
    let width: Double
    let height: Double

    enum CodingKeys: String, CodingKey {
        case tabId = "tab_id"
        case seq, data, width, height
    }
}

nonisolated struct BrowserTabIdPayload: Decodable {
    let tabId: String

    enum CodingKeys: String, CodingKey {
        case tabId = "tab_id"
    }
}

nonisolated struct BrowserEvalPayload: Decodable {
    let value: BrowserJSONValue?
}

/// Just enough of a JSON value to read an eval result as text.
nonisolated enum BrowserJSONValue: Decodable, Sendable {
    case string(String)
    case other

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let string = try? container.decode(String.self) {
            self = .string(string)
        } else {
            self = .other
        }
    }

    var string: String? {
        if case .string(let s) = self { return s }
        return nil
    }
}

/// Modifier bits, as Chromium numbers them.
nonisolated struct BrowserModifiers: OptionSet, Sendable {
    let rawValue: Int
    static let alt = BrowserModifiers(rawValue: 1)
    static let control = BrowserModifiers(rawValue: 2)
    static let meta = BrowserModifiers(rawValue: 4)
    static let shift = BrowserModifiers(rawValue: 8)
}

/// Input from the person at a browser pane. Coordinates are CSS pixels.
nonisolated enum BrowserInputEvent: Encodable, Equatable, Sendable {
    enum MouseAction: String, Sendable { case down, up, move }
    enum MouseButton: String, Sendable { case none, left, middle, right }

    case mouse(action: MouseAction, x: Double, y: Double, button: MouseButton, clickCount: Int, modifiers: Int)
    case wheel(x: Double, y: Double, dx: Double, dy: Double, modifiers: Int)
    case key(down: Bool, key: String, code: String?, text: String?, modifiers: Int)
    case text(String)

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: DynamicCodingKey.self)
        switch self {
        case .mouse(let action, let x, let y, let button, let clickCount, let modifiers):
            try c.encode("mouse", forKey: .key("kind"))
            try c.encode(action.rawValue, forKey: .key("action"))
            try c.encode(x, forKey: .key("x"))
            try c.encode(y, forKey: .key("y"))
            try c.encode(button.rawValue, forKey: .key("button"))
            try c.encode(clickCount, forKey: .key("click_count"))
            try c.encode(modifiers, forKey: .key("modifiers"))
        case .wheel(let x, let y, let dx, let dy, let modifiers):
            try c.encode("wheel", forKey: .key("kind"))
            try c.encode(x, forKey: .key("x"))
            try c.encode(y, forKey: .key("y"))
            try c.encode(dx, forKey: .key("dx"))
            try c.encode(dy, forKey: .key("dy"))
            try c.encode(modifiers, forKey: .key("modifiers"))
        case .key(let down, let key, let code, let text, let modifiers):
            try c.encode("key", forKey: .key("kind"))
            try c.encode(down ? "down" : "up", forKey: .key("action"))
            try c.encode(key, forKey: .key("key"))
            try c.encodeIfPresent(code, forKey: .key("code"))
            try c.encodeIfPresent(text, forKey: .key("text"))
            try c.encode(modifiers, forKey: .key("modifiers"))
        case .text(let text):
            try c.encode("text", forKey: .key("kind"))
            try c.encode(text, forKey: .key("text"))
        }
    }
}

/// The browser ops a pane sends. A `nil` tab id means the stream's tab.
nonisolated enum BrowserOp: Encodable, Equatable, Sendable {
    case open(url: String?)
    case close(tabId: String?)
    case navigate(tabId: String?, url: String)
    /// `back`, `forward` or `reload`.
    case history(tabId: String?, direction: String)
    /// `human` or `agent`.
    case control(tabId: String?, driver: String)
    case eval(tabId: String?, expression: String)
    case input(tabId: String?, event: BrowserInputEvent)
    case resize(tabId: String?, width: Int, height: Int, scale: Double)
    case frameAck(tabId: String?, seq: UInt64)

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: DynamicCodingKey.self)
        func tab(_ id: String?) throws { try c.encodeIfPresent(id, forKey: .key("tab_id")) }
        switch self {
        case .open(let url):
            try c.encode("open", forKey: .key("action"))
            try c.encodeIfPresent(url, forKey: .key("url"))
        case .close(let tabId):
            try c.encode("close", forKey: .key("action"))
            try tab(tabId)
        case .navigate(let tabId, let url):
            try c.encode("navigate", forKey: .key("action"))
            try tab(tabId)
            try c.encode(url, forKey: .key("url"))
        case .history(let tabId, let direction):
            try c.encode("history", forKey: .key("action"))
            try tab(tabId)
            try c.encode(direction, forKey: .key("direction"))
        case .control(let tabId, let driver):
            try c.encode("control", forKey: .key("action"))
            try tab(tabId)
            try c.encode(driver, forKey: .key("driver"))
        case .eval(let tabId, let expression):
            try c.encode("eval", forKey: .key("action"))
            try tab(tabId)
            try c.encode(expression, forKey: .key("expression"))
        case .input(let tabId, let event):
            try c.encode("input", forKey: .key("action"))
            try tab(tabId)
            try c.encode(event, forKey: .key("event"))
        case .resize(let tabId, let width, let height, let scale):
            try c.encode("resize", forKey: .key("action"))
            try tab(tabId)
            try c.encode(width, forKey: .key("width"))
            try c.encode(height, forKey: .key("height"))
            try c.encode(scale, forKey: .key("scale"))
        case .frameAck(let tabId, let seq):
            try c.encode("frame_ack", forKey: .key("action"))
            try tab(tabId)
            try c.encode(seq, forKey: .key("seq"))
        }
    }
}

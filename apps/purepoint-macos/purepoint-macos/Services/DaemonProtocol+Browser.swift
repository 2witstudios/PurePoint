import Foundation

// Browser wire types (protocol 15): `crates/pu-core/src/protocol/browser.rs`.
// The machine's headless browser runs where the daemon does; a browser pane
// watches one tab over a `browser_attach` stream and drives it with ops.
// The tab, modifier and input types the iPhone shares live in
// `apps/shared/Browser/BrowserInput.swift`.

nonisolated struct BrowserTabPayload: Decodable {
    let tab: BrowserTabInfo
}

nonisolated struct BrowserTabsPayload: Decodable {
    let tabs: [BrowserTabInfo]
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

/// The browser ops a pane sends. A `nil` tab id means the stream's tab.
nonisolated enum BrowserOp: Encodable, Equatable, Sendable {
    case open(url: String?)
    /// The project's open tabs. Never starts its browser.
    case list
    /// Reopen the machine's browser in a visible window to sign in to this tab's page
    /// (at `url`, when given); `done` closes it.
    case signIn(tabId: String?, url: String?, done: Bool)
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
        case .list:
            try c.encode("list", forKey: .key("action"))
        case .signIn(let tabId, let url, let done):
            try c.encode("sign_in", forKey: .key("action"))
            try tab(tabId)
            try c.encodeIfPresent(url, forKey: .key("url"))
            if done { try c.encode(true, forKey: .key("done")) }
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

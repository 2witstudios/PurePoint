import Foundation

// Browser types shared by the Mac and iPad app and the iPhone app. The wire shapes are
// the daemon's (`crates/pu-core/src/protocol/browser.rs`): the iPhone's bridge relays the
// daemon's tab object and input events unchanged.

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
    /// The site whose passkey request the headless browser refused on this page (it has no
    /// window for the passkey prompt); absent from older daemons.
    var passkeyRefused: String? = nil

    /// In the visible sign-in window on the project's machine (absent from older daemons).
    var signIn: Bool? = nil

    var isHumanDriving: Bool { driver == "human" }
    var isSigningIn: Bool { signIn == true }

    /// The banner explaining a refused passkey request, unless the person dismissed it for
    /// that site (Windows `passkeyNotice`).
    func passkeyNotice(dismissedSite: String?) -> String? {
        guard let site = passkeyRefused, !site.isEmpty, site != dismissedSite else { return nil }
        return "\(site) asked for a passkey, which this browser can't use yet. "
            + "Choose another way to sign in, such as a password or a code."
    }

    enum CodingKeys: String, CodingKey {
        case tabId = "tab_id"
        case url, title, loading, driver
        case canGoBack = "can_go_back"
        case canGoForward = "can_go_forward"
        case width, height
        case signIn = "sign_in"
        case passkeyRefused = "passkey_refused"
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
        var c = encoder.container(keyedBy: BrowserInputKey.self)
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

nonisolated private struct BrowserInputKey: CodingKey {
    let stringValue: String
    var intValue: Int? { nil }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
    static func key(_ name: String) -> Self { Self(stringValue: name) }
}

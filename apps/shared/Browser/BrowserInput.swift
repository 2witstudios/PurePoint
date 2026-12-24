import Foundation

// Browser types shared by the Mac and iPad app and the iPhone app. The wire shapes are
// the daemon's (`crates/pu-core/src/protocol/browser.rs`).

/// A page that can only be signed in to in the machine's visible browser window.
nonisolated struct BrowserSignInNeeded: Decodable, Equatable, Sendable {
    enum Reason: String, Decodable, Sendable { case google, passkey }

    /// Who wants the sign-in: the site that asked for a passkey, or Google.
    let site: String
    let reason: Reason
    /// Where a sign-in starts: the page that asked, or the page before Google.
    let url: String

    /// What a dismissed banner is remembered by, so it returns for another site.
    var dismissalKey: String {
        "\(reason.rawValue) \(site) \(URLComponents(string: url)?.host ?? url)"
    }
}

/// The machine whose browser a pane shows.
nonisolated enum BrowserHost: Equatable, Sendable {
    /// This machine: a sign-in window can open on this screen.
    case here
    /// Another machine, by name when it is known.
    case machine(String?)
}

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
    /// This page needs the machine's visible browser window to sign in (absent when it doesn't).
    var signInNeeded: BrowserSignInNeeded? = nil

    /// A sign-in window is open on the machine, so this tab waits for it (absent when none is).
    var signIn: Bool? = nil

    /// This tab's project started that sign-in, so it may end it (absent when it didn't).
    var signInOwner: Bool? = nil

    /// The agent that opened this tab (absent when a person did).
    var opener: String? = nil

    var isHumanDriving: Bool { driver == "human" }
    var isSigningIn: Bool { signIn == true }

    /// The banner for a page that can only be signed in to in a browser window, unless the
    /// person dismissed it (Windows `signInNotice`).
    func signInNotice(on host: BrowserHost, dismissed: String?) -> String? {
        guard let needed = signInNeeded, needed.dismissalKey != dismissed else { return nil }
        let why =
            switch needed.reason {
            case .google: "Google only allows sign-in in a browser window."
            case .passkey: "\(needed.site) needs a browser window to sign in."
            }
        switch host {
        case .here:
            return "\(why) You'll stay signed in here afterwards."
        case .machine(let name):
            return "\(why) Sign in on \(name ?? "the machine this project is on"), from this page in PurePoint."
        }
    }

    /// What a pane says while a sign-in window is open on its machine, and whether it may
    /// close it: only a project of this machine that started it (Windows `signingIn`).
    func signingIn(on host: BrowserHost) -> (text: String, canFinish: Bool)? {
        guard isSigningIn else { return nil }
        switch host {
        case .machine(let name):
            return (
                "Someone is signing in on \(name ?? "this project's machine"). This page comes back when they finish.",
                false
            )
        case .here where signInOwner == true:
            return (
                "Signing in, in a browser window. Click Done here when you're finished. "
                    + "Agents wait until then.", true
            )
        case .here:
            return (
                "A sign-in is open in a browser window, from another project. This page comes back when it closes.",
                false
            )
        }
    }

    enum CodingKeys: String, CodingKey {
        case tabId = "tab_id"
        case url, title, loading, driver
        case canGoBack = "can_go_back"
        case canGoForward = "can_go_forward"
        case width, height
        case signIn = "sign_in"
        case signInOwner = "sign_in_owner"
        case signInNeeded = "sign_in_needed"
        case opener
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

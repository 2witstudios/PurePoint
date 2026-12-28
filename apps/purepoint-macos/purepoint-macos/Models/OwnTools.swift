import Foundation

// The person's own tools (TOOL-7): MCP servers and programs that every agent gets, each kept and run
// by one computer. What the Agents & skills page shows of one, and what is typed to change it. The
// Windows app's counterpart is model/ownTools.ts; the daemon's rules are in
// crates/pu-core/src/protocol/own_tools.rs.

// MARK: - As the daemon says it

/// A tool as the person wrote it down.
nonisolated struct OwnTool: Codable, Equatable, Sendable {
    /// What it starts or calls. It only names its secrets.
    enum Runs: Equatable, Sendable {
        case web(url: String, headers: [String])
        case server(command: String, args: [String], env: [String], folder: String?)
        case program(command: String, args: [String], env: [String])
    }

    var name: String
    var runs: Runs
    /// Explains it to agents.
    var guide: String?
    /// Seconds a call may take.
    var timeLimit: Int?
    var perChat = false
    var bound = false
    var off = false

    private enum CodingKeys: String, CodingKey {
        case name, runs, guide, bound, off
        case timeLimit = "time_limit"
        case perChat = "per_chat"
    }

    init(name: String, runs: Runs) { (self.name, self.runs) = (name, runs) }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        name = try container.decode(String.self, forKey: .name)
        runs = try container.decode(Runs.self, forKey: .runs)
        guide = try container.decodeIfPresent(String.self, forKey: .guide)
        timeLimit = try container.decodeIfPresent(Int.self, forKey: .timeLimit)
        perChat = try container.decodeIfPresent(Bool.self, forKey: .perChat) ?? false
        bound = try container.decodeIfPresent(Bool.self, forKey: .bound) ?? false
        off = try container.decodeIfPresent(Bool.self, forKey: .off) ?? false
    }
}

nonisolated extension OwnTool.Runs: Codable {
    private enum CodingKeys: String, CodingKey { case kind, url, headers, command, args, env, folder }

    var kind: ToolKind {
        switch self {
        case .web: .web
        case .server: .server
        case .program: .program
        }
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        func list(_ key: CodingKeys) throws -> [String] {
            try container.decodeIfPresent([String].self, forKey: key) ?? []
        }
        switch try container.decode(ToolKind.self, forKey: .kind) {
        case .web: self = .web(url: try container.decode(String.self, forKey: .url), headers: try list(.headers))
        case .server:
            self = .server(
                command: try container.decode(String.self, forKey: .command), args: try list(.args),
                env: try list(.env), folder: try container.decodeIfPresent(String.self, forKey: .folder))
        case .program:
            self = .program(
                command: try container.decode(String.self, forKey: .command), args: try list(.args),
                env: try list(.env))
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(kind, forKey: .kind)
        switch self {
        case .web(let url, let headers):
            try container.encode(url, forKey: .url)
            try container.encode(headers, forKey: .headers)
        case .server(let command, let args, let env, let folder):
            try container.encode(command, forKey: .command)
            try container.encode(args, forKey: .args)
            try container.encode(env, forKey: .env)
            try container.encodeIfPresent(folder, forKey: .folder)
        case .program(let command, let args, let env):
            try container.encode(command, forKey: .command)
            try container.encode(args, forKey: .args)
            try container.encode(env, forKey: .env)
        }
    }
}

nonisolated enum ToolKind: String, Codable, CaseIterable, Identifiable, Sendable {
    case web, server, program

    var id: String { rawValue }

    var title: String {
        switch self {
        case .web: "MCP server (web)"
        case .server: "MCP server (command)"
        case .program: "Program"
        }
    }
}

/// A tool and how it is doing.
nonisolated struct OwnToolInfo: Decodable, Equatable, Sendable {
    enum State: String, Decodable, Sendable {
        case off, ready, starting, running, failed
        case needsSignIn = "needs_sign_in"
    }

    struct AddedBy: Decodable, Equatable, Sendable { let name: String }

    struct Offered: Decodable, Equatable, Sendable {
        let name: String
        var about = ""

        private enum CodingKeys: String, CodingKey { case name, about }

        init(name: String, about: String = "") { (self.name, self.about) = (name, about) }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            name = try container.decode(String.self, forKey: .name)
            about = try container.decodeIfPresent(String.self, forKey: .about) ?? ""
        }
    }

    struct SignIn: Decodable, Equatable, Sendable {
        enum State: String, Decodable, Sendable {
            case needed, expired
            case signedIn = "signed_in"
        }

        let state: State
        /// Unix seconds: when it ends, unless it is renewed by itself.
        var until: Int64?
    }

    /// Where a secret comes from each time the tool starts, when PurePoint keeps no value of it.
    enum FetchedFrom: Codable, Equatable, Sendable {
        /// What a command prints: the program and its arguments.
        case command([String])

        private enum CodingKeys: String, CodingKey { case from, run }
        private enum Kind: String, Codable { case command }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            switch try container.decode(Kind.self, forKey: .from) {
            case .command: self = .command(try container.decode([String].self, forKey: .run))
            }
        }

        func encode(to encoder: Encoder) throws {
            var container = encoder.container(keyedBy: CodingKeys.self)
            switch self {
            case .command(let run):
                try container.encode(Kind.command, forKey: .from)
                try container.encode(run, forKey: .run)
            }
        }
    }

    var tool: OwnTool
    /// The agent that added it; the person without one.
    var addedBy: AddedBy?
    /// Unix seconds.
    var addedAt: Int64
    var state: State
    /// Why it doesn't work.
    var problem: String?
    /// The secrets it uses that nobody has given a value.
    var missing: [String] = []
    /// Those whose saved value was changed or removed outside PurePoint.
    var typeAgain: [String] = []
    /// Those that are fetched each time it starts.
    var fetched: [String: FetchedFrom] = [:]
    /// Agents can change what it runs, so they can get at its secrets.
    var isChangeable = false
    /// What the person should know of where its secrets are kept.
    var aboutKeys: String?
    /// What it had when it was last asked; nil before that.
    var offers: [Offered]?
    var signIn: SignIn?

    private enum CodingKeys: String, CodingKey {
        case tool, state, problem, missing, fetched, offers
        case isChangeable = "changeable"
        case aboutKeys = "about_keys"
        case typeAgain = "type_again"
        case addedBy = "added_by"
        case addedAt = "added_at"
        case signIn = "sign_in"
    }

    init(_ tool: OwnTool, state: State, addedAt: Int64 = 0) {
        (self.tool, self.state, self.addedAt) = (tool, state, addedAt)
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        tool = try container.decode(OwnTool.self, forKey: .tool)
        addedBy = try container.decodeIfPresent(AddedBy.self, forKey: .addedBy)
        addedAt = try container.decode(Int64.self, forKey: .addedAt)
        state = try container.decode(State.self, forKey: .state)
        problem = try container.decodeIfPresent(String.self, forKey: .problem)
        missing = try container.decodeIfPresent([String].self, forKey: .missing) ?? []
        typeAgain = try container.decodeIfPresent([String].self, forKey: .typeAgain) ?? []
        fetched = try container.decodeIfPresent([String: FetchedFrom].self, forKey: .fetched) ?? [:]
        isChangeable = try container.decodeIfPresent(Bool.self, forKey: .isChangeable) ?? false
        aboutKeys = try container.decodeIfPresent(String.self, forKey: .aboutKeys)
        offers = try container.decodeIfPresent([Offered].self, forKey: .offers)
        signIn = try container.decodeIfPresent(SignIn.self, forKey: .signIn)
    }
}

/// A server that a harness on a computer already has.
nonisolated struct FoundTool: Decodable, Equatable, Identifiable, Sendable {
    let tool: OwnTool
    /// Whose settings it is in.
    let from: [String]
    /// The person's own tool that already is this server.
    var already: String?
    /// Why it can't be brought in.
    var problem: String?

    var id: String { tool.name }
    var canBringIn: Bool { already == nil && problem == nil }

    var note: String {
        ([tool.runs.text, from.joined(separator: ", ")] + [already.map { "already here as \($0)" }, problem]
            .compactMap(\.self)).joined(separator: " · ")
    }
}

// MARK: - Where they are

/// A computer that can keep tools.
nonisolated struct ToolPlace: Hashable, Identifiable, Sendable {
    /// Nil for this computer.
    let machineId: UUID?
    let name: String
    var isHub = false
    var isReachable = true

    var id: String { Self.id(machineId) }

    static func id(_ machineId: UUID?) -> String { machineId?.uuidString.lowercased() ?? "local" }

    var note: String {
        guard isReachable else { return "not reachable" }
        guard machineId == nil else { return isHub ? "hub" : "" }
        return isHub ? "this computer · hub" : "this computer"
    }

    /// Where a new tool goes unless the person says otherwise: one on the web runs once, on the hub.
    static func suggested(for kind: ToolKind, among places: [ToolPlace]) -> ToolPlace? {
        let reachable = places.filter(\.isReachable)
        let here = reachable.first { $0.machineId == nil } ?? reachable.first
        return kind == .web ? reachable.first(where: \.isHub) ?? here : here
    }
}

nonisolated struct ListedTool: Identifiable, Equatable, Sendable {
    let place: ToolPlace
    var info: OwnToolInfo

    var id: String { Self.id(place.machineId, info.tool.name) }

    static func id(_ machineId: UUID?, _ name: String) -> String { "\(ToolPlace.id(machineId)):\(name)" }
}

// MARK: - Words

nonisolated extension OwnTool.Runs {
    /// In one line.
    var text: String {
        switch self {
        case .web(let url, _): url
        case .server(let command, let args, _, _), .program(let command, let args, _):
            ([command] + args).map { part in
                let isPlain = !part.isEmpty && !part.contains { $0.isWhitespace || $0 == "\"" || $0 == "'" }
                return isPlain ? part : "\"\(part.replacingOccurrences(of: "\"", with: "\\\""))\""
            }.joined(separator: " ")
        }
    }
}

nonisolated extension ListedTool {
    /// What the person has to do before agents can use it.
    struct Trouble: Equatable {
        enum Fix { case signIn, value, retry }
        let text: String
        let fix: Fix
    }

    private var name: String { info.tool.name }

    /// What its row says at the right.
    var note: String {
        switch info.state {
        case .off: "Off"
        case .needsSignIn: "Sign in"
        case .failed: info.missing.isEmpty && info.typeAgain.isEmpty ? "Not working" : "Needs a value"
        case .starting: "Starting…"
        case .ready, .running: ""
        }
    }

    var needsPerson: Bool { info.state == .needsSignIn || info.state == .failed }

    var trouble: Trouble? {
        switch info.state {
        case .needsSignIn:
            let ended = info.signIn?.state == .expired
            return .init(
                text: ended
                    ? "Your sign-in to \(name) has ended. Sign in again in your browser."
                    : "\(name) asks you to sign in. Your browser opens, and agents never see the sign-in.",
                fix: .signIn)
        case .failed where !info.missing.isEmpty:
            let have = info.missing.count > 1 ? "have values" : "has a value"
            let until = "Agents can’t use it until \(info.missing.joined(separator: " and ")) \(have)."
            return .init(text: info.problem ?? until, fix: .value)
        case .failed where !info.typeAgain.isEmpty:
            return .init(text: info.problem ?? "Type it again.", fix: .value)
        case .failed: return .init(text: info.problem ?? "It could not be started.", fix: .retry)
        case .off, .ready, .starting, .running: return nil
        }
    }

    var origin: String {
        let day = Date(timeIntervalSince1970: TimeInterval(info.addedAt)).formatted(date: .long, time: .omitted)
        return "Added by \(info.addedBy.map { "the agent “\($0.name)”" } ?? "you") on \(day)"
    }

    /// How the sign-in stands; nil when there is none.
    var signedIn: String? {
        guard let signIn = info.signIn, signIn.state == .signedIn else { return nil }
        guard let until = signIn.until else { return "Signed in." }
        let end = Date(timeIntervalSince1970: TimeInterval(until)).formatted(date: .abbreviated, time: .shortened)
        return "Signed in until \(end)."
    }

    var reach: String { "Runs on \(place.name), for every agent on all your computers" }

    /// Instead of its tools, while there are none to list.
    var noOffers: String? {
        if let offers = info.offers, !offers.isEmpty { return nil }
        switch info.state {
        case .off: return "Turn it on to see its tools."
        case .needsSignIn: return "Sign in to see its tools."
        case .starting: return "Starting it to see its tools…"
        case .ready, .running, .failed: return info.offers == nil ? "Its tools aren’t known yet." : "It has no tools."
        }
    }
}

nonisolated extension OwnTool.Runs {
    /// What it runs, and in which folder, in one line, for who says yes to it.
    var line: String {
        switch self {
        case .web(let url, _): OwnTool.writtenOut(url)
        case .server(let command, let args, _, let folder?):
            OwnTool.writtenOut("\(OwnTool.line([command] + args)), in \(folder)")
        case .server(let command, let args, _, _), .program(let command, let args, _):
            OwnTool.writtenOut(OwnTool.line([command] + args))
        }
    }
}

nonisolated extension OwnToolInfo.FetchedFrom {
    /// As it is typed.
    var line: String {
        switch self {
        case .command(let run): OwnTool.line(run)
        }
    }
}

// MARK: - Changing one

/// A tool as the page edits it.
nonisolated struct ToolDraft: Equatable, Sendable {
    /// A name whose value is a secret: an environment variable or a header.
    struct Named: Identifiable, Equatable, Sendable {
        let id: Int
        var name: String
        /// What was typed for it. Empty leaves it as it is.
        var value = ""

        static func == (a: Named, b: Named) -> Bool { (a.name, a.value) == (b.name, b.value) }
    }

    /// The computer that keeps it; nil for this one.
    let machineId: UUID?
    /// As it was read, for what the fields don't show.
    let tool: OwnTool

    var kind: ToolKind
    var url = ""
    var command = ""
    /// One on each line.
    var args = ""
    var folder = ""
    var named: [Named]
    /// The same for each secret that is part of a longer text, by its name.
    var values: [String: String] = [:]
    var timeLimit: Int
    var perChat: Bool
    var bound: Bool
    var guide: String

    /// The daemon's own limit for a call without one, in seconds.
    static let timeLimit = 300
    static let timeLimits = [30, 60, 120, timeLimit, 600, 1800, 3600]

    static func title(ofLimit seconds: Int) -> String {
        if seconds % 60 != 0 || seconds == 0 { return "\(seconds) seconds" }
        if seconds == 60 { return "1 minute" }
        return seconds == 3600 ? "1 hour" : "\(seconds / 60) minutes"
    }

    init(_ tool: OwnTool, on machineId: UUID?) {
        var kept = tool
        // Turned on and off at once, not with the fields.
        kept.off = false
        (self.tool, self.machineId, kind) = (kept, machineId, tool.runs.kind)
        let names: [String]
        switch tool.runs {
        case .web(let url, let headers): (self.url, names) = (url, headers)
        case .server(let command, let args, let env, let folder):
            (self.command, self.args, names) = (command, args.joined(separator: "\n"), env)
            self.folder = folder ?? ""
        case .program(let command, let args, let env):
            (self.command, self.args, names) = (command, args.joined(separator: "\n"), env)
        }
        named = names.enumerated().map { Named(id: $0.offset, name: $0.element) }
        (timeLimit, guide) = (tool.timeLimit ?? Self.timeLimit, tool.guide ?? "")
        (perChat, bound) = (tool.perChat, tool.bound)
    }

    var id: String { ListedTool.id(machineId, tool.name) }

    var isComplete: Bool { !trimmed(kind == .web ? url : command).isEmpty }

    /// The tool with what the fields say of it.
    var edited: OwnTool {
        var next = OwnTool(name: tool.name, runs: runs)
        next.guide = trimmed(guide).isEmpty ? nil : guide
        next.timeLimit = timeLimit == Self.timeLimit ? nil : timeLimit
        (next.perChat, next.bound) = (perChat, bound)
        return next
    }

    private var runs: OwnTool.Runs {
        let names = Set(named.map { trimmed($0.name) }).subtracting([""]).sorted()
        if kind == .web { return .web(url: trimmed(url), headers: names) }
        let args = args.isEmpty ? [] : args.components(separatedBy: "\n")
        if kind == .program { return .program(command: trimmed(command), args: savedArgs ?? args, env: names) }
        let folder = trimmed(folder)
        return .server(
            command: trimmed(command), args: savedArgs ?? args, env: names, folder: folder.isEmpty ? nil : folder)
    }

    /// The arguments as they were saved, while the field still says the same: one can hold a line break
    /// of its own, which the field can't show.
    private var savedArgs: [String]? {
        switch tool.runs {
        case .web: nil
        case .server(_, let args, _, _), .program(_, let args, _): args.joined(separator: "\n") == self.args ? args : nil
        }
    }

    /// Each `${NAME}` in what it runs: a secret that is part of a longer text.
    var referencedSecrets: [String] {
        let known = Set(named.map { trimmed($0.name) })
        var found: [String] = []
        for text in kind == .web ? [url] : [command, args, kind == .server ? folder : ""] {
            for match in text.matches(of: #/\$\{([^}\n]+)\}/#) {
                let name = String(match.1)
                if !known.contains(name), !found.contains(name) { found.append(name) }
            }
        }
        return found
    }

    /// The typed values that it uses.
    var secrets: [String: String] {
        let typed = referencedSecrets.map { ($0, values[$0] ?? "") } + named.map { (trimmed($0.name), $0.value) }
        return typed.reduce(into: [:]) { kept, typed in
            if !typed.0.isEmpty, !typed.1.isEmpty { kept[typed.0] = typed.1 }
        }
    }

    /// What the empty field of `name` says, and the longer text for its tip and VoiceOver.
    func hint(_ name: String, in info: OwnToolInfo) -> (text: String, help: String) {
        if let from = info.fetched[name] { return ("Fetched with \(from.line)", from.line) }
        if info.typeAgain.contains(name) { return ("Type it again", "") }
        return isKept(name, in: info) ? ("Saved", "Saved. Type to replace it") : ("Needs a value", "")
    }

    /// Whether the daemon has a value for `name`, as far as `info` says.
    func isKept(_ name: String, in info: OwnToolInfo) -> Bool {
        let names: [String] =
            switch info.tool.runs {
            case .web(_, let headers): headers
            case .server(_, _, let env, _), .program(_, _, let env): env
            }
        let isUsed = names.contains(name) || ToolDraft(info.tool, on: machineId).referencedSecrets.contains(name)
        return isUsed && !info.missing.contains(name)
    }

    /// Whether `name` can be fetched by a command: a secret that is saved with the tool, which runs what
    /// the fields say, on this computer. Not one in an address: a sign-in is good for one address.
    func canFetch(_ name: String, in info: OwnToolInfo) -> Bool {
        let saved = ToolDraft(info.tool, on: machineId)
        let isNamed = saved.named.contains { $0.name == name }
        var unnamed = saved
        unnamed.named = []
        let isPart = unnamed.referencedSecrets.contains(name)
        return machineId == nil && runs == info.tool.runs && (saved.kind == .web ? isNamed && !isPart : isNamed || isPart)
    }

    /// Drop the value for `secret` that `then` had, when its command was sent: a later save would put it in
    /// place of the command. What was typed since stays.
    mutating func forgetTyped(_ secret: String, in then: ToolDraft) {
        if values[secret] == then.values[secret] { values[secret] = nil }
        for at in named.indices where trimmed(named[at].name) == secret {
            let had = then.named.first { $0.id == named[at].id }?.value
            if named[at].value == had { named[at].value = "" }
        }
    }

    mutating func addName() { named.append(.init(id: (named.map(\.id).max() ?? -1) + 1, name: "")) }

    private func trimmed(_ text: String) -> String { text.trimmingCharacters(in: .whitespacesAndNewlines) }
}

// MARK: - A new one

nonisolated extension OwnTool {
    /// One that runs `what`: an address, or a command line.
    init(name: String, kind: ToolKind, what: String) {
        if kind == .web {
            self.init(
                name: name, runs: .web(url: what.trimmingCharacters(in: .whitespacesAndNewlines), headers: []))
            return
        }
        let parts = Self.split(what)
        let (command, args) = (parts.first ?? "", Array(parts.dropFirst()))
        self.init(
            name: name,
            runs: kind == .server
                ? .server(command: command, args: args, env: [], folder: nil)
                : .program(command: command, args: args, env: []))
    }

    /// A command line as its command and arguments: spaces part them, and quotes keep them together. A
    /// backslash is only itself, as in a Windows path.
    static func split(_ line: String) -> [String] {
        var parts: [String] = []
        var part: String?
        var quote: Unicode.Scalar?
        // Not by character: a quote and an accent after it are one.
        for scalar in line.unicodeScalars {
            if let open = quote {
                if scalar == open { quote = nil } else { part = (part ?? "") + String(scalar) }
            } else if scalar == "\"" || scalar == "'" {
                (quote, part) = (scalar, part ?? "")
            } else if scalar.properties.isWhitespace {
                if let done = part { parts.append(done) }
                part = nil
            } else {
                part = (part ?? "") + String(scalar)
            }
        }
        return part.map { parts + [$0] } ?? parts
    }

    /// `parts` as a line that `split` reads as the same.
    static func line(_ parts: [String]) -> String {
        parts.map { part in
            let isPlain = !part.unicodeScalars.contains { $0.properties.isWhitespace || $0 == "\"" || $0 == "'" }
            guard part.isEmpty || !isPlain else { return part }
            let pieces = part.unicodeScalars.split(separator: "\"", omittingEmptySubsequences: false)
            return pieces.map { "\"\(String($0))\"" }.joined(separator: "'\"'")
        }.joined(separator: " ")
    }

    /// `text` with what nobody would see, or what reorders it, written out: `\u{202e}`. As
    /// `pu_core::roles::hidden` and `pu_tools::ops::role::plain` have them.
    static func writtenOut(_ text: String) -> String {
        text.unicodeScalars.reduce(into: "") { written, scalar in
            switch scalar.value {
            case 0...0x1F, 0x7F...0x9F, 0xAD, 0x34F, 0x61C, 0x115F, 0x1160, 0x17B4, 0x17B5, 0x180B...0x180F,
                0x200B...0x200F, 0x2028...0x202E, 0x2060...0x206F, 0x2800, 0x3164, 0xFE00...0xFE0F, 0xFEFF, 0xFFA0,
                0xFFF0...0xFFFB, 0x13430...0x1345F, 0x1BCA0...0x1BCA3, 0x1D173...0x1D17A, 0xE0000...0xE0FFF:
                written += "\\u{\(String(scalar.value, radix: 16))}"
            default: written.unicodeScalars.append(scalar)
            }
        }
    }

    /// A name for what an address or a command line runs: `linear` for `https://mcp.linear.app/mcp`.
    static func suggestedName(_ kind: ToolKind, _ what: String) -> String {
        var word: String
        if kind == .web {
            let host = what.trimmingCharacters(in: .whitespacesAndNewlines).firstMatch(of: #/^https?://([^/:?\#]+)/#)
            let labels = (host.map { String($0.1) } ?? "").components(separatedBy: ".")
                .filter { !["www", "mcp", "api"].contains($0) }
            word = labels.isEmpty ? "" : labels[max(0, labels.count - 2)]
        } else {
            let runners = #/(?i)(npx|uvx|bunx|pnpx|node|python3?|uv|docker|cmd)(\.exe|\.cmd)?/#
            let own = split(what).enumerated().first { index, part in
                !part.hasPrefix("-") && !(index == 0 && part.wholeMatch(of: runners) != nil)
            }
            word = own?.element.components(separatedBy: CharacterSet(charactersIn: "/\\")).last ?? ""
            if let at = word.dropFirst().firstIndex(of: "@") { word = String(word[..<at]) }
            word = word.replacing(#/(?i)\.(exe|cmd|js|py|sh)$/#, with: "")
            word = word.replacing(#/^(mcp-)?server-|^mcp-|-mcp(-server)?$/#, with: "")
        }
        let name = word.replacing(#/[^A-Za-z0-9]+/#, with: "-").replacing(#/^-+|-+$/#, with: "")
        return String(name.prefix(32))
    }
}

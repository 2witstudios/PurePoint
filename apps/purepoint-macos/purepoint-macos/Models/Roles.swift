import Foundation

// What the palette and a chat say of a role (ROLE-13): which one an agent starts in, what holds it to
// that, and what changed in a role's file since the person approved it. Pure. The Windows app's
// counterpart is model/roles.ts; `pu role approve` (crates/pu-cli/src/commands/role.rs) shows the
// same changes.

/// A role as its file is now (`pu_core::protocol::RoleInfo`).
nonisolated struct RoleInfo: Decodable, Equatable, Sendable {
    /// What the file says, as far as the app shows it.
    struct Role: Decodable, Equatable, Sendable {
        var description = ""
        /// It names the only commands its agent runs, so its harness is held to it.
        var namesCommands = false
        /// Which of the person's own tools it then has.
        var tools: [String] = []
        /// The most it may do with the apps on a computer. Nil: what the computer allows.
        var level: ComputerTrust?

        private enum CodingKeys: String, CodingKey { case description, commands, tools, computer }
        private enum ComputerKeys: String, CodingKey { case level }

        init(
            description: String = "", namesCommands: Bool = false, tools: [String] = [], level: ComputerTrust? = nil
        ) {
            self.description = description
            self.namesCommands = namesCommands
            self.tools = tools
            self.level = level
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            description = try container.decodeIfPresent(String.self, forKey: .description) ?? ""
            namesCommands = container.contains(.commands)
            tools = try container.decodeIfPresent([String].self, forKey: .tools) ?? []
            if container.contains(.computer) {
                level = try container.nestedContainer(keyedBy: ComputerKeys.self, forKey: .computer)
                    .decodeIfPresent(ComputerTrust.self, forKey: .level)
            }
        }
    }

    /// One of its rules for the apps on a computer, in the daemon's words.
    struct Rule: Decodable, Equatable, Sendable {
        let answer: ComputerUse.Rule.Answer
        let about: String
        var until: Date?

        private enum CodingKeys: String, CodingKey { case answer, about, until }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            answer = try container.decode(ComputerUse.Rule.Answer.self, forKey: .answer)
            about = try container.decode(String.self, forKey: .about)
            until = try container.decodeIfPresent(String.self, forKey: .until).flatMap(ComputerUse.Rule.date)
        }

        var title: String { ComputerUse.Rule.capitalized(about) }
        /// It counts for its role, so it only says until when.
        var counts: String? {
            until.map { "Until \($0.formatted(date: .abbreviated, time: .shortened))" }
        }
    }

    let name: String
    /// Where it comes from: `built_in`, `machine` or `project`.
    var place: String? = nil
    /// Nil when `problem` says why the file can't be used.
    var role: Role? = nil
    var problem: String? = nil
    /// Which of its rules for the apps on a computer don't count, and why. The rest of the role does.
    var leftOut: String? = nil
    /// The person approved exactly this, or it is built in.
    var approved: Bool
    /// What the person approved of this name before, when it is not this.
    var approvedBefore: String? = nil
    /// The agent that approved this, if the person didn't.
    var approvedBy: Approver? = nil
    /// Names these contents, to approve them.
    let digest: String
    /// The file.
    let content: String
    /// Where it is, unless it is built in.
    var path: String? = nil
    var rules: [Rule]? = nil

    struct Approver: Decodable, Equatable, Sendable {
        let agent: String
        /// What it was called then.
        var agentName: String?
        let at: Int64
        /// The level that the person had approved, when the role allows more now.
        var raisedFrom: ComputerTrust?

        private enum CodingKeys: String, CodingKey {
            case agent, at
            case agentName = "agent_name"
            case raisedFrom = "raised_from"
        }
    }

    private enum CodingKeys: String, CodingKey {
        case name, place, role, problem, approved, digest, content, path, rules
        case leftOut = "left_out"
        case approvedBefore = "approved_before"
        case approvedBy = "approved_by"
    }
}

/// The roles where an agent starts, and how the person approves one of them.
struct RoleSource {
    /// Nil when that computer has none to offer.
    let list: () async -> [RoleInfo]?
    /// Approves the role as it was shown, and answers what went wrong. Nil where the person can't
    /// approve one: a role is approved at a computer.
    let approve: ((RoleInfo) async -> String?)?
}

nonisolated enum Roles {
    /// The role of an agent that is started in none: it may do everything the person may.
    static let full = "full"

    static func title(_ name: String) -> String { name == full ? "Full" : name }

    /// `name` as a request carries it: nothing for Full.
    static func sent(_ name: String) -> String? { name == full ? nil : name }

    /// Whether the palette asks for a role at all. Someone who has written none and starts a plain
    /// agent sees nothing of them.
    static func areOffered(_ roles: [RoleInfo], starts: String, chosen: String) -> Bool {
        starts != full || chosen != full || roles.contains { $0.place != "built_in" }
    }

    static let held = "Held to it by PurePoint's checks, not by a sandbox."

    /// Of a role that names no commands.
    private static let ownShell = "It limits what the agent does through PurePoint, not its own shell and files."

    /// What holds an agent with a role to it, for its chat's header.
    static func enforcement(_ name: String) -> String { "This agent's role is \(name). \(held)" }

    /// The line under the chosen role.
    struct Note: Equatable, Sendable {
        let text: String
        /// An agent can't start in it now.
        var blocks = false
        /// It is the person's approval that is missing.
        var awaitsApproval = false
    }

    /// What to say of the role called `name`, chosen for `agent`; nil for Full, which needs no words.
    static func note(_ name: String, _ role: RoleInfo?, agent: String) -> Note? {
        if name == full { return nil }
        guard let role else { return Note(text: "There is no role \(name) here.", blocks: true) }
        if let problem = role.problem {
            return Note(text: "Its file can't be used: \(plainText(problem))", blocks: true)
        }
        let namesCommands = role.role?.namesCommands == true
        if namesCommands, agent != "claude" {
            return Note(
                text: "It names the commands an agent may run, and only Claude can be held to that.", blocks: true)
        }
        if !role.approved {
            return Note(
                text: role.approvedBefore == nil
                    ? "Nobody has approved this role yet. Read it first."
                    : "This role changed since you approved it.",
                blocks: true, awaitsApproval: true)
        }
        let says = plainText((role.role?.description ?? "").trimmingCharacters(in: .whitespacesAndNewlines))
        let how = namesCommands ? "\(ownTools(role)) \(held)" : ownShell
        return Note(text: says.isEmpty ? how : "\(says) \(how)")
    }

    /// Which of the person's own tools a role that names its commands has.
    private static func ownTools(_ role: RoleInfo) -> String {
        let tools = (role.role?.tools ?? []).map(plainText)
        return tools.isEmpty
            ? "It has none of your own tools." : "Of your own tools it has \(tools.joined(separator: ", "))."
    }

    // MARK: - What there is to approve

    /// A line of a role's file as the person reviews it.
    struct Line: Equatable, Sendable {
        /// A `gap` stands for lines that did not change.
        enum Kind: Sendable { case same, added, removed, gap }
        let kind: Kind
        var text = ""
    }

    /// How many lines that did not change are shown around those that did.
    private static let context = 2

    /// The file, or what changed in it.
    static func review(_ role: RoleInfo) -> [Line] {
        let now = lines(role.content)
        guard let before = role.approvedBefore else { return now.map { Line(kind: .same, text: plainText($0)) } }
        let all = changes(from: lines(before), to: now)
        let near = all.indices.map { at in
            all[max(0, at - context)...min(all.count - 1, at + context)].contains { $0.kind != .same }
        }
        return all.indices.compactMap { at in
            if near[at] { return Line(kind: all[at].kind, text: plainText(all[at].text)) }
            return at == 0 || near[at - 1] ? Line(kind: .gap) : nil
        }
    }

    private static func lines(_ text: String) -> [String] {
        // CRLF is one Character, so it has to be named beside the others.
        var all = text.split(omittingEmptySubsequences: false) { $0 == "\n" || $0 == "\r\n" }.map(String.init)
        if all.last == "" { all.removeLast() }
        return all
    }

    /// Every line of both, each once when both have it.
    private static func changes(from before: [String], to now: [String]) -> [Line] {
        // By their scalars: Swift calls two ways to write "é" equal, and a file that
        // changed from one to the other did change.
        let same = { (a: String, b: String) in a.unicodeScalars.elementsEqual(b.unicodeScalars) }
        let difference = now.difference(from: before, by: { same($0, $1) })
        var removed: Set<Int> = []
        var added: Set<Int> = []
        for change in difference {
            switch change {
            case .remove(let offset, _, _): removed.insert(offset)
            case .insert(let offset, _, _): added.insert(offset)
            }
        }
        var found: [Line] = []
        var (b, n) = (0, 0)
        while b < before.count || n < now.count {
            if b < before.count, removed.contains(b) {
                found.append(Line(kind: .removed, text: before[b]))
                b += 1
            } else if n < now.count, added.contains(n) {
                found.append(Line(kind: .added, text: now[n]))
                n += 1
            } else {
                found.append(Line(kind: .same, text: now[n]))
                b += 1
                n += 1
            }
        }
        return found
    }

    /// `text` with the characters written out that show nothing or move what is shown: a role's file
    /// comes with the project, and must look like what it says.
    static func plainText(_ text: String) -> String {
        var plain = String.UnicodeScalarView()
        for scalar in text.unicodeScalars {
            switch scalar.value {
            case 0x0...0x8, 0xA...0x1F, 0x7F...0x9F, 0x200B...0x200F, 0x2028...0x202E, 0x2060...0x206F, 0xFEFF:
                plain.append(contentsOf: "\\u{\(String(scalar.value, radix: 16))}".unicodeScalars)
            default: plain.append(scalar)
            }
        }
        return String(plain)
    }
}

// MARK: - The apps on a computer

/// How much agents may do with the apps on a computer (`pu_core::roles::Trust`). The names and the
/// sentences are the same wherever the app shows a level; model/computerUse.ts has the Windows app's.
nonisolated enum ComputerTrust: String, Codable, CaseIterable, Sendable {
    case off, ask, full

    var title: String {
        switch self {
        case .off: "Off"
        case .ask: "Ask me first"
        case .full: "Full"
        }
    }

    /// What comes out for an agent at a computer with this level: the stricter of it and its role's.
    func with(role: ComputerTrust?) -> ComputerTrust {
        guard let role, let mine = Self.allCases.firstIndex(of: self), let its = Self.allCases.firstIndex(of: role)
        else { return self }
        return its < mine ? role : self
    }

    /// What it means, to be read before it is chosen. `computer`: "this Mac", or a machine's name.
    func sentence(on computer: String) -> String {
        switch self {
        case .off: "Agents can’t use the apps on \(computer)."
        case .ask:
            "Agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything."
        case .full: "Agents use your apps for anything, without asking you, except where your rules say otherwise."
        }
    }
}

/// An agent or a terminal of which this computer doesn't know who is behind it (HAND-5.15).
nonisolated struct WhoseAgent: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let name: String
    /// The folder of its project; nil for one of this computer's Home.
    let project: String?
    let terminal: Bool?
    /// The phone or machine that started it, as the project's list says.
    let from: String?
    /// The phone or tablet on which the person said that it is theirs, and that can't answer for them now.
    let saidOn: String?

    enum CodingKeys: String, CodingKey {
        case id, name, project, terminal, from
        case saidOn = "said_on"
    }
}

nonisolated struct WhoseAgents: Decodable, Equatable, Sendable {
    let agents: [WhoseAgent]
    /// Those of which the person said that they aren't theirs; they can take that back.
    let notMine: [WhoseAgent]?
    /// PurePoint had a note of who is behind them, and lost it.
    let lost: Bool
    /// What the person has to do before this device can say whose they are.
    let confirmFirst: String?

    enum CodingKeys: String, CodingKey {
        case agents, lost
        case notMine = "not_mine"
        case confirmFirst = "confirm_first"
    }
}

/// "Which of these are yours?" (HAND-5.15): the same words on a Mac, an iPad and an iPhone, and in the
/// Windows app (`machinesPage.ts`), by the fixture of `MachinesPage`.
nonisolated enum WhoseWords {
    static let title = "Which of these are yours?"
    static let unknown = "PurePoint can’t tell whether only you started these agents and told them something."
    static let lost = "PurePoint lost its note of who started these agents or told them something."
    static let means =
        "Until you answer, they can't act for you under “Never ask me”, or add or change your tools and skills. Everything else goes on as before."
    static let careful =
        "Choose the ones that only you started and told something. The others stay as they are, and you aren't asked about them again. You can change that here."
    static let none = "None of These Are Mine"
    static let chosen = "The Chosen Ones Are Mine"
    static let all = "These Are All Mine"
    static let from = "started from <name>"
    static let saidOn = "you said it was yours on <name>, which can’t answer for you now"
    static let not = "You said that these aren’t yours"
    static let back = "This One Is Mine"
    static let home = "Home"
    static let agent = "Agent"
    static let terminal = "Terminal"
}

/// The level of a computer and the person's rules there, oldest first: the daemon's `computer_trust`.
nonisolated struct ComputerUse: Decodable, Equatable, Sendable {
    /// One rule, in the daemon's words: an app or a page chose the names in `about`.
    struct Rule: Decodable, Equatable, Identifiable, Sendable {
        enum Answer: String, Decodable, Sendable {
            case allow, ask, never

            var says: String {
                switch self {
                case .allow: "Allow"
                case .ask: "Ask first"
                case .never: "Never"
                }
            }
        }

        let id: String
        let answer: Answer
        let about: String
        let whose: String
        var until: Date?
        /// How often it still counts.
        var times: Int?

        private enum CodingKeys: String, CodingKey { case kept, about, whose }
        private enum KeptKeys: String, CodingKey { case id, rule }
        private enum RuleKeys: String, CodingKey { case answer, until, times }

        init(from decoder: Decoder) throws {
            let shown = try decoder.container(keyedBy: CodingKeys.self)
            let kept = try shown.nestedContainer(keyedBy: KeptKeys.self, forKey: .kept)
            let rule = try kept.nestedContainer(keyedBy: RuleKeys.self, forKey: .rule)
            id = try kept.decode(String.self, forKey: .id)
            answer = try rule.decode(Answer.self, forKey: .answer)
            until = try rule.decodeIfPresent(String.self, forKey: .until).flatMap(Self.date)
            times = try rule.decodeIfPresent(Int.self, forKey: .times)
            about = try shown.decode(String.self, forKey: .about)
            whose = try shown.decode(String.self, forKey: .whose)
        }

        static func date(_ text: String) -> Date? {
            (try? Date(text, strategy: .iso8601))
                ?? (try? Date(text, strategy: Date.ISO8601FormatStyle(includingFractionalSeconds: true)))
        }

        var says: String { answer.says }

        /// "Every agent · until 31 Dec 2026 at 18:00 · once more".
        var counts: String {
            var parts = [Self.capitalized(whose)]
            if let until { parts.append("until \(until.formatted(date: .abbreviated, time: .shortened))") }
            if let times { parts.append(times == 1 ? "once more" : "\(times) times more") }
            return parts.joined(separator: " · ")
        }

        var title: String { Self.capitalized(about) }

        static func capitalized(_ text: String) -> String { text.prefix(1).uppercased() + text.dropFirst() }
    }

    /// A tool of the person's that uses the apps on that computer.
    struct Tool: Decodable, Equatable, Sendable {
        let name: String
        /// Whether it says that it can be held to the level and the rules. Nil: it hasn't been asked.
        var held: Bool?
    }

    let trust: ComputerTrust
    let rules: [Rule]
    let tools: [Tool]
    /// Nothing on that computer asks the person.
    let neverAsk: Bool
    /// Since when, and from where, while it is on.
    let neverAskSince: NeverAsk.Since?
    /// What the person has to do before this device can turn that on: it isn't confirmed there.
    let confirmFirst: String?

    private enum CodingKeys: String, CodingKey {
        case trust, rules, tools
        case neverAsk = "never_ask"
        case neverAskSince = "never_ask_since"
        case confirmFirst = "confirm_first"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        trust = try container.decode(ComputerTrust.self, forKey: .trust)
        rules = try container.decode([Rule].self, forKey: .rules)
        tools = try container.decode([Tool].self, forKey: .tools)
        neverAsk = try container.decodeIfPresent(Bool.self, forKey: .neverAsk) ?? false
        neverAskSince = try container.decodeIfPresent(NeverAsk.Since.self, forKey: .neverAskSince)
        confirmFirst = try container.decodeIfPresent(String.self, forKey: .confirmFirst)
    }

    /// The first that a level says nothing of. While there is one, the app promises none.
    var unheld: Tool? { tools.first { $0.held == false } ?? tools.first { $0.held == nil } }

    /// Those to start once and ask. One that said no is asked again only at Off: starting it anew
    /// would end what agents do with it.
    var toAsk: [Tool] { tools.filter { $0.held == nil || ($0.held == false && trust == .off) } }

    /// What the page says of `tool`, which no level holds.
    static func notice(of tool: Tool) -> (title: String, text: String) {
        tool.held == false
            ? ("This thirdhand can’t be held to a level yet", "Your rules don’t count for it either. A newer thirdhand can be held to both. If you just updated it, start it once: choose Check again on its page in Agents & skills › Tools. That ends what agents are doing with it.")
            : ("PurePoint couldn’t ask thirdhand whether it can be held to a level", "Until it can, no level and no rule counts.")
    }
}

/// "Never ask me" (HAND-5.11): the same words wherever it is shown. The Windows app's counterpart is
/// `NEVER_ASK` in model/computerUse.ts.
nonisolated enum NeverAsk {
    static let title = "Never ask me"
    /// Beside the level, in a chat's header.
    static let chip = "Never asks"
    static let means = "Agents send, pay, publish and submit without asking you. "
        + "They also let in machines, phones and admins, and approve roles."
    static let confirm = "Never Ask Me"

    struct Since: Decodable, Equatable, Sendable {
        /// Unix seconds.
        let at: Int64
        /// What the phone or tablet was called that it was turned on from. Nil: on that computer.
        var device: String?

        /// "On since Dec 27, 2026 at 6:04 PM, turned on from “Phone”." `computer`: as in `details`.
        func says(on computer: String) -> String {
            let when = Date(timeIntervalSince1970: TimeInterval(at)).formatted(date: .abbreviated, time: .shortened)
            return "On since \(when), turned on from \(device.map { "“\(Roles.plainText($0))”" } ?? computer)."
        }
    }

    /// `computer`: "this Mac", or a machine's name.
    static func details(on computer: String) -> String {
        "It counts at once on \(computer), for everything a tool asks, not only for apps. “Ask first” means yes while it is on. "
            + "What agents let in stays when you turn this off: Settings › Machines & devices there shows it. "
            + "An agent with a role lets nobody in, and the limits of a role still count. A “Never” rule counts only where the tool says what its question is about, which an older thirdhand doesn’t. What an agent itself asks in its chat stays as it is. The audit keeps the questions it answers."
    }
}

/// A rule that the person writes for every agent, as `computer_rule_add` takes it. "Always" isn't
/// among them: it comes from a question, where the person sees what it allows. Nor is a website, while
/// thirdhand can't hold an agent to one (HAND-2.8).
nonisolated struct NewComputerRule: Encodable, Equatable, Sendable {
    static let replaces = "If you have a rule about exactly the same already, this one replaces it."

    enum Answer: String, Encodable, CaseIterable, Sendable {
        case ask, never
        var title: String { self == .ask ? "Ask first" : "Never" }
    }

    /// What a step does. The daemon has two more, which only a tool can tell.
    enum Step: String, Encodable, CaseIterable, Sendable {
        case send, delete, pay, publish, install, share, upload, keep
        case signIn = "sign_in"
        case change

        var title: String {
            switch self {
            case .send: "Send something"
            case .delete: "Delete something"
            case .pay: "Pay"
            case .publish: "Publish"
            case .install: "Install"
            case .share: "Share something"
            case .upload: "Upload files"
            case .keep: "Save on websites"
            case .signIn: "Sign in"
            case .change: "Change anything"
            }
        }

        /// What the title leaves open, below the choice.
        var meaning: String? {
            self == .keep ? "Save or create something on a web page, where other people may see it." : nil
        }
    }

    enum Place: Equatable, Sendable {
        case anywhere
        /// The system's own name for it, and what people call it.
        case app(id: String, name: String)
    }

    var answer: Answer
    /// Nil: using the place at all.
    var what: Step?
    var place: Place

    private enum CodingKeys: String, CodingKey { case answer, about }
    private enum AboutKeys: String, CodingKey { case what, app, appName = "app_name" }

    func encode(to encoder: Encoder) throws {
        var rule = encoder.container(keyedBy: CodingKeys.self)
        try rule.encode(answer, forKey: .answer)
        var about = rule.nestedContainer(keyedBy: AboutKeys.self, forKey: .about)
        try about.encodeIfPresent(what, forKey: .what)
        switch place {
        case .anywhere: break
        case .app(let id, let name):
            try about.encode(id, forKey: .app)
            try about.encode(name, forKey: .appName)
        }
    }
}

/// The two choices while a tool can't be held to a level: without it, or as it is.
nonisolated enum UnheldChoice: CaseIterable {
    case off, asItIs

    var trust: ComputerTrust { self == .off ? .off : .ask }
    var title: String { self == .off ? ComputerTrust.off.title : "On, as it is now" }

    func sentence(on computer: String) -> String {
        self == .off
            ? ComputerTrust.off.sentence(on: computer)
            : "Agents use your apps. What they ask you first is up to thirdhand, not to PurePoint. Once it can be held to a level, this is Ask me first."
    }
}

/// A project on this computer, whose roles Settings › Computer use asks for.
nonisolated struct RoleProject: Hashable, Sendable {
    let root: String
    let name: String
}

/// A role in Settings › Computer use, and the project it was read in, through which it is changed.
nonisolated struct ListedRole: Identifiable, Equatable, Sendable {
    let role: RoleInfo
    let projectRoot: String
    /// Where its file is, in words.
    let place: String

    var id: String { "\(role.place ?? ""):\(role.place == "project" ? projectRoot : ""):\(role.name)" }
    var isBuiltIn: Bool { role.place == "built_in" }

    /// "Only in shop-app · Uploads the app".
    var about: String {
        let says = Roles.plainText((role.role?.description ?? "").trimmingCharacters(in: .whitespacesAndNewlines))
        return says.isEmpty ? place : "\(place) · \(says)"
    }

    /// What stands in the way of a role, in place of what comes out for it.
    struct Trouble: Equatable, Sendable {
        let title: String
        let text: String
        /// The button that shows what there is to approve. Nil: the file has a mistake.
        var look: String?
    }

    var trouble: Trouble? {
        if let problem = role.problem {
            return Trouble(title: "This file can’t be used.", text: ComputerUse.Rule.capitalized(Roles.plainText(problem)))
        }
        if role.approved { return nil }
        let text = "No agent can start in it until you approve it."
        return role.approvedBefore == nil
            ? Trouble(title: "You haven’t approved it yet.", text: text, look: "Look at it…")
            : Trouble(title: "Changed since you approved it.", text: text, look: "Look at the change…")
    }

    /// Every role once: the person's own, by name, then the built-in ones. None at all without one of
    /// their own. Full isn't listed: it is what an agent without a role has.
    static func all(_ answers: [(project: RoleProject, roles: [RoleInfo])]) -> [ListedRole] {
        var seen: Set<String> = []
        let found = answers.flatMap { project, roles in
            roles.filter { $0.name != Roles.full }.map { role in
                let place =
                    switch role.place {
                    case "built_in": "Built in"
                    case "project": "Only in \(project.name)"
                    default: "Every project"
                    }
                return ListedRole(role: role, projectRoot: project.root, place: place)
            }
        }.filter { seen.insert($0.id).inserted }
        let own = found.filter { !$0.isBuiltIn }.sorted { ($0.role.name, $0.place) < ($1.role.name, $1.place) }
        return own.isEmpty ? [] : own + found.filter(\.isBuiltIn)
    }
}

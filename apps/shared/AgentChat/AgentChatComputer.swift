import Foundation
import Observation

// What a chat's header shows of the apps on the computer (HAND-5.7): how much its agent may do with
// them, and which it is using now. The Windows app's counterparts are state/chatComputer.ts and
// model/computerUse.ts.

/// How much a chat's agent may do with the apps on the computer it runs on
/// (`pu_core::protocol::ComputerLevel`).
nonisolated struct ComputerLevel: Decodable, Equatable, Sendable {
    /// What comes out: the strictest of the computer, the agent's role and the roles above it.
    let trust: ComputerTrust
    /// What the computer allows.
    let computer: ComputerTrust
    /// The role that allows less than the computer.
    var role: String? = nil

    /// Why the agent has its level. `name`: "this Mac", or a machine's name.
    func why(on name: String) -> String {
        guard let role else { return "That is the level of \(name)." }
        let start = name.prefix(1).uppercased() + name.dropFirst()
        // A machine keeps the name it was given.
        return "\(name.hasPrefix("this ") ? start : name) allows \(computer.title), and the role \(role) \(trust.title). The stricter one counts."
    }
}

/// An app that an agent is using through a tool. The agent named it.
nonisolated struct AppInUse: Decodable, Equatable, Sendable {
    let app: String
    /// The machine it is on; nil for the one the agent runs on.
    var machine: String? = nil
}

/// The daemon's `conversation_computer`.
nonisolated struct ChatComputerAnswer: Decodable, Equatable, Sendable {
    /// Names what it says: asked with it, the daemon answers once that changed.
    let revision: String
    /// Nil while no level can be promised.
    var level: ComputerLevel? = nil
    let using: [AppInUse]
    /// Nothing on that computer asks the person.
    let neverAsk: Bool
    /// What the person has to do before this device can answer for them there: it isn't confirmed.
    let confirmFirst: String?

    private enum CodingKeys: String, CodingKey {
        case revision, level, using
        case neverAsk = "never_ask"
        case confirmFirst = "confirm_first"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        revision = try container.decode(String.self, forKey: .revision)
        level = try container.decodeIfPresent(ComputerLevel.self, forKey: .level)
        using = try container.decode([AppInUse].self, forKey: .using)
        neverAsk = try container.decodeIfPresent(Bool.self, forKey: .neverAsk) ?? false
        confirmFirst = try container.decodeIfPresent(String.self, forKey: .confirmFirst)
    }
}

/// The computer isn't the one this device is connected to. One that relays for the device would read
/// the answer too, so the computer refuses it that way, and it isn't asked.
nonisolated struct ComputerIsRelayed: Error {}

/// One chat's level and the apps in use, followed while the chat is on screen.
@MainActor
@Observable
final class AgentChatComputer {
    /// Asks the daemon that runs the agent. Nil: it doesn't tell this app.
    typealias Ask = (_ after: String?) async throws -> ChatComputerAnswer?

    private(set) var level: ComputerLevel?
    private(set) var using: [AppInUse] = []
    /// Nothing on the computer asks the person, whatever the level.
    private(set) var neverAsks = false
    /// What the person has to do before a question that only they can answer can be answered from here.
    private(set) var confirmFirst: String?
    /// The computer the agent runs on: "this Mac", or a machine's name.
    private(set) var name = "this Mac"
    /// Shows Settings › Computer use; nil where this app doesn't have it.
    @ObservationIgnored var openSettings: (() -> Void)?
    /// Where "Never ask me" is changed, in an app without that page; nil otherwise.
    @ObservationIgnored var changedIn: String?

    /// After a lost connection, and to look whether the device is connected to that computer by now.
    @ObservationIgnored private let again: Duration
    /// A step takes a moment and the next one follows: the line stays between them.
    @ObservationIgnored private let stays: Duration
    @ObservationIgnored private var agent: AnyHashable?
    @ObservationIgnored private var clearing: Task<Void, Never>?

    init(again: Duration = .seconds(5), stays: Duration = .seconds(4)) {
        self.again = again
        self.stays = stays
    }

    /// What the header shows. At Off the agent doesn't have the apps, and there is nothing to say.
    var shownLevel: ComputerLevel? { level?.trust == .off ? nil : level }

    /// What the header says: "Ask me first", "Full · Never asks" or "Never asks"; nil for nothing.
    var headline: String? {
        let words = [shownLevel?.trust.title, neverAsks ? NeverAsk.chip : nil].compactMap(\.self)
        return words.isEmpty ? nil : words.joined(separator: " · ")
    }

    /// "Safari on this Mac", for each app in use; nil when there is none.
    var appsInUse: String? {
        using.isEmpty ? nil : using.map { "\(Roles.plainText($0.app)) on \($0.machine ?? name)" }.joined(separator: " and ")
    }

    /// Keeps up with one agent until its task ends or the daemon says that this isn't for this app.
    /// `ask` nil: nothing is asked.
    func follow(_ agent: AnyHashable, on name: String, ask: Ask?) async {
        if self.agent != agent { show(nil) }
        self.agent = agent
        self.name = name
        guard let ask else { return show(nil) }
        var after: String?
        while !Task.isCancelled {
            do {
                let answer = try await ask(after)
                guard !Task.isCancelled else { return }
                show(answer)
                guard let answer else { return }
                after = answer.revision
            } catch {
                guard !Task.isCancelled else { return }
                show(nil)
                after = nil
                try? await Task.sleep(for: again)
            }
        }
    }

    private func show(_ answer: ChatComputerAnswer?) {
        clearing?.cancel()
        clearing = nil
        if level != answer?.level { level = answer?.level }
        if neverAsks != (answer?.neverAsk ?? false) { neverAsks.toggle() }
        if confirmFirst != answer?.confirmFirst { confirmFirst = answer?.confirmFirst }
        let next = answer?.using ?? []
        guard next.isEmpty, level != nil, !using.isEmpty else {
            if using != next { using = next }
            return
        }
        clearing = Task { [weak self, stays] in
            try? await Task.sleep(for: stays)
            if !Task.isCancelled { self?.using = [] }
        }
    }
}

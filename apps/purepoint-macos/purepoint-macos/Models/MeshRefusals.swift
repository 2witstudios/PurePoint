import Foundation

/// The mesh members' names by ID, so a refusal can name the machine it is about. Filled from the
/// roster on a Mac and from the signed policy on a phone.
nonisolated enum MeshNames {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var names: [String: String] = [:]

    static func register(_ name: String, memberId: String) {
        lock.withLock { names[memberId] = name }
    }

    /// A member's name, nil when it is not known.
    static func name(memberId: String) -> String? {
        lock.withLock { names[memberId] }
    }
}

extension MeshErrors {
    /// A daemon error as one line, for the typed reply's message: the C43 `line`, naming the
    /// computer by the roster name of the relay-set `detail.member_id` (ruling 12), else the daemon's
    /// own message (an older daemon, another code, a Devices-only code). The detail itself stays on
    /// the reply for structured use (Grant…, greying).
    nonisolated static func describe(code: String, message: String, detail: Detail?) -> String {
        let name = detail?.memberId.flatMap { MeshNames.name(memberId: $0) }
        guard let line = line(code: code, computerName: name, detail: detail) else { return message }
        if let detail { MeshRefusals.record(MeshRefusals.Refusal(line: line, code: code, detail: detail)) }
        return line
    }
}

/// The refusals lately decoded, by the line each reads as, so a toast showing one can offer
/// Grant… (ruling 17): the reply's message travels as text to wherever the app shows it.
nonisolated enum MeshRefusals {
    struct Refusal: Equatable, Sendable {
        let line: String
        let code: String
        let detail: MeshErrors.Detail
    }

    static let capacity = 16
    private static let lock = NSLock()
    nonisolated(unsafe) private static var recent: [Refusal] = []

    static func record(_ refusal: Refusal) {
        lock.withLock {
            recent.removeAll { $0.line == refusal.line }
            recent.append(refusal)
            if recent.count > capacity { recent.removeFirst(recent.count - capacity) }
        }
    }

    /// The latest refusal whose line `message` shows, alone or inside a longer message.
    static func find(in message: String) -> Refusal? {
        lock.withLock { recent.last { message.contains($0.line) } }
    }

    static func resetForTesting() {
        lock.withLock { recent = [] }
    }
}

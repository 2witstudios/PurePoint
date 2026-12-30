import Foundation
import Observation

/// A connection of its own to one machine, for as long as its page is open: connecting a phone isn't
/// taken through another one.
nonisolated struct SigningLink: Sendable {
    /// The machine's answer, within that many seconds.
    let ask: @Sendable (DaemonRequest, Double) async throws -> DaemonResponse
    let close: @Sendable () -> Void
}

/// Connects this device to a tool on a Windows PC that takes answers it signs: thirdhand's contract,
/// part 7, "Connecting a phone".
@MainActor
@Observable
final class PhoneConnecting {
    enum Phase: Equatable {
        case opening
        /// The machine can't be asked, and why.
        case failed(String)
        /// More than one tool there takes answers.
        case choosing([String])
        /// `code`: of the key that the tool `entry` lists; nil while it lists none. Connecting is with that
        /// same tool, so the code and what Connect means can't come apart.
        case ready(entry: String, code: [String]?)
        /// The person compares this code with what the PC shows.
        case comparing([String])
    }

    private(set) var phase = Phase.opening
    /// What came of the last try.
    private(set) var note: String?
    let machine: String
    let name: String

    @ObservationIgnored private let device: String
    @ObservationIgnored private let keys: any SigningKeyStore
    @ObservationIgnored private let open: () async throws -> SigningLink
    @ObservationIgnored private var link: SigningLink?
    @ObservationIgnored private var isClosed = false
    /// Keys whose connecting hasn't ended: no list says anything of them yet. The app's, not the page's.
    private static var underWay: Set<String> = []

    /// The tool there holds the code up for 5 minutes, and the daemon waits 15 seconds longer.
    static let patience: Double = 5 * 60 + 30
    static let longestName = 40

    /// `device`: the name this device has in the mesh, which tells two phones apart.
    init(
        machine: String, name: String, device: String, keys: any SigningKeyStore,
        open: @escaping () async throws -> SigningLink
    ) {
        (self.machine, self.name, self.keys, self.open) = (machine, name, keys, open)
        self.device = Self.fitted(device)
    }

    /// Counted as the PC counts: a person's idea of a character can hold many.
    static func fitted(_ name: String) -> String {
        let short = String(String.UnicodeScalarView(name.unicodeScalars.prefix(longestName)))
        let trimmed = short.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Phone" : trimmed
    }

    func start() async {
        guard !isClosed else { return }
        link?.close()
        link = nil
        (phase, note) = (.opening, nil)
        do {
            let link = try await open()
            guard !isClosed, !Task.isCancelled else { return link.close() }
            self.link = link
            guard case let .computerTrust(use) = try await answer(.computerTrust, 10) else { throw unexpected }
            var takes: [String] = []
            var failure: Error?
            for tool in use.tools {
                do {
                    _ = try await listed(by: tool.name)
                    takes.append(tool.name)
                } catch { failure = error }
            }
            guard !isClosed else { return }
            switch takes.count {
            case 0: phase = .failed(failure.map(\.localizedDescription) ?? "No tool on \(name) uses its apps. Set up thirdhand there first.")
            case 1: await look(at: takes[0])
            default: phase = .choosing(takes)
            }
        } catch {
            if !isClosed { phase = .failed(error.localizedDescription) }
        }
    }

    /// Only while the tools stand there: a second tap finds them gone.
    func choose(_ entry: String) async {
        guard case .choosing = phase else { return }
        phase = .opening
        await look(at: entry)
    }

    /// Whether the tool lists this device now.
    private func look(at entry: String) async {
        do {
            let known = try await listed(by: entry)
            if !isClosed { phase = .ready(entry: entry, code: known.first?.code) }
        } catch {
            if !isClosed { phase = .failed(error.localizedDescription) }
        }
    }

    /// This device's keys that the tool `entry` lists, the newest first. Those that it doesn't are of no
    /// use any more, but only if nothing was under way for them before it was asked.
    private func listed(by entry: String) async throws -> [SigningKey] {
        let place = SigningPlace(machine: machine, entry: entry)
        let settled = try keys.all(for: place).filter { !Self.underWay.contains($0.id) }
        guard case let .ownToolPhones(ids) = try await answer(.ownToolPhones(entry: entry), 15) else { throw unexpected }
        try keys.remove(settled.map(\.id).filter { !ids.contains($0) })
        return try keys.all(for: place).filter { ids.contains($0.id) }
    }

    /// One try, with a key of its own. The keys from before stay until the PC no longer lists them.
    func connect() async {
        guard case .ready(let entry, _) = phase else { return }
        note = nil
        let key: SigningKey
        do {
            key = try keys.make(for: SigningPlace(machine: machine, entry: entry), name: name)
        } catch {
            note = error.localizedDescription
            return
        }
        phase = .comparing(key.code)
        Self.underWay.insert(key.id)
        let said: String
        do {
            defer { Self.underWay.remove(key.id) }
            let request = DaemonRequest.ownToolPhoneConnect(entry: entry, key: Base64URL.encode(key.point), name: device)
            guard case let .ownToolPhone(answer) = try await answer(request, Self.patience) else { throw unexpected }
            if !answer.connected { try? keys.remove([key.id]) }
            said = answer.connected
                ? "\(name) says that it’s connected. thirdhand’s settings there show the same code."
                : Self.tells(answer.why, on: name)
        } catch {
            // It isn't known what the PC did, so the key stays until its next list.
            guard !isClosed else { return }
            phase = .failed("\(error.localizedDescription) It isn’t known whether this device was connected.")
            return
        }
        guard !isClosed else { return }
        await look(at: entry)
        note = said
    }

    /// The page is gone. The PC then ends what is under way.
    func close() {
        isClosed = true
        link?.close()
        link = nil
    }

    /// The tool's word for why it didn't connect, in a person's.
    static func tells(_ why: String?, on name: String) -> String {
        switch why {
        case "not-open": "On \(name), press “Connect a phone” in thirdhand’s settings first. Then connect here."
        case "refused": "Nothing was connected. The code that was chosen on \(name) wasn’t this one, or it was closed there."
        case "busy": "\(name) is looking at another phone’s code. Try again after that."
        case "time": "The 5 minutes are over. Press “Connect a phone” on \(name) once more."
        case "locked": "\(name) was locked meanwhile. Unlock it, and press “Connect a phone” once more."
        default: "\(name) didn’t take this device’s key. Update PurePoint and thirdhand there."
        }
    }

    private var unexpected: AgentControlFailure { AgentControlFailure(message: "\(name) sent an unexpected answer.") }

    private func answer(_ request: DaemonRequest, _ seconds: Double) async throws -> DaemonResponse {
        guard let link else { throw CancellationError() }
        let reply = try await link.ask(request, seconds)
        if case let .error(code, message, _) = reply {
            throw AgentControlFailure(message: MeshErrors.refusalText(code: code, message: message), code: code)
        }
        return reply
    }
}

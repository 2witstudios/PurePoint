import Foundation
import Observation

/// One question that this device shows and signs the answer to: thirdhand's contract, part 7, "The
/// phone". It is fetched once, and what is signed is what was shown.
@MainActor
@Observable
final class SignedAnswering: Identifiable {
    enum Phase: Equatable {
        case loading
        /// It can't be shown, and why. No is still an answer.
        case unreadable(String)
        case shown
        /// The device asks the person whether it's them.
        case signing
        case sending
        case sent
        /// Nothing counts any more, and why.
        case over(String)
    }

    /// How the chat's machine is asked.
    struct Channel {
        /// Throws `AgentControlFailure` where the daemon refuses.
        let fetch: () async throws -> SignedQuestionPayload
        /// The word, the public point and the signature.
        let send: (String, String, String) async throws -> Void
    }

    let id: String
    private(set) var phase = Phase.loading {
        didSet { if phase == .shown { stopIfOver() } }
    }
    /// Why the last yes didn't go through, while the question is still open.
    private(set) var note: String?
    private(set) var question: SignedQuestion?
    /// PurePoint's word, and not the question's.
    private(set) var asked: (entry: String, machine: String)?
    /// This device's key for it; nil while it can only say no.
    private(set) var key: SigningKey?
    /// Why it has none.
    private(set) var keyless: String?
    /// The end of the text was in view.
    private(set) var sawEnd = false

    @ObservationIgnored private let channel: Channel
    @ObservationIgnored private let keys: any SigningKeyStore
    @ObservationIgnored private var prompt: SigningPrompt?
    @ObservationIgnored private var text = ""
    /// Why it was over while an answer was on its way: the machine's word on that comes first.
    @ObservationIgnored private var overMeanwhile: String?

    nonisolated static let ended = "This question has ended."

    init(id: String, channel: Channel, keys: any SigningKeyStore) {
        (self.id, self.channel, self.keys) = (id, channel, keys)
    }

    func load() async {
        guard phase == .loading else { return }
        do {
            let came = try await channel.fetch()
            guard phase == .loading else { return }
            asked = (came.entry, came.machine)
            guard let question = SignedQuestion(text: came.question) else {
                phase = .unreadable("This question isn’t in a form that this app knows, so it can’t be shown. Update PurePoint, or answer on the PC.")
                return
            }
            text = came.question
            find(among: came.keys)
            self.question = question
            phase = .shown
        } catch {
            guard phase == .loading else { return }
            phase = Self.isGone(error) ? .over(Self.ended) : .unreadable("The question couldn’t be loaded.")
        }
    }

    /// The newest of this device's keys among `ids`. No PC lists the key of another one: a list with keys
    /// for two of them isn't honest, and gets no signature.
    private func find(among ids: [String]) {
        do {
            let mine = try keys.all().filter { ids.contains($0.id) }.sorted { $0.made > $1.made }
            if Set(mine.map(\.place)).count > 1 {
                keyless = "This question names keys that this device made for different PCs. No PC does that, so don’t trust it."
            } else if let newest = mine.first {
                key = newest
            } else {
                keyless = "This device isn’t connected to that PC, or isn’t any more. Connect it under Devices, or answer on the PC."
            }
        } catch {
            keyless = error.localizedDescription
        }
    }

    /// Both names, where the question says that it is from another PC than the one that the person
    /// connected this device to. They can differ honestly, so it is only told.
    var differs: (says: String, connected: String)? {
        guard let question, let key, question.computer.lowercased() != key.name.lowercased() else { return nil }
        return (question.computer, key.name)
    }

    func reachedEnd() { sawEnd = true }

    var mayAllow: Bool { phase == .shown && sawEnd && key != nil }

    func allow(_ word: SignedQuestion.Allow) async {
        guard mayAllow, let question, let key, question.offers.contains(word) else { return }
        note = nil
        phase = .signing
        let prompt = SigningPrompt()
        self.prompt = prompt
        let data = question.signs(word)
        let keys = keys
        let signature: Data
        do {
            // It blocks for as long as the person takes.
            signature = try await Task.detached { try keys.sign(data, with: key, asking: prompt) }.value
        } catch {
            guard phase == .signing else { return }
            self.prompt = nil
            note = (error as? SigningKeyFailure)?.localizedDescription ?? "Nothing was sent: it wasn’t confirmed that this is you."
            phase = .shown
            return
        }
        self.prompt = nil
        guard phase == .signing else { return }
        // The same question has to be open still. Without an answer to that, it counts as over.
        guard let now = try? await channel.fetch(), now.question == text, phase == .signing else {
            if phase == .signing { phase = .over(Self.ended) }
            return
        }
        phase = .sending
        do {
            try await channel.send(word.rawValue, Base64URL.encode(key.point), Base64URL.encode(signature))
            if phase == .sending { phase = .sent }
        } catch {
            guard phase == .sending else { return }
            if Self.isGone(error) { return phase = .over(Self.ended) }
            // Never the machine's own words: here they would stand beside the yes as if the app said them.
            note = (error as? AgentControlFailure)?.code != nil
                ? "The PC didn’t take this answer. The question is still open." : "It isn’t known whether your answer arrived."
            phase = .shown
        }
    }

    /// The question is over, or the person has closed it: what wasn't sent yet never is.
    func end(_ why: String = SignedAnswering.ended) {
        prompt?.end()
        prompt = nil
        switch phase {
        case .sent, .over: return
        case .sending: overMeanwhile = why
        default: phase = .over(why)
        }
    }

    /// The person closes it. It ends at once, and not only when the view has gone: a yes they have just
    /// confirmed isn't sent any more.
    func close(_ dismiss: () -> Void) {
        end()
        dismiss()
    }

    private func stopIfOver() {
        if let overMeanwhile { phase = .over(overMeanwhile) }
    }

    private static func isGone(_ error: Error) -> Bool { (error as? AgentControlFailure)?.code == "NOT_FOUND" }
}

/// A chat whose requests can stand in for such a question.
@MainActor
protocol SignedAnswerChat: AnyObject {
    var agentID: String { get }
    var snapshot: ConversationSnapshot? { get }
    /// Whether this device may say no in it. A signed yes needs no more than to see it.
    var canAct: Bool { get }
    func ask(_ request: DaemonRequest) async throws -> DaemonResponse
    func respond(to request: ConversationRequest, decision: ConversationDecision)
}

extension SignedAnswerChat {
    func channel(for requestId: String) -> SignedAnswering.Channel {
        let agent = agentID
        return SignedAnswering.Channel(
            fetch: { [weak self] in
                guard let self else { throw CancellationError() }
                let reply = try await self.told(.conversationSigned(agentId: agent, requestId: requestId))
                guard case let .conversationSigned(question) = reply else { throw AgentControlFailure(message: "The machine sent an unexpected answer.") }
                return question
            },
            send: { [weak self] allow, key, signature in
                guard let self else { throw CancellationError() }
                _ = try await self.told(.conversationSign(
                    agentId: agent, requestId: requestId, allow: allow, key: key, signature: signature))
            })
    }

    private func told(_ request: DaemonRequest) async throws -> DaemonResponse {
        let reply = try await ask(request)
        if case let .error(code, message, _) = reply {
            throw AgentControlFailure(message: MeshErrors.refusalText(code: code, message: message), code: code)
        }
        return reply
    }
}

extension PhoneConversation: SignedAnswerChat {
    var agentID: String { scope.agent }
}

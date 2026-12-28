#if os(macOS)
import Foundation

/// Finds out at the app's start whether the daemon takes this app's proof (`AppProof`).
nonisolated extension AppProof {
    /// Asks the daemon whether it takes this app's proof, so that the person hears of it before their
    /// answer is refused. Run for each daemon that the app finds. A daemon that is gone says nothing.
    @MainActor
    static func check() async {
        let client = DaemonEndpoint.local.makeClient()
        guard var answer = try? await client.send(.appProof) else { return }
        if failure(in: answer) != nil {
            // Once more before anyone is told: a Mac that has just started can be too slow the first time.
            try? await Task.sleep(for: .seconds(2))
            guard let again = try? await client.send(.appProof) else { return }
            answer = again
        }
        AgentChatAppProof.shared.failure = failure(in: answer)
    }

    /// Why `answer`, given after the proof, still refuses it.
    static func failure(in answer: DaemonResponse) -> String? {
        guard case .error(let code, let message, let detail) = answer, ["APP_ONLY", "PERSON_ONLY"].contains(code)
        else { return nil }
        // Still asked for, it was never sent.
        return detail?.unproven ?? (detail?.prove == nil ? message : "its proof can’t reach the daemon")
    }
}
#endif

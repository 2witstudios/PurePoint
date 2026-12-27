#if os(macOS)
import Foundation

/// Finds out at the app's start whether the daemon takes this app's proof (`AppProof`).
nonisolated extension AppProof {
    /// Asks the daemon whether it takes this app's proof, so that the person hears of it before their
    /// answer is refused. Run for each daemon that the app finds. A daemon that is gone says nothing.
    @MainActor
    static func check() async {
        guard let answer = try? await DaemonEndpoint.local.makeClient().send(.appProof) else { return }
        AgentChatAppProof.shared.failure = failure(in: answer)
    }

    /// Why `answer`, given after the proof, still refuses it.
    static func failure(in answer: DaemonResponse) -> String? {
        guard case .error("APP_ONLY", let message, let detail) = answer else { return nil }
        // Still asked for, it was never sent.
        return detail?.unproven ?? (detail?.prove == nil ? message : "its proof can’t reach the daemon")
    }
}
#endif

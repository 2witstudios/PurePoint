#if os(iOS)
import SwiftUI

/// What agents may do with the apps on one machine, and the person's rules there (HAND-5.7): only to
/// look, but for "Never ask me". No level is shown where none can be promised.
struct MachineComputerUse: View {
    let current: ComputerUse
    let name: String
    /// Asks that machine; what it answers comes back through `current`.
    let set: (Bool) async throws -> Void
    @State private var failure: String?
    @State private var isChanging = false

    var body: some View {
        NeverAskCard(
            isOn: current.neverAsk, since: current.neverAskSince, computer: name, isChanging: isChanging, failure: failure,
            confirmFirst: current.confirmFirst
        ) { on in
            isChanging = true
            do {
                try await set(on)
                failure = nil
            } catch { failure = error.localizedDescription }
            isChanging = false
        }
        if !current.tools.isEmpty, current.unheld == nil {
            VStack(alignment: .leading, spacing: 8) {
                SettingsCard(title: "Apps on \(name)") {
                    ForEach(ComputerTrust.allCases, id: \.self) { trust in
                        ComputerLevelRow(
                            id: trust.rawValue, title: trust.title, sentence: trust.sentence(on: name),
                            isChosen: trust == current.trust)
                    }
                }
                SettingsCaption("You can change the level only in PurePoint on \(name).")
            }
            if !current.rules.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    SettingsCard(title: "Your rules on \(name)") {
                        ForEach(current.rules) { ComputerRuleRow(rule: $0) }
                    }
                    SettingsCaption("They count at every level. If two rules disagree, the stricter one counts.")
                }
            }
        }
    }
}

/// Reads it while the machine's page is on screen. The machine tells it only to an iPad that is
/// connected to it and may answer its agents' questions; what it doesn't say, or no longer says, is nil.
struct MachineComputerUseReader: ViewModifier {
    let machine: MachineState?
    @Binding var current: ComputerUse?
    @Environment(\.scenePhase) private var scenePhase

    private struct Asked: Equatable {
        let machine: String?
        let isShown: Bool
        let isRunning: Bool
    }

    func body(content: Content) -> some View {
        content.task(
            id: Asked(
                machine: machine?.machine.meshMemberId, isShown: scenePhase == .active,
                isRunning: machine?.state.isDaemonRunning == true)
        ) { await follow() }
    }

    private func follow() async {
        current = nil
        guard scenePhase == .active, let machine, machine.state.isDaemonRunning else { return }
        let client = machine.endpoint.makeClient()
        // One answer that is late or lost takes nothing off the screen.
        var missed = false
        while !Task.isCancelled {
            // Another machine would relay it, and read it too.
            let isDirect = MeshMachineSessions.shared.isOpen(to: machine.machine.meshMemberId)
            let answer = isDirect ? try? await ReplyDeadline.within(8) { try await client.send(.computerTrust) } : nil
            guard !Task.isCancelled else { return }
            switch answer {
            case .computerTrust(let use)?:
                missed = false
                if current != use { current = use }
            case nil:
                if missed || !isDirect { current = nil }
                missed = true
            default: return current = nil
            }
            try? await Task.sleep(for: .seconds(15))
        }
    }
}
#endif

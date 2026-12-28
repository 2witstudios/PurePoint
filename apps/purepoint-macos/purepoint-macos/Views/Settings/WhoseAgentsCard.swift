import SwiftUI

/// "Which of these are yours?" (HAND-5.15): the agents and terminals on a machine of which PurePoint
/// doesn't know who is behind them, for the person to say which are theirs. Nothing while there are none,
/// so the page around it is what reads them (`WhoseAgentsState.follow`).
struct WhoseAgentsCard: View {
    let state: WhoseAgentsState

    var body: some View {
        if let open = state.open { card(open) }
    }

    private func card(_ open: WhoseAgents) -> some View {
        SettingsCard(title: WhoseWords.title) {
            SettingsCardSection {
                Text(verbatim: "\(open.why) \(WhoseWords.means)").foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if let first = open.confirmFirst {
                    Text(verbatim: first).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("whose-agents-confirm-first")
                }
                if let failure = state.failure {
                    Text(verbatim: failure).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            SettingsCardSection {
                ForEach(open.agents) { agent in
                    Toggle(isOn: Binding(
                        get: { state.chosen.contains(agent.id) },
                        set: { if $0 { state.chosen.insert(agent.id) } else { state.chosen.remove(agent.id) } })
                    ) {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(verbatim: Roles.plainText(agent.name))
                            Text(verbatim: agent.about).font(.system(size: 11)).foregroundStyle(.secondary)
                                .textSelection(.enabled)
                        }
                        .fixedSize(horizontal: false, vertical: true)
                    }
                    #if os(macOS)
                    .toggleStyle(.checkbox)
                    #endif
                    // That none of them is theirs, it can say all the same.
                    .disabled(state.isSaving || open.confirmFirst != nil)
                }
                Button(open.answer(open.agents.count { state.chosen.contains($0.id) })) {
                    Task { await state.answer() }
                }
                .buttonStyle(SettingsButtonStyle()).disabled(state.isSaving)
                .accessibilityIdentifier("whose-agents-answer")
                Text(WhoseWords.careful).font(.system(size: 11)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(.system(size: 12.5))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("whose-agents")
    }
}

#if os(iOS)
/// Reads it while the machine's page is on screen. The machine tells it only to an iPad that is connected
/// to it and may answer its agents' questions.
struct WhoseAgentsReader: ViewModifier {
    let machine: MachineState?
    @Binding var state: WhoseAgentsState?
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
        ) {
            state = nil
            guard scenePhase == .active, let machine, machine.state.isDaemonRunning else { return }
            let client = machine.endpoint.makeClient()
            let reading = WhoseAgentsState { request in
                // Only the machine itself: another one can't say this for the person.
                guard MeshMachineSessions.shared.isOpen(to: machine.machine.meshMemberId) else { throw ComputerIsRelayed() }
                return try await ReplyDeadline.within(8) { try await client.send(request) }
            }
            state = reading
            await reading.follow()
        }
    }
}
#endif

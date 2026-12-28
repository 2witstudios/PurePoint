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
            if let first = open.confirmFirst {
                SettingsCardSection {
                    Text(verbatim: first).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("whose-agents-confirm-first")
                }
            }
            if let failure = state.failure {
                SettingsCardSection {
                    Text(verbatim: failure).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if !open.agents.isEmpty { asked(open) }
            if let said = open.notMine, !said.isEmpty { notMine(said, open) }
        }
        .font(.system(size: 12.5))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("whose-agents")
    }

    @ViewBuilder private func asked(_ open: WhoseAgents) -> some View {
        SettingsCardSection {
            Text(verbatim: "\(open.why) \(WhoseWords.means)").foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        SettingsCardSection {
            ForEach(open.agents) { agent in
                Toggle(isOn: Binding(
                    get: { state.chosen.contains(agent.id) },
                    set: { if $0 { state.chosen.insert(agent.id) } else { state.chosen.remove(agent.id) } })
                ) { name(agent) }
                #if os(macOS)
                .toggleStyle(.checkbox)
                #endif
                .disabled(state.isSaving || open.confirmFirst != nil)
            }
            Button(open.answer(open.agents.count { state.chosen.contains($0.id) })) {
                Task { await state.answer() }
            }
            .buttonStyle(SettingsButtonStyle()).disabled(state.isSaving || open.confirmFirst != nil)
            .accessibilityIdentifier("whose-agents-answer")
            Text(WhoseWords.careful).font(.system(size: 11)).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    /// The way back from "None of These Are Mine".
    private func notMine(_ said: [WhoseAgent], _ open: WhoseAgents) -> some View {
        SettingsCardSection {
            DisclosureGroup("\(WhoseWords.not) (\(said.count))") {
                ForEach(said) { agent in
                    HStack {
                        name(agent)
                        Spacer(minLength: 8)
                        Button(WhoseWords.back) { Task { await state.takeBack(agent) } }
                            .buttonStyle(SettingsButtonStyle()).disabled(state.isSaving || open.confirmFirst != nil)
                            .accessibilityIdentifier("whose-agents-back-\(agent.id)")
                    }
                }
            }
            .accessibilityIdentifier("whose-agents-not-mine")
        }
    }

    private func name(_ agent: WhoseAgent) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(verbatim: Roles.plainText(agent.name))
            Text(verbatim: agent.about).font(.system(size: 11)).foregroundStyle(.secondary).textSelection(.enabled)
        }
        .fixedSize(horizontal: false, vertical: true)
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

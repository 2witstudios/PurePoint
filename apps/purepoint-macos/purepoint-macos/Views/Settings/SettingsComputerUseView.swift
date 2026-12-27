#if os(macOS)
import SwiftUI

/// Settings › Computer use (HAND-5.7): how much agents may do with the apps on this computer, and the
/// person's own rules.
struct SettingsComputerUseView: View {
    @Environment(AppState.self) private var appState
    /// Full waits for a yes of its own.
    @State private var confirmsFull = false

    var body: some View {
        let state = appState.computerUseState
        VStack(alignment: .leading, spacing: 16) {
            if let failure = state.failure {
                SettingsNotice(
                    title: failure.isChange ? "That wasn’t saved" : "Couldn’t read this setting", text: failure.message
                ) {
                    Button("Try again") { Task { await state.retry() } }
                        .buttonStyle(SettingsButtonStyle()).padding(.top, 4)
                }
                .accessibilityIdentifier("computer-use-failure")
            }
            if let current = state.current {
                levels(current.trust, state)
                rules(current.rules, state)
            } else if state.failure == nil {
                ProgressView().controlSize(.small).accessibilityLabel("Loading")
            }
        }
        .task(id: ObjectIdentifier(state)) { await state.load() }
        .sheet(isPresented: $confirmsFull) { ConfirmFullSheet { await state.choose(.full) } }
    }

    // MARK: - The level

    private func levels(_ chosen: ComputerTrust, _ state: ComputerUseState) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsCard(title: "Apps on this Mac") {
                ForEach(ComputerTrust.allCases, id: \.self) { trust in
                    ComputerTrustRow(trust: trust, isChosen: trust == chosen) {
                        guard trust != chosen else { return }
                        if trust == .full { confirmsFull = true } else { Task { await state.choose(trust) } }
                    }
                }
                .disabled(state.isChanging)
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("How much agents may do")
            caption("Counts at once, for every agent. Choosing less also stops what agents are doing in your apps now.")
        }
    }

    // MARK: - The rules

    private func rules(_ rules: [ComputerUse.Rule], _ state: ComputerUseState) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsCard(title: "Your rules") {
                if rules.isEmpty {
                    SettingsCardSection {
                        Text("No rules yet. When an agent asks, “Always” and “Never” add one here.")
                            .font(.system(size: 12.5)).foregroundStyle(.secondary)
                    }
                }
                ForEach(rules) { rule in
                    ComputerRuleRow(rule: rule) { Task { await state.remove(ruleId: rule.id) } }
                }
                .disabled(state.isChanging)
            }
            caption("They count at every level. If two rules disagree, the stricter one counts.")
        }
    }

    private func caption(_ text: String) -> some View {
        Text(text).font(.system(size: 11.5)).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 2)
    }
}

/// One level, with what it means in view before it is chosen.
private struct ComputerTrustRow: View {
    let trust: ComputerTrust
    let isChosen: Bool
    let choose: () -> Void

    var body: some View {
        let accent = Color(nsColor: Theme.brandAccent)
        VStack(spacing: 0) {
            SettingsLine()
            Button(action: choose) {
                HStack(alignment: .firstTextBaseline, spacing: 11) {
                    Image(systemName: isChosen ? "largecircle.fill.circle" : "circle")
                        .font(.system(size: 14))
                        .foregroundStyle(isChosen ? accent : .secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(trust.title).font(.system(size: 13, weight: .semibold))
                        Text(trust.sentence(on: "this Mac")).font(.system(size: 12)).foregroundStyle(.secondary)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 16).padding(.vertical, 11)
                .background(isChosen ? accent.opacity(0.09) : .clear)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(trust.title)
            .accessibilityValue(trust.sentence(on: "this Mac"))
            .accessibilityAddTraits(isChosen ? [.isButton, .isSelected] : .isButton)
            .accessibilityIdentifier("computer-use-\(trust.rawValue)")
        }
    }
}

private struct ComputerRuleRow: View {
    let rule: ComputerUse.Rule
    let remove: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            SettingsLine()
            HStack(spacing: 12) {
                Text(rule.says).fontWeight(.semibold).foregroundStyle(color)
                    .frame(width: 62, alignment: .leading)
                VStack(alignment: .leading, spacing: 2) {
                    // Verbatim: an app or a page chose the names in it.
                    Text(verbatim: rule.title).textSelection(.enabled)
                    Text(verbatim: rule.counts).font(.system(size: 11.5)).foregroundStyle(.secondary)
                }
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                Button("Remove", action: remove).buttonStyle(SettingsButtonStyle())
                    .accessibilityLabel("Remove the rule: \(rule.says), \(rule.title)")
                    .accessibilityIdentifier("computer-rule-remove-\(rule.id)")
            }
            .font(.system(size: 12.5))
            .padding(.horizontal, 16).padding(.vertical, 9)
        }
    }

    private var color: Color {
        switch rule.answer {
        case .allow: Color(nsColor: Theme.sidebarSuccess)
        case .ask: .primary
        case .never: Color(nsColor: Theme.sidebarErrorText)
        }
    }
}

/// Choosing Full asks once more: after that, nothing does.
private struct ConfirmFullSheet: View {
    let confirm: () async -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        SettingsSheet(title: "Let agents use your apps without asking?") {
            Text("They can send messages, delete files, pay and install on this Mac, signed in as you. Nothing asks you first. Your “Never” and “Ask first” rules still count.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        } buttons: {
            // No default: Return alone never chooses Full.
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("computer-use-full-cancel")
            Button("Use Full") {
                dismiss()
                Task { await confirm() }
            }
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .accessibilityIdentifier("computer-use-full-confirm")
        }
    }
}
#endif

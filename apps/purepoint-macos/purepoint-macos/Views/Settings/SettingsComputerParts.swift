import SwiftUI

// A level and a rule as Settings shows them: to change on the computer they are about, and only to look
// at on an iPad (HAND-5.7).

/// One level, with what it means in view before it is chosen.
struct ComputerLevelRow: View {
    let id: String
    let title: String
    let sentence: String
    let isChosen: Bool
    /// Nil: only to look.
    var choose: (() -> Void)?

    var body: some View {
        VStack(spacing: 0) {
            SettingsLine()
            Group {
                if let choose { Button(action: choose) { row }.buttonStyle(.plain) } else { row }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(title)
            .accessibilityValue(sentence)
            .accessibilityAddTraits(isChosen ? .isSelected : [])
            .accessibilityAddTraits(choose == nil ? [] : .isButton)
            .accessibilityIdentifier("computer-use-\(id)")
        }
    }

    private var row: some View {
        let accent = Color(nsColor: Theme.brandAccent)
        return HStack(alignment: .firstTextBaseline, spacing: 11) {
            Image(systemName: isChosen ? "largecircle.fill.circle" : "circle")
                .font(.system(size: 14))
                .foregroundStyle(isChosen ? accent : .secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.system(size: 13, weight: .semibold))
                Text(sentence).font(.system(size: 12)).foregroundStyle(.secondary)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16).padding(.vertical, 11)
        .background(isChosen ? accent.opacity(0.09) : .clear)
        .contentShape(Rectangle())
    }
}

struct ComputerRuleRow: View {
    let rule: ComputerUse.Rule
    /// Nil: only to look.
    var remove: (() -> Void)?

    var body: some View {
        VStack(spacing: 0) {
            SettingsLine()
            HStack(spacing: 12) {
                Text(rule.says).fontWeight(.semibold).foregroundStyle(rule.answer.color)
                    .frame(width: 62, alignment: .leading)
                VStack(alignment: .leading, spacing: 2) {
                    // Verbatim: an app or a page chose the names in it.
                    Text(verbatim: rule.title).textSelection(.enabled)
                    Text(verbatim: rule.counts).font(.system(size: 11.5)).foregroundStyle(.secondary)
                }
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                if let remove {
                    Button("Remove", action: remove).buttonStyle(SettingsButtonStyle())
                        .accessibilityLabel("Remove the rule: \(rule.says), \(rule.title)")
                        .accessibilityIdentifier("computer-rule-remove-\(rule.id)")
                }
            }
            .font(.system(size: 12.5))
            .padding(.horizontal, 16).padding(.vertical, 9)
        }
    }
}

/// Whether anything on a computer may ask the person (HAND-5.11).
struct NeverAskCard: View {
    let isOn: Bool
    let since: NeverAsk.Since?
    /// "this Mac", or a machine's name.
    let computer: String
    var isChanging = false
    /// Why it wasn't saved, unless the page says so itself.
    var failure: String?
    /// What the person has to do before this device can turn it on. Off is always there.
    var confirmFirst: String?
    let set: (Bool) async -> Void
    /// Turning it on waits for a yes of its own.
    @State private var confirms = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsCard(title: "Questions") {
                SettingsCardSection {
                    Toggle(isOn: Binding(get: { isOn }, set: { on in
                        if on { confirms = true } else { Task { await set(false) } }
                    })) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(NeverAsk.title).font(.system(size: 13, weight: .semibold))
                            Text(NeverAsk.means).font(.system(size: 12)).foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .toggleStyle(.switch)
                    .disabled(isChanging || (confirmFirst != nil && !isOn))
                    .accessibilityIdentifier("computer-use-never-ask")
                    if let confirmFirst {
                        Text(verbatim: confirmFirst).font(.system(size: 12))
                            .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("computer-use-never-ask-confirm-first")
                    }
                    if isOn, let since {
                        Text(verbatim: since.says(on: computer)).font(.system(size: 12))
                            .fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("computer-use-never-ask-since")
                    }
                    if let failure {
                        Text(verbatim: "That wasn’t saved. \(failure)").font(.system(size: 12))
                            .foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            SettingsCaption(NeverAsk.details(on: computer))
        }
        .sheet(isPresented: $confirms) {
            SettingsSheet(title: "Never be asked on \(computer)?") {
                Text(NeverAsk.means).fontWeight(.medium).fixedSize(horizontal: false, vertical: true)
                Text(NeverAsk.details(on: computer)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            } buttons: {
                // No default: Return alone never turns it on.
                Button("Cancel") { confirms = false }.keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("computer-use-never-ask-cancel")
                Button(NeverAsk.confirm) {
                    confirms = false
                    Task { await set(true) }
                }
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .accessibilityIdentifier("computer-use-never-ask-confirm")
            }
        }
    }
}

extension ComputerUse.Rule.Answer {
    var color: Color {
        switch self {
        case .allow: Color(nsColor: Theme.sidebarSuccess)
        case .ask: .primary
        case .never: Color(nsColor: Theme.sidebarErrorText)
        }
    }
}

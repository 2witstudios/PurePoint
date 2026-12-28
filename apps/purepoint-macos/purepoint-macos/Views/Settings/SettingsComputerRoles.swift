#if os(macOS)
import AppKit
import SwiftUI

/// Settings › Computer use, "Roles" (HAND-5.7): how much agents in each role may do with the apps on
/// this computer. The rest of a role is only shown.
struct ComputerRolesCard: View {
    let state: ComputerRolesState
    /// The computer's own level.
    let trust: ComputerTrust
    @Environment(AppState.self) private var appState
    /// A choice that lets agents use the apps without asking waits for a yes of its own.
    @State private var confirms: Choice?
    /// The role whose file the person looks at.
    @State private var looksAt: ListedRole?

    private struct Choice: Identifiable {
        let listed: ListedRole
        let trust: ComputerTrust?
        var id: String { listed.id }
    }

    private static let howToMakeOne = URL(
        string: "https://github.com/2witstudios/PurePoint/blob/main/docs/guide/roles.md#make-your-own")!

    var body: some View {
        let projects = appState.projects.filter { !$0.isRemote }
            .map { RoleProject(root: $0.projectRoot, name: $0.projectName) }
        VStack(alignment: .leading, spacing: 8) {
            if let failure = state.failure {
                SettingsNotice(title: failure.title, text: failure.message) {
                    Button(failure.isChange ? "OK" : "Try again") { Task { await state.dismissFailure() } }
                        .buttonStyle(SettingsButtonStyle()).padding(.top, 4)
                }
                .accessibilityIdentifier("computer-roles-failure")
            }
            if let roles = state.roles {
                SettingsCard(title: "Roles") {
                    if roles.isEmpty { none }
                    ForEach(roles) { listed in
                        ComputerRoleRow(listed: listed, trust: trust, isChanging: state.isChanging) {
                            choose($0, for: listed)
                        } look: {
                            looksAt = listed
                        }
                    }
                }
                if !roles.isEmpty {
                    SettingsCaption(
                        "The stricter of a role and this Mac counts, and the rules of both do. Choosing less counts at once on this Mac. An agent that runs on another computer keeps its level there until it is started again. Choosing more counts for agents started from now on."
                    )
                }
            }
        }
        .task(id: projects) { await state.load(projects) }
        .sheet(item: $confirms) { choice in
            ConfirmFullSheet(title: "Let agents in the role \(choice.listed.role.name) use your apps without asking?") {
                await state.choose(choice.trust, for: choice.listed)
            }
        }
        .sheet(item: $looksAt) { RoleApprovalSheet(state: state, id: $0.id) }
    }

    private var none: some View {
        SettingsCardSection {
            Text(
                state.projects.isEmpty
                    ? "Open a project to see your roles."
                    : "You have no roles of your own. Every agent may do what this Mac allows."
            )
            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Link("How to make a role", destination: Self.howToMakeOne)
        }
        .font(.system(size: 12.5))
    }

    private func choose(_ chosen: ComputerTrust?, for listed: ListedRole) {
        let level = listed.role.role?.level
        guard chosen != level else { return }
        if trust.with(role: chosen) == .full, trust.with(role: level) != .full {
            confirms = Choice(listed: listed, trust: chosen)
        } else {
            Task { await state.choose(chosen, for: listed) }
        }
    }
}

extension ListedRole {
    /// That an agent approved it, and what the person had set. `computer`: "this Mac".
    func approvedByAgent(computer: String) -> String? {
        guard let by = role.approvedBy, role.approved else { return nil }
        let agent = by.agentName.map { "The agent “\(Roles.plainText($0))”" } ?? "An agent"
        let says = "\(agent) approved it on \(MeshDeviceText.day(by.at)), while “Never ask me” was on."
        guard let had = by.raisedFrom else { return says }
        let now = role.role?.level.map(\.title) ?? "as much as \(computer) allows"
        return "\(says) You had set \(had.title), now it says \(now)."
    }
}

private struct ComputerRoleRow: View {
    let listed: ListedRole
    let trust: ComputerTrust
    let isChanging: Bool
    let choose: (ComputerTrust?) -> Void
    let look: () -> Void
    @State private var showsRules = false

    private static let same = "Same as this Mac"

    var body: some View {
        let role = listed.role
        let rules = role.rules ?? []
        VStack(alignment: .leading, spacing: 0) {
            SettingsLine()
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .top, spacing: 14) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: role.name).font(.system(size: 13, weight: .semibold))
                        Text(verbatim: listed.about).font(.system(size: 12)).foregroundStyle(.secondary)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                    level
                }
                outcome.fixedSize(horizontal: false, vertical: true)
                if let says = listed.approvedByAgent(computer: "this Mac") {
                    warning(says).accessibilityIdentifier("computer-role-by-agent-\(role.name)")
                }
                if let why = role.leftOut {
                    warning(Roles.plainText(why)).accessibilityIdentifier("computer-role-left-out-\(role.name)")
                }
                HStack(spacing: 14) {
                    if !rules.isEmpty {
                        Button { showsRules.toggle() } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                                    .rotationEffect(.degrees(showsRules ? 90 : 0))
                                Text(rules.count == 1 ? "1 rule" : "\(rules.count) rules")
                            }
                            .foregroundStyle(.secondary).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityValue(showsRules ? "Shown" : "Hidden")
                    }
                    if let title = listed.trouble?.look {
                        Button(title, action: look).buttonStyle(SettingsButtonStyle())
                            .accessibilityIdentifier("computer-role-look-\(role.name)")
                    }
                    if let path = role.path {
                        Button("Open file") { open(URL(fileURLWithPath: path)) }
                            .buttonStyle(.link)
                            .accessibilityLabel("Open the file of the role \(role.name)")
                    }
                }
                if showsRules {
                    ForEach(rules.indices, id: \.self) { row(rules[$0]) }
                }
            }
            .font(.system(size: 12.5))
            .padding(.horizontal, 16).padding(.vertical, 11)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("The role \(role.name)")
    }

    private func warning(_ says: String) -> some View {
        Label { Text(verbatim: says) } icon: {
            Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange)
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private var level: some View {
        let level = listed.role.role?.level
        if listed.isBuiltIn {
            Text(level?.title ?? Self.same).foregroundStyle(.secondary)
        } else if listed.role.problem == nil {
            Picker(
                "How much agents in the role \(listed.role.name) may do",
                selection: Binding(get: { level }, set: choose)
            ) {
                Text(Self.same).tag(ComputerTrust?.none)
                ForEach(ComputerTrust.allCases, id: \.self) { Text($0.title).tag(ComputerTrust?.some($0)) }
            }
            .labelsHidden()
            .fixedSize()
            .disabled(isChanging || !listed.role.approved)
            .accessibilityIdentifier("computer-role-level-\(listed.role.name)")
        }
    }

    private var outcome: Text {
        if let trouble = listed.trouble {
            let color = trouble.look == nil ? Color(nsColor: Theme.sidebarErrorText) : .primary
            let title = Text(verbatim: trouble.title).fontWeight(.semibold).foregroundStyle(color)
            return Text("\(title) \(Text(verbatim: trouble.text))").foregroundStyle(.secondary)
        }
        let level = listed.role.role?.level
        let counts = trust.with(role: level)
        let title = Text(counts.title).fontWeight(.semibold).foregroundStyle(.primary)
        let why = level == nil || level == counts ? "" : ", as this Mac allows no more"
        return Text("On this Mac now: \(title)\(why)").foregroundStyle(.secondary)
    }

    private func row(_ rule: RoleInfo.Rule) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(rule.answer.says).fontWeight(.semibold).foregroundStyle(rule.answer.color)
                .frame(width: 62, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: rule.title).textSelection(.enabled)
                if let counts = rule.counts {
                    Text(verbatim: counts).font(.system(size: 11.5)).foregroundStyle(.secondary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.leading, 14)
    }

    /// In the app for its type; in Finder when there is none.
    private func open(_ file: URL) {
        if !NSWorkspace.shared.open(file) { NSWorkspace.shared.activateFileViewerSelecting([file]) }
    }
}

/// A role as its file is now, or what changed in it, and the button that approves it.
private struct RoleApprovalSheet: View {
    let state: ComputerRolesState
    let id: String
    @Environment(\.dismiss) private var dismiss

    /// Read again after each try, so one that changed meanwhile is looked at again.
    private var listed: ListedRole? { state.roles?.first { $0.id == id && !$0.role.approved } }

    var body: some View {
        Group {
            if let listed {
                let isChange = listed.role.approvedBefore != nil
                SettingsSheet(
                    title: isChange ? "What changed in the role \(listed.role.name)" : "The role \(listed.role.name)",
                    width: 520
                ) {
                    Text("Approve it only if it says what you want.").foregroundStyle(.secondary)
                    RoleReviewView(lines: Roles.review(listed.role), isChange: isChange).id(listed.role.digest)
                    if let failure = state.failure {
                        Text(failure.message).fixedSize(horizontal: false, vertical: true)
                    }
                } buttons: {
                    // No default: Return alone never approves.
                    Button("Close") { dismiss() }.keyboardShortcut(.cancelAction)
                    Button("Approve \(listed.role.name)") { Task { await state.approve(listed) } }
                        .buttonStyle(SettingsButtonStyle(kind: .primary))
                        .disabled(state.isChanging)
                        .accessibilityIdentifier("computer-role-approve")
                }
            }
        }
        .onChange(of: listed == nil) { if listed == nil { dismiss() } }
    }
}
#endif

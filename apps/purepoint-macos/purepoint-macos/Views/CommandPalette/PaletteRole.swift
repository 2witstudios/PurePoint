import SwiftUI

/// The role an agent starts in, as the palette's prompt step holds it (ROLE-13): Full unless its
/// definition says another. The roles come from the computer it starts on, so they are read again
/// for each Location.
@MainActor @Observable
final class PaletteRole {
    /// The kind of agent that starts.
    let agent: String
    var name: String {
        didSet { if name != oldValue { changed() } }
    }
    /// Nil until they are read, and where there is nothing to choose: then nothing is shown.
    var roles: [RoleInfo]? {
        found.flatMap { Roles.areOffered($0, starts: starts, chosen: name) ? $0 : nil }
    }
    private var found: [RoleInfo]?
    /// The role its definition says.
    private let starts: String
    /// Why the last approval didn't go through.
    private(set) var failure: String?
    private(set) var isApproving = false
    var canApprove: Bool { source?.approve != nil }

    /// Called when what is shown, or whether the agent can start, may have changed.
    @ObservationIgnored var onChange: (() -> Void)?
    @ObservationIgnored private var source: RoleSource?
    /// Counts the reads, so only the newest one's answer shows.
    @ObservationIgnored private var reads = 0

    init(agent: String, name: String) {
        self.agent = agent
        self.name = name
        starts = name
    }

    var chosen: RoleInfo? { roles?.first { $0.name == name } }
    var note: Roles.Note? { roles == nil ? nil : Roles.note(name, chosen, agent: agent) }

    /// The roles to choose from, with the chosen one even when it isn't there.
    var names: [String] {
        let names = (roles ?? []).map(\.name)
        return names.contains(name) ? names : [name] + names
    }

    func read(from source: RoleSource) async {
        self.source = source
        found = nil
        failure = nil
        changed()
        await read()
    }

    private func read() async {
        guard let source else { return }
        reads += 1
        let read = reads
        let listed = await source.list()
        guard read == reads else { return }
        found = listed
        changed()
    }

    /// Approves the chosen role as it is shown. One that changed meanwhile is read again, and
    /// looked at again.
    func approve() async {
        guard !isApproving, let role = chosen, let source, let approve = source.approve else { return }
        isApproving = true
        let read = reads
        let problem = await approve(role)
        isApproving = false
        guard read == reads else { return }
        failure = problem
        await self.read()
    }

    private func changed() { onChange?() }
}

/// "Role <role>" over a line that says what holds the agent to it. A role the person has not
/// approved as its file is now shows what there is to approve, and nothing starts before that.
struct PaletteRoleView: View {
    @Bindable var role: PaletteRole

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("Role").font(.system(size: 12, weight: .medium)).foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                Picker("Role", selection: $role.name) {
                    ForEach(role.names, id: \.self) { Text(Roles.title($0)).tag($0) }
                }
                .labelsHidden()
                .fixedSize()
                #if os(macOS)
                    .controlSize(.small)
                #endif
                .accessibilityIdentifier("command-palette-role")
            }
            .frame(height: 22)
            if let note = role.note {
                line(note.text, blocks: note.blocks)
                if note.awaitsApproval, let chosen = role.chosen { approval(chosen) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func line(_ text: String, blocks: Bool) -> some View {
        Text(text).font(.system(size: 12)).foregroundStyle(blocks ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private func approval(_ chosen: RoleInfo) -> some View {
        RoleReviewView(lines: Roles.review(chosen), isChange: chosen.approvedBefore != nil)
            .id(chosen.digest)
        if let failure = role.failure { line(failure, blocks: true) }
        if role.canApprove {
            HStack {
                Spacer()
                Button("Approve \(chosen.name)") { Task { await role.approve() } }
                    .disabled(role.isApproving)
                    .accessibilityIdentifier("command-palette-role-approve")
            }
        } else {
            line("Approve it on that computer, in the PurePoint app. On Linux, run: pu role approve \(chosen.name)", blocks: true)
        }
    }
}

/// A role's file, or what changed in it. Settings › Computer use shows it too.
struct RoleReviewView: View {
    let lines: [Roles.Line]
    let isChange: Bool

    private static let lineHeight: CGFloat = 16

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(lines.indices, id: \.self) { row(lines[$0]) }
            }
            .padding(.vertical, 6)
        }
        .frame(height: min(CGFloat(max(lines.count, 3)) * Self.lineHeight, 200) + 12)
        .background(Color(nsColor: .textBackgroundColor), in: .rect(cornerRadius: 6))
        .outline(Color(nsColor: .separatorColor), in: .rect(cornerRadius: 6))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(isChange ? "What changed" : "The role")
    }

    private func row(_ line: Roles.Line) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            Text(line.kind.sign).frame(width: 18, alignment: .leading).foregroundStyle(.secondary)
            // A long line goes on below: what is approved must all be seen.
            Text(line.text.isEmpty ? " " : line.text).fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.system(size: 12, design: .monospaced))
        .frame(minHeight: Self.lineHeight)
        .padding(.horizontal, 8)
        .background(line.kind.tint)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(line.kind.spoken + line.text)
    }
}

private extension Roles.Line.Kind {
    var sign: String {
        switch self {
        case .same: ""
        case .added: "+"
        case .removed: "-"
        case .gap: "\u{22EF}"
        }
    }

    var spoken: String {
        switch self {
        case .same: ""
        case .added: "Added: "
        case .removed: "Removed: "
        case .gap: "Lines that did not change"
        }
    }

    var tint: Color {
        switch self {
        case .same, .gap: .clear
        case .added: .green.opacity(0.16)
        case .removed: .red.opacity(0.16)
        }
    }
}

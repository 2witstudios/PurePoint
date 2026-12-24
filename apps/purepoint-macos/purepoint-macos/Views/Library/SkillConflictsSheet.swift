#if os(macOS)
    import AppKit
    import SwiftUI

    /// The skills the merge of the harness folders found in differing copies: agents use the newest
    /// for now; the person keeps one and the others are deleted.
    struct SkillConflictsSheet: View {
        @Bindable var state: SkillsState
        let projectRoots: [String]

        @Environment(\.dismiss) private var dismiss
        /// The choice waiting for its confirmation: keeping one copy deletes the others.
        @State private var confirming: PendingKeep?

        private struct PendingKeep {
            let conflict: SkillConflict
            let source: String
        }

        var body: some View {
            VStack(spacing: 0) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Choose which copy to keep")
                        .font(.system(size: 14, weight: .semibold))
                    Text(
                        "These skills had different copies in Claude's, Codex's or the shared skills folder. Agents use the newest copy for now. Keep one and the others are deleted."
                    )
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        ForEach(state.conflicts) { conflict in
                            card(conflict)
                        }
                    }
                    .padding(16)
                }
                if let error = state.error {
                    Text(error)
                        .font(.system(size: 11))
                        .foregroundStyle(.red)
                        .padding(.horizontal, 20)
                }
                Divider()
                HStack {
                    Spacer()
                    Button("Done") { dismiss() }
                        .keyboardShortcut(.defaultAction)
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
            }
            .frame(width: 560, height: 520)
            .alert(
                "Keep \(confirming.map { SkillsState.copyTitle($0.source, in: $0.conflict).lowercased() } ?? "this copy")?",
                isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
                presenting: confirming
            ) { pending in
                Button(
                    SkillsState.copiesDeleted(keeping: pending.source, in: pending.conflict).count == 1
                        ? "Delete the Other Copy" : "Delete the Other Copies",
                    role: .destructive
                ) {
                    Task { await state.resolve(pending.conflict, keep: pending.source, projectRoots: projectRoots) }
                }
                Button("Cancel", role: .cancel) {}
            } message: { pending in
                Text(SkillsState.keepConfirmation(keeping: pending.source, in: pending.conflict))
            }
        }

        /// Keep `source`, once the person confirms the copies that go; nothing to delete, at once.
        private func keep(_ source: String, of conflict: SkillConflict) {
            if SkillsState.copiesDeleted(keeping: source, in: conflict).isEmpty {
                Task { await state.resolve(conflict, keep: source, projectRoots: projectRoots) }
            } else {
                confirming = PendingKeep(conflict: conflict, source: source)
            }
        }

        private func card(_ conflict: SkillConflict) -> some View {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) {
                    Text(conflict.name)
                        .font(.system(size: 13, weight: .semibold))
                    if let root = conflict.projectRoot {
                        Text("in \(SkillsState.projectName(root))")
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                    }
                }
                if conflict.builtin {
                    Text("Your skill has the name of one built into PurePoint. Keep yours, or use PurePoint's instead.")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }
                ForEach([conflict.current] + conflict.parked, id: \.source) { copy in
                    option(
                        title: SkillsState.copyTitle(copy.source, in: conflict),
                        description: copy.description,
                        path: copy.foundAt ?? copy.path,
                        showPath: copy.path,
                        modifiedMs: copy.modifiedMs
                    ) {
                        keep(copy.source, of: conflict)
                    }
                }
                if conflict.builtin {
                    option(
                        title: SkillsState.sourceTitle("purepoint"),
                        description: "Installed and updated with the app; read-only.",
                        path: nil, showPath: nil, modifiedMs: nil
                    ) {
                        keep("purepoint", of: conflict)
                    }
                }
            }
            .padding(12)
            .background(Color.primary.opacity(0.035))
            .clipShape(RoundedRectangle(cornerRadius: 9))
        }

        private func option(
            title: String, description: String, path: String?, showPath: String?, modifiedMs: Int64?,
            keep: @escaping () -> Void
        ) -> some View {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 12, weight: .medium))
                    if !description.isEmpty {
                        Text(description)
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                    if let path {
                        Text(path)
                            .font(.system(size: 10.5, design: .monospaced))
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    if let modifiedMs {
                        Text(
                            "Changed \(Date(timeIntervalSince1970: Double(modifiedMs) / 1000).formatted(date: .abbreviated, time: .shortened))"
                        )
                        .font(.system(size: 10.5))
                        .foregroundStyle(.tertiary)
                    }
                }
                Spacer()
                if let showPath {
                    Button("Show") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: showPath)])
                    }
                    .help("Show this copy in Finder")
                }
                Button("Keep this", action: keep)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .padding(10)
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 7))
        }
    }
#endif

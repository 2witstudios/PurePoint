#if os(macOS)
import AppKit
import SwiftUI

/// Settings › Agents' Skills tab: every skill an agent gets, whatever its harness, grouped
/// PurePoint / Yours / each project, beside the selected skill open in the file editor.
/// PurePoint's built-ins open read-only; "Duplicate to edit" makes the person's own copy.
struct SkillsTabView: View {
    @Bindable var state: SkillsState
    let projectRoots: [String]

    @State private var deleting: SkillInfo?

    var body: some View {
        HStack(spacing: 0) {
            list.frame(width: 300)
            Divider()
            detail
        }
        .sheet(isPresented: $state.showingCreate) {
            SkillFormSheet(state: state, projectRoots: projectRoots, source: nil)
                .presentedControlDefaults()
        }
        .sheet(item: $state.duplicating) { skill in
            SkillFormSheet(state: state, projectRoots: projectRoots, source: skill)
                .presentedControlDefaults()
        }
        .sheet(isPresented: $state.showingConflicts) {
            SkillConflictsSheet(state: state, projectRoots: projectRoots)
                .presentedControlDefaults()
        }
        .alert(
            "Delete \(deleting?.name ?? "this skill")?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { skill in
            Button("Delete", role: .destructive) {
                Task { await state.delete(skill, projectRoots: projectRoots) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { skill in
            Text(
                skill.scope == .project
                    ? "Its folder is removed from the project's .agents/skills. Commit the change to share it."
                    : "Its folder is removed from ~/.agents/skills, and no agent gets it any more.")
        }
    }

    // MARK: - List

    private var list: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Skills")
                    .font(.system(size: 13, weight: .semibold))
                Spacer()
                Button {
                    state.showingCreate = true
                } label: {
                    Image(systemName: "plus")
                }
                .buttonStyle(.borderless)
                .help("New skill")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)

            Divider()

            if !state.conflicts.isEmpty {
                conflictBanner
            }
            if let notice = state.notice {
                banner(notice, tint: .secondary) { state.notice = nil }
            }
            // A sheet shows its own error; the banner behind it would repeat it.
            if let error = state.error, !state.showingCreate, state.duplicating == nil,
                !state.showingConflicts
            {
                banner(error, tint: .red) { state.error = nil }
            }

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    if !state.hasLoaded {
                        Text("Loading...")
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                            .padding(.horizontal, 20)
                            .padding(.vertical, 12)
                    }
                    ForEach(state.hasLoaded ? state.groups : []) { group in
                        groupHeader(group)
                        if group.kind == .user && state.showsFirstRun {
                            emptyState
                        } else if group.skills.isEmpty && !state.loadFailed {
                            Text("None yet")
                                .font(.system(size: 11))
                                .foregroundStyle(.tertiary)
                                .padding(.horizontal, 20)
                                .padding(.vertical, 4)
                        }
                        ForEach(group.skills) { skill in
                            Button {
                                state.selectedSkillId = skill.id
                            } label: {
                                SkillRow(skill: skill, isSelected: state.selectedSkillId == skill.id)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .padding(.vertical, 8)
            }
        }
    }

    private func groupHeader(_ group: SkillGroup) -> some View {
        HStack(spacing: 6) {
            switch group.kind {
            case .builtin:
                Text(group.title)
                Spacer()
                Text("updates with the app")
            case .user:
                Text(group.title)
            case .project:
                Text("Project · \(group.title)")
            }
        }
        .font(.system(size: 11))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 20)
        .padding(.top, 12)
        .padding(.bottom, 4)
    }

    private var conflictBanner: some View {
        let count = state.conflicts.count
        return HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
            Text(count == 1 ? "1 skill had different copies" : "\(count) skills had different copies")
                .font(.system(size: 12))
            Spacer()
            Button("Choose") { state.showingConflicts = true }
                .controlSize(.small)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(Color.orange.opacity(0.1))
    }

    private func banner(_ text: String, tint: Color, onDismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(text)
                .font(.system(size: 11))
                .foregroundStyle(tint)
                .fixedSize(horizontal: false, vertical: true)
            Spacer()
            Button(action: onDismiss) {
                Image(systemName: "xmark")
            }
            .buttonStyle(.borderless)
            .help("Dismiss")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(Color.primary.opacity(0.04))
    }

    /// First run: the person has no skill of their own yet.
    private var emptyState: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("No skills yet")
                .font(.system(size: 13, weight: .semibold))
            Text(
                "Skills teach agents how you work. Write one once and every agent can use it, whichever harness it runs in."
            )
            .font(.system(size: 11))
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
            suggestion("Write a skill", detail: "Start from a blank SKILL.md") {
                state.showingCreate = true
            }
            suggestion("Bring in existing skills", detail: "From Claude, Codex or OpenCode folders") {
                chooseImportFolder()
            }
        }
        .padding(12)
        .background(Color.primary.opacity(0.035))
        .clipShape(RoundedRectangle(cornerRadius: 9))
        .padding(.horizontal, 8)
    }

    private func suggestion(_ title: String, detail: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 12, weight: .medium))
                Text(detail)
                    .font(.system(size: 10.5))
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .controlBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(Color.primary.opacity(0.1)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    /// A skill's folder, or a folder of skills such as `~/.claude/skills`.
    private func chooseImportFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.showsHiddenFiles = true
        panel.directoryURL = FileManager.default.homeDirectoryForCurrentUser
        panel.message = "Choose a skill's folder, or a folder of skills (such as ~/.claude/skills)"
        panel.prompt = "Bring In"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await state.importSkills(from: url.path, projectRoot: nil, projectRoots: projectRoots) }
    }

    // MARK: - Detail

    @ViewBuilder
    private var detail: some View {
        if let skill = state.selectedSkill {
            VStack(spacing: 0) {
                detailHeader(skill)
                Divider()
                FilePaneView(
                    rootPath: skill.dir,
                    initialPath: skill.path,
                    readOnlyRoot: skill.readOnly ? skill.dir : nil,
                    session: state.session(for: skill),
                    onFocus: {},
                    onPathChange: { _ in }
                )
                // A folder that becomes PurePoint's built-in opens afresh, read-only.
                .id(SkillsState.sessionKey(skill))
            }
        } else {
            Text(state.hasLoaded ? "Select a skill" : "Loading...")
                .font(.system(size: 14))
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func detailHeader(_ skill: SkillInfo) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Text(skill.name)
                    .font(.system(size: 16, weight: .semibold))
                Spacer()
                if skill.readOnly {
                    Button("Duplicate to edit") { state.duplicating = skill }
                } else {
                    Button("Duplicate") { state.duplicating = skill }
                    Button("Delete") { deleting = skill }
                        .foregroundStyle(.red)
                }
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            if !skill.description.isEmpty {
                Text(skill.description)
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .lineLimit(3)
            }
            Text(Self.reach(of: skill))
                .font(.system(size: 11))
                .foregroundStyle(.tertiary)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 14)
    }

    /// Who gets the skill: every agent, or a project's.
    private static func reach(of skill: SkillInfo) -> String {
        let who =
            skill.projectRoot.map { "Agents in \(SkillsState.projectName($0))" } ?? "Every agent"
        let reach = "\(who) · Claude, Codex and OpenCode all get it"
        return skill.readOnly ? "\(reach) · Built in, read-only" : reach
    }
}

// MARK: - Row

private struct SkillRow: View {
    let skill: SkillInfo
    let isSelected: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Text(skill.name)
                    .font(.system(size: 13, weight: .medium))
                if skill.readOnly {
                    Text("built in")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 4)
                        .overlay(RoundedRectangle(cornerRadius: 4).stroke(Color.secondary.opacity(0.5)))
                }
            }
            Text(skill.description.isEmpty ? "No description" : skill.description)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(isSelected ? Color.primary.opacity(0.09) : Color.clear)
        .clipShape(RoundedRectangle(cornerRadius: 7))
        .contentShape(Rectangle())
        .padding(.horizontal, 8)
    }
}

// MARK: - New skill / Duplicate

/// A new skill (`source` nil) or a copy of `source`, for the person or one project.
private struct SkillFormSheet: View {
    @Bindable var state: SkillsState
    let projectRoots: [String]
    let source: SkillInfo?

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var description = ""
    /// Empty for the person's own skills.
    @State private var projectRoot = ""
    @State private var isSaving = false

    private var trimmedName: String { name.trimmingCharacters(in: .whitespaces) }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(source.map { "Duplicate \($0.name)" } ?? "New Skill")
                    .font(.system(size: 14, weight: .semibold))
                Spacer()
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            Divider()
            Form {
                TextField("Name", text: $name)
                    .textFieldStyle(.roundedBorder)
                if source == nil {
                    TextField("Description", text: $description, prompt: Text("When an agent should use it"))
                        .textFieldStyle(.roundedBorder)
                }
                Picker("For", selection: $projectRoot) {
                    Text("Every agent (yours)").tag("")
                    ForEach(projectRoots, id: \.self) { root in
                        Text("Agents in \(SkillsState.projectName(root))").tag(root)
                    }
                }
                Text("Lowercase letters, digits and hyphens, like review-pr.")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                if let error = state.error {
                    Text(error)
                        .font(.system(size: 11))
                        .foregroundStyle(.red)
                }
            }
            .formStyle(.grouped)
            Divider()
            HStack {
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Spacer()
                Button(source == nil ? "Create" : "Duplicate") { save() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(trimmedName.isEmpty || isSaving)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: 420, height: source == nil ? 330 : 290)
        .onAppear {
            state.error = nil
            if let source {
                name = SkillsState.duplicateName(for: source.name, taken: Set(state.skills.map(\.name)))
                projectRoot = source.projectRoot ?? ""
            }
        }
    }

    private func save() {
        isSaving = true
        let root = projectRoot.isEmpty ? nil : projectRoot
        Task {
            let saved: Bool
            if let source {
                saved = await state.duplicate(source, newName: trimmedName, projectRoot: root, projectRoots: projectRoots)
            } else {
                saved = await state.create(
                    name: trimmedName, description: description, projectRoot: root, projectRoots: projectRoots)
            }
            isSaving = false
            if saved { dismiss() }
        }
    }
}

// MARK: - Conflicts

/// The skills the merge of the harness folders found in differing copies: agents use the newest
/// for now; the person keeps one and the others are deleted.
private struct SkillConflictsSheet: View {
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

import SwiftUI

/// Names a new item, or a copy of one, and says who it is for. It is saved at once and opened.
struct LibrarySheet: View {
    enum Purpose: Identifiable {
        case new(LibraryKind)
        case duplicate(LibraryItemID)

        var id: String {
            switch self {
            case .new(let kind): "new-\(kind.rawValue)"
            case .duplicate(let id): "duplicate-\(id)"
            }
        }

        var kind: LibraryKind {
            switch self {
            case .new(let kind): kind
            case .duplicate(let id): id.kind
            }
        }
    }

    let library: LibraryState
    let projectRoots: [String]
    let purpose: Purpose

    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var description = ""
    /// The project it is for; empty for every one.
    @State private var project = ""
    @State private var isSaving = false
    @State private var error: String?

    private var kind: LibraryKind { purpose.kind }
    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var reach: LibraryState.Reach {
        .init(root: project.isEmpty ? saveRoot : project, isGlobal: project.isEmpty)
    }

    #if os(macOS)
        private var isSkill: Bool { kind == .skills }
    #else
        private let isSkill = false
    #endif

    /// The project one for every project is saved through.
    private var saveRoot: String {
        appState.activeLocalProjectRoot ?? projectRoots.first ?? ""
    }

    var body: some View {
        let taken = library.isTaken(trimmedName, kind: kind, reach: reach)
        SettingsSheet(title: title) {
            Form {
                TextField("Name", text: $name).autocorrectionDisabled()
                    #if os(iOS)
                        .textInputAutocapitalization(.never)
                    #endif
                    .accessibilityIdentifier("library-sheet-name")
                if isSkill, case .new = purpose {
                    TextField("Description", text: $description, prompt: Text("When an agent should use it"))
                }
                Picker("For", selection: $project) {
                    Text(isSkill ? "Every agent (yours)" : "Every project").tag("")
                    ForEach(projectRoots, id: \.self) { root in
                        let name = URL(fileURLWithPath: root).lastPathComponent
                        Text(isSkill ? "Agents in \(name)" : name).tag(root)
                    }
                }
            }
            .textFieldStyle(.roundedBorder)
            #if os(iOS)
                .formStyle(.columns)
            #endif
            if isSkill {
                Text("Lowercase letters, digits and hyphens, like review-pr.")
                    .font(.system(size: 11)).foregroundStyle(.secondary)
            }
            if let problem = taken ? "\(trimmedName) already exists." : error {
                Text(problem).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button(action, action: save)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .disabled(trimmedName.isEmpty || taken || isSaving)
        }
        .onAppear(perform: start)
    }

    private var title: String {
        switch purpose {
        case .new(let kind): "New \(kind.singular.lowercased())"
        case .duplicate(let id): "Duplicate \(original(id).name)"
        }
    }

    private var action: String { if case .new = purpose { "Create" } else { "Duplicate" } }

    private func original(_ id: LibraryItemID) -> (name: String, projectRoot: String?) {
        #if os(macOS)
            if let skill = library.skill(id) { return (skill.name, skill.projectRoot) }
        #endif
        let item = library.item(id)
        return (item?.name ?? "", item?.projectRoot)
    }

    private func start() {
        switch purpose {
        case .new:
            project = isSkill ? "" : saveRoot
        case .duplicate(let id):
            let original = original(id)
            project = original.projectRoot ?? ""
            name = LibraryState.duplicateName(for: original.name) { library.isTaken($0, kind: kind, reach: reach) }
        }
    }

    private func save() {
        isSaving = true
        error = nil
        Task {
            defer { isSaving = false }
            do {
                try await store()
                dismiss()
            } catch {
                self.error = error.localizedDescription
            }
        }
    }

    private func store() async throws {
        #if os(macOS)
            if isSkill { return try await storeSkill() }
        #endif
        switch purpose {
        case .new(let kind):
            guard let item = LibraryState.new(kind, name: trimmedName, reach: reach) else { return }
            try await library.create(item, projectRoots: projectRoots)
        case .duplicate(let id):
            try await library.duplicate(id, name: trimmedName, reach: reach, projectRoots: projectRoots)
        }
    }

    #if os(macOS)
        private func storeSkill() async throws {
            let skills = library.skills
            let root = project.isEmpty ? nil : project
            let made: SkillInfo?
            if case .duplicate(let id) = purpose, let source = library.skill(id) {
                made = await skills.duplicate(
                    source, newName: trimmedName, projectRoot: root, projectRoots: projectRoots)
            } else {
                made = await skills.create(
                    name: trimmedName, description: description, projectRoot: root, projectRoots: projectRoots)
            }
            guard let made else {
                let reason = skills.error
                skills.error = nil
                throw AgentControlFailure(message: reason ?? "The skill was not saved.")
            }
            library.select(.skill(made.id))
        }
    #endif
}

import SwiftUI

/// The selected item: its name, who can use it, what can be done with it, its fields and its text.
struct LibraryDetail: View {
    @Bindable var library: LibraryState
    let projectRoots: [String]
    let onDuplicate: (LibraryItemID) -> Void

    @Environment(AppState.self) private var appState
    @State var deleting: LibraryItemID?
    @State var failure: String?
    @State var toolPart = ToolPart.offers
    @State private var isRunning = false

    var body: some View {
        Group {
            if let id = library.selection {
                content(id).id(id)
            } else {
                Text(LibraryKind.allCases.allSatisfy(library.isLoaded) ? "Select an item" : "Loading…")
                    .font(.system(size: 14)).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .onChange(of: library.selection) { failure = nil }
        .alert(
            "\(verb(deleting)) \(deleting.map(name) ?? "")?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting
        ) { id in
            Button(verb(id), role: .destructive) { delete(id) }
            Button("Cancel", role: .cancel) {}
        } message: { id in
            if let text = deleteText(id) { Text(text) }
        }
    }

    @ViewBuilder
    private func content(_ id: LibraryItemID) -> some View {
        if let (skill, path) = library.skillFile(id) {
            skillContent(id, skill: skill, path: path)
        } else if let draft = library.drafts[id] {
            if case .tool(let kept) = draft.saved {
                // One that went while it had unsaved edits is shown as it was.
                toolContent(
                    draft,
                    tool: library.tools.tool(kept.id)
                        ?? ListedTool(place: library.place(of: kept), info: .init(kept.tool, state: .off)))
            } else {
                itemContent(draft)
            }
        }
    }

    private func name(_ id: LibraryItemID) -> String {
        if let skill = library.skill(id) { return skill.name }
        return library.item(id)?.name ?? ""
    }

    // MARK: - Header

    func header(
        _ title: String, reach: String, @ViewBuilder actions: @escaping (_ narrow: Bool) -> some View
    ) -> some View {
        GeometryReader { geometry in
            HStack(spacing: 8) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(title).font(.system(size: 15, weight: .semibold)).lineLimit(1).layoutPriority(1)
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityIdentifier("library-title")
                    Text(reach).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1).help(reach)
                }
                Spacer(minLength: 8)
                HStack(spacing: 8) { actions(geometry.size.width < 600) }
                    .buttonStyle(SettingsButtonStyle())
                    .fixedSize()
            }
            .padding(.leading, 20).padding(.trailing, 16)
            .frame(maxHeight: .infinity)
        }
        .frame(height: LibraryLayout.headerHeight)
        .overlay(alignment: .bottom) { SettingsLine() }
    }

    func saveButton(enabled: Bool, action: @escaping () -> Void) -> some View {
        Button("Save", action: action)
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .keyboardShortcut("s")
            .disabled(!enabled)
    }

    /// Duplicate and Delete, in a menu when there is no room beside the name.
    @ViewBuilder
    private func copyAndDelete(_ id: LibraryItemID, narrow: Bool, canDuplicate: Bool = true) -> some View {
        if narrow {
            Menu {
                if canDuplicate { Button("Duplicate") { onDuplicate(id) } }
                Button("Delete", role: .destructive) { deleting = id }
            } label: {
                Image(systemName: "ellipsis")
            }
            .menuIndicator(.hidden)
            .help("More")
            .accessibilityLabel("More")
        } else {
            if canDuplicate { Button("Duplicate") { onDuplicate(id) } }
            Button("Delete") { deleting = id }.buttonStyle(SettingsButtonStyle(kind: .destructive))
        }
    }

    // MARK: - Skills

    private func skillContent(_ id: LibraryItemID, skill: SkillInfo, path: String) -> some View {
        let editor = library.skills.editor(for: skill, path: path)
        let save = {
            try await editor?.saveFile()
            // Its name and description are in the file.
            await library.load(.skills, projectRoots: projectRoots)
        }
        return VStack(spacing: 0) {
            header(skill.name, reach: Self.reach(of: skill)) { narrow in
                if editor?.hasUnsavedChanges == true {
                    saveButton(enabled: true) {
                        Task {
                            do { try await save(); failure = nil } catch HostError.conflict {
                                // The editor says so, with Reload and Overwrite.
                                failure = nil
                            } catch {
                                failure = "Save failed: \(error.localizedDescription)"
                            }
                        }
                    }
                }
                if skill.readOnly {
                    Button("Duplicate to edit") { onDuplicate(.skill(skill.id)) }
                } else {
                    copyAndDelete(.skill(skill.id), narrow: narrow)
                }
            }
            failureBanner(failure) { failure = nil }
            if let editor {
                text(editor, save: save) { other in
                    // A link in a skill's text opens another of its files.
                    let target = LibraryItemID.skillFile(skill.id, path: SkillsState.relativePath(other, in: skill))
                    if other == skill.path {
                        library.select(.skill(skill.id))
                    } else if library.skillFile(target) != nil {
                        library.select(target)
                    } else {
                        editor.openError = "\((other as NSString).lastPathComponent) is not a file of this skill."
                    }
                }
            }
        }
    }

    #if os(macOS)
        private static let computer = "this computer"
    #else
        /// The one named at the top of the list.
        private static let computer = "this machine"
    #endif

    private static func reach(of skill: SkillInfo) -> String {
        if skill.readOnly { return "Built into PurePoint, updates with the app" }
        return skill.projectRoot.map { "Agents in \(SkillsState.projectName($0)) can use it" }
            ?? "Every agent on \(computer) can use it"
    }

    // MARK: - Prompts, agents, swarms and presets

    @ViewBuilder
    private func itemContent(_ draft: DefinitionSession) -> some View {
        VStack(spacing: 0) {
            header(draft.saved.name, reach: draft.saved.reachText) { narrow in
                if draft.isDirty {
                    saveButton(enabled: draft.canSave) { save(draft) }
                }
                startButton(draft)
                copyAndDelete(draft.id, narrow: narrow, canDuplicate: invalidReason(draft) == nil)
            }
            failureBanner(failure ?? draft.error) {
                failure = nil; draft.error = nil
            }
            if let notice = draft.notice {
                HStack {
                    Text(notice).font(.system(size: 12)).textSelection(.enabled)
                    Spacer()
                    Button("Dismiss") { draft.notice = nil }.buttonStyle(.borderless).font(.system(size: 11))
                }
                .padding(.horizontal, 20).padding(.vertical, 8)
                .background(Color.primary.opacity(0.04))
            }
            if draft.hasConflict { conflict(draft) }
            if let reason = invalidReason(draft) {
                Label(reason, systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Color(nsColor: Theme.sidebarErrorText)).textSelection(.enabled)
                    .font(.system(size: 12.5)).padding(20)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                fields(draft)
            }
        }
    }

    /// Why its file can't be used. It is fixed in the file, or deleted here.
    private func invalidReason(_ draft: DefinitionSession) -> String? {
        if case .preset(let saved) = draft.saved { saved.preset.error } else { nil }
    }

    @ViewBuilder
    private func fields(_ draft: DefinitionSession) -> some View {
        @Bindable var draft = draft
        switch draft.item {
        case .prompt(let prompt):
            LibraryPromptFields(
                prompt: Binding(
                    get: { if case .prompt(let now) = draft.item { now } else { prompt } },
                    set: { draft.item = .prompt($0) }),
                variables: draft.variables)
            SettingsLine()
            ownText(draft)
        case .agent(let def):
            LibraryAgentFields(
                def: Binding(
                    get: { if case .agent(let now) = draft.item { now } else { def } },
                    set: { draft.item = .agent($0) }),
                prompts: library.prompts(for: def),
                rolesRoot: appState.libraryProject(at: def.root)?.projectRoot,
                readRoles: {
                    guard let project = appState.libraryProject(at: def.root) else { return [] }
                    return await appState.roles(from: project, at: nil).list()?.map(\.name) ?? []
                })
            SettingsLine()
            if let name = draft.item.savedPrompt {
                savedPrompt(name, of: def, draft: draft)
            } else {
                ownText(draft)
            }
        case .swarm(let def):
            ScrollView {
                LibrarySwarmFields(
                    def: Binding(
                        get: { if case .swarm(let now) = draft.item { now } else { def } },
                        set: { draft.item = .swarm($0) }),
                    agents: library.agents(for: def))
            }
        case .tool: EmptyView()  // `toolContent` has its fields.
        case .preset(let saved):
            if draft.preset != nil {
                ScrollView {
                    LibraryPresetFields(
                        editor: Binding(
                            get: { draft.preset ?? TriggerPresetEditor(saved.preset) }, set: { draft.preset = $0 }),
                        prompts: draft.prompts)
                }
                .task {
                    draft.prompts = (await library.definitions.listTemplates(root: saved.root) ?? []).map {
                        ConversationSavedPrompt(
                            name: $0.name, description: $0.description, body: $0.body, file: "\($0.name).md",
                            variables: $0.variables)
                    }
                }
            }
        }
    }

    @ViewBuilder
    func ownText(_ draft: DefinitionSession, leading: AnyView? = nil) -> some View {
        if let editor = draft.editor {
            text(
                editor, leading: leading,
                save: {
                    await draft.save(); await reload(draft)
                }
            ) { other in
                editor.openError = "\((other as NSString).lastPathComponent) can't be opened from here."
            }
        }
    }

    /// The saved prompt an agent runs, to read here and change where it is.
    @ViewBuilder
    private func savedPrompt(_ name: String, of def: AgentDefinition, draft: DefinitionSession) -> some View {
        Group {
            if let editor = draft.savedPromptEditor {
                let target = library.prompts(for: def).first { $0.name == name }
                text(
                    editor, action: target.map { prompt in ("Open \(name)", { library.select(.prompt(prompt.id)) }) },
                    save: {}, onOpenFile: { _ in })
            } else {
                Color.clear
            }
        }
        .task(id: name) { draft.showSavedPrompt() }
    }

    private func text(
        _ editor: EditorState, leading: AnyView? = nil, action: (title: String, perform: () -> Void)? = nil,
        save: @escaping () async throws -> Void, onOpenFile: @escaping (String) -> Void
    ) -> some View {
        VStack(spacing: 0) {
            FileEditorStrip(editor: editor, showPreview: $library.showPreview, saysState: true) {
                leading
            } placeholder: {
            }
            SettingsLine()
            FileEditorContent(
                editor: editor, showPreview: library.showPreview, readOnlyAction: action, onOpenFile: onOpenFile,
                save: save)
        }
        .background(Color(nsColor: Theme.cardBackground))
        // Its own text view, so Undo never reaches into another item.
        .id(ObjectIdentifier(editor))
    }

    // MARK: - Notices

    @ViewBuilder
    func failureBanner(_ text: String?, dismiss: @escaping () -> Void) -> some View {
        if let text { InlineErrorBanner(message: text, onDismiss: dismiss) }
    }

    /// For an item saved without its text: the text's editor says the same itself.
    func conflict(_ draft: DefinitionSession) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow).accessibilityHidden(true)
            Text("\(draft.saved.name) changed on disk since it was opened.").font(.caption).lineLimit(2)
            Spacer()
            Button("Reload") { Task { await draft.reload() } }
            Button("Overwrite") {
                Task {
                    await draft.save(overwriting: true); await reload(draft)
                }
            }
        }
        .controlSize(.small)
        .padding(.horizontal, 20).padding(.vertical, 6)
        .background(Color.yellow.opacity(0.15))
    }

    // MARK: - Actions

    func save(_ draft: DefinitionSession) {
        Task {
            await draft.save()
            await reload(draft)
        }
    }

    /// A save can change what the list shows. Nothing to do while it was refused.
    private func reload(_ draft: DefinitionSession) async {
        if !draft.isDirty { await library.load(draft.id.kind, projectRoots: projectRoots) }
    }

    private func delete(_ id: LibraryItemID) {
        let name = name(id)
        Task {
            do { try await library.delete(id, projectRoots: projectRoots) } catch {
                failure = "Could not \(verb(id).lowercased()) \(name): \(error.localizedDescription)"
            }
        }
    }

    /// A tool leaves the list; what it runs stays where it is.
    private func verb(_ id: LibraryItemID?) -> String { id?.kind == .tools ? "Remove" : "Delete" }

    private func deleteText(_ id: LibraryItemID) -> String? {
        if let skill = library.skill(id) {
            return skill.scope == .project
                ? "Its folder is removed from the project's .agents/skills. Commit the change to share it."
                : "Its folder is removed from ~/.agents/skills, and no agent gets it any more."
        }
        if case .tool(let tool) = id, let listed = library.tools.tool(tool) {
            return
                "No agent has it any more, and \(listed.place.name) forgets its keys and its sign-in. The program itself stays."
        }
        return id.kind == .presets ? "Chats that already added it keep their triggers." : nil
    }

    /// Spawn for a prompt or an agent, Run for a swarm: what is saved is what starts.
    @ViewBuilder
    private func startButton(_ draft: DefinitionSession) -> some View {
        let project = appState.libraryProject(at: draft.saved.projectRoot)
        let reason = draft.isDirty ? "Save your changes first" : project == nil ? "Open a project first" : nil
        switch draft.saved {
        case .prompt(let prompt):
            startButton("Spawn", reason: reason) {
                guard let project else { return }
                start(DefinitionsState.launch(prompt), in: project)
            }
        case .agent(let def):
            startButton("Spawn", reason: reason) {
                guard let project else { return }
                library.definitions.launch(def, typed: nil, root: project.projectRoot, failed: { failure = $0 }) {
                    start($0, in: project)
                }
            }
        case .swarm(let def):
            startButton("Run", reason: reason ?? (def.roster.isEmpty ? "Add an agent first" : nil)) {
                guard let project else { return }
                run(def, in: project, draft: draft)
            }
        case .preset, .tool: EmptyView()
        }
    }

    private func startButton(_ title: String, reason: String?, action: @escaping () -> Void) -> some View {
        Button(title, action: action)
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .disabled(reason != nil || isRunning)
            .help(reason ?? title)
            .accessibilityHint(reason ?? "")
    }

    /// Its chat opens in the workspace area, which closes the page.
    private func start(_ launch: DefinitionsState.Launch, in project: ProjectState) {
        project.createAgent(agent: launch.agent, prompt: launch.prompt, selection: nil, command: launch.command,
            role: launch.role)
    }

    private func run(_ def: SwarmDefinition, in project: ProjectState, draft: DefinitionSession) {
        isRunning = true
        Task {
            defer { isRunning = false }
            do {
                let started = try await library.definitions.runSwarm(projectRoot: project.projectRoot, name: def.name)
                draft.notice = "Started \(started.joined(separator: ", "))"
            } catch {
                draft.error = "Could not run \(def.name): \(error.localizedDescription)"
            }
        }
    }
}

import Foundation
import Observation

/// A saved prompt, agent, swarm, trigger preset or tool, with everything the daemon stores for it. The
/// page edits a copy, so a value it doesn't show (an agent's icon) is saved back as it was.
enum LibraryItem: Equatable {
    case prompt(SavedPrompt)
    case agent(AgentDefinition)
    case swarm(SwarmDefinition)
    case preset(TriggerSettingsState.SavedPreset)
    case tool(ToolDraft)

    var id: LibraryItemID {
        switch self {
        case .prompt(let prompt): .prompt(prompt.id)
        case .agent(let def): .agent(def.id)
        case .swarm(let def): .swarm(def.id)
        case .preset(let saved): .preset(saved.id)
        case .tool(let draft): .tool(draft.id)
        }
    }

    var name: String {
        switch self {
        case .prompt(let prompt): prompt.name
        case .agent(let def): def.name
        case .swarm(let def): def.name
        case .preset(let saved): saved.preset.name
        case .tool(let draft): draft.tool.name
        }
    }

    /// The project that holds it; nil for one of every project.
    var projectRoot: String? {
        switch self {
        case .prompt(let prompt): prompt.projectRoot
        case .agent(let def): def.projectRoot
        case .swarm(let def): def.projectRoot
        case .preset(let saved): saved.projectName == nil ? nil : saved.root
        case .tool: nil
        }
    }

    var projectName: String? { projectRoot.map { URL(fileURLWithPath: $0).lastPathComponent } }

    /// The text the file editor holds; nil for an item without one.
    var text: String? {
        get {
            switch self {
            case .prompt(let prompt): prompt.body
            case .agent(let def): def.inlinePrompt ?? ""
            case .tool(let draft): draft.guide
            case .swarm, .preset: nil
            }
        }
        set {
            guard let newValue else { return }
            switch self {
            case .prompt(var prompt):
                prompt.body = newValue
                prompt.variables = SavedPrompt.variables(in: newValue)
                self = .prompt(prompt)
            case .agent(var def):
                // No text and an empty text are the same to the daemon; an agent without one keeps none.
                if newValue != def.inlinePrompt ?? "" { def.inlinePrompt = newValue.isEmpty ? nil : newValue }
                self = .agent(def)
            case .tool(var draft):
                draft.guide = newValue
                self = .tool(draft)
            case .swarm, .preset: break
            }
        }
    }

    /// The saved prompt an agent runs. It wins over the agent's own text, as it does in a swarm.
    var savedPrompt: String? {
        guard case .agent(let def) = self, let template = def.template, !template.isEmpty else { return nil }
        return template
    }

    /// Changes whenever anything stored for the item does: it has no modification time to compare.
    /// Never 0, which stands for an item that is gone.
    var stamp: Int64 {
        let parts: [String?]
        switch self {
        case .prompt(let prompt): parts = [prompt.description, prompt.agent, prompt.command, prompt.body]
        case .agent(let def):
            parts =
                [
                    def.agentType, def.template, def.inlinePrompt, def.icon, def.command,
                    String(def.availableInCommandDialog),
                ] + def.tags
        case .swarm(let def):
            parts =
                [String(def.worktreeCount), def.worktreeTemplate, String(def.includeTerminal)]
                + def.roster.flatMap { [$0.agentDef, $0.role, String($0.quantity)] }
        case .tool(let draft):
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            parts = [(try? encoder.encode(draft.tool)).map { String(decoding: $0, as: UTF8.self) }]
        case .preset(let saved):
            let encoder = JSONEncoder()
            encoder.outputFormatting = .sortedKeys
            let triggers = (try? encoder.encode(saved.preset.triggers)).map { String(decoding: $0, as: UTF8.self) }
            parts = [saved.preset.description, saved.preset.error, triggers]
        }
        // FNV-1a over each part and whether it is there; 52 bits stay exact in a Date.
        var hash: UInt64 = 0xcbf2_9ce4_8422_2325
        for part in parts {
            for byte in (part.map { "+\($0)" } ?? "-").utf8 + [0] { hash = (hash ^ UInt64(byte)) &* 0x100_0000_01b3 }
        }
        return Int64(hash & 0xf_ffff_ffff_ffff) + 1
    }
}

/// One item's unsaved edits: its fields and its text, saved together. It outlives the page and every
/// reload of the library, until its item is deleted.
@Observable
@MainActor
final class DefinitionSession: Identifiable {
    /// How the draft reaches its item. Every one throws the daemon's reason when it refuses.
    struct Store {
        /// The item as the daemon holds it now; nil when it is gone.
        let read: () async throws -> LibraryItem?
        let write: (LibraryItem) async throws -> Void
        /// A saved prompt by name, as the item's project resolves it.
        var prompt: (String) async throws -> SavedPrompt? = { _ in nil }
        /// The host its files are on.
        let hostIdentity: String
    }

    /// What was saved when it was read last: what a save compares with.
    private(set) var saved: LibraryItem
    /// The fields as edited. Its text is the saved one; the editor has the edited one.
    var item: LibraryItem
    /// A trigger preset as edited, in place of the fields.
    var preset: TriggerPresetEditor?
    /// The saved prompts a preset's triggers can send.
    var prompts: [ConversationSavedPrompt] = []
    /// The item's own text in the file editor.
    let editor: EditorState?
    /// The saved prompt an agent runs, read-only.
    private(set) var savedPromptEditor: EditorState?
    private(set) var isSaving = false
    /// A save found the item changed; for the text it is the editor that says so.
    private(set) var hasConflict = false
    var error: String?
    /// What the last Run started, until dismissed.
    var notice: String?

    @ObservationIgnored private let store: Store
    @ObservationIgnored private var hasRead = false

    var id: LibraryItemID { saved.id }

    init(_ item: LibraryItem, store: Store) {
        saved = item
        self.item = item
        self.store = store
        if case .preset(let saved) = item { preset = TriggerPresetEditor(saved.preset) }
        editor = item.text == nil ? nil : EditorState()
        openText()
    }

    // MARK: - What is unsaved

    var isDirty: Bool { hasEditedFields || editor?.hasUnsavedChanges == true }

    private var hasEditedFields: Bool {
        guard let preset, case .preset(let saved) = saved else { return item != saved }
        return !preset.hasSameValues(as: TriggerPresetEditor(saved.preset))
    }

    /// Its text can be changed here: always a prompt's, and an agent's unless it runs a saved prompt.
    var editsText: Bool { editor != nil && item.savedPrompt == nil }

    var canSave: Bool {
        guard isDirty, !isSaving, editor == nil || editor?.currentFile != nil else { return false }
        if case .tool(let draft) = item, !draft.isComplete { return false }
        return preset == nil || preset?.preset(prompts: prompts) != nil
    }

    /// The names the text as edited asks for.
    var variables: [String] { SavedPrompt.variables(in: editor?.currentFile?.content ?? saved.text ?? "") }

    // MARK: - Text

    private var fileName: String { if case .tool = saved { "guide.md" } else { "\(saved.name).md" } }

    /// Where the daemon keeps it, so closing its project counts it with the other unsaved files there.
    private var filePath: String {
        if case .tool(let draft) = saved { return "~/.pu/tools/\(draft.id)/\(fileName)" }
        let folder = if case .agent = saved { "agents" } else { "templates" }
        return "\(saved.projectRoot ?? "~")/.pu/\(folder)/\(fileName)"
    }

    private func openText() {
        guard let editor else { return }
        editor.host = TextHost(
            identity: store.hostIdentity, path: filePath,
            open: { [weak self] in try await self?.readAgain() },
            current: { [weak self] in
                guard let item = try await self?.store.read() else { return nil }
                return (item.text ?? "", item.stamp)
            },
            save: { [weak self] text, expected in
                guard let self else { throw HostError.notFound("It is no longer there.") }
                return try await self.write(text: text, expected: expected)
            })
        editor.openFile(path: filePath, name: fileName)
    }

    /// Shows the saved prompt an agent runs, as it is saved now.
    func showSavedPrompt() {
        guard let name = item.savedPrompt else {
            savedPromptEditor = nil
            return
        }
        let path = "\(saved.projectRoot ?? "~")/.pu/templates/\(name).md"
        guard savedPromptEditor?.readOnlyRoot != path else {
            savedPromptEditor?.reloadFile()
            return
        }
        let prompt = store.prompt
        let read: TextHost.Read = { try await prompt(name).map { ($0.body, LibraryItem.prompt($0).stamp) } }
        let editor = EditorState()
        editor.host = TextHost(
            identity: store.hostIdentity, path: path, open: read, current: read,
            save: { _, _ in throw HostError.pathNotAllowed("Change it in the saved prompt.") })
        editor.readOnlyRoot = path
        editor.readOnlyNote = "Saved prompt, read-only here."
        editor.openFile(path: path, name: "\(name).md")
        savedPromptEditor = editor
    }

    // MARK: - Reading

    /// What the editor opens and reloads with. A reload drops every edit to the item, not only its
    /// text; the first read keeps a field changed before it answered.
    private func readAgain() async throws -> (text: String, stamp: Int64)? {
        guard let fresh = try await store.read() else { return nil }
        let keepsFields = !hasRead && hasEditedFields
        adopt(fresh, keepingFields: keepsFields)
        return (fresh.text ?? "", fresh.stamp)
    }

    private func adopt(_ fresh: LibraryItem, keepingFields: Bool) {
        hasRead = true
        hasConflict = false
        error = nil
        saved = fresh
        if keepingFields {
            item.text = fresh.text
            return
        }
        show(fresh)
    }

    /// Shows what is saved in place of the fields. Rows keep their identity, and with it the field being
    /// typed in its focus.
    private func show(_ stored: LibraryItem) {
        if case (.swarm(let def), .swarm(let shown)) = (stored, item) {
            item = .swarm(def.keepingRows(of: shown))
        } else {
            item = stored
        }
        if case .preset(let saved) = stored, let shown = preset {
            preset = TriggerPresetEditor(saved.preset).keepingRows(of: shown)
        }
    }

    /// Drops the edits and shows what is saved.
    func reload() async {
        if let editor, editor.currentFile != nil { return editor.reloadFile() }
        do {
            guard let fresh = try await store.read() else { throw HostError.notFound("It is no longer there.") }
            adopt(fresh, keepingFields: false)
        } catch {
            self.error = "Could not reload \(saved.name): \(error.localizedDescription)"
        }
    }

    /// Follows a change made elsewhere, unless there are edits: those stay, and saving them says so.
    func refresh() async {
        // It couldn't be read when it was opened. Without its text nothing can be saved.
        if let editor, editor.currentFile == nil { return openText() }
        guard !isDirty, !isSaving, let fresh = try? await store.read(), !isDirty, !isSaving, fresh != saved
        else { return }
        adopt(fresh, keepingFields: false)
        if let text = fresh.text { editor?.show(text, modifiedMs: fresh.stamp) }
    }

    // MARK: - Saving

    /// Saves the fields and the text as one. An item changed since it was read is left alone, and the
    /// page offers Reload or Overwrite (`overwriting`).
    func save(overwriting: Bool = false) async {
        guard canSave || overwriting else { return }
        error = nil
        do {
            if editsText, let editor {
                if overwriting { try await editor.overwriteRemoteChanges() } else { try await editor.saveFile() }
                return
            }
            let expected = overwriting ? try await store.read()?.stamp ?? 0 : saved.stamp
            let text = editor?.currentFile?.content
            let stamp = try await write(text: text, expected: expected)
            if let text { editor?.noteSaved(text, modifiedMs: stamp) }
        } catch HostError.conflict {
            hasConflict = !editsText
        } catch {
            self.error = "Could not save \(saved.name): \(error.localizedDescription)"
        }
    }

    /// Writes the item with `text`, once what is stored is still `expected`. The daemon may tidy what it
    /// stores, so the item is read back for the next comparison.
    private func write(text: String?, expected: Int64?) async throws -> Int64 {
        guard !isSaving else { throw AgentControlFailure(message: "Another change is being saved.") }
        isSaving = true
        defer { isSaving = false }
        if let expected, try await store.read()?.stamp ?? 0 != expected { throw HostError.conflict(saved.name) }
        let (edited, editedPreset) = (item, preset)
        var next = item
        if let text { next.text = text }
        if let preset, case .preset(var saved) = next {
            guard let complete = preset.preset(prompts: prompts) else {
                throw AgentControlFailure(message: "Fill in every trigger first.")
            }
            saved.preset = complete
            next = .preset(saved)
        }
        try await store.write(next)
        let stored = try await store.read() ?? next
        saved = stored
        // What was edited while it was being saved is still unsaved.
        if item == edited, preset.map({ now in editedPreset.map(now.hasSameValues) ?? false }) ?? true {
            show(stored)
        } else {
            item.text = stored.text
        }
        hasConflict = false
        error = nil
        return stored.stamp
    }

    /// Stops what its editors follow, once its item is gone.
    func close() {
        editor?.stopWatching()
        savedPromptEditor?.stopWatching()
    }
}

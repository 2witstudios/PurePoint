import SwiftUI

/// Writes a preset: its name, where it is saved, and its triggers in the order they run.
struct TriggerPresetSheet: View {
    let state: TriggerSettingsState
    @State private var editor: TriggerPresetEditor
    @State private var root: String
    @State private var prompts: [ConversationSavedPrompt] = []
    @State private var error: String?
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss

    init(state: TriggerSettingsState, saved: TriggerSettingsState.SavedPreset? = nil) {
        self.state = state
        _editor = State(initialValue: saved.map { TriggerPresetEditor($0.preset) } ?? TriggerPresetEditor())
        _root = State(initialValue: saved?.root ?? state.projects.first?.root ?? "")
    }

    var body: some View {
        let preset = editor.preset(prompts: prompts)
        let isTaken = editor.isTaken(in: state.saved(for: root))
        SettingsSheet(title: editor.isNew ? "New preset" : editor.name, width: 480) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    details
                    ForEach($editor.items) { $item in trigger($item) }
                    addMenu
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 460)
            if let problem = isTaken ? "\(editor.name) already exists." : error {
                Text(problem).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Save") { if let preset { save(preset) } }
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .disabled(preset == nil || isTaken || state.isChanging)
        }
        .task(id: root) {
            let templates = await appState.agentsHubState.listTemplates(root: root) ?? []
            prompts = templates.map {
                ConversationSavedPrompt(
                    name: $0.name, description: $0.description, body: $0.body, file: "\($0.name).md",
                    variables: $0.variables)
            }
        }
    }

    @ViewBuilder
    private var details: some View {
        if editor.isNew {
            TextField("Name", text: $editor.name).autocorrectionDisabled()
            Picker("Save to", selection: $editor.scope) {
                Text("One project").tag(TriggerPreset.Scope.local)
                Text("Every project").tag(TriggerPreset.Scope.global)
            }
            .pickerStyle(.segmented)
            if editor.scope == .local, state.projects.count > 1 {
                Picker("Project", selection: $root) {
                    ForEach(state.projects) { Text($0.name).tag($0.root) }
                }
            }
        }
        TextField("Description", text: $editor.description)
    }

    private func trigger(_ item: Binding<TriggerPresetEditor.Item>) -> some View {
        let id = item.wrappedValue.id
        let title = item.wrappedValue.editor.event.title
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 6) {
                Text(title).font(.system(size: 13, weight: .semibold)).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                iconButton("arrow.up", "Move \(title) up") { editor.move(id, by: -1) }
                    .disabled(!editor.canMove(id, by: -1))
                iconButton("arrow.down", "Move \(title) down") { editor.move(id, by: 1) }
                    .disabled(!editor.canMove(id, by: 1))
                iconButton("xmark", "Remove \(title)") { editor.remove(id) }
            }
            TriggerEditorFields(editor: item.editor, prompts: prompts)
        }
        .padding(14)
        .background(Color(nsColor: Theme.cardBackground), in: RoundedRectangle(cornerRadius: 10))
        .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(Color.primary.opacity(0.09)) }
    }

    private func iconButton(_ symbol: String, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { Image(systemName: symbol).font(.system(size: 11, weight: .semibold)) }
            .buttonStyle(SettingsButtonStyle(square: true)).help(label).accessibilityLabel(label)
    }

    private var addMenu: some View {
        Menu("Add trigger") {
            ForEach([TriggerCatalog.chat, TriggerCatalog.pullRequest(nil)]) { group in
                Section(group.title) {
                    ForEach(group.events, id: \.self) { event in Button(event.title) { editor.add(event) } }
                }
            }
        }
        .fixedSize()
    }

    private func save(_ preset: TriggerPreset) {
        Task {
            error = await state.save(preset, root: root)
            if error == nil { dismiss() }
        }
    }
}

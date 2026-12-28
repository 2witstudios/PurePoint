import SwiftUI

// The fields of each kind of item. The name and who it is for are in the header.

/// Fields side by side, as many as fit.
private struct LibraryFieldGrid<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 170), spacing: 20, alignment: .topLeading)], alignment: .leading,
            spacing: 16
        ) { content }
        .padding(20)
        .font(.system(size: 13))
    }
}

/// A control under its name.
struct LibraryField<Control: View>: View {
    let name: String
    @ViewBuilder var control: Control

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            // The control says it to VoiceOver.
            Text(name).font(.system(size: 12)).foregroundStyle(.secondary).accessibilityHidden(true)
            control.labelsHidden().accessibilityLabel(name)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// What a terminal runs. An empty one is none.
private struct CommandField: View {
    @Binding var command: String?

    var body: some View {
        LibraryField(name: "Command") {
            TextField(
                "Command", text: Binding(get: { command ?? "" }, set: { command = $0.isEmpty ? nil : $0 }),
                prompt: Text("npm run dev")
            )
            .textFieldStyle(.roundedBorder)
            .font(.system(size: 12, design: .monospaced))
            .autocorrectionDisabled()
            #if os(iOS)
                .textInputAutocapitalization(.never)
            #endif
        }
    }
}

/// An agent type, with one the app doesn't know kept as a choice.
private struct AgentTypePicker: View {
    let name: String
    @Binding var type: String
    let choices: [String]

    var body: some View {
        LibraryField(name: name) {
            Picker(name, selection: $type) {
                ForEach(choices.contains(type) ? choices : choices + [type], id: \.self) {
                    Text($0.isEmpty ? "Any" : $0).tag($0)
                }
            }
        }
    }
}

struct LibraryPromptFields: View {
    @Binding var prompt: SavedPrompt
    let variables: [String]

    var body: some View {
        LibraryFieldGrid {
            LibraryField(name: "Description") {
                TextField("Description", text: $prompt.description).textFieldStyle(.roundedBorder)
            }
            AgentTypePicker(name: "Agent", type: $prompt.agent, choices: AgentTypes.withAny)
            if prompt.agent == "terminal" { CommandField(command: $prompt.command) }
            if !variables.isEmpty {
                LibraryField(name: "Variables") {
                    Text(variables.joined(separator: ", ")).font(.system(size: 12, design: .monospaced))
                        .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        .accessibilityValue(variables.joined(separator: ", "))
                }
            }
        }
    }
}

struct LibraryAgentFields: View {
    @Binding var def: AgentDefinition
    /// The saved prompts it can run.
    let prompts: [SavedPrompt]
    /// The project whose roles they can start in; nil while none is open.
    let rolesRoot: String?
    /// The names of those roles, once they are read.
    let readRoles: () async -> [String]
    @State fileprivate var roles: [String] = []

    var body: some View {
        LibraryFieldGrid {
            AgentTypePicker(name: "Agent type", type: $def.agentType, choices: AgentTypes.all)
            LibraryField(name: "Tags") { TagsField(tags: $def.tags) }
            if def.agentType == "terminal" { CommandField(command: $def.command) }
            LibraryField(name: "Prompt") {
                Picker(
                    "Prompt",
                    selection: Binding(
                        get: { def.template ?? "" }, set: { def.template = $0.isEmpty ? nil : $0 })
                ) {
                    Text("Its own").tag("")
                    ForEach(prompts) { Text($0.name).tag($0.name) }
                    if let name = def.template, !name.isEmpty, !prompts.contains(where: { $0.name == name }) {
                        Text("\(name) (missing)").tag(name)
                    }
                }
            }
            if def.takesRole || def.role != nil { roleField }
            Toggle("Available in command dialog", isOn: $def.availableInCommandDialog)
                .fixedSize()
                .padding(.top, 20)
        }
        .task(id: rolesRoot) { roles = await readRoles() }
    }
}

private extension LibraryAgentFields {
    var roleField: some View {
        let role = Binding(get: { def.role ?? Roles.full }, set: { def.role = Roles.sent($0) })
        let listed = roles.contains(Roles.full) ? roles : [Roles.full] + roles
        return LibraryField(name: "Role") {
            Picker("Role", selection: role) {
                ForEach(listed.contains(role.wrappedValue) ? listed : listed + [role.wrappedValue], id: \.self) {
                    Text(Roles.title($0)).tag($0)
                }
            }
        }
    }
}

/// Tags typed with commas between them, kept as typed while the field has them.
private struct TagsField: View {
    @Binding var tags: [String]
    @State private var text = ""

    var body: some View {
        TextField("Tags", text: $text, prompt: Text("review, cleanup"))
            .textFieldStyle(.roundedBorder)
            .autocorrectionDisabled()
            .onAppear { text = tags.joined(separator: ", ") }
            .onChange(of: text) { if Self.tags(in: text) != tags { tags = Self.tags(in: text) } }
            .onChange(of: tags) { if Self.tags(in: text) != tags { text = tags.joined(separator: ", ") } }
    }

    static func tags(in text: String) -> [String] {
        text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}

struct LibrarySwarmFields: View {
    @Binding var def: SwarmDefinition
    /// The names of the agents it can start.
    let agents: [String]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            LibraryFieldGrid {
                LibraryField(name: "Worktrees") { CountField(name: "Worktrees", count: $def.worktreeCount) }
                LibraryField(name: "Worktree template") {
                    TextField("Worktree template", text: $def.worktreeTemplate, prompt: Text("refactor-{index}"))
                        .textFieldStyle(.roundedBorder).autocorrectionDisabled()
                }
                Toggle("Include terminal", isOn: $def.includeTerminal)
                    .fixedSize()
                    .padding(.top, 20)
            }
            SettingsLine()
            roster
        }
    }

    private var roster: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Roster").font(.system(size: 13, weight: .semibold)).accessibilityAddTraits(.isHeader)
            ForEach(Array($def.roster.enumerated()), id: \.element.id) { index, $entry in
                HStack(alignment: .bottom, spacing: 12) {
                    LibraryField(name: "Agent") {
                        Picker("Agent", selection: $entry.agentDef) {
                            ForEach(agents, id: \.self) { Text($0).tag($0) }
                            if !agents.contains(entry.agentDef) {
                                Text(entry.agentDef.isEmpty ? "" : "\(entry.agentDef) (missing)").tag(entry.agentDef)
                            }
                        }
                    }
                    LibraryField(name: "Role") {
                        TextField("Role", text: $entry.role).textFieldStyle(.roundedBorder)
                    }
                    LibraryField(name: "Quantity") { CountField(name: "Quantity", count: $entry.quantity) }
                    Button {
                        def.roster.removeAll { $0.id == entry.id }
                    } label: {
                        Image(systemName: "xmark").font(.system(size: 11, weight: .semibold))
                    }
                    .buttonStyle(SettingsButtonStyle(square: true))
                    .help("Remove agent \(index + 1)")
                    .accessibilityLabel("Remove agent \(index + 1)")
                }
            }
            Button("Add agent") {
                def.roster.append(SwarmRosterItem(agentDef: agents.first ?? "", role: "", quantity: 1))
            }
            .buttonStyle(SettingsButtonStyle())
            .disabled(agents.isEmpty)
        }
        .font(.system(size: 13))
        .padding(20)
    }
}

/// A count of at least one.
private struct CountField: View {
    let name: String
    @Binding var count: Int

    var body: some View {
        Stepper(value: $count, in: 1...max(100, count)) {
            Text("\(count)").monospacedDigit()
        }
        .accessibilityValue("\(count)")
        .frame(minHeight: 22)
    }
}

/// A preset's description, and its triggers in the order they run.
struct LibraryPresetFields: View {
    @Binding var editor: TriggerPresetEditor
    let prompts: [ConversationSavedPrompt]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            LibraryFieldGrid {
                LibraryField(name: "Description") {
                    TextField("Description", text: $editor.description).textFieldStyle(.roundedBorder)
                }
            }
            ForEach(Array($editor.items.enumerated()), id: \.element.id) { index, $item in
                SettingsLine()
                trigger($item, number: index + 1)
            }
            SettingsLine()
            addMenu.padding(20)
        }
    }

    private func trigger(_ item: Binding<TriggerPresetEditor.Item>, number: Int) -> some View {
        let id = item.wrappedValue.id
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 6) {
                Text("Trigger \(number)").font(.system(size: 13, weight: .semibold)).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                iconButton("arrow.up", "Move trigger \(number) up") { editor.move(id, by: -1) }
                    .disabled(!editor.canMove(id, by: -1))
                iconButton("arrow.down", "Move trigger \(number) down") { editor.move(id, by: 1) }
                    .disabled(!editor.canMove(id, by: 1))
                iconButton("xmark", "Remove trigger \(number)") { editor.remove(id) }
            }
            LibraryField(name: "When") {
                Picker(
                    "When",
                    selection: Binding(
                        get: { item.wrappedValue.editor.event },
                        // Another event has its own suggestion and choices, so it starts over.
                        set: {
                            if $0 != item.wrappedValue.editor.event {
                                item.wrappedValue.editor = TriggerEditor(event: $0)
                            }
                        })
                ) {
                    ForEach(Self.groups) { group in
                        Section(group.title) { ForEach(group.events, id: \.self) { Text($0.title).tag($0) } }
                    }
                }
            }
            TriggerEditorFields(editor: item.editor, prompts: prompts)
        }
        .frame(maxWidth: 640, alignment: .leading)
        .padding(20)
    }

    private static let groups = [TriggerCatalog.chat, TriggerCatalog.pullRequest(nil)]

    private func iconButton(_ symbol: String, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { Image(systemName: symbol).font(.system(size: 11, weight: .semibold)) }
            .buttonStyle(SettingsButtonStyle(square: true)).help(label).accessibilityLabel(label)
    }

    private var addMenu: some View {
        Menu("Add trigger") {
            ForEach(Self.groups) { group in
                Section(group.title) {
                    ForEach(group.events, id: \.self) { event in Button(event.title) { editor.add(event) } }
                }
            }
        }
        .fixedSize()
    }
}

import SwiftUI

// The sheets of the Tools section: a new tool, and bringing in the servers that Claude, Codex and
// OpenCode already have.

/// Which computer, when there are several.
private struct ToolPlacePicker: View {
    let label: String
    let places: [ToolPlace]
    @Binding var place: ToolPlace?

    var body: some View {
        if places.count > 1 {
            Picker(label, selection: $place) {
                ForEach(places) { Text($0.isHub ? "\($0.name) (hub)" : $0.name).tag(Optional($0)) }
            }
        }
    }
}

private struct ToolSheetError: View {
    let text: String

    var body: some View {
        Text(text).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
            .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
    }
}

struct NewToolSheet: View {
    let library: LibraryState

    @Environment(\.dismiss) private var dismiss
    @State private var kind = ToolKind.web
    @State private var what = ""
    /// Nil: named and placed by what it runs.
    @State private var typedName: String?
    @State private var chosen: ToolPlace?
    @State private var isSaving = false
    @State private var error: String?

    private var name: String { typedName ?? OwnTool.suggestedName(kind, what) }

    var body: some View {
        let places = library.tools.reachablePlaces
        let place = chosen ?? ToolPlace.suggested(for: kind, among: places)
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        SettingsSheet(title: "New tool") {
            Form {
                Picker("Kind", selection: $kind) { ForEach(ToolKind.allCases) { Text($0.title).tag($0) } }
                TextField(kind == .web ? "Address" : "Command", text: $what, prompt: Text(example))
                    .accessibilityIdentifier("library-tool-what")
                TextField("Name", text: Binding(get: { self.name }, set: { typedName = $0 }))
                    .accessibilityIdentifier("library-sheet-name")
                ToolPlacePicker(label: "Runs on", places: places, place: Binding(get: { place }, set: { chosen = $0 }))
            }
            .textFieldStyle(.roundedBorder)
            .autocorrectionDisabled()
            #if os(iOS)
                .formStyle(.columns)
                .textInputAutocapitalization(.never)
            #endif
            Text(
                "Agents on all your computers can use it, wherever it runs. Keys and other secrets come next, once it is added."
            )
            .font(.system(size: 11)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if let problem = place == nil ? "No computer can be reached to add it to." : error {
                ToolSheetError(text: problem)
            }
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Add") {
                guard let place else { return }
                (isSaving, error) = (true, nil)
                Task {
                    defer { isSaving = false }
                    do {
                        try await library.add(OwnTool(name: name, kind: kind, what: what), to: place)
                        dismiss()
                    } catch { self.error = error.localizedDescription }
                }
            }
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .keyboardShortcut(.defaultAction)
            .disabled(
                name.isEmpty || what.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || place == nil
                    || isSaving)
        }
    }

    private var example: String {
        switch kind {
        case .web: "https://mcp.linear.app/mcp"
        case .server: "npx -y @modelcontextprotocol/server-memory"
        case .program: "ffmpeg"
        }
    }
}

struct BringInToolsSheet: View {
    let library: LibraryState

    @Environment(\.dismiss) private var dismiss
    @State private var place: ToolPlace?
    @State private var found: [FoundTool]?
    @State private var picked: Set<String> = []
    @State private var isSaving = false
    @State private var error: String?

    var body: some View {
        let places = library.tools.reachablePlaces
        SettingsSheet(title: "Bring in tools", width: 520) {
            if places.count > 1 {
                Form { ToolPlacePicker(label: "Found on", places: places, place: $place) }
                    #if os(iOS)
                        .formStyle(.columns)
                    #endif
            }
            Text(
                "They are copied with their keys, and every agent gets them. The settings of Claude, Codex and OpenCode stay as they are."
            )
            .font(.system(size: 11)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            list
            if let problem = places.isEmpty ? "No computer can be reached." : error { ToolSheetError(text: problem) }
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button(picked.isEmpty ? "Bring in" : "Bring in \(picked.count)", action: bringIn)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction)
                .disabled(picked.isEmpty || isSaving)
        }
        .onAppear { place = place ?? ToolPlace.suggested(for: .server, among: places) }
        .task(id: place) { await look() }
    }

    @ViewBuilder
    private var list: some View {
        if let found, !found.isEmpty {
            ScrollView {
                VStack(alignment: .leading, spacing: 10) { ForEach(found, content: row) }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 280)
            .fixedSize(horizontal: false, vertical: found.count < 6)
        } else if error == nil, place != nil {
            Text(found == nil ? "Looking…" : "Claude, Codex and OpenCode have no servers of their own here.")
                .foregroundStyle(.secondary)
        }
    }

    private func row(_ tool: FoundTool) -> some View {
        Toggle(
            isOn: Binding(
                get: { picked.contains(tool.id) },
                set: { if $0 { picked.insert(tool.id) } else { picked.remove(tool.id) } })
        ) {
            VStack(alignment: .leading, spacing: 1) {
                Text(tool.tool.name)
                Text(tool.note).font(.system(size: 11)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .disabled(!tool.canBringIn)
    }

    private func look() async {
        (found, picked, error) = (nil, [], nil)
        guard let place else { return }
        do {
            let all = try await library.tools.find(on: place)
            guard !Task.isCancelled else { return }
            (found, picked) = (all, Set(all.filter(\.canBringIn).map(\.id)))
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func bringIn() {
        guard let place else { return }
        (isSaving, error) = (true, nil)
        Task {
            defer { isSaving = false }
            do {
                try await library.bringIn(Array(picked), on: place)
                dismiss()
            } catch { self.error = error.localizedDescription }
        }
    }
}

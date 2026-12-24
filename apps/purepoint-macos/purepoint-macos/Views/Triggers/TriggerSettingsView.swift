import SwiftUI

/// Settings › Agents › Triggers: presets any chat can add, and each project's commit checks.
struct TriggerSettingsView: View {
    let state: TriggerSettingsState
    let projectRoots: [String]
    @State private var sheet: PresetSheet?
    @State private var deleting: TriggerSettingsState.SavedPreset?

    private enum PresetSheet: Identifiable {
        case new
        case edit(TriggerSettingsState.SavedPreset)

        var id: String {
            switch self {
            case .new: ""
            case .edit(let saved): saved.id
            }
        }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if let error = state.error {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(Color(nsColor: Theme.sidebarErrorText)).textSelection(.enabled)
                }
                presets
                commitChecks
            }
            .font(.system(size: 12.5))
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .task(id: projectRoots) { await state.load(projectRoots: projectRoots) }
        .sheet(item: $sheet) { sheet in
            Group {
                switch sheet {
                case .new: TriggerPresetSheet(state: state)
                case .edit(let saved): TriggerPresetSheet(state: state, saved: saved)
                }
            }
            .presentedControlDefaults()
        }
        .confirmationDialog(
            "Delete \(deleting?.preset.name ?? "")?",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting
        ) { saved in
            Button("Delete", role: .destructive) { Task { await state.delete(saved) } }
        } message: { _ in
            Text("Chats that already added it keep their triggers.")
        }
    }

    private var presets: some View {
        SettingsCard(title: "Presets") {
            Button("New") { sheet = .new }
                .buttonStyle(SettingsButtonStyle())
                .accessibilityLabel("New preset")
                .disabled(state.projects.isEmpty)
        } content: {
            if state.presets.isEmpty {
                SettingsCardSection { Text("No presets yet").foregroundStyle(.secondary) }
            }
            ForEach(state.presets) { saved in
                SettingsCardSection { presetRow(saved) }
            }
        }
    }

    private func presetRow(_ saved: TriggerSettingsState.SavedPreset) -> some View {
        let preset = saved.preset
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 8) {
                    Text(preset.name).fontWeight(.medium)
                    Text(saved.projectName ?? "Every project").font(.system(size: 11)).foregroundStyle(.secondary)
                }
                if let error = preset.error {
                    Text(error).font(.system(size: 11)).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                        .textSelection(.enabled)
                } else if !preset.description.isEmpty {
                    Text(preset.description).font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityElement(children: .combine)
            Spacer(minLength: 0)
            // A file that can't be read is fixed in the file, or deleted here.
            if preset.error == nil {
                Button("Edit") { sheet = .edit(saved) }.accessibilityLabel("Edit \(preset.name)")
            }
            Button("Delete") { deleting = saved }.accessibilityLabel("Delete \(preset.name)")
        }
        .buttonStyle(SettingsButtonStyle())
        .disabled(state.isChanging)
    }

    private var commitChecks: some View {
        SettingsCard(title: "Commit checks") {
            SettingsCardSection {
                Text("They must pass before Git commits or pushes. Each computer turns on its own.")
                    .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            ForEach(state.projects) { project in
                SettingsCardSection {
                    Text(project.name).fontWeight(.medium).accessibilityAddTraits(.isHeader)
                    CommitChecksView(state: project.checks)
                }
            }
        }
    }
}

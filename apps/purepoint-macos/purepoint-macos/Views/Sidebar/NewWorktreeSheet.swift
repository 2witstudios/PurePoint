import SwiftUI

/// New worktree for a project at several locations (MESH-PROJ.5, C6): where to create it,
/// then a fetch failure's message with its explicit "Use local <base>" choice. The same sheet
/// on the Mac and the iPad; its state is `NewWorktreeModel`'s.
struct NewWorktreeSheet: View {
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @Bindable var model: NewWorktreeModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(model.title).font(.headline)

            if model.showsPicker {
                Picker("Location", selection: Binding(
                    get: { model.selectedId ?? "" },
                    set: { model.choose($0) })
                ) {
                    ForEach(model.options) { option in
                        Text(option.label)
                            .tag(option.id)
                            .selectionDisabled(!option.isEnabled)
                    }
                }
                .disabled(model.isCreating)
            }

            if let warning = model.selected?.warning {
                Label(warning, systemImage: "exclamationmark.triangle")
                    .font(.system(size: 11)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("newWorktreeLocationWarning")
            }

            if let error = model.errorMessage {
                Text(error).font(.system(size: 11)).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel("Error: \(error)")
            }

            HStack {
                if model.isCreating {
                    ProgressView().controlSize(.small)
                        .accessibilityLabel("Creating")
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                if let useLocal = model.useLocalTitle {
                    Button(useLocal) { appState.confirmNewWorktree(model, allowLocalBase: true) }
                        .disabled(!model.canCreate)
                }
                Button(model.errorMessage == nil ? "Create" : "Retry") { appState.confirmNewWorktree(model) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.canCreate)
            }
        }
        .padding(20)
        .frame(width: 420)
        .presentedControlDefaults()
    }
}

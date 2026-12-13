import SwiftUI

/// Open a project at a computer without a checkout of it (MESH-PROJ.4, C5): that computer's
/// daemon clones the remote with its own git credentials into the chosen folder and registers
/// it. The same sheet on the Mac and the iPad; its state and messages are
/// `OpenAtComputerModel`'s.
struct OpenAtComputerSheet: View {
    @Environment(AppState.self) private var appState
    @Bindable var model: OpenAtComputerModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(model.title).font(.headline)
            Text("\(model.computerName) clones the project with its own git credentials and adds it as another checkout.")
                .font(.system(size: 11)).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            Form {
                LabeledContent("Remote") {
                    Text(model.remoteURL).textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                }
                TextField("Folder", text: $model.destination, prompt: Text("Folder on \(model.computerName)"))
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
            }
            .disabled(model.isCloning)

            if model.isCloning {
                VStack(alignment: .leading, spacing: 4) {
                    if let fraction = model.fraction {
                        ProgressView(value: fraction)
                    } else {
                        ProgressView().progressViewStyle(.linear)
                    }
                    Text(model.isCancelling ? "Cancelling\u{2026}" : model.phaseText)
                        .font(.system(size: 11)).foregroundStyle(.secondary)
                }
                .accessibilityElement(children: .combine)
            }

            if let error = model.errorMessage {
                Text(error).font(.system(size: 11)).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel("Error: \(error)")
            }

            HStack {
                Spacer()
                Button("Cancel") {
                    Task { await appState.cancelOpenAt(model) }
                }
                .keyboardShortcut(.cancelAction)
                .disabled(model.isCancelling)
                Button("Open") {
                    Task { await appState.confirmOpenAt(model) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!model.canOpen)
            }
        }
        .padding(20)
        .frame(width: 460)
        .interactiveDismissDisabled(model.isCloning)
        .presentedControlDefaults()
    }
}

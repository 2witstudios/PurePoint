import SwiftUI

/// Publish a checkout with no remote (MESH-PROJ.3, C4): add a remote and push its current
/// branch, through the checkout's own daemon. The same sheet on the Mac and the iPad; its
/// state and messages are `PublishProjectModel`'s.
struct PublishProjectSheet: View {
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @Bindable var model: PublishProjectModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(model.title).font(.headline)
            Text(model.subtitle)
                .font(.system(size: 11)).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            Form {
                TextField("Remote URL", text: $model.remoteURL, prompt: Text("git@github.com:you/repo.git"))
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.URL)
                    #endif
                TextField("Remote name", text: $model.remoteName, prompt: Text(PublishProjectModel.defaultRemoteName))
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                if model.offersPush {
                    Toggle(model.pushLabel, isOn: $model.push)
                }
            }
            .disabled(model.isPublishing)

            if let error = model.errorMessage {
                Text(error).font(.system(size: 11)).foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityLabel("Error: \(error)")
            }

            HStack {
                if model.isPublishing {
                    ProgressView().controlSize(.small)
                        .accessibilityLabel("Publishing")
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Publish") {
                    Task { await appState.confirmPublish(model) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!model.canPublish)
            }
        }
        .padding(20)
        .frame(width: 440)
        .presentedControlDefaults()
    }
}

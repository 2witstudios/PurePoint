#if os(iOS)
import SwiftUI

/// Push notifications on iPad (PUSH-4.1): which agent events a machine's daemon pushes to this
/// device while the app is closed. Shown only in builds configured with a relay.
struct PushSettingsGroup: View {
    @AppStorage(PushSettings.enabledKey) private var enabled = true
    @AppStorage(PushSettings.questionKey) private var question = true
    @AppStorage(PushSettings.permissionKey) private var permission = true
    @AppStorage(PushSettings.finishedKey) private var finished = false
    @AppStorage(PushSettings.errorKey) private var error = false
    @AppStorage(PushSettings.previewsKey) private var previews = false

    var body: some View {
        if PushRegistrar.shared.isAvailable {
            GroupBox("Push notifications") {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("Push agent events when PurePoint is closed", isOn: $enabled)
                    Group {
                        Toggle("Questions", isOn: $question)
                        Toggle("Permission requests", isOn: $permission)
                        Toggle("Finished turns", isOn: $finished)
                        Toggle("Errors", isOn: $error)
                        Toggle("Show previews", isOn: $previews)
                    }
                    .disabled(!enabled)
                    Text(PushSettings.explanation)
                        .font(.caption).foregroundStyle(.secondary)
                }
                .padding(.vertical, 8)
            }
            .groupBoxStyle(SettingsGroupBoxStyle())
            .onChange(of: [enabled, question, permission, finished, error, previews]) { _, _ in
                PushRegistrar.shared.refresh()
            }
        }
    }
}
#endif

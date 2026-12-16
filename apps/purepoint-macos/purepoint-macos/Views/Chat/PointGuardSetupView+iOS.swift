#if os(iOS)
import SwiftUI

/// The iPad twin of the Mac Point Guard setup. The iPad never hosts Point Guard, so it has no
/// agent options of its own (REQ-IPAD-038). Point Guard runs on the computer open in Devices,
/// reached over the mesh device session (C47); this shows that and links there.
struct PointGuardSetupView: View {
    @ObservedObject var chat: PiChatModel
    /// Opens Settings › Devices; the caller closes any sheet this view is in first.
    var onOpenDevices: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label(chat.connectionStatus, systemImage: chat.connected ? "checkmark.circle" : "circle")
            Text("Point Guard runs on the computer open in Devices. Its provider, model and conversations are set on that computer.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if let error = chat.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if let onOpenDevices {
                HStack {
                    Text("Join a mesh, open a computer and see this iPad's access in Devices.")
                        .font(.callout).foregroundStyle(.secondary)
                    Spacer()
                    Button("Open Devices") { onOpenDevices() }
                }
            }
        }
    }
}
#endif

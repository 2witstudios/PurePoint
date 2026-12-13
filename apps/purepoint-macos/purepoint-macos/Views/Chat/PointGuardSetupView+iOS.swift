#if os(iOS)
import SwiftUI

/// The iPad twin of the Mac Point Guard setup. The iPad never hosts Point Guard, so it has no
/// agent options of its own (REQ-IPAD-038). Pairing, the Macs it controls and its access there
/// live in Settings › Devices (LANP-13); this shows which Mac Point Guard uses and links there.
struct PointGuardSetupView: View {
    @ObservedObject var chat: PiChatModel
    /// Opens Settings › Devices; the caller closes any sheet this view is in first.
    var onOpenDevices: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label(chat.connectionStatus, systemImage: chat.connected ? "checkmark.circle" : "circle")
            Text(chat.pairedMacs.selected.map { "Point Guard runs on \($0.name). Its provider, model and conversations are set on that Mac." }
                 ?? "Point Guard runs on your Mac. Add your Mac in Devices to use it from this iPad.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if let error = chat.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if let onOpenDevices {
                HStack {
                    Text("Add computers, choose which Mac to use and see this iPad's access in Devices.")
                        .font(.callout).foregroundStyle(.secondary)
                    Spacer()
                    Button("Open Devices") { onOpenDevices() }
                }
            }
        }
    }
}
#endif

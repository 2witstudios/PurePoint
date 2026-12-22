#if os(iOS)
import SwiftUI

/// Add machine on the iPad, from Settings › Devices and the sidebar footer: join a mesh by its
/// invite (C47), and its machines appear.
struct AddDeviceSheet: View {
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Add machine").font(.title3.weight(.semibold)).padding([.horizontal, .top], 20)
            MeshInviteEntry(membership: appState.deviceMesh.membership) { dismiss() }
        }
        .frame(width: 460)
        // Presented as a sheet, which does not inherit the root's Mac control defaults.
        .presentedControlDefaults()
    }
}
#endif

#if os(iOS)
import SwiftUI

/// Add computer on the iPad, from Settings › Devices and the sidebar footer: join a mesh by its
/// invite (C47), or add any computer over SSH with the Add Machine flow as it is (REQ-IPAD-029, 030).
struct AddDeviceSheet: View {
    enum Method: String, CaseIterable, Identifiable {
        case mesh, ssh
        /// What the sidebar's Add device opens on.
        static let primary = Method.mesh
        var id: String { rawValue }
        var title: String {
            switch self {
            case .mesh: "Join a mesh"
            case .ssh: "Computer over SSH"
            }
        }
    }

    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var method: Method
    private let sshFlow: AddMachineFlow?

    /// `sshFlow` is given when something else already drives Add Machine (the DEBUG launch argument).
    init(method: Method = .primary, sshFlow: AddMachineFlow? = nil) {
        _method = State(initialValue: method)
        self.sshFlow = sshFlow
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Add computer").font(.title3.weight(.semibold))
                Picker("Add", selection: $method) {
                    ForEach(Method.allCases) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden()
                .accessibilityIdentifier("add-device-method")
            }
            .padding([.horizontal, .top], 20)
            switch method {
            case .mesh:
                MeshInviteEntry(membership: appState.deviceMesh.membership) { dismiss() }
            case .ssh:
                AddMachineSheet(flow: sshFlow)
            }
        }
        .frame(width: 460)
        // Presented as a sheet, which does not inherit the root's Mac control defaults.
        .presentedControlDefaults()
    }
}
#endif

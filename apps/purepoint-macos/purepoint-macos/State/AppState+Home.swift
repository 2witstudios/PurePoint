import Foundation

// Home from Settings › Devices (MESH-ONE): with no Computers section in the sidebar, a
// computer's row in Devices is where its Home sessions are reached.

@MainActor
extension AppState {
    /// The newest Home session on a computer (nil: this computer), if one is open.
    func newestHomeWorkspaceId(on machine: MachineState?) -> String? {
        guard let home = machine.map({ $0.homeWorkspace }) ?? localMachineHome else { return nil }
        return registry?.workspacesByProject[home.projectId]?.last?.id
    }

    /// Shows the computer's newest Home session in the main window and closes Settings.
    /// False when it has none.
    @discardableResult
    func openNewestHomeSession(on machine: MachineState?) -> Bool {
        guard let id = newestHomeWorkspaceId(on: machine) else { return false }
        showSettings = false
        pendingSelectWorkspaceId = id
        return true
    }
}

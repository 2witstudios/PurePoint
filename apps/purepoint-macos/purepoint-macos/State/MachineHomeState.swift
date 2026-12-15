import Foundation

extension DaemonClient {
    func machineHome() async throws -> MachineHomeInfo {
        switch try await send(.openMachineHome) {
        case .machineHome(let info): return info
        case .error(let code, _, _) where code == "PARSE_ERROR":
            throw MachineOpenProjectError(message: "Update PurePoint on this machine to use Home sessions.")
        case .error(_, let message, _): throw MachineOpenProjectError(message: message)
        default: throw MachineOpenProjectError(message: "This daemon did not report its Home workspace.")
        }
    }

    func addGitProject(_ path: String, scope: String) async throws {
        switch try await send(.addGitProject(projectRoot: path, scope: scope)) {
        case .initResult: return
        case .error(_, let message, _): throw MachineOpenProjectError(message: message)
        default: throw MachineOpenProjectError(message: "The daemon did not register the project.")
        }
    }
}

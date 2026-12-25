import Foundation

nonisolated struct DaemonWorkspaceService: WorkspaceService {
    static let manifestFilename = "manifest-v2.json"
    var client = DaemonEndpoint.local.makeClient()

    func manifestPath(projectRoot: String) -> String {
        URL(fileURLWithPath: projectRoot, isDirectory: true)
            .appendingPathComponent(".pu", isDirectory: true)
            .appendingPathComponent(Self.manifestFilename)
            .path
    }

    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        let response = try await client.send(.status(projectRoot: projectRoot))

        switch response {
        case .statusReport(let worktrees, let agents):
            let worktreeModels = Self.parseWorktrees(worktrees)
            let rootAgents = agents.map(AgentModel.init(from:))
            return WorkspaceSnapshot(worktrees: worktreeModels, rootAgents: rootAgents)
        case .error("MANIFEST_MIGRATION_REQUIRED", let message, _):
            throw DaemonWorkspaceError.manifestMigrationRequired(message)
        case .error(_, let message, _):
            throw DaemonWorkspaceError.rejected(message)
        default:
            throw DaemonWorkspaceError.unexpectedResponse("\(response)")
        }
    }

    static func parseWorktrees(_ entries: [WorktreeEntry]) -> [WorktreeModel] {
        entries.map { entry in
            let agents = entry.agents.values
                .map { agent in
                    var model = AgentModel(from: agent)
                    if model.signal?.identity.worktree_id != entry.id { model.signal = nil }
                    return model
                }
                // By ID among equals: a dictionary's order differs between two reads of the same status.
                .sorted(by: { ($0.startedAt, $0.id) < ($1.startedAt, $1.id) })

            return WorktreeModel(
                id: entry.id,
                name: entry.name,
                path: entry.path,
                branch: entry.branch,
                status: entry.status,
                agents: agents,
                baseBranch: entry.baseBranch,
                parentWorktreeId: entry.parentWorktreeId
            )
        }
    }
}

enum DaemonWorkspaceError: Error, LocalizedError {
    case manifestMigrationRequired(String)
    case rejected(String)
    case unexpectedResponse(String)

    var errorDescription: String? {
        switch self {
        case .manifestMigrationRequired(let message): message
        case .rejected(let msg): msg
        case .unexpectedResponse(let detail): "Unexpected response from daemon: \(detail)"
        }
    }
}

import Foundation
import Observation

/// The trigger presets (Agents & skills) and commit checks (Settings) of every open project on one
/// daemon.
@MainActor
@Observable
final class TriggerSettingsState {
    struct Project: Identifiable {
        let root: String
        let checks: CommitChecksState
        var id: String { root }
        var name: String { URL(fileURLWithPath: root).lastPathComponent }
    }

    struct SavedPreset: Identifiable, Equatable {
        var preset: TriggerPreset
        /// The project asked for it, and the one its file is in unless it is for every project.
        let root: String
        /// Nil for a preset of every project.
        let projectName: String?
        var id: String { projectName == nil ? preset.id : "\(root):\(preset.id)" }
    }

    private(set) var projects: [Project] = []
    private(set) var presets: [SavedPreset] = []
    private(set) var error: String?
    /// A load has answered, with presets or without.
    private(set) var hasLoaded = false

    @ObservationIgnored private let client: DaemonClient
    /// Counts loads, so only the newest one's answer shows.
    @ObservationIgnored private var loads = 0

    /// The daemon this talks to.
    var socketPath: String { client.socketPath }

    init(client: DaemonClient = DaemonEndpoint.local.makeClient()) { self.client = client }

    /// One project that can't be read keeps the presets it listed before and doesn't hide the others.
    func load(projectRoots: [String]) async {
        loads += 1
        let load = loads
        if projects.map(\.root) != projectRoots {
            projects = projectRoots.map { root in
                projects.first { $0.root == root }
                    ?? Project(root: root, checks: CommitChecksState(ask: service(root).commitChecks))
            }
        }
        var found: [SavedPreset] = []
        var failure: String?
        for root in DefinitionsState.asked(projectRoots) {
            let listed: [SavedPreset]
            do {
                listed = try await list(root)
            } catch {
                failure = error.localizedDescription
                listed = presets.filter { $0.root == root }
            }
            for saved in listed where !found.contains(where: { $0.id == saved.id }) { found.append(saved) }
        }
        guard load == loads, !Task.isCancelled else { return }
        presets = found.sorted { $0.preset.name.localizedStandardCompare($1.preset.name) == .orderedAscending }
        if error != failure { error = failure }
        hasLoaded = true
    }

    func list(_ root: String) async throws -> [SavedPreset] {
        let name = URL(fileURLWithPath: root).lastPathComponent
        return try await service(root).presets().map {
            SavedPreset(preset: $0, root: root, projectName: $0.scope == .global ? nil : name)
        }
    }

    /// The preset as it is stored now; nil when it is gone.
    func stored(_ saved: SavedPreset) async throws -> SavedPreset? {
        try await list(saved.root).first { $0.id == saved.id }
    }

    /// Saving and deleting throw the daemon's reason when it refuses.
    func save(_ preset: TriggerPreset, root: String) async throws { try await service(root).save(preset) }

    func delete(_ saved: SavedPreset) async throws { try await service(saved.root).delete(saved.preset) }

    private func service(_ root: String) -> TriggerService { TriggerService(projectRoot: root, send: client.send) }
}

import Foundation
import Observation

/// Settings › Agents › Triggers: the presets and commit checks of every open project on one daemon.
@MainActor
@Observable
final class TriggerSettingsState {
    struct Project: Identifiable {
        let root: String
        let checks: CommitChecksState
        var id: String { root }
        var name: String { URL(fileURLWithPath: root).lastPathComponent }
    }

    struct SavedPreset: Identifiable {
        let preset: TriggerPreset
        /// The project asked for it, and the one its file is in unless it is for every project.
        let root: String
        /// Nil for a preset of every project.
        let projectName: String?
        var id: String { projectName == nil ? preset.id : "\(root):\(preset.id)" }
    }

    private(set) var projects: [Project] = []
    private(set) var presets: [SavedPreset] = []
    private(set) var error: String?
    private(set) var isChanging = false

    @ObservationIgnored private let client: DaemonClient
    /// Counts loads, so only the newest one's answer shows.
    @ObservationIgnored private var loads = 0

    /// The daemon this talks to.
    var socketPath: String { client.socketPath }

    init(client: DaemonClient = DaemonEndpoint.local.makeClient()) { self.client = client }

    /// One project that can't be read doesn't hide the others.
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
        for project in projects {
            do {
                for preset in try await service(project.root).presets() {
                    let isGlobal = preset.scope == .global
                    let saved = SavedPreset(
                        preset: preset, root: project.root, projectName: isGlobal ? nil : project.name)
                    if !found.contains(where: { $0.id == saved.id }) { found.append(saved) }
                }
            } catch {
                failure = error.localizedDescription
            }
        }
        guard load == loads, !Task.isCancelled else { return }
        presets = found.sorted { $0.preset.name.localizedStandardCompare($1.preset.name) == .orderedAscending }
        error = failure
    }

    /// The presets a new one saved for `root` could replace.
    func saved(for root: String) -> [TriggerPreset] {
        presets.filter { $0.projectName == nil || $0.root == root }.map(\.preset)
    }

    /// Saves the preset; the daemon's reason when it refused.
    func save(_ preset: TriggerPreset, root: String) async -> String? {
        await change { try await self.service(root).save(preset) }
    }

    func delete(_ saved: SavedPreset) async {
        if let refusal = await change({ try await self.service(saved.root).delete(saved.preset) }) { error = refusal }
    }

    private func change(_ request: () async throws -> Void) async -> String? {
        guard !isChanging else { return "Another change is being saved." }
        isChanging = true
        defer { isChanging = false }
        do {
            try await request()
        } catch {
            return error.localizedDescription
        }
        await load(projectRoots: projects.map(\.root))
        return nil
    }

    private func service(_ root: String) -> TriggerService { TriggerService(projectRoot: root, send: client.send) }
}

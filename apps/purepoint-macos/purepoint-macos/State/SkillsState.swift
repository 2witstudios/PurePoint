#if os(macOS)
import Foundation
import Observation

/// One heading in the skills list: PurePoint's, the person's, or one project's.
nonisolated struct SkillGroup: Identifiable, Equatable {
    enum Kind: Equatable {
        case builtin
        case user
        case project(root: String)
    }

    let kind: Kind
    let title: String
    let skills: [SkillInfo]

    var id: String {
        switch kind {
        case .builtin: "builtin"
        case .user: "user"
        case .project(let root): "project:\(root)"
        }
    }
}

/// Settings › Agents' Skills tab: the skills every agent gets, whatever its harness, grouped
/// PurePoint / Yours / each project; the conflicts the merge of the harness folders left; and
/// the create, duplicate, import, delete and resolve actions. The selected skill opens in the
/// file editor, whose session per skill lives here so switching back finds it as it was left.
@Observable
@MainActor
final class SkillsState {
    var skills: [SkillInfo] = []
    var conflicts: [SkillConflict] = []
    var selectedSkillId: String?
    var hasLoaded = false
    /// The last load failed: what the person has is unknown, so no first-run card.
    var loadFailed = false
    var error: String?
    /// What the last import brought in, shown until dismissed.
    var notice: String?

    var showingCreate = false
    /// The skill the Duplicate sheet copies.
    var duplicating: SkillInfo?
    var showingConflicts = false

    @ObservationIgnored private let client: DaemonClient
    @ObservationIgnored private var sessions: [String: FileTabSession] = [:]
    /// The latest load: an older reply must not replace what a later one listed.
    @ObservationIgnored private var loadGeneration = 0

    init(client: DaemonClient = DaemonEndpoint.local.makeClient()) {
        self.client = client
    }

    var selectedSkill: SkillInfo? {
        skills.first { $0.id == selectedSkillId }
    }

    var groups: [SkillGroup] { Self.groups(skills) }

    /// Whether the person has any skill of their own.
    var hasOwnSkills: Bool { skills.contains { $0.scope != .builtin } }

    /// The first-run card shows only once a load has listed the person's skills and found none:
    /// not before the first load, and not when loading failed (their skills may be unreachable).
    var showsFirstRun: Bool { hasLoaded && !loadFailed && !hasOwnSkills }

    /// What the editor shows for a skill is keyed by its folder and whether it is read-only, so a
    /// folder that becomes PurePoint's built-in (a conflict settled in its favour) opens afresh,
    /// read-only.
    nonisolated static func sessionKey(_ skill: SkillInfo) -> String {
        "\(skill.dir)#\(skill.readOnly ? "read-only" : "editable")"
    }

    /// The copies keeping `source` deletes: every other copy (PurePoint's is never a file).
    nonisolated static func copiesDeleted(keeping source: String, in conflict: SkillConflict) -> [SkillCopy] {
        ([conflict.current] + conflict.parked).filter { $0.source != source }
    }

    /// What a conflict's copy is called in the prompt.
    nonisolated static func copyTitle(_ source: String, in conflict: SkillConflict) -> String {
        conflict.builtin && source == "current" ? "Your skill" : sourceTitle(source)
    }

    /// The confirmation before a copy is kept: it names every copy that is deleted.
    nonisolated static func keepConfirmation(keeping source: String, in conflict: SkillConflict) -> String {
        let deleted = copiesDeleted(keeping: source, in: conflict).map {
            "\(copyTitle($0.source, in: conflict).lowercased()) (\($0.foundAt ?? $0.path))"
        }
        return "This deletes \(deleted.joined(separator: " and ")). It cannot be undone."
    }

    /// PurePoint's first, in the order it ships them; then the person's; then each project's,
    /// by project name. Within a group, by name.
    nonisolated static func groups(_ skills: [SkillInfo]) -> [SkillGroup] {
        let byName: (SkillInfo, SkillInfo) -> Bool = { $0.name < $1.name }
        var groups: [SkillGroup] = []
        let builtins = skills.filter { $0.scope == .builtin }
        if !builtins.isEmpty {
            groups.append(SkillGroup(kind: .builtin, title: "PurePoint", skills: builtins))
        }
        groups.append(
            SkillGroup(kind: .user, title: "Yours", skills: skills.filter { $0.scope == .user }.sorted(by: byName)))
        let projectRoots = Set(skills.compactMap { $0.scope == .project ? $0.projectRoot : nil })
        for root in projectRoots.sorted(by: { projectName($0) < projectName($1) }) {
            let inProject = skills.filter { $0.scope == .project && $0.projectRoot == root }
            groups.append(
                SkillGroup(kind: .project(root: root), title: projectName(root), skills: inProject.sorted(by: byName)))
        }
        return groups
    }

    nonisolated static func projectName(_ root: String) -> String {
        URL(fileURLWithPath: root).lastPathComponent
    }

    /// The name a duplicate starts with: `<name>-copy`, then `-copy-2`, … until it is free.
    nonisolated static func duplicateName(for name: String, taken: Set<String>) -> String {
        var candidate = "\(name)-copy"
        var n = 2
        while taken.contains(candidate) {
            candidate = "\(name)-copy-\(n)"
            n += 1
        }
        return candidate
    }

    /// Where a conflicting copy came from, as the prompt names it.
    nonisolated static func sourceTitle(_ source: String) -> String {
        switch source {
        case "current": "The copy agents use now"
        case "agents": "From ~/.agents/skills"
        case "claude": "From Claude's skills folder"
        case "codex": "From Codex's skills folder"
        case "purepoint": "PurePoint's built-in"
        default: "From \(source)"
        }
    }

    /// The editor session for a skill's folder, kept while the skill is listed as it is.
    func session(for skill: SkillInfo) -> FileTabSession {
        let key = Self.sessionKey(skill)
        if let session = sessions[key] { return session }
        let session = FileTabSession(showTree: true)
        session.treeWidth = 170
        sessions[key] = session
        return session
    }

    // MARK: - Loading

    /// The person's skills and PurePoint's, plus each project's.
    func load(projectRoots: [String]) async {
        loadGeneration += 1
        let generation = loadGeneration
        do {
            var loaded: [SkillInfo] = []
            var loadedConflicts: [SkillConflict] = []
            let roots: [String?] = [nil] + projectRoots.map { $0 }
            for root in roots {
                let response = try await client.send(.skillsList(projectRoot: root))
                switch response {
                case .skillList(let skills, let conflicts):
                    // Every listing repeats PurePoint's and the person's: take them once.
                    loaded += root == nil ? skills : skills.filter { $0.scope == .project }
                    for conflict in conflicts where !loadedConflicts.contains(where: { $0.id == conflict.id }) {
                        loadedConflicts.append(conflict)
                    }
                case .error(_, let message, _):
                    // A project the daemon has not opened yet lists nothing of its own.
                    if root == nil { throw SkillsError(message: message) }
                default:
                    break
                }
            }
            guard generation == loadGeneration else { return }
            apply(skills: loaded, conflicts: loadedConflicts)
            loadFailed = false
        } catch {
            guard generation == loadGeneration else { return }
            self.error = "Could not load skills: \(error.localizedDescription)"
            loadFailed = true
        }
        hasLoaded = true
    }

    private func apply(skills loaded: [SkillInfo], conflicts loadedConflicts: [SkillConflict]) {
        skills = loaded
        conflicts = loadedConflicts
        let keys = Set(loaded.map(Self.sessionKey))
        for (key, session) in sessions where !keys.contains(key) {
            session.stopWatching()
            sessions[key] = nil
        }
        if selectedSkill == nil {
            selectedSkillId = loaded.first(where: { $0.scope != .builtin })?.id ?? loaded.first?.id
        }
        if conflicts.isEmpty { showingConflicts = false }
    }

    // MARK: - Actions

    /// A new skill from a blank `SKILL.md`: the person's, or the project's at `projectRoot`.
    @discardableResult
    func create(name: String, description: String, projectRoot: String?, projectRoots: [String]) async -> Bool {
        await perform(.skillCreate(name: name, description: description, projectRoot: projectRoot),
            projectRoots: projectRoots)
    }

    /// Copy `skill` (PurePoint's included) under a new name, as the person's or a project's.
    @discardableResult
    func duplicate(_ skill: SkillInfo, newName: String, projectRoot: String?, projectRoots: [String]) async -> Bool {
        await perform(
            .skillDuplicate(
                name: skill.name, fromProjectRoot: skill.projectRoot, newName: newName, projectRoot: projectRoot),
            projectRoots: projectRoots)
    }

    func delete(_ skill: SkillInfo, projectRoots: [String]) async {
        if selectedSkillId == skill.id { selectedSkillId = nil }
        await perform(.skillDelete(name: skill.name, projectRoot: skill.projectRoot), projectRoots: projectRoots)
    }

    /// Bring in skills from a folder: one skill's, or a folder of them.
    func importSkills(from path: String, projectRoot: String?, projectRoots: [String]) async {
        await perform(.skillImport(path: path, projectRoot: projectRoot), projectRoots: projectRoots)
    }

    /// Keep one copy of a conflicting skill: `current`, a parked copy's source, or `purepoint`.
    func resolve(_ conflict: SkillConflict, keep: String, projectRoots: [String]) async {
        await perform(.skillResolveConflict(id: conflict.id, keep: keep), projectRoots: projectRoots)
    }

    /// Send one change, then reload; a created or copied skill becomes the selection.
    @discardableResult
    private func perform(_ request: DaemonRequest, projectRoots: [String]) async -> Bool {
        error = nil
        var succeeded = false
        do {
            switch try await client.send(request) {
            case .skillDetail(let skill):
                selectedSkillId = skill.id
                succeeded = true
            case .skillImportResult(let imported, let skipped, let failed):
                notice = Self.importNotice(imported: imported, skipped: skipped, failed: failed)
                succeeded = true
            case .ok:
                succeeded = true
            case .error(_, let message, _):
                error = message
            default:
                error = "Unexpected reply from the daemon"
            }
        } catch {
            self.error = error.localizedDescription
        }
        await load(projectRoots: projectRoots)
        return succeeded
    }

    nonisolated static func importNotice(imported: [String], skipped: [String], failed: [String] = []) -> String {
        var parts: [String] = []
        if imported.isEmpty {
            parts.append("No new skills to bring in.")
        } else {
            let noun = imported.count == 1 ? "skill" : "skills"
            parts.append("Brought in \(imported.count) \(noun): \(imported.joined(separator: ", ")).")
        }
        if !skipped.isEmpty {
            parts.append("Skipped \(skipped.joined(separator: ", ")): the name is taken or not a skill name.")
        }
        if !failed.isEmpty {
            parts.append("Could not copy \(failed.joined(separator: ", ")).")
        }
        return parts.joined(separator: " ")
    }
}

private struct SkillsError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}
#endif

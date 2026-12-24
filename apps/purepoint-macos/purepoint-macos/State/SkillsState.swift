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

/// The Agents & skills page's skills: the ones every agent gets, whatever its harness, grouped
/// PurePoint / Yours / each project; the conflicts the merge of the harness folders left; and
/// the create, duplicate, import, delete and resolve actions. A skill's files open in the file
/// editor, one editor per file, which lives here so coming back finds it as it was left.
@Observable
@MainActor
final class SkillsState {
    var skills: [SkillInfo] = []
    var conflicts: [SkillConflict] = []
    var hasLoaded = false
    /// The last load failed: what the person has is unknown, so no first-run card.
    var loadFailed = false
    var error: String?
    /// `error` is the last load's, which a load that works takes away.
    @ObservationIgnored private var hasLoadError = false
    /// What the last import brought in, shown until dismissed.
    var notice: String?

    var showingConflicts = false
    /// The files each skill holds beside its `SKILL.md`, by skill ID and relative path, once asked for.
    private(set) var files: [String: [String]] = [:]

    @ObservationIgnored private let client: DaemonClient
    /// Where the skills' files are: this Mac, or the machine whose daemon `client` reaches.
    let host: any ProjectHost
    /// By `sessionKey`, then by path.
    private var editors: [String: [String: EditorState]] = [:]
    /// Skills the daemon no longer lists, kept while they have unsaved edits.
    @ObservationIgnored private var gone: Set<SkillInfo.ID> = []
    @ObservationIgnored private var watcher: (any HostDirectoryWatcher)?
    /// The latest load: an older reply must not replace what a later one listed.
    @ObservationIgnored private var loadGeneration = 0

    /// Whether the daemon is reached through another machine's now.
    @ObservationIgnored private let isRelayed: () -> Bool

    init(
        client: DaemonClient = DaemonEndpoint.local.makeClient(), host: any ProjectHost = LocalProjectHost.shared,
        isRelayed: @escaping () -> Bool = { false }
    ) {
        (self.client, self.host, self.isRelayed) = (client, host, isRelayed)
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

    // MARK: - Files

    /// The file's editor, if it was opened: kept while the skill is listed as it is.
    func editor(for skill: SkillInfo, path: String) -> EditorState? { editors[Self.sessionKey(skill)]?[path] }

    /// Whether any file of the skill has edits not yet saved.
    func hasUnsavedEdits(_ skill: SkillInfo) -> Bool {
        editors[Self.sessionKey(skill)]?.values.contains(where: \.hasUnsavedChanges) == true
    }

    /// The skill's files beside its `SKILL.md`, with any that went while it had unsaved edits.
    func otherFiles(of skill: SkillInfo) -> [String] {
        let listed = files[skill.id] ?? []
        let unsaved = (editors[Self.sessionKey(skill)] ?? [:])
            .filter { path, editor in path != skill.path && editor.hasUnsavedChanges }
            .map { Self.relativePath($0.key, in: skill) }.filter { !listed.contains($0) }
        guard !unsaved.isEmpty else { return listed }
        return (listed + unsaved).sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }

    private func close(_ skill: SkillInfo) {
        editors.removeValue(forKey: Self.sessionKey(skill))?.values.forEach { $0.stopWatching() }
    }

    /// Opens a file of the skill, read-only in PurePoint's own.
    @discardableResult
    func open(_ skill: SkillInfo, path: String) -> EditorState {
        if let editor = editor(for: skill, path: path) { return editor }
        let editor = EditorState()
        editor.host = host
        editor.readOnlyRoot = skill.readOnly ? skill.dir : nil
        editor.openFile(path: path, name: Self.relativePath(path, in: skill))
        editors[Self.sessionKey(skill), default: [:]][path] = editor
        return editor
    }

    nonisolated static func relativePath(_ path: String, in skill: SkillInfo) -> String {
        path.hasPrefix(skill.dir + "/") ? String(path.dropFirst(skill.dir.count + 1)) : path
    }

    /// Lists the skill's other files, and lists them again when its folders change.
    func followFiles(of skill: SkillInfo?) async {
        watcher?.stopAll()
        watcher = nil
        guard let skill else { return }
        let folders = await listFiles(of: skill)
        guard !Task.isCancelled else { return }
        let watcher = host.makeWatcher { [weak self] in
            Task { @MainActor in await self?.listFiles(of: skill) }
        }
        for folder in [skill.dir] + folders { watcher.watchDirectory(path: folder) }
        self.watcher = watcher
    }

    /// Answers the folders in the skill's own.
    @discardableResult
    private func listFiles(of skill: SkillInfo) async -> [String] {
        let host = host
        let entries = await HostIO.value {
            (try? host.listRecursive(root: skill.dir, limit: 2000).entries) ?? []
        }
        // The listing resolves links in the folder's own path, so its paths are taken relative to that.
        let root = URL(fileURLWithPath: skill.dir, isDirectory: true).standardizedFileURL.path
        let relative = { (path: String) in path.hasPrefix(root + "/") ? String(path.dropFirst(root.count + 1)) : path }
        let main = Self.relativePath(skill.path, in: skill)
        let found = entries.filter { !$0.isDirectory && $0.name != ".DS_Store" }.map { relative($0.path) }
            .filter { $0 != main }.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        if files[skill.id] != found { files[skill.id] = found }
        return entries.filter(\.isDirectory).map { skill.dir + "/" + relative($0.path) }
    }

    // MARK: - Loading

    /// The person's skills and PurePoint's, plus each project's. What can't be read keeps what it listed
    /// before: someone with access to one project still gets that project's.
    func load(projectRoots: [String]) async {
        loadGeneration += 1
        let generation = loadGeneration
        var loaded: [SkillInfo] = []
        var loadedConflicts: [SkillConflict] = []
        var failure: String?
        for root in [nil] + projectRoots.map(Optional.some) {
            do {
                let listed = try await list(root: root)
                // Every listing repeats PurePoint's and the person's: take them once.
                loaded += root == nil ? listed.skills : listed.skills.filter { $0.scope == .project }
                for conflict in listed.conflicts where !loadedConflicts.contains(where: { $0.id == conflict.id }) {
                    loadedConflicts.append(conflict)
                }
            } catch {
                loaded += skills.filter {
                    !gone.contains($0.id) && (root == nil ? $0.scope != .project : $0.projectRoot == root)
                }
                loadedConflicts += conflicts.filter { $0.projectRoot == root }
                // A project the daemon has not opened yet lists nothing of its own.
                let isRefusal = (error as? AgentControlFailure)?.code == Self.refusal
                if failure == nil, root == nil || isRefusal {
                    let words = error.localizedDescription
                    let isTooOld = (error as? AgentControlFailure)?.code == Self.tooOld
                    failure = isTooOld ? words : "Could not load skills: \(words)"
                }
            }
        }
        guard generation == loadGeneration else { return }
        apply(skills: loaded, conflicts: loadedConflicts)
        loadFailed = failure != nil
        if let failure { error = failure } else if hasLoadError { error = nil }
        hasLoadError = failure != nil
        hasLoaded = true
    }

    private func list(root: String?) async throws -> (skills: [SkillInfo], conflicts: [SkillConflict]) {
        let response = try await client.send(.skillsList(projectRoot: root))
        guard case .skillList(let skills, let conflicts) = response else { throw failure(response) }
        return (skills, conflicts)
    }

    /// The daemon's code when the mesh refuses a request.
    private static let refusal = "not_granted"
    /// Ours, for a machine from before it shared its skills.
    private static let tooOld = "too_old"

    /// Why the daemon didn't do it. It names the access that is missing; a machine from before it shared
    /// its skills names the request instead, or nothing, or doesn't know the request at all. One in between
    /// answers the same in its place.
    private func failure(_ response: DaemonResponse) -> AgentControlFailure {
        guard case .error(let code, let message, let detail) = response else {
            return AgentControlFailure(message: "Unexpected reply from the daemon")
        }
        let isTooOld = code == "PARSE_ERROR" || code == Self.refusal && detail?.op?.hasPrefix("skill") != false
        guard isTooOld else { return AgentControlFailure(message: message, code: code) }
        return AgentControlFailure(
            message: isRelayed()
                ? "To work with this machine's skills, update PurePoint on it and on the machine your iPad connects through."
                : "Update PurePoint on this machine to work with its skills.",
            code: Self.tooOld)
    }

    private func apply(skills loaded: [SkillInfo], conflicts loadedConflicts: [SkillConflict]) {
        let listed = Set(loaded.map(\.id))
        let kept = skills.filter { !listed.contains($0.id) && hasUnsavedEdits($0) }
        gone = Set(kept.map(\.id))
        skills = loaded + kept
        conflicts = loadedConflicts
        let keys = Set(skills.map(Self.sessionKey))
        for (key, opened) in editors where !keys.contains(key) {
            for editor in opened.values { editor.stopWatching() }
            editors[key] = nil
        }
        if conflicts.isEmpty { showingConflicts = false }
    }

    // MARK: - Actions

    /// A new skill from a blank `SKILL.md`: the person's, or the project's at `projectRoot`. Answers it;
    /// nil when `error` says why not.
    @discardableResult
    func create(name: String, description: String, projectRoot: String?, projectRoots: [String]) async -> SkillInfo? {
        await perform(
            .skillCreate(name: name, description: description, projectRoot: projectRoot),
            projectRoots: projectRoots)
    }

    /// Copy `skill` (PurePoint's included) under a new name, as the person's or a project's.
    @discardableResult
    func duplicate(_ skill: SkillInfo, newName: String, projectRoot: String?, projectRoots: [String]) async
        -> SkillInfo?
    {
        await perform(
            .skillDuplicate(
                name: skill.name, fromProjectRoot: skill.projectRoot, newName: newName, projectRoot: projectRoot),
            projectRoots: projectRoots)
    }

    /// Its unsaved edits go with it.
    func delete(_ skill: SkillInfo, projectRoots: [String]) async {
        guard !gone.contains(skill.id) else {
            close(skill)
            return await load(projectRoots: projectRoots)
        }
        await perform(
            .skillDelete(name: skill.name, projectRoot: skill.projectRoot), projectRoots: projectRoots,
            done: { self.close(skill) })
    }

    /// Bring in skills from a folder: one skill's, or a folder of them.
    func importSkills(from path: String, projectRoot: String?, projectRoots: [String]) async {
        await perform(.skillImport(path: path, projectRoot: projectRoot), projectRoots: projectRoots)
    }

    /// Keep one copy of a conflicting skill: `current`, a parked copy's source, or `purepoint`.
    func resolve(_ conflict: SkillConflict, keep: String, projectRoots: [String]) async {
        await perform(.skillResolveConflict(id: conflict.id, keep: keep), projectRoots: projectRoots)
    }

    /// Send one change, then reload. Answers the skill it made, if it made one.
    @discardableResult
    private func perform(
        _ request: DaemonRequest, projectRoots: [String], done: () -> Void = {}
    ) async -> SkillInfo? {
        (error, hasLoadError) = (nil, false)
        var made: SkillInfo?
        do {
            switch try await client.send(request) {
            case .skillDetail(let skill):
                made = skill
            case .skillImportResult(let imported, let skipped, let failed):
                notice = Self.importNotice(imported: imported, skipped: skipped, failed: failed)
            case .ok:
                break
            case let response:
                throw failure(response)
            }
            done()
        } catch {
            self.error = error.localizedDescription
        }
        await load(projectRoots: projectRoots)
        return made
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

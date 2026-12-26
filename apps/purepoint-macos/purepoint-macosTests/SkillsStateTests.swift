import Foundation
import Testing
@testable import PurePoint

/// SkillsState and EditorState are main-actor state: the suite runs there, like the other app
/// state tests.
@MainActor
struct SkillsStateTests {
    private static let listJSON = """
        {"type":"skill_list","skills":[
          {"name":"pu","description":"Spawn agents","scope":"builtin","dir":"/h/.agents/skills/pu","path":"/h/.agents/skills/pu/SKILL.md","read_only":true},
          {"name":"design","description":"Mock up","scope":"builtin","dir":"/h/.agents/skills/design","path":"/h/.agents/skills/design/SKILL.md","read_only":true},
          {"name":"review","description":"","scope":"user","dir":"/h/.agents/skills/review","path":"/h/.agents/skills/review/SKILL.md","read_only":false},
          {"name":"aidd","description":"","scope":"user","dir":"/h/.agents/skills/aidd","path":"/h/.agents/skills/aidd/SKILL.md","read_only":false},
          {"name":"task","description":"Plan","scope":"project","dir":"/p/zeta/.agents/skills/task","path":"/p/zeta/.agents/skills/task/SKILL.md","read_only":false,"project_root":"/p/zeta"},
          {"name":"handoff","description":"","scope":"project","dir":"/p/alpha/.agents/skills/handoff","path":"/p/alpha/.agents/skills/handoff/SKILL.md","read_only":false,"project_root":"/p/alpha"}
        ],"conflicts":[
          {"id":"orchestrate","name":"orchestrate","current":{"source":"current","path":"/h/.agents/skills/orchestrate","description":"Mine","modified_ms":2},"parked":[],"builtin":true},
          {"id":"review@abc","name":"review","project_root":"/p/alpha","current":{"source":"current","path":"/p/alpha/.agents/skills/review","description":"new","modified_ms":2},"parked":[{"source":"claude","path":"/h/.pu/skill-conflicts/review@abc/claude","found_at":"/p/alpha/.claude/skills/review","description":"old","modified_ms":1}]}
        ]}
        """

    private func parsedList() throws -> ([SkillInfo], [SkillConflict]) {
        let response = DaemonClient.parse(Self.listJSON.data(using: .utf8)!)
        guard case .skillList(let skills, let conflicts) = response else {
            Issue.record("expected skillList, got \(response)")
            throw CancellationError()
        }
        return (skills, conflicts)
    }

    @Test func testParseSkillList() throws {
        let (skills, conflicts) = try parsedList()
        #expect(skills.count == 6)
        #expect(skills[0].scope == .builtin)
        #expect(skills[0].readOnly)
        #expect(skills[0].id == "/h/.agents/skills/pu")
        #expect(skills[4].projectRoot == "/p/zeta")
        #expect(conflicts.count == 2)
        #expect(conflicts[0].builtin)
        #expect(conflicts[0].parked.isEmpty)
        // `builtin` is left out of a conflict that is not one.
        #expect(!conflicts[1].builtin)
        #expect(conflicts[1].parked[0].foundAt == "/p/alpha/.claude/skills/review")
    }

    @Test func testParseSkillDetailAndImportResult() {
        let detail = DaemonClient.parse(
            """
            {"type":"skill_detail","skill":{"name":"review","description":"","scope":"user","dir":"/h/.agents/skills/review","path":"/h/.agents/skills/review/SKILL.md","read_only":false},"content":"---\\nname: review\\n---\\n","files":["SKILL.md"]}
            """.data(using: .utf8)!)
        guard case .skillDetail(let skill) = detail else {
            Issue.record("expected skillDetail, got \(detail)")
            return
        }
        #expect(skill.name == "review")

        let imported = DaemonClient.parse(
            #"{"type":"skill_import_result","imported":["deploy"],"skipped":["review"],"failed":["broken"]}"#
                .data(using: .utf8)!)
        guard case .skillImportResult(let names, let skipped, let failed) = imported else {
            Issue.record("expected skillImportResult, got \(imported)")
            return
        }
        #expect(names == ["deploy"])
        #expect(skipped == ["review"])
        #expect(failed == ["broken"])
    }

    @Test func testGroupsPurePointThenYoursThenProjectsByName() throws {
        let (skills, _) = try parsedList()
        let groups = SkillsState.groups(skills)
        #expect(groups.map(\.title) == ["PurePoint", "Yours", "alpha", "zeta"])
        // PurePoint's keep the order the app ships them in; the rest are by name.
        #expect(groups[0].skills.map(\.name) == ["pu", "design"])
        #expect(groups[1].skills.map(\.name) == ["aidd", "review"])
        #expect(groups[2].kind == .project(root: "/p/alpha"))
    }

    @Test func testYoursIsListedEvenWhenEmpty() {
        #expect(SkillsState.groups([]).map(\.title) == ["Yours"])
    }

    @Test func testImportNotice() {
        #expect(SkillsState.importNotice(imported: [], skipped: []) == "No new skills to bring in.")
        #expect(
            SkillsState.importNotice(imported: ["a", "b"], skipped: ["c"])
                == "Brought in 2 skills: a, b. Skipped c: the name is taken or not a skill name.")
        #expect(
            SkillsState.importNotice(imported: ["a"], skipped: [], failed: ["d"])
                == "Brought in 1 skill: a. Could not copy d.")
    }

    @Test func testKeepingACopyNamesTheCopiesItDeletes() throws {
        let (_, conflicts) = try parsedList()
        let review = conflicts[1]
        #expect(SkillsState.copiesDeleted(keeping: "claude", in: review).map(\.source) == ["current"])
        #expect(
            SkillsState.keepConfirmation(keeping: "current", in: review)
                == "This deletes from claude's skills folder (/p/alpha/.claude/skills/review). It cannot be undone.")
        // Keeping PurePoint's built-in deletes the person's own skill of that name.
        let builtin = conflicts[0]
        #expect(SkillsState.copiesDeleted(keeping: "purepoint", in: builtin).map(\.source) == ["current"])
        #expect(SkillsState.copyTitle("current", in: builtin) == "Your skill")
        // Keeping theirs deletes nothing: no confirmation is needed.
        #expect(SkillsState.copiesDeleted(keeping: "current", in: builtin).isEmpty)
    }

    @Test func testAFolderThatBecomesTheBuiltInOpensAFreshReadOnlyEditor() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.user = [Self.skillJSON("pu", scope: "user", readOnly: false)]
        daemon.conflicts = [
            #"{"id":"pu","name":"pu","current":{"source":"current","path":"/h/.agents/skills/pu","description":"","modified_ms":2},"parked":[],"builtin":true}"#
        ]
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: [])
        let mine = try #require(state.skills.first { $0.name == "pu" })
        #expect(!mine.readOnly)
        let editable = state.open(mine, path: mine.path)
        state.showingConflicts = true

        await state.resolve(state.conflicts[0], keep: "purepoint", projectRoots: [])
        #expect(daemon.requests.contains(#"skill_resolve_conflict:pu:purepoint"#))
        // Same folder, now PurePoint's: a new read-only editor.
        let builtin = try #require(state.skills.first { $0.name == "pu" })
        #expect(builtin.id == mine.id)
        #expect(builtin.readOnly)
        #expect(SkillsState.sessionKey(builtin) != SkillsState.sessionKey(mine))
        #expect(state.editor(for: builtin, path: builtin.path) == nil, "the editable one is gone")
        let readOnly = state.open(builtin, path: builtin.path)
        #expect(readOnly !== editable)
        #expect(readOnly.readOnlyRoot == builtin.dir)
        // No conflicts left: the prompt closes itself.
        #expect(!state.showingConflicts)
    }

    // MARK: - Another machine's skills (iPad, C9)

    /// One too old for this refuses with the request's own name, relays without a detail, or doesn't know
    /// the request; a current one names the access that is missing.
    @Test(arguments: [
        #"{"type":"error","code":"not_granted","message":"no","detail":{"op":"skills_list"}}"#,
        #"{"type":"error","code":"not_granted","message":"no"}"#,
        #"{"type":"error","code":"PARSE_ERROR","message":"unknown variant `skills_list`"}"#,
    ])
    func testAMachineTooOldForThisSaysToUpdateIt(answer: String) async {
        let daemon = FakeSkillsDaemon()
        daemon.answers["skills_list"] = answer
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: ["/p/alpha"])
        #expect(state.loadFailed && state.hasLoaded)
        #expect(state.error == "Update PurePoint on this machine to work with its skills.")
        #expect(!state.showsFirstRun)
        // A machine in between that is too old refuses in the other's place, so either may need it.
        let relayed = SkillsState(client: daemon.client, isRelayed: { true })
        await relayed.load(projectRoots: ["/p/alpha"])
        #expect(
            relayed.error
                == "To work with this machine's skills, update PurePoint on it and on the machine your iPad connects through."
        )
    }

    @Test func testMissingAccessIsNamedAndTheProjectsSkillsStillShow() async {
        let daemon = FakeSkillsDaemon()
        daemon.answers["skills_list"] =
            #"{"type":"error","code":"not_granted","message":"no","detail":{"op":"spawn"}}"#
        daemon.answers["skills_list /p/alpha"] =
            #"{"type":"skill_list","skills":[{"name":"handoff","description":"","scope":"project","dir":"/p/alpha/.agents/skills/handoff","path":"/p/alpha/.agents/skills/handoff/SKILL.md","read_only":false,"project_root":"/p/alpha"}],"conflicts":[]}"#
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: ["/p/alpha"])
        #expect(state.skills.map(\.name) == ["handoff"])
        #expect(state.error?.contains("spawn") == true)
    }

    @Test func testARefusedChangeNamesTheAccessThatIsMissing() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.answers["skill_create"] =
            #"{"type":"error","code":"not_granted","message":"no","detail":{"op":"machine_home"}}"#
        let state = SkillsState(client: daemon.client)
        let made = await state.create(name: "x", description: "", projectRoot: nil, projectRoots: [])
        #expect(made == nil)
        #expect(state.error?.contains("machine_home") == true)
    }

    @Test func testFilesOpenThroughTheSkillsOwnHost() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.user = [Self.skillJSON("aidd", scope: "user", readOnly: false)]
        let state = SkillsState(client: daemon.client, host: UnavailableProjectHost())
        await state.load(projectRoots: [])
        let skill = try #require(state.skills.first { $0.name == "aidd" })
        #expect(state.open(skill, path: skill.path).host.identity == "unavailable")
    }

    /// Its files are listed only while it is open, so its own row speaks for them after that.
    @Test func testAClosedSkillShowsTheUnsavedEditsOfItsOtherFiles() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.user = [
            Self.skillJSON("aidd", scope: "user", readOnly: false),
            Self.skillJSON("review", scope: "user", readOnly: false),
        ]
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: [])
        let library = LibraryState(
            definitions: DefinitionsState(client: daemon.client), triggers: TriggerSettingsState(client: daemon.client),
            skills: state, tools: ToolsState())
        let aidd = try #require(state.skills.first { $0.name == "aidd" })
        let review = try #require(state.skills.first { $0.name == "review" })
        library.select(.skill(aidd.id))
        let path = "\(aidd.dir)/notes.md"
        state.open(aidd, path: path).currentFile = EditorTab(
            id: path, name: "notes.md", content: "edited", isDirty: true, lastModified: nil, isBinary: false,
            language: .markdown)
        #expect(!library.hasUnsavedEdits(.skill(aidd.id)), "the file's own row says so")
        library.select(.skill(review.id))
        #expect(library.hasUnsavedEdits(.skill(aidd.id)))
        #expect(!library.hasUnsavedEdits(.skill(review.id)))
    }

    /// Someone else deleted the skill, or its project closed.
    @Test func testASkillWithUnsavedEditsStaysListedOnceItIsGone() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.user = ["aidd", "review"].map { Self.skillJSON($0, scope: "user", readOnly: false) }
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: [])
        let library = LibraryState(
            definitions: DefinitionsState(client: daemon.client), triggers: TriggerSettingsState(client: daemon.client),
            skills: state, tools: ToolsState())
        let aidd = try #require(state.skills.first { $0.name == "aidd" })
        let path = "\(aidd.dir)/notes.md"
        let editor = state.open(aidd, path: path)
        editor.currentFile = EditorTab(
            id: path, name: "notes.md", content: "edited", isDirty: true, lastModified: nil, isBinary: false,
            language: .markdown)
        let notes = LibraryItemID.skillFile(aidd.id, path: "notes.md")
        library.select(notes)
        daemon.user = []
        await library.load(.skills, projectRoots: [])
        #expect(state.skills.map(\.name).sorted() == ["aidd", "pu"], "the one without edits went")
        #expect(library.selection == notes && library.hasUnsavedEdits(notes))
        #expect(state.editor(for: aidd, path: path) === editor)

        try await library.delete(.skill(aidd.id), projectRoots: [])
        #expect(state.skills.map(\.name) == ["pu"] && state.editor(for: aidd, path: path) == nil)
        #expect(!daemon.requests.contains { $0.hasPrefix("skill_delete") }, "the daemon no longer has it")
    }

    @Test func testDeletingASkillDropsItsUnsavedEdits() async throws {
        let daemon = FakeSkillsDaemon()
        daemon.user = [Self.skillJSON("aidd", scope: "user", readOnly: false)]
        let state = SkillsState(client: daemon.client)
        await state.load(projectRoots: [])
        let aidd = try #require(state.skills.first { $0.name == "aidd" })
        state.open(aidd, path: aidd.path).currentFile = EditorTab(
            id: aidd.path, name: "SKILL.md", content: "edited", isDirty: true, lastModified: nil, isBinary: false,
            language: .markdown)
        await state.delete(aidd, projectRoots: [])
        #expect(state.skills.map(\.name) == ["pu"])
    }

    @Test func testFirstRunCardWaitsForALoadThatFindsNone() async {
        let daemon = FakeSkillsDaemon()
        let state = SkillsState(client: daemon.client)
        // Before the first load: unknown, so no card.
        #expect(!state.showsFirstRun)
        await state.load(projectRoots: [])
        #expect(state.showsFirstRun)

        // Loading fails: the person's skills may just be unreachable.
        let down = FakeSkillsDaemon()
        down.failing = true
        let unreachable = SkillsState(client: down.client)
        await unreachable.load(projectRoots: [])
        #expect(unreachable.hasLoaded)
        #expect(unreachable.loadFailed)
        #expect(unreachable.error == "Could not load skills: daemon down")
        #expect(!unreachable.showsFirstRun)
    }

    @Test func testEditorFollowsAReadOnlyRootThatChanges() {
        let editor = EditorState()
        editor.currentFile = EditorTab(
            id: "/h/.agents/skills/pu/SKILL.md", name: "SKILL.md", content: "edited", isDirty: true,
            lastModified: nil, isBinary: false, language: .markdown)
        #expect(editor.currentFile?.isReadOnly == false)
        editor.readOnlyRoot = "/h/.agents/skills/pu"
        #expect(editor.currentFile?.isReadOnly == true)
        #expect(editor.readOnlyReason?.hasPrefix("Built in, read-only") == true)
        editor.readOnlyRoot = nil
        #expect(editor.currentFile?.isReadOnly == false)
    }

    private static func skillJSON(_ name: String, scope: String, readOnly: Bool) -> String {
        #"{"name":"\#(name)","description":"","scope":"\#(scope)","dir":"/h/.agents/skills/\#(name)","path":"/h/.agents/skills/\#(name)/SKILL.md","read_only":\#(readOnly)}"#
    }

    @Test func testSkillRequestsEncodeTheWireNames() throws {
        func object(_ request: DaemonRequest) throws -> [String: Any] {
            try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as! [String: Any]
        }
        let list = try object(.skillsList(projectRoot: nil))
        #expect(list["type"] as? String == "skills_list")
        #expect(list["project_root"] == nil)
        let duplicate = try object(
            .skillDuplicate(name: "pu", fromProjectRoot: nil, newName: "my-pu", projectRoot: "/p/alpha"))
        #expect(duplicate["type"] as? String == "skill_duplicate")
        #expect(duplicate["new_name"] as? String == "my-pu")
        #expect(duplicate["project_root"] as? String == "/p/alpha")
        #expect(duplicate["from_project_root"] == nil)
        let resolve = try object(.skillResolveConflict(id: "review@abc", keep: "claude"))
        #expect(resolve["type"] as? String == "skill_resolve_conflict")
        #expect(resolve["keep"] as? String == "claude")
        let imported = try object(.skillImport(path: "/h/.claude/skills", projectRoot: nil))
        #expect(imported["type"] as? String == "skill_import")
        #expect(imported["path"] as? String == "/h/.claude/skills")
    }
}

// MARK: - A daemon in memory

/// The skills requests against an in-memory daemon: PurePoint's `pu` (unless the person's own
/// skill holds the name), the person's skills and the conflicts waiting.
private nonisolated final class FakeSkillsDaemon: @unchecked Sendable {
    private let lock = NSLock()
    private var _user: [String] = []
    private var _conflicts: [String] = []
    private var _requests: [String] = []
    private var _failing = false
    private var _answers: [String: String] = [:]

    var user: [String] {
        get { lock.withLock { _user } }
        set { lock.withLock { _user = newValue } }
    }
    var conflicts: [String] {
        get { lock.withLock { _conflicts } }
        set { lock.withLock { _conflicts = newValue } }
    }
    /// Given instead, by request, or by request and project ("skills_list /p/app").
    var answers: [String: String] {
        get { lock.withLock { _answers } }
        set { lock.withLock { _answers = newValue } }
    }
    var failing: Bool {
        get { lock.withLock { _failing } }
        set { lock.withLock { _failing = newValue } }
    }
    /// `type`, then the name or id and the copy kept, joined by colons.
    var requests: [String] { lock.withLock { _requests } }

    var client: DaemonClient {
        DaemonClient(socketPath: "/tmp/pu-skills-test.sock", transport: ScriptedTransport(daemon: self))
    }

    private static let builtinPu =
        #"{"name":"pu","description":"","scope":"builtin","dir":"/h/.agents/skills/pu","path":"/h/.agents/skills/pu/SKILL.md","read_only":true}"#

    func reply(to request: [String: Any]) -> String {
        lock.withLock {
            let type = request["type"] as? String ?? ""
            let name = (request["name"] as? String) ?? (request["id"] as? String) ?? ""
            _requests.append([type, name, request["keep"] as? String].compactMap { $0 }.joined(separator: ":"))
            if let root = request["project_root"] as? String, let given = _answers["\(type) \(root)"] { return given }
            if let given = _answers[type] { return given }
            switch type {
            case "skills_list":
                if _failing { return #"{"type":"error","code":"DOWN","message":"daemon down"}"# }
                let ownsPu = _user.contains { $0.contains(#""name":"pu""#) }
                let skills = (ownsPu ? [] : [Self.builtinPu]) + _user
                return #"{"type":"skill_list","skills":["# + skills.joined(separator: ",") + #"],"conflicts":["#
                    + _conflicts.joined(separator: ",") + "]}"
            case "skill_delete":
                _user.removeAll { $0.contains(#""name":"\#(name)""#) }
                return #"{"type":"ok"}"#
            case "skill_resolve_conflict":
                _conflicts.removeAll { $0.contains(#""id":"\#(name)""#) }
                if request["keep"] as? String == "purepoint" {
                    _user.removeAll { $0.contains(#""name":"\#(name)""#) }
                }
                return #"{"type":"ok"}"#
            default:
                return #"{"type":"ok"}"#
            }
        }
    }
}

/// Each stream answers the one request written to it.
private nonisolated struct ScriptedTransport: DaemonTransport {
    let daemon: FakeSkillsDaemon

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        ScriptedStream(daemon: daemon)
    }
}

private nonisolated final class ScriptedStream: DaemonByteStream, @unchecked Sendable {
    private let daemon: FakeSkillsDaemon
    private let lock = NSLock()
    private var pending = Data()

    init(daemon: FakeSkillsDaemon) { self.daemon = daemon }

    func send(_ data: Data) async throws {
        let line = data.split(separator: 0x0A).first.map { Data($0) } ?? data
        let request = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] ?? [:]
        let answer = Data(daemon.reply(to: request).utf8) + [0x0A]
        lock.withLock { pending.append(answer) }
    }

    func receive() async throws -> Data {
        let chunk = lock.withLock {
            let chunk = pending
            pending = Data()
            return chunk
        }
        if chunk.isEmpty { throw DaemonClientError.eof }
        return chunk
    }

    func close() {}
}

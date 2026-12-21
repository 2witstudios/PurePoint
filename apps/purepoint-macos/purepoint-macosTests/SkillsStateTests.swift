#if os(macOS)
import Foundation
import Testing
@testable import PurePoint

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
            #"{"type":"skill_import_result","imported":["deploy"],"skipped":["review"]}"#.data(using: .utf8)!)
        guard case .skillImportResult(let names, let skipped) = imported else {
            Issue.record("expected skillImportResult, got \(imported)")
            return
        }
        #expect(names == ["deploy"])
        #expect(skipped == ["review"])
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

    @Test func testDuplicateNameIsFree() {
        #expect(SkillsState.duplicateName(for: "pu", taken: ["pu"]) == "pu-copy")
        #expect(SkillsState.duplicateName(for: "pu", taken: ["pu", "pu-copy", "pu-copy-2"]) == "pu-copy-3")
    }

    @Test func testImportNotice() {
        #expect(SkillsState.importNotice(imported: [], skipped: []) == "No new skills to bring in.")
        #expect(
            SkillsState.importNotice(imported: ["a", "b"], skipped: ["c"])
                == "Brought in 2 skills: a, b. Skipped c: the name is taken or not a skill name.")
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
#endif

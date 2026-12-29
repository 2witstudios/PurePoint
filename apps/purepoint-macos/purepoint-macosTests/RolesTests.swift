import Foundation
import Testing

@testable import PurePoint

/// ROLE-13: what the palette and a chat say of a role. The Windows app's counterpart is
/// model/roles.test.ts.
@MainActor
struct RolesTests {
    private func info(
        _ name: String = "reviewer", commands: Bool = true, description: String = "Reads code.",
        problem: String? = nil, approved: Bool = true, before: String? = nil, content: String = "permissions: [read]\n"
    ) -> RoleInfo {
        RoleInfo(
            name: name, role: .init(description: description, namesCommands: commands), problem: problem,
            approved: approved, approvedBefore: before, digest: "digest-\(name)", content: content)
    }

    // MARK: - The wire

    @Test func aRoleReadsAsTheDaemonSendsIt() throws {
        let line = #"""
            {"type":"role_list","roles":[
              {"name":"reviewer","place":"built_in","approved":true,"digest":"d1","content":"x",
               "role":{"description":"Reads.","permissions":["read"],"commands":["git status",{"run":"git diff","without":["-O"]}]}},
              {"name":"lead","place":"project","approved":false,"approved_before":"","digest":"d2","content":"y",
               "left_out":"/x/lead.yaml, line 9: no rule allows every file",
               "role":{"description":"","permissions":["read"]}},
              {"name":"odd","place":"machine","approved":false,"digest":"d3","content":"z","problem":"unknown field"}]}
            """#
        guard case .roleList(let roles) = try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8)) else {
            Issue.record("Expected a role list")
            return
        }
        #expect(roles.map(\.name) == ["reviewer", "lead", "odd"])
        #expect(roles.map { $0.role?.namesCommands } == [true, false, nil])
        #expect(roles.map(\.approvedBefore) == [nil, "", nil])
        #expect(roles[2].problem == "unknown field")
        #expect(roles.map(\.leftOut) == [nil, "/x/lead.yaml, line 9: no rule allows every file", nil])
    }

    @Test func aSpawnNamesItsRoleAndSaysNothingOfFull() throws {
        let sent = { (request: DaemonRequest) in
            try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: Any]
        }
        #expect(try sent(.spawn(projectRoot: "/p", prompt: "", role: "reviewer"))?["role"] as? String == "reviewer")
        #expect(try sent(.spawn(projectRoot: "/p", prompt: "", role: Roles.sent(Roles.full)))?["role"] == nil)
        let approval = try sent(.roleApprove(projectRoot: "/p", name: "lead", digest: "d2"))
        #expect(approval as? [String: String] == [
            "type": "role_approve", "project_root": "/p", "name": "lead", "digest": "d2",
        ])
    }

    @Test func anAgentShowsItsRoleWhereverItIsReportedFrom() throws {
        let entry = #"{"id":"a","name":"a","agentType":"claude","status":"running","startedAt":"1","role":"reviewer"}"#
        let report = #"{"id":"a","name":"a","agent_type":"claude","status":"running","role":"reviewer"}"#
        #expect(AgentModel(from: try JSONDecoder().decode(AgentEntry.self, from: Data(entry.utf8))).role == "reviewer")
        #expect(
            AgentModel(from: try JSONDecoder().decode(AgentStatusReport.self, from: Data(report.utf8))).role
                == "reviewer")
    }

    // MARK: - What starts in a role

    @Test func thePaletteShouldAskOnlyWhereThereIsARoleOfOnesOwn() {
        let role = { RoleInfo(name: $0, place: $1, approved: true, digest: $0, content: "") }
        let builtIn = [role("full", "built_in"), role("reviewer", "built_in")]
        #expect(!Roles.areOffered(builtIn, starts: "full", chosen: "full"))
        #expect(Roles.areOffered(builtIn, starts: "reviewer", chosen: "full"))
        #expect(Roles.areOffered(builtIn, starts: "full", chosen: "lead"))
        #expect(Roles.areOffered(builtIn + [role("lead", "project")], starts: "full", chosen: "full"))
        #expect(Roles.areOffered(builtIn + [role("lead", "machine")], starts: "full", chosen: "full"))
    }

    @Test func anItemStartsInFullUnlessItsDefinitionSaysAnother() throws {
        let role = { (item: CommandPaletteItem) in item.startsInRole?.role }
        #expect(role(.builtIn(.claude)) == "full")
        #expect(role(.agentDef(AgentDefinition(name: "a", role: "tester"))) == "tester")
        for item: CommandPaletteItem in [
            .builtIn(.terminal), .builtIn(.worktree), .browser,
            .agentDef(AgentDefinition(name: "t", agentType: "terminal")),
            .agentDef(AgentDefinition(name: "c", command: "npm test")),
        ] {
            #expect(role(item) == nil)
        }
        // Never left out, which would start it in Full.
        #expect(role(.agentDef(AgentDefinition(name: "c", command: "npm test", role: "tester"))) == "tester")
    }

    // MARK: - The note

    @Test func theNoteSaysWhatHoldsTheAgentToIt() {
        #expect(Roles.note("full", nil, agent: "codex") == nil)
        #expect(
            Roles.note("reviewer", info(), agent: "claude")
                == .init(
                    text:
                        "Reads code. It has none of your own tools. Held to it by PurePoint's checks, not by a sandbox."
                ))
        var tools = info()
        tools.role = .init(description: "", namesCommands: true, tools: ["linear", "desk"])
        #expect(
            Roles.note("reviewer", tools, agent: "claude")?.text
                .hasPrefix("Of your own tools it has linear, desk. Held to it") == true)
        let free = info(commands: false, description: "")
        #expect(Roles.note("reviewer", free, agent: "codex")?.text.contains("not its own shell") == true)
    }

    @Test func theNoteKeepsAnAgentFromStartingInARoleItCannotHave() {
        let cases: [(RoleInfo?, String, String)] = [
            (nil, "claude", "no role"),
            (info(problem: "no\u{202E}work"), "claude", "no\\u{202e}work"),
            (info(), "codex", "only Claude"),
            (info(approved: false), "claude", "Nobody has approved"),
            (info(approved: false, before: ""), "claude", "changed since"),
        ]
        for (role, agent, says) in cases {
            let note = Roles.note("reviewer", role, agent: agent)
            #expect(note?.blocks == true)
            #expect(note?.text.contains(says) == true)
        }
    }

    // MARK: - What there is to approve

    private func review(_ content: String, _ before: String? = nil) -> [String] {
        Roles.review(info(before: before, content: content)).map { "\($0.kind) \($0.text)" }
    }

    @Test func aNewRoleIsShownWhole() {
        #expect(review("a: 1\r\nb: 2\n") == ["same a: 1", "same b: 2"])
    }

    @Test func aChangedRoleShowsWhatChangedWithTheLinesAroundIt() {
        #expect(
            review("p: 2\nc:\n- a\n- b\n- c\n- push\n- d\n- e\n", "p: 1\nc:\n- a\n- b\n- c\n- d\n- e\n") == [
                "removed p: 1", "added p: 2", "same c:", "same - a", "same - b", "same - c", "added - push", "same - d",
                "same - e",
            ])
        #expect(
            review("0\n1\n2\n3\n4\n5\n6\n7\n9\n", "0\n1\n2\n3\n4\n5\n6\n7\n8\n")
                == ["gap ", "same 6", "same 7", "removed 8", "added 9"])
        #expect(review("", "a\n") == ["removed a"])
        #expect(review("a\n", "") == ["added a"])
        // Swift calls these two equal, and they are not the same command.
        #expect(review("caf\u{E9}\n", "cafe\u{301}\n").count == 2)
    }

    @Test func whatWouldNotShowIsWrittenOut() {
        #expect(review("a\u{202E}b\u{200B}\tc\u{1B}[2K\n") == ["same a\\u{202e}b\\u{200b}\tc\\u{1b}[2K"])
    }

    // MARK: - The palette's role

    @Test func anApprovalIsReadAgainAndLetsTheAgentStart() async {
        var approved = false
        var asked: [String] = []
        let role = PaletteRole(agent: "claude", name: "reviewer")
        #expect(role.note == nil)
        await role.read(from: RoleSource(
            list: { [self.info(approved: approved)] },
            approve: { asked.append($0.digest); approved = asked.count > 1; return approved ? nil : "It changed." }))
        #expect(role.note?.awaitsApproval == true)
        await role.approve()
        #expect(role.failure == "It changed.")
        #expect(role.note?.blocks == true)
        await role.approve()
        #expect(role.failure == nil)
        #expect(role.note?.blocks == false)
        #expect(asked == ["digest-reviewer", "digest-reviewer"])
    }

    @Test func aRoleThatIsNotThereStaysChosenAndStartsNothing() async {
        let role = PaletteRole(agent: "claude", name: "gone")
        await role.read(from: RoleSource(list: { [self.info("full")] }, approve: nil))
        #expect(role.names == ["gone", "full"])
        #expect(role.note?.blocks == true)
        // A computer that tells of no roles shows none, and its daemon decides.
        await role.read(from: RoleSource(list: { nil }, approve: nil))
        #expect(role.note == nil)
    }
}

import Foundation
import Testing

@testable import PurePoint

/// Settings › Computer use › Roles (HAND-5.7). The Windows app's counterpart is SettingsComputerRoles.test.tsx.
@MainActor
struct ComputerRolesTests {
    private static let shop = RoleProject(root: "/code/shop-app", name: "shop-app")
    private static let site = RoleProject(root: "/code/website", name: "website")

    private static func role(_ name: String, _ level: ComputerTrust? = nil, place: String = "project") -> RoleInfo {
        RoleInfo(
            name: name, place: place, role: .init(description: "What \(name) does", level: level), approved: true,
            digest: "d-\(name)", content: "description: What \(name) does")
    }

    @Test func aRoleReadsAsTheDaemonSendsIt() throws {
        let line = #"""
            {"type":"role_list","roles":[
             {"name":"mail","place":"project","approved":true,"digest":"d1","content":"x","path":"/code/.pu/roles/mail.yaml",
              "role":{"description":"Mail","permissions":[],"computer":{"level":"ask","rules":[]}},
              "rules":[{"answer":"never","about":"delete in “Mail”"},
                       {"answer":"allow","about":"send in “Mail”","until":"2026-12-31T18:00:00Z"}]},
             {"name":"notes","place":"machine","approved":true,"digest":"d2","content":"x",
              "role":{"description":"Notes","permissions":[]}},
             {"name":"lists","place":"machine","approved":true,"digest":"d3","content":"x",
              "role":{"description":"Lists","permissions":[],"computer":{}}}]}
            """#
        guard case .roleList(let roles) = try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8)) else {
            Issue.record("Expected the roles")
            return
        }
        #expect(roles.map { $0.role?.level } == [.ask, nil, nil])
        #expect(roles[0].path == "/code/.pu/roles/mail.yaml")
        #expect(roles[0].rules?.map(\.title) == ["Delete in “Mail”", "Send in “Mail”"])
        #expect(roles[0].rules?.map { $0.answer.says } == ["Never", "Allow"])
        #expect(roles[0].rules?.first?.counts == nil)
        #expect(roles[0].rules?.last?.counts?.hasPrefix("Until ") == true)
    }

    @Test func everyRoleIsListedOnceAndFullNotAtAll() {
        let builtIn = [Self.role("full", place: "built_in"), Self.role("reviewer", place: "built_in")]
        let fixer = Self.role("fixer", .off, place: "machine")
        let listed = ListedRole.all([
            (Self.shop, builtIn + [fixer, Self.role("up")]), (Self.site, builtIn + [fixer, Self.role("up")]),
        ])
        #expect(
            listed.map { "\($0.role.name): \($0.place)" }
                == ["fixer: Every project", "up: Only in shop-app", "up: Only in website", "reviewer: Built in"])
        #expect(ListedRole.all([(Self.shop, builtIn)]).isEmpty)
    }

    @Test func theStricterOfARoleAndTheComputerCounts() {
        #expect(ComputerTrust.ask.with(role: .full) == .ask)
        #expect(ComputerTrust.ask.with(role: .off) == .off)
        #expect(ComputerTrust.full.with(role: nil) == .full)
        #expect(ComputerTrust.off.with(role: nil) == .off)
    }

    @Test func whatStandsInTheWayOfARoleIsSaid() {
        func trouble(_ change: (inout RoleInfo) -> Void) -> ListedRole.Trouble? {
            var role = Self.role("mail", .ask)
            change(&role)
            return ListedRole(role: role, projectRoot: "/code", place: "Every project").trouble
        }
        #expect(trouble { _ in } == nil)
        #expect(trouble { $0.approved = false }?.look == "Look at it…")
        let changed = trouble {
            $0.approved = false
            $0.approvedBefore = "description: Before"
        }
        #expect(changed?.look == "Look at the change…")
        let broken = trouble {
            $0.approved = false
            $0.problem = "unknown level"
        }
        #expect(broken == .init(title: "This file can’t be used.", text: "Unknown level"))
    }

    @Test func aRefusedLevelKeepsTheOneThatCountsAndSaysWhy() async throws {
        var level = ComputerTrust.ask
        var refuses = true
        let state = ComputerRolesState { request in
            if case .roleTrustSet(let root, "mail", "d-mail", let trust) = request {
                #expect(root == Self.shop.root)
                if refuses { return .error(code: "ROLE_CHANGED", message: "Look again.", detail: nil) }
                level = try #require(trust)
            }
            return .roleList(roles: [Self.role("mail", level)])
        }
        await state.load([Self.shop])
        let mail = try #require(state.roles?.first)
        await state.choose(.off, for: mail)
        #expect(state.roles?.first?.role.role?.level == .ask)
        #expect(state.failure == .init(title: "That wasn’t saved", message: "Look again.", isChange: true))
        #expect(!state.isChanging)

        refuses = false
        await state.choose(.off, for: mail)
        #expect(state.roles?.first?.role.role?.level == .off)
        #expect(state.failure == nil)
    }

    @Test func aProjectThatCantBeReadLeavesTheOthersRoles() async {
        let state = ComputerRolesState { request in
            if case .roleList(Self.site.root) = request {
                return .error(code: "X", message: "No such folder.", detail: nil)
            }
            return .roleList(roles: [Self.role("mail")])
        }
        await state.load([Self.site, Self.shop])
        #expect(state.roles?.map(\.role.name) == ["mail"])
        #expect(state.failure?.message == "No such folder.")
        await state.load([Self.site])
        #expect(state.roles == nil)
    }

    #if os(macOS)
    // The sentence is in Settings on the Mac only.
    @Test func givenARoleThatAnAgentApprovedShouldSayWhatThePersonHadSet() throws {
        func says(_ level: String, _ by: String, approved: Bool = true) throws -> String? {
            let json = #"{"name":"up","place":"project","role":{"description":""\#(level)},"approved":\#(approved),"approved_by":{"agent":"ag-1",\#(by)"at":1790000000},"digest":"d","content":"x"}"#
            let role = try JSONDecoder().decode(RoleInfo.self, from: Data(json.utf8))
            return ListedRole(role: role, projectRoot: "/code", place: "").approvedByAgent(computer: "this Mac")
        }
        let day = MeshDeviceText.day(1_790_000_000)
        let full = #","computer":{"level":"full"}"#
        #expect(try says(full, #""agent_name":"Build","raised_from":"ask","#)
            == "The agent “Build” approved it on \(day), while “Never ask me” was on. You had set Ask me first, now it says Full.")
        #expect(try says("", #""raised_from":"off","#)
            == "An agent approved it on \(day), while “Never ask me” was on. You had set Off, now it says as much as this Mac allows.")
        #expect(try says(full, "") == "An agent approved it on \(day), while “Never ask me” was on.")
        #expect(try says(full, "", approved: false) == nil)
    }
    #endif
}

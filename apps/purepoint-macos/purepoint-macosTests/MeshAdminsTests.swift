import Foundation
import Testing

@testable import PurePoint

// Who is an admin of the mesh, making one and stopping one, and who stays one when the recovery key is
// used (MESH-ISSUE.23), from the daemon's replies to what the page shows and sends. The words are the
// shared fixture's (MachinesPageFixtureTests, MeshErrorsFixtureTests).

private struct AdminsTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

#if os(macOS)
@Suite(.serialized)
@MainActor
struct MeshAdminsTests {
    private typealias Words = MachinesPage.Words

    /// `mesh_status` on `me`: attic made the mesh, studio was added by it, den and this-or-that aren't
    /// admins. The policy still marks den, whose role ended beside it.
    private static func status(me: String, founding: Bool = false, rootKey: Bool = true) -> Data {
        Data(#"""
            {"type":"mesh_result","mesh":{"mesh_id":"x","name":"home","member_id":"\#(me)","policy_version":3,
              "founding":\#(founding),"root_key":\#(rootKey),"added_admins":true},
             "admins":[{"member_id":"m-attic","founding":true},7,
               {"member_id":"m-studio","founding":false,"added_by":"m-attic"}],
             "policy":{"members":[
               {"id":"m-attic","kind":"computer","name":"attic","admin":true},
               {"id":"m-studio","kind":"computer","name":"studio"},
               {"id":"m-den","kind":"computer","name":"den","admin":true},
               {"id":"d-phone","kind":"device","name":"phone"}]}}
            """#.utf8)
    }

    private func roster(me: String = "m-attic", founding: Bool? = nil, rootKey: Bool = true) throws -> MeshRoster {
        try #require(MeshRoster.decode(Self.status(me: me, founding: founding ?? (me == "m-attic"), rootKey: rootKey)))
    }

    private func app(me: String = "m-attic", rootKey: Bool = true) throws -> AppState {
        let app = AppState(service: AdminsTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        app.meshRoster = try roster(me: me, rootKey: rootKey)
        return app
    }

    /// Answers every request with `reply`, keeping what was sent as JSON.
    private func record(_ app: AppState, reply: String = #"{"type":"mesh_policy_result"}"#) -> () -> [NSDictionary] {
        final class Sent { var lines: [NSDictionary] = [] }
        let sent = Sent()
        app.meshAdminSendForTesting = { request in
            if let data = try? JSONEncoder().encode(request),
                let line = try? JSONSerialization.jsonObject(with: data) as? NSDictionary
            { sent.lines.append(line) }
            return Data(reply.utf8)
        }
        return { sent.lines }
    }

    private static func error(_ code: String, detail: String = "null") -> String {
        #"{"type":"error","code":"\#(code)","message":"The daemon's words.","detail":\#(detail)}"#
    }

    private func row(_ id: String = "m-new", needsUpdate: Bool = false, returningAdmin: Bool = false, via: String? = nil) -> MeshDeviceJoin.Row {
        .init(
            memberId: id, name: "cellar", fingerprint: "f", via: via, at: 1, returningAdmin: returningAdmin,
            needsUpdate: needsUpdate)
    }

    // MARK: - Who is one

    @Test func givenTheDaemonsListShouldTakeAdminsFromItNotFromThePolicysMarks() throws {
        let roster = try roster()
        // One this build can't read is left out alone.
        #expect(roster.admins == [
            MeshAdmin(memberId: "m-attic", founding: true), MeshAdmin(memberId: "m-studio", addedBy: "m-attic"),
        ])
        #expect(roster.members.filter(\.admin).map(\.id) == ["m-attic", "m-studio"])
        #expect(roster.isAdmin && roster.founding && roster.rootKey)
        #expect(!(try self.roster(me: "m-den").isAdmin))
    }

    @Test func givenWhomAnAgentLetInShouldSayItOnTheirPageOnly() throws {
        let at: Int64 = 1_790_000_000
        let reply = #"""
            {"type":"mesh_result","mesh":{"member_id":"m-attic","policy_version":3},
             "policy":{"members":[{"id":"m-attic","kind":"computer","name":"attic","admin":true},
               {"id":"m-den","kind":"computer","name":"den"},{"id":"d-phone","kind":"device","name":"phone"}]},
             "let_in":[{"member":"m-den","how":"member","agent":"ag-1","agent_name":"Build","at":\#(at)},
               {"member":"m-den","how":"admin","agent":"ag-2","at":\#(at)},
               {"member":"m-attic","how":"here","agent":"ag-1","agent_name":"Build","at":\#(at)},
               {"member":"d-phone","how":"later","agent":"ag-1","at":\#(at)}]}
            """#
        let roster = try #require(MeshRoster.decode(Data(reply.utf8)))
        let day = MeshDeviceText.day(at)
        #expect(roster.letInByAgents("m-den") == [
            "The agent “Build” let den in on \(day), while “Never ask me” was on. If you don't want it there, remove it from the mesh.",
            "An agent made den an admin on \(day), while “Never ask me” was on. If you don't want that, end its admin role or remove it from the mesh.",
        ])
        #expect(roster.letInByAgents("m-attic") == [
            "The agent “Build” had this Mac join this mesh on \(day), while “Never ask me” was on. If you don't want that, leave the mesh."
        ])
        // What this build can't read is left out alone.
        #expect(roster.letInByAgents("d-phone").isEmpty)
        #expect(try self.roster().letIn.isEmpty)
    }

    /// Nobody is taken over silently, and one that an agent let in is confirmed on its own.
    @Test func givenWhoIsNotConfirmedHereShouldOfferThemToThePerson() throws {
        func roster(_ rest: String) throws -> MeshRoster {
            let reply = #"""
                {"type":"mesh_result","mesh":{"member_id":"m-attic","policy_version":3},
                 "policy":{"members":[{"id":"m-attic","kind":"computer","name":"attic","admin":true},
                   {"id":"m-den","kind":"computer","name":"den"},{"id":"d-phone","kind":"device","name":"phone"}]},
                 "let_in":[{"member":"d-phone","how":"member","agent":"ag-1","at":1}]\#(rest)}
                """#
            return try #require(MeshRoster.decode(Data(reply.utf8)))
        }
        let none = try roster(#","known":[]"#)
        #expect(none.unconfirmed.map(\.id) == ["m-den", "d-phone"], "not this Mac itself")
        #expect(none.isByAnAgent("d-phone") && !none.isByAnAgent("m-den"))
        let one = try roster(#","known":["m-den"],"tried":["d-phone"]"#)
        #expect(one.unconfirmed.map(\.id) == ["d-phone"])
        #expect(one.tried == ["d-phone"])
        #expect(try roster("").unconfirmed.isEmpty, "a daemon that says nothing of it")
        let request = try JSONEncoder().encode(DaemonRequest.meshConfirm(members: ["d-phone"]))
        let sent = try #require(JSONSerialization.jsonObject(with: request) as? [String: Any])
        #expect(sent["type"] as? String == "mesh_confirm")
        #expect(sent["members"] as? [String] == ["d-phone"])
        #expect(try roster(#","known":[],"ask_whose":true"#).askWhose)
        #expect(!none.askWhose)
        let back = try JSONEncoder().encode(DaemonRequest.meshNotMine(member: "d-phone"))
        #expect(
            try JSONSerialization.jsonObject(with: back) as? [String: String]
                == ["type": "mesh_not_mine", "member": "d-phone"])
        let asked = try JSONEncoder().encode(DaemonRequest.meshAskedWhose)
        #expect(try JSONSerialization.jsonObject(with: asked) as? [String: String] == ["type": "mesh_asked_whose"])
    }

    @Test func givenEachMachineShouldSayItsRoleAndWhoMadeIt() throws {
        let roster = try roster(me: "m-studio")
        #expect(roster.roleLine("m-attic") == Words.roleFounding)
        #expect(roster.roleLine("m-studio") == "Admin, added by attic")
        #expect(roster.roleLine("m-den") == "Not an admin")
        #expect(roster.adminLine == "attic, This Mac (added by attic)")
        #expect(try self.roster().adminLine == "This Mac, studio (added by this Mac)")
        #expect(roster.foundingNames == "attic" && roster.otherAdminNames == "attic")
        #expect(MeshNameList.joined(["attic", "den", "studio"], .or) == "attic, den or studio")
        #expect(MeshNameList.joined([], .and).isEmpty)
    }

    @Test func givenAFoundingAdminShouldOfferToMakeOthersAndStopOnlyThoseAdded() throws {
        let founding = try roster()
        #expect(founding.canMakeAdmin("m-den") && !founding.canMakeAdmin("m-studio") && !founding.canMakeAdmin("m-attic"))
        #expect(founding.canStopAdmin("m-studio") && !founding.canStopAdmin("m-attic") && !founding.canStopAdmin("m-den"))
        let added = try roster(me: "m-studio")
        #expect(!added.canMakeAdmin("m-den"))
        #expect(added.canStopAdmin("m-studio") && !added.canStopAdmin("m-attic"), "itself, never a founding one")
        let none = try roster(me: "m-den")
        #expect(!none.canMakeAdmin("m-studio") && !none.canStopAdmin("m-studio"))
        // Where it can't, the page says where it can.
        #expect(added.makeAdminElsewhere("m-den")
            == "Only attic can make another machine an admin. Open this page there.")
        #expect(founding.makeAdminElsewhere("m-den") == nil && added.makeAdminElsewhere("m-attic") == nil)
    }

    @Test func givenAnAdminsFrameShouldReadTheRosterAgain() throws {
        let frame = try JSONDecoder().decode(
            MeshDeviceCatalog.StreamMessage.self,
            from: Data(#"{"type":"admins","admins":[],"founding":false,"root_key":false}"#.utf8))
        #expect(frame == .admins)
        #expect(MeshMachines.rosterMayHaveChanged(frame, listed: []))
        let entry = MeshDeviceCatalog.Entry(memberId: "m-a", state: "ok", since: 1)
        #expect(MeshDeviceCatalog.apply(frame, to: ["m-a": entry]) == ["m-a": entry])
    }

    // MARK: - Machines too old

    @Test func givenAMachineTooOldShouldSayItNeedsAnUpdateThoughItAnswers() throws {
        let entry = try JSONDecoder().decode(
            MeshDeviceCatalog.Entry.self,
            from: Data(#"{"member_id":"m-den","state":"ok","since":1,"needs_update":true}"#.utf8))
        let app = try app()
        app.meshEntries = ["m-den": entry]
        let den = try #require(app.machineItems().first { $0.id == "m-den" })
        #expect(den.status == .init(label: "Needs an update", tone: .warn))
        #expect(den.row?.needsUpdate == true)
        #expect(app.machineItems().filter { $0.row?.admin == true }.map(\.name) == ["attic", "studio"])

        // In a mesh that never had an added admin it misses nothing.
        app.meshRoster.addedAdmins = false
        #expect(app.machineItems().first { $0.id == "m-den" }?.status == .init(label: "Connected", tone: .ok))
    }

    @Test func givenAJoinThatCantBeApprovedHereShouldSayWhy() throws {
        #expect(try roster().approvalBlocked(row()) == nil)
        #expect(try roster().approvalBlocked(row(needsUpdate: true)) == Words.joinNeedsUpdate)
        // With no added admin there is nothing it couldn't read.
        var alone = try roster()
        alone.addedAdmins = false
        #expect(alone.approvalBlocked(row(needsUpdate: true)) == nil)
        // An added admin that has no key yet can approve nothing.
        #expect(try roster(me: "m-studio", rootKey: false).approvalBlocked(row())
            == "Approve it on attic. This Mac is still waiting for its key.")
        let pending = try JSONDecoder().decode(
            MeshDeviceJoin.Pending.self,
            from: Data(#"{"member_id":"m-new","name":"cellar","at":1,"expires_at":2,"via":"m-attic","needs_update":true}"#.utf8))
        #expect(MeshDeviceJoin.rows([pending], thisMember: "m-attic", names: [:]).first?.needsUpdate == true)
    }

    @Test func givenTheDaemonSaysAdminsWereAddedShouldTakeItsWordNotTheLists() throws {
        for added in [true, false] {
            let line = Data(#"{"type":"mesh_result","mesh":{"member_id":"m-a","added_admins":\#(added)},"admins":[]}"#.utf8)
            #expect(MeshRoster.decode(line)?.addedAdmins == added)
        }
        // A daemon that doesn't say so has none.
        let silent = Data(#"{"type":"mesh_result","mesh":{"member_id":"m-a"},"admins":[{"member_id":"m-b","added_by":"m-a"}]}"#.utf8)
        #expect(MeshRoster.decode(silent)?.addedAdmins == false)
    }

    @Test func givenAMachineToAddShouldSayWhereToApproveIt() throws {
        #expect(try roster().approveStep == "Approve it here when it asks to join.")
        #expect(try roster(me: "m-studio", rootKey: false).approveStep == "Approve it on attic when it asks to join.")
        #expect(try roster(me: "m-den", rootKey: false).approveStep
            == "Approve it on attic or studio when it asks to join.")
    }

    /// The iPad, which is no computer of the mesh and makes no admin.
    @Test func givenTheRosterOfAnIPadShouldSayEachRoleAndWhereToMakeAnAdmin() throws {
        let ipad = try roster(me: "d-phone", rootKey: false)
        #expect(ipad.roleLine("m-attic") == Words.roleFounding && ipad.roleLine("m-den") == Words.roleNone)
        #expect(ipad.roleLine("m-studio") == "Admin, added by attic")
        #expect(ipad.makeAdminElsewhere("m-den") == "Only attic can make another machine an admin. Open this page there.")
        #expect(ipad.makeAdminElsewhere("m-studio") == nil)
    }

    // MARK: - What the dialogs allow

    @Test func givenAJoinShouldOfferAnAdminOnlyWhereItCanBeMade() {
        func approval(
            _ row: MeshDeviceJoin.Row, founding: Bool = true, wants: Bool = true, found: MeshRoster.InTheWay? = .init()
        ) -> JoinApproval {
            JoinApproval(row: row, founding: founding, wantsAdmin: wants, found: found)
        }
        for refused in [approval(row("d-new")), approval(row(needsUpdate: true)), approval(row(returningAdmin: true)), approval(row(), founding: false)] {
            #expect(!refused.canChoose && !refused.admin && !refused.anyway, "\(refused)")
            #expect(refused.canSend(busy: false), "it can still join")
        }
        #expect(approval(row()).admin && !approval(row()).anyway && !approval(row(), wants: false).admin)
        #expect(!approval(row()).canSend(busy: true))
        // Until the others answered, only without the admin.
        #expect(!approval(row(), found: nil).canSend(busy: false))
        #expect(approval(row(), wants: false, found: nil).canSend(busy: false))
        let unreachable = approval(row(), found: .init(unreachable: ["den"]))
        #expect(unreachable.admin && unreachable.anyway)
        #expect(!approval(row(), wants: false, found: .init(unreachable: ["den"])).anyway)
        #expect(!approval(row(), found: .init(needsUpdate: ["den"])).admin)
    }

    @Test func givenTheKeyShouldBeSentOnlyOnceAndWithThisMachineKept() {
        var staying = StayingAdmins(admins: [
            .init(id: "m-me", name: "This Mac", how: "", removedThere: true, isHere: true)
        ])
        #expect(!staying.canSend(key: "PAPER", busy: false))
        staying.dropped = []
        #expect(staying.canSend(key: "PAPER", busy: false))
        #expect(!staying.canSend(key: "PAPER", busy: true) && !staying.canSend(key: " \n", busy: false))
    }

    @Test func givenAConflictOnAMachineThatIsNoAdminShouldSayItBecomesOne() {
        #expect(RecoveryKeyUse.settle(becomesAdmin: false).text == Words.settleText)
        #expect(RecoveryKeyUse.settle(becomesAdmin: true).text == Words.settleText + " <this> becomes an admin.")
    }

    // MARK: - Answers that say nothing

    @Test(arguments: [#"{"type":"mesh_policy"#, #"{"type":"something_new"}"#])
    func givenAnAnswerItCantReadShouldNotSayItWorked(reply: String) async throws {
        let app = try app()
        let page = MachinesPageModel()
        _ = record(app, reply: reply)
        let line = Words.answerUnread + " " + Words.maybeDone
        #expect(await page.makeAdmin("m-den", name: "den", anyway: false, appState: app) == .line(line))
        #expect(await app.meshStopAdmin("m-studio") == line)
        #expect(await page.becomeAdmin(recoveryKey: "PAPER", others: .init(), use: .become, appState: app)?.line == line)
        #expect(await app.meshRemoveAdmin("m-attic", name: "attic", recoveryKey: "PAPER", others: .init())?.line == line)
        #expect(await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true) == .refused(.line(line)))
        #expect(page.notice == nil)

        app.meshAdminSendForTesting = { _ in nil }
        #expect(await app.meshStopAdmin("m-studio") == Words.daemonSilent + " " + Words.maybeDone)
    }

    @Test func givenAReasonItCantReadShouldStillSayItIsNoAdmin() async throws {
        let app = try app()
        _ = record(app, reply: #"{"type":"mesh_policy_result","admin_error":{"why":7}}"#)
        #expect(await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true)
            == .joined(withoutAdmin: MeshRoster.joinedWithoutAdmin(name: "cellar", reason: Words.answerUnread)))
        _ = record(app, reply: #"{"type":"mesh_policy_result","admin_error":null}"#)
        #expect(await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true) == .joined(withoutAdmin: nil))
    }

    @Test func givenTheMachineLeftMeanwhileShouldStillNameIt() async throws {
        let app = try app()
        app.meshRoster.members.removeAll { $0.id == "m-den" }
        _ = record(app, reply: Self.error("RECOVERY_KEY_NEEDED"))
        guard case .line(let line)? = await app.meshAddAdmin("m-den", name: "den", anyway: false) else {
            Issue.record("no line")
            return
        }
        #expect(line.contains("den became an admin") && !line.contains("m-den"))
    }

    // MARK: - Making one

    @Test func givenTheCheckShouldNameTheMachinesInTheWay() async throws {
        let app = try app()
        let sent = record(
            app, reply: #"{"type":"mesh_admin_check_result","needs_update":["m-den"],"unreachable":["m-studio","m-gone"]}"#)
        #expect(await app.meshAdminCheck() == .init(needsUpdate: ["den"], unreachable: ["studio", "m-gone"]))
        #expect(sent() == [["type": "mesh_admin_check"]])
        // The one to become an admin has to answer, whatever the rest do.
        _ = record(app, reply: #"{"type":"mesh_admin_check_result","needs_update":[],"unreachable":["m-den","m-gone"]}"#)
        #expect(await app.meshAdminCheck(for: "m-den") == .init(unreachable: ["m-gone"], newAdmin: "den"))
        // A check that fails names none: making the admin says why it can't.
        _ = record(app, reply: Self.error("UNKNOWN"))
        #expect(await app.meshAdminCheck().isEmpty)
    }

    @Test func givenOnlyTheLatestCheckShouldCount() async {
        var waiting: [CheckedContinuation<MeshRoster.InTheWay, Never>] = []
        let check = MeshAdminCheck { await withCheckedContinuation { waiting.append($0) } }
        let first = Task { await check.run() }
        while waiting.isEmpty { await Task.yield() }
        #expect(check.found == nil && !check.isBlocked && !check.needsAnyway)
        let second = Task { await check.run() }
        while waiting.count < 2 { await Task.yield() }
        waiting[1].resume(returning: .init(unreachable: ["den"]))
        await second.value
        #expect(check.needsAnyway && !check.isBlocked && !check.canMake, "not before it could be read")
        waiting[0].resume(returning: .init(needsUpdate: ["old"]))
        await first.value
        #expect(check.found == .init(unreachable: ["den"]))

        // Nor one that lands after a refusal, which is newer.
        let third = Task { await check.run() }
        while waiting.count < 3 { await Task.yield() }
        check.show(.init(needsUpdate: ["studio"], unreachable: ["den"]))
        waiting[2].resume(returning: .init())
        await third.value
        // One too old can't be passed over, whatever else is unreachable.
        #expect(check.isBlocked && !check.needsAnyway)
    }

    /// The button then does something else, or confirms another list, than the person last read.
    @Test func givenAnAnswerThatChangesTheButtonShouldHoldItBackForAMoment() async {
        var waiting: [CheckedContinuation<Void, Never>] = []
        let pause = ConfirmPause { await withCheckedContinuation { waiting.append($0) } }
        var answer = MeshRoster.InTheWay()
        let check = MeshAdminCheck(pause: pause) { answer }
        await check.run()
        #expect(!pause.isOn && check.canMake, "nothing stands in the way")
        answer.unreachable = ["den"]
        await check.run()
        #expect(pause.isOn && check.needsAnyway)
        while waiting.isEmpty { await Task.yield() }
        check.show(.init(unreachable: ["den", "studio"]))
        while waiting.count < 2 { await Task.yield() }
        waiting[0].resume()
        for _ in 0..<20 { await Task.yield() }
        #expect(pause.isOn, "the last change counts")
        waiting[1].resume()
        while pause.isOn { await Task.yield() }
        #expect(check.canMake)
    }

    @Test func givenMakeAdminShouldSendItAndSaySoOrWhatStandsInTheWay() async throws {
        let app = try app()
        let page = MachinesPageModel()
        let sent = record(app)
        #expect(await page.makeAdmin("m-den", name: "den", anyway: false, appState: app) == nil)
        #expect(await page.makeAdmin("m-den", name: "den", anyway: true, appState: app) == nil)
        #expect(sent() == [
            ["type": "mesh_add_admin", "member": "m-den"],
            ["type": "mesh_add_admin", "member": "m-den", "anyway": true],
        ])
        #expect(page.notice == "den is now an admin. Machines that are off find out when they are back on.")
        #expect(app.meshAdminRefreshesForTesting == 2)

        page.select("m-den")
        _ = record(app, reply: Self.error("MACHINES_UNREACHABLE", detail: #"{"unreachable":["m-studio"]}"#))
        #expect(await page.makeAdmin("m-den", name: "den", anyway: false, appState: app)
            == .machines(.init(unreachable: ["studio"])))
        _ = record(app, reply: Self.error("ADMIN_LIMIT"))
        guard case .line(let line)? = await page.makeAdmin("m-den", name: "den", anyway: false, appState: app) else {
            Issue.record("no line")
            return
        }
        #expect(line.hasPrefix("The mesh can't take another admin now. "))
        #expect(page.notice == nil)
    }

    @Test func givenTheNewAdminItselfDoesntAnswerShouldNotOfferToGoAhead() async throws {
        let app = try app()
        let page = MachinesPageModel()
        // Its key comes from its own session, so `anyway` doesn't help.
        _ = record(app, reply: Self.error("MACHINES_UNREACHABLE", detail: #"{"unreachable":["m-den"]}"#))
        guard case .machines(let machines)? = await page.makeAdmin("m-den", name: "den", anyway: true, appState: app) else {
            Issue.record("no machines")
            return
        }
        let check = MeshAdminCheck { machines }
        check.show(machines)
        #expect(check.isBlocked && !check.needsAnyway)
    }

    @Test func givenAnotherChangeCameFirstShouldSaySoAndLeaveItToTryAgain() async throws {
        let app = try app()
        let page = MachinesPageModel()
        _ = record(app, reply: #"{"type":"error","code":"OP_CONFLICT","message":"cellar joined the mesh meanwhile. Try again."}"#)
        #expect(await page.makeAdmin("m-den", name: "den", anyway: true, appState: app)
            == .line("cellar joined the mesh meanwhile. Try again."), "it names the machine that came first")
    }

    @Test func givenTheHubHasNewerChangesShouldNameTheHubAndLeaveItToTryAgain() async throws {
        let app = try app()
        let page = MachinesPageModel()
        let line = "studio has newer changes to the mesh. They haven't reached this machine yet. Try again."
        let detail = #"{"member_id":"m-studio"}"#
        _ = record(app, reply: Self.error("HUB_AHEAD", detail: detail))
        #expect(await page.makeAdmin("m-den", name: "den", anyway: false, appState: app) == .line(line))
        _ = record(app, reply: #"{"type":"mesh_policy_result","admin_error":{"code":"HUB_AHEAD","message":"The daemon's words","detail":\#(detail)}}"#)
        #expect(await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true)
            == .joined(withoutAdmin: MeshRoster.joinedWithoutAdmin(name: row().name, reason: line)))
    }

    @Test(arguments: [
        ("OP_CONFLICT", "The daemon's words."),
        // No detail names the machines, so the daemon's words say more than the table's.
        ("MACHINES_UNREACHABLE", "The daemon's words."), ("MACHINES_NEED_UPDATE", "The daemon's words."),
    ])
    func givenOnlyTheAdminStepFailedShouldSayWhy(code: String, reason: String) async throws {
        let app = try app()
        _ = record(app, reply: #"{"type":"mesh_policy_result","admin_error":{"code":"\#(code)","message":"The daemon's words"}}"#)
        #expect(await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true)
            == .joined(withoutAdmin: MeshRoster.joinedWithoutAdmin(name: row().name, reason: reason)))
    }

    @Test func givenTheAdminStepsReasonSaysToTryAgainShouldSayItOnce() {
        #expect(MeshRoster.joinedWithoutAdmin(name: "cellar", reason: "den joined the mesh meanwhile. Try again.")
            == "cellar joined, but isn't an admin yet: den joined the mesh meanwhile. Try again from its page.")
    }

    @Test func givenAConflictWasSettledShouldNameWhoTheOtherSideRemovedAndIsStillHere() async throws {
        let app = try app()
        let page = MachinesPageModel()
        let den = "den was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh."
        app.meshRoster.conflict = .init(
            message: "The recovery key settles who is an admin. \(den) Run `pu mesh recover` on one admin machine to settle it.",
            recovery: true)
        _ = record(app, reply: #"{"type":"mesh_result","mesh":null}"#)
        #expect(await page.becomeAdmin(recoveryKey: "PAPER", others: .init(), use: .settle(becomesAdmin: false), appState: app) == nil)
        #expect(page.notice
            == "The conflict is settled. Machines that are off find out when they are back on. \(den)")

        // Removing an admin with the key settles it too.
        page.notice = nil
        _ = record(app)
        #expect(await page.removeAdmin(
            "m-attic", name: "attic", recoveryKey: "PAPER", others: .init(), appState: app) == nil)
        #expect(page.notice == den)
        app.meshRoster.conflict = nil
        #expect(await page.removeAdmin(
            "m-attic", name: "attic", recoveryKey: "PAPER", others: .init(), appState: app) == nil)
        #expect(page.notice == nil)
    }

    /// The daemon leaves the same characters out of its sentence (`store_admin_tests.rs` has this list too).
    @Test func givenANameTheDaemonCleanedOrOneThatEndsAnotherShouldFindJustTheOneItNamed() {
        func found(_ names: [String], told: String) -> [String] {
            var roster = MeshRoster.none
            roster.members = names.map { .init(id: "m-\($0)", kind: "computer", name: $0, admin: false) }
            return roster.stillHere(after: .init(message: "Two admins changed the mesh. \(line(told)) Run it.", recovery: true))
        }
        func line(_ name: String) -> String { Words.text(Words.settleStays, name: name) }
        let hidden = "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}\u{1b}\r\n\u{85}"
        for scalar in hidden.unicodeScalars {
            #expect(found(["at\(scalar)tic"], told: "attic") == [line("attic")], "\(scalar.value)")
        }
        #expect(found(["mini", "old mini"], told: "old mini") == [line("old mini")])
    }

    @Test func givenAnAddedAdminUsesTheKeyShouldSayWhatItCanDoNow() async throws {
        let app = try app(me: "m-studio")
        let page = MachinesPageModel()
        _ = record(app, reply: #"{"type":"mesh_result","mesh":null}"#)
        #expect(await page.becomeAdmin(recoveryKey: "PAPER", others: .init(), use: .more, appState: app) == nil)
        #expect(page.notice
            == "This Mac can now make other machines admins. Machines that are off find out when they are back on.")
    }

    @Test func givenTheAdminStepsRefusalNamesMachinesShouldNameThem() async throws {
        let app = try app()
        _ = record(app, reply: #"""
            {"type":"mesh_policy_result","admin_error":{"code":"FOUNDING_ADMIN_NEEDED","message":"The daemon's words.",
              "detail":{"admins":[{"member_id":"m-studio","founding":true}]}}}
            """#)
        guard case .joined(let line?) = await app.meshApprove(row(), preset: .manage, target: "*computers", admin: true)
        else {
            Issue.record("no line")
            return
        }
        #expect(line.contains("Only studio can."))
    }

    // MARK: - Approving one

    @Test func givenAMachineApprovedAsAnAdminShouldAskForItAndOnlyForAMachine() throws {
        func json(_ request: DaemonRequest) throws -> NSDictionary {
            try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary)
        }
        #expect(try json(.meshApproval(member: "m-x", preset: .manage, to: "*computers", admin: true, anyway: true))
            == ["type": "mesh_approve", "member": "m-x", "admin": true, "anyway": true])
        #expect(try json(.meshApproval(member: "m-x", preset: .manage, to: "*computers", anyway: true))
            == ["type": "mesh_approve", "member": "m-x"])
        #expect(try json(.meshApproval(member: "d-x", preset: .view, to: "m-a", admin: true, anyway: true))
            == ["type": "mesh_approve", "member": "d-x", "preset": "view", "to": "m-a"])
    }

    @Test func givenOneThatJoinedWithoutBecomingAnAdminShouldSaySoOnItsPage() async throws {
        let app = try app()
        let page = MachinesPageModel()
        _ = record(
            app, reply: #"{"type":"mesh_policy_result","admin_error":{"code":"DISK","message":"The disk is full"}}"#)
        #expect(await page.approve(
            row(), preset: .manage, target: "*computers", admin: true, anyway: false, appState: app) == nil)
        #expect(page.selected == "m-new")
        #expect(page.failure
            == "cellar joined, but isn't an admin yet: The disk is full. Try again from its page.")
        #expect(app.meshAdminRefreshesForTesting == 1)
    }

    @Test func givenAnApprovalRefusedShouldNameTheMachineThatHoldsTheJoin() async throws {
        let app = try app()
        let page = MachinesPageModel()
        _ = record(app, reply: Self.error("PEER_UNREACHABLE"))
        #expect(await page.approve(
            row(via: "studio"), preset: .manage, target: "*computers", admin: false, anyway: false, appState: app)
            == .line("Can't reach studio. No route to studio answered. Retry."))
        #expect(page.failure == nil && page.selected == nil, "the dialog says it, and nobody joined")
    }

    // MARK: - Stopping one

    @Test func givenAnAddedAdminShouldAskFirstThenEndItsRole() async throws {
        let app = try app()
        let page = MachinesPageModel()
        let sent = record(app)
        page.confirmStoppingAdmin("m-studio", appState: app)
        let other = try #require(page.confirming)
        #expect(other.title == "Remove studio as an admin?" && other.button == "Remove as Admin")
        #expect(other.message.hasSuffix(" again on this Mac."))
        #expect(sent().isEmpty, "nothing goes before it is confirmed")
        #expect(await other.action() == nil)
        #expect(sent() == [["type": "mesh_stop_admin", "member": "m-studio"]])
        #expect(page.notice == "studio is no longer an admin. It is still in the mesh.")

        app.meshRoster = try roster(me: "m-studio")
        page.confirmStoppingAdmin("m-studio", appState: app)
        let here = try #require(page.confirming)
        #expect(here.title == "Stop this Mac being an admin?" && here.button == "Stop Being an Admin")
        // The recovery key made it one after all: it names the machine.
        _ = record(app, reply: Self.error("RECOVERY_KEY_NEEDED"))
        #expect(await here.action()
            == "That takes the recovery key. studio became an admin with it, so only the key can end that.")
    }

    // MARK: - The recovery key

    @Test func givenTheRecoveryKeyShouldListWhoStaysAndSendWhatWasChosen() async throws {
        let app = try app(me: "m-den")
        let choices = app.meshRoster.adminChoices(removing: nil)
        #expect(choices == [
            .init(id: "m-attic", name: "attic", how: Words.keepFounding),
            .init(id: "m-studio", name: "studio", how: "Added by attic"),
        ])
        var staying = StayingAdmins(admins: choices)
        #expect(staying.others == .init(keep: ["m-attic", "m-studio"], drop: []))
        staying.dropped = ["m-attic"]
        let sent = record(app, reply: #"{"type":"mesh_result","mesh":null}"#)
        #expect(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: staying.others) == nil)
        // The one it removes is neither kept nor dropped, and with no other admin neither is sent.
        app.meshRoster = try roster(me: "m-studio")
        let others = app.meshRoster.adminChoices(removing: "m-attic")
        #expect(others.isEmpty)
        let removal = record(app)
        #expect(await app.meshRemoveAdmin(
            "m-attic", name: "attic", recoveryKey: "PAPER", others: StayingAdmins(admins: others).others) == nil)
        #expect(sent() == [
            ["type": "mesh_recover", "recovery_key": "PAPER", "keep": ["m-studio"], "drop": ["m-attic"]]
        ])
        #expect(removal() == [["type": "mesh_revoke", "member": "m-attic", "recovery_key": "PAPER"]])
    }

    /// In a conflict the key settles, admins only the other side has are asked about too.
    @Test func givenAnAdminOnlyTheOtherSideHasShouldNameItAsThatSideDoes() async throws {
        let app = try app(me: "m-den")
        _ = record(app, reply: Self.error("CONFIRM_ADMINS", detail: #"""
            {"admins":[{"member_id":"m-attic","founding":true},{"member_id":"m-loft","founding":true,"rival_name":"loft"},
             {"member_id":"m-shed","added_by":"m-loft","rival_name":"shed"},
             {"member_id":"m-studio","added_by":"m-loft","rival_name":"old studio"}]}
            """#))
        let refusal = try #require(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: .init()))
        let leaves = " · this Mac doesn't know it: if you untick it, it leaves the mesh"
        #expect(refusal.admins == [
            .init(id: "m-attic", name: "attic", how: Words.keepFounding),
            .init(id: "m-loft", name: "loft", how: Words.keepFounding + leaves),
            .init(id: "m-shed", name: "shed", how: "Added by loft" + leaves),
            // One this roster has keeps the name the person knows.
            .init(id: "m-studio", name: "studio", how: "Added by loft"),
        ])

        // `mesh_status` names them up front, so the dialog can list them at once.
        var status = try #require(
            JSONSerialization.jsonObject(with: Self.status(me: "m-den")) as? [String: Any])
        status["policy_conflict"] = [
            "message": "Two sides.", "recovery": true,
            "admins": [["member_id": "m-loft", "founding": true, "rival_name": "loft"], 7],
        ] as [String: Any]
        let roster = try #require(MeshRoster.decode(JSONSerialization.data(withJSONObject: status)))
        #expect(roster.admins.map(\.memberId) == ["m-attic", "m-studio"], "this side's only")
        #expect(roster.adminChoices(removing: "m-attic").map(\.name) == ["studio", "loft"])
    }

    /// Keeping one that the other side removed is only ever the person's own choice.
    @Test func givenAnAdminTheOtherSideRemovedShouldSaySoAndNotKeepItUnasked() async throws {
        let removed = " was removed on the other side. If you don't keep it, it leaves the mesh."
        var status = try #require(
            JSONSerialization.jsonObject(with: Self.status(me: "m-den")) as? [String: Any])
        status["policy_conflict"] = [
            "message": "Two sides.", "recovery": true,
            "admins": [
                // An admin on this side too: listed once.
                ["member_id": "m-studio", "added_by": "m-attic", "removed_there": true],
                ["member_id": "m-loft", "founding": true, "rival_name": "loft", "removed_there": true],
            ],
        ] as [String: Any]
        let app = try app(me: "m-den")
        app.meshRoster = try #require(MeshRoster.decode(JSONSerialization.data(withJSONObject: status)))
        let choices = app.meshRoster.adminChoices(removing: nil)
        #expect(choices.map(\.id) == ["m-attic", "m-studio", "m-loft"])
        #expect(choices.map(\.warning) == [nil, "studio" + removed, "loft" + removed])
        #expect(choices.map { $0.note(isNew: false) } == [Words.keepFounding, "Added by attic", Words.keepFounding])
        #expect(choices[1].note(isNew: true) == "Added by attic · wasn't in the list before")
        var staying = StayingAdmins(admins: choices)
        #expect(staying.others == .init(keep: ["m-attic"], drop: ["m-studio", "m-loft"]))

        // Asked again: what the person ticked stays; one only now known to be removed is unticked.
        staying.dropped = ["m-studio"]
        _ = record(app, reply: Self.error("CONFIRM_ADMINS", detail: #"""
            {"admins":[{"member_id":"m-attic","founding":true,"removed_there":true},
             {"member_id":"m-studio","added_by":"m-attic","removed_there":true},
             {"member_id":"m-loft","founding":true,"rival_name":"loft","removed_there":true}]}
            """#))
        let refusal = try #require(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: staying.others))
        staying.relist(try #require(refusal.admins))
        #expect(staying.others == .init(keep: ["m-loft"], drop: ["m-attic", "m-studio"]))
    }

    /// The one case where the machine the key is typed on is asked about: it can only be kept, and the
    /// person has to say so before the key is used.
    @Test func givenThisMacWasRemovedOnTheOtherSideShouldAskToKeepItFirst() async throws {
        let app = try app(me: "m-studio")
        #expect(StayingAdmins(admins: app.meshRoster.adminChoices(removing: nil)).canUseKey)
        _ = record(app, reply: Self.error("CONFIRM_ADMINS", detail: #"""
            {"admins":[{"member_id":"m-attic","founding":true},
             {"member_id":"m-studio","added_by":"m-attic","removed_there":true}]}
            """#))
        let refusal = try #require(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: .init(keep: ["m-attic"], drop: [])))
        let now = try #require(refusal.admins)
        #expect(now.map(\.id) == ["m-studio", "m-attic"], "this Mac first")
        #expect(now[0].name == "This Mac" && now[0].note(isNew: true) == "You enter the key here")
        #expect(now[0].warning
            == "This machine was removed on the other side. Keep it, or use the recovery key on another admin.")
        var staying = StayingAdmins(admins: now)
        #expect(staying.asksAboutHere && !staying.canUseKey)
        staying.dropped.remove("m-studio")
        #expect(staying.canUseKey)
        #expect(staying.others == .init(keep: ["m-studio", "m-attic"], drop: []))
        // Asked again: what was ticked stays so.
        staying.relist(now)
        #expect(staying.canUseKey)

        // `mesh_status` says it up front, and removing an admin with the key asks too.
        var status = try #require(
            JSONSerialization.jsonObject(with: Self.status(me: "m-studio")) as? [String: Any])
        status["policy_conflict"] = [
            "message": "Two sides.", "recovery": true,
            "admins": [["member_id": "m-studio", "added_by": "m-attic", "removed_there": true]],
        ] as [String: Any]
        let roster = try #require(MeshRoster.decode(JSONSerialization.data(withJSONObject: status)))
        #expect(roster.adminChoices(removing: "m-attic").map(\.id) == ["m-studio"])
        #expect(!StayingAdmins(admins: roster.adminChoices(removing: "m-attic")).canUseKey)
    }

    @Test func givenTheAdminsChangedMeanwhileShouldListThemAgainAndMarkTheNewOne() async throws {
        let app = try app(me: "m-den")
        var staying = StayingAdmins(admins: [.init(id: "m-attic", name: "attic", how: Words.keepFounding)])
        staying.dropped = ["m-attic"]
        _ = record(app, reply: Self.error("CONFIRM_ADMINS", detail: #"""
            {"admins":[{"member_id":"m-attic","founding":true},{"member_id":"m-studio","added_by":"m-attic"},
             {"member_id":"m-den","founding":true}]}
            """#))
        let refusal = try #require(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: staying.others))
        #expect(refusal.line == "The admins have changed. Check who stays an admin, then try again.")
        staying.relist(try #require(refusal.admins))
        #expect(staying.admins.map(\.name) == ["attic", "studio"], "never this Mac")
        #expect(staying.added == ["m-studio"])
        #expect(staying.others == .init(keep: ["m-studio"], drop: ["m-attic"]), "what was unticked stays so")

        // Any other refusal keeps the list as it is.
        _ = record(app, reply: Self.error("RECOVERY_KEY_INVALID"))
        #expect(await app.meshBecomeAdmin(recoveryKey: "x", others: staying.others)?.admins == nil)
    }
}
#endif

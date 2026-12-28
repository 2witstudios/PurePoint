import Foundation
import Testing

#if os(macOS)
import AppKit
#endif

@testable import PurePoint

// Settings › Machines & devices through AppState (V5): what it lists, and what its actions send the
// local daemon. Its words are the shared fixture's (MachinesPageFixtureTests).

private struct MachinesTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

#if os(macOS)
@Suite(.serialized)
@MainActor
struct MachinesPageTests {
    private static let phone = "d-phone0000000000"

    private func app(admin: Bool = true) -> AppState {
        let app = AppState(service: MachinesTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        app.meshRoster = MeshRoster(
            thisMember: "m-me",
            members: [
                .init(id: "m-studio", kind: "computer", name: "studio", admin: false),
                .init(id: "m-me", kind: "computer", name: "zeta", admin: admin),
                .init(id: Self.phone, kind: "device", name: "phone", admin: false),
                .init(id: "m-attic", kind: "computer", name: "attic", admin: false),
                .init(id: "m-old", kind: "computer", name: "old", admin: false),
            ],
            revoked: ["m-old"])
        return app
    }

    /// Answers every request with `reply`, keeping what was sent as JSON.
    private func record(_ app: AppState, reply: String = #"{"type":"ok"}"#) -> () -> [NSDictionary] {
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

    @Test func givenAnUpdateShouldAskThisMacsDaemonAndKeepWhatItSaid() async {
        let app = app()
        let sent = record(app, reply: #"{"type":"error","code":"X","message":"It has no app to update."}"#)
        await app.machineUpdates.start("m-studio")
        #expect(sent() == [["type": "mesh_update", "member": "m-studio"]])
        #expect(app.machineUpdates.shown("m-studio", name: "studio")?.text == "Couldn't update. It has no app to update.")
        app.meshAdminSendForTesting = { _ in nil }
        await app.machineUpdates.start("m-studio")
        #expect(app.machineUpdates.shown("m-studio", name: "studio")?.text
            == "Couldn't update. " + MachinesPage.Words.daemonSilent)
    }

    /// A daemon that keeps the grants it signs, and the roster the app reads from it.
    @MainActor private final class GrantDaemon {
        var grants: [MeshGrants.Grant]
        var sent: [String] = []
        /// What a mesh made with v0.17 becomes at its first signature.
        var upgrade: ((MeshGrants.Grant) -> MeshGrants.Grant)?
        var refuseUngrant: String?
        /// Refuses new grants on this machine.
        var refuseGrantOn: String?
        var answersStatus: () -> Bool = { true }

        init(_ grants: [MeshGrants.Grant]) { self.grants = grants }

        func reply(_ request: DaemonRequest) -> String {
            switch request {
            case .meshGrant(let grant):
                sent.append("grant")
                if grant.to == refuseGrantOn { return #"{"type":"error","code":"MESH","message":"The disk is full."}"# }
                sign()
                grants.append(grant)
            case .meshUngrant(let ungrant):
                sent.append("ungrant")
                if let refuseUngrant { return refuseUngrant }
                guard let at = grants.firstIndex(of: ungrant.exact) else {
                    return #"{"type":"error","code":"MESH_GRANT_NOT_FOUND","message":"no such grant"}"#
                }
                grants.remove(at: at)
                sign()
            default: sent.append("other")
            }
            return #"{"type":"ok"}"#
        }

        private func sign() {
            if let upgrade { grants = grants.map(upgrade) }
            upgrade = nil
        }
    }

    private func follow(_ app: AppState, _ daemon: GrantDaemon) {
        app.meshRoster.grants = daemon.grants
        app.meshAdminSendForTesting = { Data(daemon.reply($0).utf8) }
        app.meshAdminRefreshForTesting = { [weak app] in
            guard daemon.answersStatus() else { return false }
            app?.meshRoster.grants = daemon.grants
            return true
        }
    }

    private static func grant(_ preset: MeshGrants.Preset, to: String = "*computers", extra: [String] = [])
        -> MeshGrants.Grant
    { .init(from: phone, to: to, ops: preset.ops + extra) }

    // MARK: - What it lists

    @Test func givenAMeshShouldListThisMacThenMachinesByNameThenPhones() {
        let app = app()
        app.meshRoster.hub = .init(memberId: "m-me", isHub: true, linked: false)
        app.meshEntries = ["m-studio": .init(memberId: "m-studio", state: "ok", route: "direct", rttMs: 10, since: 1)]
        let machines = app.machineItems()
        // One removed from the mesh is not listed.
        #expect(machines.map(\.name) == ["zeta", "attic", "studio"])
        #expect(machines.map(\.isThis) == [true, false, false])
        #expect(machines.map(\.line) == ["This Mac · hub", "Checking…", "Connected · 10 ms"])
        #expect(app.deviceItems().map(\.line) == ["No access"])
    }

    @Test func givenAPhoneWithASessionHereShouldSayItIsActive() {
        let app = app()
        app.meshRoster.grants = [.init(from: Self.phone, to: "*computers", ops: MeshGrants.Preset.control.ops)]
        app.meshDeviceSessions = [
            .init(session: "s-1", memberId: Self.phone, since: 1, address: "10.0.0.2:4000", viaHub: false)
        ]
        #expect(app.deviceItems().map(\.line) == ["Can control · active now"])
    }

    @Test func givenAWaitingJoinOrAPolicyConflictShouldAskForAttention() {
        let app = app()
        #expect(!app.machinesNeedAttention)
        app.meshPendingDevices = [.init(memberId: "d-new", name: "iPad", at: 1, expiresAt: 2, via: "m-me")]
        #expect(app.machinesNeedAttention)
        #expect(app.pendingJoins.map(\.name) == ["iPad"])
        app.meshPendingDevices = []
        app.meshRoster.conflict = .init(message: "m", recovery: false)
        #expect(app.machinesNeedAttention)
    }

    @Test func givenAMeshResultShouldReadItsAddressesHubAndConflict() throws {
        let roster = try #require(MeshRoster.decode(Data(#"""
            {"type":"mesh_result","mesh":{"mesh_id":"x","name":"home","member_id":"m-me","admin":true,
              "policy_version":3,"cert_expires_at":9,"root_fingerprint":"f"},
             "policy":{"members":[]},"listening":["100.64.0.2:47950"],
             "hub":{"member_id":"m-studio","is_hub":false,"linked":true},
             "policy_conflict":{"signer":"m-studio","version":3,"recovery":true,"message":"Two policies."}}
            """#.utf8)))
        #expect(roster.meshName == "home")
        #expect(roster.listening == ["100.64.0.2:47950"])
        #expect(roster.hub == .init(memberId: "m-studio", isHub: false, linked: true))
        #expect(roster.conflict == .init(message: "Two policies.", recovery: true))
    }

    @Test func settingsShouldNameThePageAndOpenAtIt() {
        #expect(SettingsSection.devices.title == "Machines & devices")
        var pages = ["General", "Machines & devices", "Agents", "Commit checks", "Hotkeys", "Display", "About"]
        #if os(macOS)
        // The daemon tells it only to its own computer.
        pages.insert("Computer use", at: 3)
        #endif
        #expect(SettingsSection.allCases.map(\.title) == pages)
        let app = app()
        app.openSettings(.devices)
        #expect(app.showSettings && app.settingsSection == .devices)
    }

    // MARK: - What it sends

    @Test func givenAnotherLevelShouldSignTheNewGrantThenRemoveTheOldAndReadTheRosterAgain() async {
        let app = app()
        let daemon = GrantDaemon([Self.grant(.manage)])
        follow(app, daemon)
        #expect(await app.meshSetAccess(Self.phone, ops: MeshGrants.Preset.view.ops, targets: ["*computers"]) == nil)
        #expect(daemon.sent == ["grant", "ungrant"])
        #expect(daemon.grants == [Self.grant(.view)])
        #expect(app.meshAdminRefreshesForTesting == 2)
    }

    @Test func givenAMeshMadeWithV017ShouldRemoveTheOldGrantAsTheFirstSignatureRewroteIt() async {
        let app = app()
        let old = Self.grant(.manage, extra: ["point_guard"])
        let daemon = GrantDaemon([old])
        daemon.upgrade = { $0 == old ? Self.grant(.manage) : $0 }
        follow(app, daemon)
        #expect(await app.meshSetAccess(Self.phone, ops: MeshGrants.Preset.view.ops, targets: ["*computers"]) == nil)
        #expect(daemon.grants == [Self.grant(.view)], "Full access must not stay in force")
    }

    @Test func givenAMeshMadeWithV017TakingAwayTwoGrantsShouldAskAgainForTheRewrittenOne() async {
        let app = app()
        let old = ["m-studio", "m-attic"].map { Self.grant(.manage, to: $0, extra: ["point_guard"]) }
        let daemon = GrantDaemon(old)
        daemon.upgrade = { Self.grant(.manage, to: $0.to) }
        follow(app, daemon)
        #expect(await app.meshSetAccess(Self.phone, ops: [], targets: []) == nil)
        #expect(daemon.grants.isEmpty)
        #expect(daemon.sent == ["ungrant", "ungrant", "ungrant"])
    }

    @Test func givenTwoEqualOldGrantsShouldRemoveBoth() async {
        let app = app()
        let daemon = GrantDaemon([Self.grant(.manage), Self.grant(.manage)])
        follow(app, daemon)
        #expect(await app.meshSetAccess(Self.phone, ops: MeshGrants.Preset.view.ops, targets: ["*computers"]) == nil)
        #expect(daemon.grants == [Self.grant(.view)], "the daemon removes one equal grant at a time")
        #expect(daemon.sent == ["grant", "ungrant", "ungrant"])
    }

    @Test func givenTheOldGrantNotRemovedShouldSayWhichAccessIsStillInForce() async {
        let app = app()
        let view = MeshGrants.Preset.view.ops
        let refused = GrantDaemon([Self.grant(.manage)])
        refused.refuseUngrant = #"{"type":"error","code":"MESH","message":"The disk is full."}"#
        follow(app, refused)
        #expect(await app.meshSetAccess(Self.phone, ops: view, targets: ["*computers"])
            == "phone still has Full access on every machine. The disk is full.")

        // Never found though the roster lists it: it says so, and doesn't ask for ever.
        let lost = GrantDaemon([Self.grant(.manage, to: "m-studio")])
        lost.refuseUngrant = #"{"type":"error","code":"MESH_GRANT_NOT_FOUND","message":"no such grant"}"#
        follow(app, lost)
        #expect(await app.meshSetAccess(Self.phone, ops: view, targets: ["m-studio"])
            == "phone still has Full access on studio. The old access could not be removed.")
        #expect(lost.sent == ["grant", "ungrant"])

        // The roster can't be read after the new grant: the old one was never asked for.
        let silent = GrantDaemon([Self.grant(.manage)])
        silent.answersStatus = { false }
        follow(app, silent)
        #expect(await app.meshSetAccess(Self.phone, ops: view, targets: ["*computers"])
            == "phone still has Full access on every machine. This machine's PurePoint daemon didn't answer.")
        #expect(silent.sent == ["grant"])

        // Nor after the removal: it can't be sure.
        let half = GrantDaemon([Self.grant(.manage)])
        half.answersStatus = { !half.sent.contains("ungrant") }
        follow(app, half)
        #expect(await app.meshSetAccess(Self.phone, ops: view, targets: ["*computers"])
            == "phone may still have Full access on every machine. This machine's PurePoint daemon didn't answer.")
    }

    @Test func givenTheNewGrantRefusedShouldTakeNothingAwayAndSayWhy() async {
        let app = app()
        app.meshRoster.grants = [.init(from: Self.phone, to: "*computers", ops: MeshGrants.Preset.manage.ops)]
        let sent = record(app, reply: #"{"type":"error","code":"NOT_ADMIN","message":"Not an admin."}"#)
        #expect(await app.meshSetAccess(Self.phone, ops: MeshGrants.Preset.view.ops, targets: ["*computers"])
            == "phone still has Full access on every machine. Not an admin.")
        #expect(sent().map { $0["type"] as? String } == ["mesh_grant"])
    }

    @Test func givenOnlySomeNewGrantsSignedShouldSayWhereItHasAccessNow() async {
        let app = app()
        let daemon = GrantDaemon([])
        daemon.refuseGrantOn = "m-attic"
        follow(app, daemon)
        #expect(await app.meshSetAccess(Self.phone, ops: MeshGrants.Preset.view.ops, targets: ["m-studio", "m-attic"])
            == "phone still has View access on studio. The disk is full.")
    }

    @Test func givenAnOldGrantAlreadyGoneShouldCountAsRemoved() async {
        let app = app()
        let daemon = GrantDaemon([])
        follow(app, daemon)
        app.meshRoster.grants = [Self.grant(.view, to: "m-studio")]
        #expect(await app.meshSetAccess(Self.phone, ops: [], targets: ["m-studio"]) == nil)
        #expect(daemon.sent == ["ungrant"])
    }

    @Test func givenAMadeMeshShouldKeepSettingsOpenUntilItsRecoveryKeyIsSaved() async {
        let app = app()
        let sent = record(app, reply: #"{"type":"mesh_result","mesh":null,"recovery_key":"PAPER"}"#)
        // Settings was left while the mesh was being made: it opens again to show the key.
        #expect(await app.meshCreate() == nil)
        #expect(sent() == [["type": "mesh_create"]])
        #expect(app.unsavedRecoveryKey == "PAPER")
        #expect(app.showSettings && app.settingsSection == .devices)
        #expect(app.machinesNeedAttention)
        app.closeSettings()
        #expect(app.showSettings, "nothing else can close it while the key isn't saved")
        app.unsavedRecoveryKey = nil
        app.closeSettings()
        #expect(!app.showSettings)
    }

    @Test func givenAMeshThatCouldNotBeMadeShouldSayWhyAndHoldNothing() async {
        let app = app()
        _ = record(app, reply: #"{"type":"error","code":"MESH","message":"already in a mesh"}"#)
        #expect(await app.meshCreate() == "already in a mesh")
        #expect(app.unsavedRecoveryKey == nil && !app.showSettings)
    }

    @Test func givenAnUnsavedRecoveryKeyShouldComeBeforeAnyOtherStepOfAdding() {
        #expect(MachinesPage.addStep(unsavedKey: nil, inMesh: false) == .create)
        #expect(MachinesPage.addStep(unsavedKey: "PAPER", inMesh: false) == .saveKey("PAPER"))
        #expect(MachinesPage.addStep(unsavedKey: "PAPER", inMesh: true) == .saveKey("PAPER"))
        #expect(MachinesPage.addStep(unsavedKey: nil, inMesh: true) == .invite)
    }

    @Test func givenARecoveryKeyThatArrivesWhileADialogIsOpenShouldShowItOnceThatCloses() {
        let page = MachinesPageModel()
        page.showUnsaved(nil)
        #expect(page.sheet == nil)
        page.sheet = .join
        page.showUnsaved("PAPER")
        #expect(page.sheet?.id == MachinesSheet.join.id)
        page.sheet = nil
        page.showUnsaved("PAPER")
        #expect(page.sheet?.id == MachinesSheet.saveRecoveryKey.id)
    }

    @Test func givenAnUnsavedRecoveryKeyQuittingShouldAskFirst() {
        let app = app()
        let delegate = PurePointApplicationDelegate()
        delegate.appState = app
        var asked = 0
        var quit = false
        delegate.confirmLosingRecoveryKey = { asked += 1; return quit }
        var said = 0
        delegate.saysItQuits = { said += 1 }
        #expect(delegate.applicationShouldTerminate(NSApplication.shared) == .terminateNow)
        #expect(asked == 0)
        app.unsavedRecoveryKey = "PAPER"
        #expect(delegate.applicationShouldTerminate(NSApplication.shared) == .terminateCancel)
        #expect(said == 1)
        quit = true
        #expect(delegate.applicationShouldTerminate(NSApplication.shared) == .terminateNow)
        #expect(asked == 2 && said == 2)
    }

    @Test func givenAJoinAlreadyWaitingShouldOnlyAnswerTheOneANewCodeBrought() {
        func row(_ id: String) -> MeshDeviceJoin.Row {
            .init(memberId: id, name: id, fingerprint: "f", via: nil, at: 1, returningAdmin: false)
        }
        let waiting = [row("m-first"), row("d-phone")]
        #expect(MeshDeviceJoin.arrived(waiting, machine: true, earlier: ["m-first", "d-phone"]) == nil)
        #expect(MeshDeviceJoin.arrived(waiting, machine: true, earlier: []) == row("m-first"))
        let more = waiting + [row("d-tablet"), row("m-second")]
        #expect(MeshDeviceJoin.arrived(more, machine: true, earlier: ["m-first", "d-phone"]) == row("m-second"))
        #expect(MeshDeviceJoin.arrived(more, machine: false, earlier: ["m-first", "d-phone"]) == row("d-tablet"))
    }

    // MARK: - What it offers

    private func row(_ state: MeshDeviceCatalog.State?) -> MeshDeviceCatalog.ComputerRow {
        MeshDeviceCatalog.ComputerRow(
            id: "m-b", memberId: "m-b", name: "studio", source: .mesh, admin: false, certNotAfter: nil, state: state)
    }

    @Test func givenAnAdminShouldOfferWakeOnlyForAMachineThatDoesNotAnswer() {
        func offered(_ state: MeshDeviceCatalog.State?) -> Set<MachinesPage.Action> {
            MachinesPage.actions(row(state), isAdmin: true) { _ in false }
        }
        for state in [MeshDeviceCatalog.State.unreachable, .timeout] {
            #expect(offered(state) == [.rename, .remove, .wake])
        }
        #expect(offered(.ok) == [.rename, .remove, .restart, .update])
        // It answered and refused: it is on, and takes no request.
        for state in [MeshDeviceCatalog.State.version, .identity, .expired, .revoked] {
            #expect(offered(state) == [.rename, .remove], "\(state)")
            #expect(MachinesPage.help(row(state))?.steps.isEmpty == false, "\(state) says what to do")
        }
    }

    @Test func givenAMemberThatIsNoAdminShouldOfferOnlyWhatItsGrantsAllow() {
        #expect(MachinesPage.actions(row(.ok), isAdmin: false) { _ in false }.isEmpty)
        #expect(MachinesPage.actions(row(.ok), isAdmin: false) { $0 == "daemon_update" } == [.update])
        #expect(MachinesPage.actions(row(.unreachable), isAdmin: false) { _ in true } == [.wake])
    }

    @Test func givenAJoinCodeRefusedShouldSayWhyInTheDaemonsWords() async {
        let app = app()
        let sent = record(app, reply: #"{"type":"error","code":"JOIN_EXPIRED","message":"This code has expired."}"#)
        #expect(await app.meshJoin(code: "abc") == "This code has expired.")
        #expect(sent() == [["type": "mesh_join", "code": "abc"]])
    }

    @Test func givenAnAdminOrAFormerOneLeavingShouldGiveUpTheRoot() async {
        // A former admin still holds the root, though the roster no longer says it is one.
        for admin in [true, false] {
            let app = app(admin: admin)
            let sent = record(app)
            #expect(await app.meshLeave() == nil)
            #expect(sent() == [["type": "mesh_leave", "forget_root": true]])
        }
    }

    @Test func givenAJoinStoppedShouldNotGiveUpARoot() async {
        let app = app(admin: false)
        let sent = record(app)
        #expect(await app.meshStopJoining() == nil)
        #expect(sent() == [["type": "mesh_leave", "forget_root": false]])
    }

    @Test func givenTheMeshAdministrationShouldSendWhatTheDaemonReads() async {
        let app = app()
        let sent = record(app, reply: #"{"type":"mesh_result","mesh":null}"#)
        #expect(await app.meshSetHub(true) == nil)
        #expect(await app.meshSetHub(false) == nil)
        #expect(await app.meshBecomeAdmin(recoveryKey: "PAPER", others: .init()) == nil)
        // Signing again is this Mac renamed to the name it has.
        #expect(await app.meshSignAgain() == nil)
        #expect(sent() == [
            ["type": "mesh_hub_set", "member": "m-me"],
            ["type": "mesh_hub_set"],
            ["type": "mesh_recover", "recovery_key": "PAPER"],
            ["type": "mesh_rename", "member": "m-me", "name": "zeta"],
        ])
        #expect(app.meshAdminRefreshesForTesting == 4)
    }

    @Test func givenTheRecoveryKeyShouldSayWhyItWasRefusedThenThatThisMacIsAnAdmin() async {
        let app = app(admin: false)
        let page = MachinesPageModel()
        app.meshAdminSendForTesting = { _ in
            Data(#"{"type":"error","code":"RECOVERY_KEY_OTHER_MESH","message":"no"}"#.utf8)
        }
        let refusal = await page.becomeAdmin(recoveryKey: "PAPER", others: .init(), use: .become, appState: app)
        #expect(refusal?.line.hasPrefix("That is another mesh's recovery key.") == true)
        #expect(page.notice == nil && page.failure == nil)

        app.meshAdminSendForTesting = { _ in Data(#"{"type":"mesh_result","mesh":null}"#.utf8) }
        #expect(await page.becomeAdmin(recoveryKey: "PAPER", others: .init(), use: .become, appState: app) == nil)
        #expect(page.notice?.hasPrefix(MachinesPage.thisMachine + " is now an admin.") == true)
        page.select("m-studio")
        #expect(page.notice == nil)
    }

    @Test func givenAnActionRunningShouldStartNoOtherAndKeepWhyOneFailed() async {
        let page = MachinesPageModel()
        var runs = 0
        let (gate, open) = AsyncStream<Void>.makeStream()
        page.run {
            runs += 1
            for await _ in gate { break }
            return "Not an admin."
        }
        page.run { runs += 1; return nil }
        #expect(page.working)
        open.yield()
        while page.working { await Task.yield() }
        #expect(runs == 1)
        #expect(page.failure == "Not an admin.")
        page.select("m-studio")
        #expect(page.failure == nil)
    }

    @Test func givenACustomAccessAnotherLevelShouldAskBeforeReplacingIt() async throws {
        let app = app()
        let page = MachinesPageModel()
        let daemon = GrantDaemon([.init(from: Self.phone, to: "m-studio", ops: ["status", "attach"])])
        follow(app, daemon)
        let custom = try #require(app.deviceItems().first)
        #expect(custom.access.level == .custom)
        page.choose(.view, for: custom, appState: app)
        #expect(page.confirming?.isDestructive == true)
        #expect(!page.working && daemon.sent.isEmpty)
        #expect(await page.confirming?.action() == nil)
        #expect(daemon.sent == ["grant", "ungrant"])

        // One level for another can be put back with a click, so it doesn't ask.
        page.confirming = nil
        page.choose(.control, for: try #require(app.deviceItems().first), appState: app)
        #expect(page.confirming == nil && page.working)
        while page.working { await Task.yield() }
        #expect(daemon.grants == [Self.grant(.control, to: "m-studio")])
    }

    @Test func givenAnAdminToRemoveShouldAskFirstThenForTheRecoveryKey() async {
        let app = app()
        let page = MachinesPageModel()
        let sent = record(app, reply: #"{"type":"error","code":"RECOVERY_KEY_NEEDED","message":"m"}"#)
        page.confirmRemoval(of: "m-studio", name: "studio", appState: app)
        #expect(page.confirming?.isDestructive == true)
        #expect(sent().isEmpty, "nothing goes before it is confirmed")
        #expect(await page.confirming?.action() == nil)
        #expect(sent().count == 1)
        #expect(page.sheet?.id == "remove-m-studio")
    }

    // MARK: - The sidebar's machine menus

    @Test func givenAnAdminMachineRemovedFromTheSidebarShouldAskForTheRecoveryKey() async throws {
        let app = app()
        let page = app.sidebarMachines
        let sent = record(app, reply: #"{"type":"error","code":"RECOVERY_KEY_NEEDED","message":"m"}"#)
        page.confirmRemoval(of: "m-studio", name: "studio", appState: app)
        #expect(sent().isEmpty, "nothing goes before it is confirmed")
        page.run(try #require(page.confirming).action)
        while page.working { await Task.yield() }
        #expect(sent().map { $0["type"] as? String } == ["mesh_revoke"])
        #expect(page.sheet?.id == "remove-m-studio")
        #expect(app.toast == nil, "being asked for the key is no failure")
    }

    @Test func givenARemovalFromTheSidebarThatFailedShouldSayWhyInTheToast() async throws {
        let app = app()
        let page = app.sidebarMachines
        _ = record(app, reply: #"{"type":"error","code":"MESH","message":"The disk is full."}"#)
        page.confirmRemoval(of: "m-studio", name: "studio", appState: app)
        page.run(try #require(page.confirming).action)
        while page.working { await Task.yield() }
        #expect(app.toast?.text == "The disk is full.")
        #expect(page.sheet == nil && page.failure == nil)
    }

    @Test func givenAMachineRemovedShouldKnowWhichSelectionsWentWithIt() {
        let app = app()
        let studio = MachineState(
            machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        let checkout = ProjectKey(machineId: studio.machine.id, root: "/srv/pp").id
        let onStudio: [SidebarSelection] = [
            .environment(studio.machine.id), .project(checkout), .projectGroup("p-pp", checkout: checkout),
            .worktree("wt-1", projectId: checkout),
        ]
        app.machines = [studio]
        #expect(onStudio.allSatisfy { !app.isOnRemovedMachine($0) })
        app.machines = []
        #expect(onStudio.allSatisfy { app.isOnRemovedMachine($0) })
        // This machine's own rows stay.
        #expect(!app.isOnRemovedMachine(.environment(nil)))
        #expect(!app.isOnRemovedMachine(.project("/Users/me/pp")))
    }

    // MARK: - Closing Settings

    @Test func givenAnOpenSettingsShortcutsShouldCloseItAndNothingBehindIt() {
        let app = app()
        #expect(!app.coverTakes(.closeAgent), "with Settings closed, Close Tab is the workspace's")
        app.openSettings()
        #expect(app.coverTakes(.closeAgent))
        #expect(!app.showSettings)
        for focus in [HotkeyAction.focusSidebar, .focusContent] {
            app.openSettings()
            #expect(!app.coverTakes(focus), "Settings closes and the focus moves")
            #expect(!app.showSettings)
        }
    }

    @Test func givenAnUnsavedRecoveryKeyNoShortcutShouldCloseSettings() {
        let app = app()
        app.openSettings()
        app.unsavedRecoveryKey = "PAPER"
        for action in [HotkeyAction.closeAgent, .focusSidebar, .focusContent] {
            #expect(app.coverTakes(action), "\(action) goes no further")
            #expect(app.showSettings, "\(action)")
        }
    }
}
#endif

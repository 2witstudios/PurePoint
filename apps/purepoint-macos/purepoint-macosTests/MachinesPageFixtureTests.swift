import Foundation
import Testing

@testable import PurePoint

// What Settings › Machines & devices says (V5), against the table Windows reads too
// (docs/reference/fixtures/machines-page/page.json).
struct MachinesPageFixtureTests {
    private struct Fixture: Decodable {
        struct Machine: Decodable {
            struct Row: Decodable {
                let state: String?
                let route: String?
                let rttMs: Int?
                let lastSeen: Int64?
                let needsUpdate: Bool?
            }
            struct Expect: Decodable { let line: String; let tone: String }
            let name: String
            let row: Row
            /// The daemon's `added_admins`.
            let addedAdmins: Bool?
            let disconnected: Bool
            let expect: Expect
        }
        struct Grant: Decodable {
            let from: String
            let to: String
            let preset: String?
            let ops: [String]?
            let projects: [String]?
            let expires_at: Int64?

            var grant: MeshGrants.Grant {
                MeshGrants.Grant(
                    from: from, to: to, ops: preset.flatMap(MeshGrants.Preset.init)?.ops ?? ops ?? [],
                    projects: projects, expiresAt: expires_at)
            }
        }
        struct Device: Decodable {
            struct Expect: Decodable {
                let level: String
                let targets: [String]
                let line: String
                let keeps: [String]?
            }
            let name: String
            let member: String?
            let grants: [Grant]
            let active: Bool
            let expect: Expect
        }
        struct Capability: Decodable { let text: String; let allowed: Bool }
        struct Change: Decodable {
            struct Expect: Decodable { let add: [String]; let remove: [Int] }
            let name: String
            let grants: [Grant]
            let preset: String?
            let targets: [String]
            let expect: Expect
        }
        struct Version: Decodable { let version: String?; let mine: String; let older: Bool }
        struct NotAllowed: Decodable { let version: String?; let mine: String; let allowed: Bool?; let shown: Bool }
        struct Network: Decodable { let address: String; let network: String }
        struct JoinCode: Decodable { let pasted: String; let code: String }

        let now: TimeInterval
        let machines: [Machine]
        let devices: [Device]
        let capabilities: [String: [Capability]]
        let changes: [Change]
        let versions: [Version]
        let updateNotAllowed: [NotAllowed]
        let networks: [Network]
        let joinCodes: [JoinCode]
        let words: [String: String]
    }

    private static let url = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().appendingPathComponent("docs/reference/fixtures/machines-page/page.json")

    private func fixture() throws -> Fixture {
        try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: Self.url))
    }

    @Test func givenAMachineShouldSayHowItIsInAFewWordsLikeWindows() throws {
        let fixture = try fixture()
        #expect(!fixture.machines.isEmpty)
        for test in fixture.machines {
            let state = test.row.state.flatMap(MeshDeviceCatalog.State.init)
            #expect((state == nil) == (test.row.state == nil), "\(test.name)")
            let row = MeshDeviceCatalog.ComputerRow(
                id: "m-b", memberId: "m-b", name: "studio", source: .mesh, admin: false, certNotAfter: nil, state: state,
                route: test.row.route.flatMap(MeshDeviceCatalog.Route.init), rttMs: test.row.rttMs,
                lastSeen: test.row.lastSeen, needsUpdate: test.row.needsUpdate == true,
                missesChanges: test.row.needsUpdate == true && test.addedAdmins == true)
            let line = MachinesPage.line(
                row, disconnected: test.disconnected, now: Date(timeIntervalSince1970: fixture.now))
            #expect(line == test.expect.line.replacingOccurrences(of: "<this>", with: MachinesPage.thisMachine), "\(test.name)")
            #expect(
                MachinesPage.status(row, disconnected: test.disconnected).tone.rawValue == test.expect.tone,
                "\(test.name)")
        }
    }

    /// Its page has a notice for the changes it misses; whatever else is wrong with it stays its status.
    @Test func givenAMachineThatMissesChangesShouldHaveTheStatusOnItsPageItHasWithoutThem() {
        for state in ["ok", "not_listed", "not_granted", "version", "unreachable", "revoked"] {
            for disconnected in [false, true] {
                var row = MeshDeviceCatalog.ComputerRow(
                    id: "m-b", memberId: "m-b", name: "studio", source: .mesh, admin: false, certNotAfter: nil,
                    state: MeshDeviceCatalog.State(rawValue: state), needsUpdate: true, missesChanges: true)
                let item = MachineItem(
                    id: row.id, name: row.name, isThis: false, status: MachinesPage.status(row, disconnected: disconnected),
                    line: "", row: row)
                row.missesChanges = false
                #expect(row.state != nil)
                #expect(item.pageStatus == MachinesPage.status(row, disconnected: disconnected), "\(state) \(disconnected)")
            }
        }
    }

    @Test func givenAPhonesGrantsShouldSayWhatItMayDoLikeWindows() throws {
        let fixture = try fixture()
        #expect(!fixture.devices.isEmpty)
        for test in fixture.devices {
            let access = MachinesPage.access(
                test.grants.map(\.grant), member: test.member ?? "d-phone", now: Date(timeIntervalSince1970: fixture.now))
            let level = switch access.level {
            case .none: "none"
            case .preset(let preset): preset.rawValue
            case .custom: "custom"
            }
            #expect(level == test.expect.level, "\(test.name)")
            #expect(access.targets == test.expect.targets, "\(test.name)")
            #expect(access.ops.isSuperset(of: test.expect.keeps ?? []), "\(test.name)")
            #expect(MachinesPage.line(access, active: test.active) == test.expect.line, "\(test.name)")
        }
    }

    @Test func givenAMachineThatIsNoAdminShouldSayWhatItHasAndWhatAnAdminCanDoBesides() {
        func note(_ preset: MeshGrants.Preset, isAdmin: Bool = false) -> String {
            let grants = [MeshGrants.Grant(from: "*computers", to: "*computers", ops: preset.ops)]
            return MachinesPage.adminsNote(
                isAdmin: isAdmin, access: MachinesPage.access(grants, member: "m-this", now: Date()))
        }
        #expect(note(.manage).hasPrefix(MachinesPage.thisMachine + " already has full access."))
        #expect(note(.control) == MachinesPage.Words.adminsText)
        #expect(note(.manage, isAdmin: true) == MachinesPage.Words.adminsText)
    }

    @Test func givenEachPresetShouldListWhatItAllowsLikeWindows() throws {
        let capabilities = try fixture().capabilities
        #expect(capabilities.count == MeshGrants.Preset.allCases.count)
        for preset in MeshGrants.Preset.allCases {
            let expected = capabilities[preset.rawValue]?.map {
                MachinesPage.Capability(text: $0.text, allowed: $0.allowed)
            }
            #expect(MachinesPage.capabilities(Set(preset.ops)) == expected, "\(preset)")
        }
    }

    @Test func givenFullAccessWithoutMachineHomeShouldNotAllowATerminalAnywhere() {
        let without = Set(MeshGrants.Preset.manage.ops).subtracting(["machine_home"])
        let denied = MachinesPage.capabilities(without).filter { !$0.allowed }.map(\.text)
        #expect(denied == ["Open a terminal anywhere on the machine"])
    }

    @Test func givenAnAccessChangeShouldSignTheNewGrantsBeforeRemovingTheOldLikeWindows() throws {
        for test in try fixture().changes {
            let grants = test.grants.map(\.grant)
            let ops = test.preset.flatMap(MeshGrants.Preset.init)?.ops ?? []
            let expected: [MachinesPage.AccessChange] =
                test.expect.add.map { .add(MeshGrants.Grant(from: "d-phone", to: $0, ops: ops)) }
                + test.expect.remove.map {
                    .remove(MeshGrants.Ungrant(from: "d-phone", to: grants[$0].to, exact: grants[$0]))
                }
            #expect(
                MachinesPage.changes(grants, member: "d-phone", ops: ops, targets: test.targets) == expected,
                "\(test.name)")
        }
    }

    @Test func givenThePagesOtherWordsShouldSayThemLikeWindows() throws {
        typealias Words = MachinesPage.Words
        // Every row: one that is new in the table fails here until the app has it.
        let mine: [String: String] = [
            "hubMakeOpen": Words.hubMakeOpen,
            "hubMakeTitle": Words.hubMakeTitle,
            "hubMakeText": Words.hubMakeText,
            "hubMakeReplaces": Words.hubMakeReplaces,
            "hubMakeConfirm": Words.hubMakeConfirm,
            "hubStopOpen": Words.hubStopOpen,
            "hubStopTitle": Words.hubStopTitle,
            "hubStopText": Words.hubStopText,
            "hubStopConfirm": Words.hubStopConfirm,
            "adminConfirm": Words.adminConfirm,
            "adminText": Words.adminText,
            "adminDone": Words.adminDone,
            "adminConfirmAdded": Words.adminConfirmAdded,
            "adminTextAdded": Words.adminTextAdded,
            "adminDoneAdded": Words.adminDoneAdded,
            "role": Words.role,
            "roleAdded": Words.roleAdded,
            "roleFounding": Words.roleFounding,
            "roleNone": Words.roleNone,
            "letInShort": Words.letInShort,
            "letInAgent": Words.letInAgent,
            "letInSomeAgent": Words.letInSomeAgent,
            "letInMember": Words.letInMember,
            "letInAdmin": Words.letInAdmin,
            "letInHere": Words.letInHere,
            "confirmTitle": Words.confirmTitle,
            "confirmText": Words.confirmText,
            "confirmAll": Words.confirmAll,
            "confirmChosen": Words.confirmChosen,
            "confirmOne": Words.confirmOne,
            "confirmMeans": Words.confirmMeans,
            "confirmCovers": Words.confirmCovers,
            "confirmCareful": Words.confirmCareful,
            "notMine": Words.notMine,
            "mineTitle": Words.mineTitle,
            "mineText": Words.mineText,
            "mineEnd": Words.mineEnd,
            "mineEndText": Words.mineEndText,
            "whoseTitle": WhoseWords.title,
            "whoseUnknown": WhoseWords.unknown,
            "whoseLost": WhoseWords.lost,
            "whoseMeans": WhoseWords.means,
            "whoseCareful": WhoseWords.careful,
            "whoseNone": WhoseWords.none,
            "whoseFrom": WhoseWords.from,
            "whoseSaidOn": WhoseWords.saidOn,
            "whoseNot": WhoseWords.not,
            "whoseBack": WhoseWords.back,
            "whoseHome": WhoseWords.home,
            "kindAgent": Words.kindAgent,
            "kindTerminal": Words.kindTerminal,
            "kindDevice": Words.kindDevice,
            "kindMachine": Words.kindMachine,
            "adminBadge": Words.adminBadge,
            "adminListAdded": Words.adminListAdded,
            "adminMake": Words.adminMake,
            "adminMakeTitle": Words.adminMakeTitle,
            "adminMakeText": Words.adminMakeText,
            "adminMakeDevices": Words.adminMakeDevices,
            "adminChecking": Words.adminChecking,
            "adminNeedsUpdate": Words.adminNeedsUpdate,
            "adminNotThere": Words.adminNotThere,
            "adminUnreachable": Words.adminUnreachable,
            "adminCheckAgain": Words.adminCheckAgain,
            "adminAnyway": Words.adminAnyway,
            "adminWorking": Words.adminWorking,
            "adminMakeDone": Words.adminMakeDone,
            "adminOnly": Words.adminOnly,
            "adminHow": Words.adminHow,
            "adminStop": Words.adminStop,
            "adminStopTitle": Words.adminStopTitle,
            "adminStopText": Words.adminStopText,
            "adminStopConfirm": Words.adminStopConfirm,
            "adminRemove": Words.adminRemove,
            "adminRemoveTitle": Words.adminRemoveTitle,
            "adminRemoveConfirm": Words.adminRemoveConfirm,
            "adminStopDone": Words.adminStopDone,
            "adminApprove": Words.adminApprove,
            "adminApproveText": Words.adminApproveText,
            "adminApproveElsewhere": Words.adminApproveElsewhere,
            "adminApproveUpdate": Words.adminApproveUpdate,
            "adminApproveAnyway": Words.adminApproveAnyway,
            "adminApproveFailed": Words.adminApproveFailed,
            "approveWorking": Words.approveWorking,
            "joinNeedsUpdate": Words.joinNeedsUpdate,
            "adminWaiting": Words.adminWaiting,
            "adminWaitingShort": Words.adminWaitingShort,
            "machineNeedsUpdate": Words.machineNeedsUpdate,
            "machineNeedsUpdateFirst": Words.machineNeedsUpdateFirst,
            "updateNotAllowed": Words.updateNotAllowed,
            "settleTitle": Words.settleTitle,
            "settleText": Words.settleText,
            "settleMakesAdmin": Words.settleMakesAdmin,
            "settleConfirm": Words.settleConfirm,
            "settleDone": Words.settleDone,
            "settleStays": Words.settleStays,
            "recoveryWorking": Words.recoveryWorking,
            "recoverOpen": Words.recoverOpen,
            "recoverTitle": Words.recoverTitle,
            "recoverTitleAdded": Words.recoverTitleAdded,
            "keepTitle": Words.keepTitle,
            "keepText": Words.keepText,
            "keepHere": Words.keepHere,
            "keepFounding": Words.keepFounding,
            "keepAdded": Words.keepAdded,
            "keepNew": Words.keepNew,
            "keepOther": Words.keepOther,
            "keepRemovedThere": Words.keepRemovedThere,
            "keepRemovedHere": Words.keepRemovedHere,
            "recoveryKeyTitle": Words.recoveryKeyTitle,
            "recoveryKeyWhy": Words.recoveryKeyWhy,
            "waitingTitle": Words.waitingTitle,
            "waitingCancel": Words.waitingCancel,
            "joinWorking": Words.joinWorking,
            "joinArrived": Words.joinArrived,
            "joinApproveHere": Words.joinApproveHere,
            "joinApproveElsewhere": Words.joinApproveElsewhere,
            "deviceAccessTitle": Words.deviceAccessTitle,
            "memberId": Words.memberID,
            "devicesEmpty": Words.devicesEmpty,
            "replaceCustomTitle": Words.replaceCustomTitle,
            "replaceCustomText": Words.replaceCustomText,
            "replaceCustomConfirm": Words.replaceCustomConfirm,
            "recoveryKeyAgain": Words.recoveryKeyAgain,
            "needsUpdate": Words.needsUpdate,
            "leaveTitle": Words.leaveTitle,
            "leaveText": Words.leaveText,
            "leaveHub": Words.leaveHub,
            "leaveOnlyAdmin": Words.leaveOnlyAdmin,
            "leaveAlone": Words.leaveAlone,
            "leaveConfirm": Words.leaveConfirm,
            "accessKept": Words.accessKept,
            "accessMaybeKept": Words.accessMaybeKept,
            "accessGone": Words.accessGone,
            "accessLevel": Words.accessLevel,
            "accessCustom": Words.accessCustom,
            "accessEverywhere": Words.accessEverywhere,
            "accessNotRemoved": Words.accessNotRemoved,
            "accessChanged": Words.accessChanged,
            "identityStep": Words.identityStep,
            "expiredDateStep": Words.expiredDateStep,
            "expiredAddStep": Words.expiredAddStep,
            "revokedStep": Words.revokedStep,
            "quitTitle": Words.quitTitle,
            "quitText": Words.quitText,
            "quitCancel": Words.quitCancel,
            "quitConfirm": Words.quitConfirm,
            "firstTitle": Words.firstTitle,
            "firstText": Words.firstText,
            "firstMachineTitle": Words.firstMachineTitle,
            "firstMachineText": Words.firstMachineText,
            "firstDeviceTitle": Words.firstDeviceTitle,
            "firstDeviceText": Words.firstDeviceText,
            "firstJoinTitle": Words.firstJoinTitle,
            "firstJoinText": Words.firstJoinText,
            "createElsewhere": Words.createElsewhere,
            "joinSheetText": Words.joinSheetText,
            "joinSheetAccess": Words.joinSheetAccess,
            "joinSheetOldKey": Words.joinSheetOldKey,
            "waitingText": Words.waitingText,
            "waitingKeeps": Words.waitingKeeps,
            "joinRefusedTitle": Words.joinRefusedTitle,
            "joinExpiredTitle": Words.joinExpiredTitle,
            "joinEndedText": Words.joinEndedText,
            "pendingShows": Words.pendingShows,
            "machineCanDo": Words.machineCanDo,
            "customText": Words.customText,
            "reachableNone": Words.reachableNone,
            "reachableHub": Words.reachableHub,
            "hubText": Words.hubText,
            "hubLinked": Words.hubLinked,
            "hubNotLinked": Words.hubNotLinked,
            "adminsText": Words.adminsText,
            "adminsHere": Words.adminsHere,
            "recoveryKeyText": Words.recoveryKeyText,
            "recoveryKeyNote": Words.recoveryKeyNote,
            "leaveNote": Words.leaveNote,
            "daemonWaiting": Words.daemonWaiting,
            "policyNewer": Words.policyNewer,
            "daemonSilent": Words.daemonSilent,
            "answerUnread": Words.answerUnread,
            "maybeDone": Words.maybeDone,
            "helpView": Words.helpView,
            "helpControl": Words.helpControl,
            "helpManage": Words.helpManage,
        ]
        #expect(mine == (try fixture().words))
    }

    @Test func givenTheRecoveryKeyShouldListWhoStaysAnAdminLikeWindows() throws {
        let page = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: Self.url)) as? [String: Any])
        let cases = try #require(page["stays"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for item in cases {
            let members = try #require(item["members"] as? [String: String])
            let reply: [String: Any] = [
                "type": "mesh_result", "mesh": ["member_id": item["here"] ?? "", "policy_version": 1],
                "admins": item["admins"] ?? [],
                "policy": ["members": members.map { ["id": $0.key, "name": $0.value, "kind": "computer"] }],
                "policy_conflict": ["message": "", "recovery": true, "admins": item["rivals"] ?? []],
            ]
            let roster = try #require(MeshRoster.decode(JSONSerialization.data(withJSONObject: reply)))
            let staying = StayingAdmins(admins: roster.adminChoices(removing: nil))
            let rows: [NSDictionary] = staying.admins.map {
                [
                    "id": $0.id, "name": $0.name, "ticked": !staying.dropped.contains($0.id),
                    "note": $0.note(isNew: false), "warning": $0.warning ?? NSNull(),
                ] as NSDictionary
            }
            let expect = try #require(item["expect"] as? [[String: Any]])
            let expected: [NSDictionary] = expect.map { row in
                var row = row
                for key in ["name", "note"] { row[key] = MachinesPage.Words.text(row[key] as? String ?? "") }
                return row as NSDictionary
            }
            #expect(rows == expected, "\(item["name"] ?? "")")
        }
    }

    @Test func givenAFailedChangeShouldSayWhatItStillHasLikeWindows() {
        func said(_ grants: [MeshGrants.Grant], certain: Bool = true) -> String {
            MachinesPage.accessKept(
                MachinesPage.access(grants, member: "d-1", now: Date(timeIntervalSince1970: 0)), name: "phone",
                names: ["m-studio": "studio"], why: "Why.", certain: certain)
        }
        func grant(_ ops: [String], to: String = MachinesPage.everyMachine) -> MeshGrants.Grant {
            .init(from: "d-1", to: to, ops: ops)
        }
        let full = grant(MeshGrants.Preset.manage.ops)
        #expect(said([full, grant(MeshGrants.Preset.view.ops)]) == "phone still has Full access on every machine. Why.")
        #expect(said([full], certain: false) == "phone may still have Full access on every machine. Why.")
        #expect(said([grant(MeshGrants.Preset.control.ops, to: "m-studio")])
            == "phone still has Control access on studio. Why.")
        #expect(said([grant(["fs_read", "diff"], to: "m-studio")])
            == "phone still has custom access (read files and changes) on studio. Why.")
        #expect(said([grant(["read"])]) == "phone still has custom access on every machine. Why.")
        #expect(said([]) == "phone has no access now. Why.")
    }

    @Test func givenTheHubAndLeavingShouldSayWhatElseItMeans() {
        typealias Words = MachinesPage.Words
        let here = MachinesPage.thisMachine.replacingOccurrences(of: "This", with: "this")
        #expect(Words.text(Words.hubMakeTitle) == "Make \(here) the hub?")
        #expect(Words.text(Words.pendingShows, fingerprint: "ab-12") == "It shows ab-12")
        #expect(Words.text(Words.waitingKeeps, time: "noon").hasSuffix(" waits until noon."))
        #expect(MachinesPage.policy(9, mine: 8) == "Version 9 · newer than \(here)'s")
        #expect(!Words.makeHub(replacing: nil).contains("replaces"))
        #expect(Words.makeHub(replacing: "studio").hasSuffix(" It replaces studio."))
        #expect(Words.leave(isHub: false, isOnlyAdmin: false, isAlone: false) == Words.text(Words.leaveText))
        #expect(Words.leave(isHub: false, isOnlyAdmin: false, isAlone: false).hasPrefix(MachinesPage.thisMachine + " stops"))
        #expect(Words.leave(isHub: true, isOnlyAdmin: true, isAlone: false)
            == [Words.text(Words.leaveText), Words.leaveHub, Words.leaveOnlyAdmin].joined(separator: "\n\n"))
        // With no other machine, the mesh ends, whatever else this one is.
        #expect(Words.leave(isHub: true, isOnlyAdmin: true, isAlone: true) == Words.text(Words.leaveAlone))
    }

    @Test func givenVersionsAddressesAndPastedCodesShouldReadThemLikeWindows() throws {
        let fixture = try fixture()
        for test in fixture.versions {
            #expect(MachinesPage.isOlder(test.version, than: test.mine) == test.older, "\(test)")
        }
        for test in fixture.updateNotAllowed {
            let said = MachinesPage.updateNotAllowed(
                name: "studio", version: test.version, mine: test.mine, allowed: test.allowed)
            let expected = "\(MachinesPage.thisMachine) isn't allowed to update studio."
            #expect(said == (test.shown ? expected : nil), "\(test)")
        }
        for test in fixture.networks { #expect(MachinesPage.network(of: test.address) == test.network, "\(test)") }
        for test in fixture.joinCodes { #expect(MachinesPage.joinCode(from: test.pasted) == test.code, "\(test)") }
    }

    @Test func givenAMachineThatCantBeReachedShouldSayWhatToDoAndWhatItTried() {
        var row = MeshDeviceCatalog.ComputerRow(
            id: "m-b", memberId: "m-b", name: "studio", source: .mesh, admin: false, certNotAfter: nil,
            state: .unreachable)
        row.tried = [
            .init(candidate: "10.0.0.2:47950", skipped: "timeout", route: .direct),
            .init(candidate: "10.0.0.2:47950", skipped: "unreachable", route: .hub),
            .init(candidate: "10.0.0.3:47950", skipped: "sideways"),
        ]
        #expect(MachinesPage.help(row)?.title == "PurePoint couldn't reach studio.")
        #expect(MachinesPage.help(row)?.steps.count == 2)
        #expect(MachinesPage.dialled(row).map(\.result) == ["timed out", "through the hub · unreachable", "skipped"])
    }

    @Test func givenOpsAPresetDoesNotHaveShouldListThemWhereCustomizeCanTurnThemOff() {
        let groups = MachinesPage.customizeGroups(held: ["view-something-new", "status", "wake"])
        #expect(groups.map(\.name) == ["View", "Control", "Full access", "The machine itself", "Other"])
        #expect(groups.last?.ops == ["view-something-new"])
        let ops = groups.flatMap(\.ops)
        #expect(Set(ops).count == ops.count)
    }

    @Test func givenHowManyThereAreShouldCountThem() {
        #expect(MachinesPage.count(machines: 1, devices: 0) == "1 machine")
        #expect(MachinesPage.count(machines: 4, devices: 1) == "4 machines · 1 phone or tablet")
        #expect(MachinesPage.count(machines: 2, devices: 2) == "2 machines · 2 phones and tablets")
    }
}

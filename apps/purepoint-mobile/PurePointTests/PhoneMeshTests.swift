import CryptoKit
import SwiftUI
import XCTest
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

/// The iPhone on its mesh: it connects through any machine by itself, and Home fills in machine by
/// machine.
@MainActor
final class PhoneMeshTests: XCTestCase {
    private let fleet = MeshFleet()
    private static let studio = MeshFleet.studio, laptop = MeshFleet.laptop

    private func defaults() throws -> UserDefaults {
        let suite = "test.phone.mesh.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        return defaults
    }

    /// An iPhone in the mesh, whose waits between rounds and between reads are short.
    private func mesh(_ defaults: UserDefaults? = nil, keys: any SigningKeyStore = TestSigningKeys()) throws -> DeviceMesh {
        let defaults = try defaults ?? self.defaults()
        let store = MeshFleet.Store(MeshFleet.membership())
        let model = MeshMembershipModel(
            store: store, enrollStore: store,
            keychain: MeshDeviceKeychain(enclaveTag: "test.phone.enclave", tlsTag: "test.phone.tls", certificateLabel: "test.phone.device"),
            clock: MeshFleet.StoppedClock())
        let agents = AgentControlModel(defaults: defaults, inventoryRefreshNanoseconds: 50_000_000, patience: .milliseconds(100))
        agents.setInventoryVisible(true)
        let mesh = DeviceMesh(membership: model, agentControl: agents, signingKeys: keys, defaults: defaults)
        mesh.connection.dial = { [fleet] in try await fleet.session(to: $0.id) }
        mesh.connection.sleep = { _ in try await Task.sleep(for: .milliseconds(10)) }
        addTeardownBlock { @MainActor in mesh.connection.close() }
        return mesh
    }

    private func machine(_ id: String, _ mesh: DeviceMesh) throws -> AgentMachine {
        try XCTUnwrap(mesh.agentControl.machines.first { $0.id == id })
    }
    private func health(_ id: String, _ mesh: DeviceMesh) throws -> PhoneCheckoutLocation.Health {
        PhoneCheckoutLocation.machine(try machine(id, mesh), connected: mesh.agentControl.connected).health
    }
    private func agents(_ id: String, _ mesh: DeviceMesh) throws -> [String] { try machine(id, mesh).agents.map(\.id) }

    private func until(_ what: String, _ condition: () throws -> Bool) async throws {
        struct TimedOut: Error {}
        let deadline = ContinuousClock.now + .seconds(10)
        while try !condition() {
            guard ContinuousClock.now < deadline else {
                XCTFail("Waited for \(what)")
                throw TimedOut()
            }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    // MARK: Signing answers for a PC

    func testGivenTheMeshIsLeftWhatElseWasKeptForItShouldGo() throws {
        let keys = TestSigningKeys([TestSigningKeys.key()])
        let mesh = try mesh(keys: keys)
        var left = 0
        let own = mesh.membership.onLeave
        mesh.membership.onLeave = { own(); left += 1 }
        mesh.membership.leave()
        XCTAssertEqual(left, 1)
        XCTAssertEqual(try keys.all().count, 0, "the keys it was given, and no others")
    }

    /// The app's own group, by the name its Info.plist gives: a wrong one is refused.
    func testTheKeychainShouldTakeTheGroupOfTheKeysThatSign() throws {
        XCTAssertNoThrow(try SigningKeychain().all())
        XCTAssertNoThrow(try SigningKeychain().remove(["none"]))
        XCTAssertThrowsError(try SigningKeychain(group: "OTHER.dev.purepoint.other").all())
        XCTAssertThrowsError(try SigningKeychain(group: nil).all())
    }

    func testOnlyAWindowsPCShouldOfferToBeConnected() {
        XCTAssertTrue(PhoneSigns.on(["C:\\Users\\ana\\shop"]))
        XCTAssertFalse(PhoneSigns.on(["/Users/ana/shop", "/home/ana", ""]))
        XCTAssertFalse(PhoneSigns.on([]))
    }

    // MARK: Connecting

    func testGivenAFirstLaunchEveryMachineShouldBeListedAtOnceAndFillInByItself() async throws {
        fleet.run("ag-1", on: Self.studio)
        fleet.run("ag-2", on: Self.laptop)
        let mesh = try mesh()
        XCTAssertEqual(mesh.agentControl.machines.map(\.name), ["laptop", "studio"], "from the signed roster, before any answer")
        XCTAssertEqual(try health(Self.studio, mesh), .connecting)
        XCTAssertFalse(mesh.agentControl.accessRefused, "nobody has refused it yet")
        mesh.start()
        try await until("both") { mesh.agentControl.machines.allSatisfy(\.online) }
        XCTAssertEqual(try agents(Self.studio, mesh), ["ag-1"])
        XCTAssertEqual(try agents(Self.laptop, mesh), ["ag-2"])
        XCTAssertEqual(fleet.dials, [Self.studio], "one session reaches both")
        XCTAssertNil(MeshSessionCopy.problem(mesh))
    }

    func testGivenTheFirstMachineIsOffTheNextShouldBeUsedAndItsRowSaySo() async throws {
        fleet.refuse(Self.studio, .route(.timedOut))
        fleet.turnOff(Self.studio)
        let mesh = try mesh()
        mesh.start()
        try await until("the laptop") { try machine(Self.laptop, mesh).online && !machine(Self.studio, mesh).pending }
        XCTAssertEqual(fleet.dials, [Self.studio, Self.laptop])
        guard case .offline = try health(Self.studio, mesh) else { return XCTFail("it is off") }
        XCTAssertNil(MeshSessionCopy.problem(mesh), "the mesh is reached")
    }

    func testGivenEveryMachineIsOffHomeShouldKeepWhatItKnewSaySoAndReconnectByItself() async throws {
        fleet.run("ag-1", on: Self.studio)
        fleet.run("ag-2", on: Self.laptop)
        let defaults = try defaults(), before = try mesh(defaults)
        before.start()
        try await until("both") { before.agentControl.machines.allSatisfy(\.online) && !before.agentControl.loading }
        before.connection.close()

        for member in [Self.studio, Self.laptop] { fleet.refuse(member, .route(.timedOut)) }
        let mesh = try mesh(defaults)
        XCTAssertEqual(try agents(Self.studio, mesh), ["ag-1"], "what was last known shows before any session")
        XCTAssertEqual(try health(Self.studio, mesh), .connecting)
        mesh.start()
        try await until("a second round") { fleet.dials.count >= 5 }
        XCTAssertTrue(MeshSessionCopy.problem(mesh)?.hasPrefix("Can't reach any of your machines.") == true)
        for member in [Self.studio, Self.laptop] {
            guard case .offline = try health(member, mesh) else { return XCTFail("\(member) can't be reached") }
            XCTAssertNotNil(mesh.reasons[member], "Devices says why")
        }
        XCTAssertEqual(try agents(Self.laptop, mesh), ["ag-2"])

        fleet.refuse(Self.laptop, nil)
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == Self.laptop }
        try await until("its answer") { try machine(Self.laptop, mesh).online }
        XCTAssertNil(MeshSessionCopy.problem(mesh))
    }

    func testGivenTheMachineInUseGoesAwayAnotherShouldTakeOver() async throws {
        fleet.run("ag-2", on: Self.laptop)
        let mesh = try mesh()
        mesh.start()
        try await until("both") { mesh.agentControl.machines.allSatisfy(\.online) }
        fleet.refuse(Self.studio, .closed)
        fleet.turnOff(Self.studio)
        fleet.hangUp()
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == Self.laptop }
        try await until("both answers") { try machine(Self.laptop, mesh).online && !machine(Self.studio, mesh).pending }
        XCTAssertFalse(try machine(Self.studio, mesh).online)
        XCTAssertEqual(try agents(Self.laptop, mesh), ["ag-2"])
    }

    func testGivenMachinesThatDropEverySessionItShouldPauseBetweenRounds() async throws {
        let mesh = try mesh()
        var pauses = 0
        mesh.connection.sleep = { @MainActor _ in
            pauses += 1
            try await Task.sleep(for: .seconds(60))
        }
        mesh.start()
        for member in [Self.studio, Self.laptop] {
            try await until("a session to \(member)") { mesh.connection.isOpen && mesh.connection.computer?.id == member }
            fleet.hangUp()
        }
        try await until("the pause") { pauses > 0 }
        XCTAssertEqual(pauses, 1)
        XCTAssertEqual(fleet.dials, [Self.studio, Self.laptop])
    }

    func testGivenNoMachineToTryAgainComingBackFromInactiveShouldKeepSayingSo() async throws {
        for member in [Self.studio, Self.laptop] { fleet.refuse(member, .refused(code: "CERT_EXPIRED", message: "")) }
        let mesh = try mesh()
        mesh.start()
        try await until("the refusals") { mesh.failure != nil }
        // Notification Center closing: the app was never in the background.
        mesh.setForeground(true)
        XCTAssertNotNil(mesh.failure, "nothing is being tried, so Try again must stay")
    }

    // MARK: Filling in

    func testGivenAMachineThatHangsTheOthersShouldFillInAndStayCurrent() async throws {
        fleet.silence(Self.laptop)
        fleet.run("ag-1", on: Self.studio)
        let mesh = try mesh()
        mesh.start()
        try await until("the studio's agents") { try agents(Self.studio, mesh) == ["ag-1"] }
        XCTAssertEqual(try health(Self.laptop, mesh), .connecting)
        fleet.run("ag-1", "ag-3", on: Self.studio)
        try await until("its new agent") { try agents(Self.studio, mesh) == ["ag-1", "ag-3"] }
        XCTAssertTrue(try machine(Self.laptop, mesh).pending, "the laptop still hasn't answered")
        XCTAssertEqual(fleet.requests("health", to: Self.laptop).count, 1, "and isn't asked again meanwhile")
    }

    func testGivenAMachineLeavesTheMeshItsRowShouldGo() async throws {
        let mesh = try mesh()
        mesh.start()
        try await until("both") { mesh.agentControl.machines.allSatisfy(\.online) }
        XCTAssertNil(mesh.membership.adoptPolicy(try MeshFleet.policy(version: 8, revoked: [Self.laptop])))
        try await until("its row to go") { mesh.agentControl.machines.map(\.id) == [Self.studio] }
    }

    // MARK: Sender labels

    func testGivenAMessageFromAnotherMemberItsLabelShouldNameItFromTheSignedRoster() throws {
        let mesh = try mesh()
        func label(_ member: String) -> String? {
            ConversationSender(source: "mesh_peer", machine: member).label(meshMemberNames: mesh.memberNames)
        }
        XCTAssertEqual(label(F.device), "from ipad", "a device, before any session")
        XCTAssertEqual(label(Self.laptop), "from laptop")
        XCTAssertEqual(label("d-unknown"), "from another machine")
    }

    // MARK: Notifications

    func testGivenATapForAMachineTheSessionCannotReachItsAgentShouldOpenThere() async throws {
        fleet.run("ag-2", on: Self.laptop)
        fleet.turnOff(Self.laptop)
        let mesh = try mesh()
        mesh.start()
        try await until("the studio's session") { mesh.connection.isOpen }
        // Before the laptop's row says it is offline: that is only learnt later.
        mesh.openFromPush(machine: Self.laptop, agent: "ag-2")
        try await until("its agent") { mesh.agentControl.selected?.agent == "ag-2" }
        XCTAssertEqual(mesh.agentControl.selected?.machine, Self.laptop)
        XCTAssertEqual(mesh.connection.computer?.id, Self.laptop)
        XCTAssertEqual(mesh.agentControl.pushOpenRevision, 1)
        XCTAssertEqual(fleet.dials, [Self.studio, Self.laptop])
    }

    func testGivenATapForAnotherMachineTheOpenSessionShouldBeEnough() async throws {
        fleet.run("ag-2", on: Self.laptop)
        let mesh = try mesh()
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        mesh.openFromPush(machine: Self.laptop, agent: "ag-2")
        try await until("its agent") { mesh.agentControl.selected?.agent == "ag-2" }
        XCTAssertEqual(mesh.agentControl.selected?.machine, Self.laptop)
        XCTAssertEqual(fleet.dials, [Self.studio])
    }

    func testGivenATapForAMachineThatHasNotAnsweredOpeningAnotherAgentShouldKeepTheSession() async throws {
        fleet.run("ag-1", on: Self.studio)
        let mesh = try mesh()
        mesh.start()
        try await until("the studio's agents") { try agents(Self.studio, mesh) == ["ag-1"] && machine(Self.laptop, mesh).online }
        var asked = 0
        let control = mesh.agentControl
        control.openFromPush(host: control.hostIdentity, machine: Self.laptop, agent: "ag-2") { asked += 1 }
        let studio = try machine(Self.studio, mesh)
        control.open(machine: studio, agent: try XCTUnwrap(studio.agents.first), context: control.contextToken)
        XCTAssertEqual(control.selected?.agent, "ag-1")
        fleet.turnOff(Self.laptop)
        try await until("the laptop to go") { try !machine(Self.laptop, mesh).online && !machine(Self.laptop, mesh).pending }
        XCTAssertEqual(asked, 0, "the person moved on")
        XCTAssertEqual(control.selected?.agent, "ag-1")
    }

    func testGivenATapForTheMachineThatJustFailedItShouldBeTriedAtOnce() async throws {
        for member in [Self.studio, Self.laptop] { fleet.refuse(member, .route(.timedOut)) }
        fleet.run("ag-1", on: Self.studio)
        let mesh = try mesh()
        mesh.connection.sleep = { _ in try await Task.sleep(for: .seconds(60)) }
        mesh.start()
        try await until("the failure") { mesh.failure != nil }
        let failed = try XCTUnwrap(mesh.connection.computer?.id)
        fleet.refuse(failed, nil)
        mesh.openFromPush(machine: failed, agent: "ag-1")
        try await until("its session") { mesh.connection.isOpen }
        XCTAssertEqual(mesh.connection.computer?.id, failed)
    }

    func testGivenATapForAMachineThatIsOffItShouldBeTriedOnceAndTheMeshStayReached() async throws {
        fleet.turnOff(Self.laptop)
        fleet.refuse(Self.laptop, .route(.timedOut))
        let mesh = try mesh()
        mesh.start()
        try await until("the studio") { try machine(Self.studio, mesh).online }
        mesh.openFromPush(machine: Self.laptop, agent: "ag-2")
        try await until("the way back") { fleet.dials.count == 3 && mesh.connection.isOpen }
        try await until("the laptop's answer") { try !machine(Self.laptop, mesh).pending }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(fleet.dials, [Self.studio, Self.laptop, Self.studio])
    }

    func testGivenATapBeforeThereIsAMeshItShouldOpenOnceThereIs() async throws {
        fleet.run("ag-2", on: Self.laptop)
        let push = PhonePush(defaults: try defaults())
        push.open(try XCTUnwrap(PushRoute(userInfo: ["pp": ["v": 1, "h": Self.laptop, "a": "ag-2", "k": "question", "e": "e-1"] as [String: Any]])))
        let mesh = try mesh()
        push.mesh = mesh
        mesh.start()
        try await until("its agent") { mesh.agentControl.selected?.agent == "ag-2" }
        XCTAssertEqual(mesh.agentControl.selected?.machine, Self.laptop)
        XCTAssertEqual(fleet.dials, [Self.laptop], "the machine that pushed is on")
        mesh.agentControl.closeScreen()
        push.mesh = mesh
        XCTAssertNil(mesh.agentControl.selected, "a tap opens its agent once")
    }

    // MARK: Removal

    func testGivenThisIPhoneWasRemovedNothingOfTheMachinesShouldStayUntilItIsTakenBack() async throws {
        fleet.run("ag-1", on: Self.studio)
        let defaults = try defaults(), first = try mesh(defaults)
        func cached() -> Bool { defaults.dictionaryRepresentation().keys.contains { $0.hasPrefix("pi.workspaceInventory.v1.") } }
        first.start()
        try await until("both") { first.agentControl.machines.allSatisfy(\.online) && !first.agentControl.loading }
        first.connection.close()
        XCTAssertTrue(cached())

        for member in [Self.studio, Self.laptop] { fleet.refuse(member, .refused(code: "REVOKED", message: "")) }
        let removed = try mesh(defaults)
        XCTAssertEqual(try agents(Self.studio, removed), ["ag-1"], "cached rows, before it is told")
        removed.start()
        try await until("the refusal") { removed.connection.isRefused }
        XCTAssertTrue(removed.agentControl.machines.isEmpty)
        XCTAssertFalse(cached())
        XCTAssertEqual(MeshSessionCopy.problem(removed), MeshSessionEnd.removed.message, "and why")

        let relaunched = try mesh(defaults)
        XCTAssertTrue(relaunched.agentControl.machines.isEmpty, "not even the names, before any answer")
        relaunched.start()
        try await until("the refusal again") { relaunched.connection.isRefused }
        XCTAssertTrue(relaunched.agentControl.machines.isEmpty)

        for member in [Self.studio, Self.laptop] { fleet.refuse(member, nil) }
        relaunched.retry(byPerson: true)
        try await until("the list") {
            relaunched.agentControl.machines.count == 2 && relaunched.agentControl.machines.allSatisfy(\.online)
        }
        XCTAssertEqual(try agents(Self.studio, relaunched), ["ag-1"])
        XCTAssertEqual(try mesh(defaults).agentControl.machines.count, 2, "and the next launch lists them at once")
    }

    func testGivenAnExpiredCertificateTheRowsShouldStay() async throws {
        fleet.refuse(Self.studio, .refused(code: "CERT_EXPIRED", message: ""))
        let mesh = try mesh()
        mesh.start()
        try await until("the refusal") { mesh.failure != nil }
        XCTAssertEqual(mesh.agentControl.machines.count, 2)
    }

    // MARK: Words

    func testGivenNoMachineToReachTheWordsShouldFitTheMesh() {
        XCTAssertEqual(MeshSessionCopy.problem("No route.", machines: ["studio"]), "Can't reach studio. No route.")
        XCTAssertTrue(MeshSessionCopy.problem("No route.", machines: ["studio", "laptop"]).hasPrefix("Can't reach any of your machines."))
        let removed = MeshSessionEnd.removed.message
        XCTAssertEqual(MeshSessionCopy.problem(removed, machines: ["studio", "laptop"]), removed, "it is this iPhone, not a machine")
    }

    func testGivenAMachineDevicesShouldSayHowItIs() {
        var machine = AgentMachine.unread(id: "a", name: "a")
        XCTAssertEqual(MeshSessionCopy.machine(machine, connected: true, reason: nil).text, "Connecting…")
        machine.pending = false
        XCTAssertEqual(MeshSessionCopy.machine(machine, connected: true, reason: "No route.").text, "Offline. a is offline")
        XCTAssertEqual(MeshSessionCopy.machine(machine, connected: false, reason: "No route.").text, "Offline. No route.")
        machine.online = true
        XCTAssertEqual(MeshSessionCopy.machine(machine, connected: true, reason: nil).text, "Online")
    }

    // MARK: Never ask me

    /// Devices as it is on the screen, scrolled down to its first switch.
    private func firstSwitch(_ mesh: DeviceMesh) async throws -> UISwitch {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        // Outside the app's own scene a view is told that it is in the background, and then it reads nothing.
        window.rootViewController = UIHostingController(rootView: ConnectionView(mesh: mesh).environment(\.scenePhase, .active))
        window.isHidden = false
        addTeardownBlock { @MainActor in window.isHidden = true }
        func found<V: UIView>(_ type: V.Type, in view: UIView) -> V? {
            view as? V ?? view.subviews.lazy.compactMap { found(type, in: $0) }.first
        }
        mesh.start()
        // It is below the machines, and a list makes only the rows that are near the screen.
        try await until("the switch") {
            if let list = found(UICollectionView.self, in: window) {
                list.setContentOffset(CGPoint(x: 0, y: max(0, list.contentSize.height - list.bounds.height)), animated: false)
            }
            return found(UISwitch.self, in: window) != nil
        }
        return try XCTUnwrap(found(UISwitch.self, in: window))
    }

    /// Devices as it is on the screen: the switch comes once the machine told it. This iPhone isn't
    /// confirmed there, so it only turns off.
    func testGivenTheMachineTellsItDevicesShouldShowNeverAskMeAndSayWhatToConfirmFirst() async throws {
        let says = "Confirm iPhone on studio first: Settings › Machines & devices, or `pu mesh confirm d-1` in a terminal there."
        fleet.always("computer_trust", [
            "type": "computer_trust", "trust": "ask", "rules": [Any](), "tools": [Any](), "never_ask": false, "confirm_first": says,
        ])
        let mesh = try mesh()
        let theSwitch = try await firstSwitch(mesh)
        XCTAssertEqual(theSwitch.isEnabled, false, "it can't be turned on from here")

        let model = PhoneNeverAsk(), studio = try machine(Self.studio, mesh)
        let following = Task { await model.follow(studio) { mesh.agentControl.daemon(for: Self.studio) } }
        try await until("its answer") { model.use != nil }
        XCTAssertEqual(model.use?.confirmFirst, says)
        fleet.always("never_ask_set", ["type": "error", "code": "NOT_CONFIRMED", "message": says])
        await model.set(true)
        XCTAssertEqual(model.failure, says)
        following.cancel()
        await model.follow(nil) { nil }
        XCTAssertNil(model.use, "another machine's isn't shown")
    }

    /// On a machine without the app, nowhere else can the person say which agents are theirs.
    func testGivenAnAgentNobodyKnowsDevicesShouldAskWhoseItIs() async throws {
        let agent = ["id": "ag-1", "name": "Fix the cart", "project": "shop"]
        fleet.always("computer_trust", ["type": "error", "code": "UNKNOWN", "message": "not this one"])
        for first in [nil, "Confirm iPhone on studio first"] {
            var reply: [String: Any] = ["type": "agents_whose", "agents": [agent], "lost": false]
            reply["confirm_first"] = first
            fleet.always("agents_whose", reply)
            let theirs = try await firstSwitch(try mesh())
            XCTAssertFalse(theirs.isOn, "nothing is chosen for them")
            XCTAssertEqual(theirs.isEnabled, first == nil, "only once it is confirmed there")
        }
    }
}

/// Keys that only a test has: what it does never touches those of the device it runs on.
private final class TestSigningKeys: SigningKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var held: [SigningKey]
    init(_ held: [SigningKey] = []) { self.held = held }

    static func key() -> SigningKey {
        SigningKey(
            place: SigningPlace(machine: "m-office", entry: "thirdhand"), name: "Office PC",
            point: P256.Signing.PrivateKey().publicKey.x963Representation, made: Date())
    }

    func make(for place: SigningPlace, name: String) throws -> SigningKey { throw CancellationError() }
    func all() throws -> [SigningKey] { lock.withLock { held } }
    func sign(_ data: Data, with key: SigningKey, asking prompt: SigningPrompt) throws -> Data { throw CancellationError() }
    func remove(_ ids: [String]) throws { lock.withLock { held.removeAll { ids.contains($0.id) } } }
}

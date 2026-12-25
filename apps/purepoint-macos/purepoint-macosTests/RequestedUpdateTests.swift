#if os(macOS)
import Foundation
import Testing

@testable import PurePoint

// An update another machine asked this Mac for (C5, C6, C12), with Sparkle played by the test.

@MainActor
private final class FakeSparkle {
    var reports: [String] = []
    /// What the daemon answers, by phase; true when not listed.
    var answers: [UpdateState.Phase: Bool?] = [:]
    var blocked: String?
    var unsaved: String?
    var isFree = true
    var checks = 0
    var takeOvers = 0
    var time = ContinuousClock.now
    private(set) var update: RequestedUpdate!

    // The update keeps this alive: its own clock may still tick after a test.
    init() {
        update = RequestedUpdate(.init(
            report: { [self] id, phase, version, message in
                reports.append([id, phase.rawValue, version, message].compactMap { $0 }.joined(separator: " "))
                return answers[phase] ?? true
            },
            blocked: { [self] in blocked }, unsaved: { [self] in unsaved },
            isFree: { [self] in isFree },
            check: { [self] in
                checks += 1
                isFree = false
            },
            takeOver: { [self] in takeOvers += 1 }, ended: {}, version: "0.20.0", computer: { "studio" },
            now: { [self] in time }))
    }

    /// Sparkle takes a step; what it is answered goes in the returned list.
    @discardableResult
    func step(_ step: RequestedUpdate.Step) -> Answers {
        isFree = false
        let answers = Answers()
        update.step(step, UpdateAnswer(repeats: step == .installing) { answers.all.append($0) })
        return answers
    }

    func end() {
        isFree = true
        update.sessionEnded()
    }

    func pass(_ seconds: Int) {
        time += .seconds(seconds)
        update.tick()
    }

    final class Answers { var all: [UpdateAnswer.Choice] = [] }
}

@Suite(.serialized)
@MainActor
struct RequestedUpdateTests {
    /// Lets the reports queued so far go out.
    private func settle() async { for _ in 0..<50 { await Task.yield() } }

    private func checking() async -> FakeSparkle {
        let sparkle = FakeSparkle()
        await sparkle.update.begin("up-1")
        sparkle.update.tick()
        sparkle.step(.checking)
        return sparkle
    }

    @Test func givenANewerReleaseShouldInstallItAskingNothing() async {
        let sparkle = await checking()
        #expect(sparkle.checks == 1)
        #expect(sparkle.step(.found(version: "0.21.0")).all == [.proceed])
        sparkle.step(.downloading)
        sparkle.step(.extracting)
        let ready = sparkle.step(.ready)
        await settle()
        #expect(ready.all == [.proceed])
        #expect(sparkle.reports == ["up-1 downloading", "up-1 installing 0.21.0", "up-1 restarting 0.21.0"])
        #expect(sparkle.update.owns)
    }

    @Test func givenTheLatestAlreadyShouldBeDoneWithoutARestart() async {
        let sparkle = await checking()
        #expect(sparkle.step(.upToDate).all == [.proceed])
        await settle()
        sparkle.end()
        #expect(sparkle.reports == ["up-1 downloading", "up-1 done 0.20.0"])
        #expect(!sparkle.update.owns)
    }

    @Test func givenAFailureShouldSayWhyAndLeaveSparkleToThePerson() async {
        let sparkle = await checking()
        #expect(sparkle.step(.failed("The disk is full.")).all == [.proceed])
        await settle()
        #expect(sparkle.reports.last == "up-1 failed The disk is full.")
        sparkle.end()
        // The next check is the person's.
        #expect(sparkle.step(.checking).all.isEmpty)
        #expect(!sparkle.update.owns)
    }

    @Test func givenUnsavedWorkShouldNotEvenDownload() async {
        let sparkle = FakeSparkle()
        sparkle.unsaved = "A file has unsaved changes."
        await sparkle.update.begin("up-1")
        #expect(sparkle.reports == ["up-1 failed A file has unsaved changes."])
        #expect(sparkle.takeOvers == 0)
        #expect(!sparkle.update.owns)
    }

    @Test func givenWorkLeftUnsavedDuringTheCheckShouldNotDownload() async {
        let sparkle = await checking()
        sparkle.unsaved = "A file has unsaved changes."
        #expect(sparkle.step(.found(version: "0.21.0")).all == [.cancel])
        sparkle.end()
        await settle()
        #expect(sparkle.reports == ["up-1 downloading", "up-1 failed 0.21.0 A file has unsaved changes."])
        #expect(!sparkle.update.owns)
    }

    @Test func givenWorkLeftUnsavedDuringTheDownloadShouldNotQuit() async {
        let sparkle = await checking()
        sparkle.step(.extracting)
        sparkle.unsaved = "A file has unsaved changes."
        let ready = sparkle.step(.ready)
        await settle()
        #expect(ready.all == [.cancel])
        #expect(sparkle.reports.last == "up-1 failed A file has unsaved changes.")
        #expect(!sparkle.reports.contains { $0.contains("restarting") })
    }

    @Test func givenTheDaemonSaysToStopShouldNotInstall() async {
        let refused = FakeSparkle()
        refused.answers = [.downloading: false]
        await refused.update.begin("up-1")
        #expect(refused.takeOvers == 0 && !refused.update.owns)

        let late = await checking()
        late.answers = [.restarting: false]
        late.step(.extracting)
        let ready = late.step(.ready)
        await settle()
        #expect(ready.all == [.cancel])
        #expect(late.update.id == nil)
        #expect(late.reports.last == "up-1 restarting")
    }

    @Test func givenAnInstallationTakenOverThatIsRefusedShouldStopAskingToQuit() async {
        let sparkle = FakeSparkle()
        sparkle.answers = [.restarting: false]
        let pending = sparkle.step(.installing)
        await sparkle.update.begin("up-1")
        await settle()
        #expect(sparkle.reports == ["up-1 downloading", "up-1 restarting"])
        #expect(sparkle.update.id == nil)
        sparkle.pass(16)
        sparkle.pass(60)
        await settle()
        #expect(pending.all.isEmpty)
        #expect(sparkle.reports.count == 2)
    }

    @Test func givenADownloadThatStallsShouldTryTwiceMoreThenSaySo() async {
        let sparkle = await checking()
        for attempt in 1...3 {
            let download = sparkle.step(.downloading)
            sparkle.pass(29)
            #expect(download.all.isEmpty)
            sparkle.pass(2)
            #expect(download.all == [.cancel])
            sparkle.end()
            sparkle.pass(1)
            #expect(sparkle.checks == min(attempt + 1, 3))
        }
        await settle()
        #expect(sparkle.reports.last == "up-1 failed The download stopped. Check the internet connection of studio.")
        #expect(sparkle.update.id == nil)
    }

    @Test func givenASlowDownloadThatMovesShouldGoOn() async {
        let sparkle = await checking()
        let download = sparkle.step(.downloading)
        for _ in 0..<60 {
            sparkle.update.dataArrived()
            sparkle.pass(25)
        }
        await settle()
        #expect(download.all.isEmpty)
        #expect(sparkle.update.id == "up-1")
        #expect(sparkle.reports.count > 10 && sparkle.reports.allSatisfy { $0 == "up-1 downloading" })
    }

    @Test func givenThePersonWasAskedAlreadyShouldTakeOverFromThere() async {
        let sparkle = FakeSparkle()
        let found = sparkle.step(.found(version: "0.21.0"))
        #expect(found.all.isEmpty)
        await sparkle.update.begin("up-1")
        #expect(sparkle.takeOvers == 1)
        #expect(found.all == [.proceed])
        #expect(sparkle.checks == 0)
    }

    @Test func givenABackgroundSessionShouldWaitForItThenCheck() async {
        let sparkle = FakeSparkle()
        sparkle.isFree = false
        await sparkle.update.begin("up-1")
        sparkle.pass(60)
        #expect(sparkle.checks == 0)
        sparkle.end()
        sparkle.pass(1)
        #expect(sparkle.checks == 1)
    }

    @Test func givenTheSameUpdateTwiceShouldInstallItOnce() async {
        let sparkle = await checking()
        await sparkle.update.begin("up-1")
        sparkle.step(.upToDate)
        sparkle.end()
        await sparkle.update.begin("up-1")
        await settle()
        #expect(sparkle.reports == ["up-1 downloading", "up-1 done 0.20.0"])
    }

    @Test func givenAnAppThatWontQuitShouldAskAgainThenSaySo() async {
        let sparkle = await checking()
        sparkle.step(.extracting)
        sparkle.step(.ready)
        await settle()
        let quitting = sparkle.step(.installing)
        sparkle.pass(16)
        #expect(quitting.all == [.proceed])
        sparkle.pass(50)
        await settle()
        #expect(sparkle.reports.last
            == "up-1 failed PurePoint on studio didn't quit. The update installs once it does.")
    }
}

// What Sparkle's errors and its "no update" mean to the machine that asked.
@MainActor
struct UpdateUserDriverWordsTests {
    @Test func givenNoUpdateFoundShouldTellTheLatestFromOneThisMacCantRun() {
        // SPUNoUpdateFoundReason: on the latest version, on a newer one, macOS too old.
        #expect(UpdateUserDriver.notFound(1) == .upToDate)
        #expect(UpdateUserDriver.notFound(2) == .upToDate)
        #expect(UpdateUserDriver.notFound(3) == .failed("The latest release needs a newer version of macOS."))
        #expect(UpdateUserDriver.notFound(nil) == .failed("PurePoint found no release to install."))
    }

    @Test func givenAnErrorShouldSayWhyInOneSentence() {
        func sentence(_ code: Int, _ info: [String: Any] = [:]) -> String {
            UpdateUserDriver.sentence(NSError(domain: "SUSparkleErrorDomain", code: code, userInfo: info))
        }
        #expect(sentence(2001)
            == "PurePoint couldn't download the latest release. Check that machine's internet connection.")
        #expect(sentence(3001) == "The download isn't a release signed by PurePoint, so it wasn't installed.")
        #expect(sentence(3000, [NSUnderlyingErrorKey: NSError(domain: NSPOSIXErrorDomain, code: Int(ENOSPC))])
            == "There isn't enough free disk space there.")
        #expect(sentence(4005, [NSLocalizedDescriptionKey: "The installer failed."]) == "The installer failed.")
    }
}

// How this app offers itself to the daemon (C4).
@Suite(.serialized)
@MainActor
struct AppUpdateRegistrationTests {
    /// A daemon that takes the app, then sends `events`; it answers every status with `status`.
    private final class Daemon: @unchecked Sendable {
        private let lock = NSLock()
        private var lines: [NSDictionary] = []
        var requests: [NSDictionary] { lock.withLock { lines } }
        let events: [String]
        let status: String

        init(events: [String] = [], status: String = #"{"type":"update_status","member":null,"update":null}"#) {
            self.events = events
            self.status = status
        }

        var transport: InMemoryTransport {
            InMemoryTransport { [self] server in
                let line = try await DaemonLineReader(stream: server).readLine()
                let request = try JSONSerialization.jsonObject(with: line) as? NSDictionary ?? [:]
                lock.withLock { lines.append(request) }
                guard request["type"] as? String == "register_app" else {
                    return try await server.send(Data((status + "\n").utf8))
                }
                let answer = ([#"{"type":"ok"}"#] + events).map { $0 + "\n" }.joined()
                try await server.send(Data(answer.utf8))
            }
        }
    }

    private final class Seen { var begun: [String] = []; var restarts = 0 }

    private func registration(
        _ daemon: Daemon, _ seen: Seen, arguments: [String] = [], owns: Bool = true,
        ensure: @escaping () async throws -> Void = {}
    ) -> AppUpdateRegistration {
        AppUpdateRegistration(
            client: DaemonClient(transport: daemon.transport), version: "0.21.0", canUpdate: true, arguments: arguments,
            ensureDaemon: ensure, ownsDaemon: { owns }, restartDaemon: { seen.restarts += 1 },
            sleep: { try await Task.sleep(for: min($0, .milliseconds(10))) }, begin: { seen.begun.append($0) })
    }

    private func until(_ what: String, _ condition: () -> Bool) async throws {
        for _ in 0..<500 where !condition() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(condition(), "\(what)")
    }

    @Test func givenTheAppIsOpenShouldRegisterAndTakeUpdates() async throws {
        let daemon = Daemon(events: [#"{"type":"app_update_requested","id":"up-2"}"#]), seen = Seen()
        let registration = registration(daemon, seen, arguments: ["PurePoint", "--install-update", "up-1"])
        registration.start()
        try await until("both updates") { seen.begun.count >= 2 }
        #expect(seen.begun.prefix(2) == ["up-1", "up-2"])
        let first = try #require(daemon.requests.first)
        #expect(first["type"] as? String == "register_app")
        #expect(first["version"] as? String == "0.21.0")
        #expect(first["can_update"] as? Bool == true)
        #expect(seen.restarts == 0)
    }

    @Test func givenADaemonThisAppDoesntInstallShouldNotOfferToUpdateIt() async throws {
        let daemon = Daemon()
        registration(daemon, Seen(), owns: false).start()
        try await Task.sleep(for: .milliseconds(100))
        #expect(daemon.requests.isEmpty)
        let bundled = "/Applications/PurePoint.app/Contents/MacOS/pu-engine"
        func installed(_ path: String) -> Bool {
            DaemonCompatibility.isInstalledEngine(path, bundled: bundled, home: "/Users/pat")
        }
        #expect(installed(bundled) && installed("/Users/pat/.pu/bin/pu-engine"))
        #expect(!installed("/Users/pat/.cargo/bin/pu-engine"))
    }

    private func updating(to version: String) -> String {
        #"{"type":"update_status","member":null,"update":{"id":"up-1","phase":"restarting","from_version":"0.20.0","to_version":"\#(version)","message":null,"started_at":1,"updated_at":1}}"#
    }

    @Test func givenThisIsTheVersionAnUpdateInstalledShouldRestartTheDaemonOnce() async throws {
        let daemon = Daemon(status: updating(to: "0.21.0")), seen = Seen()
        registration(daemon, seen).start()
        try await until("the restart") { seen.restarts == 1 }
        let other = Daemon(status: updating(to: "0.22.0")), untouched = Seen()
        registration(other, untouched).start()
        try await until("its status") { other.requests.contains { $0["type"] as? String == "daemon_update_status" } }
        try await Task.sleep(for: .milliseconds(100))
        #expect(seen.restarts == 1)
        #expect(untouched.restarts == 0)
    }

    @Test func givenTheDaemonDoesntStartAtOnceShouldTryAgain() async throws {
        let daemon = Daemon()
        var tries = 0
        registration(daemon, Seen(), ensure: {
            tries += 1
            if tries < 3 { throw DaemonLifecycleError.startupTimeout }
        }).start()
        try await until("the registration") { !daemon.requests.isEmpty }
        #expect(tries == 3)
    }

    @Test func givenAnotherDaemonGetsInFirstShouldJudgeThatOneToo() async throws {
        func settle(_ passes: [DaemonStartupPolicy.Pass]) async throws -> (started: Bool, looks: Int) {
            var looks = 0
            let started = try await DaemonStartupPolicy.settle { attempt in
                looks += 1
                return passes[min(attempt, passes.count - 1)]
            }
            return (started, looks)
        }
        // An old daemon came back while this app started its own: it is replaced.
        #expect(try await settle([.overtaken, .started]) == (true, 2))
        // The other one is the same version: it stays.
        #expect(try await settle([.overtaken, .kept]) == (true, 2))
        #expect(try await settle([.kept]) == (false, 1))
        // Something that starts its own every time isn't fought forever.
        #expect(try await settle([.overtaken]) == (true, 5))
    }

    @Test func givenTheAppsFolderShouldKnowWhenSparkleWouldAskForAPassword() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("pp-update-\(UUID())")
        let app = folder.appendingPathComponent("PurePoint.app")
        try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        try FileManager.default.setAttributes([.groupOwnerAccountID: getegid()], ofItemAtPath: app.path)
        #expect(!AppUpdateRegistration.needsPassword(app: app.path))
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path)
        #expect(AppUpdateRegistration.needsPassword(app: app.path))
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path)
    }
}
#endif

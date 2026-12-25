#if os(macOS)
import Foundation

/// Offers this app to the local daemon as what installs this Mac's updates (C4), and installs those
/// other machines ask for (C5). The connection stays open for as long as the app runs; asking for an
/// update while it is closed opens the app with `--install-update <id>`.
@MainActor
final class AppUpdateRegistration {
    private let client: DaemonClient
    private let version: String
    private let canUpdate: Bool
    private let ensureDaemon: () async throws -> Void
    /// Whether the running daemon is one this app keeps up to date (C15).
    private let ownsDaemon: () async -> Bool
    private let restartDaemon: () async throws -> Void
    private let sleep: (Duration) async throws -> Void
    private let begin: (String) async -> Void
    /// The update this app was opened for, until the daemon took the app.
    private var requested: String?
    private var isFirst = true
    private var task: Task<Void, Never>?

    private static let initialBackoff: Duration = .milliseconds(500)
    private static let maxBackoff: Duration = .seconds(10)

    init(
        client: DaemonClient = DaemonEndpoint.local.makeClient(), version: String,
        canUpdate: Bool, arguments: [String] = ProcessInfo.processInfo.arguments,
        ensureDaemon: @escaping () async throws -> Void = { try await DaemonLifecycle.ensureDaemon() },
        ownsDaemon: @escaping () async -> Bool = { await DaemonLifecycle.runsInstalledEngine() },
        restartDaemon: @escaping () async throws -> Void = { try await DaemonLifecycle.restartForUpdate() },
        sleep: @escaping (Duration) async throws -> Void = { try await Task.sleep(for: $0) },
        begin: @escaping (String) async -> Void
    ) {
        self.client = client
        self.version = version
        self.canUpdate = canUpdate
        self.ensureDaemon = ensureDaemon
        self.ownsDaemon = ownsDaemon
        self.restartDaemon = restartDaemon
        self.sleep = sleep
        self.begin = begin
        requested = Self.requestedUpdate(in: arguments)
    }

    convenience init(updater: CheckForUpdatesViewModel, computer: @escaping () -> String, unsaved: @escaping () -> String?) {
        let client = DaemonEndpoint.local.makeClient()
        let update = updater.requestedUpdate(
            computer: computer, blocked: { Self.blocked(computer: computer()) }, unsaved: unsaved
        ) { id, phase, version, message in
            await Self.report(.reportAppUpdate(id: id, phase: phase, toVersion: version, message: message), to: client)
        }
        self.init(
            client: client, version: Bundle.main.appVersion, canUpdate: updater.isStarted && Self.isReplaceable
        ) { id in await update.begin(id) }
    }

    /// The id after `--install-update`.
    nonisolated static func requestedUpdate(in arguments: [String]) -> String? {
        guard let flag = arguments.firstIndex(of: "--install-update"), flag + 1 < arguments.count else { return nil }
        return arguments[flag + 1]
    }

    /// Whether this is a release PurePoint can replace: not a development build, nor one macOS runs from a
    /// read-only copy.
    private static var isReplaceable: Bool {
        #if DEBUG
        false
        #else
        DaemonLifecycle.bundledBinary() != nil && !Bundle.main.bundlePath.contains("/AppTranslocation/")
        #endif
    }

    /// Why the update would stop to ask for a password, with nobody there to type it. Sparkle asks for
    /// one unless this account can write the app and its folder and give a file the app's owner.
    private static func blocked(computer: String) -> String? {
        needsPassword(app: Bundle.main.bundlePath)
            ? "Updating PurePoint on \(computer) needs a password there. Choose Check for Updates… on that Mac."
            : nil
    }

    nonisolated static func needsPassword(app: String) -> Bool {
        let files = FileManager.default
        guard files.isWritableFile(atPath: app),
            files.isWritableFile(atPath: (app as NSString).deletingLastPathComponent),
            let attributes = try? files.attributesOfItem(atPath: app),
            let owner = attributes[.ownerAccountID] as? NSNumber,
            let group = attributes[.groupOwnerAccountID] as? NSNumber
        else { return true }
        var groups = [gid_t](repeating: 0, count: Int(NGROUPS_MAX))
        let count = getgroups(Int32(groups.count), &groups)
        let mine = groups.prefix(Int(max(count, 0))) + [getegid()]
        return owner.uint32Value != geteuid() || !mine.contains(group.uint32Value)
    }

    /// Tells the daemon how far the update got: false when it says to stop, nil when it can't be reached.
    private static func report(_ request: DaemonRequest, to client: DaemonClient) async -> Bool? {
        for attempt in 0..<3 {
            if attempt > 0 { try? await Task.sleep(for: .seconds(1)) }
            guard let reply = try? await ReplyDeadline.within(10, { try await client.send(request) }) else { continue }
            if case .error(_, let message, _) = reply {
                DaemonLog.background(message, context: "report an update")
                return false
            }
            return true
        }
        return nil
    }

    func start() {
        guard task == nil else { return }
        // For as long as the app runs.
        task = Task { await run() }
    }

    private func run() async {
        var backoff = Self.initialBackoff
        var isReady = false
        while !Task.isCancelled {
            do {
                // Until it worked once: after an update there may be nothing else open to start the daemon.
                if !isReady { try await ensureDaemon() }
                isReady = true
                if await ownsDaemon() { try await register { backoff = Self.initialBackoff } }
            } catch {
                DaemonLog.background(error, context: "register the app for updates")
            }
            do { try await sleep(backoff) } catch { return }
            backoff = min(backoff * 2, Self.maxBackoff)
        }
    }

    /// Holds one connection until it ends.
    private func register(accepted: () -> Void) async throws {
        let (connection, reader) = try await client.connect()
        defer { connection.close() }
        try await DaemonClient.write(
            .registerApp(path: Bundle.main.bundlePath, version: version, canUpdate: canUpdate), to: connection)
        while true {
            switch DaemonClient.parse(try await reader.readLine()) {
            case .ok:
                accepted()
                if isFirst {
                    isFirst = false
                    Task { await finishUpdate() }
                }
                if let id = requested {
                    requested = nil
                    install(id)
                }
            case .appUpdateRequested(let id):
                install(id)
            case .error(_, let message, _):
                throw MachineOpenProjectError(message: message)
            default:
                break
            }
        }
    }

    /// Beside the stream, which goes on listening.
    private func install(_ id: String) {
        Task { await begin(id) }
    }

    /// This app came back from an update: the daemon must run its engine too, and says it is done once it
    /// starts on it. `ensureDaemon` has seen to that, unless it couldn't tell what the daemon runs.
    private func finishUpdate() async {
        do {
            for attempt in 0..<2 {
                // One that has just started may still be writing it down.
                if attempt > 0 { try await sleep(.seconds(5)) }
                guard case .updateStatus(_, let update?) = try await client.send(.daemonUpdateStatus),
                    update.phase == .restarting, update.toVersion == version
                else { return }
            }
            try await restartDaemon()
        } catch {
            DaemonLog.background(error, context: "restart the daemon after an update")
        }
    }
}
#endif

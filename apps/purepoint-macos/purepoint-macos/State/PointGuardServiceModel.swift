#if os(macOS)
import Combine
import Foundation

private final class PointGuardHTTPDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// Owns only the bridge this app launched; descriptors never authorize process adoption.
@MainActor final class PointGuardServiceModel: ObservableObject {
    @Published private(set) var phase = "Stopped"
    @Published var error: String?
    @Published private(set) var ready = false
    @Published private(set) var providers: [PiJSONValue] = []
    @Published private(set) var auth: PiJSONValue = .null
    @Published private(set) var enrollment: PiJSONValue = .null
    @Published private(set) var devices: [PiJSONValue] = []
    /// Devices with an access change or revoke in flight; their row stays disabled until it lands.
    @Published private(set) var deviceUpdates: Set<String> = []
    /// Apply and restart is needed: for new credentials or folder, or a LAN setting the running
    /// service has not picked up. Derived from the two reasons so reverting the LAN setting
    /// clears only its own reason.
    @Published private(set) var restartRequired = false
    private var settingsRestartRequired = false { didSet { restartRequired = settingsRestartRequired || lanRestartPending } }
    /// A saved "Allow phones on this network" the running bridge has not picked up yet.
    @Published private(set) var lanRestartPending = false { didSet { restartRequired = settingsRestartRequired || lanRestartPending } }
    @Published private(set) var hasPendingAuthCleanup = false
    @Published private(set) var hasPendingEnrollmentCleanup = false
    @Published private(set) var cwd = ""
    /// The owned Pi process's folder; a saved configuration change applies only after restart.
    @Published private(set) var activeCwd = ""
    @Published private(set) var selectedProvider = ""
    @Published private(set) var selectedModel = ""
    @Published private(set) var enrollmentStatus = ""
    @Published private(set) var remoteRecovery: String?
    /// The bridge's compatibility endpoint (first tailnet, else first LAN), for installed apps.
    @Published private(set) var remoteEndpoint: String?
    /// Every route phones and tablets can reach this Mac on, as the bridge reports them
    /// (`.local` name, LAN addresses, then tailnet). Empty when nothing listens.
    @Published private(set) var endpoints: [String] = []
    /// "Allow phones on this network" (LANP-7). Read at each launch of the bridge.
    @Published private(set) var allowsLAN: Bool
    /// The value the current launch passed to the bridge; nil until a launch reads it.
    private var launchedAllowsLAN: Bool?
    private let defaults: UserDefaults
    private var process: Process?
    private var ownerLifetime: FileHandle?
    private var descriptor: PointGuardDescriptor?
    private var instanceId = ""
    /// Set by the first `start`; later starts are restarts.
    private var hasStarted = false
    private var adminToken = ""
    private var pollTask: Task<Void, Never>?
    private var runtimeGeneration = 0
    private var authGeneration = 0
    private var enrollmentGeneration = 0
    private var activeAttemptId: String?
    private var pendingAuthCleanup = Set<String>()
    private var pendingEnrollmentCleanup = Set<String>()
    private let requestOverride: (@MainActor (String, [String: PiJSONValue]) async throws -> PiJSONValue)?
    private var startTask: Task<Void, Never>?
    private var launchCwd: URL?
    private var expectedStop = false
    private var stopping = false
    private weak var chat: PiChatModel?
    private let stateDirectory: URL
    private let session = URLSession(configuration: .ephemeral, delegate: PointGuardHTTPDelegate(), delegateQueue: nil)
    /// Waits until the launch has drawn the last workspace; a bundle that needs verifying is
    /// verified after that (PERF-LAUNCH-4). Set by the app; nil waits for nothing.
    var launchRestored: (@MainActor @Sendable () async -> Void)?
    /// The longest a seal check waits for the launch to restore before going ahead.
    private static let launchRestoreWait: Duration = .seconds(5)

    init(stateDirectory: URL? = nil,
         requestOverride: (@MainActor (String, [String: PiJSONValue]) async throws -> PiJSONValue)? = nil,
         remoteEndpoint: String? = nil,
         defaults: UserDefaults = .standard) {
        self.requestOverride = requestOverride
        self.remoteEndpoint = remoteEndpoint
        self.defaults = defaults
        self.allowsLAN = PointGuardPhoneNetwork.allowsLAN(defaults)
        self.stateDirectory = stateDirectory ?? FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/PurePoint/PointGuard", isDirectory: true)
    }
    func start(chat: PiChatModel) {
        self.chat = chat
        guard process == nil, startTask == nil, !stopping else { return }
        // Only the launch's own start measures `launch.pointGuard`; a restart is not launch time.
        if hasStarted { AppPerf.abandonLaunchMilestones([.launchPointGuard]) }
        hasStarted = true
        error = nil; phase = "Starting Point Guard…"; expectedStop = false; launchedAllowsLAN = nil
        startTask = Task { [weak self] in
            guard let self else { return }
            defer { self.startTask = nil }
            // The tailnet lookup (up to 3s) runs alongside the rest of startup, not after it.
            let tailnet = Task.detached(priority: .utility) { PointGuardTailnet.address() }
            defer { tailnet.cancel() }
            do {
                guard let resources = Bundle.main.resourceURL else { throw PiChatError("PurePoint bundle resources are unavailable.") }
                let manifestURL = resources.appendingPathComponent("PointGuard/runtime-manifest.json")
                let runtimeLoad = Task.detached(priority: .userInitiated) { try PointGuardRuntime.load(manifestURL: manifestURL) }
                // The bridge runs JavaScript from the bundle, so refuse to start it unless the
                // bundle still matches the signature the app was launched with. A bundle this
                // version already verified and this user cannot change is recognised from its
                // file metadata (`BundleFingerprint`); otherwise its
                // Point Guard code is verified once the last workspace is on screen, at utility
                // priority so it does not compete with the launch (PERF-LAUNCH-4).
                let checked: BundleFingerprint.Snapshot?
                switch await BundleSeal.cachedState() {
                case .verified(let snapshot):
                    checked = snapshot
                case .needsVerification(let snapshot):
                    guard !Task.isCancelled else { return }
                    await self.untilLaunchRestored()
                    guard !Task.isCancelled else { return }
                    try await Task.detached(priority: .utility) { try BundleSeal.verifyPointGuard(snapshot: snapshot) }.value
                    checked = snapshot
                }
                guard !Task.isCancelled else { return }
                let runtime = try await runtimeLoad.value
                guard !Task.isCancelled else { return }
                let child = Process()
                self.instanceId = UUID().uuidString
                child.executableURL = runtime.node; child.arguments = [runtime.entry.path, "--managed"]
                var environment = ProcessInfo.processInfo.environment
                for name in ["PU_AGENT_ID", "PU_PROJECT_ROOT", "NODE_OPTIONS", "NODE_PATH", "PI_MOBILE_SESSION", "PI_MOBILE_TOKEN_FILE", "PI_MOBILE_PU_SKILL", "PI_MOBILE_CWD"] { environment.removeValue(forKey: name) }
                environment["POINT_GUARD_STATE_DIR"] = self.stateDirectory.path
                environment["POINT_GUARD_PU_PATH"] = runtime.pu.path
                environment["POINT_GUARD_PU_HOME"] = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".pu").path
                environment["POINT_GUARD_LOCK_HELPER_PATH"] = runtime.lockHelper.path
                environment["POINT_GUARD_INSTANCE_ID"] = self.instanceId
                environment["POINT_GUARD_APP_LIFETIME"] = "stdin"
                if let launchCwd = self.launchCwd { environment["PI_MOBILE_CWD"] = launchCwd.path }
                environment["PATH"] = runtime.pu.deletingLastPathComponent().path + ":/usr/bin:/bin:/usr/sbin:/sbin"
                // The app discovers the explicit tailnet IP without requiring an external CLI;
                // with phones on this network allowed, the bridge finds LAN addresses itself.
                let tailnetAddress = await tailnet.value
                guard !Task.isCancelled else { return }
                let allowsLAN = self.allowsLAN
                self.launchedAllowsLAN = allowsLAN
                child.environment = PointGuardPhoneNetwork.environment(
                    environment, tailnet: tailnetAddress, allowsLAN: allowsLAN,
                    localName: allowsLAN ? PointGuardPhoneNetwork.localHostName() : nil)
                child.currentDirectoryURL = FileManager.default.homeDirectoryForCurrentUser
                // EOF also covers crashes and updater exits that skip the Quit delegate.
                let lifetime = Pipe()
                child.standardInput = lifetime
                child.standardOutput = FileHandle.nullDevice; child.standardError = FileHandle.nullDevice
                let launchId = self.instanceId
                // Last: what is about to run is what was checked (a stat of each entry; a
                // change since runs the full check).
                try await Task.detached(priority: .userInitiated) { try BundleSeal.confirmUnchanged(since: checked) }.value
                guard !Task.isCancelled else { return }
                child.terminationHandler = { [weak self] child in
                    let status = child.terminationStatus
                    Task { @MainActor in
                        self?.handleOwnedTermination(child, launchId: launchId, status: status)
                    }
                }
                try child.run(); self.process = child
                self.ownerLifetime = lifetime.fileHandleForWriting
                let descriptor = try await self.awaitReadiness(child, launchId: launchId)
                guard !Task.isCancelled, child.isRunning, self.instanceId == launchId else { return }
                self.descriptor = descriptor
                self.adminToken = try PointGuardPrivateFile.token(self.stateDirectory.appendingPathComponent("admin-token"))
                let chatToken = try PointGuardPrivateFile.token(self.stateDirectory.appendingPathComponent("desktop-chat-token"))
                self.remoteEndpoint = descriptor.chatURL
                self.endpoints = descriptor.endpoints ?? descriptor.chatURL.map { [$0] } ?? []
                chat.bindManagedConnection(endpoint: descriptor.nativeChatURL, secret: chatToken, clientId: descriptor.desktopClientId)
                self.ready = true; self.phase = "Point Guard ready"; self.launchCwd = nil
                AppPerf.reachLaunchMilestone(.launchPointGuard)
                await self.refresh()
            } catch {
                self.error = error.localizedDescription
                self.phase = "Setup needs attention"
                self.expectedStop = true
                self.process?.terminate() // Only this exact app-owned child; never descriptor PID.
            }
        }
    }
    /// Wait for `launchRestored`, at most `launchRestoreWait`.
    private func untilLaunchRestored() async {
        guard let launchRestored else { return }
        await withTaskGroup(of: Void.self) { group in
            group.addTask { await launchRestored() }
            group.addTask { try? await Task.sleep(for: Self.launchRestoreWait) }
            await group.next()
            group.cancelAll()
        }
    }
    private func startupFailure(pid: Int32, launchId: String) -> String? {
        guard let data = try? PointGuardPrivateFile.read(stateDirectory.appendingPathComponent("error.json")),
            let failure = try? JSONDecoder().decode(PointGuardStartupFailure.self, from: data) else { return nil }
        return failure.description(pid: pid, instanceId: launchId)
    }
    private func awaitReadiness(_ child: Process, launchId: String) async throws -> PointGuardDescriptor {
        let directory = stateDirectory
        for _ in 0..<300 {
            guard !Task.isCancelled, child.isRunning else {
                throw PiChatError(startupFailure(pid: child.processIdentifier, launchId: launchId)
                    ?? "Point Guard could not start. Check state permissions, existing runtime ownership and ports, then Retry.")
            }
            let pid = child.processIdentifier
            let candidate = await Task.detached(priority: .utility) {
                guard let data = try? PointGuardPrivateFile.read(directory.appendingPathComponent("admin.json")),
                    let value = try? JSONDecoder().decode(PointGuardDescriptor.self, from: data), value.belongs(to: pid, instanceId: launchId) else { return Optional<PointGuardDescriptor>.none }
                return value
            }.value
            if let candidate { return candidate }
            try await Task.sleep(for: .milliseconds(100))
        }
        throw PiChatError("Point Guard did not become ready in 30 seconds. Retry after checking its private state and ports.")
    }
    func request(_ operation: String, fields: [String: PiJSONValue] = [:]) async throws -> PiJSONValue {
        if let requestOverride { return try await requestOverride(operation, fields) }
        guard ready, let descriptor, let child = process, child.isRunning,
            descriptor.belongs(to: child.processIdentifier, instanceId: instanceId),
            let url = PointGuardDescriptor.localURL(descriptor.adminURL, scheme: "http", path: "/admin/v1") else { throw PiChatError("Start Point Guard before changing setup.") }
        let launchId = instanceId
        var body = fields; body["operation"] = .string(operation)
        var request = URLRequest(url: url); request.httpMethod = "POST"; request.timeoutInterval = 15
        request.setValue("Bearer " + adminToken, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(PiJSONValue.object(body))
        let (data, response) = try await session.data(for: request)
        guard launchId == instanceId, data.count <= 1024 * 1024,
            let http = response as? HTTPURLResponse, (200...499).contains(http.statusCode) else { throw PiChatError("Point Guard setup request failed. Retry after checking the service.") }
        let result = try JSONDecoder().decode(PiJSONValue.self, from: data)
        guard case .bool(true) = result["ok"] else { throw PiChatError(result["error"]["message"].text ?? "Point Guard rejected this setup request.") }
        return result["result"]
    }
    func refresh() async {
        let generation = runtimeGeneration
        do {
            let status = try await request("status")
            guard generation == runtimeGeneration else { return }
            activeCwd = status["cwd"].text ?? ""
            cwd = activeCwd
            let recovery = status["remoteRecovery"]
            remoteRecovery = [recovery["message"].text, recovery["recovery"].text].compactMap { $0 }.joined(separator: " ")
            if remoteRecovery?.isEmpty == true { remoteRecovery = nil }
            // Routes change while running (the bridge rebinds when addresses change).
            endpoints = status["endpoints"].strings
            remoteEndpoint = status["chatURL"].text
            selectedProvider = status["provider"].text ?? ""; selectedModel = status["model"].text ?? ""
            providers = (try await request("providers"))["providers"].values
            devices = (try await request("devices.list"))["devices"].values
        } catch { self.error = error.localizedDescription }
    }
    var authMessage: String? {
        let name = auth["providerName"].text ?? "your provider"
        switch auth["status"].text {
        case "pending": return "Signing in to \(name)… Complete the provider’s instructions below."
        case "complete": return auth["type"].text == "oauth" ? "Signed in to \(name)." : "Credentials saved for \(name)."
        case "canceled", "cancelled": return "Sign-in canceled. Try again when you’re ready."
        case "expired": return "Sign-in expired. Start a new sign-in to try again."
        case "failed": return "Sign-in failed. Start a new sign-in to try again."
        case nil: return nil
        default: return "Sign-in could not be confirmed. Start a new sign-in to try again."
        }
    }
    func login(provider: String, type: String) async {
        authGeneration += 1; let generation = authGeneration
        let lifetime = runtimeGeneration
        pollTask?.cancel(); error = nil
        do {
            if let prior = activeAttemptId { pendingAuthCleanup.insert(prior) }
            guard await retryAuthCleanup(), generation == authGeneration else { return }
            activeAttemptId = nil
            let name = providers.first { $0["id"].text == provider }?["name"].text ?? provider
            let identity: [String: PiJSONValue] = ["provider": .string(provider), "providerName": .string(name), "type": .string(type)]
            auth = .object(identity.merging(["status": .string("pending")]) { _, new in new })
            let result = try await request("auth.start", fields: ["provider": .string(provider), "type": .string(type)])
            guard lifetime == runtimeGeneration else { return }
            guard let id = result["attemptId"].text else { throw PiChatError("Provider login did not start.") }
            guard generation == authGeneration else {
                pendingAuthCleanup.insert(id)
                _ = await retryAuthCleanup()
                return
            }
            activeAttemptId = id
            pollTask = Task { [weak self] in
                guard let self else { return }
                do {
                    while !Task.isCancelled && generation == self.authGeneration {
                        let status = try await self.request("auth.status", fields: ["attemptId": .string(id)])
                        guard !Task.isCancelled, generation == self.authGeneration else { return }
                        var display = identity
                        for key in ["status", "attemptId", "error"] { display[key] = status[key] }
                        if status["status"].text == "pending" {
                            display["events"] = status["events"]; display["prompt"] = status["prompt"]
                        }
                        self.auth = .object(display)
                        if status["status"].text != "pending" {
                            self.activeAttemptId = nil
                            if status["status"].text == "complete" { self.settingsRestartRequired = true; await self.refresh() }
                            return
                        }
                        try await Task.sleep(for: .milliseconds(500))
                    }
                } catch { if !Task.isCancelled && generation == self.authGeneration { self.error = error.localizedDescription } }
            }
        } catch {
            if generation == authGeneration {
                self.error = error.localizedDescription
                if activeAttemptId == nil { self.auth = .null }
            }
        }
    }
    func respond(_ value: String) async {
        guard let id = auth["attemptId"].text, let promptId = auth["prompt"]["id"].text else { return }
        do { _ = try await request("auth.respond", fields: ["attemptId": .string(id), "promptId": .string(promptId), "value": .string(value)]) }
        catch { self.error = error.localizedDescription }
    }
    /// Cleanup IDs remain owned until an explicit successful server receipt.
    @discardableResult func retryAuthCleanup() async -> Bool {
        let lifetime = runtimeGeneration
        for id in pendingAuthCleanup.sorted() {
            do {
                _ = try await request("auth.cancel", fields: ["attemptId": .string(id)])
                guard lifetime == runtimeGeneration else { return false }
                pendingAuthCleanup.remove(id)
            } catch {
                guard lifetime == runtimeGeneration else { return false }
                hasPendingAuthCleanup = true
                self.error = "Login cancellation could not be confirmed. Retry pending cancellations when Point Guard is reachable."
                return false
            }
        }
        hasPendingAuthCleanup = !pendingAuthCleanup.isEmpty
        return !hasPendingAuthCleanup
    }
    func cancelLogin() async {
        guard activeAttemptId != nil || auth["status"].text == "pending" || hasPendingAuthCleanup else { return }
        authGeneration += 1; pollTask?.cancel(); let generation = authGeneration
        if let id = activeAttemptId { pendingAuthCleanup.insert(id) }
        guard await retryAuthCleanup(), generation == authGeneration else { return }
        activeAttemptId = nil
        auth = .object(["status": .string("canceled"), "provider": auth["provider"], "providerName": auth["providerName"], "type": auth["type"]])
    }
    func selectModel(provider: String, model: String) async {
        do { _ = try await request("model.select", fields: ["provider": .string(provider), "model": .string(model)]); await refresh() }
        catch { self.error = error.localizedDescription }
    }
    func configure(cwd: String) async {
        do {
            let folder = try PointGuardWorkingFolder.validated(cwd)
            if ready {
                _ = try await request("runtime.configure", fields: ["cwd": .string(folder.path)])
                launchCwd = nil; settingsRestartRequired = true
            } else {
                // Explicit recovery override is passed to the next owned launch;
                // the runtime still validates schema/lock/private state before saving.
                launchCwd = folder; phase = "Folder selected · Start / Retry"
            }
            self.cwd = folder.path
        }
        catch { self.error = error.localizedDescription }
    }
    /// Why phones and tablets cannot reach this Mac now, for Devices; nil when they can.
    var reachabilityMessage: String? {
        PointGuardPhoneNetwork.reachabilityMessage(ready: ready, endpoints: endpoints, recovery: remoteRecovery, allowsLAN: allowsLAN)
    }
    /// Saves "Allow phones on this network" and applies it: a running, idle service restarts
    /// now; a busy or starting one asks for Apply and restart; a stopped one uses it next start.
    func setAllowsLAN(_ allowed: Bool, chat: PiChatModel) async {
        guard allowed != allowsLAN else { return }
        allowsLAN = allowed
        defaults.set(allowed, forKey: PointGuardPhoneNetwork.allowsLANKey)
        guard process != nil || startTask != nil else { lanRestartPending = false; return }
        // A launch that has not read the setting yet will use the new value.
        guard PointGuardPhoneNetwork.needsRestart(launched: launchedAllowsLAN, allowed: allowed) else {
            lanRestartPending = false; return
        }
        // Pending until a restart succeeds (`restart` clears it), so a failed automatic
        // restart still offers Apply and restart.
        lanRestartPending = true
        guard ready, !chat.busy else { return }
        await restart(chat: chat)
    }
    /// Creates a one-time pairing code for a phone or tablet (Devices › Add device). The
    /// bridge puts every listening route in it; with none it answers with recovery copy that
    /// mentions Tailscale only when this Mac is tailnet-only.
    func createPairingCode() async {
        enrollmentGeneration += 1; let generation = enrollmentGeneration
        let lifetime = runtimeGeneration
        let oldId = enrollment["enrollmentId"].text
        enrollment = .null; enrollmentStatus = ""
        if let oldId { pendingEnrollmentCleanup.insert(oldId) }
        guard await retryEnrollmentCleanup(), generation == enrollmentGeneration else { return }
        do {
            let result = try await request("pairing.create")
            guard lifetime == runtimeGeneration else { return }
            guard generation == enrollmentGeneration else {
                if let id = result["enrollmentId"].text { pendingEnrollmentCleanup.insert(id) }
                _ = await retryEnrollmentCleanup()
                return
            }
            enrollment = result; enrollmentStatus = "pending"
        } catch { if generation == enrollmentGeneration { self.error = error.localizedDescription } }
    }
    func refreshEnrollment() async {
        guard let id = enrollment["enrollmentId"].text else { return }
        do {
            let status = try await request("pairing.status", fields: ["enrollmentId": .string(id)])
            guard enrollment["enrollmentId"].text == id else { return }
            enrollmentStatus = status["status"].text ?? "unknown"
            if enrollmentStatus == "consumed" { await refresh() }
        } catch { self.error = error.localizedDescription }
    }
    @discardableResult func retryEnrollmentCleanup() async -> Bool {
        let lifetime = runtimeGeneration
        for id in pendingEnrollmentCleanup.sorted() {
            do {
                _ = try await request("pairing.revoke", fields: ["enrollmentId": .string(id)])
                guard lifetime == runtimeGeneration else { return false }
                pendingEnrollmentCleanup.remove(id)
            } catch {
                guard lifetime == runtimeGeneration else { return false }
                hasPendingEnrollmentCleanup = true
                self.error = "Pairing-code revocation could not be confirmed. The code may remain valid until expiry. Retry pending revocations when Point Guard is reachable."
                return false
            }
        }
        hasPendingEnrollmentCleanup = !pendingEnrollmentCleanup.isEmpty
        return !hasPendingEnrollmentCleanup
    }
    func closeEnrollment() async {
        enrollmentGeneration += 1
        if let id = enrollment["enrollmentId"].text { pendingEnrollmentCleanup.insert(id) }
        enrollment = .null; enrollmentStatus = ""
        _ = await retryEnrollmentCleanup()
    }
    /// Moves a device to `level` from its stored grants. One change per device at a time.
    func setAccess(_ id: String, to level: PointGuardPhoneAccess.Level) async {
        guard !deviceUpdates.contains(id),
              let device = devices.first(where: { $0["deviceId"].text == id }) else { return }
        deviceUpdates.insert(id)
        defer { deviceUpdates.remove(id) }
        let stored: Bool = { if case .bool(let allowed) = device["workspaceManagement"] { return allowed }; return false }()
        do {
            for step in PointGuardPhoneAccess.steps(terminals: device["terminals"].text ?? "off", workspaceManagement: stored, to: level) {
                switch step {
                case .workspaceManagement(let allowed):
                    _ = try await request("devices.workspaceManagement", fields: ["deviceId": .string(id), "workspaceManagement": .bool(allowed)])
                case .terminals(let terminals):
                    _ = try await request("devices.terminals", fields: ["deviceId": .string(id), "terminals": .string(terminals)])
                }
            }
        } catch { self.error = error.localizedDescription }
        await refresh()
    }

    func setHomeAccess(_ id: String, machineId: String, enabled: Bool) async {
        guard !deviceUpdates.contains(id) else { return }
        deviceUpdates.insert(id)
        defer { deviceUpdates.remove(id) }
        do {
            _ = try await request("devices.machineHome", fields: [
                "deviceId": .string(id), "machineId": .string(machineId), "enabled": .bool(enabled)
            ])
        } catch { self.error = error.localizedDescription }
        await refresh()
    }

    func revokeDevice(_ id: String) async {
        guard !deviceUpdates.contains(id) else { return }
        deviceUpdates.insert(id)
        defer { deviceUpdates.remove(id) }
        do { _ = try await request("devices.revoke", fields: ["deviceId": .string(id)]); await refresh() }
        catch { self.error = error.localizedDescription }
    }
    func restart(chat: PiChatModel) async {
        guard !chat.busy else { error = "Wait for Point Guard to finish or Stop this run before restarting."; return }
        do { try await stop(); settingsRestartRequired = false; lanRestartPending = false; start(chat: chat) }
        catch { self.error = error.localizedDescription }
    }
    func stop() async throws {
        guard !stopping else { throw PiChatError("Point Guard is already stopping.") }
        stopping = true; defer { stopping = false }
        startTask?.cancel()
        guard let child = process else { ownedRuntimeExited(instanceId: instanceId); phase = "Stopped"; return }
        expectedStop = true
        if ready {
            do {
                // The bridge checks authoritative Pi/queue idleness and freezes new
                // mutations in the same serialized operation before owned shutdown.
                _ = try await request("runtime.stop")
            } catch { expectedStop = false; throw error }
        } else if child.isRunning {
            child.terminate() // Failed startup: still only this exact owned Process.
        }
        pollTask?.cancel(); pollTask = nil
        authGeneration += 1; enrollmentGeneration += 1
        ready = false; phase = "Stopping Point Guard…"; chat?.disconnect()
        for _ in 0..<100 {
            if !child.isRunning {
                ownedRuntimeExited(instanceId: instanceId); phase = "Stopped"
                return
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        throw PiChatError("Point Guard has not exited. The update/restart is paused until its owned child stops.")
    }
    /// Called only after the native Quit dialog's deliberate Stop Point Guard and Quit choice.
    func stopOwnedForQuit() async throws {
        guard !stopping else { throw PiChatError("Point Guard is already stopping. Wait, then retry Quit.") }
        stopping = true; defer { stopping = false }
        startTask?.cancel()
        guard let child = process else { ownedRuntimeExited(instanceId: instanceId); phase = "Stopped"; return }
        expectedStop = true
        if child.isRunning { child.terminate() }
        for _ in 0..<100 {
            if !child.isRunning {
                ownedRuntimeExited(instanceId: instanceId)
                phase = "Stopped"; chat?.disconnect()
                return
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        throw PiChatError("The owned Point Guard runtime has not exited. Quit and updates remain paused. Wait for it to stop, then retry Quit.")
    }
    /// Only the exact owned child exit invalidates its ephemeral provider/enrollment IDs.
    func handleOwnedTermination(_ child: Process, launchId: String, status: Int32) {
        guard process === child, instanceId == launchId else { return }
        ownedRuntimeExited(instanceId: launchId)
        chat?.disconnect()
        pollTask?.cancel(); pollTask = nil
        phase = "Stopped"
        if !expectedStop {
            phase = "Point Guard stopped"
            error = startupFailure(pid: child.processIdentifier, launchId: launchId)
                ?? "Point Guard exited (\(status)). Retry to restore your saved session. Check private state permissions and available ports if startup fails."
        }
    }
    func ownedRuntimeExited(instanceId launchId: String) {
        guard instanceId == launchId else { return }
        try? ownerLifetime?.close(); ownerLifetime = nil
        runtimeGeneration += 1; authGeneration += 1; enrollmentGeneration += 1
        pollTask?.cancel(); pollTask = nil
        ready = false; activeCwd = ""; descriptor = nil; adminToken = ""; process = nil; remoteRecovery = nil
        endpoints = []; launchedAllowsLAN = nil
        activeAttemptId = nil; auth = .null; enrollment = .null; enrollmentStatus = ""
        pendingAuthCleanup.removeAll(); pendingEnrollmentCleanup.removeAll()
        hasPendingAuthCleanup = false; hasPendingEnrollmentCleanup = false
    }
    /// App termination cannot await main-actor tasks; bound the owned child wait.
    func stopForTermination() {
        startTask?.cancel(); pollTask?.cancel(); expectedStop = true
        guard let child = process, child.isRunning else { return }
        child.terminate()
        let deadline = Date().addingTimeInterval(10)
        while child.isRunning && Date() < deadline { Thread.sleep(forTimeInterval: 0.05) }
    }
}
private extension PiJSONValue {
    var values: [PiJSONValue] { if case .array(let values) = self { return values }; return [] }
}

/// What a paired device's grants allow, including Point Guard chat, which follows them:
/// Point Guard has a shell and the `pu` CLI, so sending to it is full control.
enum PointGuardPhoneAccess {
    /// The device grants as one choice. New devices pair with full access.
    enum Level: String, CaseIterable, Identifiable {
        case full, terminals, view, off
        var id: String { rawValue }
        init(terminals: String, workspaceManagement: Bool) {
            switch terminals {
            case "control": self = workspaceManagement ? .full : .terminals
            case "view": self = .view
            default: self = .off
            }
        }
        var terminals: String {
            switch self {
            case .full, .terminals: return "control"
            case .view: return "view"
            case .off: return "off"
            }
        }
        var workspaceManagement: Bool { self == .full }
        var title: String {
            switch self {
            case .full: return "Full access"
            case .terminals: return "Terminals only"
            case .view: return "View only"
            case .off: return "No access"
            }
        }
    }
    enum Step: Equatable { case workspaceManagement(Bool), terminals(String) }

    /// The grant writes that move a device's stored grants to `level`. Works from the raw stored
    /// values, so a legacy management grant hidden under View or Off is still cleared. Workspace
    /// management requires Control, so it is dropped before terminals change and added after.
    static func steps(terminals: String, workspaceManagement: Bool, to level: Level) -> [Step] {
        var steps: [Step] = []
        if workspaceManagement && !level.workspaceManagement { steps.append(.workspaceManagement(false)) }
        if terminals != level.terminals { steps.append(.terminals(level.terminals)) }
        if !workspaceManagement && level.workspaceManagement { steps.append(.workspaceManagement(true)) }
        return steps
    }

    static func summary(terminals: String, workspaceManagement: Bool) -> String {
        switch terminals {
        case "control" where workspaceManagement:
            return "Full control: agents, terminals, workspaces and chatting with Point Guard, which can run commands and manage agents on this Mac."
        case "control":
            return "Controls agent terminals and reads Point Guard chat. Sending to Point Guard also needs Workspace management."
        case "view":
            return "Views agents and terminals and reads Point Guard chat. Cannot type, manage workspaces or send to Point Guard."
        default:
            return "No access to agents, terminals or Point Guard chat."
        }
    }
}
#endif

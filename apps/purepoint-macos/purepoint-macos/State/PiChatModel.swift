// Desktop adapter for the merged Pi bridge v1 contract.
import Combine
import Foundation
import SwiftUI
#if os(iOS)
import UIKit
#endif

// UserDefaults is thread-safe; the immutable reference is shared with the utility writer.
private struct PiRecoveryPreferences: @unchecked Sendable { let value: UserDefaults }

@MainActor final class PiChatModel: ObservableObject {
    @Published var snapshot: PiSnapshot? {
        didSet {
            if oldValue?.sessionId != snapshot?.sessionId || oldValue?.epoch != snapshot?.epoch {
                writeRevision &+= 1
            }
            if !projectingSnapshot, let snapshot {
                transcriptRows = PiTranscriptRows.make(messages: snapshot.messages, tools: snapshot.tools)
            } else if snapshot == nil {
                transcriptRows = []
            }
        }
    }
    private(set) var transcriptRows: [PiTranscriptRow] = []
    @Published var connected = false
    @Published var connectionStatus = "Not connected"
    @Published var error: String?
    @Published var draft = "" { didSet { saveDraft() } }
    @Published var attachments: [PiComposerAttachment] = [] { didSet { saveAttachmentDraft() } }
    @Published var submissions: [PiSubmission] = [] {
        didSet {
            if !normalizingSubmissions {
                if submissions.filter({ $0.recoverable || $0.status == "Sending" }).count > 50 {
                    error =
                        "Message recovery is full. Older recovery receipts could not be retained; inspect native history before sending again. Restore or dismiss saved recovery to make room."
                }
                normalizingSubmissions = true
                submissions = Self.retainedSubmissions(submissions)
                normalizingSubmissions = false
                saveSubmissions()
            }
        }
    }
    @Published var conversations: [PiConversation] = []
    @Published var browsing: PiHistory? {
        didSet { if browsing == nil { latestBrowse = nil } }
    }
    private var latestBrowse: UUID?
    @Published var editorOffer: String?
    @Published var changingSession = false
    @Published var endpoint = ""
    #if os(iOS)
    /// Macs this iPad has paired with; `endpoint` follows the selected one (IPAD-011).
    @Published private(set) var pairedMacs = PiPairedMacs()
    @Published private(set) var pairing = false
    /// Counts pairings that saved a Mac, so a view can close on success alone; a cancelled
    /// or failed pairing (including one cancelled by backgrounding) never changes it.
    @Published private(set) var pairingCompletions = 0
    @Published var pairingError: String?
    /// Set when the Mac revoked this iPad or its certificate changed; only a new QR clears it.
    @Published private(set) var repairRequired = false
    /// The bridge's Off/View/Control agents-and-terminals grant for this iPad.
    @Published private(set) var terminalsGrant: String?
    @Published private(set) var pointGuardChatGrant: String?
    var trustStore = PiTrustStore.keychain { didSet { trustWriter = trustStore.writer() } }
    var bridge = PiBridgeClient.live
    private lazy var trustWriter = trustStore.writer()
    private var pairedMacsUnavailable = false
    private var hostSession: URLSession?
    private var hostPin: PinnedHostSession?
    private var pairingTask: Task<Void, Never>?
    private var pairingGeneration = 0
    #endif
    private var socket: URLSessionWebSocketTask?
    private var receiveTask: Task<Void, Never>?
    private var retryTask: Task<Void, Never>?
    private var pending: [String: CheckedContinuation<PiJSONValue, Error>] = [:]
    private var timeouts: [String: Task<Void, Never>] = [:]
    private var drafts: [String: String] = [:]
    private var attachmentDrafts: [String: [PiComposerAttachment]] = [:]
    private let writer = PiCoalescedWriter()
    private var recoveryTask: Task<Void, Never>?
    private var connectionTask: Task<Void, Never>?
    private var recoveryLoaded = false
    private var normalizingSubmissions = false
    private var projectingSnapshot = false
    private var cursor = PiSnapshotCursor()
    private var seenEditorIds = Set<String>()
    private var canceledIdHistory: [String] = []
    private var seenCanceledIds = Set<String>()
    private var generation = 0
    private var foreground = true
    private var wantsConnection = false
    private var retryDelay: UInt64 = 2
    var demo = false
    var busy: Bool { snapshot?.busy ?? false }
    var canSend: Bool {
        canSendPointGuardChat && connected && browsing == nil && snapshot?.error == nil && (!demo || !busy) && !changingSession && (!busy || attachments.isEmpty)
            && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }
    /// A play sends its own text, so it needs an idle live session but not a draft. A message still on its way
    /// counts as busy, since `busy` only turns true once the bridge's next snapshot arrives.
    var canSendPlay: Bool {
        canSendPointGuardChat && connected && snapshot != nil && browsing == nil && snapshot?.error == nil && !changingSession && !busy
            && !submissions.contains { $0.status == "Sending" }
    }
    private var lockedDraftSessionId: String?
    var draftKey: String { endpoint + ":" + (snapshot?.sessionId ?? lockedDraftSessionId ?? "local") }

    struct WriteScope: Equatable {
        let connection: Int
        let revision: Int
    }

    private var writeRevision = 0
    var writeScope: WriteScope? {
        guard canSendPointGuardChat else { return nil }
        return WriteScope(connection: generation, revision: writeRevision)
    }
    private var recoveryHost: String {
        #if os(iOS)
        return pairedMacs.selected?.id ?? endpoint
        #else
        // The local bridge may listen on a different port after it restarts.
        return URL(string: endpoint)?.host ?? endpoint
        #endif
    }

    var recoverable: [PiSubmission] { submissions.filter(canRestore) }

    var dismissOnlyRecoveries: [PiSubmission] {
        guard canSendPointGuardChat, browsing == nil else { return [] }
        return submissions.filter { $0.recoverable && $0.status != "Sending" && !canRestore($0) }
    }

    func recoveryPreview(_ submission: PiSubmission) -> String? {
        guard canSendPointGuardChat, submission.originHost == recoveryHost else { return nil }
        return submission.text
    }

    private func canRestore(_ submission: PiSubmission) -> Bool {
        let session = snapshot?.sessionId
        // Older records only have their native session UUID.
        return canSendPointGuardChat && browsing == nil && session == submission.sessionId
            && submission.recoverable && submission.status != "Sending"
            && (submission.originHost == nil || submission.originHost == recoveryHost)
    }

    private(set) var clientId: String

    #if os(iOS)
    nonisolated static let localDevice = "iPad"
    #else
    nonisolated static let localDevice = "Mac"
    #endif

    private let defaults: PiRecoveryPreferences
    private let recoveryDirectory: URL?
    private let confirmSubmissionSave: @Sendable ([PiSubmission]) throws -> Void

    init(
        defaults: UserDefaults = .standard, recoveryDirectory: URL? = nil,
        confirmSubmissionSave: (@Sendable ([PiSubmission]) throws -> Void)? = nil
    ) {
        self.recoveryDirectory = recoveryDirectory
        self.confirmSubmissionSave = confirmSubmissionSave ?? { receipts in
            try PiLocalRecoveryStore.save(receipts, name: "submissions", directory: recoveryDirectory)
        }
        let defaults = PiRecoveryPreferences(value: defaults)
        self.defaults = defaults
        clientId = defaults.value.string(forKey: "pointguard.clientId") ?? UUID().uuidString
        defaults.value.set(clientId, forKey: "pointguard.clientId")
        #if os(iOS)
        if let saved = PiPairedMacs.load(defaults.value) { pairedMacs = saved } else { pairedMacsUnavailable = true }
        endpoint = pairedMacs.selected?.endpoint ?? ""
        #else
        endpoint = defaults.value.string(forKey: "pointguard.endpoint") ?? ""
        #endif
        drafts = defaults.value.dictionary(forKey: "pointguard.drafts") as? [String: String] ?? [:]
        let savedCanceledIds = defaults.value.stringArray(forKey: "pointguard.canceledIds") ?? []
        canceledIdHistory = Self.recentCanceledIds(savedCanceledIds)
        seenCanceledIds = Set(canceledIdHistory)
        draft = drafts[draftKey] ?? ""
        if canceledIdHistory != savedCanceledIds { saveCanceledIds() }
        recoveryTask = Task { [weak self] in
            let saved = await Task.detached(priority: .utility) {
                return (
                    PiLocalRecoveryStore.load("attachment-drafts", as: [String: [PiComposerAttachment]].self,
                                              directory: recoveryDirectory) ?? [:],
                    PiLocalRecoveryStore.load("submissions", as: [PiSubmission].self, directory: recoveryDirectory) ?? []
                )
            }.value
            guard let self else { return }
            // Edits made while loading always win over saved recovery.
            self.attachmentDrafts = saved.0.merging(self.attachmentDrafts) { _, current in current }
            let currentIds = Set(self.submissions.map(\.id))
            self.submissions =
                saved.1.filter { !currentIds.contains($0.id) }.map { item in
                    var item = item
                    if item.status == "Sending" { item.status = "Delivery uncertain"; item.recoverable = true }
                    return item
                } + self.submissions
            self.attachments = self.attachmentDrafts[self.draftKey] ?? self.attachments
            self.recoveryLoaded = true
            self.saveSubmissions(); self.saveAttachmentDraft()
        }
        #if os(iOS)
        if pairedMacsUnavailable {
            error = "Saved Mac list could not be read. Pair with your Mac again to reconnect."
        }
        observeLifecycle(); pairFromLaunchArguments()
        #endif
    }
    private static func recentCanceledIds(_ ids: [String]) -> [String] {
        var seen = Set<String>()
        return Array(ids.reversed().filter { seen.insert($0).inserted }.prefix(1000).reversed())
    }
    private func saveCanceledIds() {
        let ids = canceledIdHistory
        let defaults = defaults
        writer.schedule(key: "canceled") { defaults.value.set(ids, forKey: "pointguard.canceledIds") }
    }
    private func saveDraft() {
        drafts[draftKey] = String(draft.prefix(65536))
        if drafts.count > 100 { drafts.removeValue(forKey: drafts.keys.first(where: { $0 != draftKey }) ?? "") }
        let value = drafts
        let defaults = defaults
        writer.schedule(key: "drafts") { defaults.value.set(value, forKey: "pointguard.drafts") }
    }
    private static func retainedSubmissions(_ items: [PiSubmission]) -> [PiSubmission] {
        // In-flight sends outrank recovery, which outranks settled receipts. Within
        // each priority retain the newest, then preserve chronological display order.
        func priority(_ item: PiSubmission) -> Int { item.status == "Sending" ? 2 : item.recoverable ? 1 : 0 }
        let kept = Set(
            items.indices.sorted {
                let left = priority(items[$0]), right = priority(items[$1])
                return left == right ? $0 > $1 : left > right
            }.prefix(50))
        return items.enumerated().compactMap { index, item in
            guard kept.contains(index) else { return nil }
            var item = item
            if !item.recoverable && item.status != "Sending" { item.attachments = nil }
            return item
        }
    }
    private func saveSubmissions() {
        guard recoveryLoaded else { return }
        let value = submissions
        let directory = recoveryDirectory
        writer.schedule(key: "submissions") { [weak self] in
            do {
                try PiLocalRecoveryStore.save(value, name: "submissions", directory: directory);
            } catch {
                Task { @MainActor [weak self] in
                    if self?.error?.hasPrefix("Message not sent:") != true {
                        self?.error = "Could not save message recovery on this \(Self.localDevice)."
                    }
                }
            }
        }
    }
    private func saveAttachmentDraft() {
        attachmentDrafts[draftKey] = attachments
        while attachmentDrafts.count > 10, let key = attachmentDrafts.keys.first(where: { $0 != draftKey }) {
            attachmentDrafts.removeValue(forKey: key)
        }
        guard recoveryLoaded else { return }
        let value = attachmentDrafts
        let directory = recoveryDirectory
        writer.schedule(key: "attachments") { [weak self] in
            do { try PiLocalRecoveryStore.save(value, name: "attachment-drafts", directory: directory) } catch {
                Task { @MainActor [weak self] in
                    self?.error =
                        "Could not save attachments on this \(Self.localDevice). Keep the app open until sending."
                }
            }
        }
    }
    func addAttachment(_ file: PiComposerAttachment) {
        guard attachments.count < 4, attachments.reduce(file.data.count, { $0 + $1.data.count }) <= 512 * 1024 else {
            error = "Attach up to four files, totaling 512 KiB after preparation."; return
        }
        attachments.append(file)
    }
    @discardableResult
    func completeAttachmentImport(_ file: PiComposerAttachment, within scope: WriteScope) -> Bool {
        guard writeScope == scope else { return false }
        addAttachment(file)
        return true
    }

    // The Mac's local bridge pairs by shared secret; the iPad only pairs by QR enrollment (IPAD-011).
    #if os(macOS)
    func bindManagedConnection(endpoint: String, secret: String, clientId: String) {
        guard UUID(uuidString: clientId) != nil else { error = "Invalid managed desktop identity."; return }
        disconnect()
        self.clientId = clientId
        defaults.value.set(clientId, forKey: "pointguard.clientId")
        pair(endpoint: endpoint, secret: secret)
    }
    func pair(endpoint: String, secret: String) {
        guard let url = PiConnectionAddress.url(endpoint) else {
            error = "Enter a private-network or Tailscale address ending in /v1, such as ws://192.168.1.20:8787/v1."; return
        }
        guard secret.count >= 32, secret.utf8.count <= 1024, !secret.contains("\n"), !secret.contains("\r") else {
            error = "Enter the pairing secret from your Mac (at least 32 characters)."; return
        }
        do { try PiPairingSecret.save(secret, endpoint: url.absoluteString) } catch {
            self.error = error.localizedDescription; return
        }
        saveDraft(); saveAttachmentDraft(); disconnect(); self.endpoint = url.absoluteString;
        defaults.value.set(self.endpoint, forKey: "pointguard.endpoint"); lockedDraftSessionId = nil; snapshot = nil;
        draft = drafts[draftKey] ?? ""; attachments = attachmentDrafts[draftKey] ?? []; demo = false;
        wantsConnection = true; connect()
    }
    #endif
    func connect() {
        guard !demo, foreground, socket == nil else { return }
        #if os(iOS)
        connectPairedMac()
        #else
        guard let url = PiConnectionAddress.url(endpoint) else {
            if !endpoint.isEmpty {
                error =
                    "Enter the bridge address ending in /v1, or scan its pairing QR."
            }
            return
        }
        guard connectionTask == nil else { return }
        wantsConnection = true
        let address = endpoint
        connectionStatus = "Connecting to Point Guard…"
        connectionTask = Task { [weak self] in
            await self?.recoveryTask?.value
            let secret = await Task.detached(priority: .userInitiated) { PiPairingSecret.read(endpoint: address) }.value
            guard !Task.isCancelled, let self else { return }
            self.connectionTask = nil
            guard self.foreground, self.wantsConnection, self.endpoint == address, self.socket == nil else { return }
            self.startConnection(url: url, secret: secret)
        }
        #endif
    }
    private func startConnection(url: URL, secret: String) {
        guard !secret.isEmpty else { error = "Add the pairing secret in Connection settings."; return }
        wantsConnection = true; retryTask?.cancel(); generation += 1; let current = generation
        cursor.reset(); connectionStatus = "Connecting to Point Guard…"; error = nil
        #if os(iOS)
        // The pinned session that verified this Mac carries the credential; never the shared session.
        guard let session = hostSession else { requirePairing("Pair with your Mac before connecting."); return }
        let request = PiBridgeTrust.socketRequest(url: url, credential: secret, clientId: clientId)
        let task = session.webSocketTask(with: request); task.maximumMessageSize = 4 * 1024 * 1024;
        #else
        var request = URLRequest(url: url); request.setValue("Bearer " + secret, forHTTPHeaderField: "Authorization")
        request.setValue(clientId, forHTTPHeaderField: "X-PointGuard-Client-ID")
        let task = URLSession.shared.webSocketTask(with: request); task.maximumMessageSize = 4 * 1024 * 1024;
        #endif
        socket = task; task.resume()
        receiveTask = Task { [weak self] in
            do {
                while !Task.isCancelled {
                    let message = try await task.receive()
                    guard let self, current == self.generation else { return }
                    let data: Data
                    switch message {
                    case .string(let text): data = Data(text.utf8);
                    case .data(let bytes): data = bytes;
                    @unknown default: throw PiChatError("Unsupported message from bridge.")
                    }
                    let record = try await Task.detached(priority: .userInitiated) { try PiIncomingRecord.decode(data) }
                        .value
                    guard current == self.generation else { return }
                    try self.receive(record)
                }
            } catch {
                guard let self, current == self.generation else { return };
                #if os(iOS)
                self.socketFailed(closeCode: task.closeCode.rawValue, reason: error.localizedDescription)
                #else
                self.connectionLost(error.localizedDescription)
                #endif
            }
        }
        Task { [weak self] in
            guard let self else { return }
            do {
                #if os(iOS)
                // The first permissions broadcast precedes the receipt on the same socket.
                _ = try await self.call("permissions")
                guard current == self.generation else { return }
                if self.canReadPointGuardChat {
                    do { try await self.syncState() } catch where !self.canReadPointGuardChat {
                        // A downgrade can revoke the initial read while leaving the connection open.
                    }
                }
                #else
                try await self.syncState()
                #endif
                guard current == self.generation else { return }
                self.connected = true; self.connectionStatus = "Connected to Point Guard"; self.retryDelay = 2
            } catch { if current == self.generation { self.connectionLost(error.localizedDescription) } }
        }
    }
    func setForeground(_ active: Bool) {
        foreground = active;
        if active {
            if wantsConnection { connect() }
        } else {
            #if os(iOS)
            cancelPairing()
            #endif
            writer.flush(); detach()
            connectionStatus = "Paused on this \(Self.localDevice) · Point Guard continues on your Mac"
        }
    }
    func disconnect() { wantsConnection = false; retryTask?.cancel(); detach(); connectionStatus = "Not connected" }
    private func detach() {
        generation += 1; connectionTask?.cancel(); connectionTask = nil; connected = false; receiveTask?.cancel();
        receiveTask = nil; socket?.cancel(with: .goingAway, reason: nil); socket = nil
        #if os(iOS)
        hostSession?.invalidateAndCancel(); hostSession = nil; hostPin = nil
        #endif
        let outstanding = pending; pending = [:]; for timeout in timeouts.values { timeout.cancel() }; timeouts = [:]
        for continuation in outstanding.values {
            continuation.resume(
                throwing: PiChatError(
                    "Connection interrupted. Delivery may be uncertain. Inspect the conversation before sending again.")
            )
        }
    }
    private func connectionLost(_ reason: String) {
        detach(); connectionStatus = "Connection lost · Point Guard continues on your Mac";
        #if os(iOS)
        error = reason + " Check that PurePoint is running on your Mac and that this iPad is on the same Wi-Fi or Tailscale network."
        #else
        error =
            reason + " Check the Mac bridge, Tailscale, pairing secret, and the bridge address and pairing secret."
        #endif
        guard foreground, wantsConnection else { return }
        let delay = retryDelay; retryDelay = min(retryDelay * 2, 30)
        retryTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: delay * 1_000_000_000); guard !Task.isCancelled else { return };
            self?.connect()
        }
    }
    private func receive(_ incoming: PiIncomingRecord) throws {
        let record: PiWireEnvelope
        switch incoming {
        case .snapshot(let state, let rows): try apply(state, rows: rows); return
        case .envelope(let envelope): record = envelope
        }
        #if os(iOS)
        // A paired device hears its terminals grant. The iPad reaches agents over SSH, never
        // through the bridge, so terminal records are not requested and are ignored.
        if record.type == "permissions" {
            terminalsGrant = record.terminals
            updatePointGuardChatGrant(record.chat)
            return
        }
        if record.type.hasPrefix("terminal.") { return }
        #endif
        switch record.type {
        case "receipt":
            guard let id = record.id, let continuation = pending.removeValue(forKey: id) else { return }
            timeouts.removeValue(forKey: id)?.cancel()
            if record.ok == true {
                continuation.resume(returning: record.data ?? .null)
            } else {
                continuation.resume(throwing: PiChatError(record.error ?? "The Mac rejected this action."))
            }
        case "editor":
            guard canSendPointGuardChat else { return }
            if let id = record.id, !seenEditorIds.contains(id) { seenEditorIds.insert(id); editorOffer = record.text }
        default: throw PiChatError("Unsupported bridge response. Update the app and bridge together.")
        }
    }
    func apply(_ state: PiSnapshot, rows: [PiTranscriptRow]? = nil) throws {
        guard canReadPointGuardChat else { return }
        guard state.version == 1 else {
            throw PiChatError("Unsupported bridge version. Update the app and bridge together.")
        }
        guard cursor.accept(epoch: state.epoch, revision: state.revision) else { return }
        let previous = snapshot?.sessionId ?? lockedDraftSessionId
        let localDraft = draft
        let localAttachments = attachments
        let oldKey = draftKey
        if previous != state.sessionId { saveDraft(); saveAttachmentDraft() }
        if let rows { projectingSnapshot = true; transcriptRows = rows }
        snapshot = state
        lockedDraftSessionId = nil
        projectingSnapshot = false
        let previousCanceled = canceledIdHistory
        for canceled in state.canceled ?? []
        where canceled.clientId == clientId && !seenCanceledIds.contains(canceled.id) {
            submissions.append(
                PiSubmission(
                    id: canceled.id, text: canceled.text, sessionId: canceled.sessionId, status: "Canceled by Stop",
                    recoverable: true, originHost: recoveryHost))
            seenCanceledIds.insert(canceled.id)
        }
        // Refresh the current snapshot's IDs in wire order so older history
        // cannot evict them while the bridge continues including them.
        canceledIdHistory = Self.recentCanceledIds(
            canceledIdHistory + (state.canceled ?? []).filter { $0.clientId == clientId }.map(\.id))
        seenCanceledIds = Set(canceledIdHistory)
        if previousCanceled != canceledIdHistory { saveCanceledIds() }
        if canSendPointGuardChat, let offered = state.editor, !seenEditorIds.contains(offered.id) {
            seenEditorIds.insert(offered.id); editorOffer = offered.text
        }
        if previous != state.sessionId {
            var next = PiDraftState(text: drafts[draftKey] ?? "")
            if previous == nil && !localDraft.isEmpty && next.text != localDraft {
                next.restore(localDraft); drafts.removeValue(forKey: oldKey)
            }
            draft = next.text
            var nextAttachments = attachmentDrafts[draftKey] ?? []
            if previous == nil {
                for file in localAttachments where !nextAttachments.contains(where: { $0.id == file.id }) {
                    nextAttachments.append(file)
                }
                attachmentDrafts.removeValue(forKey: oldKey)
            }
            attachments = nextAttachments
        }
        if let failure = state.error { error = failure }
    }
    private func syncState() async throws {
        let current = generation
        let data = try await call("sync")
        let (state, rows) = try await Task.detached(priority: .userInitiated) {
            let state = try data.decode(PiSnapshot.self)
            return (state, PiTranscriptRows.make(messages: state.messages, tools: state.tools))
        }.value
        guard current == generation else {
            throw PiChatError("Connection changed while refreshing. Reconnect before continuing.")
        }
        try apply(state, rows: rows)
    }
    var canReadPointGuardChat: Bool {
        #if os(iOS)
        return demo || pointGuardChatGrant == "read" || pointGuardChatGrant == "send"
        #else
        return true
        #endif
    }

    var canSendPointGuardChat: Bool {
        #if os(iOS)
        return demo || pointGuardChatGrant == "send"
        #else
        return true
        #endif
    }

    #if os(iOS)
    func updatePointGuardChatGrant(_ grant: String?) {
        let couldRead = canReadPointGuardChat
        let couldSend = canSendPointGuardChat
        pointGuardChatGrant = grant == "read" || grant == "send" ? grant : "off"
        if !canSendPointGuardChat {
            if couldSend { writeRevision &+= 1 }
            editorOffer = nil
        }
        if !canReadPointGuardChat {
            if let current = snapshot?.sessionId {
                lockedDraftSessionId = current
                saveDraft(); saveAttachmentDraft()
            }
            snapshot = nil; browsing = nil; conversations = []; cursor.reset()
        } else if connected && (!couldRead || (!couldSend && canSendPointGuardChat)) {
            let current = generation
            Task { [weak self] in
                guard let self, current == self.generation, self.canReadPointGuardChat else { return }
                do { try await self.syncState() } catch {
                    if current == self.generation && self.canReadPointGuardChat { self.error = error.localizedDescription }
                }
            }
        }
    }
    #endif

    func pointGuardRequest(_ op: String, fields: [String: Any] = [:]) async throws -> PiJSONValue {
        let current = generation
        let value = try await call(op, fields: fields)
        guard current == generation else { throw PiChatError("The Point Guard connection changed.") }
        return value
    }

    private func checkWriteScope(_ scope: WriteScope) throws {
        guard writeScope == scope else {
            throw PiChatError("Point Guard access or conversation changed before sending. Restore the message to try again.")
        }
    }

    private func call(
        _ op: String, fields: [String: Any] = [:], id: String = UUID().uuidString,
        expectedWriteScope: WriteScope? = nil
    ) async throws -> PiJSONValue {
        guard let socket else { throw PiChatError("Connect to Point Guard before sending.") }
        guard pending.count < 16 else {
            throw PiChatError("Too many actions in flight. Wait for Point Guard before trying again.")
        }
        var record = fields; record["version"] = 1
        record["clientId"] = clientId; record["id"] = id; record["op"] = op
        let data = try JSONSerialization.data(withJSONObject: record)
        guard let text = String(data: data, encoding: .utf8) else { throw PiChatError("Could not encode the message.") }
        return try await withCheckedThrowingContinuation { continuation in
            pending[id] = continuation
            timeouts[id] = Task { [weak self] in
                try? await Task.sleep(nanoseconds: 35_000_000_000)
                guard !Task.isCancelled, let self, let continuation = self.pending.removeValue(forKey: id) else {
                    return
                }
                self.timeouts.removeValue(forKey: id);
                continuation.resume(
                    throwing: PiChatError(
                        "No acknowledgement from your Mac. Delivery is uncertain; inspect history before sending again."
                    ))
            }
            Task { [weak self] in
                guard let self, self.pending[id] != nil else { return }
                do {
                    if let expectedWriteScope { try self.checkWriteScope(expectedWriteScope) }
                    try await socket.send(.string(text))
                } catch {
                    guard let continuation = self.pending.removeValue(forKey: id) else { return };
                    self.timeouts.removeValue(forKey: id)?.cancel(); continuation.resume(throwing: error)
                }
            }
        }
    }
    func submit(mode: String) {
        guard canSend else { return }
        send(text: draft, files: attachments, mode: mode, fromDraft: true)
    }
    /// Sends a Point Guard play's prompt, leaving any half-typed draft in place.
    func submit(play text: String, within scope: WriteScope? = nil) {
        if let scope, writeScope != scope {
            error = "Point Guard access or conversation changed before this play was sent. Run the play again."
            return
        }
        guard canSendPlay else {
            if scope != nil { error = "Point Guard got busy. Run the play again once it's free." }
            return
        }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        send(text: text, files: [], mode: "send", fromDraft: false)
    }
    private func send(text: String, files: [PiComposerAttachment], mode: String, fromDraft: Bool) {
        guard let state = snapshot, let scope = writeScope else { return }
        guard submissions.filter({ $0.recoverable || $0.status == "Sending" }).count < 50 else {
            error = "Message recovery is full. Restore or dismiss a saved recovery before sending another message."
            return
        }
        let content: PiComposerPayload
        do { content = try PiComposerPayload.make(text: text, attachments: files) } catch {
            self.error = error.localizedDescription; return
        }
        guard content.images.isEmpty || demo || state.capabilities?.contains("images") == true else {
            error = "Restart the updated Mac bridge before sending images."; return
        }
        let id = UUID().uuidString
        submissions.append(
            PiSubmission(
                id: id, text: text, sessionId: state.sessionId, status: "Sending", recoverable: false,
                attachments: files, originHost: recoveryHost));
        if fromDraft { draft = ""; attachments = [] }
        Task {
            // Hydration and confirmed persistence precede any transmission, while
            // the composer remains editable. Sending receipts cannot be dismissed.
            await recoveryTask?.value
            let receipts = submissions
            let save = confirmSubmissionSave
            do {
                try await writer.writeAndConfirm { try save(receipts) }
            } catch {
                let guidance =
                    "Message not sent: could not save recovery on this \(Self.localDevice). Free storage, then restore the saved message and try again. Keep the app open to retain its text and files."
                updateSubmission(id, status: guidance, recoverable: true); self.error = guidance
                return
            }
            do {
                try checkWriteScope(scope)
                if demo {
                    await demoReply(content.message); updateSubmission(id, status: "Accepted", recoverable: false);
                    return
                }
                let data = try await call(
                    "send",
                    fields: ["epoch": state.epoch, "text": content.message, "mode": mode, "images": content.images],
                    id: id, expectedWriteScope: scope)
                let disposition = data["disposition"].text ?? "accepted"
                updateSubmission(
                    id,
                    status: disposition == "queued"
                        ? "Queued" : disposition == "handled" ? "Handled by extension" : "Accepted", recoverable: false)
            } catch {
                updateSubmission(id, status: error.localizedDescription, recoverable: true);
                self.error = error.localizedDescription
            }
        }
    }
    private func updateSubmission(_ id: String, status: String, recoverable: Bool) {
        if let i = submissions.firstIndex(where: { $0.id == id }) {
            var item = submissions[i]; item.status = status; item.recoverable = recoverable
            submissions[i] = item
        }
    }
    func restore(_ submission: PiSubmission, within scope: WriteScope) {
        // Apply and consume together on the main actor, using the current saved receipt.
        guard writeScope == scope,
              let saved = submissions.first(where: { $0.id == submission.id }),
              canRestore(saved)
        else { return }
        let files = (saved.attachments ?? []).filter { file in !attachments.contains(where: { $0.id == file.id }) }
        guard attachments.count + files.count <= 4,
            (attachments + files).reduce(0, { $0 + $1.data.count }) <= 512 * 1024
        else { error = "Remove a draft attachment before restoring these files."; return }
        var state = PiDraftState(text: draft); state.restore(saved.text); draft = state.text; attachments += files
        submissions.removeAll { $0.id == saved.id }
    }
    func dismissSubmission(_ id: String) {
        guard canSendPointGuardChat else { return }
        guard submissions.first(where: { $0.id == id })?.status != "Sending" else {
            error = "Wait for this message's delivery result before dismissing it."; return
        }
        submissions.removeAll { $0.id == id }
    }
    func useEditorOffer() {
        guard let offer = editorOffer else { return }; var state = PiDraftState(text: draft); state.restore(offer);
        draft = state.text; editorOffer = nil
    }
    func stop() async -> Bool {
        guard canSendPointGuardChat else { return false }
        guard let state = snapshot, let run = state.runId else { return !busy }
        do {
            _ = try await call("stop", fields: ["epoch": state.epoch, "runId": run])
            try await syncState(); return true
        } catch { self.error = error.localizedDescription; return false }
    }
    func loadConversations() async {
        guard canReadPointGuardChat else { return }
        let current = generation
        if demo { conversations = [PiConversation(id: "previous", title: "A previous thought", date: nil)]; return }
        do {
            let value = try await call("sessions")["sessions"];
            let items = try await Task.detached(priority: .userInitiated) {
                try value.decode([PiConversation].self)
            }.value
            if current == generation, canReadPointGuardChat { conversations = items }
        } catch { self.error = error.localizedDescription }
    }
    func browse(_ conversation: PiConversation) async {
        await browse(conversation) { sessionId in
            let value = try await call("history", fields: ["sessionId": sessionId])
            return try await Task.detached(priority: .userInitiated) { try value.decode(PiHistory.self) }.value
        }
    }

    func browse(_ conversation: PiConversation, loadHistory: (String) async throws -> PiHistory) async {
        guard canReadPointGuardChat else { return }
        let current = generation
        let request = UUID()
        latestBrowse = request
        if demo {
            browsing = PiHistory(
                sessionId: conversation.id, title: conversation.title,
                messages: [PiChatMessage(id: "old", role: "assistant", text: "There is room here for a fresh idea.")])
            return
        }
        do {
            let history = try await loadHistory(conversation.id)
            guard latestBrowse == request, current == generation, canReadPointGuardChat else { return }
            browsing = history
        } catch {
            guard latestBrowse == request, current == generation, canReadPointGuardChat else { return }
            self.error = error.localizedDescription
        }
    }
    func changeSession(to id: String? = nil, stopFirst: Bool = false) async {
        guard canSendPointGuardChat, !changingSession, let state = snapshot else { return }; changingSession = true;
        defer { changingSession = false }
        if busy { guard stopFirst, await stop() else { return } }
        guard canSendPointGuardChat else { return }
        do {
            var fields: [String: Any] = ["epoch": state.epoch]; if let id { fields["sessionId"] = id }
            _ = try await call(id == nil ? "new" : "resume", fields: fields)
            try await syncState(); browsing = nil
        } catch { self.error = error.localizedDescription }
    }
    func answer(
        _ dialog: PiExtensionDialog, value: String? = nil, optionId: String? = nil, confirmed: Bool? = nil,
        cancelled: Bool = false
    ) async {
        guard canSendPointGuardChat, let state = snapshot,
              state.dialogs.contains(where: { $0.id == dialog.id }) else { return }
        var fields: [String: Any] = ["epoch": state.epoch, "dialogId": dialog.id, "cancelled": cancelled];
        if let optionId { fields["optionId"] = optionId }; if let value { fields["value"] = value };
        if let confirmed { fields["confirmed"] = confirmed }
        do { _ = try await call("answer", fields: fields) } catch { self.error = error.localizedDescription }
    }
    func exploreDemo() {
        disconnect(); demo = true; connected = true; connectionStatus = "Preview"; error = nil; cursor.reset()
        snapshot = PiSnapshot(
            version: 1, epoch: "preview", revision: 1, busy: false, sessionId: "preview", title: "PurePoint",
            messages: [PiChatMessage(id: "welcome", role: "assistant", text: "What would you like to work on?")],
            tools: [], queue: [], dialogs: [], notices: [])
    }
    private func demoReply(_ text: String) async {
        guard let old = snapshot else { return }
        let demoGeneration = generation
        let messages = old.messages + [PiChatMessage(id: UUID().uuidString, role: "user", text: text)]
        snapshot = PiSnapshot(
            version: 1, epoch: old.epoch, revision: old.revision + 1, busy: true, runId: "preview-run",
            sessionId: old.sessionId, title: old.title, messages: messages,
            tools: [
                PiToolActivity(id: "demo-tool", name: "read", state: "running", text: "Reading the project notes…")
            ], queue: [], dialogs: [], notices: [])
        try? await Task.sleep(nanoseconds: 800_000_000)
        guard demo, generation == demoGeneration else { return }
        snapshot = PiSnapshot(
            version: 1, epoch: old.epoch, revision: old.revision + 2, busy: false, sessionId: old.sessionId,
            title: old.title,
            messages: messages + [
                PiChatMessage(
                    id: UUID().uuidString, role: "assistant",
                    text:
                        "I’ve read the project notes. Here’s the next step.\n\n```swift\nlet nextStep = \"Build something useful\"\n```"
                )
            ], tools: [PiToolActivity(id: "demo-tool", name: "read", state: "finished", text: "Project notes read.")],
            queue: [], dialogs: [], notices: [])
    }
}

#if os(iOS)
/// One address of a paired Mac that completed the pinned TLS handshake.
nonisolated struct PiPinnedRoute: Sendable {
    let session: URLSession
    let pin: PinnedHostSession
}

/// The iPad is a paired client of a Mac's bridge: QR enrollment, then pinned WSS with the
/// device credential, exactly as the iPhone app connects (IPAD-011, REQ-IPAD-032–036).
extension PiChatModel {
    func pair(_ code: PiEnrollmentCode) {
        guard code.isCurrent() else { pairingError = "This QR expired. Create a new code on your Mac."; return }
        pairingTask?.cancel(); pairingGeneration += 1; trustWriter.advance(to: pairingGeneration)
        let attempt = pairingGeneration
        let bridge = bridge
        let writer = trustWriter
        pairing = true; pairingError = nil
        pairingTask = Task { [weak self] in
            var session: URLSession?
            do {
                // Find an address of the Mac that completes the pinned handshake, then enroll only
                // there: the one-time token never reaches more than one address.
                let route = try await EndpointRace.first(
                    of: code.allEndpoints,
                    attempt: { candidate in
                        let pin = PinnedHostSession(endpoint: candidate, certificateSHA256: code.certificateSHA256)
                        let connection = pin.makeSession()
                        do {
                            try await bridge.probe(candidate, connection)
                            return PiPinnedRoute(session: connection, pin: pin)
                        } catch {
                            connection.invalidateAndCancel()
                            throw PiBridgeTrust.failure(error, endpoint: candidate, pin: pin)
                        }
                    }, discard: { $0.session.invalidateAndCancel() })
                session = route.value.session
                // A pairing cancelled during the race must not spend the one-time token.
                guard !Task.isCancelled, attempt == self?.pairingGeneration else {
                    session?.invalidateAndCancel(); return
                }
                let saved: TrustedHost
                do { saved = try await bridge.enroll(code, route.endpoint, route.value.session) } catch {
                    throw PiBridgeTrust.failure(error, endpoint: route.endpoint, pin: route.value.pin)
                }
                session?.invalidateAndCancel()
                guard saved.valid, saved.endpoint == code.endpoint, saved.allEndpoints == code.allEndpoints,
                    saved.hostId == code.hostId, saved.certificateSHA256 == code.certificateSHA256
                else { throw TrustFailure("The Mac returned mismatched device trust. Scan a new QR code.") }
                guard let self, !Task.isCancelled, attempt == self.pairingGeneration else { return }
                try await writer.commit(saved, generation: attempt)
                guard !Task.isCancelled, attempt == self.pairingGeneration, writer.accept(generation: attempt) else {
                    return
                }
                self.pairing = false; self.pairingTask = nil
                self.pairedMacsUnavailable = false
                let machine = self.pairedMacs.remember(
                    hostId: saved.hostId, endpoint: saved.endpoint, endpoints: saved.allEndpoints)
                self.activate(machine)
                self.pairingCompletions += 1
            } catch {
                session?.invalidateAndCancel()
                guard let self, attempt == self.pairingGeneration else { return }
                switch (error as? EndpointFailure)?.kind {
                case .pinMismatch?:
                    self.pairingError = "Mac certificate does not match this QR. Scan a new code deliberately."
                case .unreachable?:
                    self.pairingError =
                        "Pairing failed. " + error.localizedDescription
                        + " Keep this iPad on the same Wi-Fi or Tailscale network as your Mac, then create a new QR code."
                default:
                    self.pairingError =
                        "Pairing failed. " + error.localizedDescription
                        + " Create a new Mac QR code; enrollment is never replayed."
                }
                self.pairing = false; self.pairingTask = nil
            }
        }
    }

    func cancelPairing() {
        pairingTask?.cancel(); pairingGeneration += 1; trustWriter.advance(to: pairingGeneration)
        pairingTask = nil; pairing = false; pairingError = nil
    }

    /// Switches to a saved Mac and reconnects with its stored trust.
    func selectMac(_ id: String) {
        guard let machine = pairedMacs.machines.first(where: { $0.id == id }) else { return }
        cancelPairing()
        pairedMacs.selectedId = machine.id
        activate(machine)
    }

    func renameMac(_ id: String, name: String) {
        pairedMacs.rename(id, to: name); pairedMacs.save(defaults.value)
    }

    /// Removes the Mac and its device credential from this iPad. The Mac still lists the device
    /// until it is revoked there.
    func forgetMac(_ id: String) {
        guard let machine = pairedMacs.machines.first(where: { $0.id == id }) else { return }
        let wasSelected = pairedMacs.selectedId == id
        if wasSelected { disconnect() }
        do { try trustStore.remove(machine.endpoint) } catch { self.error = error.localizedDescription; return }
        pairedMacs.forget(id); pairedMacs.save(defaults.value)
        if wasSelected {
            if let next = pairedMacs.selected { activate(next) } else { activate(nil) }
        }
    }

    private func activate(_ machine: PiPairedMac?) {
        saveDraft(); saveAttachmentDraft(); disconnect()
        endpoint = machine?.endpoint ?? ""; pairedMacs.save(defaults.value)
        lockedDraftSessionId = nil
        snapshot = nil; conversations = []; browsing = nil; editorOffer = nil; terminalsGrant = nil
        pointGuardChatGrant = nil
        repairRequired = false; error = nil
        draft = drafts[draftKey] ?? ""; attachments = attachmentDrafts[draftKey] ?? []; demo = false
        guard machine != nil else { return }
        wantsConnection = true; connect()
    }

    /// Loads the selected Mac's trust, pins its certificate and verifies the device before the
    /// credential reaches the WSS endpoint. A Mac that requires re-pairing never reconnects on its
    /// own, not even from a pending retry; pairing or choosing a Mac clears that state.
    fileprivate func connectPairedMac() {
        guard !pairedMacsUnavailable, !repairRequired, connectionTask == nil else { return }
        guard PiConnectionAddress.url(endpoint)?.scheme == "wss" else {
            if !endpoint.isEmpty { requirePairing("Saved Mac address is invalid. Scan a new Mac QR code.") }
            return
        }
        wantsConnection = true; retryTask?.cancel()
        let address = endpoint
        let store = trustStore
        let bridge = bridge
        let writer = trustWriter
        generation += 1; let current = generation
        connectionStatus = "Connecting to your Mac…"
        connectionTask = Task { [weak self] in
            await self?.recoveryTask?.value
            await writer.drain()
            var session: URLSession?
            do {
                let loaded = try await Task.detached(priority: .userInitiated) { try store.load(address) }.value
                guard let saved = loaded else { throw TrustFailure("No saved device trust. Scan a new Mac QR code.") }
                guard let self, !Task.isCancelled, current == self.generation else { return }
                guard saved.valid, saved.endpoint == address else {
                    throw TrustFailure("Saved Mac trust is invalid. Scan a new QR code deliberately.")
                }
                if let selected = self.pairedMacs.selected, selected.id != saved.hostId {
                    throw TrustFailure("Selected Mac identity changed. Scan a new QR code deliberately.")
                }
                // Every saved address races (LANP-5); the first to pass the pin and verify this
                // device wins, and the rest are cancelled.
                let route = try await EndpointRace.first(
                    of: saved.allEndpoints,
                    pairedAt: saved.endpoint,
                    attempt: { candidate in
                        let pin = PinnedHostSession(endpoint: candidate, certificateSHA256: saved.certificateSHA256)
                        let connection = pin.makeSession()
                        do {
                            try await bridge.verify(saved, candidate, connection)
                            return PiPinnedRoute(session: connection, pin: pin)
                        } catch {
                            connection.invalidateAndCancel()
                            throw PiBridgeTrust.failure(error, endpoint: candidate, pin: pin)
                        }
                    }, discard: { $0.session.invalidateAndCancel() })
                let connection = route.value.session
                session = connection
                guard let url = PiConnectionAddress.url(route.endpoint) else {
                    throw TrustFailure("Saved Mac trust is invalid. Scan a new QR code deliberately.")
                }
                guard !Task.isCancelled, current == self.generation, self.foreground, self.wantsConnection,
                    self.endpoint == address
                else { connection.invalidateAndCancel(); return }
                self.connectionTask = nil; self.clientId = saved.clientId
                self.hostSession = connection; self.hostPin = route.value.pin
                self.startConnection(url: url, secret: saved.credential)
            } catch {
                session?.invalidateAndCancel()
                guard let self, !Task.isCancelled, current == self.generation else { return }
                self.connectionTask = nil
                switch (error as? EndpointFailure)?.kind {
                case .pinMismatch?: self.requirePairing("Mac certificate changed. Scan a new QR code deliberately.")
                case .trust?: self.requirePairing(error.localizedDescription)
                default:
                    if error is TrustFailure {
                        self.requirePairing(error.localizedDescription)
                    } else {
                        self.connectionLost(error.localizedDescription)
                    }
                }
            }
        }
    }

    /// A revoked device (close 4001) or a changed certificate needs a new QR; anything else retries.
    func socketFailed(closeCode: Int, reason: String) {
        if PiBridgeTrust.requiresRepair(closeCode: closeCode, identityRejected: hostPin?.identityRejected == true) {
            requirePairing("Mac trust changed or this iPad was revoked. Scan a new QR code deliberately.")
        } else {
            connectionLost(reason)
        }
    }

    /// Stops reconnecting until the user pairs again from a fresh QR (REQ-IPAD-034).
    fileprivate func requirePairing(_ reason: String) {
        wantsConnection = false; retryTask?.cancel(); detach()
        repairRequired = true; terminalsGrant = nil
        updatePointGuardChatGrant(nil)
        connectionStatus = "Re-pair with your Mac"; error = reason
    }

    fileprivate func observeLifecycle() {
        let center = NotificationCenter.default
        _ = center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) {
            [weak self] _ in MainActor.assumeIsolated { self?.setForeground(false) }
        }
        _ = center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main) {
            [weak self] _ in MainActor.assumeIsolated { self?.setForeground(true) }
        }
    }

    /// Simulator pairing without a camera (DEBUG): `-PUDebugPointGuardPairingCode '<QR JSON>'` takes
    /// the same path as a scanned code.
    fileprivate func pairFromLaunchArguments() {
        #if DEBUG
        guard let text = DebugLaunchArguments.current.pointGuardPairingCode else { return }
        if let code = PiEnrollmentCode.parse(text) { pair(code) }
        else { pairingError = "The launch pairing code is expired or invalid." }
        #endif
    }
}
#endif

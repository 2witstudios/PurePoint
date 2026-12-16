import Foundation
import SwiftUI

// UserDefaults is thread-safe; the immutable reference is shared with the utility writer.
private struct RecoveryPreferences: @unchecked Sendable { let value: UserDefaults }

/// The Point Guard chat of the computer this iPhone has open over its mesh device session (C47).
/// The session is the transport: `open` hands it over, `end` takes it away, `receive(event:)` gets
/// its events. Chat state, drafts and message recovery are kept per computer (`host`).
@MainActor final class ChatModel: ObservableObject {
    /// The device session as the chat shows it.
    enum SessionState: Equatable { case none, connecting, open, failed(String) }

    @Published var snapshot: Snapshot? {
        didSet {
            if oldValue?.sessionId != snapshot?.sessionId || oldValue?.epoch != snapshot?.epoch {
                writeRevision &+= 1
            }
            if !projectingSnapshot, let snapshot {
                transcriptRows = TranscriptRows.make(messages: snapshot.messages, tools: snapshot.tools)
            } else if snapshot == nil {
                transcriptRows = []
            }
        }
    }
    private(set) var transcriptRows: [TranscriptRow] = []
    /// Point Guard is reachable: the session is open, its computer serves Point Guard, and it synced.
    @Published var connected = false
    /// Mirrors the chat access the host derives from this device's grants; the bridge enforces it.
    @Published private(set) var chatGrant: ChatGrant = .off
    /// The device session, for the status line.
    @Published private(set) var session = SessionState.none
    /// The open computer's name.
    @Published private(set) var computerName: String?
    /// Whether the open session's computer serves Point Guard (`DeviceFeature.pointGuard`).
    @Published private(set) var served = false
    @Published var error: String?
    @Published var draft = "" { didSet { saveDraft() } }
    @Published var attachments: [ComposerAttachment] = [] { didSet { saveAttachmentDraft() } }
    @Published var submissions: [Submission] = [] {
        didSet {
            if !normalizingSubmissions {
                if submissions.filter({ $0.recoverable || $0.status == "Sending" || $0.status == "Queued" }).count > 50 {
                    error = "Message recovery is full. Older recovery receipts could not be retained; inspect native history before sending again. Restore or dismiss saved recovery to make room."
                }
                normalizingSubmissions = true
                submissions = Self.retainedSubmissions(submissions)
                normalizingSubmissions = false
                saveSubmissions()
            }
        }
    }
    @Published var conversations: [PointGuardConversation] = []
    @Published var browsing: History?
    @Published var editorOffer: String?
    @Published var changingSession = false
    /// The computer whose chat is shown: `mesh:<mesh>/<computer>`, empty before the first session.
    private(set) var hostKey = ""
    private var selectionGeneration = 0
    var selectionToken: Int { selectionGeneration }
    func isSelected(_ token: Int) -> Bool { token == selectionGeneration }
    private var switchingHost = false
    private var hostSubmissions: [String: [Submission]] = [:]
    private var hostCanceledIds: [String: [String]] = [:]
    private var cachedSnapshots: [String: Snapshot] = [:]
    // Chat access is per computer; one last seen at Off never shows cached chat.
    private var hostChatGrants: [String: ChatGrant] = [:]
    private var hostEditorOffers: [String: String] = [:]
    private var hostEditorIds: [String: Set<String>] = [:]
    private var hostSessions: [String: String] = [:]

    private var request: AgentControlModel.Request?
    /// The last session event being applied; the next waits for it.
    private var lastEvent: Task<Void, Never>?
    private var drafts: [String: String] = [:]
    private var attachmentDrafts: [String: [ComposerAttachment]] = [:]
    private let writer = CoalescedWriter()
    private var recoveryTask: Task<Void, Never>?
    private var recoveryLoaded = false
    private var recoveryFailed = false
    private var normalizingSubmissions = false
    private var projectingSnapshot = false
    private var cursor = SnapshotCursor()
    private var seenEditorIds = Set<String>()
    private var canceledIdHistory: [String] = []
    private var seenCanceledIds = Set<String>()
    /// Bumped by every session open and end: work started under an earlier one is dropped.
    private var generation = 0
    var demo = false
    var busy: Bool { snapshot?.busy ?? false }
    var canSend: Bool { connected && chatGrant.canSend && !recoveryFailed && snapshot?.error == nil && (!demo || !busy) && !changingSession && (!busy || attachments.isEmpty) && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty) }
    var draftKey: String { hostKey + ":" + (snapshot?.sessionId ?? hostSessions[hostKey] ?? "local") }
    var recoverable: [Submission] { submissions.filter(canRestore) }

    var dismissibleRecoveries: [Submission] {
        guard chatGrant.canSend, browsing == nil else { return [] }
        return submissions.filter { $0.recoverable && $0.status != "Sending" }
    }

    func canRestore(_ submission: Submission) -> Bool {
        chatGrant.canSend && browsing == nil && snapshot?.sessionId == submission.sessionId
            && submission.recoverable && submission.status != "Sending"
    }

    struct WriteScope: Equatable {
        let connection: Int
        let revision: Int
    }

    private var writeRevision = 0
    var writeScope: WriteScope? {
        guard chatGrant.canSend else { return nil }
        return WriteScope(connection: generation, revision: writeRevision)
    }

    /// This device's member ID on the open session; cancellations it queued carry it.
    private(set) var clientId = ""

    private let defaults: RecoveryPreferences
    private let recoveryDirectory: URL?
    private let recoverySaver: @Sendable ([String: [Submission]]) throws -> Void

    init(defaults: UserDefaults = .standard,
         recoveryLoader: (@Sendable () async throws -> ([String: [ComposerAttachment]], [String: [Submission]]))? = nil,
         recoverySaver: (@Sendable ([String: [Submission]]) throws -> Void)? = nil,
         recoveryDirectory: URL? = nil) {
        self.recoveryDirectory = recoveryDirectory
        self.recoverySaver = recoverySaver ?? {
            try LocalRecoveryStore.save($0, name: "host-submissions-v1", directory: recoveryDirectory)
        }
        let defaults = RecoveryPreferences(value: defaults)
        self.defaults = defaults
        hostSessions = defaults.value.dictionary(forKey: "pg.hostSessions") as? [String: String] ?? [:]
        hostCanceledIds = defaults.value.dictionary(forKey: "pg.hostCanceledIds") as? [String: [String]] ?? [:]
        drafts = defaults.value.dictionary(forKey: "pg.drafts") as? [String: String] ?? [:]
        recoveryTask = Task { [weak self] in
            do {
                let saved: ([String: [ComposerAttachment]], [String: [Submission]])
                if let recoveryLoader { saved = try await recoveryLoader() }
                else { saved = try await Task.detached(priority: .utility) {
                    let receipts = try LocalRecoveryStore.read("host-submissions-v1", as: [String: [Submission]].self, directory: recoveryDirectory) ?? [:]
                    return (try LocalRecoveryStore.read("attachment-drafts", as: [String: [ComposerAttachment]].self, directory: recoveryDirectory) ?? [:], receipts)
                }.value }
                guard let self else { return }
                // Edits made while loading always win over saved recovery.
                self.attachmentDrafts = saved.0.merging(self.attachmentDrafts) { _, current in current }
                for (key, items) in saved.1 {
                    let current = self.hostSubmissions[key] ?? (key == self.hostKey ? self.submissions : [])
                    let currentIds = Set(current.map(\.id))
                    self.hostSubmissions[key] = Self.retainedSubmissions(items.filter { !currentIds.contains($0.id) }.map { item in
                        var item = item
                        if item.status == "Sending" { item.status = "Delivery uncertain · Inspect history on the computer"; item.recoverable = true }
                        return item
                    } + current)
                }
                self.submissions = self.hostSubmissions[self.hostKey] ?? self.submissions
                self.attachments = self.attachmentDrafts[self.draftKey] ?? self.attachments
                self.recoveryLoaded = true
                self.saveSubmissions(); self.saveAttachmentDraft()
            } catch {
                self?.recoveryFailed = true
                self?.error = "Could not open saved message recovery. Keep this phone’s local data and resolve its storage issue before sending."
            }
        }
    }

    // MARK: - The device session

    /// A session to `host` opened. Its computer serves Point Guard when `pointGuard` is set;
    /// requests go out as `clientId`.
    func open(host: String, clientId: String, pointGuard: Bool, request: @escaping AgentControlModel.Request) {
        demo = false
        if host != hostKey { select(host: host) }
        detach()
        self.clientId = clientId; self.request = request; served = pointGuard; session = .open
        guard pointGuard else { return }
        let current = generation
        Task { [weak self] in
            guard let self else { return }
            do {
                await self.recoveryTask?.value
                guard current == self.generation else { return }
                // Chat access first: a computer that has it Off answers no sync.
                let grants = try await request("permissions", [:])
                guard current == self.generation else { return }
                self.applyChatGrant(ChatGrant.from(grants["chat"].text), resync: false)
                if self.chatGrant.canRead { try await self.syncState() }
                guard current == self.generation else { return }
                self.connected = true
            } catch { if current == self.generation { self.error = error.localizedDescription } }
        }
    }

    /// The session to `host` ended.
    func end(host: String) {
        guard host == hostKey, request != nil else { return }
        detach(); served = false
    }

    /// The session's state and computer, for the status line.
    func show(_ state: SessionState, computer: String?) {
        session = state; computerName = computer
        if state != .open { served = false }
    }

    /// An event the session delivered: snapshots, chat access and editor offers are the chat's.
    func receive(event bytes: Data) {
        guard served, request != nil else { return }
        let current = generation
        // Decoding runs off the main actor; events still apply in the order they arrived.
        let decoding = Task.detached(priority: .userInitiated) { try? IncomingRecord.decode(bytes) }
        let previous = lastEvent
        lastEvent = Task { [weak self] in
            let record = await decoding.value
            await previous?.value
            guard let record, let self, current == self.generation else { return }
            do { try self.receive(record) } catch { self.error = error.localizedDescription }
        }
    }

    private func receive(_ incoming: IncomingRecord) throws {
        switch incoming {
        case .snapshot(let state, let rows): try apply(state, rows: rows)
        case .envelope(let record):
            switch record.type {
            case "permissions": applyChatGrant(ChatGrant.from(record.chat), resync: true)
            case "editor": if let id = record.id, !seenEditorIds.contains(id) { seenEditorIds.insert(id); editorOffer = record.text }
            default: break  // The agent model's: terminal and browser events.
            }
        }
    }

    /// A downgrade hides chat content at once; regaining read access fetches the current conversation.
    func applyChatGrant(_ grant: ChatGrant, resync: Bool) {
        let previous = chatGrant
        chatGrant = grant
        if previous.canSend && !grant.canSend { writeRevision &+= 1; editorOffer = nil }
        hostChatGrants[hostKey] = grant
        if !grant.canRead {
            saveDraft(); saveAttachmentDraft(); snapshot = nil; cursor.reset(); editorOffer = nil; browsing = nil; conversations = []
            cachedSnapshots[hostKey] = nil; hostEditorOffers[hostKey] = nil
        } else if resync && !previous.canRead && connected {
            let current = generation
            Task { [weak self] in
                do { try await self?.syncState() } catch { if let self, current == self.generation { self.error = error.localizedDescription } }
            }
        }
    }

    func setForeground(_ active: Bool) {
        if !active { writer.flush() }
    }

    /// Shows `host`'s chat: what this phone kept of it, until its session syncs.
    private func select(host: String) {
        saveActiveHost()
        selectionGeneration += 1; switchingHost = true
        hostKey = host
        chatGrant = hostChatGrants[host] ?? .off
        snapshot = chatGrant.canRead ? cachedSnapshots[host] : nil; cursor.reset(); conversations = []; browsing = nil
        editorOffer = chatGrant.canRead ? hostEditorOffers[host] : nil
        seenEditorIds = hostEditorIds[host] ?? []; changingSession = false; error = nil
        canceledIdHistory = Self.recentCanceledIds(hostCanceledIds[host] ?? [])
        seenCanceledIds = Set(canceledIdHistory)
        submissions = hostSubmissions[host] ?? []
        draft = drafts[draftKey] ?? ""; attachments = attachmentDrafts[draftKey] ?? []
        switchingHost = false; saveSubmissions()
    }

    private func saveActiveHost() {
        guard !hostKey.isEmpty else { return }
        saveDraft(); saveAttachmentDraft(); saveSubmissions(); saveCanceledIds()
        hostEditorIds[hostKey] = seenEditorIds
        hostEditorOffers[hostKey] = chatGrant.canRead ? editorOffer : nil
        hostChatGrants[hostKey] = chatGrant
        if !chatGrant.canRead { cachedSnapshots[hostKey] = nil } else if let state = snapshot {
            cachedSnapshots[hostKey] = Snapshot(version: state.version, epoch: state.epoch, revision: state.revision, busy: false, sessionId: state.sessionId, title: state.title, messages: state.messages, tools: state.tools, queue: [], dialogs: [], notices: [], capabilities: state.capabilities)
        }
    }

    /// Drops the transport. Requests in flight fail with the session's channel; answers that still
    /// arrive for an earlier generation are dropped.
    private func detach() {
        generation += 1; connected = false; request = nil; cursor.reset()
    }

    private static func recentCanceledIds(_ ids: [String]) -> [String] {
        var seen = Set<String>()
        return Array(ids.reversed().filter { seen.insert($0).inserted }.prefix(1000).reversed())
    }
    private func saveCanceledIds() {
        hostCanceledIds[hostKey] = canceledIdHistory
        let ids = hostCanceledIds
        let defaults = defaults
        writer.schedule(key: "canceled") { defaults.value.set(ids, forKey: "pg.hostCanceledIds") }
    }
    private func saveDraft() {
        guard !switchingHost else { return }
        drafts[draftKey] = String(draft.prefix(65536))
        if drafts.keys.filter({ $0.hasPrefix(hostKey + ":") }).count > 100 { drafts.removeValue(forKey: drafts.keys.first(where: { $0.hasPrefix(hostKey + ":") && $0 != draftKey }) ?? "") }
        let value = drafts
        let defaults = defaults
        writer.schedule(key: "drafts") { defaults.value.set(value, forKey: "pg.drafts") }
    }
    private static func retainedSubmissions(_ items: [Submission]) -> [Submission] {
        // In-flight sends outrank recovery, which outranks settled receipts. Within
        // each priority retain the newest, then preserve chronological display order.
        func priority(_ item: Submission) -> Int { item.status == "Sending" ? 2 : (item.recoverable || item.status == "Queued") ? 1 : 0 }
        let kept = Set(items.indices.sorted {
            let left = priority(items[$0]), right = priority(items[$1])
            return left == right ? $0 > $1 : left > right
        }.prefix(50))
        return items.enumerated().compactMap { index, item in
            guard kept.contains(index) else { return nil }
            var item = item
            if !item.recoverable && item.status != "Sending" && item.status != "Queued" { item.attachments = nil }
            return item
        }
    }
    private func saveSubmissions() {
        guard !switchingHost else { return }
        hostSubmissions[hostKey] = submissions
        guard recoveryLoaded else { return }
        let value = hostSubmissions
        let token = selectionGeneration
        let save = recoverySaver
        writer.schedule(key: "submissions") { [weak self] in
            do { try save(value) }
            catch { Task { @MainActor [weak self] in
                if self?.isSelected(token) == true && self?.error?.hasPrefix("Message not sent:") != true { self?.error = "Could not save message recovery on this phone." }
            } }
        }
    }
    private func saveAttachmentDraft() {
        guard !switchingHost else { return }
        attachmentDrafts[draftKey] = attachments
        while attachmentDrafts.keys.filter({ $0.hasPrefix(hostKey + ":") }).count > 10, let key = attachmentDrafts.keys.first(where: { $0.hasPrefix(hostKey + ":") && $0 != draftKey }) { attachmentDrafts.removeValue(forKey: key) }
        guard recoveryLoaded else { return }
        let value = attachmentDrafts
        let directory = recoveryDirectory
        let token = selectionGeneration
        writer.schedule(key: "attachments") { [weak self] in
            do { try LocalRecoveryStore.save(value, name: "attachment-drafts", directory: directory) }
            catch { Task { @MainActor [weak self] in if self?.isSelected(token) == true { self?.error = "Could not save attachments on this phone. Keep the app open until sending." } } }
        }
    }
    func addAttachment(_ file: ComposerAttachment) {
        guard attachments.count < 4, attachments.reduce(file.data.count, { $0 + $1.data.count }) <= 512 * 1024 else { error = "Attach up to four files, totaling 512 KiB after preparation."; return }
        attachments.append(file)
    }

    @discardableResult
    func completeAttachmentImport(_ file: ComposerAttachment, within scope: WriteScope) -> Bool {
        guard writeScope == scope else { return false }
        addAttachment(file)
        return true
    }

    func apply(_ state: Snapshot, rows: [TranscriptRow]? = nil) throws {
        guard chatGrant.canRead else { return }
        guard state.version == 1 else { throw MobileError("Unsupported bridge version. Update the app and bridge together.") }
        guard cursor.accept(epoch: state.epoch, revision: state.revision) else { return }
        let previous = snapshot?.sessionId ?? hostSessions[hostKey]
        let localDraft = draft
        let localAttachments = attachments
        let oldKey = draftKey
        if previous != state.sessionId { saveDraft(); saveAttachmentDraft() }
        if let rows { projectingSnapshot = true; transcriptRows = rows }
        snapshot = state
        hostSessions[hostKey] = state.sessionId
        defaults.value.set(hostSessions, forKey: "pg.hostSessions")
        projectingSnapshot = false
        let previousCanceled = canceledIdHistory
        for canceled in state.canceled ?? [] where canceled.clientId == clientId && !seenCanceledIds.contains(canceled.id) {
            submissions.append(Submission(id: canceled.id, text: canceled.text, sessionId: canceled.sessionId, status: "Canceled by Stop", recoverable: true, clientId: canceled.clientId))
            seenCanceledIds.insert(canceled.id)
        }
        // Refresh the current snapshot's IDs in wire order so older history
        // cannot evict them while the bridge continues including them.
        canceledIdHistory = Self.recentCanceledIds(canceledIdHistory + (state.canceled ?? []).filter { $0.clientId == clientId }.map(\.id))
        seenCanceledIds = Set(canceledIdHistory)
        if previousCanceled != canceledIdHistory { saveCanceledIds() }
        if let offered = state.editor, !seenEditorIds.contains(offered.id) { seenEditorIds.insert(offered.id); editorOffer = offered.text }
        if previous != state.sessionId {
            var next = DraftState(text: drafts[draftKey] ?? "")
            if previous == nil && !localDraft.isEmpty && next.text != localDraft { next.restore(localDraft); drafts.removeValue(forKey: oldKey) }
            draft = next.text
            var nextAttachments = attachmentDrafts[draftKey] ?? []
            if previous == nil {
                for file in localAttachments where !nextAttachments.contains(where: { $0.id == file.id }) { nextAttachments.append(file) }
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
            let state = try data.decode(Snapshot.self)
            return (state, TranscriptRows.make(messages: state.messages, tools: state.tools))
        }.value
        guard current == generation else { throw MobileError("Connection changed while refreshing. Reconnect before continuing.") }
        try apply(state, rows: rows)
    }
    /// Requests on the pinned connection to the selected computer.
    func pointGuardRequest(_ op: String, fields: [String: Any] = [:]) async throws -> JSONValue {
        let current = generation
        guard chatGrant.canRead else { throw MobileError("Point Guard access is off on this phone.") }
        let result = try await call(op, fields: fields)
        guard current == generation, chatGrant.canRead else {
            throw MobileError("Point Guard changed while this request was pending.")
        }
        return result
    }

    private func checkWriteScope(_ scope: WriteScope) throws {
        guard writeScope == scope else {
            throw MobileError("Point Guard access or conversation changed before sending. Restore the message to try again.")
        }
    }

    /// A request on the open session. `expectedWriteScope` is checked just before it goes out.
    private func call(_ op: String, fields: [String: Any] = [:], expectedWriteScope: WriteScope? = nil) async throws -> JSONValue {
        guard let request else { throw MobileError("Open a computer before sending.") }
        if let expectedWriteScope { try checkWriteScope(expectedWriteScope) }
        return try await request(op, fields)
    }
    func submit(mode: String) {
        guard canSend, let state = snapshot, let scope = writeScope else { return }
        guard submissions.filter({ $0.recoverable || $0.status == "Sending" || $0.status == "Queued" }).count < 50 else {
            error = "Message recovery is full. Restore or dismiss a saved recovery before sending another message."
            return
        }
        let text = draft
        let files = attachments
        let content: ComposerPayload
        do { content = try ComposerPayload.make(text: text, attachments: files) } catch { self.error = error.localizedDescription; return }
        guard content.images.isEmpty || demo || state.capabilities?.contains("images") == true else { error = "Update and restart Point Guard on the computer before sending images."; return }
        let id = UUID().uuidString
        let origin = hostKey; let token = selectionGeneration; let transport = generation
        submissions.append(Submission(id: id, text: text, sessionId: state.sessionId, status: "Sending", recoverable: false, attachments: files, clientId: clientId)); draft = ""; attachments = []
        Task {
            // Hydration and confirmed persistence precede any transmission, while
            // the composer remains editable. Sending receipts cannot be dismissed.
            await recoveryTask?.value
            let receipts = hostSubmissions
            let save = recoverySaver
            do {
                guard recoveryLoaded else { throw MobileError("Saved recovery could not be opened.") }
                try await writer.writeAndConfirm { try save(receipts) }
            } catch {
                let guidance = "Message not sent: could not save recovery on this phone. Free storage, then restore the saved message and try again. Keep the app open to retain its text and files."
                updateSubmission(id, status: guidance, recoverable: true, host: origin); if isSelected(token) { self.error = guidance }
                return
            }
            do {
                guard isSelected(token), transport == generation else { throw MobileError("Connection changed before sending. Restore this message on its original computer.") }
                try checkWriteScope(scope)
                if demo { await demoReply(content.message); updateSubmission(id, status: "Accepted", recoverable: false, host: origin); return }
                let data = try await call("send", fields: ["epoch": state.epoch, "text": content.message, "mode": mode, "images": content.images], expectedWriteScope: scope)
                let disposition = data["disposition"].text ?? "accepted"
                updateSubmission(id, status: disposition == "queued" ? "Queued" : disposition == "handled" ? "Handled by extension" : "Accepted", recoverable: false, host: origin)
            } catch { updateSubmission(id, status: error.localizedDescription, recoverable: true, host: origin); if isSelected(token), transport == generation { self.error = error.localizedDescription } }
        }
    }
    private func updateSubmission(_ id: String, status: String, recoverable: Bool, host: String? = nil) {
        let key = host ?? hostKey
        func updated(_ item: Submission) -> Submission {
            var item = item; item.status = status; item.recoverable = recoverable
            return item
        }
        if key == hostKey {
            if let i = submissions.firstIndex(where: { $0.id == id }) { submissions[i] = updated(submissions[i]) }
        } else if let i = hostSubmissions[key]?.firstIndex(where: { $0.id == id }), let item = hostSubmissions[key]?[i] {
            hostSubmissions[key]?[i] = updated(item)
            hostSubmissions[key] = Self.retainedSubmissions(hostSubmissions[key] ?? [])
            saveSubmissions()
        }
    }
    func restore(_ submission: Submission, within scope: WriteScope) {
        // The open computer owns this receipt list. Apply and consume in one main-actor turn.
        guard writeScope == scope,
              let saved = submissions.first(where: { $0.id == submission.id }),
              canRestore(saved)
        else { return }
        let files = (saved.attachments ?? []).filter { file in !attachments.contains(where: { $0.id == file.id }) }
        guard attachments.count + files.count <= 4, (attachments + files).reduce(0, { $0 + $1.data.count }) <= 512 * 1024 else { error = "Remove a draft attachment before restoring these files."; return }
        var state = DraftState(text: draft); state.restore(saved.text); draft = state.text; attachments += files
        submissions.removeAll { $0.id == saved.id }
    }
    func dismissSubmission(_ id: String) {
        guard chatGrant.canSend else { return }
        guard submissions.first(where: { $0.id == id })?.status != "Sending" else { error = "Wait for this message's delivery result before dismissing it."; return }
        submissions.removeAll { $0.id == id }
    }
    func useEditorOffer() { guard let offer = editorOffer else { return }; var state = DraftState(text: draft); state.restore(offer); draft = state.text; editorOffer = nil }
    func stop(selection: Int? = nil) async -> Bool {
        if let selection, !isSelected(selection) { return false }
        let current = generation
        guard chatGrant.canSend else { error = chatGrant.explanation; return false }
        guard let state = snapshot, let run = state.runId else { return !busy }
        do {
            _ = try await call("stop", fields: ["epoch": state.epoch, "runId": run])
            guard current == generation else { return false }; try await syncState(); return true
        } catch { if current == generation { self.error = error.localizedDescription }; return false }
    }
    func loadConversations(selection: Int? = nil) async {
        if let selection, !isSelected(selection) { return }
        let current = generation
        if demo { conversations = [PointGuardConversation(id: "previous", title: "A previous thought", date: nil)]; return }
        guard chatGrant.canRead else { error = chatGrant.explanation; return }
        do { let value = try await call("sessions")["sessions"]; let result = try await Task.detached(priority: .userInitiated) { try value.decode([PointGuardConversation].self) }.value; guard current == generation else { return }; conversations = result } catch { if current == generation { self.error = error.localizedDescription } }
    }
    func browse(_ conversation: PointGuardConversation, selection: Int? = nil) async {
        if let selection, !isSelected(selection) { return }
        let current = generation
        guard chatGrant.canRead else { error = chatGrant.explanation; return }
        if demo { browsing = History(sessionId: conversation.id, title: conversation.title, messages: [ChatMessage(id: "old", role: "assistant", text: "There is room here for a fresh idea.")]); return }
        do { let value = try await call("history", fields: ["sessionId": conversation.id]); let result = try await Task.detached(priority: .userInitiated) { try value.decode(History.self) }.value; guard current == generation else { return }; browsing = result } catch { if current == generation { self.error = error.localizedDescription } }
    }
    func changeSession(to id: String? = nil, stopFirst: Bool = false, selection: Int? = nil) async {
        if let selection, !isSelected(selection) { return }
        let current = generation
        guard chatGrant.canSend else { error = chatGrant.explanation; return }
        guard !changingSession, let state = snapshot else { return }; changingSession = true; defer { if current == generation { changingSession = false } }
        if busy { guard stopFirst, await stop() else { return } }
        guard current == generation else { return }
        do {
            var fields: [String: Any] = ["epoch": state.epoch]; if let id { fields["sessionId"] = id }
            _ = try await call(id == nil ? "new" : "resume", fields: fields)
            guard current == generation else { return }; try await syncState(); browsing = nil
        } catch { if current == generation { self.error = error.localizedDescription } }
    }
    func answer(_ dialog: ExtensionDialog, value: String? = nil, optionId: String? = nil, confirmed: Bool? = nil, cancelled: Bool = false, selection: Int? = nil) async {
        if let selection, !isSelected(selection) { return }
        let current = generation
        guard chatGrant.canSend else { error = chatGrant.explanation; return }
        guard let state = snapshot, state.dialogs.contains(where: { $0.id == dialog.id }) else { return }
        var fields: [String: Any] = ["epoch": state.epoch, "dialogId": dialog.id, "cancelled": cancelled]; if let optionId { fields["optionId"] = optionId }; if let value { fields["value"] = value }; if let confirmed { fields["confirmed"] = confirmed }
        do { _ = try await call("answer", fields: fields) } catch { if current == generation { self.error = error.localizedDescription } }
    }
    func exploreDemo() {
        detach(); demo = true; chatGrant = .send; connected = true; session = .open; computerName = "Preview"; error = nil; cursor.reset()
        snapshot = Snapshot(version: 1, epoch: "preview", revision: 1, busy: false, sessionId: "preview", title: "PurePoint", messages: [ChatMessage(id: "welcome", role: "assistant", text: "What would you like to work on?")], tools: [], queue: [], dialogs: [], notices: [])
    }
    private func demoReply(_ text: String) async {
        guard let old = snapshot else { return }
        let demoGeneration = generation
        let messages = old.messages + [ChatMessage(id: UUID().uuidString, role: "user", text: text)]
        snapshot = Snapshot(version: 1, epoch: old.epoch, revision: old.revision + 1, busy: true, runId: "preview-run", sessionId: old.sessionId, title: old.title, messages: messages, tools: [ToolActivity(id: "demo-tool", name: "read", state: "running", text: "Reading the project notes…")], queue: [], dialogs: [], notices: [])
        try? await Task.sleep(nanoseconds: 800_000_000)
        guard demo, generation == demoGeneration else { return }
        snapshot = Snapshot(version: 1, epoch: old.epoch, revision: old.revision + 2, busy: false, sessionId: old.sessionId, title: old.title, messages: messages + [ChatMessage(id: UUID().uuidString, role: "assistant", text: "I’ve read the project notes. Here’s the next step.\n\n```swift\nlet nextStep = \"Build something useful\"\n```")], tools: [ToolActivity(id: "demo-tool", name: "read", state: "finished", text: "Project notes read.")], queue: [], dialogs: [], notices: [])
    }
}

import SwiftUI
import Observation

/// Point Guard keeps its workspace and history rail. The conversation inside
/// is rendered by the same screen as a daemon-hosted chat agent.
struct AcpPointGuardChatView: View {
    @ObservedObject var model: PiChatModel
    let selection: PointGuardConversationSelection
    let session: String
    @Binding var showSidebar: Bool
    let compact: Bool
    let isFocused: Bool
    let tabBar: AnyView
    @State private var conversation = AcpPointGuardConversation()
    @State private var history: String?
    @State private var changing = false

    private var dropHost: String? {
        guard let host = PiConnectionAddress.url(model.endpoint)?.host?.lowercased(),
              ["localhost", "127.0.0.1", "::1", "[::1]"].contains(host) else { return nil }
        return "local"
    }

    private var label: String { selection.label ?? "Point Guard" }
    private var target: String { history ?? session }
    private var canAct: Bool { history == nil && model.canSendPointGuardChat }

    var body: some View {
        PointGuardConversationLayout(isExpanded: $showSidebar, compact: compact, tabBar: tabBar) {
            if model.canSendPointGuardChat {
                Button("New Chat", systemImage: "square.and.pencil") { change(to: nil) }
                    .disabled(changing || conversation.snapshot?.isRunning == true)
            }
        } sidebar: {
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    let ids = selection.sessions ?? []
                    ForEach(Array(ids.enumerated()), id: \.element) { index, id in
                        Button(id == session ? "Current conversation" : "Conversation \(ids.count - index)") {
                            history = id == session ? nil : id
                            if compact { showSidebar = false }
                        }
                        .buttonStyle(.borderless)
                        .foregroundStyle(target == id ? Color.primary : Color.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
            }
        } content: {
            VStack(spacing: 0) {
                if let history {
                    HStack {
                        Button("Back to current") { self.history = nil }
                        Spacer()
                        if model.canSendPointGuardChat {
                            Button("Resume conversation") { change(to: history) }.disabled(changing)
                        }
                    }
                    .padding(8)
                }
                AgentChatScreenContent(
                    snapshot: conversation.snapshot,
                    draftHandle: AgentChatDraftHandle(get: { conversation.draft }, set: { conversation.draft = $0 }),
                    error: conversation.error ?? conversation.snapshot?.turn?.error,
                    answering: conversation.answering,
                    canAct: canAct, actions: conversation.actions,
                    agentName: label, codeHighlighter: .treeSitter, isFocused: isFocused,
                    fallbackTitle: "Point Guard", dropHost: dropHost
                ) {
                    let items = conversation.snapshot?.items ?? []
                    let transcriptContext = AgentChatTranscriptContext(
                        agentName: label, projectRoot: selection.cwd, turn: conversation.snapshot?.turn,
                        fetchAttachment: conversation.fetchAttachment)
                    let showsWorking: Bool = {
                        guard let snapshot = conversation.snapshot else { return false }
                        return (snapshot.isStarting || snapshot.isRunning) && snapshot.requests.isEmpty
                            && !conversation.transcriptCache.derived(for: items, projectRoot: selection.cwd).showsLiveActivity
                    }()
                    #if os(macOS)
                    if AgentChatVirtualTranscriptPreference.isEnabled {
                        AgentChatVirtualTranscript(
                            items: items,
                            context: transcriptContext,
                            requests: conversation.snapshot?.requests ?? [],
                            answering: conversation.answering,
                            canAct: canAct,
                            onDecide: conversation.respond,
                            showsWorkingIndicator: showsWorking,
                            followKey: conversation.snapshot?.revision ?? 0,
                            historyCursor: conversation.snapshot?.historyCursor,
                            loadOlder: conversation.loadOlder,
                            cache: conversation.transcriptCache,
                            displayCache: conversation.displayItemCache,
                            disclosureStore: conversation.disclosureStore,
                            heightCache: conversation.heightCache)
                    } else {
                        AgentChatTranscript(
                            followKey: conversation.snapshot?.revision ?? 0,
                            historyCursor: conversation.snapshot?.historyCursor,
                            loadOlder: conversation.loadOlder
                        ) {
                            AgentChatTranscriptItems(
                                items: items,
                                cache: conversation.transcriptCache,
                                context: transcriptContext)
                            AgentChatRequestList(
                                snapshot: conversation.snapshot, answering: conversation.answering, canAct: canAct,
                                onDecide: conversation.respond)
                            if showsWorking {
                                AgentChatWorkingIndicator(agentName: label)
                            }
                        }
                    }
                    #else
                    AgentChatTranscript(
                        followKey: conversation.snapshot?.revision ?? 0,
                        historyCursor: conversation.snapshot?.historyCursor,
                        loadOlder: conversation.loadOlder
                    ) {
                        AgentChatTranscriptItems(
                            items: items,
                            cache: conversation.transcriptCache,
                            context: transcriptContext)
                        AgentChatRequestList(
                            snapshot: conversation.snapshot, answering: conversation.answering, canAct: canAct,
                            onDecide: conversation.respond)
                        if showsWorking {
                            AgentChatWorkingIndicator(agentName: label)
                        }
                    }
                    #endif
                }
                .id(target)
            }
        }
        .task(id: target) {
            let current = target
            let previous = history
            await conversation.follow(id: current) { [model, session] name, fields in
                var payload = fields
                payload["session"] = session
                if let previous { payload["history"] = previous }
                return try await model.pointGuardRequest("point_guard_" + name, fields: payload)
            }
        }
    }

    private func change(to next: String?) {
        guard !changing else { return }
        changing = true
        Task {
            defer { changing = false }
            do {
                var fields = ["session": session]
                if let next { fields["selected"] = next }
                _ = try await model.pointGuardRequest(next == nil ? "point_guard_new" : "point_guard_select", fields: fields)
                if compact { showSidebar = false }
            } catch {
                conversation.report(error.localizedDescription)
            }
        }
    }
}

@MainActor
@Observable
private final class AcpPointGuardConversation {
    typealias Relay = @MainActor (String, [String: Any]) async throws -> PiJSONValue
    private struct Delta: Decodable {
        let agent_id: String
        let revision: Int
        let events: [ConversationEvent]
    }
    var snapshot: ConversationSnapshot?
    var error: String? { actionError ?? readError }
    func report(_ message: String) { actionError = message }
    private var readError: String?
    private var actionError: String?
    var draft = ""
    private(set) var answering: Set<String> = []
    @ObservationIgnored let transcriptCache = AgentChatTranscriptCache()
    @ObservationIgnored let displayItemCache = AgentChatDisplayItemCache()
    @ObservationIgnored let disclosureStore = AgentChatDisclosureStore()
    @ObservationIgnored let heightCache = AgentChatTranscriptHeightCache()
    @ObservationIgnored private var relay: Relay?
    @ObservationIgnored private var target: String?
    @ObservationIgnored private var sending = false

    var actions: AgentChatActions {
        AgentChatActions(
            send: { [weak self] in await self?.send($0, attachments: $1, mentions: $2) ?? false },
            interrupt: { [weak self] in self?.perform("interrupt") },
            respond: { [weak self] in self?.respond($0, $1) },
            setModel: { [weak self] in self?.perform("set_model", ["model": $0]) },
            setMode: { [weak self] in
                self?.perform("set_mode", ["mode": $0])
                return self != nil
            },
            compact: { [weak self] in self?.perform("compact") },
            upload: { [weak self] in
                guard let self else { throw CancellationError() }
                return try await self.upload(name: $0, mime: $1, data: $2)
            })
    }

    func follow(id: String, relay: @escaping Relay) async {
        target = id
        snapshot = nil
        answering = []
        self.relay = relay
        while !Task.isCancelled {
            await refresh()
            let busy = snapshot?.isRunning == true || snapshot?.isStarting == true
            do { try await Task.sleep(for: .milliseconds(busy ? 350 : 1500)) } catch { return }
        }
    }

    private func ask(_ op: String, _ fields: [String: Any] = [:]) async throws -> PiJSONValue {
        guard let relay, let target else { throw PiChatError("Connect to Point Guard before sending.") }
        let value = try await relay(op, fields)
        guard target == self.target, !Task.isCancelled else { throw CancellationError() }
        return value
    }

    private func refresh() async {
        do {
            let revision = snapshot?.revision
            let value: PiJSONValue
            if let revision {
                value = try await ask("poll", ["after_revision": revision, "limit": 200])
            } else {
                value = try await ask("get", ["limit": 200])
            }
            guard !Task.isCancelled else { return }
            if value["type"].text == "conversation" {
                var next = try value["snapshot"].decode(ConversationSnapshot.self)
                guard next.agentId == target else { return }
                next.retainHistory(from: snapshot)
                snapshot = next
            } else if value["type"].text == "conversation_updates", var next = snapshot {
                let delta = try value.decode(Delta.self)
                guard delta.agent_id == target, revision == next.revision else { return }
                for event in delta.events { next.apply(event) }
                next.revision = delta.revision
                snapshot = next
            }
            answering.formIntersection(snapshot?.requests.map(\.id) ?? [])
            readError = nil
        } catch is CancellationError {
        } catch {
            readError = error.localizedDescription
        }
    }

    func loadOlder(before cursor: String) async -> Bool {
        guard let value = try? await ask("get", ["limit": 200, "before_item_id": cursor]),
              let page = try? value["snapshot"].decode(ConversationSnapshot.self), var snapshot,
              snapshot.prependHistory(page, before: cursor) else { return false }
        self.snapshot = snapshot
        return true
    }

    func fetchAttachment(_ item: String, _ index: Int) async -> Data? {
        await AgentChatAttachmentPreview.download { offset in
            let reply = try? await ask("attachment_read", ["item_id": item, "attachment_index": index, "offset": offset])
            return try? reply?.decode(AgentChatAttachmentChunk.self)
        }
    }

    private func send(_ text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        guard !sending else { return false }
        sending = true
        defer { sending = false }
        do {
            let reply = try await ask("send", [
                "text": text, "attachments": try object(attachments), "mentions": try object(mentions),
            ])
            guard reply["type"].text == "conversation_sent", reply["agent_id"].text == target else {
                throw PiChatError("PurePoint sent an unexpected conversation reply.")
            }
            actionError = nil
            return true
        } catch {
            actionError = error.localizedDescription
            return false
        }
    }

    func respond(_ request: ConversationRequest, _ decision: ConversationDecision) {
        guard answering.insert(request.id).inserted else { return }
        do {
            perform("respond", ["request_id": request.id, "decision": try object(decision)], requestId: request.id)
        } catch {
            answering.remove(request.id)
            actionError = error.localizedDescription
        }
    }

    private func perform(_ op: String, _ fields: [String: Any] = [:], requestId: String? = nil) {
        Task {
            do {
                _ = try await ask(op, fields)
                actionError = nil
            } catch {
                if let requestId { answering.remove(requestId) }
                actionError = error.localizedDescription
            }
        }
    }

    private func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment {
        let upload = UUID().uuidString.lowercased()
        let chunk = 128 * 1024
        guard !data.isEmpty, data.count <= 20 * 1024 * 1024 else {
            throw PiChatError("Choose a non-empty attachment of at most 20 MB.")
        }
        var path: String?
        for offset in stride(from: 0, to: data.count, by: chunk) {
            let end = min(offset + chunk, data.count)
            let reply = try await ask("attach", [
                "uploadId": upload, "name": name, "offset": offset,
                "data": data[offset..<end].base64EncodedString(), "done": end == data.count,
            ])
            path = reply["path"].text
        }
        guard let path else { throw PiChatError("The host did not save the attachment.") }
        return ConversationAttachment(path: path, mime: mime, name: name)
    }

    private func object<T: Encodable>(_ value: T) throws -> Any {
        try JSONSerialization.jsonObject(with: JSONEncoder().encode(value), options: [.fragmentsAllowed])
    }
}

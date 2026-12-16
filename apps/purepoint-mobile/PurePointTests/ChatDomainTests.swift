import XCTest
import SwiftUI
import UIKit
@testable import PurePoint
final class ChatDomainTests: XCTestCase {




    func testGivenAttachedFilesShouldComposeNativeImagesAndReadableTextWithinBudgets() throws {
        let file = ComposerAttachment(id: "file", name: "notes.txt", mimeType: "text/plain", data: Data("Project notes".utf8))
        let photo = ComposerAttachment(id: "photo", name: "photo.jpg", mimeType: "image/jpeg", data: Data([255,216,255,1]))
        let content = try ComposerPayload.make(text: "Read these", attachments: [file,photo])
        XCTAssertTrue(content.message.contains("Project notes"))
        XCTAssertTrue(content.message.contains("notes.txt"))
        XCTAssertEqual(content.images.count, 1)
        XCTAssertEqual(content.images[0]["data"], photo.data.base64EncodedString())
        XCTAssertThrowsError(try ComposerPayload.make(text: "", attachments: Array(repeating: photo, count: 5)))
        XCTAssertThrowsError(try ComposerPayload.make(text: String(repeating: "x", count: 65537), attachments: []))
        let saved = Submission(id: "one", text: "Draft", sessionId: "session", status: "Delivery uncertain", recoverable: true, attachments: [photo])
        let recovered = try JSONDecoder().decode(Submission.self, from: JSONEncoder().encode(saved))
        XCTAssertEqual(recovered.attachments?.first?.data, photo.data)
    }
    func testGivenNativeAndLiveToolsShouldGroupOnceWithoutBlankAssistantRows() {
        let messages = [
            ChatMessage(id: "toolResult-1-call-a", role: "toolResult", text: "Read output", activity: "read"),
            ChatMessage(id: "assistant-2", role: "assistant", text: " "),
            ChatMessage(id: "toolResult-3-call-b", role: "toolResult", text: "Shell output", activity: "bash")
        ]
        let live = [ToolActivity(id: "call-a", name: "read", state: "finished", text: "Read output"), ToolActivity(id: "call-b", name: "bash", state: "finished", text: "Shell output"), ToolActivity(id: "call-c", name: "read", state: "running", text: "Working")]
        let rows = TranscriptRows.make(messages: messages, tools: live)
        XCTAssertEqual(rows.count, 1)
        guard let first = rows.first, case .activity(let tools) = first else { return XCTFail("Expected one activity group") }
        XCTAssertEqual(tools.map(\.id), ["call-a", "call-b", "call-c"])
        XCTAssertEqual(tools.last?.state, "running")
    }
    func testGivenProseBetweenToolsShouldPreserveConversationOrderAndErrors() {
        let rows = TranscriptRows.make(messages: [
            ChatMessage(id: "first", role: "toolResult", text: "Output", activity: "read"),
            ChatMessage(id: "explanation", role: "assistant", text: "What I found"),
            ChatMessage(id: "second", role: "toolResult", text: "", activity: "bash", error: "Permission denied"),
            ChatMessage(id: "error", role: "assistant", text: "", error: "Provider failed")
        ], tools: [])
        XCTAssertEqual(rows.count, 4)
        guard case .activity(let failed) = rows[2] else { return XCTFail("Expected tool group after prose") }
        XCTAssertEqual(failed[0].state, "failed")
        XCTAssertTrue(failed[0].text.contains("Permission denied"))
        XCTAssertEqual(rows[3].id, "message:error")
    }
    func testGivenLaterTypingShouldPreserveItWhenRestoringSubmission() {
        var draft = DraftState(text: "First instruction")
        let submitted = draft.takeSubmission()
        draft.text = "A later thought"
        draft.restore(submitted)
        XCTAssertEqual(draft.text, "A later thought\n\nFirst instruction")
    }
    func testGivenRepeatedSnapshotShouldRejectOlderRevision() {
        var cursor = SnapshotCursor()
        XCTAssertTrue(cursor.accept(epoch: "one", revision: 5))
        XCTAssertFalse(cursor.accept(epoch: "one", revision: 4))
        XCTAssertFalse(cursor.accept(epoch: "one", revision: 5))
        XCTAssertTrue(cursor.accept(epoch: "two", revision: 1))
    }
    func testGivenFencedCodeShouldKeepCodeSeparateAndCopyable() {
        let blocks = MarkdownBlocks.split("Hello\n```swift\nlet x = 1\n```\nGoodbye")
        XCTAssertEqual(blocks.count, 3)
        XCTAssertEqual(blocks[1], .code(language: "swift", text: "let x = 1"))
        XCTAssertEqual(MarkdownBlocks.split("```\npartial").last, .code(language: "", text: "partial"))
    }
    func testGivenNumericLookingPublicHostnameShouldBeRejected() {
        for host in ["100.64.1.2.attacker.example", "100.attacker.64.1.2", "100..64.1.2", "100.064.1.2", "100.63.1.2", "100.128.1.2", "100.64.1.256"] {
            XCTAssertNil(ConnectionAddress.url("ws://" + host + "/v1"))
        }
        XCTAssertNotNil(ConnectionAddress.url("ws://100.64.0.1/v1"))
        XCTAssertNotNil(ConnectionAddress.url("ws://100.127.255.254/v1"))
    }
    func testGivenUnsafeEndpointShouldRejectPublicAndWildcardHosts() {
        XCTAssertNotNil(ConnectionAddress.url("ws://100.100.1.2:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://mac.example.ts.net/v1"))
        XCTAssertNil(ConnectionAddress.url("ws://0.0.0.0:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("ws://example.com/v1"))
    }
    func testGivenChatAccessShouldFailClosedOnUnknownValues() throws {
        XCTAssertEqual(ChatGrant.from("read"), .read)
        XCTAssertEqual(ChatGrant.from("admin"), .off)
        XCTAssertEqual(ChatGrant.from(nil), .off, "A computer that names no chat access gives none")
        XCTAssertFalse(ChatGrant.read.canSend)
        XCTAssertFalse(ChatGrant.off.canRead)
        let envelope = try JSONDecoder().decode(WireEnvelope.self, from: Data(#"{"type":"permissions","chat":"off"}"#.utf8))
        XCTAssertEqual(ChatGrant.from(envelope.chat), .off)
    }

}

extension ChatDomainTests {
    #if DEBUG
    @MainActor func testGivenBundledPiHistoryShouldCaptureOrdinaryChatBesidePointGuard() async throws {
        let suite = "point-guard-presentation-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = ChatModel(defaults: defaults, recoveryDirectory: directory)
        model.applyChatGrant(.send, resync: false)
        model.connected = true
        let prompt = "Read the fixture"
        let reply = "The **fixture** is ready.\n\n```swift\nlet ready = true\n```"
        model.snapshot = Snapshot(
            version: 1, epoch: "fixture", revision: 1, busy: false, sessionId: "pi-fixture",
            title: "Fixture", messages: [
                ChatMessage(id: "user", role: "user", text: prompt),
                ChatMessage(id: "tool", role: "toolResult", text: "Fixture notes", activity: "read"),
                ChatMessage(id: "assistant", role: "assistant", text: reply),
            ], tools: [], queue: [], dialogs: [], notices: [])
        let reference: [ConversationItem] = [
            ConversationItem(id: "user", turnId: "one", status: .completed, body: .userMessage(text: prompt)),
            ConversationItem(id: "tool", turnId: "one", status: .completed,
                             body: .tool(name: "read", category: "read", title: "read", input: "", output: "Fixture notes")),
            ConversationItem(id: "assistant", turnId: "one", status: .completed, body: .assistantMessage(text: reply)),
        ]
        var referenceSnapshot = try JSONDecoder().decode(ConversationSnapshot.self, from: Data("""
            {"agent_id":"fixture-agent","revision":1,"thread":{"driver":"fixture"},
             "capabilities":{"interrupt":true,"attachments":true},"items":[],"requests":[],
             "session":{"title":"Fixture"}}
            """.utf8))
        referenceSnapshot.items = reference
        let comparison = HStack(spacing: 1) {
            pointGuard(model).frame(width: 390)
            AgentChatScreenContent(
                snapshot: referenceSnapshot, draft: .constant(""),
                actions: AgentChatActions(send: { _, _, _ in false }, interrupt: {}, respond: { _, _ in }),
                agentName: "Agent", codeHighlighter: .treeSitter, phoneLayout: true) {
                    AgentChatTranscript(followKey: 0) {
                        AgentChatTranscriptItems(
                            items: reference, context: AgentChatTranscriptContext(agentName: "Agent"))
                    }
                }
                .frame(width: 390)
        }
        try await capturePointGuard(comparison, width: 781, name: "Bundled Pi Point Guard (left) and ordinary chat (right)",
                                    expectedMarkdownDocuments: 2)

        model.snapshot = Snapshot(
            version: 1, epoch: "fixture", revision: 2, busy: true, runId: "run", sessionId: "pi-fixture",
            title: "Fixture", messages: [ChatMessage(id: "user", role: "user", text: prompt)],
            tools: [ToolActivity(id: "read", name: "read", state: "running", text: "Opening file")],
            queue: [QueuedText(id: "next", clientId: nil, mode: "after", text: "Read the second fixture")],
            dialogs: [], notices: [])
        model.applyChatGrant(.read, resync: false)
        XCTAssertEqual(model.snapshot?.queue.first?.id, "next")
        XCTAssertFalse(model.chatGrant.canSend)
        try await capturePointGuard(pointGuard(model), width: 390, name: "iPhone Point Guard with View grant and queued message")

        model.applyChatGrant(.off, resync: false)
        XCTAssertTrue(model.connected)
        XCTAssertNil(model.snapshot)
        XCTAssertTrue(model.transcriptRows.isEmpty)
        try await capturePointGuard(pointGuard(model), width: 390, name: "iPhone Point Guard after downgrade to Off")
    }
    #endif

    @MainActor func testGivenOffAndASessionSwitchShouldKeepDraftsAndLateImportsScoped() throws {
        let suite = "point-guard-scoped-draft-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = ChatModel(defaults: defaults, recoveryDirectory: directory)
        model.applyChatGrant(.send, resync: false)
        func snapshot(_ session: String, _ revision: Int) -> Snapshot {
            Snapshot(version: 1, epoch: "fixture", revision: revision, busy: false, sessionId: session,
                     title: session, messages: [], tools: [], queue: [], dialogs: [], notices: [])
        }
        func file(_ id: String) -> ComposerAttachment {
            ComposerAttachment(id: id, name: id + ".txt", mimeType: "text/plain", data: Data(id.utf8))
        }
        try model.apply(snapshot("B", 1))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        try model.apply(snapshot("A", 2))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        let scope = try XCTUnwrap(model.writeScope)

        model.applyChatGrant(.read, resync: false)
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))
        model.applyChatGrant(.send, resync: false)
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))
        model.applyChatGrant(.off, resync: false)
        try model.apply(snapshot("B", 3))
        XCTAssertNil(model.snapshot)
        model.applyChatGrant(.send, resync: false)
        try model.apply(snapshot("B", 3))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        try model.apply(snapshot("A", 4))
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.attachments.map(\.id), ["A"])
    }

    @MainActor func testGivenReceiptFromAnotherSessionShouldRestoreOnlyOnReturnToItsOrigin() throws {
        let suite = "point-guard-scoped-restore-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = ChatModel(defaults: defaults, recoveryDirectory: directory)
        model.applyChatGrant(.send, resync: false)
        func snapshot(_ session: String, _ revision: Int) -> Snapshot {
            Snapshot(version: 1, epoch: "fixture", revision: revision, busy: false, sessionId: session,
                     title: session, messages: [], tools: [], queue: [], dialogs: [], notices: [])
        }
        func file(_ id: String) -> ComposerAttachment {
            ComposerAttachment(id: id, name: id + ".txt", mimeType: "text/plain", data: Data(id.utf8))
        }
        try model.apply(snapshot("A", 1))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        let receipt = Submission(id: "saved", text: "Recovered A", sessionId: "A", status: "Canceled by Stop",
                                 recoverable: true, attachments: [file("saved-A")])
        model.submissions = [receipt]
        XCTAssertEqual(model.recoverable.map(\.id), ["saved"])
        let scopeA = try XCTUnwrap(model.writeScope)

        try model.apply(snapshot("B", 2))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertEqual(model.dismissibleRecoveries.map(\.id), ["saved"])
        model.restore(receipt, within: scopeA)
        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        try model.apply(snapshot("A", 3))
        let priorGrant = try XCTUnwrap(model.writeScope)
        model.applyChatGrant(.read, resync: false)
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertTrue(model.dismissibleRecoveries.isEmpty)
        model.restore(receipt, within: priorGrant)
        model.applyChatGrant(.send, resync: false)
        model.restore(receipt, within: priorGrant)
        let priorConnection = try XCTUnwrap(model.writeScope)
        model.open(host: "", clientId: "member", pointGuard: false) { _, _ in .null }
        model.end(host: "")
        model.restore(receipt, within: priorConnection)
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft A\n\nRecovered A")
        XCTAssertEqual(model.attachments.map(\.id), ["A", "saved-A"])
        XCTAssertTrue(model.submissions.isEmpty)
        try model.apply(snapshot("B", 4))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        model.submissions = [receipt]
        XCTAssertEqual(model.dismissibleRecoveries.map(\.id), ["saved"])
        model.dismissSubmission(receipt.id)
        XCTAssertTrue(model.submissions.isEmpty)
    }

    #if DEBUG
    @MainActor private func pointGuard(_ model: ChatModel) -> some View {
        NavigationStack {
            PointGuardScreen(model: model, showPhotos: .constant(false), showFiles: .constant(false),
                             openHistory: {}, openConnection: {})
        }
    }

    @MainActor private func capturePointGuard(
        _ view: some View, width: CGFloat, name: String, expectedMarkdownDocuments: Int = 0
    ) async throws {
        var documents: [ChatMarkdownRenderedDocument] = []
        let comparison = view
            .frame(width: width, height: 630)
            .environment(\.horizontalSizeClass, .compact)
            .preferredColorScheme(.dark)
            .onPreferenceChange(ChatMarkdownRenderedDocumentKey.self) { documents = $0 }
        let host = UIHostingController(rootView: comparison)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 630))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        let deadline = ContinuousClock.now + .seconds(10)
        repeat {
            try await Task.sleep(for: .milliseconds(50))
            host.view.layoutIfNeeded()
        } while documents.count < expectedMarkdownDocuments && ContinuousClock.now < deadline
        XCTAssertGreaterThanOrEqual(documents.count, expectedMarkdownDocuments, "Markdown views must finish rendering")
        if expectedMarkdownDocuments > 0 {
            XCTAssertEqual(documents.filter(Self.showsRenderedFixtureMarkdown).count, expectedMarkdownDocuments)
        }

        // SwiftUI has updated its view tree. UIKit still needs to draw that tree into the snapshot.
        try await Task.sleep(for: .milliseconds(50))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            XCTAssertTrue(host.view.drawHierarchy(in: window.bounds, afterScreenUpdates: true))
        }
        let attachment = XCTAttachment(image: image)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private static func showsRenderedFixtureMarkdown(_ document: ChatMarkdownRenderedDocument) -> Bool {
        guard document.blocks.count == 2,
              case .paragraph(let source) = document.blocks[0],
              let prose = document.inlineContent[source],
              String(prose.characters) == "The fixture is ready.",
              case .code(language: "swift", text: "let ready = true") = document.blocks[1] else { return false }
        return prose.runs.contains {
            $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true
                && String(prose[$0.range].characters) == "fixture"
        }
    }
    #endif
}

/// The address rule (LANP-1) mesh invites check their routes with, shared with the bridge and the iPad.
final class AddressRuleTests: XCTestCase {
    private struct Vector: Decodable {
        let host: String; var hostClass: String?
        enum CodingKeys: String, CodingKey { case host, hostClass = "class" }
    }
    private struct Vectors: Decodable { let accept: [Vector]; let reject: [Vector] }
    /// The bridge's table, read from the repository rather than copied into the test bundle.
    private func vectors() throws -> Vectors {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("address-rule/vectors.json")
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: url.path),
                          "vectors.json is read from the source checkout; run on a simulator or the Mac")
        return try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
    }
    private static func wss(_ host: String) -> String { "wss://" + (host.contains(":") ? "[" + host + "]" : host) + ":8787/v1" }

    func testGivenSharedVectorsShouldAcceptAndRejectExactlyAsTheBridge() throws {
        let table = try vectors()
        XCTAssertFalse(table.accept.isEmpty || table.reject.isEmpty)
        for vector in table.accept {
            XCTAssertEqual(ConnectionAddress.hostClass(vector.host)?.rawValue, vector.hostClass, "accept " + vector.host)
            XCTAssertNotNil(ConnectionAddress.url(Self.wss(vector.host)), "accept URL for " + vector.host)
        }
        for vector in table.reject {
            XCTAssertNil(ConnectionAddress.hostClass(vector.host), "reject " + vector.host)
            XCTAssertNil(ConnectionAddress.url(Self.wss(vector.host)), "reject URL for " + vector.host)
        }
    }
    func testGivenEndpointURLShouldKeepSchemePathAndNoCredentialsOrQuery() {
        XCTAssertNotNil(ConnectionAddress.url("ws://192.168.1.20:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://[fd12:3456:789a::42]:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://studio.local:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("https://192.168.1.20:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v2"))
        XCTAssertNil(ConnectionAddress.url("wss://user:pw@192.168.1.20:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v1?x=1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v1#x"))
        XCTAssertNil(ConnectionAddress.url("wss://[fe80::1]:8787/v1"))
    }
}

/// Point Guard over the mesh device session (C47): the session is the chat's transport, and the chat
/// is used only where the computer's hello names Point Guard.
@MainActor final class PointGuardSessionTests: XCTestCase {
    private var suite = ""
    private var directory: URL!
    private var ops: [String] = []

    override func setUp() async throws {
        suite = "point-guard-session-" + UUID().uuidString
        directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        ops = []
    }

    override func tearDown() async throws {
        UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: directory)
    }

    private func model() throws -> ChatModel {
        ChatModel(defaults: try XCTUnwrap(UserDefaults(suiteName: suite)), recoveryDirectory: directory)
    }

    private static func snapshot(_ session: String, revision: Int = 1) -> String {
        #"{"type":"snapshot","version":1,"epoch":"e","revision":\#(revision),"busy":false,"sessionId":"\#(session)","title":"T","messages":[{"id":"m","role":"assistant","text":"hi"}],"tools":[],"queue":[],"dialogs":[],"notices":[]}"#
    }

    private func bridge(chat: String = "send", session: String = "S") -> AgentControlModel.Request {
        { [unowned self] op, _ in
            ops.append(op)
            switch op {
            case "permissions": return try JSONDecoder().decode(JSONValue.self, from: Data(#"{"terminals":"control","chat":"\#(chat)"}"#.utf8))
            case "sync": return try JSONDecoder().decode(JSONValue.self, from: Data(Self.snapshot(session).utf8))
            default: throw MobileError("unexpected \(op)")
            }
        }
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        for _ in 0..<300 where !condition() { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(condition())
    }

    func testGivenAComputerWithoutPointGuardTheChatShouldSendNothing() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: false, request: bridge())
        try await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(ops, [], "nothing is asked of a computer that doesn't serve Point Guard")
        XCTAssertFalse(chat.served)
        XCTAssertFalse(chat.connected)
        XCTAssertEqual(chat.statusLabel, "Not on this computer")
    }

    func testGivenPointGuardItShouldReadChatAccessBeforeSyncing() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge())
        try await waitUntil { chat.connected }
        XCTAssertEqual(ops, ["permissions", "sync"])
        XCTAssertEqual(chat.chatGrant, .send)
        XCTAssertEqual(chat.snapshot?.sessionId, "S")
        XCTAssertEqual(chat.clientId, "member", "requests go out as this device's member ID")
    }

    func testGivenChatOffItShouldNotSync() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge(chat: "off"))
        try await waitUntil { chat.connected }
        XCTAssertEqual(ops, ["permissions"])
        XCTAssertNil(chat.snapshot)
    }

    func testGivenAnotherComputerEachShouldKeepItsOwnDraft() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge())
        try await waitUntil { chat.connected }
        chat.draft = "For A"
        let first = chat.selectionToken
        chat.end(host: "mesh:x/a")
        XCTAssertFalse(chat.connected)
        chat.open(host: "mesh:x/b", clientId: "member", pointGuard: true, request: bridge())
        XCTAssertFalse(chat.isSelected(first), "a switch fences work started for the first computer")
        try await waitUntil { chat.connected }
        XCTAssertEqual(chat.draft, "", "B's draft is B's own")
        chat.draft = "For B"
        chat.end(host: "mesh:x/b")
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge())
        try await waitUntil { chat.connected }
        XCTAssertEqual(chat.draft, "For A")
    }

    func testGivenAnEndForAnotherComputerItShouldBeIgnored() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge())
        try await waitUntil { chat.connected }
        chat.end(host: "mesh:x/b")
        XCTAssertTrue(chat.connected)
    }

    func testGivenSessionEventsTheChatShouldTakeItsOwn() async throws {
        let chat = try model()
        chat.open(host: "mesh:x/a", clientId: "member", pointGuard: true, request: bridge())
        try await waitUntil { chat.connected }
        chat.receive(event: Data(#"{"type":"terminal.output","streamId":"s","data":"x"}"#.utf8))
        chat.receive(event: Data(Self.snapshot("S2", revision: 2).utf8))
        try await waitUntil { chat.snapshot?.sessionId == "S2" }
        chat.receive(event: Data(#"{"type":"permissions","chat":"read"}"#.utf8))
        try await waitUntil { chat.chatGrant == .read }
        chat.receive(event: Data(#"{"type":"editor","id":"ed","text":"Offered"}"#.utf8))
        chat.receive(event: Data(#"{"type":"permissions","chat":"send"}"#.utf8))
        try await waitUntil { chat.editorOffer == "Offered" }
        XCTAssertNil(chat.error, "another model's events are not the chat's errors")
    }
}

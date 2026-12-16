import SwiftUI
import XCTest
#if os(macOS)
import AppKit
#else
import UIKit
#endif

@testable import PurePoint

final class PointGuardPresentationTests: XCTestCase {
    @MainActor func testGivenBundledPiHistoryShouldCaptureOrdinaryChatBesidePointGuard() async throws {
        try await compareWithOrdinaryChat(running: false)
    }

    @MainActor func testGivenQueuedPiWorkShouldCaptureRunningChatBesideOrdinaryChat() async throws {
        try await compareWithOrdinaryChat(running: true)
    }

    @MainActor private func compareWithOrdinaryChat(running: Bool) async throws {
        let suite = "point-guard-presentation-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        model.exploreDemo()
        #if os(iOS)
        model.updatePointGuardChatGrant("send")
        #endif
        let prompt = "Read the fixture"
        let reply = "The **fixture** is ready.\n\n```swift\nlet ready = true\n```"
        let queue = [PiQueuedText(id: "next", clientId: nil, mode: "after", text: "Read the second fixture")]
        model.snapshot = PiSnapshot(
            version: 1, epoch: "fixture", revision: 1, busy: running, runId: running ? "run" : nil,
            sessionId: "pi-fixture",
            title: "Fixture", messages: [
                PiChatMessage(id: "user", role: "user", text: prompt),
                PiChatMessage(id: "tool", role: "toolResult", text: "Fixture notes", activity: "read"),
                PiChatMessage(id: "assistant", role: "assistant", text: reply),
            ], tools: running ? [PiToolActivity(id: "write", name: "write", state: "running", text: "Saving fixture")] : [],
            queue: running ? queue : [], dialogs: [], notices: [])
        if running {
            XCTAssertTrue(model.connected)
            XCTAssertTrue(model.busy)
            XCTAssertTrue(model.canSendPointGuardChat)
            XCTAssertNotNil(model.snapshot?.runId)
        }
        let reference: [ConversationItem] = [
            ConversationItem(id: "user", turnId: "one", status: .completed, body: .userMessage(text: prompt)),
            ConversationItem(id: "tool", turnId: "one", status: .completed,
                             body: .tool(name: "read", category: "read", title: "read", input: "", output: "Fixture notes")),
            ConversationItem(id: "assistant", turnId: "one", status: .completed, body: .assistantMessage(text: reply)),
        ]
        var snapshot = try JSONDecoder().decode(ConversationSnapshot.self, from: Data("""
            {"agent_id":"fixture-agent","revision":1,"thread":{"driver":"fixture"},
             "capabilities":{"interrupt":true,"attachments":true},"items":[],"requests":[],
             "session":{"title":"Fixture"}}
            """.utf8))
        snapshot.items = reference
        if running {
            snapshot.items.append(ConversationItem(
                id: "write", turnId: "one", status: .running,
                body: .tool(name: "write", category: "edit", title: "write", input: "", output: "Saving fixture")))
            snapshot.turn = ConversationTurn(id: "one", status: "running")
            snapshot.queued = queue.map { ConversationQueuedMessage(id: $0.id, text: $0.text, state: "held") }
        }
        let comparison = HStack(spacing: 1) {
            pointGuard(model)
            AgentChatScreenContent(
                snapshot: snapshot, draft: .constant(""),
                actions: AgentChatActions(send: { _, _, _ in false }, interrupt: {}, respond: { _, _ in },
                                          upload: { _, _, _ in throw CancellationError() }),
                agentName: "Agent", codeHighlighter: .treeSitter) {
                    AgentChatTranscript(followKey: 0) {
                        AgentChatTranscriptItems(
                            items: snapshot.items,
                            context: AgentChatTranscriptContext(agentName: "Agent", turn: snapshot.turn))
                    }
                }
        }
        let state = running ? "Running and queued" : "Settled"
        try await capture(comparison, name: "\(state) — bundled Pi Point Guard (left) and ordinary chat (right)",
                          expectedMarkdownDocuments: 2, height: 620)
    }

    @MainActor private func pointGuard(_ model: PiChatModel) -> some View {
        PiPointGuardChatView(model: model, showSidebar: .constant(false), isFocused: false)
            .environment(AppState(followsLocalDaemon: false))
    }

    @MainActor private func capture(
        _ view: some View, name: String, expectedMarkdownDocuments: Int = 0, height: CGFloat = 560
    ) async throws {
        let frame = view.frame(width: 1_040, height: height).preferredColorScheme(.dark)
        #if DEBUG
        var documents: [ChatMarkdownRenderedDocument] = []
        let content = frame.onPreferenceChange(ChatMarkdownRenderedDocumentKey.self) { documents = $0 }
        #else
        let content = frame
        #endif
        #if os(macOS)
        let host = NSHostingView(rootView: content)
        let window = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 1_040, height: height),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        window.orderFront(nil)
        defer { window.orderOut(nil) }
        let layout = { host.layoutSubtreeIfNeeded() }
        #else
        let host = UIHostingController(rootView: content)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1_040, height: height))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        let layout = { host.view.layoutIfNeeded() }
        #endif

        #if DEBUG
        let deadline = ContinuousClock.now + .seconds(10)
        repeat {
            try await Task.sleep(for: .milliseconds(50))
            layout()
        } while documents.count < expectedMarkdownDocuments && ContinuousClock.now < deadline
        if expectedMarkdownDocuments > 0 {
            XCTAssertEqual(documents.filter(Self.showsRenderedFixtureMarkdown).count, expectedMarkdownDocuments,
                           "Both panes must show the formatted paragraph and Swift code block")
        }
        try await Task.sleep(for: .milliseconds(50))
        #else
        try await Task.sleep(for: .milliseconds(300))
        layout()
        #endif

        #if os(macOS)
        let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: bitmap)
        let data = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
        let capture = XCTAttachment(data: data, uniformTypeIdentifier: "public.png")
        #else
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            XCTAssertTrue(host.view.drawHierarchy(in: window.bounds, afterScreenUpdates: true))
        }
        let capture = XCTAttachment(image: image)
        #endif
        capture.name = name
        capture.lifetime = .keepAlways
        add(capture)
    }

    #if DEBUG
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

    #if os(iOS)
    @MainActor func testGivenTheMeshSessionTheIPadShouldUsePointGuardOnlyWhereItIsServed() async throws {
        let suite = "point-guard-session-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        let view = PiPointGuardChatView(model: model, showSidebar: .constant(false))
        XCTAssertEqual(view.chatUnavailable?.title, "No computer open")

        var ops: [String] = []
        let request: AgentControlModel.Request = { op, _ in
            ops.append(op)
            switch op {
            case "permissions":
                return try JSONDecoder().decode(JSONValue.self, from: Data(#"{"terminals":"control","chat":"send"}"#.utf8))
            case "sync":
                return try JSONDecoder().decode(JSONValue.self, from: Data(
                    #"{"version":1,"epoch":"e","revision":1,"busy":false,"sessionId":"S","title":"T","messages":[],"tools":[],"queue":[],"dialogs":[],"notices":[]}"#.utf8))
            default: throw PiChatError("unexpected \(op)")
            }
        }
        func link(_ host: String, _ features: Set<String>) -> DeviceSessionLink {
            DeviceSessionLink(host: host, computer: "m-computer", memberID: "d-ipad", features: features, request: request)
        }
        func waitUntil(_ condition: () -> Bool) async throws {
            for _ in 0..<300 where !condition() { try await Task.sleep(nanoseconds: 10_000_000) }
            XCTAssertTrue(condition())
        }

        // A computer that doesn't serve Point Guard is asked nothing.
        model.sessionOpened(link("mesh:x/a", [DeviceFeature.terminals]))
        try await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(ops, [])
        XCTAssertEqual(view.chatUnavailable?.title, "Point Guard isn't served here")

        // One that does: chat access first, then the snapshot, as this device's member.
        model.sessionOpened(link("mesh:x/b", DeviceFeature.all))
        try await waitUntil { model.connected }
        XCTAssertEqual(ops, ["permissions", "sync"])
        XCTAssertEqual(model.clientId, "d-ipad")
        XCTAssertEqual(model.snapshot?.sessionId, "S")
        XCTAssertNil(view.chatUnavailable)

        // A permissions event that turns chat Off locks it.
        model.sessionEvent(Data(#"{"type":"permissions","terminals":"control","chat":"off"}"#.utf8))
        try await waitUntil { !model.canReadPointGuardChat }
        XCTAssertEqual(view.chatUnavailable?.title, "Point Guard chat is locked")

        // The end of another computer's session changes nothing; this one's ends the chat's transport.
        model.sessionEnded(host: "mesh:x/a")
        XCTAssertTrue(model.connected)
        model.sessionEnded(host: "mesh:x/b")
        XCTAssertFalse(model.connected)
        XCTAssertEqual(view.chatUnavailable?.title, "No computer open")
    }

    @MainActor func testGivenOverlappingHistoryRequestsShouldKeepTheLatestSelection() async throws {
        let suite = "point-guard-history-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        model.updatePointGuardChatGrant("read")
        let first = PiConversation(id: "A", title: "First")
        let latest = PiConversation(id: "B", title: "Latest")
        let latestHistory = PiHistory(sessionId: latest.id, title: latest.title, messages: [])

        await model.browse(first) { _ in
            await model.browse(latest) { _ in latestHistory }
            return PiHistory(sessionId: first.id, title: first.title, messages: [])
        }
        XCTAssertEqual(model.browsing?.sessionId, latest.id)

        await model.browse(first) { _ in
            await model.browse(latest) { _ in latestHistory }
            throw PiChatError("Stale request failed")
        }
        XCTAssertEqual(model.browsing?.sessionId, latest.id)
        XCTAssertNil(model.error)
    }

    @MainActor func testGivenIPadGrantDowngradeShouldKeepOnlyAuthorizedPointGuardState() async throws {
        let suite = "point-guard-grant-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        model.updatePointGuardChatGrant("send")
        model.snapshot = PiSnapshot(
            version: 1, epoch: "fixture", revision: 1, busy: true, runId: "run", sessionId: "current",
            title: "Fixture", messages: [PiChatMessage(id: "user", role: "user", text: "Private transcript")],
            tools: [], queue: [PiQueuedText(id: "next", clientId: nil, mode: "after", text: "Pending")],
            dialogs: [], notices: [])
        model.browsing = PiHistory(sessionId: "previous", title: "Fixture history", messages: [])
        model.conversations = [PiConversation(id: "previous", title: "Fixture history")]
        model.editorOffer = "Private draft"

        model.updatePointGuardChatGrant("read")
        XCTAssertTrue(model.canReadPointGuardChat)
        XCTAssertFalse(model.canSendPointGuardChat)
        XCTAssertEqual(model.browsing?.sessionId, "previous")
        XCTAssertEqual(model.snapshot?.queue.first?.id, "next")
        XCTAssertNil(model.editorOffer)
        let stopped = await model.stop()
        XCTAssertFalse(stopped)
        model.browsing = nil
        try await capture(pointGuard(model), name: "iPad Point Guard with View grant and queued message")

        model.updatePointGuardChatGrant("unexpected")
        XCTAssertFalse(model.canReadPointGuardChat)
        XCTAssertFalse(model.canSendPointGuardChat)
        XCTAssertNil(model.snapshot)
        XCTAssertNil(model.browsing)
        XCTAssertTrue(model.transcriptRows.isEmpty)
        XCTAssertTrue(model.conversations.isEmpty)
        try await capture(pointGuard(model), name: "iPad Point Guard after downgrade to Off")
    }
    @MainActor func testGivenOffWhileTheOwnerChangesSessionsShouldRestoreOnlyTheSelectedDraft() throws {
        let suite = "point-guard-scoped-draft-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        model.updatePointGuardChatGrant("send")
        try model.apply(snapshot(session: "B", revision: 1))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        try model.apply(snapshot(session: "A", revision: 2))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        let scope = try XCTUnwrap(model.writeScope)

        model.updatePointGuardChatGrant("read")
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))
        model.updatePointGuardChatGrant("send")
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))

        model.updatePointGuardChatGrant("off")
        try model.apply(snapshot(session: "B", revision: 3))
        XCTAssertNil(model.snapshot)
        model.updatePointGuardChatGrant("send")
        try model.apply(snapshot(session: "B", revision: 3))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])

        let scopeB = try XCTUnwrap(model.writeScope)
        try model.apply(snapshot(session: "A", revision: 4))
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scopeB))
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.attachments.map(\.id), ["A"])
        try model.apply(snapshot(session: "B", revision: 5))
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scopeB))
    }

    @MainActor func testGivenSavedPlayLookupShouldRejectAnExpiredWriteScope() throws {
        let suite = "point-guard-play-scope-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        model.updatePointGuardChatGrant("send")
        try model.apply(snapshot(session: "A", revision: 1))
        model.connected = true

        let priorGrant = try XCTUnwrap(model.writeScope)
        model.updatePointGuardChatGrant("read")
        model.updatePointGuardChatGrant("send")
        XCTAssertTrue(model.canSendPlay)
        model.submit(play: "Late saved prompt", within: priorGrant)
        XCTAssertTrue(model.submissions.isEmpty)
        XCTAssertTrue(model.error?.contains("Run the play again") == true)

        model.error = nil
        let priorConnection = try XCTUnwrap(model.writeScope)
        model.disconnect()
        model.connected = true
        XCTAssertTrue(model.canSendPlay)
        model.submit(play: "Late saved prompt", within: priorConnection)
        XCTAssertTrue(model.submissions.isEmpty)
        XCTAssertTrue(model.error?.contains("Run the play again") == true)
    }

    @MainActor func testGivenGrantChangesWhilePersistingShouldRequireExplicitResubmission() async throws {
        let suite = "point-guard-confirmed-save-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let enteredSave = DispatchSemaphore(value: 0)
        let allowSave = DispatchSemaphore(value: 0)
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory, confirmSubmissionSave: { receipts in
            enteredSave.signal()
            guard allowSave.wait(timeout: .now() + .seconds(60)) == .success else { throw CancellationError() }
            try PiLocalRecoveryStore.save(receipts, name: "submissions", directory: directory)
        })
        model.updatePointGuardChatGrant("send")
        try model.apply(snapshot(session: "A", revision: 1))
        model.connected = true
        model.draft = "Send only with the original grant"
        model.addAttachment(file("A"))
        model.submit(mode: "send")
        do {
            defer { allowSave.signal() }
            // Let the main-actor submission task advance while the persistence writer starts.
            guard try await waitForPersistence({ enteredSave.wait(timeout: .now()) == .success }) else {
                XCTFail("The submission did not reach confirmed persistence.")
                return
            }
            XCTAssertEqual(model.submissions.last?.status, "Sending")
            model.updatePointGuardChatGrant("read")
            model.updatePointGuardChatGrant("send")
        }
        guard try await waitForPersistence({ model.submissions.last?.status != "Sending" }) else {
            XCTFail("The submission did not finish after confirmed persistence.")
            return
        }

        let receipt = try XCTUnwrap(model.submissions.last)
        XCTAssertTrue(receipt.recoverable)
        XCTAssertTrue(receipt.status.contains("access or conversation changed before sending"))
        XCTAssertEqual(receipt.sessionId, "A")
        XCTAssertEqual(receipt.attachments?.map(\.id), ["A"])
    }

    @MainActor private func waitForPersistence(_ ready: () -> Bool) async throws -> Bool {
        let deadline = ContinuousClock.now + .seconds(30)
        while !ready() {
            guard ContinuousClock.now < deadline else { return false }
            try await Task.sleep(for: .milliseconds(20))
        }
        return true
    }

    #endif

    @MainActor func testGivenReceiptFromAnotherSessionShouldRestoreOnlyOnReturnToItsOrigin() throws {
        let suite = "point-guard-scoped-restore-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
        #if os(iOS)
        model.updatePointGuardChatGrant("send")
        #endif
        try model.apply(snapshot(session: "A", revision: 1))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        // A legacy receipt has only its persisted native session ID.
        let receipt = PiSubmission(id: "saved", text: "Recovered A", sessionId: "A", status: "Canceled by Stop",
                                   recoverable: true, attachments: [file("saved-A")])
        let otherHost = PiSubmission(id: "other", text: "Different host", sessionId: "A", status: "Canceled by Stop",
                                     recoverable: true, originHost: "other-host")
        model.submissions = [receipt, otherHost]
        XCTAssertEqual(model.recoverable.map(\.id), ["saved"])
        XCTAssertEqual(model.dismissOnlyRecoveries.map(\.id), ["other"])
        XCTAssertNil(model.recoveryPreview(otherHost))
        let scopeA = try XCTUnwrap(model.writeScope)

        try model.apply(snapshot(session: "B", revision: 2))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertEqual(model.dismissOnlyRecoveries.map(\.id), ["saved", "other"])
        model.restore(receipt, within: scopeA)
        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        XCTAssertEqual(model.submissions.map(\.id), ["saved", "other"])
        model.dismissSubmission(otherHost.id)
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        try model.apply(snapshot(session: "A", revision: 3))
        #if os(iOS)
        let priorGrant = try XCTUnwrap(model.writeScope)
        model.updatePointGuardChatGrant("read")
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertTrue(model.dismissOnlyRecoveries.isEmpty)
        model.restore(receipt, within: priorGrant)
        model.updatePointGuardChatGrant("send")
        model.restore(receipt, within: priorGrant)
        #endif
        let priorConnection = try XCTUnwrap(model.writeScope)
        model.disconnect()
        model.restore(receipt, within: priorConnection)
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft A\n\nRecovered A")
        XCTAssertEqual(model.attachments.map(\.id), ["A", "saved-A"])
        XCTAssertTrue(model.submissions.isEmpty)
        try model.apply(snapshot(session: "B", revision: 4))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
    }

    private func snapshot(session: String, revision: Int) -> PiSnapshot {
        PiSnapshot(version: 1, epoch: "fixture", revision: revision, busy: false, sessionId: session,
                   title: session, messages: [], tools: [], queue: [], dialogs: [], notices: [])
    }

    private func file(_ id: String) -> PiComposerAttachment {
        PiComposerAttachment(id: id, name: id + ".txt", mimeType: "text/plain", data: Data(id.utf8))
    }

}

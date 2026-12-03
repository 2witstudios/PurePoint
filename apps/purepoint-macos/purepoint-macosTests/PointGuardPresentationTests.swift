import SwiftUI
import XCTest
#if os(macOS)
import AppKit
#else
import UIKit
#endif

@testable import PurePoint

final class PointGuardPresentationTests: XCTestCase {
    @MainActor func testGivenBundledPiHistoryShouldCaptureOrdinaryChatBesidePointGuard() throws {
        try compareWithOrdinaryChat(running: false)
    }

    @MainActor func testGivenQueuedPiWorkShouldCaptureRunningChatBesideOrdinaryChat() throws {
        try compareWithOrdinaryChat(running: true)
    }

    @MainActor private func compareWithOrdinaryChat(running: Bool) throws {
        let suite = "point-guard-presentation-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory)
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
        try capture(comparison, name: "\(state) — bundled Pi Point Guard (left) and ordinary chat (right)")
    }

    @MainActor private func pointGuard(_ model: PiChatModel) -> some View {
        PiPointGuardChatView(model: model, showSidebar: .constant(false), isFocused: false)
            .environment(AppState(followsLocalDaemon: false))
    }

    @MainActor private func capture(_ view: some View, name: String) throws {
        let content = view.frame(width: 1_040, height: 560).preferredColorScheme(.dark)
        #if os(macOS)
        let host = NSHostingView(rootView: content)
        let window = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 1_040, height: 560),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        window.orderFront(nil)
        defer { window.orderOut(nil) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))
        let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: bitmap)
        let data = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
        let capture = XCTAttachment(data: data, uniformTypeIdentifier: "public.png")
        #else
        let host = UIHostingController(rootView: content)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1_040, height: 560))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        host.view.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { context in
            window.layer.render(in: context.cgContext)
        }
        let capture = XCTAttachment(image: image)
        #endif
        capture.name = name
        capture.lifetime = .keepAlways
        add(capture)
    }

    #if os(iOS)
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
        try capture(pointGuard(model), name: "iPad Point Guard with View grant and queued message")

        model.updatePointGuardChatGrant("unexpected")
        XCTAssertFalse(model.canReadPointGuardChat)
        XCTAssertFalse(model.canSendPointGuardChat)
        XCTAssertNil(model.snapshot)
        XCTAssertNil(model.browsing)
        XCTAssertTrue(model.transcriptRows.isEmpty)
        XCTAssertTrue(model.conversations.isEmpty)
        try capture(pointGuard(model), name: "iPad Point Guard after downgrade to Off")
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

    @MainActor func testGivenGrantChangesWhilePersistingShouldRequireExplicitResubmission() async throws {
        let suite = "point-guard-confirmed-save-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let saving = expectation(description: "Submission is waiting for confirmed persistence")
        let allowSave = DispatchSemaphore(value: 0)
        let model = PiChatModel(defaults: defaults, recoveryDirectory: directory, confirmSubmissionSave: { receipts in
            saving.fulfill()
            guard allowSave.wait(timeout: .now() + .seconds(10)) == .success else { throw CancellationError() }
            try PiLocalRecoveryStore.save(receipts, name: "submissions", directory: directory)
        })
        model.updatePointGuardChatGrant("send")
        try model.apply(snapshot(session: "A", revision: 1))
        model.connected = true
        model.draft = "Send only with the original grant"
        model.addAttachment(file("A"))
        model.submit(mode: "send")
        let enteredPersistence = await XCTWaiter.fulfillment(of: [saving], timeout: 5)
        XCTAssertEqual(enteredPersistence, .completed)
        XCTAssertEqual(model.submissions.last?.status, "Sending")

        model.updatePointGuardChatGrant("read")
        model.updatePointGuardChatGrant("send")
        allowSave.signal()
        for _ in 0..<50 where model.submissions.last?.status == "Sending" {
            try await Task.sleep(for: .milliseconds(20))
        }

        let receipt = try XCTUnwrap(model.submissions.last)
        XCTAssertTrue(receipt.recoverable)
        XCTAssertTrue(receipt.status.contains("access or conversation changed before sending"))
        XCTAssertEqual(receipt.sessionId, "A")
        XCTAssertEqual(receipt.attachments?.map(\.id), ["A"])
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
        let scopeA = try XCTUnwrap(model.writeScope)

        try model.apply(snapshot(session: "B", revision: 2))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        XCTAssertTrue(model.recoverable.isEmpty)
        model.restore(receipt, within: scopeA)
        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        XCTAssertEqual(model.submissions.map(\.id), ["saved", "other"])

        try model.apply(snapshot(session: "A", revision: 3))
        #if os(iOS)
        let priorGrant = try XCTUnwrap(model.writeScope)
        model.updatePointGuardChatGrant("read")
        XCTAssertTrue(model.recoverable.isEmpty)
        model.restore(receipt, within: priorGrant)
        model.updatePointGuardChatGrant("send")
        model.restore(receipt, within: priorGrant)
        #endif
        let priorConnection = try XCTUnwrap(model.writeScope)
        model.disconnect()
        model.restore(receipt, within: priorConnection)
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.submissions.map(\.id), ["saved", "other"])

        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft A\n\nRecovered A")
        XCTAssertEqual(model.attachments.map(\.id), ["A", "saved-A"])
        XCTAssertEqual(model.submissions.map(\.id), ["other"])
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

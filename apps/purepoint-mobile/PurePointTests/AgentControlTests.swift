import XCTest
import UIKit
import SwiftTerm
@testable import PurePoint

final class AgentControlTests: XCTestCase {
    func testGivenEveryPromptOutcomeShouldKeepUnsentTextAndNeverReplaceNewerTyping() {
        for outcome in [AgentPromptOutcome.confirmed, .sent, .blocked, .failed] {
            var composer = AgentComposer(text: "Original")
            let submission = composer.begin()!
            composer.finish(submission, outcome: outcome, reason: "Reason")
            XCTAssertEqual(composer.text, outcome == .confirmed || outcome == .sent ? "" : "Original")
            XCTAssertEqual(composer.outcome, outcome)
            composer.text = "Next"
            let next = composer.begin()!
            composer.text = "New typing"
            composer.finish(next, outcome: outcome, reason: nil)
            XCTAssertEqual(composer.text, "New typing")
        }
    }

    @MainActor
    func testGivenAProjectOrderShouldListThoseProjectsFirstAndKeepTheRest() throws {
        let projects = try ["/a", "/b", "/c", "/d"].map { id in
            try JSONDecoder().decode(
                WorkspaceProject.self, from: Data(#"{"id":"\#(id)","name":"n","available":true,"error":null}"#.utf8))
        }
        let ordered = AgentControlModel.ordered(projects, by: ["/c", "/gone", "/a"])
        XCTAssertEqual(ordered.map(\.id), ["/c", "/a", "/b", "/d"])
        let receipt = try JSONDecoder().decode(
            WorkspaceOperation.self,
            from: Data(#"{"operationId":"op-0001","state":"succeeded","detail":{"projectIds":["/c","/a"]}}"#.utf8))
        XCTAssertEqual(receipt.detail?.projectIds, ["/c", "/a"])
    }

    @MainActor
    func testGivenALocalBranchRemainsShouldDisplayTheRemovalWarning() async throws {
        let (model, bridge, defaults, suite) = try await AgentControlScenarios.setup()
        defer {
            model.transport(host: "", connected: false)
            defaults.removePersistentDomain(forName: suite)
        }
        let message = "The worktree directory was removed, but its local branch remains."
        bridge.worktreeRemovalReceipt = try AgentControlScenarios.json(
            #"{"operationId":"remove-fixture","state":"succeeded","message":"\#(message)"}"#)
        let actions = WorkspaceActions(defaults: defaults)
        let launch = QuickLaunch(
            id: "remove-fixture", host: model.bridgeIdentity, machine: "local", machineName: "Mac",
            project: "/repo", projectName: "Repo", worktree: "wt-one", branch: "pu/one",
            kind: "removeWorktreeLocal", label: "pu/one")

        actions.run(launch, model: model) { _, _ in XCTFail("Removal cannot open an agent") }
        try await AgentControlScenarios.wait { actions.launches.isEmpty }
        XCTAssertEqual(actions.failure, message)
        XCTAssertNil(actions.review)
        XCTAssertEqual(bridge.operations.filter { $0.0 == "workspace.removeWorktreeLocal" }.count, 1)
    }

    @MainActor
    func testGivenExplicitWorkspaceShouldFindOnlyItsSavedAgentTabs() throws {
        let layout = try JSONDecoder().decode(AgentWorkspaceLayout.self, from: Data("""
            {"id":"ws-a","focusedLeafId":3,"canSplit":true,"panes":[
             {"leafId":0,"activeTabId":2,"tabs":[{"id":0,"kind":"agent","agentId":"a"},
              {"id":2,"kind":"file","path":"notes.md"}]},
             {"leafId":3,"activeTabId":4,"tabs":[{"id":4,"kind":"agent","agentId":"b"}]}]}
            """.utf8))
        XCTAssertEqual(layout.location(ofAgent: "a")?.tab.id, 0)
        XCTAssertEqual(layout.location(ofAgent: "b")?.pane.leafId, 3)
        XCTAssertNil(layout.location(ofAgent: "other-agent-in-this-worktree"))
    }

    @MainActor
    func testGivenExplicitLaunchShouldPersistItsPaneAndKeepOrdinaryLaunchSeparate() throws {
        let separately = QuickLaunch(
            id: "form-001", host: "bridge", machine: "machine", machineName: "Mac",
            project: "/repo", projectName: "Repo", worktree: "wt-one", branch: "fixture",
            kind: "spawn", label: "Codex", agentType: "codex")
        XCTAssertNil(separately.fields["workspaceId"])
        var placed = separately
        placed.placement = AgentWorkspacePlacement(workspaceId: "ws-anchor", anchorAgentId: "ag-anchor",
                                                   leafId: 3, action: .splitBelow)
        let restored = try JSONDecoder().decode(QuickLaunch.self, from: JSONEncoder().encode(placed))
        XCTAssertEqual(restored.fields["workspaceId"] as? String, "ws-anchor")
        XCTAssertEqual(restored.fields["anchorAgentId"] as? String, "ag-anchor")
        XCTAssertEqual(restored.fields["leafId"] as? Int, 3)
        XCTAssertEqual(restored.fields["placementAction"] as? String, "splitBelow")
    }

    func testGivenUnknownScreenAwarePhaseShouldBlockPromptWhileLegacyStaysUnconfirmed() throws {
        for phase in ["null", "\"unknown\""] {
            let wire =
                "{\"id\":\"a\",\"name\":\"A\",\"agentType\":\"claude\",\"state\":\"waiting\",\"screenAware\":true,\"phase\":"
                + phase + "}"
            let agent = try JSONDecoder().decode(ControlledAgent.self, from: Data(wire.utf8))
            XCTAssertNotNil(agent.promptBlockReason)
            let legacy = try JSONDecoder().decode(
                ControlledAgent.self, from: Data(wire.replacingOccurrences(of: "true", with: "false").utf8))
            XCTAssertNil(legacy.promptBlockReason)
        }
    }

    func testGivenQuickKeysShouldUseFixedBridgeNamesAndExactTerminalBytes() {
        XCTAssertEqual(
            AgentQuickKey.allCases.map(\.rawValue),
            ["Esc", "Ctrl-C", "Tab", "Enter", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "y", "n"])
        XCTAssertEqual(
            AgentQuickKey.allCases.map(\.bytes),
            [[27], [3], [9], [13], [27, 91, 65], [27, 91, 66], [27, 91, 68], [27, 91, 67], [121], [110]])
    }

    func testGivenEditKeysShouldSendBackspaceAndLineClearAsLiteralControlCharacters() {
        XCTAssertEqual(AgentEditKey.allCases.map(\.bytes), [[127], [21]])
        XCTAssertEqual(AgentEditKey.allCases.map(\.text), ["\u{7f}", "\u{15}"])
    }

    func testGivenFailedSendShouldRequireConfirmationOnlyToResendThatSameText() {
        for outcome in [AgentPromptOutcome.confirmed, .sent, .blocked, .failed] {
            var composer = AgentComposer(text: "Once")
            composer.finish(composer.begin()!, outcome: outcome, reason: nil)
            XCTAssertEqual(composer.resendNeedsConfirmation, outcome == .failed, "\(outcome)")
        }
        var composer = AgentComposer(text: "Once")
        composer.finish(composer.begin()!, outcome: .failed, reason: "Delivery uncertain", uncertain: true)
        composer.text = "Once, edited"
        XCTAssertFalse(composer.resendNeedsConfirmation)
        composer.text = "Once"
        XCTAssertTrue(composer.resendNeedsConfirmation)
        composer.finish(composer.begin()!, outcome: .confirmed, reason: nil)
        XCTAssertFalse(composer.resendNeedsConfirmation)
    }

    func testGivenFailedTextShouldStayMarkedUntilALaterFailureReplacesIt() {
        var composer = AgentComposer(text: "Prompt A")
        composer.finish(composer.begin()!, outcome: .failed, reason: "Delivery uncertain", uncertain: true)
        // A blocked send of other text says nothing about whether A arrived.
        composer.text = "Prompt B"
        composer.finish(composer.begin()!, outcome: .blocked, reason: "agent input is busy")
        composer.text = "Prompt A"
        XCTAssertTrue(composer.resendNeedsConfirmation)
        // Neither does a successful send of other text.
        composer.text = "Prompt C"
        composer.finish(composer.begin()!, outcome: .confirmed, reason: nil)
        composer.text = "Prompt A"
        XCTAssertTrue(composer.resendNeedsConfirmation)
        // Only a later failure replaces the marked text.
        composer.text = "Prompt D"
        composer.finish(composer.begin()!, outcome: .failed, reason: "Fixture failure")
        XCTAssertTrue(composer.resendNeedsConfirmation)
        composer.text = "Prompt A"
        XCTAssertFalse(composer.resendNeedsConfirmation)
    }

    func testGivenSavedRecoveriesShouldMarkTheirTextUnlessBlocked() {
        let composer = AgentComposer(text: "Once")
        func record(_ status: String, _ text: String = "Once") -> AgentPromptRecovery {
            AgentPromptRecovery(id: UUID(), text: text, status: status, reason: nil)
        }
        XCTAssertFalse(composer.needsConfirmationToSend(given: []), "A fresh draft stays unmarked")
        XCTAssertTrue(composer.needsConfirmationToSend(given: [record(AgentPromptOutcome.failed.label)]))
        XCTAssertTrue(composer.needsConfirmationToSend(given: [record("Delivery uncertain")]))
        XCTAssertFalse(
            composer.needsConfirmationToSend(given: [record(AgentPromptOutcome.blocked.label)]),
            "A blocked send never typed anything")
        XCTAssertFalse(
            composer.needsConfirmationToSend(given: [record(AgentPromptOutcome.failed.label, "Other text")]),
            "Only the same text is a resend")
    }

    @MainActor func testGivenRelaunchShouldStillConfirmResendOfAnUnsettledSend() async throws {
        try await AgentControlScenarios.relaunchKeepsResendConfirmation()
    }

    @MainActor func testGivenEditKeysShouldReachOnlyTheOpenAgentAsRawInput() async throws {
        try await AgentControlScenarios.editKeysAreRawAndFencedToTheirScreen()
    }

    func testGivenHostMachineAndAgentScopesShouldNeverShareDrafts() throws {
        let a = AgentScope(host: "host-a", machine: "local", agent: "agent")
        XCTAssertNotEqual(a.storageKey, AgentScope(host: "host-b", machine: "local", agent: "agent").storageKey)
        XCTAssertNotEqual(a.storageKey, AgentScope(host: "host-a", machine: "remote", agent: "agent").storageKey)
        XCTAssertNotEqual(a.storageKey, AgentScope(host: "host-a", machine: "local", agent: "other").storageKey)
    }

    func testGivenWireInventoryShouldDecodeOfflineLegacyAndDialogPriority() throws {
        let data = Data(
            #"{"machines":[{"id":"local","name":"Mac","online":true,"protocolVersion":10,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[{"id":"a","name":"A","agentType":"claude","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":12,"startedAt":"2026-10-16T00:00:00Z"},{"id":"b","name":"B","agentType":"codex","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"dialog","idleSeconds":null,"startedAt":""}]},{"id":"old","name":"Offline","online":false,"protocolVersion":null,"screenMayBeInexact":true,"error":"Unavailable","complete":false,"agents":[]}]}"#
                .utf8)
        let inventory = try JSONDecoder().decode(AgentInventory.self, from: data)
        XCTAssertEqual(inventory.machines[0].projects[0].agents.map(\.id), ["b", "a"])
        XCTAssertEqual(inventory.machines[0].agents[0].idleSeconds, 12)
        XCTAssertFalse(inventory.machines[1].online)
        XCTAssertTrue(inventory.machines[1].screenMayBeInexact)
        XCTAssertNotNil(inventory.machines[0].agents[1].promptBlockReason)
    }

    func testGivenTerminalEventsShouldDecodeResetSizeAndUnknownFields() throws {
        let reset = try JSONDecoder().decode(
            AgentTerminalEvent.self, from: Data(#"{"type":"terminal.reset","streamId":"s","reason":"gap"}"#.utf8))
        XCTAssertEqual(reset.type, "terminal.reset")
        let size = try JSONDecoder().decode(
            AgentTerminalEvent.self,
            from: Data(#"{"type":"terminal.size","streamId":"s","cols":140,"rows":42,"future":true}"#.utf8))
        XCTAssertEqual(size.cols, 140)
        XCTAssertEqual(size.rows, 42)
    }
}

extension AgentControlTests {
    @MainActor func testGivenAttachedFilesShouldUploadInChunksAndAddQuotedPathsToTheDraft() async throws {
        try await AgentControlScenarios.attachmentsUploadInChunksAndAddPathsToTheDraft()
    }

    func testGivenLongMultibyteNameShouldFitTheBridgeLimitBetweenCharactersAndKeepItsExtension() {
        let wide = String(repeating: "\u{6587}", count: 70) + ".txt"
        XCTAssertEqual(wide.utf8.count, 214)
        let fitted = AgentAttachment.fittedName(wide)
        XCTAssertLessThanOrEqual(fitted.utf8.count, AgentAttachment.maxNameBytes)
        XCTAssertEqual(fitted, String(repeating: "\u{6587}", count: 65) + ".txt")
        let emoji = String(repeating: "\u{1F469}\u{200D}\u{1F4BB}", count: 30)
        XCTAssertEqual(AgentAttachment.fittedName(emoji), String(repeating: "\u{1F469}\u{200D}\u{1F4BB}", count: 18))
        XCTAssertEqual(AgentAttachment.fittedName("notes.txt"), "notes.txt")
    }

    @MainActor func testGivenNewerDraftShouldRetainFailedOriginalAcrossNavigationHostsAndRelaunch() async throws {
        try await AgentControlScenarios.failedOriginalAndNewerDraftSurviveNavigationHostChangeAndRelaunch()
    }

    @MainActor func testGivenScreenExitShouldKeepUncertainDraftAndCloseOnlyOriginatingTransport() async throws {
        try await AgentControlScenarios.closeUsesOriginatingTransportAndNeverLeavesPendingDraft()
    }

    func testReplacingAChatKeepsTheDestinationOpen() async throws {
        try await AgentControlScenarios.replacingAChatKeepsTheDestinationOpen()
    }

    @MainActor func testGivenEveryPromptResultShouldKeepDraftsAndReconnectMustNeverResend() async throws {
        try await AgentControlScenarios.allPromptOutcomesAndNoResend()
    }
    @MainActor func testGivenTransportDropShouldReopenSameAgentOnlyOnSameHostUnlessClosed() async throws {
        try await AgentControlScenarios.reconnectReopensDroppedAgentOnlyOnSameHost()
    }
    @MainActor func testGivenARelaunchedPhoneShouldRestoreOnlyTheExactNestedAgent() async throws {
        try await AgentControlScenarios.relaunchedSelectionUsesExactNestedDestination()
    }
    @MainActor func testGivenDroppedAgentMissingAfterReconnectShouldStayClosed() async throws {
        try await AgentControlScenarios.reconnectSkipsDroppedAgentMissingFromInventory()
    }
    @MainActor func testGivenEventsBeforeOpenReceiptAndResetShouldRenderOnlyCurrentSnapshot() async throws {
        try await AgentControlScenarios.eventsBeforeReceiptAndReset()
    }
    @MainActor func testGivenHostSwitchShouldFenceLateOpenAndOldTextBindings() async throws {
        try await AgentControlScenarios.hostSwitchFencesLateOpenAndDraftCallbacks()
    }
    @MainActor func testGivenDowngradeShouldDisableInputImmediatelyAndPreserveUncertainDraft() async throws {
        try await AgentControlScenarios.downgradeAndLateReceipt()
    }
    @MainActor func testGivenHostSwitchShouldKeepLateReceiptInOriginatingRecoveryOnly() async throws {
        try await AgentControlScenarios.hostSwitchFencesLatePromptReceipt()
    }
}

extension AgentControlTests {
    @MainActor func testGivenHeldInventoryShouldCoalesceKeysAndPreserveMaximumUncertainPrompt() async throws {
        try await AgentControlScenarios.heldInventoryCoalescesAndMaximumPromptKeepsNewDraft()
    }
}

extension AgentControlTests {
    func testGivenScopedPinsShouldSurviveSwarmAndHideOnlyShortcut() throws {
        var preferences = AgentNavigationPreferences()
        let selected = AgentScope(host: "bridge-a", machine: "daemon", agent: "worker")
        let other = AgentScope(host: "bridge-b", machine: "daemon", agent: "worker")
        preferences.pin(selected)
        for index in 0..<30 { preferences.interact(AgentScope(host: "bridge-a", machine: "daemon", agent: "swarm\(index)")) }
        XCTAssertTrue(preferences.isPinned(selected)); XCTAssertFalse(preferences.isPinned(other))
        let restored = try JSONDecoder().decode(AgentNavigationPreferences.self, from: JSONEncoder().encode(preferences))
        XCTAssertEqual(restored, preferences)
        preferences.hide(selected); XCTAssertTrue(preferences.isHidden(selected)); XCTAssertFalse(preferences.isPinned(selected))
        preferences.interact(selected); XCTAssertFalse(preferences.isHidden(selected))
    }
    func testGivenPendingManagementFormShouldPersistOriginalOperationWithoutReplay() throws {
        var form = WorkspaceFormDraft()
        form.operationId = UUID().uuidString; form.state = "uncertain"; form.prompt = "Start this work"
        let restored = try JSONDecoder().decode(WorkspaceFormDraft.self, from: JSONEncoder().encode(form))
        XCTAssertEqual(restored, form)
        XCTAssertNotNil(restored.operationId)
    }
}

extension AgentControlTests {
    @MainActor func testGivenOfflineInventoryShouldKeepPinsAndFenceLateManagementOnDowngrade() async throws {
        try await AgentControlScenarios.workspaceFencesAndOfflinePins()
    }
}

extension AgentControlTests {
    @MainActor func testGivenVisibleSlowInventoryShouldStaySingleFlightAndPauseOffscreen() async throws {
        try await AgentControlScenarios.visibleInventoryFreshnessIsSingleFlightAndPauses()
    }
    func testGivenHistoryOpenWhenDialogArrivesShouldPresentOnlyForOriginatingSelection() {
        var overlays = MobileOverlayState()
        overlays.openHistory(); overlays.dialogArrived(selection: 17)
        XCTAssertFalse(overlays.history); XCTAssertFalse(overlays.navigator)
        XCTAssertTrue(overlays.shouldPresentDialog(selection: 17))
        XCTAssertFalse(overlays.shouldPresentDialog(selection: 18))
    }
}

extension AgentControlTests {
    @MainActor func testGivenNoPromptAcknowledgementShouldLabelUncertainAndRetainBothDrafts() async throws {
        try await AgentControlScenarios.thrownPromptReceiptIsUncertainAndKeepsBothDrafts()
    }
}

extension AgentControlTests {
    @MainActor func testGivenSkippedOfflineOrFailedRefreshShouldNotPermitSeparateLaunch() async throws {
        try await AgentControlScenarios.authoritativeReviewRequiresSuccessfulFreshInventory()
    }
}

extension AgentControlTests {
    @MainActor func testGivenDuplicateInventoryShouldKeepFirstScopedIdentityWithoutDuplicateRows() async throws {
        try await AgentControlScenarios.duplicateInventoryKeepsFirstScopedIdentity()
    }
    @MainActor func testGivenWorkspaceOnlyGrantToggleShouldPreserveTerminalPromptConfirmation() async throws {
        try await AgentControlScenarios.workspaceGrantToggleDoesNotInvalidatePrompt()
    }
}

extension AgentControlTests {
    func testGivenMissingScopedAgentShouldShowIdentityFallbackWithoutPointGuardStatus() {
        let context = AgentDestinationContext.resolve(scope: AgentScope(host: "bridge", machine: "remote", agent: "worker"), machines: [], connected: true)
        XCTAssertEqual(context.agentName, "worker")
        XCTAssertEqual(context.machineName, "remote")
        XCTAssertEqual(context.projectLabel, "Project unavailable")
        XCTAssertEqual(context.worktreeLabel, "Location unavailable")
        XCTAssertTrue(context.status.contains("Unavailable"))
    }
}

extension AgentControlTests {
    func testGivenMaximumFleetScheduleShouldKeepAgentsDeadlineBeyondEveryBoundedBatch() {
        let maximumMachines = 32, concurrentMachines = 4
        let batches = (maximumMachines + concurrentMachines - 1) / concurrentMachines
        let seconds = batches * (5 + 5 + max(5, 5))
        XCTAssertEqual(seconds, 120)
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "agents"), UInt64(seconds + 30) * 1_000_000_000)
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "agent.prompt"), 390_000_000_000)
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "sync"), 35_000_000_000)
    }
}

extension AgentControlTests {
    @MainActor func testGivenHeldWorkspaceLaunchShouldKeepReceiptAndDurableUncertainFormWithoutReplay() async throws {
        try await AgentControlScenarios.heldWorkspaceSpawnReceiptPreservesDurableRecoveryAndNeverReplays()
    }
    func testGivenWorkspaceOperationsShouldUseOnlyTheirExplicitReceiptBudgets() {
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "workspace.spawn"), 440_000_000_000)
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "workspace.terminal"), 145_000_000_000)
        XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: "workspace.selectTab"), 50_000_000_000)
        for operation in ["workspace.createWorktree", "workspace.rename", "workspace.stop"] {
            XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: operation), 100_000_000_000)
        }
        for operation in ["workspace.catalog", "workspace.layout", "workspace.operation", "workspace.unrecognized", "sync"] {
            XCTAssertEqual(MobileRPCTiming.timeoutNanoseconds(for: operation), 35_000_000_000)
        }
    }
}

@MainActor private final class TerminalGesturePan: UIPanGestureRecognizer {
    var touchCount = 1
    var phase: UIGestureRecognizer.State = .changed
    var movement = CGPoint.zero
    override var numberOfTouches: Int { touchCount }
    override var state: UIGestureRecognizer.State {
        get { phase }
        set { phase = newValue }
    }
    override func translation(in view: UIView?) -> CGPoint { movement }
    override func setTranslation(_ translation: CGPoint, in view: UIView?) { movement = translation }
}

@MainActor private final class TerminalGesturePinch: UIPinchGestureRecognizer {
    var touchCount = 0
    var phase: UIGestureRecognizer.State = .possible
    override var numberOfTouches: Int { touchCount }
    override var state: UIGestureRecognizer.State {
        get { phase }
        set { phase = newValue }
    }
}

@MainActor private final class TerminalGestureScroll: UIScrollView {
    let testPinch = TerminalGesturePinch()
    override var pinchGestureRecognizer: UIPinchGestureRecognizer? { testPinch }
}

extension AgentControlTests {
    @MainActor func testGivenWheelPanAlreadyRecognizedShouldStillAllowViewportPinch() {
        let coordinator = AgentTerminalView.Coordinator()
        let scroll = TerminalGestureScroll()
        coordinator.scroll = scroll
        let pan = TerminalGesturePan()
        XCTAssertTrue(coordinator.gestureRecognizer(pan, shouldRecognizeSimultaneouslyWith: scroll.testPinch))
        XCTAssertFalse(coordinator.gestureRecognizer(pan, shouldRecognizeSimultaneouslyWith: scroll.panGestureRecognizer))
        XCTAssertFalse(coordinator.gestureRecognizer(pan, shouldRecognizeSimultaneouslyWith: UIPinchGestureRecognizer()))
    }

    @MainActor func testGivenSecondTouchAfterWheelPanBeganShouldStopWheelForwardingDuringPinch() {
        let coordinator = AgentTerminalView.Coordinator()
        let scroll = TerminalGestureScroll()
        coordinator.scroll = scroll
        let pan = TerminalGesturePan()
        XCTAssertTrue(coordinator.canForwardScroll(pan))
        // The pan may still report one tracked touch after a second finger arrives.
        scroll.testPinch.touchCount = 2
        XCTAssertFalse(coordinator.canForwardScroll(pan))
        scroll.testPinch.touchCount = 1
        scroll.testPinch.phase = .changed
        XCTAssertFalse(coordinator.canForwardScroll(pan))
        scroll.testPinch.phase = .ended
        pan.touchCount = 2
        XCTAssertFalse(coordinator.canForwardScroll(pan))
        pan.touchCount = 0
        XCTAssertFalse(coordinator.canForwardScroll(pan))
        pan.touchCount = 1
        XCTAssertTrue(coordinator.canForwardScroll(pan))
    }
}


extension AgentControlTests {
    @MainActor func testGivenPinchDuringWheelPanShouldDiscardTranslationBeforePanResumes() {
        let coordinator = AgentTerminalView.Coordinator()
        let scroll = TerminalGestureScroll()
        coordinator.scroll = scroll
        let pan = TerminalGesturePan()
        scroll.testPinch.touchCount = 2
        pan.movement = CGPoint(x: 24, y: 120)
        coordinator.scrollAgent(pan)
        XCTAssertEqual(pan.movement, .zero)
        // A continuing pinch can still be active after its touch count drops.
        scroll.testPinch.touchCount = 1
        scroll.testPinch.phase = .changed
        pan.movement = CGPoint(x: 6, y: 60)
        coordinator.scrollAgent(pan)
        XCTAssertEqual(pan.movement, .zero)
        scroll.testPinch.phase = .ended
        pan.movement = CGPoint(x: 0, y: 12)
        XCTAssertTrue(coordinator.canForwardScroll(pan))
        XCTAssertEqual(pan.translation(in: nil).y, 12, "Only subsequent pan movement remains")
    }
}

extension AgentControlTests {
    @MainActor func testGivenAgentEnablesMouseModeShouldNotAddCompetingTerminalPan() {
        let terminal = ReadOnlyAgentTerminal(frame: CGRect(x: 0, y: 0, width: 800, height: 480))
        terminal.feed(text: "\u{1b}[?1049h\u{1b}[?1003h\u{1b}[?1006h")
        XCTAssertTrue(terminal.getTerminal().isCurrentBufferAlternate)
        XCTAssertNotEqual(terminal.getTerminal().mouseMode, .off)
        let pans = (terminal.gestureRecognizers ?? []).filter { $0 is UIPanGestureRecognizer }
        XCTAssertEqual(pans.count, 1)
        XCTAssertTrue(pans.first === terminal.panGestureRecognizer, "Only the view's own scroll pan remains")
    }

    @MainActor func testGivenReadOnlyTerminalShouldNotOfferSwiftTermSelectionGestures() {
        let terminal = ReadOnlyAgentTerminal(frame: CGRect(x: 0, y: 0, width: 800, height: 480))
        terminal.disableBuiltInSelection()
        let selecting = (terminal.gestureRecognizers ?? []).filter {
            ($0 is UITapGestureRecognizer || $0 is UILongPressGestureRecognizer) && $0.isEnabled
        }
        XCTAssertTrue(selecting.isEmpty, "Taps belong to the viewport's fit-width and keyboard gestures")
    }

    @MainActor
    func testRemovalInvalidatesAStaleRefreshAndKeepsUnrelatedProjects() async throws {
        try await AgentControlScenarios.removalInvalidatesAStaleRefreshAndKeepsUnrelatedProjects()
    }
}

// MARK: - MESH-TREE.3: projects by project ID

final class PhoneProjectGroupingTests: XCTestCase {
    private static let head = "0123456789abcdef0123456789abcdef01234567"

    private func project(_ root: String, name: String, identity: String? = nil, available: Bool = true) -> String {
        let fields = identity.map { #","identity":\#($0)"# } ?? ""
        return #"{"id":"\#(root)","name":"\#(name)","available":\#(available),"error":null\#(fields)}"#
    }

    private func identity(_ id: String, key: String? = nil, branch: String? = nil, head: String? = nil) -> String {
        var fields = [#""projectId":"\#(id)""#]
        if let key { fields.append(#""remoteKey":"\#(key)""#) }
        if let branch { fields.append(#""currentBranch":"\#(branch)""#) }
        if let head { fields.append(#""head":"\#(head)""#) }
        return "{" + fields.joined(separator: ",") + "}"
    }

    private func machine(
        _ id: String, name: String, online: Bool = true, projects: [String], worktrees: String = "[]",
        home: String? = nil, agents: String = "[]", metadataStatus: String = "complete"
    ) throws -> AgentMachine {
        let homeField = home.map { #","machineHome":{"id":"\#($0)","name":"Home","available":true,"error":null}"# } ?? ""
        let json = #"{"id":"\#(id)","name":"\#(name)","online":\#(online),"protocolVersion":23,"screenMayBeInexact":false,"error":\#(online ? "null" : "\"Machine unavailable\""),"complete":true,"agents":\#(agents),"projects":[\#(projects.joined(separator: ","))],"worktrees":\#(worktrees),"metadataStatus":"\#(metadataStatus)"\#(homeField)}"#
        return try JSONDecoder().decode(AgentMachine.self, from: Data(json.utf8))
    }

    func testGivenTheSameProjectIdOnTwoComputersShouldShowOneProjectWithACheckoutPerComputerByName() throws {
        let key = "github.com/2witstudios/purepoint"
        let studio = try machine("studio", name: "Studio", projects: [
            project("/Users/me/purepoint", name: "purepoint", identity: identity("p-abcdefghijklmnop", key: key, branch: "main"))])
        let mini = try machine("mini", name: "Mini", projects: [
            project("/home/me/pp", name: "pp", identity: identity("p-abcdefghijklmnop", key: key, branch: "pu/hub"))])
        let groups = PhoneProjectGrouping.groups([studio, mini], connected: true)
        XCTAssertEqual(groups.count, 1)
        XCTAssertEqual(groups[0].id, "p-abcdefghijklmnop")
        XCTAssertEqual(groups[0].name, "purepoint")
        XCTAssertEqual(groups[0].remoteKey, key)
        XCTAssertEqual(groups[0].checkouts.map(\.location.badge), ["Mini", "Studio"])
        XCTAssertEqual(groups[0].checkouts.map(\.title), ["pu/hub", "main"])
        // Actions keep the checkout's machine and root as their address.
        XCTAssertEqual(groups[0].checkouts.map(\.machine.id), ["mini", "studio"])
        XCTAssertEqual(groups[0].checkouts.map(\.project.id), ["/home/me/pp", "/Users/me/purepoint"])
    }

    /// MESH-ONE: every computer's bridge calls its own machine `local`; merged, each checkout keeps
    /// its computer by host, and only the disconnected computer's rows grey.
    func testGivenTwoComputersBothCallingTheirMachineLocalShouldKeepEachCheckoutApart() throws {
        let p = project("/repo", name: "repo", identity: identity("p-aaaaaaaaaaaaaaaa", key: "h/o/repo", branch: "main"))
        let studio = try machine("local", name: "Studio", projects: [p]).on("mesh:x/m-studio")
        let mini = try machine("local", name: "Mini", projects: [p]).on("mesh:x/m-mini")
        let group = try XCTUnwrap(PhoneProjectGrouping.groups([studio, mini], connected: { $0.host == "mesh:x/m-studio" }).first)
        XCTAssertEqual(group.checkouts.map(\.location.badge), ["Mini", "Studio"])
        XCTAssertEqual(group.checkouts.map(\.machine.host), ["mesh:x/m-mini", "mesh:x/m-studio"])
        XCTAssertEqual(group.checkouts.map(\.isReachable), [false, true])
        XCTAssertEqual(Set(group.checkouts.map(\.id)).count, 2)
        XCTAssertEqual(group.branchesOnSeveralComputers, ["main"], "the same machine ID on two computers is still two computers")

        // The remembered location is the computer, not the shared machine ID.
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "test.locations.\(UUID().uuidString)"))
        PhoneWorktreeLocations.remember(group.checkouts[1], in: group, defaults: defaults)
        XCTAssertEqual(PhoneWorktreeLocations.defaultChoice(group, remembered: PhoneWorktreeLocations.remembered(group, defaults: defaults))?.machine.host,
                       "mesh:x/m-studio")
        XCTAssertNil(PhoneWorktreeLocations.group(machine: "local", project: "/repo", host: "mesh:x/m-other", in: [group]))
    }

    func testGivenEveryBadgeShouldNameItsComputerBecauseAPhoneHasNoLocal() throws {
        let local = try machine("local", name: "MacBook", projects: [project("/a", name: "a", identity: identity("p-aaaaaaaaaaaaaaaa", key: "h/o/a"))])
        let groups = PhoneProjectGrouping.groups([local], connected: true)
        XCTAssertEqual(groups[0].checkouts[0].location.badge, "MacBook")
    }

    func testGivenADaemonBelow23ShouldGroupEachRootOnItsOwnAsBefore() throws {
        let old = try machine("old", name: "Old", projects: [project("/x/app", name: "app"), project("/x/web", name: "web")])
        let other = try machine("other", name: "Other", projects: [project("/x/app", name: "app")])
        let groups = PhoneProjectGrouping.groups([old, other], connected: true)
        XCTAssertEqual(groups.map(\.name), ["app", "web", "app"])
        XCTAssertEqual(groups.map(\.id), [
            WorkspaceLocation.key(["old", "/x/app"]), WorkspaceLocation.key(["old", "/x/web"]),
            WorkspaceLocation.key(["other", "/x/app"]),
        ])
        XCTAssertEqual(groups[0].checkouts[0].title, "app")
    }

    func testGivenAForkWithItsOwnOriginShouldBeASeparateProject() throws {
        let a = try machine("a", name: "A", projects: [project("/up", name: "up", identity: identity("p-aaaaaaaaaaaaaaaa", key: "github.com/up/repo"))])
        let b = try machine("b", name: "B", projects: [project("/fork", name: "fork", identity: identity("p-bbbbbbbbbbbbbbbb", key: "github.com/me/repo"))])
        XCTAssertEqual(PhoneProjectGrouping.groups([a, b], connected: true).count, 2)
    }

    func testGivenAnOfflineComputerShouldKeepItsCheckoutsGreyedWithTheReason() throws {
        let away = try machine("away", name: "Away", online: false, projects: [
            project("/p", name: "p", identity: identity("p-aaaaaaaaaaaaaaaa", key: "h/o/p", branch: "main"))],
            worktrees: #"[{"projectId":"/p","id":"wt-1","name":"one","path":"/p/.pu/worktrees/wt-1","branch":"pu/one","status":"active","agentIds":[],"gitProjectId":"p-aaaaaaaaaaaaaaaa"}]"#,
            metadataStatus: "offline")
        let groups = PhoneProjectGrouping.groups([away], connected: true)
        let checkout = try XCTUnwrap(groups.first?.checkouts.first)
        XCTAssertFalse(checkout.isReachable)
        XCTAssertEqual(checkout.location.unreachableReason, "Machine unavailable")
        XCTAssertEqual(checkout.title, "main")
        XCTAssertEqual(checkout.worktrees.map(\.branch), ["pu/one"])
        XCTAssertEqual(checkout.worktrees.first?.gitProjectId, "p-aaaaaaaaaaaaaaaa")

        let online = try machine("on", name: "On", projects: [project("/q", name: "q")])
        let disconnected = PhoneProjectGrouping.groups([online], connected: false)
        XCTAssertEqual(disconnected[0].checkouts[0].location.unreachableReason, "Bridge disconnected")
    }

    func testGivenTheProjectRowShouldActOnTheFirstReachableCheckout() throws {
        let key = "h/o/p"
        let a = try machine("a", name: "A", online: false, projects: [project("/a", name: "p", identity: identity("p-aaaaaaaaaaaaaaaa", key: key))], metadataStatus: "offline")
        let b = try machine("b", name: "B", projects: [project("/b", name: "p", identity: identity("p-aaaaaaaaaaaaaaaa", key: key))])
        let group = try XCTUnwrap(PhoneProjectGrouping.groups([a, b], connected: true).first)
        XCTAssertEqual(group.primary?.machine.id, "b")
    }

    func testGivenHomeShouldNotBecomeAProject() throws {
        let zed = try machine("z", name: "Zed", projects: [project("/home", name: "Home")], home: "/home")
        let alpha = try machine("a", name: "alpha", projects: [])
        XCTAssertTrue(PhoneProjectGrouping.groups([zed, alpha], connected: true).isEmpty)
    }

    func testGivenHomeSessionsShouldListThemInTheHomeGroupAndNameComputersOnlyWhenTwoRunSome() throws {
        let zed = try machine("z", name: "Zed", projects: [], home: "/home", agents: #"[{"id":"claude","name":"claude","agentType":"claude","state":"waiting","projectRoot":"/home","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":1,"startedAt":""},{"id":"other","name":"other","agentType":"claude","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":1,"startedAt":""}]"#)
        let alpha = try machine("a", name: "alpha", projects: [], home: "/ahome")
        let one = try XCTUnwrap(PhoneHomeGroup.make([zed, alpha], connected: true))
        XCTAssertEqual(one.sessions.map(\.agent.id), ["claude"])
        XCTAssertEqual(one.sessions.map(\.namesComputer), [false])
        XCTAssertEqual(one.launchMachine?.id, "z")
        let busy = try machine("a", name: "alpha", projects: [], home: "/ahome", agents: #"[{"id":"term","name":"term","agentType":"claude","state":"waiting","projectRoot":"/ahome","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":1,"startedAt":""}]"#)
        let two = try XCTUnwrap(PhoneHomeGroup.make([zed, busy], connected: true))
        XCTAssertEqual(two.sessions.map(\.id), ["z/claude", "a/term"])
        XCTAssertEqual(two.sessions.map(\.namesComputer), [true, true])
    }

    func testGivenNoHomeSessionsAndNoComputerToStartOneShouldHideTheHomeGroup() throws {
        let idle = try machine("z", name: "Zed", projects: [], home: "/home")
        XCTAssertNil(PhoneHomeGroup.make([idle], connected: false))
        XCTAssertNil(PhoneHomeGroup.make([try machine("n", name: "none", projects: [])], connected: true))
        XCTAssertNotNil(PhoneHomeGroup.make([idle], connected: true))
    }

    func testGivenTheSameBranchOnTwoComputersShouldNameOnlyThoseRowsComputers() throws {
        let p = { (root: String, branch: String) in self.project(root, name: "p", identity: self.identity("p-aaaaaaaaaaaaaaaa", key: "h/o/p", branch: branch)) }
        let worktree = { (root: String) in
            #"[{"projectId":"\#(root)","id":"wt-1","name":"one","path":"\#(root)/.pu/worktrees/wt-1","branch":"pu/one","status":"active","agentIds":[],"gitProjectId":"p-aaaaaaaaaaaaaaaa"}]"#
        }
        let a = try machine("a", name: "A", projects: [p("/a", "main")], worktrees: worktree("/a"))
        let b = try machine("b", name: "B", projects: [p("/b", "dev")], worktrees: worktree("/b"))
        let c = try machine("c", name: "C", projects: [p("/c", "main")])
        let group = try XCTUnwrap(PhoneProjectGrouping.groups([a, b, c], connected: true).first)
        XCTAssertEqual(group.branchesOnSeveralComputers, ["main", "pu/one"])
        let alone = try XCTUnwrap(PhoneProjectGrouping.groups([a], connected: true).first)
        XCTAssertEqual(alone.branchesOnSeveralComputers, [])
    }

    func testGivenADetachedHeadOrNoRemoteShouldTitleAndMarkTheCheckout() throws {
        let m = try machine("m", name: "M", projects: [
            project("/d", name: "d", identity: identity("p-dddddddddddddddd", key: "h/o/d", head: Self.head)),
            project("/l", name: "scratch", identity: identity("l-llllllllllllllll")),
        ])
        let groups = PhoneProjectGrouping.groups([m], connected: true)
        XCTAssertEqual(groups[0].checkouts[0].title, "detached at 0123456")
        XCTAssertFalse(groups[0].isLocalOnly)
        XCTAssertEqual(groups[1].name, "scratch")
        XCTAssertTrue(groups[1].isLocalOnly)
    }

    func testGivenARepoNameShouldTitleTheProjectInItsOriginalCaseElseTheRemoteKeyTail() throws {
        let named = try machine("a", name: "A", projects: [project("/a", name: "a", identity: #"{"projectId":"p-aaaaaaaaaaaaaaaa","remoteKey":"github.com/2witstudios/purepoint","repoName":"PurePoint"}"#)])
        let unnamed = try machine("b", name: "B", projects: [project("/b", name: "b", identity: identity("p-bbbbbbbbbbbbbbbb", key: "github.com/2witstudios/purepoint"))])
        let groups = PhoneProjectGrouping.groups([named, unnamed], connected: true)
        XCTAssertEqual(groups.map(\.name), ["PurePoint", "purepoint"])
        // One checkout reporting it names the whole project.
        let mixed = try machine("0", name: "0-first", projects: [project("/c", name: "c", identity: identity("p-aaaaaaaaaaaaaaaa", key: "github.com/2witstudios/purepoint"))])
        XCTAssertEqual(PhoneProjectGrouping.groups([named, mixed], connected: true).first?.name, "PurePoint")
    }

    func testGivenAGoodReadThenATimedOutReadShouldKeepTheCheckoutInItsProject() throws {
        let key = "github.com/2witstudios/purepoint"
        let good = identity("p-abcdefghijklmnop", key: key, branch: "main")
        let timedOut = #"{"gitIdentityError":"git identity read timed out"}"#
        let other = try machine("b", name: "B", projects: [project("/b", name: "pp", identity: good)])
        let first = try machine("a", name: "A", projects: [project("/a", name: "purepoint", identity: good)])
        let second = try machine("a", name: "A", projects: [project("/a", name: "purepoint", identity: timedOut)])
        let before = PhoneProjectGrouping.groups([first, other], connected: true)

        var merged = second
        merged.registeredProjects = WorkspaceProject.keepingIdentities(
            second.registeredProjects ?? [], previous: first.registeredProjects)
        let after = PhoneProjectGrouping.groups([merged, other], connected: true)
        XCTAssertEqual(after.map(\.id), before.map(\.id))
        XCTAssertEqual(after.map(\.name), before.map(\.name))
        XCTAssertEqual(after[0].checkouts.map(\.id), before[0].checkouts.map(\.id))
        let kept = try XCTUnwrap(merged.registeredProjects?.first?.identity)
        XCTAssertEqual(kept.projectId, "p-abcdefghijklmnop")
        XCTAssertEqual(kept.currentBranch, "main")
        XCTAssertEqual(kept.gitIdentityError, "git identity read timed out")

        // With nothing known before (or a removed checkout coming back), the failed read stands.
        let fresh = WorkspaceProject.keepingIdentities(second.registeredProjects ?? [], previous: [])
        XCTAssertNil(fresh.first?.identity?.projectId)
        // A good read replaces what was kept; a local-only ID is a real answer, not a failure.
        let local = try machine("a", name: "A", projects: [project("/a", name: "purepoint", identity: #"{"projectId":"l-llllllllllllllll","gitIdentityError":"no remote"}"#)])
        let replaced = WorkspaceProject.keepingIdentities(local.registeredProjects ?? [], previous: merged.registeredProjects)
        XCTAssertEqual(replaced.first?.identity?.projectId, "l-llllllllllllllll")
    }

    func testGivenAMalformedIdentityFieldShouldReadItAsAbsentAndKeepTheProject() throws {
        let m = try machine("m", name: "M", projects: [project("/p", name: "p", identity: #"{"projectId":7,"remoteKey":"h/o/p","currentBranch":"main"}"#)])
        let identity = try XCTUnwrap(m.registeredProjects?.first?.identity)
        XCTAssertNil(identity.projectId)
        XCTAssertEqual(identity.remoteKey, "h/o/p")
        // No project ID: it groups by machine and root.
        XCTAssertEqual(PhoneProjectGrouping.groups([m], connected: true).first?.id, WorkspaceLocation.key(["m", "/p"]))
    }
}

// MARK: - MESH-PROJ.5: new worktree location

final class PhoneWorktreeLocationTests: XCTestCase {
    private func group(_ specs: [(id: String, name: String, online: Bool, version: Int, remote: Bool)]) throws -> PhoneProjectGroup {
        let machines = try specs.map { spec -> AgentMachine in
            let identity = spec.remote
                ? #"{"projectId":"p-abcdefghijklmnop","remoteKey":"github.com/o/repo","currentBranch":"main"}"#
                : #"{"projectId":"p-abcdefghijklmnop"}"#
            let json = #"{"id":"\#(spec.id)","name":"\#(spec.name)","online":\#(spec.online),"protocolVersion":\#(spec.version),"screenMayBeInexact":false,"error":\#(spec.online ? "null" : "\"Machine unavailable\""),"complete":true,"agents":[],"projects":[{"id":"/\#(spec.id)/repo","name":"repo","available":true,"error":null,"identity":\#(identity)}],"worktrees":[],"metadataStatus":"complete"}"#
            return try JSONDecoder().decode(AgentMachine.self, from: Data(json.utf8))
        }
        return try XCTUnwrap(PhoneProjectGrouping.groups(machines, connected: true).first)
    }

    func testGivenARememberedReachableLocationShouldDefaultToIt() throws {
        let g = try group([("a", "Alpha", true, 24, true), ("b", "Beta", true, 24, true)])
        XCTAssertEqual(PhoneWorktreeLocations.defaultChoice(g, remembered: "b")?.machine.id, "b")
        XCTAssertEqual(PhoneWorktreeLocations.choices(g).map(\.location.badge), ["Alpha", "Beta"])
    }

    func testGivenNoHistoryOrAnOfflineRememberedLocationShouldDefaultToTheFirstReachable() throws {
        let g = try group([("a", "Alpha", false, 24, true), ("b", "Beta", true, 24, true), ("c", "Gamma", true, 24, true)])
        XCTAssertEqual(PhoneWorktreeLocations.defaultChoice(g, remembered: nil)?.machine.id, "b")
        XCTAssertEqual(PhoneWorktreeLocations.defaultChoice(g, remembered: "a")?.machine.id, "b")
        XCTAssertEqual(PhoneWorktreeLocations.defaultChoice(g, remembered: "gone")?.machine.id, "b")
    }

    func testGivenAChoiceShouldRememberItPerProjectIdUnderTheContractKey() throws {
        let suite = "PhoneWorktreeLocationTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let g = try group([("a", "Alpha", true, 24, true), ("b", "Beta", true, 24, true)])
        PhoneWorktreeLocations.remember(g.checkouts[1], in: g, defaults: defaults)
        XCTAssertEqual(defaults.string(forKey: "lastLocation.p-abcdefghijklmnop"), "b")
        XCTAssertEqual(PhoneWorktreeLocations.remembered(g, defaults: defaults), "b")
    }

    func testGivenARemoteOnAProtocol24DaemonShouldFetchTheBaseFirstAndOtherwiseNot() throws {
        let g = try group([("a", "Alpha", true, 24, true), ("b", "Beta", true, 23, true)])
        XCTAssertTrue(PhoneWorktreeLocations.fetchesBase(g.checkouts[0]))
        XCTAssertFalse(PhoneWorktreeLocations.fetchesBase(g.checkouts[1]))
        let local = try group([("c", "Gamma", true, 24, false)])
        XCTAssertFalse(PhoneWorktreeLocations.fetchesBase(local.checkouts[0]))
    }

    func testGivenAFailedFetchShouldOfferTheLocalTipOnlyWhenThereIsOne() throws {
        let receipt = try JSONDecoder().decode(WorkspaceOperation.self, from: Data(#"{"operationId":"op-0001","state":"failed","message":"workspace_fetch_failed: Could not fetch main","detail":{"agentId":null,"worktreeId":null,"fetchFailed":{"base":"main","reason":"Could not resolve host","localTip":"0123456789abcdef0123456789abcdef01234567"}}}"#.utf8))
        let failure = try XCTUnwrap(receipt.detail?.fetchFailed)
        XCTAssertEqual(PhoneWorktreeLocations.useLocalTitle(failure), "Use local main at 0123456")
        XCTAssertNil(PhoneWorktreeLocations.useLocalTitle(.init(base: "main", reason: "x", localTip: nil)))
    }

    func testGivenANewWorktreeLaunchShouldSendTheFetchFlagsAndTheLocalRetryAsANewRequest() {
        let launch = QuickLaunch(id: "op-1", host: "h", machine: "m", machineName: "M", project: "/r", projectName: "r",
                                 worktree: nil, branch: nil, kind: "createWorktree", label: "Worktree", name: "feature", fetchBase: true)
        XCTAssertEqual(launch.fields["fetchBase"] as? Bool, true)
        XCTAssertNil(launch.fields["allowLocalBase"])
        // "Use local <base> at <sha>": the tip shown, without fetching (C6 Rev 2.1).
        let retry = launch.usingLocalBase(id: "op-2")
        XCTAssertEqual(retry.id, "op-2")
        XCTAssertEqual(retry.fields["fetchBase"] as? Bool, false)
        XCTAssertEqual(retry.fields["allowLocalBase"] as? Bool, true)
        XCTAssertEqual(retry.fields["name"] as? String, "feature")
        // A child worktree never fetches.
        let child = QuickLaunch(id: "op-4", host: "h", machine: "m", machineName: "M", project: "/r", projectName: "r",
                                worktree: "wt-parent", branch: "pu/parent", kind: "createWorktree", label: "Worktree",
                                name: "child", fetchBase: true)
        XCTAssertNil(child.fields["fetchBase"])
        XCTAssertNil(child.fields["allowLocalBase"])
        XCTAssertEqual(child.fields["parentWorktreeId"] as? String, "wt-parent")
        let plain = QuickLaunch(id: "op-3", host: "h", machine: "m", machineName: "M", project: "/r", projectName: "r",
                                worktree: nil, branch: nil, kind: "createWorktree", label: "Worktree", name: "feature")
        XCTAssertNil(plain.fields["fetchBase"])
    }

    @MainActor
    func testGivenAProjectNeedingWorktreeMigrationShouldPreviewThenConvertOnlyWhenConfirmed() throws {
        let project = { (available: Bool, error: String?) throws -> WorkspaceProject in
            try JSONDecoder().decode(WorkspaceProject.self, from: JSONSerialization.data(withJSONObject: [
                "id": "/r", "name": "r", "available": available, "error": error.map { $0 as Any } ?? NSNull(),
            ]))
        }
        XCTAssertTrue(try project(false, "Worktree migration required. In the primary checkout, run `pu migrate-worktrees` to preview.").needsWorktreeMigration)
        XCTAssertFalse(try project(false, "Project folder unavailable").needsWorktreeMigration)
        XCTAssertFalse(try project(true, nil).needsWorktreeMigration)

        let preview = QuickLaunch(id: "op-1", host: "h", machine: "m", machineName: "Studio", project: "/r", projectName: "repo",
                                  worktree: nil, branch: nil, kind: "migrateWorktrees", label: "repo")
        XCTAssertEqual(preview.fields["apply"] as? Bool, false)
        XCTAssertNil(preview.fields["confirm"])
        let receipt = { (count: Int) throws -> WorkspaceOperation.WorktreeMigration in
            let worktrees = (0..<count).map { #"{"worktreeId":"wt-\#($0)","branch":"pu/\#($0)","previousBase":null,"parentWorktreeId":null,"disposition":"kept"}"# }
            return try XCTUnwrap(JSONDecoder().decode(WorkspaceOperation.self, from: Data(#"{"operationId":"op-1","state":"succeeded","message":null,"detail":{"migration":{"applied":false,"alreadyMigrated":false,"backup":"/r/.pu/manifest.v1.json","worktrees":[\#(worktrees.joined(separator: ","))],"recoveryNeeded":false}}}"#.utf8)).detail?.migration)
        }
        let backup = "The original manifest is kept as a backup at /r/.pu/manifest.v1.json."
        let one = WorkspaceActions.Conversion(launch: preview, migration: try receipt(1))
        XCTAssertEqual(one.title, "Convert worktrees for repo?")
        XCTAssertEqual(one.message, "PurePoint will convert 1 worktree on Studio to the current format. " + backup)
        XCTAssertEqual(WorkspaceActions.Conversion(launch: preview, migration: try receipt(3)).message,
                       "PurePoint will convert 3 worktrees on Studio to the current format. " + backup)
        XCTAssertEqual(WorkspaceActions.Conversion(launch: preview, migration: try receipt(0)).message,
                       "PurePoint will convert this project's manifest on Studio to the current format. " + backup)
        let apply = one.applying(id: "op-2")
        XCTAssertEqual(apply.id, "op-2")
        XCTAssertEqual(apply.fields["apply"] as? Bool, true)
        XCTAssertEqual(apply.fields["confirm"] as? Bool, true)
        XCTAssertEqual(apply.fields["projectId"] as? String, "/r")
    }
}

// MARK: - MESH-DIVERGE: ahead/behind per checkout (C16)

final class PhoneUpstreamBadgeTests: XCTestCase {
    private func group(_ specs: [(id: String, branch: String?, upstream: String?)]) throws -> PhoneProjectGroup {
        let machines = try specs.map { spec -> AgentMachine in
            var fields = [#""projectId":"p-abcdefghijklmnop""#, #""remoteKey":"github.com/o/repo""#]
            if let branch = spec.branch { fields.append(#""currentBranch":"\#(branch)""#) }
            if let upstream = spec.upstream { fields.append(#""upstream":\#(upstream)"#) }
            let json = #"{"id":"\#(spec.id)","name":"\#(spec.id.uppercased())","online":true,"protocolVersion":24,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[],"projects":[{"id":"/\#(spec.id)/repo","name":"repo","available":true,"error":null,"identity":{\#(fields.joined(separator: ","))}}],"worktrees":[],"metadataStatus":"complete"}"#
            return try JSONDecoder().decode(AgentMachine.self, from: Data(json.utf8))
        }
        return try XCTUnwrap(PhoneProjectGrouping.groups(machines, connected: true).first)
    }
    private let upToDate = #"{"upstreamRef":"origin/main","ahead":0,"behind":0,"fetchedAtMs":1765300000000}"#
    private let diverged = #"{"upstreamRef":"origin/main","ahead":2,"behind":5,"fetchedAtMs":1765300000000}"#

    func testGivenADivergedCheckoutShouldShowAheadAndBehind() throws {
        let g = try group([("a", "main", diverged)])
        XCTAssertEqual(g.upstreamNote(for: g.checkouts[0])?.note, "↑2 ↓5")
        XCTAssertEqual(PhoneUpstreamStatus(upstreamRef: "origin/x", ahead: 3, behind: 0).note(showsUpToDate: false), "↑3 ↓0")
    }

    func testGivenALoneUpToDateCheckoutShouldShowNothing() throws {
        let g = try group([("a", "main", upToDate), ("b", "pu/other", upToDate)])
        XCTAssertNil(g.upstreamNote(for: g.checkouts[0]))
        XCTAssertNil(g.upstreamNote(for: g.checkouts[1]))
    }

    func testGivenTheSameBranchAtTwoLocationsShouldAlwaysShowEachState() throws {
        let g = try group([("a", "main", upToDate), ("b", "main", diverged)])
        XCTAssertEqual(g.upstreamNote(for: g.checkouts[0])?.note, "Up to date")
        XCTAssertEqual(g.upstreamNote(for: g.checkouts[1])?.note, "↑2 ↓5")
    }

    func testGivenNoUpstreamOrAnOldDaemonShouldShowNothing() throws {
        let g = try group([("a", "main", nil), ("b", "main", nil)])
        XCTAssertNil(g.upstreamNote(for: g.checkouts[0]))
        XCTAssertEqual(g.sharedBranches, ["main"])
        let detached = try group([("a", nil, upToDate), ("b", nil, upToDate)])
        XCTAssertTrue(detached.sharedBranches.isEmpty)
    }

    func testGivenAMalformedUpstreamShouldDropOnlyItAndKeepTheIdentity() throws {
        let g = try group([("a", "main", #"{"upstreamRef":"origin/main","ahead":"two"}"#)])
        XCTAssertNil(g.checkouts[0].project.identity?.upstream)
        XCTAssertEqual(g.checkouts[0].project.identity?.currentBranch, "main")
        XCTAssertEqual(g.id, "p-abcdefghijklmnop")
    }

    func testGivenTheAccessibilityLabelShouldNameTheUpstreamAndHowFreshItIs() throws {
        let status = PhoneUpstreamStatus(upstreamRef: "origin/main", ahead: 2, behind: 5, fetchedAtMs: 1_765_300_000_000)
        XCTAssertEqual(status.summary(formatDate: { _ in "Dec 9" }), "2 ahead, 5 behind origin/main, as of Dec 9")
        XCTAssertEqual(PhoneUpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 0).summary(),
                       "Up to date with origin/main, not fetched yet")
    }
}

// MARK: - MESH-ISSUE.17: the shared project grouping table

/// docs/reference/fixtures/project-grouping, also loaded by the macOS/iPad tests
/// (ProjectGroupingFixtureTests), the Windows vitest (projectGroupingFixture.test.ts) and the
/// bridge tests (project-grouping-fixture.test.js), so the three groupings cannot drift apart.
/// Each report reaches the phone as the bridge relays it: non-empty fields, in camelCase (the
/// bridge test holds the bridge to that).
final class PhoneProjectGroupingFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // PurePointTests
        .deletingLastPathComponent()  // purepoint-mobile
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/project-grouping/grouping.json")

    /// A wire report as the bridge relays it, or nil for an entry with no identity fields.
    private func relayed(_ report: Any) throws -> String? {
        guard let fields = report as? [String: Any] else { return nil }
        var camel: [String: Any] = [:]
        for (name, value) in fields {
            if let text = value as? String, text.isEmpty { continue }
            // The bridge relays C16 `upstream` in camelCase too, `fetchedAtMs` null when absent.
            if name == "upstream", let upstream = value as? [String: Any] {
                camel["upstream"] = [
                    "upstreamRef": upstream["upstream_ref"] ?? NSNull(), "ahead": upstream["ahead"] ?? NSNull(),
                    "behind": upstream["behind"] ?? NSNull(), "fetchedAtMs": upstream["fetched_at_ms"] ?? NSNull(),
                ]
                continue
            }
            let parts = name.split(separator: "_")
            let key = parts.enumerated().map { $0.offset == 0 ? String($0.element) : $0.element.prefix(1).uppercased() + $0.element.dropFirst() }.joined()
            camel[key] = value
        }
        guard !camel.isEmpty else { return nil }
        return String(decoding: try JSONSerialization.data(withJSONObject: camel, options: [.sortedKeys]), as: UTF8.self)
    }

    private func machine(_ computer: [String: Any], projects: [String]) throws -> AgentMachine {
        let id = try XCTUnwrap(computer["id"] as? String), name = try XCTUnwrap(computer["name"] as? String)
        let version = (computer["protocol"] as? Int).map(String.init) ?? "null"
        let json = #"{"id":"\#(id)","name":"\#(name)","online":true,"protocolVersion":\#(version),"screenMayBeInexact":false,"error":null,"complete":true,"agents":[],"projects":[\#(projects.joined(separator: ","))],"worktrees":[],"metadataStatus":"complete"}"#
        return try JSONDecoder().decode(AgentMachine.self, from: Data(json.utf8))
    }

    func testGivenTheSharedFixtureShouldGroupLikeEveryClient() throws {
        // The fixture is read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        let data = try Data(contentsOf: Self.fixtureURL)
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        let cases = try XCTUnwrap(fixture["cases"] as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        for fixtureCase in cases {
            let name = try XCTUnwrap(fixtureCase["name"] as? String)
            let computers = try XCTUnwrap(fixtureCase["computers"] as? [[String: Any]])
            let checkouts = try XCTUnwrap(fixtureCase["checkouts"] as? [[String: Any]])
            // Each computer's project list, report by report, through keepingIdentities as the
            // model applies each fresh list.
            let machines = try computers.map { computer -> AgentMachine in
                let id = try XCTUnwrap(computer["id"] as? String)
                let mine = checkouts.filter { $0["computer"] as? String == id }
                let steps = mine.map { ($0["reports"] as? [Any])?.count ?? 0 }.max() ?? 0
                var current: AgentMachine?
                for step in 0..<max(steps, 1) {
                    let projects = try mine.map { checkout -> String in
                        let root = try XCTUnwrap(checkout["root"] as? String)
                        let reports = checkout["reports"] as? [Any] ?? []
                        let report = try reports.isEmpty ? nil : relayed(reports[min(step, reports.count - 1)])
                        let folder = (root as NSString).lastPathComponent
                        let identity = report.map { #","identity":\#($0)"# } ?? ""
                        return #"{"id":"\#(root)","name":"\#(folder)","available":true,"error":null\#(identity)}"#
                    }
                    var next = try machine(computer, projects: projects)
                    next.registeredProjects = WorkspaceProject.keepingIdentities(
                        next.registeredProjects ?? [], previous: current?.registeredProjects)
                    current = next
                }
                return try XCTUnwrap(current)
            }
            let groups = PhoneProjectGrouping.groups(machines, connected: true)
            let actual: [[String: Any]] = groups.map { group in
                let legacy = group.checkouts.count == 1
                    && group.id == WorkspaceLocation.key([group.checkouts[0].machine.id, group.checkouts[0].project.id])
                return [
                    "key": legacy ? NSNull() : group.id as Any,
                    "title": group.name,
                    "remoteKey": group.remoteKey ?? NSNull() as Any,
                    "noRemote": group.isLocalOnly,
                    "checkouts": group.checkouts.map { checkout -> [String: Any] in
                        [
                            "computer": checkout.machine.id,
                            "root": checkout.project.id,
                            "branchTitle": checkout.project.identity?.branchTitle ?? NSNull() as Any,
                            "gitIdentityError": checkout.project.identity?.gitIdentityError ?? NSNull() as Any,
                            "fetchesBase": PhoneWorktreeLocations.fetchesBase(checkout),
                            "upstreamRef": checkout.project.identity?.upstream?.upstreamRef ?? NSNull() as Any,
                        ]
                    },
                ]
            }
            let expected = try XCTUnwrap(fixtureCase["expect"] as? [[String: Any]])
            XCTAssertEqual(NSArray(array: actual), NSArray(array: expected), name)
        }
    }
}

/// C16 (Rev 2.3.1): the shared fixture's `upstream` table, as the iPhone decodes and words it.
/// Each wire value reaches the decoder in camelCase as is (not filtered by the bridge first), so
/// the phone's own decoder must reject what the desktops reject.
final class PhoneUpstreamFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // PurePointTests
        .deletingLastPathComponent()  // purepoint-mobile
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/project-grouping/grouping.json")

    private func json(_ value: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed, .sortedKeys]), as: UTF8.self)
    }

    /// The project: this checkout (computer "a", with the upstream) and one per other branch.
    private func group(branch: String?, upstream: Any?, others: [String?]) throws -> PhoneProjectGroup {
        let specs: [(id: String, branch: String?, upstream: Any?)] =
            [("a", branch, upstream)] + others.enumerated().map { ("b\($0.offset)", $0.element, nil) }
        let machines = try specs.map { spec -> AgentMachine in
            var identity: [String: Any] = ["projectId": "p-abcdefghijklmnop", "remoteKey": "github.com/o/repo"]
            if let branch = spec.branch { identity["currentBranch"] = branch }
            if let wire = spec.upstream as? [String: Any] {
                identity["upstream"] = Dictionary(uniqueKeysWithValues: wire.map { key, value in
                    (["upstream_ref": "upstreamRef", "fetched_at_ms": "fetchedAtMs"][key] ?? key, value)
                })
            }
            let machineJSON = #"{"id":"\#(spec.id)","name":"\#(spec.id)","online":true,"protocolVersion":24,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[],"projects":[{"id":"/\#(spec.id)/repo","name":"repo","available":true,"error":null,"identity":\#(try self.json(identity))}],"worktrees":[],"metadataStatus":"complete"}"#
            return try JSONDecoder().decode(AgentMachine.self, from: Data(machineJSON.utf8))
        }
        return try XCTUnwrap(PhoneProjectGrouping.groups(machines, connected: true).first)
    }

    func testGivenTheSharedUpstreamCasesShouldDecodeAndWordThemLikeEveryClient() throws {
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: Self.fixtureURL)) as? [String: Any])
        let cases = try XCTUnwrap(fixture["upstream"] as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        let fixedDate: (Date) -> String = { String(Int64(($0.timeIntervalSince1970 * 1000).rounded())) }
        for upstreamCase in cases {
            let name = upstreamCase["name"] as? String ?? "?"
            let branch = upstreamCase["branch"] as? String
            let others = (upstreamCase["otherBranches"] as? [Any] ?? []).map { $0 as? String }
            let g = try group(branch: branch, upstream: upstreamCase["wire"], others: others)
            let checkout = try XCTUnwrap(g.checkouts.first { $0.machine.id == "a" }, name)
            let status = checkout.project.identity?.upstream
            let sharesBranch = branch.map { g.sharedBranches.contains($0) } ?? false
            let decoded: Any = status.map { s -> [String: Any] in
                ["upstreamRef": s.upstreamRef, "ahead": s.ahead, "behind": s.behind,
                 "fetchedAtMs": s.fetchedAtMs.map { $0 as Any } ?? NSNull(), "gone": s.gone]
            } ?? NSNull()
            let actual: [String: Any] = [
                "decoded": decoded,
                "sharesBranch": sharesBranch,
                "note": g.upstreamNote(for: checkout)?.note ?? NSNull() as Any,
                "summary": status.map { $0.summary(formatDate: fixedDate) } ?? NSNull() as Any,
            ]
            let expected: [String: Any] = [
                "decoded": upstreamCase["decoded"] ?? NSNull(),
                "sharesBranch": upstreamCase["sharesBranch"] ?? false,
                "note": upstreamCase["note"] ?? NSNull(),
                "summary": upstreamCase["summary"] ?? NSNull(),
            ]
            XCTAssertEqual(NSDictionary(dictionary: actual), NSDictionary(dictionary: expected), name)
        }
    }
}


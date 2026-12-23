#if os(macOS)
import SwiftUI
import AppKit
import SwiftTerm

/// NSViewRepresentable bridge that creates a ScrollableTerminal connected to
/// the daemon via IPC for an agent. Handles lazy creation and deferred start
/// to prevent the 1-column PTY bug.
struct TerminalPaneView: NSViewRepresentable {
    let agent: AgentModel

    func makeNSView(context: Context) -> TerminalPaneNSView {
        TerminalPaneNSView(agent: agent)
    }

    func updateNSView(_ nsView: TerminalPaneNSView, context: Context) {
        // Agent identity doesn't change; status updates are cosmetic only
    }

    static func dismantleNSView(_ nsView: TerminalPaneNSView, coordinator: ()) {
        nsView.tearDown()
    }
}

/// The AppKit view that wraps a ScrollableTerminal and manages daemon attach lifecycle.
class TerminalPaneNSView: NSView {
    let agent: AgentModel
    var onMouseDown: (() -> Void)?
    /// Live view of the agent. `agent` is a snapshot from creation, so its status
    /// is stale; set by `TerminalViewCache`.
    var agentPresence: () -> AgentAttachPresence = { .starting }
    /// Whether something in front holds the keyboard (Settings), so this pane must not take it.
    /// Set by `TerminalViewCache`.
    var isCovered: () -> Bool = { false }
    /// Called when output arrives while this terminal is not on screen — a background tab.
    /// Set by `TerminalViewCache`.
    var onBackgroundOutput: (() -> Void)?
    /// The agent's daemon. Set by `TerminalViewCache`; remote agents attach over their machine.
    var client = DaemonEndpoint.local.makeClient() {
        didSet {
            terminal?.attachmentClient = client
            terminal?.usesRemoteHost = !isLocalClient
        }
    }
    /// Local file paths only mean something to this Mac's daemon; remote agents get uploads.
    private var isLocalClient: Bool { client.socketPath == DaemonEndpoint.localSocketPath }
    /// A resize sends SIGWINCH, and full-screen programs answer by redrawing everything.
    /// That redraw is not new activity, so output until this moment does not count.
    private var resizeRedrawSettlesAt = Date.distantPast
    private(set) var terminal: ScrollableTerminal?
    private var attachTask: Task<Void, Never>?
    private var attachStarted = false
    private var isAttachDone = false
    /// The daemon closed the last stream because the agent exited.
    private var didStreamEnd = false
    private(set) var isAgentGone = false
    private var heartbeatTimer: Timer?
    private var spinner: NSProgressIndicator?
    /// `nav.terminal.firstPaint`: from creating the terminal to its first output on screen.
    private var firstPaint: PerfRecorder.Token?
    /// Shows the spinner if no output has arrived by then (PERF-NAV-2).
    private var spinnerTimer: Task<Void, Never>?
    private var hasOutput = false
    /// What the attach session was last told about this pane being on screen.
    private var reportedVisible: Bool?

    init(agent: AgentModel) {
        self.agent = agent
        super.init(frame: .zero)
        wantsLayer = true
        layer?.backgroundColor = TerminalTheme.background.cgColor
    }

    required init?(coder: NSCoder) { fatalError() }

    private func ensureTerminal() {
        guard terminal == nil else { return }
        firstPaint = AppPerf.begin(.navTerminalFirstPaint)

        let tv = ScrollableTerminal(frame: bounds)
        tv.wantsLayer = true
        tv.layer?.masksToBounds = true
        tv.pinToEdges(of: self)
        tv.terminalView.hideCursor(source: tv.terminalView.getTerminal())
        tv.attachmentClient = client
        tv.usesRemoteHost = !isLocalClient
        tv.openLink = BrowserLinks.handler(
            agentId: agent.id, isRemote: { [weak tv] in tv?.usesRemoteHost ?? false }, fallback: tv.openLink)
        terminal = tv
        scheduleSpinner()
    }

    /// A spinner only once the wait for first output is noticeable; output that arrives
    /// sooner draws with no spinner at all.
    private func scheduleSpinner() {
        guard !hasOutput, spinner == nil, spinnerTimer == nil else { return }
        let startedAt = ContinuousClock.now
        spinnerTimer = Task { [weak self] in
            do { try await Task.sleep(for: TerminalSpinnerPolicy.delay) } catch { return }
            guard let self else { return }
            spinnerTimer = nil
            let elapsed = ContinuousClock.now - startedAt
            guard TerminalSpinnerPolicy.shouldShow(hasOutput: hasOutput, elapsed: elapsed) else { return }
            showSpinner()
            AppPerf.event(.navTerminalSpinner, milliseconds: Double(elapsed.components.seconds) * 1000
                + Double(elapsed.components.attoseconds) / 1e15)
        }
    }

    private func showSpinner() {
        let indicator = NSProgressIndicator()
        indicator.style = .spinning
        indicator.controlSize = .small
        indicator.translatesAutoresizingMaskIntoConstraints = false
        indicator.startAnimation(nil)
        addSubview(indicator)
        NSLayoutConstraint.activate([
            indicator.centerXAnchor.constraint(equalTo: centerXAnchor),
            indicator.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        spinner = indicator
    }

    /// Creates the terminal and attaches it while off screen at `size`, so its first show
    /// draws a terminal that already holds the agent's snapshot (PERF-NAV-2). Hidden, the
    /// attach buffers output off the main thread until the pane is shown.
    func prewarm(size: NSSize) {
        guard terminal == nil, !attachStarted, size.width > 1, size.height > 1 else { return }
        setFrameSize(size)
        ensureTerminal()
        layoutSubtreeIfNeeded()
        guard let tv = terminal, tv.bounds.width > 1 else { return }
        attachStarted = true
        startDaemonAttach()
        startHeartbeat()
    }

    // MARK: - Visibility

    /// On screen: in a window and neither this view nor an ancestor hidden.
    private var isOnScreen: Bool { window != nil && !isHiddenOrHasHiddenAncestor }

    /// Tells the attach session whether to draw output now or buffer it (PERF-NAV-6).
    private func reportVisibility() {
        let visible = isOnScreen
        guard visible != reportedVisible, let session = terminal?.attachSession else { return }
        reportedVisible = visible
        Task { await session.setVisible(visible) }
    }

    override func viewDidHide() {
        super.viewDidHide()
        reportVisibility()
    }

    override func viewDidUnhide() {
        super.viewDidUnhide()
        reportVisibility()
        landPendingFocus()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        reportVisibility()
        if window != nil {
            needsLayout = true
            // Force terminal to redraw after being re-parented between containers.
            // Without this, closing a grid pane (2→1) leaves the surviving terminal blank
            // because the AnyView type change in PaneGridView destroys and recreates the
            // SwiftUI view hierarchy, moving this NSView to a new container.
            if let tv = terminal {
                tv.needsDisplay = true
                tv.terminalView.needsDisplay = true
            }
            landPendingFocus()
        }
    }

    override func layout() {
        super.layout()
        // Create terminal only after we have a real frame, preventing 0-column grids
        if window != nil && terminal == nil && bounds.width > 1 {
            ensureTerminal()
        }
        // Start daemon attach only after the first layout pass gives us a real frame.
        // Starting while frame is .zero causes SwiftTerm to report 1-column size.
        if let tv = terminal, tv.bounds.width > 1 {
            if !attachStarted {
                attachStarted = true
                startDaemonAttach()
                startHeartbeat()
                // New panes should be immediately interactive.
                DispatchQueue.main.async { [weak self] in
                    self?.focusTerminal()
                }
            } else if let task = attachTask, task.isCancelled || isAttachDone, canReattach(cancelled: task.isCancelled) {
                // Session died — restart
                startDaemonAttach()
            }
            landPendingFocus()
        }
    }

    private func noteOutput() {
        guard Date() >= resizeRedrawSettlesAt, isHidden || window == nil else { return }
        onBackgroundOutput?()
    }

    override func setFrameSize(_ newSize: NSSize) {
        if newSize != frame.size {
            resizeRedrawSettlesAt = Date().addingTimeInterval(1.5)
        }
        super.setFrameSize(newSize)
    }

    private func startDaemonAttach() {
        guard let tv = terminal else { return }

        // Clean up previous session before creating a new one
        attachTask?.cancel()
        let oldSession = tv.attachSession
        if oldSession != nil {
            Task { await oldSession?.stop() }
        }

        isAttachDone = false
        didStreamEnd = false
        isAgentGone = false
        let session = DaemonAttachSession(
            agentId: agent.id,
            terminalView: tv.terminalView,
            // Every attach replays the daemon's whole buffer; only the first
            // one lands in an empty terminal.
            resetBeforeReplay: oldSession != nil,
            localCols: tv.localGridSize.cols, localRows: tv.localGridSize.rows,
            onFirstOutput: { [weak self] in self?.handleFirstOutput() },
            onOutput: { [weak self] in self?.noteOutput() },
            client: client,
            presence: { [weak self] in self?.agentPresence() ?? .unknown },
            visible: isOnScreen
        )
        tv.attachSession = session
        reportedVisible = isOnScreen

        attachTask = Task { [weak self] in
            await session.start()
            let agentGone = await session.isAgentGone
            let streamEnded = await session.didStreamEnd
            await MainActor.run {
                self?.isAttachDone = true
                self?.didStreamEnd = streamEnded
                // The heartbeat keeps running: a gone agent that is resumed comes back.
                self?.isAgentGone = agentGone
            }
        }
    }

    /// Restart the attach session if it has died and the view has a valid frame.
    func reconnectIfNeeded() {
        guard canReattach(cancelled: false), let tv = terminal, tv.bounds.width > 1 else { return }
        startDaemonAttach()
    }

    /// After the agent exits, or once the daemon and the app agree it is gone, the terminal
    /// already holds all of its output. Reattach only if it is running again (e.g. resumed).
    private func canReattach(cancelled: Bool) -> Bool {
        AttachNotFoundPolicy.shouldReattach(
            isAttachDone: isAttachDone || cancelled, isAgentGone: isAgentGone, didStreamEnd: didStreamEnd,
            presence: agentPresence())
    }

    override var acceptsFirstResponder: Bool { true }

    /// When a focus request that could not land yet expires: the pane was outside the window,
    /// hidden, or had no terminal. It lands when the pane next shows, if that is soon enough to
    /// still be the navigation that asked (PERF-NAV-7 caught switches from a chat that never did).
    private var pendingFocusUntil: Date?
    static let pendingFocusLifetime: TimeInterval = 2

    /// Between tries while a request waits on a pane that is already shown.
    static let pendingFocusRetry: TimeInterval = 0.05

    /// Takes the keyboard now, or as soon as the pane is in a window and shown.
    func requestFocus() {
        if focusTerminal() {
            pendingFocusUntil = nil
        } else {
            pendingFocusUntil = Date().addingTimeInterval(Self.pendingFocusLifetime)
            retryPendingFocus()
        }
    }

    /// A pane already in the window and shown can still be refused the keyboard: the chat pane
    /// it replaces may be holding it while SwiftUI takes that pane down. Nothing moves, unhides
    /// or lays out this pane afterwards, so try again shortly until the request expires (within
    /// the 2 s a request lives, so a keyboard the user moves later is left alone).
    private func retryPendingFocus() {
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.pendingFocusRetry) { [weak self] in
            guard let self, let until = self.pendingFocusUntil else { return }
            guard until > Date() else {
                self.pendingFocusUntil = nil
                return
            }
            if self.window != nil, !self.isHiddenOrHasHiddenAncestor, self.focusTerminal() {
                self.pendingFocusUntil = nil
            } else {
                self.retryPendingFocus()
            }
        }
    }

    /// How the last try for the keyboard ended (for PERF-NAV-7's miss diagnostics).
    private(set) var lastFocusOutcome = "none"

    private func noteFocus(_ outcome: String) -> Bool {
        lastFocusOutcome = outcome
        return false
    }

    /// Whether a focus request is still waiting for the pane to show (for diagnostics).
    var hasPendingFocus: Bool { pendingFocusUntil.map { $0 > Date() } ?? false }

    private func landPendingFocus() {
        guard pendingFocusUntil != nil else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, let until = self.pendingFocusUntil else { return }
            guard until > Date() else {
                self.pendingFocusUntil = nil
                return
            }
            guard self.window != nil, !self.isHiddenOrHasHiddenAncestor else { return }
            if self.focusTerminal() { self.pendingFocusUntil = nil }
        }
    }

    /// Whether the terminal now holds the keyboard.
    @discardableResult
    func focusTerminal() -> Bool {
        guard !InlineRenameFocus.isActive else { return noteFocus("renaming") }
        guard !isCovered() else { return noteFocus("covered") }
        guard let tv = terminal?.terminalView else { return noteFocus("noterminal") }
        guard let window else { return noteFocus("nowindow") }
        guard window.makeFirstResponder(tv) else { return noteFocus("refused") }
        lastFocusOutcome = "took"
        // A sidebar click on this agent's workspace lands once this frame is drawn.
        AppPerf.endAfterCommit(AppPerf.claim(.navSwitch, key: agent.id))
        // A terminal already holding output (opened before, or prewarmed) lands with the focus.
        if hasOutput { AppPerf.endAfterCommit(AppPerf.claim(.navTerminalContent, key: agent.id)) }
        let session = terminal?.attachSession
        Task { await session?.claimSize() }
        return true
    }

    override func mouseDown(with event: NSEvent) {
        onMouseDown?()
        focusTerminal()
        super.mouseDown(with: event)
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        layer?.backgroundColor = TerminalTheme.background.cgColor
    }

    private func startHeartbeat() {
        guard heartbeatTimer == nil else { return }
        heartbeatTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            self?.reconnectIfNeeded()
        }
    }

    private func handleFirstOutput() {
        hasOutput = true
        removeSpinner()
        // The bytes are fed right after this; the frame that commits them is the first paint.
        AppPerf.endAfterCommit(firstPaint)
        firstPaint = nil
        // A click on this agent's workspace whose terminal was waiting for output lands now.
        if isOnScreen { AppPerf.endAfterCommit(AppPerf.claim(.navTerminalContent, key: agent.id)) }
        AppPerf.reachLaunchMilestoneAfterCommit(.launchFirstTerminal)
    }

    /// No minimum time on screen: the spinner only appears after a noticeable wait, so taking
    /// it down the moment output arrives does not flash.
    private func removeSpinner() {
        spinnerTimer?.cancel()
        spinnerTimer = nil
        spinner?.stopAnimation(nil)
        spinner?.removeFromSuperview()
        spinner = nil
    }

    /// Torn down by its cache (evicted, removed); never used again.
    private(set) var isTornDown = false

    func tearDown() {
        isTornDown = true
        removeSpinner()
        heartbeatTimer?.invalidate()
        heartbeatTimer = nil
        attachTask?.cancel()
        attachTask = nil
        terminal?.tearDown()
    }
}
#endif

#if os(iOS)
import PhotosUI
import SwiftTerm
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// UIViewRepresentable bridge that creates a ScrollableTerminal connected to
/// the daemon for an agent. Handles lazy creation and deferred start
/// to prevent the 1-column PTY bug.
struct TerminalPaneView: UIViewRepresentable {
    let agent: AgentModel

    func makeUIView(context: Context) -> TerminalPaneNSView {
        TerminalPaneNSView(agent: agent)
    }

    func updateUIView(_ uiView: TerminalPaneNSView, context: Context) {
        // Agent identity doesn't change; status updates are cosmetic only
    }

    static func dismantleUIView(_ uiView: TerminalPaneNSView, coordinator: ()) {
        uiView.tearDown()
    }
}

/// iOS twin of the Mac pane view: wraps a ScrollableTerminal and manages the daemon attach
/// lifecycle. It keeps the Mac type name, which `TerminalViewCache` and the shell use.
class TerminalPaneNSView: UIView {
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
    /// The agent's daemon. Set by `TerminalViewCache`; on iPad every agent is remote.
    var client = DaemonEndpoint.local.makeClient() {
        didSet {
            terminal?.attachmentClient = client
            terminal?.usesRemoteHost = true
        }
    }
    /// A resize sends SIGWINCH, and full-screen programs answer by redrawing everything.
    /// That redraw is not new activity, so output until this moment does not count.
    private var resizeRedrawSettlesAt = Date.distantPast
    private var lastLayoutSize: CGSize = .zero
    private(set) var terminal: ScrollableTerminal?
    private var attachTask: Task<Void, Never>?
    private var attachStarted = false
    private var isAttachDone = false
    /// The daemon closed the last stream because the agent exited.
    private var didStreamEnd = false
    private(set) var isAgentGone = false
    private var heartbeatTimer: Timer?
    private var spinner: UIActivityIndicatorView?
    /// Sends photos and files to the agent's machine and types their paths.
    private var attachButton: UIButton?
    /// Shows the spinner if no output has arrived by then (PERF-NAV-2).
    private var spinnerTimer: Task<Void, Never>?
    private var hasOutput = false

    init(agent: AgentModel) {
        self.agent = agent
        super.init(frame: .zero)
        backgroundColor = TerminalTheme.background
    }

    required init?(coder: NSCoder) { fatalError() }

    private func ensureTerminal() {
        guard terminal == nil else { return }

        let tv = ScrollableTerminal(frame: bounds)
        tv.clipsToBounds = true
        tv.pinToEdges(of: self)
        tv.terminalView.hideCursor(source: tv.terminalView.getTerminal())
        tv.attachmentClient = client
        tv.usesRemoteHost = true
        tv.openLink = BrowserLinks.handler(agentId: agent.id, isRemote: { true }, fallback: tv.openLink)
        tv.onAttachingChanged = { [weak self] attaching in self?.showAttaching(attaching) }
        tv.onAttachmentError = { [weak self] message in self?.showAttachmentError(message) }
        terminal = tv
        installAttachButton()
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
        }
    }

    private func showSpinner() {
        let indicator = UIActivityIndicatorView(style: .medium)
        indicator.translatesAutoresizingMaskIntoConstraints = false
        indicator.startAnimating()
        addSubview(indicator)
        NSLayoutConstraint.activate([
            indicator.centerXAnchor.constraint(equalTo: centerXAnchor),
            indicator.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        spinner = indicator
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil {
            setNeedsLayout()
            // Force terminal to redraw after being re-parented between containers.
            // Without this, closing a grid pane (2→1) leaves the surviving terminal blank
            // because the AnyView type change in PaneGridView destroys and recreates the
            // SwiftUI view hierarchy, moving this view to a new container.
            if let tv = terminal {
                tv.setNeedsDisplay()
                tv.terminalView.setNeedsDisplay()
            }
        }
    }

    override func layoutSubviews() {
        if bounds.size != lastLayoutSize {
            lastLayoutSize = bounds.size
            resizeRedrawSettlesAt = Date().addingTimeInterval(1.5)
        }
        super.layoutSubviews()
        // Create terminal only after we have a real frame, preventing 0-column grids
        if window != nil && terminal == nil && bounds.width > 1 {
            ensureTerminal()
            terminal?.layoutIfNeeded()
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
        }
    }

    private func noteOutput() {
        guard Date() >= resizeRedrawSettlesAt, isHidden || window == nil else { return }
        onBackgroundOutput?()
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
            presence: { [weak self] in self?.agentPresence() ?? .unknown }
        )
        tv.attachSession = session

        attachTask = Task { [weak self] in
            await session.start()
            let agentGone = await session.isAgentGone
            let streamEnded = await session.didStreamEnd
            await MainActor.run {
                self?.isAttachDone = true
                self?.didStreamEnd = streamEnded
                // The heartbeat keeps running: a gone agent that is resumed comes back.
                self?.isAgentGone = agentGone
                self?.attachButton?.isHidden = agentGone
            }
        }
    }

    private func handleFirstOutput() {
        hasOutput = true
        removeSpinner()
        #if DEBUG
        terminal?.runScriptedInputIfRequested()
        #endif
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

    override var canBecomeFirstResponder: Bool { true }

    func focusTerminal() {
        guard !InlineRenameFocus.isActive, !isCovered(), let tv = terminal?.terminalView else { return }
        guard window != nil, tv.isFirstResponder || tv.becomeFirstResponder() else { return }
        let session = terminal?.attachSession
        Task { await session?.claimSize() }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        onMouseDown?()
        focusTerminal()
        super.touchesBegan(touches, with: event)
    }

    private func startHeartbeat() {
        guard heartbeatTimer == nil else { return }
        heartbeatTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.reconnectIfNeeded() }
        }
    }

    /// No minimum time on screen: the spinner only appears after a noticeable wait, so taking
    /// it down the moment output arrives does not flash.
    private func removeSpinner() {
        spinnerTimer?.cancel()
        spinnerTimer = nil
        spinner?.stopAnimating()
        spinner?.removeFromSuperview()
        spinner = nil
    }

    // MARK: - Attachments

    private func installAttachButton() {
        var config = UIButton.Configuration.glass()
        config.image = UIImage(systemName: "paperclip")
        config.cornerStyle = .capsule
        config.buttonSize = .small
        let button = UIButton(configuration: config)
        button.translatesAutoresizingMaskIntoConstraints = false
        button.accessibilityLabel = "Attach photos or files"
        button.showsMenuAsPrimaryAction = true
        button.menu = UIMenu(children: [
            UIAction(title: "Photos", image: UIImage(systemName: "photo")) { [weak self] _ in self?.presentPhotoPicker() },
            UIAction(title: "Files", image: UIImage(systemName: "doc")) { [weak self] _ in self?.presentFilePicker() },
        ])
        addSubview(button)
        NSLayoutConstraint.activate([
            button.topAnchor.constraint(equalTo: topAnchor, constant: 8),
            button.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
        ])
        attachButton = button
    }

    private func showAttaching(_ attaching: Bool) {
        attachButton?.configuration?.showsActivityIndicator = attaching
        attachButton?.isEnabled = !attaching
    }

    private func showAttachmentError(_ message: String) {
        let alert = UIAlertController(title: "Couldn't attach", message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        presenter?.present(alert, animated: true)
    }

    /// The view controller showing this pane, which presents its pickers.
    private var presenter: UIViewController? {
        var responder: UIResponder? = self
        while let next = responder?.next {
            if let controller = next as? UIViewController { return controller }
            responder = next
        }
        return nil
    }

    private func presentPhotoPicker() {
        var config = PHPickerConfiguration()
        config.filter = .images
        config.selectionLimit = 10
        let picker = PHPickerViewController(configuration: config)
        picker.delegate = self
        presenter?.present(picker, animated: true)
    }

    private func presentFilePicker() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
        picker.allowsMultipleSelection = true
        picker.delegate = self
        presenter?.present(picker, animated: true)
    }

    func tearDown() {
        removeSpinner()
        heartbeatTimer?.invalidate()
        heartbeatTimer = nil
        attachTask?.cancel()
        attachTask = nil
        terminal?.tearDown()
    }
}

extension TerminalPaneNSView: PHPickerViewControllerDelegate, UIDocumentPickerDelegate {
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        guard !results.isEmpty else { return }
        let providers = results.map(\.itemProvider)
        let date = Date()
        // Each photo is loaded and converted only when its turn to upload comes.
        terminal?.attach(Array(providers.indices)) { index in
            let name = AttachmentUpload.photoName(at: date, index: providers.count > 1 ? index + 1 : nil)
            let data = try await ScrollableTerminal.loadData(providers[index], type: .image)
            let jpeg = try await Task.detached { try AttachmentUpload.photoJPEG(data, name: name) }.value
            return (data: jpeg, name: name)
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        // Picked as copies, so these files are readable without security-scoped access. Each is
        // read off the main thread only when its turn to upload comes.
        terminal?.attach(urls) { url in
            let data = try await Task.detached { try AttachmentUpload.readFile(at: url) }.value
            return (data: data, name: url.lastPathComponent)
        }
    }
}
#endif

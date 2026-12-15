import Foundation
import SwiftTerm

/// Manages a single attach connection per terminal view.
/// Connects to the daemon, streams Output messages, and feeds bytes to the terminal.
/// Actor isolation serializes all writes to the daemon stream, preventing garbled JSON.
actor DaemonAttachSession {
    let agentId: String
    private let clientId = "mac:" + UUID().uuidString
    private var desiredSize: (Int, Int)?
    private weak var terminalView: PlatformTerminalView?
    private var connection: (any DaemonByteStream)?
    private var stopped = false
    private(set) var isAgentGone = false
    /// True once the daemon closed an attached stream on its own, which it does
    /// when the agent's process exits. Callers must not blindly reattach: each
    /// attach replays the agent's whole output buffer.
    private(set) var didStreamEnd = false
    /// Attaches the daemon has confirmed (`attach_ready`); each one resets the retry count.
    private var successfulAttaches = 0
    private var onFirstOutput: (() -> Void)?
    /// Called on the main actor after each chunk of *live* output is fed to the terminal —
    /// never for the replay of the daemon's buffer that every attach starts with.
    private let onOutput: (@MainActor @Sendable () -> Void)?
    /// The daemon replays its whole buffer on every attach, so a terminal that
    /// already shows output must be reset first or the scrollback duplicates.
    private var resetBeforeReplay: Bool
    /// Mirrors the terminal's row count so the output filter doesn't need a
    /// main-thread hop per chunk. Updated on every resize.
    private var termRows = 24
    /// The agent's daemon — a machine's forwarded socket for remote agents.
    private let client: DaemonClient
    /// The app's view of the agent, asked when the daemon has no terminal for it. Nil trusts
    /// the daemon: "not found" means gone.
    private let presence: (@MainActor @Sendable () -> AgentAttachPresence)?
    /// How long a "not found" answer is retried; reset by every confirmed attach.
    private var notFound = AttachNotFoundPolicy()

    // Output reaches the main thread through this buffer (PERF-NAV-6): a visible terminal is
    // fed at most once per frame, a hidden one keeps its bytes off the main thread until shown.
    private var feed = TerminalFeedBuffer()
    /// Whether the terminal is on screen. Set by the pane; true until it says otherwise.
    private var isVisible = true
    private var flushTask: Task<Void, Never>?
    /// A feed is on the main thread; the next waits for it so bytes stay in order.
    private var isDrawing = false
    private var lastFeedAt: ContinuousClock.Instant?
    private var lastHiddenNoteAt: ContinuousClock.Instant?
    /// The connection was closed on purpose to get a fresh replay (the buffer overflowed).
    /// At most one is pending; it clears once the reattach begins.
    private var replayRequested = false
    /// `start()`'s loop is running. Once it has ended (the agent exited), a replay needs a
    /// new loop rather than a closed connection.
    private var isAttaching = false
    /// Waiting for the feed on the main thread to finish (`drainFeed`).
    private var drawWaiters: [CheckedContinuation<Void, Never>] = []
    /// A size the terminal took while hidden, sent when it is shown: an off-screen terminal
    /// must not resize the agent's PTY under the clients that are showing it.
    private var resizePending = false

    init(
        agentId: String,
        terminalView: PlatformTerminalView,
        resetBeforeReplay: Bool = false,
        localCols: Int = 120, localRows: Int = 40,
        onFirstOutput: (() -> Void)? = nil,
        onOutput: (@MainActor @Sendable () -> Void)? = nil,
        client: DaemonClient = DaemonEndpoint.local.makeClient(),
        presence: (@MainActor @Sendable () -> AgentAttachPresence)? = nil,
        visible: Bool = true,
        feedCapacity: Int = TerminalFeedBuffer.hiddenCapacity
    ) {
        self.isVisible = visible
        self.feed = TerminalFeedBuffer(capacity: feedCapacity)
        self.desiredSize = (localCols, localRows)
        self.client = client
        self.presence = presence
        self.agentId = agentId
        self.terminalView = terminalView
        self.resetBeforeReplay = resetBeforeReplay
        self.onFirstOutput = onFirstOutput
        self.onOutput = onOutput
    }

    /// Start streaming output from the daemon to the terminal view.
    func start() async {
        guard !stopped, !isAttaching else { return }
        isAttaching = true
        defer { isAttaching = false }

        var policy = AttachRetryPolicy()
        let machineId = client.machineId

        attaching: while !stopped {
            let attachedBefore = successfulAttaches
            do {
                try await runAttachLoop()
                // Normal exit (agent completed) — don't reconnect
                break
            } catch where replayRequested {
                // The session closed its own connection: dropped bytes are redrawn from the
                // daemon's replay, so reattach at once whatever the close looked like.
                replayRequested = false
                connection = nil
                continue
            } catch is CancellationError {
                break
            } catch DaemonAttachError.streamEnded {
                // Daemon closed the stream after the agent exited — everything
                // has been delivered. Reattaching would only replay it.
                didStreamEnd = true
                break
            } catch DaemonAttachError.agentGone {
                // The daemon has no terminal for the agent. At launch that is usually because
                // it is suspended, being resumed or still spawning, not because it is gone.
                let current = await currentPresence()
                switch notFound.record(current) {
                case .gone:
                    print("[DaemonAttach \(agentId.prefix(8))] agent gone (\(current)) — stopping retries")
                    isAgentGone = true
                    break attaching
                case .retry(let delay):
                    do { try await Task.sleep(for: delay) } catch { break attaching }
                case .waitWhileSuspended:
                    guard await waitWhileSuspended() else { break attaching }
                }
            } catch {
                // The connection is dead. Until a new one attaches, nothing may write to it or
                // close it to ask for a replay: the next attach replays anyway.
                connection?.close()
                connection = nil
                #if os(iOS)
                // A suspended app loses its SSH streams: reconnect when it returns to the foreground,
                // without spending retries while it is in the background.
                if await AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    policy.reset()
                    continue
                }
                #endif
                let decision = policy.recordFailure(
                    attached: successfulAttaches != attachedBefore,
                    machineIsDown: MachineConnectivity.shared.shouldWait(forMachine: machineId))
                switch decision {
                case .waitForMachine:
                    // The machine's connection is down: wait for it however long it takes, then
                    // reattach; the daemon replays the buffer, so nothing is lost (MACH-015).
                    print("[DaemonAttach \(agentId.prefix(8))] waiting for the machine: \(error.localizedDescription)")
                    guard let machineId, await waitForMachine(machineId) else { break attaching }
                case .retry(let delay):
                    // Connection lost — attempt reconnect with backoff
                    print("[DaemonAttach \(agentId.prefix(8))] retry \(policy.retries): \(error.localizedDescription)")
                    guard !stopped else { break attaching }
                    do {
                        try await Task.sleep(for: delay)
                    } catch {
                        break attaching  // CancellationError — exit immediately
                    }
                case .giveUp:
                    break attaching
                }
            }
        }
    }

    /// What the app knows about the agent; `.ended` when nothing was supplied to ask.
    private func currentPresence() async -> AgentAttachPresence {
        guard let presence else { return .ended }
        return await MainActor.run { presence() }
    }

    /// Wait, without contacting the daemon, until the app no longer reports the agent
    /// suspended. False when stopped or cancelled meanwhile.
    private func waitWhileSuspended() async -> Bool {
        while !stopped {
            do { try await Task.sleep(for: AttachNotFoundPolicy.suspendedPoll) } catch { return false }
            if await currentPresence() != .suspended { break }
        }
        return !stopped
    }

    /// Wait until the machine reports connected, then a random 0–1 s so its panes do not all
    /// reattach at once (MACH-014). False when stopped or cancelled meanwhile.
    private func waitForMachine(_ machineId: UUID) async -> Bool {
        while !stopped, !MachineConnectivity.shared.isConnected(machineId) {
            do { try await Task.sleep(for: MachineConnectivity.pollInterval) } catch { return false }
        }
        guard !stopped else { return false }
        do { try await Task.sleep(for: MachineConnectivity.resumeDelay()) } catch { return false }
        return !stopped
    }

    /// Send terminal input to the daemon. Awaiting ensures actor serializes writes.
    func sendInput(_ data: Data) async {
        guard let conn = connection else { return }
        try? await DaemonClient.write(.input(agentId: agentId, data: data), to: conn)
    }

    /// Sends input that must not be lost, such as an uploaded file's path, and
    /// reports whether it was written. Unlike `sendInput`, it waits up to
    /// `timeout` for a reconnect when the attach connection is down.
    func deliverInput(_ data: Data, timeout: Duration = .seconds(5)) async -> Bool {
        let deadline = ContinuousClock.now + timeout
        var failed: (any DaemonByteStream)?
        while !stopped, !isAgentGone, !didStreamEnd {
            // Retry only on a new connection: a failed one stays set until replaced.
            if let conn = connection, conn !== failed {
                do {
                    try await DaemonClient.write(.input(agentId: agentId, data: data), to: conn)
                    return true
                } catch {
                    failed = conn
                }
            }
            guard ContinuousClock.now < deadline else { break }
            do {
                try await Task.sleep(for: .milliseconds(100))
            } catch {
                break
            }
        }
        return false
    }

    /// Send resize notification to the daemon. Awaiting ensures actor serializes writes.
    func sendResize(cols: Int, rows: Int) async {
        guard cols > 0, rows > 0 else { return }
        desiredSize = (cols, rows)
        guard isVisible else {
            resizePending = true
            return
        }
        guard let conn = connection else { return }
        try? await DaemonClient.write(.resize(agentId: agentId, cols: cols, rows: rows), to: conn)
    }

    /// Focus is an explicit ownership claim; typing never changes ownership.
    func claimSize() async {
        guard isVisible, let size = desiredSize, let conn = connection else { return }
        try? await DaemonClient.write(.claimSize(cols: size.0, rows: size.1), to: conn)
    }

    /// Stop the attach session.
    func stop() {
        stopped = true
        flushTask?.cancel()
        flushTask = nil
        connection?.close()
        connection = nil
    }

    /// The pane went on or off screen. A hidden terminal buffers its output; showing it draws
    /// the backlog, or a fresh replay when more arrived than the buffer holds.
    func setVisible(_ visible: Bool) async {
        guard visible != isVisible else { return }
        isVisible = visible
        guard visible else {
            flushTask?.cancel()
            flushTask = nil
            return
        }
        if feed.overflowed {
            requestReplay()
        } else {
            scheduleFlush()
        }
        await sendPendingResize()
    }

    /// Sends the size the terminal took while hidden, once it is shown and attached. Awaited,
    /// so it keeps its place among the session's other writes. A replay underway sends it on
    /// the new connection instead.
    private func sendPendingResize() async {
        guard isVisible, resizePending, !replayRequested, let size = desiredSize, let conn = connection else { return }
        resizePending = false
        try? await DaemonClient.write(.resize(agentId: agentId, cols: size.0, rows: size.1), to: conn)
    }

    // MARK: - Feeding the terminal

    /// Queues filtered output for the terminal. `live`: new output, not the attach's replay.
    private func enqueue(_ bytes: [UInt8], live: Bool) {
        // Hidden output marks the tab even when it overflows: it is still unseen.
        if !isVisible, live { noteHiddenOutput() }
        // Only a hidden terminal overflows: one on screen is drained every frame, so it never
        // drops bytes and never loops replay → overflow → replay on a slow main thread.
        feed.append(bytes, live: live, capped: !isVisible)
        if isVisible { scheduleFlush() }
    }

    /// Feeds the backlog on the next frame, unless a feed is already due or on the main thread.
    private func scheduleFlush() {
        guard flushTask == nil, !isDrawing, !feed.isEmpty else { return }
        let delay = TerminalFeedClock.delay(sinceLastFeed: lastFeedAt.map { ContinuousClock.now - $0 })
        flushTask = Task {
            if delay > .zero {
                do { try await Task.sleep(for: delay) } catch { return }
            }
            guard !Task.isCancelled else { return }
            await flush()
        }
    }

    private func flush() async {
        flushTask = nil
        guard isVisible, !isDrawing, let next = feed.take(max: TerminalFeedBuffer.maxBytesPerFeed) else { return }
        isDrawing = true
        lastFeedAt = .now
        await draw(next.bytes, live: next.live)
        finishDrawing()
        if isVisible { scheduleFlush() }
    }

    private func finishDrawing() {
        isDrawing = false
        let waiters = drawWaiters
        drawWaiters = []
        for waiter in waiters { waiter.resume() }
    }

    /// Draws everything queued now, whether or not the terminal is on screen, so an event
    /// that must follow those bytes (a size change) lands after them.
    private func drainFeed() async {
        flushTask?.cancel()
        flushTask = nil
        // A feed already on the main thread always finishes; wait for it, then draw the rest.
        while isDrawing {
            await withCheckedContinuation { drawWaiters.append($0) }
        }
        while let next = feed.take(max: TerminalFeedBuffer.maxBytesPerFeed) {
            isDrawing = true
            lastFeedAt = .now
            await draw(next.bytes, live: next.live)
            finishDrawing()
        }
    }

    /// Hidden output tells the app (the tab bar's unseen-output dot) a few times a second at
    /// most, not once per chunk.
    private func noteHiddenOutput() {
        guard let onOutput else { return }
        let now = ContinuousClock.now
        guard TerminalFeedClock.shouldNoteHiddenOutput(sinceLastNote: lastHiddenNoteAt.map { now - $0 }) else { return }
        lastHiddenNoteAt = now
        Task { @MainActor in onOutput() }
    }

    /// Gets a fresh replay of the daemon's buffer, which the reset at the start of every
    /// reattach draws over a cleared terminal. While attached, closing the connection makes the
    /// loop reattach. Once the loop has ended (the agent exited), a new one is started: the
    /// daemon still replays an exited agent's buffer, which holds its final output.
    private func requestReplay() {
        feed.reset()
        guard !stopped, !isAgentGone, !replayRequested else { return }
        if isAttaching {
            guard let connection else { return }
            replayRequested = true
            connection.close()
        } else {
            resetBeforeReplay = true
            Task { await self.start() }
        }
    }

    private func draw(_ bytes: [UInt8], live: Bool) async {
        let tv = terminalView
        let onOutput = live ? self.onOutput : nil
        await MainActor.run {
            guard let tv else { return }
            defer { onOutput?() }
            let term = tv.getTerminal()

            // SwiftTerm's own "stay put while the user has scrolled up" logic
            // (Terminal.scroll(), gated on an internal userScrolling flag) is never
            // engaged by mouse-wheel scrolling, so every feed() re-pins yDisp to the
            // live tail. Snapshot/restore it here via the public scroll API so
            // continuous output doesn't yank the viewport (and any selection in it)
            // out from under the user. Never write term.buffer.yDisp directly — its
            // setter skips the refresh/dirty-row/scroller bookkeeping that
            // scrollUp/scrollDown perform.
            let priorYDisp = term.buffer.yDisp
            // scrollPosition is 1 at the live tail (yBase is internal to SwiftTerm).
            let wasScrolledAway =
                !term.isCurrentBufferAlternate && tv.canScroll && tv.scrollPosition < 1

            tv.feed(byteArray: bytes[...])

            if wasScrolledAway {
                let delta = term.buffer.yDisp - priorYDisp
                if delta > 0 {
                    tv.scrollUp(lines: delta)
                } else if delta < 0 {
                    tv.scrollDown(lines: -delta)
                }
            }
            // No needsDisplay here: SwiftTerm already invalidates just the
            // dirty rows. Marking the whole view forced a full redraw per chunk.
        }
    }

    // MARK: - Private

    private func runAttachLoop() async throws {
        // Capture terminal view reference before async work — avoids
        // crossing actor isolation boundary later.
        let tv = self.terminalView

        let (conn, reader) = try await client.connect()
        // `stop()` may have run while connecting; it could not close this stream.
        guard !stopped else {
            conn.close()
            throw CancellationError()
        }
        self.connection?.close()
        self.connection = conn

        // Send attach request
        try await DaemonClient.write(.attach(agentId: agentId, clientId: clientId), to: conn)

        // Read AttachReady
        let firstLine = try await reader.readLine()
        let firstResponse = DaemonClient.parse(firstLine)
        guard case .attachReady(let bufferedBytes) = firstResponse else {
            if case .error(let code, let msg, _) = firstResponse {
                print("[DaemonAttach \(agentId.prefix(8))] attach error: \(msg)")
                if code == "AGENT_NOT_FOUND" {
                    throw DaemonAttachError.agentGone
                }
                throw DaemonAttachError.attachFailed(msg)
            }
            print("[DaemonAttach \(agentId.prefix(8))] unexpected response: \(firstLine.prefix(100))")
            throw DaemonAttachError.unexpectedResponse
        }
        print("[DaemonAttach \(agentId.prefix(8))] attached successfully")
        successfulAttaches += 1
        notFound.reset()
        // This attach is the replay any earlier request asked for, however that request's
        // close surfaced (it may have hit a connection that was already dead).
        replayRequested = false
        await sendPendingResize()

        let focused = await MainActor.run {
            guard let tv else { return false }
            return tv.hasKeyboardFocus
        }
        if focused { await claimSize() }

        // The daemon replays exactly `bufferedBytes` before live output begins.
        var replayRemaining = bufferedBytes

        // Stream loop
        var isFirstChunk = true
        while !stopped {
            let line: Data
            do {
                line = try await reader.readLine()
            } catch DaemonClientError.eof {
                throw replayRequested ? DaemonAttachError.replayRequested : DaemonAttachError.streamEnded
            }
            let response = DaemonClient.parse(line)

            switch response {
            case .resync:
                replayRemaining = 0
                enqueue([0x1b, 0x63], live: false)
            case .ptySize(let cols, let rows, _):
                termRows = rows
                // The size applies to the bytes after it, so everything before it is drawn first.
                await drainFeed()
                await MainActor.run {
                    guard let tv else { return }
                    tv.applyReportedPtySize(cols: cols, rows: rows)
                }
            case .output(_, let data):
                guard !data.isEmpty else { continue }
                if let cb = onFirstOutput {
                    onFirstOutput = nil
                    print("[DaemonAttach \(agentId.prefix(8))] first output: \(data.count) bytes")
                    await MainActor.run { cb() }
                }
                var bytes = Self.filterTerminalOutput([UInt8](data), maxRows: termRows)
                if isFirstChunk {
                    isFirstChunk = false
                    if resetBeforeReplay {
                        // RIS: full reset, clears the screen and scrollback before the replay.
                        bytes.insert(contentsOf: [0x1b, 0x63], at: 0)
                    }
                    // A retry within this session replays from the start again.
                    resetBeforeReplay = true
                }
                let isReplay = replayRemaining > 0
                replayRemaining -= data.count
                enqueue(bytes, live: !isReplay)
            case .error(let code, let message, _):
                if code == "AGENT_NOT_FOUND" {
                    throw DaemonAttachError.agentGone
                }
                throw DaemonAttachError.attachFailed(message)
            default:
                break
            }
        }
    }

    // MARK: - Terminal Output Filter

    /// Filter terminal output to work around SwiftTerm rendering issues:
    /// 1. Strip DEC 2026 synchronized output sequences (SwiftTerm#203 — sync buffer
    ///    snapshot mistracking causes cursor/scroll desync).
    /// 2. Clamp CSI n A (cursor-up) sequences so n never exceeds viewport rows.
    ///    Ink's eraseLines() emits cursor-up counts that can exceed viewport height,
    ///    causing the cursor to overshoot row 0 and desync the buffer.
    static func filterTerminalOutput(_ bytes: [UInt8], maxRows: Int) -> [UInt8] {
        // Both rewrites start with ESC; most chunks of plain text contain none.
        guard bytes.contains(0x1b) else { return bytes }

        // "\e[?2026" followed by h (begin) or l (end)
        let syncPrefix: [UInt8] = [0x1b, 0x5b, 0x3f, 0x32, 0x30, 0x32, 0x36]
        let maxUp = max(maxRows - 1, 1)

        var result: [UInt8] = []
        result.reserveCapacity(bytes.count)
        var i = 0
        while i < bytes.count {
            guard bytes[i] == 0x1b else {
                result.append(bytes[i])
                i += 1
                continue
            }
            // Strip DEC 2026 begin/end (8 bytes each)
            if i + 8 <= bytes.count,
                bytes[i..<i + 7].elementsEqual(syncPrefix),
                bytes[i + 7] == 0x68 || bytes[i + 7] == 0x6c
            {
                i += 8
                continue
            }
            // Clamp CSI n A (cursor up): \x1b [ <digits> A
            if i + 2 < bytes.count, bytes[i + 1] == 0x5b {
                var j = i + 2
                var digits = 0
                var hasDigits = false
                while j < bytes.count, bytes[j] >= 0x30, bytes[j] <= 0x39 {
                    digits = digits * 10 + Int(bytes[j] - 0x30)
                    hasDigits = true
                    j += 1
                }
                if j < bytes.count, bytes[j] == 0x41, hasDigits {
                    // It's CSI <n> A — clamp n
                    let clamped = min(digits, maxUp)
                    let replacement = Array("\u{1b}[\(clamped)A".utf8)
                    result.append(contentsOf: replacement)
                    i = j + 1
                    continue
                }
            }
            result.append(bytes[i])
            i += 1
        }
        return result
    }
}

/// What an attach does after its connection failed (MACH-015). The retry count resets after
/// every successful attach, so a pane that keeps reattaching never runs out. A remote pane
/// whose machine is down waits for the machine instead of spending retries, however long the
/// outage lasts. A pane that cannot attach while its daemon is reachable still gives up after
/// `maxRetries`.
nonisolated struct AttachRetryPolicy: Sendable {
    static let fastRetries = 5
    static let maxRetries = 20
    static let fastDelay: Duration = .milliseconds(100)
    static let slowDelay: Duration = .seconds(2)

    enum Decision: Equatable, Sendable {
        case retry(after: Duration)
        case waitForMachine
        case giveUp
    }

    private(set) var retries = 0

    /// `attached`: the failed run attached before it failed. `machineIsDown`: the pane is
    /// remote and its machine does not report connected.
    mutating func recordFailure(attached: Bool, machineIsDown: Bool) -> Decision {
        if attached { retries = 0 }
        if machineIsDown { return .waitForMachine }
        retries += 1
        guard retries <= Self.maxRetries else { return .giveUp }
        return .retry(after: retries <= Self.fastRetries ? Self.fastDelay : Self.slowDelay)
    }

    /// Start counting again (the iPad app came back from the background).
    mutating func reset() {
        retries = 0
    }
}

/// What the app knows about an agent whose daemon answered an attach with AGENT_NOT_FOUND.
nonisolated enum AgentAttachPresence: Equatable, Sendable {
    /// Running and not suspended: being spawned or resumed, so its terminal is moments away.
    case starting
    /// Suspended: its terminal comes back when it is resumed.
    case suspended
    /// The agent's process ended.
    case ended
    /// The app does not know the agent: its project has not loaded yet, or it was removed.
    case unknown

    init(_ agent: AgentModel?) {
        guard let agent else {
            self = .unknown
            return
        }
        if !agent.status.isAlive {
            self = .ended
        } else {
            self = agent.suspended ? .suspended : .starting
        }
    }

    /// The agent is running or will run again once resumed.
    var isAlive: Bool { self == .starting || self == .suspended }
}

/// What an attach does when the daemon has no terminal for the agent (PERF-NAV-ATTACH).
///
/// At launch a pane's layout is published before its agent's PTY exists, so AGENT_NOT_FOUND
/// alone does not mean the agent is gone. The app's view of the agent decides: a starting
/// agent is retried quickly, a suspended one is waited for, an ended one stops at once, and
/// one the app does not know gets a short grace (its project may not have loaded) before the
/// pane shows it as ended.
nonisolated struct AttachNotFoundPolicy: Sendable {
    static let fastAttempts = 20
    static let fastDelay: Duration = .milliseconds(100)
    static let slowDelay: Duration = .milliseconds(500)
    /// About 2 s of fast retries, then 50 s of slow ones, for an agent that never gets a PTY.
    static let maxStartingAttempts = 120
    static let unknownGraceAttempts = 10
    static let suspendedPoll: Duration = .milliseconds(250)

    enum Decision: Equatable, Sendable {
        case retry(after: Duration)
        /// Wait, without asking the daemon, until the agent is no longer suspended.
        case waitWhileSuspended
        case gone
    }

    private(set) var attempts = 0

    mutating func record(_ presence: AgentAttachPresence) -> Decision {
        switch presence {
        case .ended:
            return .gone
        case .suspended:
            // A suspension lasts as long as the user wants; the resume restarts the count.
            attempts = 0
            return .waitWhileSuspended
        case .starting:
            attempts += 1
            guard attempts <= Self.maxStartingAttempts else { return .gone }
            return .retry(after: attempts <= Self.fastAttempts ? Self.fastDelay : Self.slowDelay)
        case .unknown:
            attempts += 1
            guard attempts <= Self.unknownGraceAttempts else { return .gone }
            return .retry(after: Self.slowDelay)
        }
    }

    /// The daemon attached the agent.
    mutating func reset() {
        attempts = 0
    }

    /// Whether a pane whose attach has finished should start a new one. A pane marked gone
    /// comes back once its agent is alive again (a resume); a finished stream only for a live
    /// agent, since reattaching replays the whole buffer; a dropped connection always.
    static func shouldReattach(
        isAttachDone: Bool, isAgentGone: Bool, didStreamEnd: Bool, presence: AgentAttachPresence
    ) -> Bool {
        guard isAttachDone else { return false }
        if isAgentGone || didStreamEnd { return presence.isAlive }
        return true
    }
}

enum DaemonAttachError: Error, LocalizedError {
    case attachFailed(String)
    case unexpectedResponse
    case agentGone
    case streamEnded
    /// The session closed its own connection to get a fresh replay.
    case replayRequested

    var errorDescription: String? {
        switch self {
        case .attachFailed(let msg): "Attach failed: \(msg)"
        case .unexpectedResponse: "Unexpected response during attach"
        case .agentGone: "Agent no longer exists"
        case .streamEnded: "Daemon ended the output stream"
        case .replayRequested: "Reattaching for a fresh replay"
        }
    }
}

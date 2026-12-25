import Foundation
import Observation

/// What a pane does with its `ViewerStream`: say what to attach to, and take what comes.
@MainActor protocol ViewerStreamOwner: AnyObject {
    /// Before each attach: open what the stream attaches to, when there is nothing yet.
    func prepareToAttach() async throws
    var attachRequest: DaemonRequest { get }
    /// Takes the first reply, or throws a `ViewerStreamError`. Returns what to send at once.
    func attached(_ reply: DaemonResponse) throws -> [DaemonRequest]
    /// Takes one line. False ends the stream for good; the owner has said why by then.
    func received(_ response: DaemonResponse) async -> Bool
    func streamChanged(_ state: ViewerStream.State)
    /// A refusal's code and message, in words for the person.
    func describe(code: String, message: String) -> String
}

/// A pane's live stream from its daemon (local, or a machine's over the mesh): `browser_attach`
/// or `sim_attach`. It attaches, attaches again when the connection drops, and sends the
/// pane's ops in order. What the lines mean is the owner's.
@MainActor final class ViewerStream {
    enum State: Equatable {
        case connecting
        case live
        /// Unrecoverable without the person, or not recovering for now.
        case failed(String)
    }

    weak var owner: (any ViewerStreamOwner)?
    /// Replaced when the app reaches the machine over a new connection; the next attach uses it.
    var client: DaemonClient

    private var task: Task<Void, Never>?
    private var starts = 0
    private let writer = ViewerStreamWriter()
    /// Counts attach attempts. A stream is registered only by the latest one, so an
    /// attempt that was stopped can never displace a replacement's stream.
    private var latestAttach = 0
    /// The attach whose stream is live (its reply read), or nil while (re)attaching:
    /// ops are sent only on a live stream, never queued for the next one.
    private var liveAttach: Int?
    private var attachedStream: (any DaemonByteStream)?
    private var queue: [(attach: Int, request: DaemonRequest)] = []
    private var draining = false

    init(client: DaemonClient) { self.client = client }

    var isRunning: Bool { task != nil }
    var isLive: Bool { liveAttach != nil }

    func start() {
        guard task == nil else { return }
        owner?.streamChanged(.connecting)
        starts += 1
        let started = starts
        task = Task { [weak self] in
            await self?.run()
            if self?.starts == started { self?.task = nil }
        }
    }

    func stop() {
        task?.cancel()
        task = nil
        starts += 1
        // Nothing more goes out on the stopped attach, even before its task unwinds.
        liveAttach = nil
        // The stream this one attached; a restart's new stream is never closed by it.
        // With none attached yet (still connecting) there is nothing to close here: the
        // cancelled attach closes its own stream, and `writer.close(nil)` would pick
        // whichever stream is current by then, possibly a replacement's.
        guard let stream = attachedStream else { return }
        attachedStream = nil
        Task { [writer] in await writer.close(stream) }
    }

    /// Writes in call order: each send waits for the one before it, so a click's
    /// mouse-up can never reach the daemon ahead of its mouse-down. An op is bound to the
    /// stream live when it was made: one made while (re)attaching is dropped (the next
    /// attach replays what matters), and one still queued when its stream ends never reaches
    /// the replacement. `merged` may join a request to the last one still waiting to go out.
    func send(_ request: DaemonRequest, merged: ((_ waiting: DaemonRequest) -> DaemonRequest?)? = nil) {
        guard let attach = liveAttach else { return }
        if let last = queue.last, last.attach == attach, let joined = merged?(last.request) {
            queue[queue.count - 1].request = joined
        } else {
            queue.append((attach, request))
        }
        guard !draining else { return }
        draining = true
        Task {
            while !queue.isEmpty {
                let next = queue.removeFirst()
                await writer.send(next.request, on: next.attach)
            }
            draining = false
        }
    }

    // MARK: - Attaching

    private func run() async {
        var failures = 0
        while !Task.isCancelled {
            do {
                try await attachOnce { failures = 0 }
                return  // it ended for good; the pane offers what to do next
            } catch is CancellationError {
                return
            } catch ViewerStreamError.daemon(let code, let message) where !Self.passes(code) {
                guard !Task.isCancelled else { return }
                owner?.streamChanged(.failed(owner?.describe(code: code, message: message) ?? message))
                return
            } catch {
                // A stopped stream fails as it closes; that is not a reconnect.
                guard !Task.isCancelled else { return }
                #if PUREPOINT_IPAD
                if AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    failures = 0
                    continue
                }
                #endif
                failures += 1
                owner?.streamChanged(failures > 3 ? .failed(error.localizedDescription) : .connecting)
                let delay: Duration = failures <= 3 ? .milliseconds(300) : .seconds(2)
                try? await Task.sleep(for: delay)
            }
        }
    }

    /// Refusals that pass by themselves, such as a machine that can't be reached for now.
    nonisolated static func passes(_ code: String) -> Bool { MeshErrors.passingCodes.contains(code) }

    /// How long the daemon may take to answer an attach; the live stream after it may
    /// rightly stay quiet, so only this first reply is bounded.
    nonisolated static let attachTimeout: Duration = .seconds(30)

    private func attachOnce(onLive: () -> Void) async throws {
        latestAttach += 1
        let attach = latestAttach
        liveAttach = nil
        try await owner?.prepareToAttach()
        try Task.checkCancellation()
        let (stream, reader) = try await client.connect()
        // Stopped while connecting: `stop()` found no stream to close, so this one
        // is closed here, before the writer could take it in place of a replacement's.
        if Task.isCancelled {
            stream.close()
            throw CancellationError()
        }
        defer {
            Task { [writer] in await writer.close(stream) }
            if attachedStream === stream { attachedStream = nil }
            if liveAttach == attach { liveAttach = nil }
        }
        // The writer takes a stream only from a newer attach than its current one, and only
        // the latest attach records it: a stopped attempt resuming late never displaces a
        // replacement's stream, here or in `stop()`.
        let registered = await writer.use(stream, for: attach)
        guard registered, attach == latestAttach, !Task.isCancelled, let owner else { throw CancellationError() }
        attachedStream = stream

        // Bounded from the request on: a daemon that stops reading (so the write never
        // finishes) or never answers the attach leads to a retry. A deadline cancelled
        // before it fires ends without expiring the attach.
        let answered = ViewerAttachDeadline()
        let deadline = Task { [answered] in
            do { try await Task.sleep(for: ViewerStream.attachTimeout) } catch { return }
            if await answered.expire() { stream.close() }
        }
        let first: Data
        do {
            try await DaemonClient.write(owner.attachRequest, to: stream)
            first = try await reader.readLine()
            deadline.cancel()
            guard await answered.answer() else { throw ViewerStreamError.attachTimedOut }
        } catch {
            deadline.cancel()
            if await answered.expired { throw ViewerStreamError.attachTimedOut }
            throw error
        }
        try Task.checkCancellation()
        let opening = try owner.attached(DaemonClient.parse(first))
        liveAttach = attach
        owner.streamChanged(.live)
        onLive()
        for request in opening { await writer.send(request, on: attach) }

        while !Task.isCancelled {
            let line = try await reader.readLine()
            // A read that finished after this stream stopped (or restarted) belongs to
            // the old one: it must not close, clear or update the pane now.
            try Task.checkCancellation()
            guard await self.owner?.received(DaemonClient.parse(line)) == true else { return }
        }
    }
}

nonisolated enum ViewerStreamError: Error, LocalizedError {
    case daemon(String, String)
    case unexpected
    /// What the pane showed was gone; try again with a new one.
    case retry
    /// The daemon accepted the attach but did not answer it in time; try again.
    case attachTimedOut

    var errorDescription: String? {
        switch self {
        case .daemon(_, let message): message
        case .unexpected: "Unexpected reply from the daemon"
        case .retry: "Reopening the tab"
        case .attachTimedOut: "The daemon did not answer in time"
        }
    }
}

/// Whether an attach was answered before its deadline closed the stream.
actor ViewerAttachDeadline {
    private var settled = false
    private(set) var expired = false

    /// The reply arrived; false if the deadline had already expired.
    func answer() -> Bool {
        if settled { return !expired }
        settled = true
        return true
    }

    /// The deadline passed; true if no reply had arrived (the caller closes the stream).
    func expire() -> Bool {
        if settled { return false }
        settled = true
        expired = true
        return true
    }
}

/// Serializes writes to a pane's attach stream so JSON lines never interleave.
actor ViewerStreamWriter {
    private var stream: (any DaemonByteStream)?
    /// The attach `stream` belongs to; a stream from an older attach is refused.
    private var attach = 0

    /// Makes `stream` current if `attach` is newer than the current one's.
    func use(_ stream: any DaemonByteStream, for attach: Int) -> Bool {
        guard attach > self.attach else { return false }
        self.attach = attach
        self.stream = stream
        return true
    }

    /// Writes `request` if `attach`'s stream is still the current one.
    func send(_ request: DaemonRequest, on attach: Int) async {
        guard let stream, attach == self.attach else { return }
        try? await DaemonClient.write(request, to: stream)
    }

    /// Closes `which` (or, given none, the current stream), forgetting it if it is current.
    func close(_ which: (any DaemonByteStream)? = nil) {
        guard let target = which ?? stream else { return }
        target.close()
        if stream === target { stream = nil }
    }
}

/// A transient message over a pane.
@MainActor @Observable final class ViewerNotice<Content: Equatable> {
    private(set) var content: Content?
    @ObservationIgnored private var hiding: Task<Void, Never>?

    func show(_ content: Content, for time: Duration = .seconds(4)) {
        self.content = content
        hiding?.cancel()
        hiding = Task { [weak self] in
            try? await Task.sleep(for: time)
            guard !Task.isCancelled else { return }
            self?.content = nil
        }
    }

    func hide() {
        hiding?.cancel()
        content = nil
    }
}

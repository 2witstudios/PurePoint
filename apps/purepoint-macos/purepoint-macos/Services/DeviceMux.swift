import Foundation

// The client side of the multiplexed relay (MACH-013, docs/product/machines.md; Rust:
// `pu_transport::mux`), which a `pu-device/3` session carries: any number of daemon connections as
// channels of one byte stream. `DeviceMux` is a `DaemonTransport`, so a `DaemonClient` over it opens
// a channel where one over a Unix socket opens a connection. The iPhone and the iPad compile this.

// MARK: - Frames

/// One frame: a 4-byte big-endian length of what follows, a type byte, a 4-byte big-endian channel
/// ID and a payload. Decoding is as strict as the daemon's: anything else is a protocol error.
nonisolated enum MuxFrame: Equatable, Sendable {
    /// Opens a channel, with the credit its answers may use.
    case open(UInt32, credit: UInt32)
    /// It is open, with the credit the client may use.
    case openOK(UInt32, credit: UInt32)
    case openFail(UInt32, reason: UInt8, message: String)
    case data(UInt32, Data)
    case eof(UInt32)
    case close(UInt32)
    case window(UInt32, credit: UInt32)
    case ping(Data)
    case pong(Data)
    /// The sender has data for the channel and no credit left.
    case blocked(UInt32)
    /// The receiver asks for up to `credit` unused bytes back.
    case reclaim(UInt32, credit: UInt32)
    /// The answer: how many the sender gave up.
    case returned(UInt32, credit: UInt32)

    static let maxPayload = 16 * 1024
    /// Type and channel ID.
    static let headBytes = 5
    static let reasonNoDaemon: UInt8 = 1
    static let reasonTooManyChannels: UInt8 = 2

    var encoded: Data {
        let (kind, id, payload): (UInt8, UInt32, Data) =
            switch self {
            case let .open(id, credit): (1, id, Self.bytes(credit))
            case let .openOK(id, credit): (2, id, Self.bytes(credit))
            case let .openFail(id, reason, message): (3, id, Data([reason]) + Data(message.utf8))
            case let .data(id, bytes): (4, id, bytes)
            case let .eof(id): (5, id, Data())
            case let .close(id): (6, id, Data())
            case let .window(id, credit): (7, id, Self.bytes(credit))
            case let .ping(bytes): (8, 0, bytes)
            case let .pong(bytes): (9, 0, bytes)
            case let .blocked(id): (10, id, Data())
            case let .reclaim(id, credit): (11, id, Self.bytes(credit))
            case let .returned(id, credit): (12, id, Self.bytes(credit))
            }
        var out = Self.bytes(UInt32(Self.headBytes + payload.count))
        out.append(kind)
        out.append(Self.bytes(id))
        out.append(payload)
        return out
    }

    /// The frame whose bytes after the length are `body`.
    static func decode(_ body: Data) throws -> MuxFrame {
        let body = Data(body)
        guard (headBytes...headBytes + maxPayload).contains(body.count) else { throw MuxError.badFrame("length \(body.count)") }
        let kind = body[0], id = integer(body[1..<5]), payload = Data(body[5...])
        func check(_ valid: Bool) throws {
            guard valid else { throw MuxError.badFrame("type \(kind) on channel \(id) with \(payload.count) bytes") }
        }
        switch kind {
        case 5, 6, 10:
            try check(id != 0 && payload.isEmpty)
            return kind == 5 ? .eof(id) : kind == 6 ? .close(id) : .blocked(id)
        case 3:
            try check(id != 0 && !payload.isEmpty)
            return .openFail(id, reason: payload[0], message: String(decoding: payload.dropFirst(), as: UTF8.self))
        case 4:
            try check(id != 0 && !payload.isEmpty)
            return .data(id, payload)
        case 1, 2, 7, 11, 12:
            try check(id != 0 && payload.count == 4)
            let credit = integer(payload)
            return switch kind {
            case 1: .open(id, credit: credit)
            case 2: .openOK(id, credit: credit)
            case 7: .window(id, credit: credit)
            case 11: .reclaim(id, credit: credit)
            default: .returned(id, credit: credit)
            }
        case 8, 9:
            try check(id == 0 && payload.count == 8)
            return kind == 8 ? .ping(payload) : .pong(payload)
        default:
            throw MuxError.badFrame("unknown type \(kind)")
        }
    }

    static func bytes(_ value: UInt32) -> Data { withUnsafeBytes(of: value.bigEndian) { Data($0) } }
    static func integer(_ bytes: Data) -> UInt32 { bytes.reduce(0) { $0 << 8 | UInt32($1) } }
}

/// Splits a byte stream into frames, wherever its reads end.
nonisolated struct MuxFrameReader: Sendable {
    private var buffer = Data()

    mutating func feed(_ bytes: Data) throws -> [MuxFrame] {
        buffer.append(bytes)
        var frames: [MuxFrame] = []
        var start = buffer.startIndex
        while buffer.endIndex - start >= 4 {
            let length = Int(MuxFrame.integer(buffer[start..<start + 4]))
            // Checked before the body arrives, so a bad length never buffers.
            guard (MuxFrame.headBytes...MuxFrame.headBytes + MuxFrame.maxPayload).contains(length) else {
                throw MuxError.badFrame("length \(length)")
            }
            guard buffer.endIndex - start >= 4 + length else { break }
            frames.append(try MuxFrame.decode(buffer[start + 4..<start + 4 + length]))
            start += 4 + length
        }
        buffer = Data(buffer[start...])
        return frames
    }
}

nonisolated enum MuxError: Error, Equatable, LocalizedError {
    /// The daemon's first line wasn't `PUMUX 2`.
    case notMux(String)
    case badFrame(String)
    /// Two pings in a row went unanswered.
    case unresponsive
    /// The daemon refused a channel for a reason of its own.
    case refused(String)

    var errorDescription: String? {
        switch self {
        case .notMux: "That machine answered in a way this app can't read. Update PurePoint on both."
        case let .badFrame(why): "That machine broke the session's protocol (\(why))."
        case .unresponsive: "That machine stopped answering."
        case let .refused(why): why
        }
    }
}

// MARK: - Memory

/// What the app's sessions may hold of what machines send, over all of them: windows grow while
/// there is room and shrink when it runs short.
nonisolated final class MuxBudget: @unchecked Sendable {
    /// 1/64 of the memory, 32 to 128 MiB.
    static let app = MuxBudget(min(max(Int(clamping: ProcessInfo.processInfo.physicalMemory / 64), 32 << 20), 128 << 20))

    let limit: Int
    private let lock = NSLock()
    private var held = 0

    init(_ limit: Int) { self.limit = limit }

    var used: Int { lock.withLock { held } }
    /// Nearly out: windows should shrink rather than grow.
    var pressed: Bool { used > limit - limit / 8 }

    /// Counts a new channel's first window, which is always granted: the app decides how many it opens.
    func add(_ bytes: Int) { lock.withLock { held += bytes } }
    func grow(_ bytes: Int) -> Bool {
        lock.withLock {
            guard held + bytes <= limit else { return false }
            held += bytes
            return true
        }
    }
    func give(_ bytes: Int) { lock.withLock { held -= bytes } }
}

// MARK: - The session

/// A session's bytes. `receive` gives nil at the end of the stream; after `cancel` a pending
/// receive may end either way, nil or an error, depending on the transport.
nonisolated protocol MeshByteStream: AnyObject, Sendable {
    func send(_ data: Data) async throws
    func receive() async throws -> Data?
    func cancel()
}

/// One multiplexed session as its client. Every state change is under `lock`; one task writes, one
/// reads and one pings. Continuations are resumed outside the lock.
nonisolated final class DeviceMux: DaemonTransport, @unchecked Sendable {
    struct Timing: Sendable {
        var ping: Double = 5
        var pong: Double = 10
        /// A daemon short of memory answers an `open` once it has room.
        var open: Double = 30
        /// How long a channel goes unused before its window shrinks.
        var idle: Double = 10
        /// Waits between tries while the daemon has no channel to spare (`TOO_MANY_CHANNELS`).
        var busy: [Double] = [0.25, 0.5, 1, 2]
    }

    static let hello = Data("PUMUX 2\n".utf8)
    /// What the daemon may send on a new channel, and the most any channel's window grows to: twice
    /// as much each time the daemon runs out while the reader keeps up.
    static let firstWindow = 8 * 1024
    static let maxWindow = 8 * 1024 * 1024
    /// A window grows past this only while less than half of the budget is used, so that large
    /// windows never keep small ones small.
    private static let modestWindow = 256 * 1024
    /// A reader keeps up when it has read everything within this long of the daemon running out.
    private static let keepsUp: Duration = .milliseconds(100)
    /// A channel that sent no more than a frame in this long goes ahead of the busy ones.
    private static let quiet: Duration = .milliseconds(100)
    /// How much is written at once.
    private static let writeBatch = 64 * 1024

    private struct Write {
        var data: Data
        let done: CheckedContinuation<Void, Error>
    }

    private final class Channel {
        var opening: CheckedContinuation<Void, Error>?
        /// Bytes the daemon may still take, and what waits for them.
        var credit = 0
        var writes: [Write] = []
        /// `blocked` was said since credit last came.
        var blocked = false
        /// In `quiet` or `turn`.
        var queued = false
        /// Bytes sent since the channel was last quiet, and when last.
        var burst = 0
        var sent = ContinuousClock.now
        /// What the daemon may still send, what was read and not yet granted back, and those with
        /// the unread bytes: the window, which is what the budget is charged.
        var window = DeviceMux.firstWindow
        var allowance = DeviceMux.firstWindow
        var owed = 0
        /// Bytes read since the window last grew.
        var read = 0
        /// When the daemon last ran out of credit.
        var starved: ContinuousClock.Instant?
        /// Credit asked back and not yet returned.
        var reclaiming: Int?
        var used = ContinuousClock.now
        var inbox: [Data] = []
        var reading: CheckedContinuation<Data, Error>?
        var ended = false
    }

    private let bytes: any MeshByteStream
    private let timing: Timing
    private let budget: MuxBudget
    private let lock = NSLock()
    private var channels: [UInt32: Channel] = [:]
    private var lastID: UInt32 = 0
    /// Frames that carry no channel bytes, written ahead of data so bulk output can't hold a pong.
    private var control: [MuxFrame] = []
    /// Channels with data to write, in turn: a frame from each, the quiet ones first.
    private var quiet: [UInt32] = []
    private var turn: [UInt32] = []
    private var writer: CheckedContinuation<Void, Never>?
    private var ending: Error?
    private var pings: [(id: UInt64, sent: ContinuousClock.Instant)] = []
    private var tasks: [Task<Void, Never>] = []
    private var ends: [@Sendable (Error) -> Void] = []

    /// The handshake on `bytes` (past TLS and the `device_proof` line), then the open session: the
    /// daemon writes `PUMUX 2`, the client checks it and answers the same.
    static func start(_ bytes: any MeshByteStream, timing: Timing = Timing(), budget: MuxBudget = .app) async throws -> DeviceMux {
        var head = Data()
        while head.firstIndex(of: 0x0A) == nil {
            guard head.count <= 64 else { throw MuxError.notMux(String(decoding: head.prefix(64), as: UTF8.self)) }
            guard let chunk = try await bytes.receive() else { throw DaemonClientError.eof }
            head.append(chunk)
        }
        guard head.starts(with: hello) else { throw MuxError.notMux(String(decoding: head.prefix(64), as: UTF8.self)) }
        try await bytes.send(hello)
        let mux = DeviceMux(bytes: bytes, timing: timing, budget: budget)
        mux.run(rest: Data(head.dropFirst(hello.count)))
        return mux
    }

    private init(bytes: any MeshByteStream, timing: Timing, budget: MuxBudget) {
        self.bytes = bytes
        self.timing = timing
        self.budget = budget
    }

    var isOpen: Bool { lock.withLock { ending == nil } }

    /// Calls `handler` once the session ends, at once if it has.
    func onEnd(_ handler: @escaping @Sendable (Error) -> Void) {
        let ended = lock.withLock { () -> Error? in
            if ending == nil { ends.append(handler) }
            return ending
        }
        if let ended { handler(ended) }
    }

    func close() { end(DaemonClientError.eof) }

    // MARK: DaemonTransport

    /// Opens a channel: one daemon connection. A daemon with no channel to spare is asked again
    /// after a wait; nothing was sent on the refused one.
    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        for wait in timing.busy {
            do { return try await openChannel(cancellable: cancellable) } catch DaemonClientError.busy {
                try await Task.sleep(for: .seconds(wait * Double.random(in: 0.5...1)))
            }
        }
        return try await openChannel(cancellable: cancellable)
    }

    /// An `open` under way: its ID once it is asked for, and why it was given up before that.
    private final class Opening: @unchecked Sendable {
        var id: UInt32?
        var refused: Error?
    }

    private func openChannel(cancellable: Bool) async throws -> DeviceMuxStream {
        let opening = Opening()
        let timer = Task { [timing, weak self] in
            try await Task.sleep(for: .seconds(timing.open))
            self?.giveUp(opening, error: DaemonClientError.connectTimeout)
        }
        defer { timer.cancel() }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                let failure = lock.withLock { () -> Error? in
                    if let error = opening.refused ?? ending { return error }
                    guard lastID < .max else { return DaemonClientError.busy }
                    // Numbered and queued in one step: the daemon takes only increasing IDs.
                    lastID += 1
                    opening.id = lastID
                    let channel = Channel()
                    channel.opening = continuation
                    channels[lastID] = channel
                    budget.add(channel.window)
                    control.append(.open(lastID, credit: UInt32(channel.window)))
                    return nil
                }
                if let failure { continuation.resume(throwing: failure) } else { wake() }
            }
        } onCancel: {
            if cancellable { giveUp(opening, error: DaemonClientError.cancelled) }
        }
        guard let id = lock.withLock({ opening.id }) else { throw DaemonClientError.cancelled }
        return DeviceMuxStream(mux: self, id: id)
    }

    private func giveUp(_ opening: Opening, error: Error) {
        let id = lock.withLock { () -> UInt32? in
            opening.refused = error
            return opening.id
        }
        if let id { drop(id, error: error) }
    }

    // MARK: Channels

    fileprivate func send(_ data: Data, on id: UInt32) async throws {
        guard !data.isEmpty else { return }
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            let failure = lock.withLock { () -> Error? in
                guard let channel = channels[id], !channel.ended else { return ending ?? DaemonClientError.eof }
                channel.writes.append(Write(data: data, done: continuation))
                enqueue(id, channel)
                return nil
            }
            if let failure { continuation.resume(throwing: failure) } else { wake() }
        }
    }

    fileprivate func receive(on id: UInt32) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            let result = lock.withLock { () -> Result<Data, Error>? in
                guard let channel = channels[id] else { return .failure(ending ?? DaemonClientError.eof) }
                if !channel.inbox.isEmpty {
                    let chunk = channel.inbox.removeFirst()
                    if channel.ended {
                        if channel.inbox.isEmpty { forget(id) }
                    } else {
                        consumed(chunk.count, on: id, channel)
                    }
                    return .success(chunk)
                }
                if channel.ended {
                    forget(id)
                    return .failure(ending ?? DaemonClientError.eof)
                }
                guard channel.reading == nil else { return .failure(MuxError.refused("Two reads on one channel")) }
                channel.reading = continuation
                return nil
            }
            wake()
            if let result { continuation.resume(with: result) }
        }
    }

    /// `count` bytes were read: widens the window if the daemon had run out, at least half a window
    /// was read since it last grew and nothing is left to read, and grants credit back in halves of the window. Under `lock`.
    private func consumed(_ count: Int, on id: UInt32, _ channel: Channel) {
        channel.owed += count
        channel.read += count
        if channel.inbox.isEmpty, channel.read >= channel.window / 2, let starved = channel.starved {
            channel.starved = nil
            let more = min(channel.window, ceiling - channel.window)
            if more > 0, starved.duration(to: .now) <= Self.keepsUp, budget.grow(more) {
                channel.window += more
                channel.owed += more
                channel.read = 0
            }
        }
        guard channel.owed >= max(channel.window / 2, 1) else { return }
        channel.allowance += channel.owed
        control.append(.window(id, credit: UInt32(channel.owed)))
        channel.owed = 0
    }

    /// The largest window a channel may have now.
    private var ceiling: Int {
        if budget.pressed { return Self.firstWindow }
        return budget.used < budget.limit / 2 ? Self.maxWindow : Self.modestWindow
    }

    /// Shrinks the windows of idle channels to the first one's, and halves every other's while
    /// memory is short.
    private func sweep() {
        lock.withLock {
            let pressed = budget.pressed
            for (id, channel) in channels where !channel.ended && channel.opening == nil {
                let idle = channel.used.duration(to: .now) >= .seconds(timing.idle)
                guard idle || pressed else { continue }
                let target = idle ? Self.firstWindow : max(channel.window / 2, Self.firstWindow)
                let spare = min(channel.owed, max(channel.window - target, 0))
                channel.owed -= spare
                narrow(channel, by: spare)
                let ask = min(max(channel.window - target, 0), channel.allowance)
                guard ask > 0, channel.reclaiming == nil else { continue }
                channel.reclaiming = ask
                control.append(.reclaim(id, credit: UInt32(ask)))
            }
        }
        wake()
    }

    private func narrow(_ channel: Channel, by bytes: Int) {
        channel.window -= bytes
        budget.give(bytes)
    }

    /// Gives the channel a turn if it can send, or says that it can't. Under `lock`.
    private func enqueue(_ id: UInt32, _ channel: Channel) {
        guard !channel.queued, let next = channel.writes.first else { return }
        guard channel.credit > 0 else {
            if !channel.blocked {
                channel.blocked = true
                control.append(.blocked(id))
            }
            return
        }
        channel.queued = true
        if channel.sent.duration(to: .now) > Self.quiet { channel.burst = 0 }
        if channel.burst + min(next.data.count, MuxFrame.maxPayload) <= MuxFrame.maxPayload {
            quiet.append(id)
        } else {
            turn.append(id)
        }
    }

    /// Under `lock`.
    @discardableResult private func forget(_ id: UInt32) -> Channel? {
        guard let channel = channels.removeValue(forKey: id) else { return nil }
        budget.give(channel.window)
        return channel
    }

    /// Closes a channel from this side: its pending work fails with `error`, unread bytes go.
    fileprivate func drop(_ id: UInt32, error: Error = DaemonClientError.eof) {
        let pending = lock.withLock { () -> (() -> Void)? in
            guard let channel = forget(id) else { return nil }
            if !channel.ended, ending == nil { control.append(.close(id)) }
            return Self.fail(channel, error)
        }
        pending?()
        wake()
    }

    /// Everything waiting on `channel`, to fail once the lock is released.
    private static func fail(_ channel: Channel, _ error: Error) -> () -> Void {
        let (opening, reading, writes) = (channel.opening, channel.reading, channel.writes)
        channel.opening = nil
        channel.reading = nil
        channel.writes = []
        return {
            opening?.resume(throwing: error)
            reading?.resume(throwing: error)
            for write in writes { write.done.resume(throwing: error) }
        }
    }

    // MARK: The tasks

    private func run(rest: Data) {
        let started = [
            Task { [self] in await write() },
            Task { [self] in await read(rest: rest) },
            Task { [self] in await ping() },
        ]
        let over = lock.withLock { () -> Bool in
            tasks = started
            return ending != nil
        }
        if over { for task in started { task.cancel() } }
    }

    private func wake() {
        let waiting = lock.withLock { () -> CheckedContinuation<Void, Never>? in
            defer { writer = nil }
            return writer
        }
        waiting?.resume()
    }

    /// The next bytes to write, and the sends they finish.
    private func next() -> (data: Data, done: [CheckedContinuation<Void, Error>])? {
        lock.withLock {
            var out = Data(), done: [CheckedContinuation<Void, Error>] = []
            while out.count < Self.writeBatch {
                if !control.isEmpty {
                    for frame in control { out.append(frame.encoded) }
                    control.removeAll(keepingCapacity: true)
                    continue
                }
                guard let id = !quiet.isEmpty ? quiet.removeFirst() : turn.isEmpty ? nil : turn.removeFirst() else { break }
                guard let channel = channels[id] else { continue }
                channel.queued = false
                guard channel.credit > 0, !channel.writes.isEmpty else { continue }
                // A slice, so that a long write is never copied whole.
                let left = channel.writes[0].data
                let count = min(left.count, channel.credit, MuxFrame.maxPayload)
                out.append(MuxFrame.data(id, Data(left.prefix(count))).encoded)
                channel.writes[0].data = left.dropFirst(count)
                channel.credit -= count
                channel.burst += count
                (channel.sent, channel.used) = (.now, .now)
                if channel.writes[0].data.isEmpty { done.append(channel.writes.removeFirst().done) }
                enqueue(id, channel)
            }
            return out.isEmpty ? nil : (out, done)
        }
    }

    private func write() async {
        while isOpen {
            guard let (data, done) = next() else {
                await withCheckedContinuation { continuation in
                    let idle = lock.withLock { () -> Bool in
                        guard control.isEmpty, quiet.isEmpty, turn.isEmpty, ending == nil else { return false }
                        writer = continuation
                        return true
                    }
                    if !idle { continuation.resume() }
                }
                continue
            }
            do {
                try await bytes.send(data)
                for sent in done { sent.resume() }
            } catch {
                for sent in done { sent.resume(throwing: error) }
                end(error)
            }
        }
    }

    private func read(rest: Data) async {
        var reader = MuxFrameReader()
        var chunk: Data? = rest
        do {
            while let received = chunk {
                for frame in try reader.feed(received) { try handle(frame) }
                guard isOpen else { return }
                chunk = try await bytes.receive()
            }
            end(DaemonClientError.eof)
        } catch {
            end(error)
        }
    }

    private func handle(_ frame: MuxFrame) throws {
        let resume = try lock.withLock { () throws -> (() -> Void)? in
            /// The channel, nil when it already closed; an ID never opened breaks the protocol.
            func channel(_ id: UInt32) throws -> Channel? {
                guard id <= lastID else { throw MuxError.badFrame("channel \(id) was never opened") }
                return channels[id].flatMap { $0.ended ? nil : $0 }
            }
            switch frame {
            case .open:
                throw MuxError.badFrame("open from the daemon")
            case let .openOK(id, credit):
                guard let channel = try channel(id) else { return nil }
                guard let opening = channel.opening else { throw MuxError.badFrame("channel \(id) opened twice") }
                channel.opening = nil
                channel.credit = Int(credit)
                return { opening.resume() }
            case let .openFail(id, reason, message):
                guard let channel = try channel(id) else { return nil }
                guard channel.opening != nil else { throw MuxError.badFrame("channel \(id) refused once open") }
                forget(id)
                let error: Error =
                    switch reason {
                    case MuxFrame.reasonNoDaemon: DaemonClientError.notRunning
                    case MuxFrame.reasonTooManyChannels: DaemonClientError.busy
                    default: MuxError.refused(message)
                    }
                return Self.fail(channel, error)
            case let .data(id, data):
                guard let channel = try channel(id) else { return nil }
                guard channel.opening == nil, data.count <= channel.allowance else {
                    throw MuxError.badFrame("channel \(id) sent past its window")
                }
                channel.allowance -= data.count
                channel.used = .now
                guard let reading = channel.reading else {
                    channel.inbox.append(data)
                    return nil
                }
                channel.reading = nil
                consumed(data.count, on: id, channel)
                return { reading.resume(returning: data) }
            case let .eof(id), let .close(id):
                guard let channel = try channel(id) else { return nil }
                // The daemon ends a connection whole: after its `eof` there is only its `close`.
                channel.ended = true
                control.append(.close(id))
                if channel.inbox.isEmpty, channel.reading != nil || channel.opening != nil { forget(id) }
                return Self.fail(channel, DaemonClientError.eof)
            case let .window(id, credit):
                guard let channel = try channel(id) else { return nil }
                channel.credit += Int(credit)
                channel.blocked = false
                enqueue(id, channel)
                return nil
            case let .blocked(id):
                guard let channel = try channel(id) else { return nil }
                channel.starved = .now
                if channel.inbox.isEmpty { consumed(0, on: id, channel) }
                return nil
            case let .reclaim(id, credit):
                guard let channel = try channel(id) else { return nil }
                let back = min(channel.credit, Int(credit))
                channel.credit -= back
                control.append(.returned(id, credit: UInt32(back)))
                return nil
            case let .returned(id, credit):
                guard let channel = try channel(id) else { return nil }
                guard let asked = channel.reclaiming, credit <= asked, credit <= channel.allowance else {
                    throw MuxError.badFrame("credit returned on channel \(id) unasked")
                }
                channel.reclaiming = nil
                channel.allowance -= Int(credit)
                narrow(channel, by: Int(credit))
                return nil
            case let .ping(data):
                control.append(.pong(data))
                return nil
            case let .pong(data):
                let answered = data.reduce(UInt64(0)) { $0 << 8 | UInt64($1) }
                pings.removeAll { $0.id <= answered }
                return nil
            }
        }
        resume?()
        wake()
    }

    /// Whether two pings in a row have each waited too long.
    private var expired: Bool {
        lock.withLock { pings.count { $0.sent.duration(to: .now) >= .seconds(timing.pong) } >= 2 }
    }

    private func ping() async {
        var id: UInt64 = 0
        while isOpen {
            do { try await Task.sleep(for: .seconds(timing.ping)) } catch { return }
            id += 1
            let sent = id
            if expired {
                // After a stall the pongs may already be here, unread: the reader gets a turn first.
                try? await Task.sleep(for: .milliseconds(250))
                if expired { return end(MuxError.unresponsive) }
            }
            lock.withLock {
                pings.append((sent, .now))
                control.append(.ping(withUnsafeBytes(of: sent.bigEndian) { Data($0) }))
            }
            sweep()
        }
    }

    /// Ends the session once: bytes already read stay readable, everything pending fails.
    private func end(_ error: Error) {
        let work = lock.withLock { () -> (pending: [() -> Void], ends: [@Sendable (Error) -> Void], tasks: [Task<Void, Never>])? in
            guard ending == nil else { return nil }
            ending = error
            var pending: [() -> Void] = []
            for (id, channel) in channels {
                channel.ended = true
                pending.append(Self.fail(channel, error))
                if channel.inbox.isEmpty { forget(id) }
            }
            control = []
            quiet = []
            turn = []
            defer { ends = []; tasks = [] }
            return (pending, ends, tasks)
        }
        guard let work else { return }
        wake()
        bytes.cancel()
        for task in work.tasks { task.cancel() }
        for resume in work.pending { resume() }
        for handler in work.ends { handler(error) }
    }
}

/// One channel of a `DeviceMux`: one daemon connection.
nonisolated final class DeviceMuxStream: DaemonByteStream, @unchecked Sendable {
    private let mux: DeviceMux
    private let id: UInt32

    fileprivate init(mux: DeviceMux, id: UInt32) {
        self.mux = mux
        self.id = id
    }

    deinit { mux.drop(id) }

    func send(_ data: Data) async throws { try await mux.send(data, on: id) }
    func receive() async throws -> Data { try await mux.receive(on: id) }
    func close() { mux.drop(id) }
}

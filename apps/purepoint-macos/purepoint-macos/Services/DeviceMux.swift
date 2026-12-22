import Foundation

// The client side of the multiplexed relay (MACH-013, docs/product/machines.md; Rust:
// `pu_transport::mux`), which a `pu-device/2` session carries: any number of daemon connections as
// channels of one byte stream. `DeviceMux` is a `DaemonTransport`, so a `DaemonClient` over it opens
// a channel where one over a Unix socket opens a connection. The iPhone and the iPad compile this.

// MARK: - Frames

/// One frame: a 4-byte big-endian length of what follows, a type byte, a 4-byte big-endian channel
/// ID and a payload. Decoding is as strict as the daemon's: anything else is a protocol error.
nonisolated enum MuxFrame: Equatable, Sendable {
    case open(UInt32)
    case openOK(UInt32)
    case openFail(UInt32, reason: UInt8, message: String)
    case data(UInt32, Data)
    case eof(UInt32)
    case close(UInt32)
    case window(UInt32, credit: UInt32)
    case ping(Data)
    case pong(Data)

    static let maxPayload = 64 * 1024
    /// Type and channel ID.
    static let headBytes = 5
    static let reasonNoDaemon: UInt8 = 1
    static let reasonTooManyChannels: UInt8 = 2

    var encoded: Data {
        let (kind, id, payload): (UInt8, UInt32, Data) =
            switch self {
            case let .open(id): (1, id, Data())
            case let .openOK(id): (2, id, Data())
            case let .openFail(id, reason, message): (3, id, Data([reason]) + Data(message.utf8))
            case let .data(id, bytes): (4, id, bytes)
            case let .eof(id): (5, id, Data())
            case let .close(id): (6, id, Data())
            case let .window(id, credit): (7, id, Self.bytes(credit))
            case let .ping(bytes): (8, 0, bytes)
            case let .pong(bytes): (9, 0, bytes)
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
        case 1, 2, 5, 6:
            try check(id != 0 && payload.isEmpty)
            return kind == 1 ? .open(id) : kind == 2 ? .openOK(id) : kind == 5 ? .eof(id) : .close(id)
        case 3:
            try check(id != 0 && !payload.isEmpty)
            return .openFail(id, reason: payload[0], message: String(decoding: payload.dropFirst(), as: UTF8.self))
        case 4:
            try check(id != 0 && !payload.isEmpty)
            return .data(id, payload)
        case 7:
            try check(id != 0 && payload.count == 4)
            return .window(id, credit: integer(payload))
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
    /// The daemon's first line wasn't `PUMUX 1`.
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
        var open: Double = DaemonClient.connectTimeout
        /// Waits between tries while the daemon has no channel to spare (`TOO_MANY_CHANNELS`).
        var busy: [Double] = [0.25, 0.5, 1, 2]
    }

    static let hello = Data("PUMUX 1\n".utf8)
    /// What each side may send on a channel before the other grants more.
    static let window = 256 * 1024
    /// Read bytes are granted back once this many are owed.
    private static let grantAt = 64 * 1024

    private struct Write {
        var data: Data
        let done: CheckedContinuation<Void, Error>
    }

    private final class Channel {
        var opening: CheckedContinuation<Void, Error>?
        /// Bytes the daemon may still take, and what waits for them.
        var credit = DeviceMux.window
        var writes: [Write] = []
        /// Bytes the daemon may still send, and those read since the last grant.
        var allowance = DeviceMux.window
        var owed = 0
        var inbox: [Data] = []
        var reading: CheckedContinuation<Data, Error>?
        var ended = false
    }

    private let bytes: any MeshByteStream
    private let timing: Timing
    private let lock = NSLock()
    private var channels: [UInt32: Channel] = [:]
    private var lastID: UInt32 = 0
    /// Frames that carry no channel bytes, written ahead of data so bulk output can't hold a pong.
    private var control: [MuxFrame] = []
    /// Channels with data to write, in turn: a frame from each.
    private var turn: [UInt32] = []
    private var writer: CheckedContinuation<Void, Never>?
    private var ending: Error?
    private var pings: [(id: UInt64, sent: ContinuousClock.Instant)] = []
    private var tasks: [Task<Void, Never>] = []
    private var ends: [@Sendable (Error) -> Void] = []

    /// The handshake on `bytes` (past TLS and the `device_proof` line), then the open session: the
    /// daemon writes `PUMUX 1`, the client checks it and answers the same.
    static func start(_ bytes: any MeshByteStream, timing: Timing = Timing()) async throws -> DeviceMux {
        var head = Data()
        while head.firstIndex(of: 0x0A) == nil {
            guard head.count <= 64 else { throw MuxError.notMux(String(decoding: head.prefix(64), as: UTF8.self)) }
            guard let chunk = try await bytes.receive() else { throw DaemonClientError.eof }
            head.append(chunk)
        }
        guard head.starts(with: hello) else { throw MuxError.notMux(String(decoding: head.prefix(64), as: UTF8.self)) }
        try await bytes.send(hello)
        let mux = DeviceMux(bytes: bytes, timing: timing)
        mux.run(rest: Data(head.dropFirst(hello.count)))
        return mux
    }

    private init(bytes: any MeshByteStream, timing: Timing) {
        self.bytes = bytes
        self.timing = timing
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
                    control.append(.open(lastID))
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
                if channel.credit > 0, !turn.contains(id) { turn.append(id) }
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
                        if channel.inbox.isEmpty { channels[id] = nil }
                    } else {
                        grant(chunk.count, on: id, channel)
                    }
                    return .success(chunk)
                }
                if channel.ended {
                    channels[id] = nil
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

    /// Owes the daemon `count` more bytes, granting them in batches. Under `lock`.
    private func grant(_ count: Int, on id: UInt32, _ channel: Channel) {
        channel.owed += count
        guard channel.owed >= Self.grantAt else { return }
        channel.allowance += channel.owed
        control.append(.window(id, credit: UInt32(channel.owed)))
        channel.owed = 0
    }

    /// Closes a channel from this side: its pending work fails with `error`, unread bytes go.
    fileprivate func drop(_ id: UInt32, error: Error = DaemonClientError.eof) {
        let pending = lock.withLock { () -> (() -> Void)? in
            guard let channel = channels.removeValue(forKey: id) else { return nil }
            turn.removeAll { $0 == id }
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

    /// The next bytes to write, and the send they finish.
    private func next() -> (Data, CheckedContinuation<Void, Error>?)? {
        lock.withLock {
            if !control.isEmpty { return (control.removeFirst().encoded, nil) }
            while !turn.isEmpty {
                let id = turn.removeFirst()
                guard let channel = channels[id], channel.credit > 0, !channel.writes.isEmpty else { continue }
                let count = min(channel.writes[0].data.count, channel.credit, MuxFrame.maxPayload)
                let piece = Data(channel.writes[0].data.prefix(count))
                channel.writes[0].data = Data(channel.writes[0].data.dropFirst(count))
                channel.credit -= count
                let done = channel.writes[0].data.isEmpty ? channel.writes.removeFirst().done : nil
                if !channel.writes.isEmpty, channel.credit > 0 { turn.append(id) }
                return (MuxFrame.data(id, piece).encoded, done)
            }
            return nil
        }
    }

    private func write() async {
        while isOpen {
            guard let (data, done) = next() else {
                await withCheckedContinuation { continuation in
                    let idle = lock.withLock { () -> Bool in
                        guard control.isEmpty, turn.isEmpty, ending == nil else { return false }
                        writer = continuation
                        return true
                    }
                    if !idle { continuation.resume() }
                }
                continue
            }
            do {
                try await bytes.send(data)
                done?.resume()
            } catch {
                done?.resume(throwing: error)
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
            case let .openOK(id):
                guard let channel = try channel(id) else { return nil }
                guard let opening = channel.opening else { throw MuxError.badFrame("channel \(id) opened twice") }
                channel.opening = nil
                return { opening.resume() }
            case let .openFail(id, reason, message):
                guard let channel = try channel(id) else { return nil }
                guard channel.opening != nil else { throw MuxError.badFrame("channel \(id) refused once open") }
                channels[id] = nil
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
                guard let reading = channel.reading else {
                    channel.inbox.append(data)
                    return nil
                }
                channel.reading = nil
                grant(data.count, on: id, channel)
                return { reading.resume(returning: data) }
            case let .eof(id), let .close(id):
                guard let channel = try channel(id) else { return nil }
                // The daemon ends a connection whole: after its `eof` there is only its `close`.
                channel.ended = true
                turn.removeAll { $0 == id }
                control.append(.close(id))
                if channel.inbox.isEmpty, channel.reading != nil || channel.opening != nil { channels[id] = nil }
                return Self.fail(channel, DaemonClientError.eof)
            case let .window(id, credit):
                guard let channel = try channel(id) else { return nil }
                channel.credit += Int(credit)
                if !channel.writes.isEmpty, !turn.contains(id) { turn.append(id) }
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
            wake()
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
                if channel.inbox.isEmpty { channels[id] = nil }
            }
            control = []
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

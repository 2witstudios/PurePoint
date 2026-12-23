import Foundation
@testable import PurePoint

/// The device's end of a connection in memory; a test plays the other.
nonisolated final class MemoryPipe: MeshByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var inbox: [Data] = []
    private var waiting: CheckedContinuation<Data?, Error>?
    private var ended = false
    private var stopped = false
    private var written = Data()
    /// Called with what the device sends, on its sending task.
    var onSend: (@Sendable (Data) -> Void)?
    /// How long each send takes, as a slow connection's do.
    var sendDelay: Duration?

    var cancelled: Bool { lock.withLock { stopped } }
    var sent: Data { lock.withLock { written } }

    func push(_ data: Data) {
        lock.lock()
        guard let waiting else { inbox.append(data); lock.unlock(); return }
        self.waiting = nil
        lock.unlock()
        waiting.resume(returning: data)
    }

    /// The other side hangs up.
    func finish() {
        lock.lock()
        ended = true
        let waiting = waiting
        self.waiting = nil
        lock.unlock()
        waiting?.resume(returning: nil)
    }

    func send(_ data: Data) async throws {
        if let sendDelay { try await Task.sleep(for: sendDelay) }
        try lock.withLock {
            if stopped { throw POSIXError(.ECANCELED) }
            written.append(data)
        }
        onSend?(data)
    }

    func receive() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            let ready = lock.withLock { () -> Result<Data?, Error>? in
                if stopped { return .failure(POSIXError(.ECANCELED)) }
                if !inbox.isEmpty { return .success(inbox.removeFirst()) }
                if ended { return .success(nil) }
                waiting = continuation
                return nil
            }
            if let ready { continuation.resume(with: ready) }
        }
    }

    func cancel() {
        lock.lock()
        stopped = true
        let waiting = waiting
        self.waiting = nil
        lock.unlock()
        waiting?.resume(throwing: POSIXError(.ECANCELED))
    }
}

/// The daemon's side of a `pu-device/3` session past its proof (MACH-013): it takes every channel
/// and gives each request line on one to `answer`.
nonisolated final class MuxDaemon: @unchecked Sendable {
    typealias Frame = [String: Any]
    struct Channel: Sendable {
        let id: UInt32
        fileprivate let daemon: MuxDaemon

        func reply(_ frame: Frame) {
            guard var line = try? JSONSerialization.data(withJSONObject: frame, options: [.sortedKeys]) else { return }
            line.append(0x0A)
            daemon.write(line, on: id)
        }
        /// Ends the connection, as the daemon does after its last answer.
        func finish() {
            daemon.finish(id)
        }
    }

    private let lock = NSLock()
    private let out: @Sendable (Data) -> Void
    private let answer: @Sendable (Frame, Channel) -> Void
    private var reader = MuxFrameReader()
    private var greeting = Data()
    private var greeted = false
    private var lines: [UInt32: Data] = [:]
    /// Each open channel's first request.
    private var kinds: [UInt32: String] = [:]
    private var received: [Frame] = []
    /// What the device may still be sent on each channel, and what waits for more.
    private var credits: [UInt32: Int] = [:]
    private var waiting: [UInt32: Data] = [:]
    private var ending: Set<UInt32> = []

    init(out: @escaping @Sendable (Data) -> Void, answer: @escaping @Sendable (Frame, Channel) -> Void) {
        self.out = out
        self.answer = answer
    }

    var requests: [Frame] { lock.withLock { received } }
    /// The channels open now.
    var channels: [Channel] { lock.withLock { lines.keys.sorted() }.map { Channel(id: $0, daemon: self) } }
    /// Those whose request was of `kind`.
    func channels(_ kind: String) -> [Channel] { channels.filter { channel in lock.withLock { kinds[channel.id] == kind } } }

    /// Speaks first, as the daemon does.
    func start() { out(DeviceMux.hello) }

    /// What the device sent. Anything but the mux's greeting first gets no answer.
    func feed(_ bytes: Data) {
        var bytes = bytes
        if !greeted {
            greeting.append(bytes)
            guard greeting.starts(with: DeviceMux.hello) else { return }
            greeted = true
            bytes = Data(greeting.dropFirst(DeviceMux.hello.count))
        }
        for frame in (try? reader.feed(bytes)) ?? [] { take(frame) }
    }

    private func take(_ frame: MuxFrame) {
        switch frame {
        case let .open(id, credit):
            lock.withLock {
                lines[id] = Data()
                credits[id] = Int(credit)
            }
            write(.openOK(id, credit: UInt32(DeviceMux.firstWindow)))
        case let .window(id, credit):
            lock.withLock { credits[id]? += Int(credit) }
            drain(id)
        case let .reclaim(id, credit):
            let back = lock.withLock { () -> Int in
                let back = min(credits[id] ?? 0, Int(credit))
                credits[id]? -= back
                return back
            }
            write(.returned(id, credit: UInt32(back)))
        case let .data(id, data):
            write(.window(id, credit: UInt32(data.count)))
            let whole = lock.withLock { () -> [Data] in
                guard var buffer = lines[id] else { return [] }
                buffer.append(data)
                var whole: [Data] = []
                while let end = buffer.firstIndex(of: 0x0A) {
                    whole.append(Data(buffer[..<end]))
                    buffer = Data(buffer[buffer.index(after: end)...])
                }
                lines[id] = buffer
                return whole
            }
            for line in whole {
                guard let request = (try? JSONSerialization.jsonObject(with: line)) as? Frame else { continue }
                lock.withLock {
                    received.append(request)
                    if kinds[id] == nil { kinds[id] = request["type"] as? String }
                }
                answer(request, Channel(id: id, daemon: self))
            }
        case let .close(id): lock.withLock { (lines[id], credits[id], waiting[id]) = (nil, nil, nil) }
        case let .ping(data): write(.pong(data))
        default: break
        }
    }

    fileprivate func write(_ line: Data, on id: UInt32) {
        lock.withLock { waiting[id, default: Data()].append(line) }
        drain(id)
    }
    fileprivate func finish(_ id: UInt32) {
        _ = lock.withLock { ending.insert(id) }
        drain(id)
    }
    /// Sends what the device has granted, in order, and says so when it wants more.
    private func drain(_ id: UInt32) {
        lock.withLock {
            while let rest = waiting[id], !rest.isEmpty, let credit = credits[id], credit > 0 {
                let piece = Data(rest.prefix(min(credit, MuxFrame.maxPayload)))
                credits[id] = credit - piece.count
                waiting[id] = Data(rest.dropFirst(piece.count))
                write(.data(id, piece))
            }
            if waiting[id]?.isEmpty == false {
                if credits[id] == 0 { write(.blocked(id)) }
            } else if ending.remove(id) != nil {
                write(.eof(id))
                write(.close(id))
            }
        }
    }
    fileprivate func write(_ frame: MuxFrame) { out(frame.encoded) }

    /// Ends the session as the daemon does: the reason on every open channel, then the hang-up.
    func end(code: String, _ message: String = "", over pipe: MemoryPipe) {
        for channel in channels { channel.reply(["type": "error", "code": code, "message": message]) }
        pipe.finish()
    }

    /// A machine at the other end of `pipe`: `hello` answers `DeviceHello`, `grants` every grants
    /// request (one that subscribes stays open), `answer` the rest.
    static func machine(
        on pipe: MemoryPipe, hello: Frame, grants: Frame = MuxDaemon.control,
        answer: @escaping @Sendable (Frame, Channel) -> Void = { _, channel in
            channel.reply(["type": "error", "code": "PARSE_ERROR", "message": "Unsupported"])
        }
    ) -> MuxDaemon {
        let fixed = Fixed(hello: hello, grants: grants)
        let daemon = MuxDaemon(out: { [weak pipe] in pipe?.push($0) }) { request, channel in
            switch request["type"] as? String {
            case "device_hello": channel.reply(fixed.hello)
            case "device_grants": channel.reply(fixed.grants)
            default: answer(request, channel)
            }
        }
        pipe.onSend = { daemon.feed($0) }
        daemon.start()
        return daemon
    }

    private struct Fixed: @unchecked Sendable { let hello: Frame, grants: Frame }

    static func hello(machine: String, member: String, mesh: String, adminEpoch: Any = 1, policyVersion: Int = 7) -> Frame {
        ["type": "device_hello", "protocol_version": DaemonProtocol.version, "member_id": member, "mesh_id": mesh, "machine": machine,
         "admin_epoch": adminEpoch, "policy_version": policyVersion]
    }
    static let control: Frame = [
        "type": "device_grants", "terminals": "control", "machine_terminals": "control", "workspace_management": true,
        "machine_home": false, "push": false,
    ]
}

import XCTest
@testable import PurePoint

// The device's side of the multiplexed session (MACH-013) against frames written by hand, and the
// frames themselves against the ones the Rust side reads and writes.

final class MuxFrameTests: XCTestCase {
    /// Every kind of frame, in the shared file's order.
    private static let frames: [MuxFrame] = [
        .open(1), .openOK(2), .openFail(3, reason: 1, message: "no daemon at /x — é"), .data(.max, Data(repeating: 7, count: 8)),
        .data(4, Data([0])), .eof(5), .close(6), .window(7, credit: 256 * 1024), .ping(Data(1...8)), .pong(Data(repeating: 9, count: 8)),
    ]

    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("docs/reference/fixtures/mux/frames.txt")

    private func bytes(_ hex: Substring) -> Data {
        var out = Data(), at = hex.startIndex
        while at < hex.endIndex {
            let next = hex.index(at, offsetBy: 2)
            out.append(UInt8(hex[at..<next], radix: 16)!)
            at = next
        }
        return out
    }

    func testGivenTheFramesTheRustSideReadsShouldDecodeAndEncodeThemAlike() throws {
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared frames are only readable from the source tree")
        var decoded: [MuxFrame] = []
        var refused = 0
        for line in try String(contentsOf: Self.fixtureURL, encoding: .utf8).split(whereSeparator: \.isNewline) where !line.hasPrefix("#") {
            let parts = line.split(separator: " ", maxSplits: 3)
            let sample = bytes(parts[1])
            var reader = MuxFrameReader()
            if parts[0] == "bad" {
                refused += 1
                XCTAssertThrowsError(try reader.feed(sample), String(line))
                continue
            }
            let frames = try reader.feed(sample)
            XCTAssertEqual(frames.count, 1, String(line))
            decoded += frames
            XCTAssertEqual(frames.first?.encoded, sample, String(line))
        }
        XCTAssertEqual(decoded, Self.frames)
        XCTAssertGreaterThan(refused, 0)
    }

    func testGivenFramesSplitAnywhereTheReaderShouldFindThemAll() throws {
        let frames = Self.frames + [.data(1, Data(repeating: 1, count: MuxFrame.maxPayload))]
        let stream = frames.map(\.encoded).reduce(Data(), +)
        var whole = MuxFrameReader()
        XCTAssertEqual(try whole.feed(stream), frames)
        for size in [1, 3, 1000] {
            var reader = MuxFrameReader(), read: [MuxFrame] = []
            for start in stride(from: 0, to: stream.count, by: size) {
                read += try reader.feed(stream[start..<min(start + size, stream.count)])
            }
            XCTAssertEqual(read, frames, "\(size) bytes at a time")
        }
    }

    func testGivenALengthPastTheLimitTheReaderShouldFailBeforeTheBody() {
        var reader = MuxFrameReader()
        XCTAssertThrowsError(try reader.feed(Data([0xFF, 0xFF, 0xFF, 0xFF])))
        var short = MuxFrameReader()
        XCTAssertThrowsError(try short.feed(Data([0, 0, 0, 4])))
    }
}

final class DeviceMuxTests: XCTestCase {
    private nonisolated struct TimedOut: Error {}

    /// The daemon's side, by hand: the frames the device wrote, and frames pushed at it.
    private nonisolated final class Peer: @unchecked Sendable {
        let pipe = MemoryPipe()
        private let lock = NSLock()
        private var reader = MuxFrameReader()
        private var greeted = false
        private var read: [MuxFrame] = []

        init(greeting: Data = DeviceMux.hello) {
            pipe.onSend = { [weak self] in self?.take($0) }
            pipe.push(greeting)
        }
        private func take(_ data: Data) {
            lock.withLock {
                guard greeted else { greeted = data == DeviceMux.hello; return }
                read += (try? reader.feed(data)) ?? []
            }
        }
        var frames: [MuxFrame] { lock.withLock { read } }
        /// Frames other than the keep-alives.
        var calls: [MuxFrame] { frames.filter { if case .ping = $0 { false } else { true } } }
        func push(_ frames: MuxFrame...) { pipe.push(frames.map(\.encoded).reduce(Data(), +)) }
        func bytes(on id: UInt32) -> Data {
            frames.reduce(Data()) { if case .data(id, let data) = $1 { $0 + data } else { $0 } }
        }
    }

    private func start(_ peer: Peer, timing: DeviceMux.Timing = .init()) async throws -> DeviceMux {
        let mux = try await DeviceMux.start(peer.pipe, timing: timing)
        addTeardownBlock { mux.close() }
        return mux
    }

    private func until(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            guard ContinuousClock.now < deadline else { XCTFail("Waited for \(what)"); throw TimedOut() }
            try await Task.sleep(for: .milliseconds(2))
        }
    }

    /// A channel the peer took.
    private func open(_ mux: DeviceMux, _ peer: Peer, id: UInt32 = 1) async throws -> any DaemonByteStream {
        async let stream = mux.openStream(cancellable: true)
        try await until("open \(id)") { peer.frames.contains(.open(id)) }
        peer.push(.openOK(id))
        return try await stream
    }

    private func fails<T: Sendable>(_ expected: String, _ body: () async throws -> T) async {
        do {
            _ = try await body()
            XCTFail("expected \(expected)")
        } catch {
            XCTAssertEqual(String(describing: error), expected)
        }
    }

    // MARK: The start

    func testGivenTheDaemonsGreetingInPiecesTheDeviceShouldAnswerItOnce() async throws {
        let peer = Peer(greeting: Data("PUM".utf8))
        async let started = DeviceMux.start(peer.pipe)
        peer.pipe.push(Data("UX 1\n".utf8))
        let mux = try await started
        defer { mux.close() }
        XCTAssertEqual(peer.pipe.sent.prefix(8), DeviceMux.hello)
        XCTAssertTrue(mux.isOpen)
    }

    func testGivenAnotherGreetingTheDeviceShouldSendNothing() async throws {
        for greeting in ["PUMUX 2\n", "HTTP/1.1 400 Bad Request\r\n", String(repeating: "x", count: 100)] {
            let peer = Peer(greeting: Data(greeting.utf8))
            do {
                _ = try await DeviceMux.start(peer.pipe)
                XCTFail(greeting)
            } catch MuxError.notMux {}
            XCTAssertTrue(peer.pipe.sent.isEmpty)
        }
        let gone = Peer(greeting: Data())
        gone.pipe.finish()
        await fails("eof") { try await DeviceMux.start(gone.pipe) }
    }

    // MARK: Channels

    func testGivenTwoChannelsEachShouldCarryItsOwnBytes() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let first = try await open(mux, peer), second = try await open(mux, peer, id: 2)
        try await second.send(Data("b".utf8))
        try await first.send(Data("a".utf8))
        try await until("both") { peer.calls.count == 4 }
        XCTAssertEqual(peer.calls, [.open(1), .open(2), .data(2, Data("b".utf8)), .data(1, Data("a".utf8))])
        peer.push(.data(2, Data("for b".utf8)), .data(1, Data("for a".utf8)))
        let a = try await first.receive(), b = try await second.receive()
        XCTAssertEqual(a, Data("for a".utf8))
        XCTAssertEqual(b, Data("for b".utf8))
    }

    func testGivenTheDaemonEndsAConnectionWhatItSentShouldStillBeRead() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let stream = try await open(mux, peer)
        peer.push(.data(1, Data("last words".utf8)), .eof(1), .close(1))
        try await until("the close") { peer.frames.contains(.close(1)) }
        let last = try await stream.receive()
        XCTAssertEqual(last, Data("last words".utf8))
        await fails("eof") { try await stream.receive() }
        await fails("eof") { try await stream.send(Data([1])) }
        XCTAssertTrue(mux.isOpen, "a connection's end isn't the session's")
        XCTAssertEqual(peer.frames.filter { $0 == .close(1) }.count, 1)
    }

    func testGivenAChannelClosedHereAPendingReadShouldEndAndLateBytesBeIgnored() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let stream = try await open(mux, peer)
        let reading = Task { try await stream.receive() }
        try await Task.sleep(for: .milliseconds(20))
        stream.close()
        await fails("eof") { try await reading.value }
        try await until("the close") { peer.frames.contains(.close(1)) }
        peer.push(.data(1, Data("late".utf8)), .window(1, credit: 5), .eof(1), .close(1))
        _ = try await open(mux, peer, id: 2)
        XCTAssertTrue(mux.isOpen)
    }

    func testGivenAStreamLetGoItsChannelShouldClose() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        do { _ = try await open(mux, peer) }
        try await until("the close") { peer.frames.contains(.close(1)) }
    }

    func testGivenACancelledOpenItsChannelShouldCloseWhenItComesLate() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let opening = Task { try await mux.openStream(cancellable: true) }
        try await until("the open") { peer.frames.contains(.open(1)) }
        opening.cancel()
        await fails("cancelled") { try await opening.value }
        try await until("the close") { peer.frames.contains(.close(1)) }
        peer.push(.openOK(1))
        _ = try await open(mux, peer, id: 2)
        XCTAssertTrue(mux.isOpen)
    }

    func testGivenNoAnswerAnOpenShouldTimeOut() async throws {
        let peer = Peer()
        let mux = try await start(peer, timing: .init(open: 0.05))
        await fails("connectTimeout") { try await mux.openStream(cancellable: true) }
        XCTAssertTrue(mux.isOpen)
    }

    // MARK: Refusals

    func testGivenNoChannelToSpareTheDeviceShouldAskAgainAndThenSaySo() async throws {
        let peer = Peer()
        let mux = try await start(peer, timing: .init(busy: [0.01, 0.01]))
        let refused = MuxFrame.reasonTooManyChannels
        async let opened = mux.openStream(cancellable: true)
        try await until("the first try") { peer.frames.contains(.open(1)) }
        peer.push(.openFail(1, reason: refused, message: "32 channels"))
        try await until("the second try") { peer.frames.contains(.open(2)) }
        peer.push(.openOK(2))
        let stream = try await opened
        stream.close()

        async let never = mux.openStream(cancellable: true)
        for id in UInt32(3)...5 {
            try await until("try \(id)") { peer.frames.contains(.open(id)) }
            peer.push(.openFail(id, reason: refused, message: "32 channels"))
        }
        do {
            _ = try await never
            XCTFail("a busy daemon opened a channel")
        } catch DaemonClientError.busy {}
        XCTAssertFalse(peer.frames.contains(.open(6)))
    }

    func testGivenAnotherRefusalTheOpenShouldFailAtOnce() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        async let none = mux.openStream(cancellable: true)
        try await until("the open") { peer.frames.contains(.open(1)) }
        peer.push(.openFail(1, reason: MuxFrame.reasonNoDaemon, message: "no daemon"))
        do { _ = try await none; XCTFail("no daemon") } catch DaemonClientError.notRunning {}
        async let other = mux.openStream(cancellable: true)
        try await until("the open") { peer.frames.contains(.open(2)) }
        peer.push(.openFail(2, reason: 9, message: "not today"))
        do { _ = try await other; XCTFail("refused") } catch { XCTAssertEqual(error as? MuxError, .refused("not today")) }
    }

    // MARK: Flow control

    func testGivenMoreThanAWindowTheDeviceShouldWaitForCredit() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let stream = try await open(mux, peer)
        let bytes = Data((0..<DeviceMux.window + 100_000).map { UInt8($0 % 251) })
        let sending = Task { try await stream.send(bytes) }
        try await until("a window") { peer.bytes(on: 1).count == DeviceMux.window }
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(peer.bytes(on: 1).count, DeviceMux.window, "nothing past the window")
        // Another channel isn't held up by it.
        let other = try await open(mux, peer, id: 2)
        try await other.send(Data([1]))
        peer.push(.window(1, credit: 40_000))
        try await until("the credit") { peer.bytes(on: 1).count == DeviceMux.window + 40_000 }
        peer.push(.window(1, credit: 100_000))
        try await sending.value
        XCTAssertEqual(peer.bytes(on: 1), bytes)
    }

    func testGivenBytesReadTheDeviceShouldGrantThemBackAndNotBefore() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let stream = try await open(mux, peer)
        let chunk = Data(repeating: 1, count: MuxFrame.maxPayload)
        peer.push(.data(1, chunk), .data(1, chunk), .data(1, chunk), .data(1, chunk))
        _ = try await open(mux, peer, id: 2)
        XCTAssertFalse(peer.frames.contains { if case .window = $0 { true } else { false } }, "unread bytes are not granted back")
        _ = try await stream.receive()
        try await until("the grant") { peer.frames.contains(.window(1, credit: 65_536)) }
        // What it granted may be sent, and no more.
        peer.push(.data(1, chunk))
        _ = try await open(mux, peer, id: 3)
        XCTAssertTrue(mux.isOpen)
        peer.push(.data(1, Data([1])))
        try await until("the session to end") { !mux.isOpen }
    }

    // MARK: The end

    func testGivenAPingTheDeviceShouldAnswerItAheadOfItsBulkData() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let stream = try await open(mux, peer)
        peer.pipe.sendDelay = .milliseconds(20)
        let sending = Task { try await stream.send(Data(count: DeviceMux.window)) }
        try await until("some data") { !peer.bytes(on: 1).isEmpty }
        peer.push(.ping(Data(1...8)))
        try await sending.value
        let at = try XCTUnwrap(peer.frames.firstIndex(of: .pong(Data(1...8))))
        XCTAssertLessThan(at, peer.frames.count - 1, "the pong overtook data already waiting")
    }

    func testGivenASilentDaemonTheSessionShouldEndAfterTwoUnansweredPings() async throws {
        let silent = Peer()
        let mux = try await start(silent, timing: .init(ping: 0.03, pong: 0.03))
        try await until("the end") { !mux.isOpen }
        await fails("unresponsive") { try await mux.openStream(cancellable: true) }

        let answering = Peer()
        let kept = try await start(answering, timing: .init(ping: 0.03, pong: 0.06))
        for id in UInt64(1)...8 {
            let ping = MuxFrame.ping(withUnsafeBytes(of: id.bigEndian) { Data($0) })
            try await until("ping \(id)") { answering.frames.contains(ping) }
            answering.push(.pong(withUnsafeBytes(of: id.bigEndian) { Data($0) }))
        }
        XCTAssertTrue(kept.isOpen)
    }

    func testGivenTheSessionEndsWhatWasReadShouldStayReadableAndTheRestFail() async throws {
        let peer = Peer()
        let mux = try await start(peer)
        let ended = expectation(description: "the end is said once")
        mux.onEnd { _ in ended.fulfill() }
        let said = try await open(mux, peer), waiting = try await open(mux, peer, id: 2)
        let reading = Task { try await waiting.receive() }
        async let opening = mux.openStream(cancellable: true)
        try await until("the open") { peer.frames.contains(.open(3)) }
        peer.push(.data(1, Data("REVOKED".utf8)))
        peer.pipe.finish()
        await fails("eof") { try await reading.value }
        do { _ = try await opening; XCTFail("the session ended") } catch {}
        let last = try await said.receive()
        XCTAssertEqual(last, Data("REVOKED".utf8), "the reason arrives before the hang-up")
        await fails("eof") { try await said.receive() }
        await fails("eof") { try await mux.openStream(cancellable: true) }
        await fulfillment(of: [ended], timeout: 5)
        XCTAssertTrue(peer.pipe.cancelled)
        let late = expectation(description: "a late handler hears it too")
        mux.onEnd { _ in late.fulfill() }
        await fulfillment(of: [late], timeout: 5)
    }

    func testGivenABrokenProtocolTheSessionShouldEnd() async throws {
        let breaks: [(String, [MuxFrame])] = [
            ("the daemon never opens", [.open(1)]),
            ("a channel nobody opened", [.data(7, Data([1]))]),
            ("opened twice", [.openOK(1)]),
            ("refused once open", [.openFail(1, reason: 1, message: "")]),
        ]
        for (name, frames) in breaks {
            let peer = Peer()
            let mux = try await start(peer)
            let stream = try await open(mux, peer)
            for frame in frames { peer.push(frame) }
            try await until(name) { !mux.isOpen }
            stream.close()
        }
        let garbage = Peer()
        let mux = try await start(garbage)
        garbage.pipe.push(Data("HTTP/1.1".utf8))
        try await until("garbage") { !mux.isOpen }
    }

    // MARK: A daemon over it

    func testGivenADaemonClientOverItEachRequestShouldBeAChannelOfItsOwn() async throws {
        let pipe = MemoryPipe()
        let daemon = MuxDaemon(out: { [weak pipe] in pipe?.push($0) }) { request, channel in
            channel.reply(["type": "health_report", "pid": 1, "uptime_seconds": 2, "protocol_version": DaemonProtocol.version, "agent_count": channel.id])
            channel.finish()
        }
        pipe.onSend = { daemon.feed($0) }
        daemon.start()
        let mux = try await DeviceMux.start(pipe)
        defer { mux.close() }
        let client = DaemonClient(socketPath: "mesh:m-a", over: mux)
        for expected in 1...3 {
            guard case let .healthReport(_, _, _, count) = try await client.send(.health) else { return XCTFail("no report") }
            XCTAssertEqual(count, expected)
        }
        XCTAssertEqual(daemon.requests.map { $0["type"] as? String }, ["health", "health", "health"])
    }

    func testGivenAnotherMachineItsRequestsShouldGoInsideAPeerCallAndItsStreamRaw() async throws {
        let pipe = MemoryPipe()
        let daemon = MuxDaemon(out: { [weak pipe] in pipe?.push($0) }) { _, channel in channel.reply(["type": "ok"]) }
        pipe.onSend = { daemon.feed($0) }
        daemon.start()
        let mux = try await DeviceMux.start(pipe)
        defer { mux.close() }
        let client = DaemonClient(socketPath: "mesh:m-b", over: MeshPeerTransport(base: mux, member: "m-b"))
        let (stream, reader) = try await client.connect()
        defer { stream.close() }
        try await DaemonClient.write(.attach(agentId: "ag-1", clientId: "c"), to: stream)
        _ = try await reader.readLine()
        try await DaemonClient.write(.claimSize(cols: 80, rows: 24), to: stream)
        _ = try await reader.readLine()
        let sent = daemon.requests
        XCTAssertEqual(sent.first?["type"] as? String, "mesh_peer_call")
        XCTAssertEqual(sent.first?["member"] as? String, "m-b")
        XCTAssertEqual((sent.first?["request"] as? [String: Any])?["type"] as? String, "attach")
        XCTAssertEqual(sent.last?["type"] as? String, "claim_size", "only the first line is a call")
    }
}

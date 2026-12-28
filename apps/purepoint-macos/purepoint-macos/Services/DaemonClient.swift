import Foundation

// MARK: - DaemonClient

nonisolated final class DaemonClient: @unchecked Sendable {
    static let connectionQueue = DispatchQueue(label: "purepoint.daemon.connection")
    static let connectTimeout: TimeInterval = 5
    /// The daemon's socket. It also identifies the endpoint when another transport carries it.
    let socketPath: String
    let transport: any DaemonTransport

    /// A client of the daemon `transport` reaches, identified by `socketPath`. The desktop and the
    /// iPad resolve a transport from a path in DaemonClient+Endpoint.swift.
    init(socketPath: String, over transport: any DaemonTransport) {
        self.socketPath = socketPath
        self.transport = transport
    }

    /// Send a single request and return the response.
    /// Cancellation-aware: cancelling the task aborts a pending connect and closes the
    /// stream, and the call throws `CancellationError`, whatever error closing the stream
    /// made the pending connect, write or read fail with.
    /// `@concurrent`: with approachable concurrency a nonisolated async call runs on its
    /// caller's actor, so a main-actor caller would encode and decode the JSON on main.
    @concurrent
    func send(_ request: DaemonRequest) async throws -> DaemonResponse {
        do {
            return try await sendTracked(request)
        } catch let failure as DaemonSendFailure {
            throw failure.underlying
        }
    }

    /// `send`, except that a transport failure is a `DaemonSendFailure` saying whether the
    /// request may have reached the daemon, so a caller can tell whether resending is safe.
    /// Cancellation still throws `CancellationError`. Runs off the caller's actor, as `send`.
    /// `onReceive` hears of every arrival of a long answer.
    @concurrent
    func sendTracked(_ request: DaemonRequest, onReceive: (@Sendable () -> Void)? = nil) async throws -> DaemonResponse {
        try await exchange(request, onReceive: onReceive, read: { try await $0.readReply() }, reply: { $0 })
    }

    /// `send`, returning the reply line undecoded, for fields the typed `DaemonResponse` drops
    /// (a `health_report`'s `machine_id`, an error's C43 `detail`, a `mesh_result`'s roster).
    @concurrent
    func sendRaw(_ request: DaemonRequest) async throws -> Data {
        do {
            return try await exchange(request, read: { try await $0.readLine() }) { line in
                // Only a refusal is looked at here, and it is short.
                line.starts(with: Data(#"{"type":"error""#.utf8)) ? Self.parse(line) : nil
            }
        } catch let failure as DaemonSendFailure {
            throw failure.underlying
        }
    }

    /// Sends a file to the daemon's machine and returns its answer to the last chunk, or the first
    /// that isn't an acceptance. The chunks share a connection, each sent without waiting for the
    /// one before it to be answered; how far ahead they get is up to the connection.
    @concurrent
    func upload(_ data: Data, name: String, uploadId: String = UUID().uuidString.lowercased(),
                onReceive: (@Sendable () -> Void)? = nil) async throws -> DaemonResponse {
        let holder = StreamHolder()
        defer { holder.close() }
        return try await withTaskCancellationHandler {
            do {
                try Task.checkCancellation()
                let stream = try await transport.openStream(cancellable: true)
                holder.hold(stream)
                return try await withThrowingTaskGroup(of: DaemonResponse?.self) { group in
                    group.addTask {
                        let reader = DaemonLineReader(stream: stream, onReceive: onReceive)
                        while true {
                            let reply = try await reader.readReply()
                            if case .attachFileResult(_, nil) = reply { continue }
                            return reply
                        }
                    }
                    group.addTask {
                        do {
                            for chunk in DaemonUpload.chunks(of: data) {
                                try Task.checkCancellation()
                                try await Self.write(
                                    .attachFile(uploadId: uploadId, name: name, offset: chunk.offset, data: chunk.data, done: chunk.done),
                                    to: stream)
                            }
                        } catch {
                            // A daemon that refuses a chunk hangs up on the rest: its answer says why.
                        }
                        return nil
                    }
                    defer { holder.close() }
                    while let ended = try await group.next() {
                        if let ended { return ended }
                    }
                    throw DaemonClientError.eof
                }
            } catch {
                if Task.isCancelled || error is CancellationError { throw CancellationError() }
                throw error
            }
        } onCancel: {
            holder.close()
        }
    }

    /// One request and what `read` makes of its answer; a transport failure is a `DaemonSendFailure`.
    /// `reply` is the answer decoded: one that wants proof that this app asks gets it, and the request
    /// is sent once more.
    @concurrent
    private func exchange<Answer: Sendable>(
        _ request: DaemonRequest, onReceive: (@Sendable () -> Void)? = nil,
        read: @Sendable (DaemonLineReader) async throws -> Answer,
        reply: @Sendable (Answer) -> DaemonResponse?
    ) async throws -> Answer {
        let holder = StreamHolder()
        defer { holder.close() }

        return try await withTaskCancellationHandler {
            var writeStarted = false
            do {
                try Task.checkCancellation()
                let stream = try await transport.openStream(cancellable: true)
                holder.hold(stream)
                let reader = DaemonLineReader(stream: stream, onReceive: onReceive)
                // From here a failure may come after some or all of the request went out.
                writeStarted = true
                let line = try JSONEncoder().encode(request)
                try await stream.send(line + [0x0A])
                let answer = try await read(reader)
                #if os(macOS)
                guard case .error(_, _, let detail) = reply(answer), let prove = detail?.prove,
                    AppProof.send(for: line, as: prove)
                else { return answer }
                try await stream.send(line + [0x0A])
                return try await read(reader)
                #else
                return answer
                #endif
            } catch {
                // Our own cancellation closed the stream; whatever that failed with is noise.
                if Task.isCancelled || error is CancellationError { throw CancellationError() }
                throw DaemonSendFailure(underlying: error, mayHaveReachedDaemon: writeStarted)
            }
        } onCancel: {
            holder.close()
        }
    }

    /// Blocking request/response for synchronous callers that already run off the main
    /// thread — GitService's process pipeline and remote project hosts. On a Unix socket it
    /// uses a plain socket rather than NWConnection so it never waits on the cooperative
    /// thread pool.
    func sendBlocking(_ request: DaemonRequest, timeout: TimeInterval = 30) throws -> DaemonResponse {
        var payload = try JSONEncoder().encode(request)
        payload.append(0x0A)

        let stream = try transport.openBlockingStream(timeout: timeout)
        defer { stream.close() }

        try stream.write(payload)

        var line = Data()
        var batches = DaemonReplyBatches()
        while true {
            var chunk = try stream.read()[...]
            while let newline = chunk.firstIndex(of: 0x0A) {
                line.append(chunk[..<newline])
                if let reply = batches.take(Self.parse(line)) { return reply }
                line = Data()
                chunk = chunk[(newline + 1)...]
            }
            line.append(chunk)
        }
    }

    /// Open a long-lived stream to the daemon and return it with a line reader. The connect
    /// runs to completion or its timeout regardless of task cancellation.
    func connect() async throws -> (any DaemonByteStream, DaemonLineReader) {
        let stream = try await transport.openStream()
        return (stream, DaemonLineReader(stream: stream))
    }

    // MARK: - Private

    static func write(_ request: DaemonRequest, to stream: any DaemonByteStream) async throws {
        let json = try JSONEncoder().encode(request)
        var message = json
        message.append(0x0A)  // newline
        try await stream.send(message)
    }

    static func parse(_ data: Data) -> DaemonResponse {
        do {
            return try JSONDecoder().decode(DaemonResponse.self, from: data)
        } catch {
            let preview = String(data: data.prefix(200), encoding: .utf8) ?? "<binary>"
            print("[DaemonClient] parse error: \(error)\n  raw: \(preview)")
            return .unknown(type: "parse_error")
        }
    }
}

/// How a file is cut for `attach_file`.
nonisolated enum DaemonUpload {
    /// Raw bytes per chunk: 64 KiB as base64 (Rust: `pu_core::protocol::CHUNK_BYTES`).
    static let chunkBytes = 48 * 1024

    /// The chunks of `data`, in order; an empty file is one empty last chunk.
    static func chunks(of data: Data) -> some Sequence<(offset: Int, data: Data, done: Bool)> {
        stride(from: 0, to: max(data.count, 1), by: chunkBytes).lazy.map { offset in
            let end = Swift.min(offset + chunkBytes, data.count)
            return (offset, data.subdata(in: data.startIndex + offset..<data.startIndex + end), end == data.count)
        }
    }
}

/// The stream a `send` is using, so task cancellation can close it from another thread. A
/// stream handed over after cancellation is closed at once.
nonisolated final class StreamHolder: @unchecked Sendable {
    private let lock = NSLock()
    private var stream: (any DaemonByteStream)?
    private var closed = false

    func hold(_ stream: any DaemonByteStream) {
        let closeNow = lock.withLock {
            if !closed { self.stream = stream }
            return closed
        }
        if closeNow { stream.close() }
    }

    func close() {
        let stream = lock.withLock {
            closed = true
            return self.stream
        }
        stream?.close()
    }
}

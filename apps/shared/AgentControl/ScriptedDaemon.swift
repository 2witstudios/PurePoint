import Foundation

#if DEBUG
nonisolated extension AsyncThrowingStream where Element == AgentMachine, Failure == Error {
    /// Machines in memory, all answering at once.
    static func answers(_ read: @escaping @Sendable () async throws -> AgentInventory) -> Self {
        Self { answers in
            Task {
                do {
                    for machine in try await read().machines { answers.yield(machine) }
                    answers.finish()
                } catch { answers.finish(throwing: error) }
            }
        }
    }
}
#endif

/// A daemon that answers from a script, in memory: each request line goes to `answer`, which writes
/// what the daemon would. For the demo, the acceptance fixture and the tests.
nonisolated final class ScriptedDaemon: DaemonTransport, @unchecked Sendable {
    final class Connection: DaemonByteStream, @unchecked Sendable {
        private let lock = NSLock()
        private var chunks: [Data] = []
        private var waiting: CheckedContinuation<Data, Error>?
        private var ended = false
        private var partial = Data()
        private let answer: @Sendable ([String: Any], Connection) -> Void

        init(_ answer: @escaping @Sendable ([String: Any], Connection) -> Void) { self.answer = answer }

        var isClosed: Bool { lock.withLock { ended } }

        /// Writes one frame, as the daemon.
        func reply(_ frame: [String: Any]) {
            guard var line = try? JSONSerialization.data(withJSONObject: frame) else { return }
            line.append(0x0A)
            lock.lock()
            guard !ended else { lock.unlock(); return }
            guard let waiting else { chunks.append(line); lock.unlock(); return }
            self.waiting = nil
            lock.unlock()
            waiting.resume(returning: line)
        }

        func send(_ data: Data) async throws {
            let lines: [Data] = try lock.withLock {
                guard !ended else { throw DaemonClientError.eof }
                partial.append(data)
                var lines: [Data] = []
                while let end = partial.firstIndex(of: 0x0A) {
                    lines.append(Data(partial[partial.startIndex..<end]))
                    partial = Data(partial[partial.index(after: end)...])
                }
                return lines
            }
            for line in lines {
                if let request = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] { answer(request, self) }
            }
        }

        func receive() async throws -> Data {
            try await withCheckedThrowingContinuation { continuation in
                lock.lock()
                if !chunks.isEmpty {
                    let chunk = chunks.removeFirst()
                    lock.unlock()
                    continuation.resume(returning: chunk)
                } else if ended {
                    lock.unlock()
                    continuation.resume(throwing: DaemonClientError.eof)
                } else {
                    waiting = continuation
                    lock.unlock()
                }
            }
        }

        func close() {
            lock.lock()
            ended = true
            let waiting = waiting
            self.waiting = nil
            lock.unlock()
            waiting?.resume(throwing: DaemonClientError.eof)
        }
    }

    private let answer: @Sendable ([String: Any], Connection) -> Void

    init(answer: @escaping @Sendable ([String: Any], Connection) -> Void) { self.answer = answer }

    /// A client of it, named `name`.
    func client(_ name: String = "scripted") -> DaemonClient { DaemonClient(socketPath: name, over: self) }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream { Connection(answer) }
}

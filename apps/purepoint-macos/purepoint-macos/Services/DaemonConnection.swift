import Foundation
import os

// MARK: - Line reader

nonisolated final class DaemonLineReader: @unchecked Sendable {
    private let stream: any DaemonByteStream
    /// Told of every arrival, so a wait can tell a long answer from none.
    private let onReceive: (@Sendable () -> Void)?
    private var buffer = Data()
    /// Where the next line starts, and how far its end was looked for.
    private var start = 0
    private var searched = 0
    private var batches = DaemonReplyBatches()

    init(stream: any DaemonByteStream, onReceive: (@Sendable () -> Void)? = nil) {
        self.stream = stream
        self.onReceive = onReceive
    }

    func readLine() async throws -> Data {
        while true {
            if let newline = buffer[searched...].firstIndex(of: 0x0A) {
                let line = Data(buffer[start..<newline])
                start = newline + 1
                if start == buffer.count {
                    // Lets go of a long line's memory.
                    buffer = Data()
                    start = 0
                } else if start > buffer.count / 2 {
                    buffer.removeSubrange(..<start)
                    start = 0
                }
                searched = start
                return line
            }
            searched = buffer.count
            let chunk = try await stream.receive()
            onReceive?()
            buffer.append(chunk)
        }
    }

    /// The next whole answer: one sent in batches is put together first.
    func readReply() async throws -> DaemonResponse {
        while true {
            if let reply = batches.take(DaemonClient.parse(try await readLine())) { return reply }
        }
    }
}

// MARK: - Answers in batches

/// One line of an answer the daemon sends in batches (protocol 25). Only `DaemonReplyBatches`
/// reads these; everything else gets the whole answer.
nonisolated enum DaemonReplyBatch: Sendable {
    enum Part: String, Decodable, Sendable { case data, stdout, stderr }

    /// `start`: the first of a snapshot.
    case items([ConversationItem], start: Bool)
    case bytes(Part, Data)
    case inventory(InventoryReportPayload)
    /// Ends the batches of a conversation: its items are theirs from `first` on, brought up to date
    /// with the snapshot's own.
    case conversation(ConversationSnapshot, first: String, subscribed: Bool)
}

/// Puts answers in batches together (Rust: `pu_core::protocol::Batches`).
nonisolated struct DaemonReplyBatches: Sendable {
    private var items: [ConversationItem] = []
    private var positions: [String: Int] = [:]
    private var bytes: [DaemonReplyBatch.Part: Data] = [:]
    private var inventory: InventoryReportPayload?

    /// Takes the next line's response: nil for a batch, which is kept; any other comes back with
    /// the batches before it filled in.
    mutating func take(_ response: DaemonResponse) -> DaemonResponse? {
        if case let .batch(batch) = response {
            switch batch {
            case let .items(items, start):
                if start { (self.items, positions) = ([], [:]) }
                upsert(items)
                return nil
            case let .bytes(part, data):
                bytes[part, default: Data()].append(data)
                return nil
            case let .inventory(rows):
                if inventory == nil { inventory = rows } else { inventory?.append(rows) }
                return nil
            case .conversation: break
            }
        }
        defer { self = DaemonReplyBatches() }
        switch response {
        case let .batch(.conversation(closing, first, subscribed)):
            upsert(closing.items)
            var snapshot = closing
            snapshot.items = Array(items[(positions[first] ?? 0)...])
            return subscribed ? .conversationSubscribed(snapshot) : .conversation(snapshot)
        case let .fsReadResult(path, data, size, modifiedMs, truncated):
            return .fsReadResult(path: path, data: whole(.data, data), size: size, modifiedMs: modifiedMs, truncated: truncated)
        case let .conversationAttachmentData(data):
            return .conversationAttachmentData(whole(.data, data))
        case let .gitExecResult(exitCode, stdout, stderr, truncated):
            return .gitExecResult(
                exitCode: exitCode, stdout: whole(.stdout, stdout), stderr: whole(.stderr, stderr), truncated: truncated)
        case let .inventory(last):
            return .inventory(inventory.map { rows in
                var report = last
                report.prepend(rows)
                return report
            } ?? last)
        default:
            return response
        }
    }

    private func whole(_ part: DaemonReplyBatch.Part, _ last: Data) -> Data {
        guard var data = bytes[part] else { return last }
        data.append(last)
        return data
    }

    /// Adds each item, or replaces the earlier copy of it in place.
    private mutating func upsert(_ new: [ConversationItem]) {
        for item in new {
            if let at = positions[item.id] {
                items[at] = item
            } else {
                positions[item.id] = items.count
                items.append(item)
            }
        }
    }
}

// MARK: - Helpers

nonisolated private let hexDigits: [UInt8] = Array("0123456789abcdef".utf8)

nonisolated extension Data {
    var hexString: String {
        var chars = [UInt8]()
        chars.reserveCapacity(count * 2)
        for byte in self {
            chars.append(hexDigits[Int(byte >> 4)])
            chars.append(hexDigits[Int(byte & 0x0F)])
        }
        return String(bytes: chars, encoding: .ascii)!
    }

    init(hexString: String) {
        self.init()
        var index = hexString.startIndex
        while index < hexString.endIndex {
            let nextIndex = hexString.index(index, offsetBy: 2, limitedBy: hexString.endIndex) ?? hexString.endIndex
            if let byte = UInt8(hexString[index..<nextIndex], radix: 16) {
                append(byte)
            }
            index = nextIndex
        }
    }
}

// MARK: - Errors

nonisolated enum DaemonClientError: Error, LocalizedError {
    case eof
    case cancelled
    case notRunning
    case connectTimeout
    case busy
    case requestTimeout

    var errorDescription: String? {
        switch self {
        case .eof: "Connection to daemon closed"
        case .cancelled: "Connection cancelled"
        case .notRunning: "Daemon is not running"
        case .connectTimeout: "Timed out connecting to daemon"
        case .busy: "Daemon is at its connection limit"
        case .requestTimeout: "Timed out waiting for the daemon"
        }
    }
}

/// A failed `DaemonClient.sendTracked`, saying whether the daemon could have acted on the request.
nonisolated struct DaemonSendFailure: LocalizedError {
    var errorDescription: String? { underlying.localizedDescription }
    let underlying: Error
    /// False only when the connection failed before any byte of the request was written, so
    /// the daemon cannot have seen it and sending it again cannot repeat it.
    let mayHaveReachedDaemon: Bool
}

/// The app's log for daemon traffic and background failures, which are never shown in the UI.
nonisolated enum DaemonLog {
    static let logger = Logger(subsystem: "dev.purepoint.app", category: "daemon")

    /// Log a failure the user is not shown. Cancellation is not a failure and is dropped.
    static func background(_ error: Error, context: String) {
        if error is CancellationError { return }
        logger.error("\(context, privacy: .public): \(String(describing: error), privacy: .public)")
    }

    /// Log a failure, such as a daemon's `error` response, that arrives as a message.
    static func background(_ message: String, context: String) {
        logger.error("\(context, privacy: .public): \(message, privacy: .public)")
    }
}

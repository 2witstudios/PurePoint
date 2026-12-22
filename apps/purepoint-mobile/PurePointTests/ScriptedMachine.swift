import Foundation
@testable import PurePoint

/// A machine's daemon for the tests: it records every request, and answers each kind with what was
/// queued for it, then with its standing answer. A kind with neither gets an error.
nonisolated final class ScriptedMachine: @unchecked Sendable {
    typealias Frame = [String: Any]
    private let lock = NSLock()
    private var received: [Frame] = []
    private var queued: [String: [[Frame]]] = [:]
    private var standing: [String: (Frame) -> [Frame]?] = [:]
    private var open: [String: [ScriptedDaemon.Connection]] = [:]
    private(set) lazy var daemon = ScriptedDaemon { [weak self] in self?.receive($0, on: $1) }

    var requests: [Frame] { lock.withLock { received } }
    /// The kinds of request, in order.
    var kinds: [String] { requests.map { $0["type"] as? String ?? "" } }
    func requests(_ kind: String) -> [Frame] { requests.filter { $0["type"] as? String == kind } }
    func forget() { lock.withLock { received = [] } }

    /// Answers the next request of `kind` with `frames`, written as JSON.
    func next(_ kind: String, _ frames: String...) {
        let frames = frames.map(Self.frame)
        lock.withLock { queued[kind, default: []].append(frames) }
    }
    func fail(_ kind: String, _ message: String, code: String = "INVALID_STATE") {
        lock.withLock { queued[kind, default: []].append([["type": "error", "code": code, "message": message]]) }
    }
    /// Leaves the next request of `kind` unanswered.
    func silence(_ kind: String) { lock.withLock { queued[kind, default: []].append([]) } }
    /// Answers every request of `kind`; nil leaves one unanswered.
    func always(_ kind: String, _ answer: @escaping (Frame) -> [Frame]?) { lock.withLock { standing[kind] = answer } }
    func always(_ kind: String, _ frame: String) {
        let frame = Self.frame(frame)
        always(kind) { _ in [frame] }
    }

    /// Writes a frame to whoever has a stream of `kind` open.
    func push(_ kind: String, _ frame: String) {
        for connection in streams(kind) { connection.reply(Self.frame(frame)) }
    }
    func streams(_ kind: String) -> [ScriptedDaemon.Connection] { lock.withLock { open[kind] ?? [] }.filter { !$0.isClosed } }

    static func frame(_ json: String) -> Frame { try! JSONSerialization.jsonObject(with: Data(json.utf8)) as! Frame }

    private func receive(_ request: Frame, on connection: ScriptedDaemon.Connection) {
        let kind = request["type"] as? String ?? ""
        let answer: [Frame]? = lock.withLock {
            received.append(request)
            open[kind, default: []].append(connection)
            if var queue = queued[kind], !queue.isEmpty {
                let frames = queue.removeFirst()
                queued[kind] = queue
                return frames
            }
            guard let standing = standing[kind] else {
                return [["type": "error", "code": "PARSE_ERROR", "message": "No answer to \(kind)"]]
            }
            return standing(request)
        }
        for frame in answer ?? [] { connection.reply(frame) }
    }
}

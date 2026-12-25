import Foundation

/// Work that has to finish in time: past `seconds` it is cancelled, and this throws.
nonisolated final class ReplyDeadline: @unchecked Sendable {
    struct Passed: LocalizedError {
        var errorDescription: String? { "The machine didn't answer in time." }
    }

    private let seconds: Double
    private let lock = NSLock()
    private var until: ContinuousClock.Instant

    private init(_ seconds: Double) {
        self.seconds = seconds
        until = .now + .seconds(seconds)
    }

    /// Starts the wait again: part of the answer came.
    @Sendable func extend() { lock.withLock { until = .now + .seconds(seconds) } }

    private func pass() async throws -> Never {
        while true {
            let until = lock.withLock { self.until }
            guard ContinuousClock.now < until else { throw Passed() }
            try await Task.sleep(until: until, clock: .continuous)
        }
    }

    static func within<T: Sendable>(_ seconds: Double, _ work: @escaping @Sendable () async throws -> T) async throws -> T {
        try await within(seconds) { _ in try await work() }
    }

    /// `seconds` without a sign of an answer, for one that comes in many parts.
    static func within<T: Sendable>(
        _ seconds: Double, _ work: @escaping @Sendable (ReplyDeadline) async throws -> T
    ) async throws -> T {
        let deadline = ReplyDeadline(seconds)
        return try await withThrowingTaskGroup(of: T.self) { group in
            group.addTask { try await work(deadline) }
            group.addTask { try await deadline.pass() }
            defer { group.cancelAll() }
            return try await group.next()!
        }
    }
}

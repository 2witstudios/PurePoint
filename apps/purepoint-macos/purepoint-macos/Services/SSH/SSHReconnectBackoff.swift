import Foundation

/// Reconnect pacing after failed connects, on the Mac and the iPad alike (MACH-016): 1, 2, 4,
/// 8, then every 15 s, each step scaled by a uniformly random factor in [0.5, 1] (equal
/// jitter), so clients that lost the same link do not all log in again at the same moment. A
/// success resets it, and so do a wake, a network path change and a return to the foreground.
nonisolated struct SSHReconnectBackoff: Sendable {
    static let schedule: [TimeInterval] = [1, 2, 4, 8, 15]
    /// Each delay is its step times a factor in this range.
    static let jitterRange: ClosedRange<Double> = 0.5...1

    private(set) var failures = 0
    private(set) var notBefore: Date?
    private let jitter: @Sendable () -> Double

    /// `jitter` supplies the factor for each delay; tests pin it.
    init(jitter: @escaping @Sendable () -> Double = { Double.random(in: 0.5...1) }) {
        self.jitter = jitter
    }

    /// The step after `failures` consecutive failures, before jitter (0 for none).
    static func step(afterFailures failures: Int) -> TimeInterval {
        guard failures > 0 else { return 0 }
        return schedule[min(failures, schedule.count) - 1]
    }

    /// The step scaled by `factor`, which is clamped to `jitterRange`.
    static func delay(afterFailures failures: Int, factor: Double) -> TimeInterval {
        step(afterFailures: failures) * min(max(factor, jitterRange.lowerBound), jitterRange.upperBound)
    }

    /// Count a failed connect and return how long to wait before the next one.
    @discardableResult
    mutating func recordFailure(at now: Date) -> TimeInterval {
        failures += 1
        let delay = Self.delay(afterFailures: failures, factor: jitter())
        notBefore = now.addingTimeInterval(delay)
        return delay
    }

    /// A connect succeeded, or something happened that makes waiting pointless (a wake, a
    /// network change, the user's Connect): the next connect may start at once.
    mutating func recordSuccess() {
        failures = 0
        notBefore = nil
    }

    /// Seconds until the next connect may start.
    func remainingDelay(at now: Date) -> TimeInterval {
        guard let notBefore else { return 0 }
        return max(0, notBefore.timeIntervalSince(now))
    }
}

#if os(macOS)
import Foundation

/// Holds back a window of its own that would come before the app's first one.
///
/// Sparkle asks its question one turn of the main loop after launch. When that came first, SwiftUI
/// sometimes opened no main window: PurePoint ran with the question alone, and a click in the Dock
/// didn't bring the window until the question was answered.
@MainActor
final class FirstWindow {
    private var isUp = false
    private var held: (() -> Void)?
    /// For a start that opens no window at all.
    private let longestWait: Duration
    private let sleep: (Duration) async throws -> Void

    init(longestWait: Duration = .seconds(5), sleep: @escaping (Duration) async throws -> Void = { try await Task.sleep(for: $0) }) {
        self.longestWait = longestWait
        self.sleep = sleep
    }

    /// Runs `show` now, or once the window is up. Only the latest waits.
    func then(_ show: @escaping () -> Void) {
        guard !isUp else { return show() }
        held = show
        Task { [weak self, sleep, longestWait] in
            try? await sleep(longestWait)
            self?.cameUp()
        }
    }

    func cameUp() {
        isUp = true
        let show = held
        held = nil
        show?()
    }

    /// What waits isn't wanted any more.
    func drop() { held = nil }
}
#endif

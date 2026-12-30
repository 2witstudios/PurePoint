#if os(macOS)
import Testing
@testable import PurePoint

@MainActor
struct FirstWindowTests {
    /// Never ends by itself.
    private func forever(_: Duration) async throws { try await Task.sleep(for: .seconds(3600)) }

    @Test func givenNoWindowYetShouldHoldTheQuestionUntilThereIsOne() {
        let window = FirstWindow(sleep: forever)
        var shown = 0
        window.then { shown += 1 }
        #expect(shown == 0)
        window.cameUp()
        #expect(shown == 1)
        // A second window, or the end of the wait, doesn't ask again.
        window.cameUp()
        #expect(shown == 1)
    }

    @Test func givenAWindowShouldAskAtOnce() {
        let window = FirstWindow(sleep: forever)
        window.cameUp()
        var shown = 0
        window.then { shown += 1 }
        #expect(shown == 1)
    }

    @Test func givenAQuestionThatIsOverShouldNotAskIt() {
        let window = FirstWindow(sleep: forever)
        var shown = 0
        window.then { shown += 1 }
        window.drop()
        window.cameUp()
        #expect(shown == 0)
    }

    @Test func givenAStartWithoutAWindowShouldAskAfterTheLongestWait() async {
        let window = FirstWindow(sleep: { _ in })
        await withCheckedContinuation { asked in window.then { asked.resume() } }
        withExtendedLifetime(window) {}
    }
}
#endif

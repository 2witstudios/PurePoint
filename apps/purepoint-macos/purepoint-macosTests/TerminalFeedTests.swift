import Foundation
import Testing

@testable import PurePoint

// How a terminal's output reaches the main thread (PERF-NAV-6) and when its spinner shows
// (PERF-NAV-2). Pure policy; the attach session and the pane apply it.

struct TerminalFeedBufferTests {

    @Test func givenChunksShouldFeedThemInOrderInOneTake() {
        var buffer = TerminalFeedBuffer()
        buffer.append([1, 2], live: false)
        buffer.append([3], live: true)

        let feed = buffer.take(max: 100)
        #expect(feed?.bytes == [1, 2, 3])
        #expect(feed?.live == true)
        #expect(buffer.take(max: 100) == nil)
    }

    @Test func givenABacklogLargerThanAFrameShouldFeedItAcrossFrames() {
        var buffer = TerminalFeedBuffer()
        buffer.append(Array(0..<10), live: false)

        #expect(buffer.take(max: 4)?.bytes == [0, 1, 2, 3])
        #expect(buffer.take(max: 4)?.bytes == [4, 5, 6, 7])
        #expect(buffer.take(max: 4)?.bytes == [8, 9])
        #expect(buffer.isEmpty)
    }

    @Test func givenOnlyReplayBytesShouldNotReportLiveOutput() {
        var buffer = TerminalFeedBuffer()
        buffer.append([1, 2, 3], live: false)
        #expect(buffer.take(max: 100)?.live == false)
    }

    @Test func givenMoreHiddenOutputThanFitsShouldDropItAndAskForAReplay() {
        var buffer = TerminalFeedBuffer(capacity: 8)
        buffer.append(Array(repeating: 1, count: 6), live: true)
        buffer.append(Array(repeating: 2, count: 6), live: true)

        // Dropping the oldest bytes would cut an escape sequence in half; the terminal is
        // redrawn from the daemon's replay instead, which holds the same bytes.
        #expect(buffer.overflowed)
        #expect(buffer.isEmpty)
        buffer.append([3], live: true)
        #expect(buffer.isEmpty)

        buffer.reset()
        #expect(!buffer.overflowed)
        buffer.append([4], live: false)
        #expect(buffer.take(max: 100)?.bytes == [4])
    }

    @Test func givenTheDefaultsShouldHoldTheDaemonsWholeReplay() {
        // The daemon keeps 4 MB per agent; a hidden terminal buffers at most that much.
        #expect(TerminalFeedBuffer.hiddenCapacity == 4 * 1024 * 1024)
        #expect(TerminalFeedBuffer.maxBytesPerFeed < TerminalFeedBuffer.hiddenCapacity)
    }
}

struct TerminalFeedClockTests {

    @Test func givenNoFeedThisFrameShouldFeedAtOnce() {
        #expect(TerminalFeedClock.delay(sinceLastFeed: nil) == .zero)
        #expect(TerminalFeedClock.delay(sinceLastFeed: .milliseconds(40)) == .zero)
        #expect(TerminalFeedClock.delay(sinceLastFeed: TerminalFeedClock.frame) == .zero)
    }

    @Test func givenAFeedEarlierThisFrameShouldWaitForTheNextFrame() {
        #expect(TerminalFeedClock.delay(sinceLastFeed: .milliseconds(4)) == TerminalFeedClock.frame - .milliseconds(4))
        #expect(TerminalFeedClock.delay(sinceLastFeed: .zero) == TerminalFeedClock.frame)
    }

    @Test func givenHiddenOutputShouldNoteItAtMostFourTimesASecond() {
        #expect(TerminalFeedClock.shouldNoteHiddenOutput(sinceLastNote: nil))
        #expect(!TerminalFeedClock.shouldNoteHiddenOutput(sinceLastNote: .milliseconds(100)))
        #expect(TerminalFeedClock.shouldNoteHiddenOutput(sinceLastNote: .milliseconds(250)))
    }
}

struct TerminalSpinnerPolicyTests {

    @Test func givenOutputWithinTheDelayShouldNeverShowTheSpinner() {
        #expect(!TerminalSpinnerPolicy.shouldShow(hasOutput: true, elapsed: .milliseconds(10)))
        #expect(!TerminalSpinnerPolicy.shouldShow(hasOutput: true, elapsed: .seconds(5)))
        #expect(!TerminalSpinnerPolicy.shouldShow(hasOutput: false, elapsed: .milliseconds(149)))
    }

    @Test func givenNoOutputAfterTheDelayShouldShowTheSpinner() {
        #expect(TerminalSpinnerPolicy.delay == .milliseconds(150))
        #expect(TerminalSpinnerPolicy.shouldShow(hasOutput: false, elapsed: .milliseconds(150)))
    }
}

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
        let taken1 = buffer.take(max: 100)
        #expect(taken1 == nil)
    }

    @Test func givenABacklogLargerThanAFrameShouldFeedItAcrossFrames() {
        var buffer = TerminalFeedBuffer()
        buffer.append(Array(0..<10), live: false)

        let taken2 = buffer.take(max: 4)
        #expect(taken2?.bytes == [0, 1, 2, 3])
        let taken3 = buffer.take(max: 4)
        #expect(taken3?.bytes == [4, 5, 6, 7])
        let taken4 = buffer.take(max: 4)
        #expect(taken4?.bytes == [8, 9])
        #expect(buffer.isEmpty)
    }

    @Test func givenOnlyReplayBytesShouldNotReportLiveOutput() {
        var buffer = TerminalFeedBuffer()
        buffer.append([1, 2, 3], live: false)
        let taken5 = buffer.take(max: 100)
        #expect(taken5?.live == false)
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
        let taken6 = buffer.take(max: 100)
        #expect(taken6?.bytes == [4])
    }

    @Test func givenTheDefaultsShouldHoldTheDaemonsWholeReplayAndRoomForLiveOutput() {
        // The daemon replays up to 4 MB per agent; a hidden terminal holds that plus as much
        // live output again, so a full replay never overflows on its first live byte.
        #expect(TerminalFeedBuffer.daemonReplayCap == 4 * 1024 * 1024)
        #expect(TerminalFeedBuffer.hiddenCapacity == 2 * TerminalFeedBuffer.daemonReplayCap)
        #expect(TerminalFeedBuffer.maxBytesPerFeed < TerminalFeedBuffer.hiddenCapacity)

        var buffer = TerminalFeedBuffer()
        buffer.append(Array(repeating: 1, count: TerminalFeedBuffer.daemonReplayCap), live: false)
        buffer.append([0x1b, 0x63], live: false)
        buffer.append([2], live: true)
        #expect(!buffer.overflowed)
    }

    @Test func givenATerminalOnScreenShouldNeverOverflow() {
        // Drained every frame, it keeps every byte however slow the main thread is, rather than
        // dropping them for a replay that would cost more.
        var buffer = TerminalFeedBuffer(capacity: 8)
        buffer.append(Array(repeating: 1, count: 20), live: true, capped: false)
        #expect(!buffer.overflowed)
        #expect(buffer.count == 20)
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

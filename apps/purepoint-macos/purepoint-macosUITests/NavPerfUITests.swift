import XCTest

/// The navigation budgets (PERF-NAV-1, PERF-NAV-2, PERF-NAV-6, PERF-NAV-7), measured by the fixture's
/// in-app script (`PP_PERF_SCRIPT`, see `PerfUITests`): four first opens of live agents, then
/// ten switches between the terminals they opened. Each step selects its sidebar row through
/// the selection change a click makes and waits for that agent's own intervals before the
/// next, so every step yields exactly one sample. While the script runs the test sends no
/// events and makes no accessibility queries, which macOS would answer on the app's main thread
/// and count among the stalls measured here.
///
/// Budgets are reported, not asserted: each `PERF` line ends in `met` or `OVER`, because
/// absolute milliseconds from a Debug build on a shared CI runner vary too much to fail a build
/// on. What is asserted is that every step landed and gave its sample.
final class NavPerfUITests: XCTestCase {
    private static let liveAgents = ["ag-perf-01", "ag-perf-01-a", "ag-perf-01-b", "ag-perf-02", "ag-perf-02-a"]
    /// The first live agent is restored at launch; the others are opened for the first time.
    private static let firstOpens = Array(liveAgents.dropFirst())
    /// After the first opens, ten switches around the open terminals.
    private static let switches = (0..<10).map { liveAgents[($0 + 1) % liveAgents.count] }
    private static let awaits = ["nav.switch", "nav.terminal.content"]
    /// PERF-NAV-7: project 03's root agent as a chat holding `PerfLongChat.json`.
    private static let longChat = "ag-perf-03"
    /// The chat's first open, then ten switches back to it from the restored terminal.
    private static let longChatSteps = [longChat] + (0..<10).flatMap { _ in [liveAgents[0], longChat] }

    override func setUpWithError() throws {
        continueAfterFailure = false
        // A query walks the whole reference-load window (about a second each).
        executionTimeAllowance = 300
    }

    /// The reference load (2 agents streaming): NAV-1 switches and NAV-2 first opens.
    @MainActor
    func testNavigationPerf() throws {
        let run = try runScript(streamingAll: false)
        let context = "reference load \(run.load)"

        Self.report("nav.switch", run.switches("nav.switch"), budgetP95: 50, context: "switch to an open terminal (NAV-1), \(context)")
        Self.reportStalls(run.switchStalls, over: 16, budget: 0, context: "during \(Self.switches.count) switches (NAV-1)")

        Self.report(
            "nav.terminal.content", run.firstOpens("nav.terminal.content"), budgetP95: 150,
            context: "click to first output of a terminal opened for the first time (NAV-2), \(context)")
        let spinners = run.firstOpenSpinners
        print(String(
            format: "PERF nav.terminal.spinner shown=%d of %d first opens, budget 0 when output arrives within 150ms: %@ (NAV-2)",
            spinners.count, Self.firstOpens.count, Self.verdict(spinners.isEmpty)))
        Self.reportStalls(run.firstOpenStalls, over: 33, budget: nil, context: "during \(Self.firstOpens.count) first opens")
    }

    /// Every live agent streaming (5): NAV-6 switches under load.
    @MainActor
    func testNavigationUnderStreamingLoadPerf() throws {
        let run = try runScript(streamingAll: true)
        let context = "5 streaming \(run.load)"

        Self.reportStalls(
            run.switchStalls, over: 33, budget: 0, context: "during \(Self.switches.count) switches (NAV-6), \(context)")
        Self.report("nav.switch", run.switches("nav.switch"), budgetP95: 50, context: "switch under load (NAV-6), \(context)")
    }

    /// The reference load plus a long chat (400 items scrubbed from a real Claude session, the
    /// newest window a chat subscribes to): NAV-7 first open and switches back to it.
    @MainActor
    func testLongChatPerf() throws {
        let snapshot = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "PerfLongChat", withExtension: "json"),
            "PerfLongChat.json is missing from the UI test bundle")
        let steps = Self.longChatSteps.map { agent in
            "/workspace:ws-\(agent)|" + (agent == Self.longChat ? "nav.chat.content" : "nav.switch")
        } + ["@scroll|scroll.done", "@scroll-streaming|scroll.streaming.done"]
        let run = try runScript(steps: steps, streamingAll: false, environment: ["PP_PERF_LONG_CHAT": snapshot.path])
        let context = "400-item chat, reference load \(run.load)"
        let chatSteps = Set(Self.longChatSteps.indices.filter { Self.longChatSteps[$0] == Self.longChat })
        let samples = Array((run.values["nav.chat.content"] ?? []).suffix(chatSteps.count))
        XCTAssertEqual(samples.count, chatSteps.count, "One nav.chat.content per chat step")

        Self.report(
            "nav.chat.content", Array(samples.prefix(1)), budgetP95: 150,
            context: "click to the transcript of a long chat opened for the first time (NAV-7), \(context)")
        Self.reportStalls(run.stalls(inSteps: [0]), over: 33, budget: 0, context: "during the long chat's first open (NAV-7)")
        Self.report(
            "nav.chat.content", Array(samples.dropFirst()), budgetP95: 100,
            context: "switch back to a long chat (NAV-7), \(context)")
        Self.reportStalls(
            run.stalls(inSteps: chatSteps.subtracting([0])), over: 33, budget: 0,
            context: "during \(chatSteps.count - 1) switches to the long chat (NAV-7)")
        Self.reportScroll(run, "scroll", stalls: run.stalls(inSteps: [Self.longChatSteps.count]), context: context)
        Self.reportScroll(
            run, "scroll.streaming", stalls: run.stalls(inSteps: [Self.longChatSteps.count + 1]),
            context: "while the last reply streams, " + context)
    }

    /// Distributional typing, split-workspace switch, and sustained concurrent multi-agent churn
    /// benchmarks on a 400-item chat (idle bottom, long draft, mentions, scrolled up, and live
    /// unrelated-agent status churn).
    @MainActor
    func testLongChatTypingAndChurnPerf() throws {
        let snapshot = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "PerfLongChat", withExtension: "json"),
            "PerfLongChat.json is missing from the UI test bundle")
        let steps = [
            "/workspace:ws-\(Self.longChat)|nav.chat.content",
            "@type-idle|type.idle.done",
            "@type-long|type.long.done",
            "@type-mentions|type.mentions.done",
            "@type-scrolled|type.scrolled.done",
            "@sustained-churn|churn.done",
            "/workspace:ws-\(Self.liveAgents[0])|nav.switch",
            "/workspace:ws-\(Self.longChat)|nav.chat.content",
        ]
        let run = try runScript(
            steps: steps, streamingAll: false,
            environment: ["PP_PERF_LONG_CHAT": snapshot.path, "PP_PERF_SPLIT_LONG_CHAT": "1"])
        let context = "split 2x400-item chat, reference load \(run.load)"
        let opens = run.values["nav.chat.content"] ?? []
        if let first = opens.first {
            Self.report("nav.chat.split.firstOpen", [first], budgetP95: 200, context: context)
        }
        if opens.count >= 2 {
            Self.report("nav.chat.split.reopen", Array(opens.dropFirst()), budgetP95: 120, context: context)
        }
        Self.reportTyping(run, "type.idle", stalls: run.stalls(inSteps: [1]), context: context)
        Self.reportTyping(run, "type.long", stalls: run.stalls(inSteps: [2]), context: context)
        Self.reportTyping(run, "type.mentions", stalls: run.stalls(inSteps: [3]), context: context)
        Self.reportTyping(run, "type.scrolled", stalls: run.stalls(inSteps: [4]), context: context)
        Self.reportTyping(run, "churn", stalls: run.stalls(inSteps: [5]), context: "concurrent agent updates + " + context)
    }

    /// Runs the split 2x400-item open, reopen, scroll, typing, and sustained multi-agent churn
    /// workload with the macOS `NSTableView` virtualized transcript flag (`PU_VIRTUAL_TRANSCRIPT=1`).
    @MainActor
    func testLongChatVirtualTranscriptPerf() throws {
        let snapshot = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "PerfLongChat", withExtension: "json"),
            "PerfLongChat.json is missing from the UI test bundle")
        let steps = [
            "/workspace:ws-\(Self.longChat)|nav.chat.content",
            "@type-idle|type.idle.done",
            "@type-long|type.long.done",
            "@type-mentions|type.mentions.done",
            "@type-scrolled|type.scrolled.done",
            "@sustained-churn|churn.done",
            "@scroll|scroll.done",
            "/workspace:ws-\(Self.liveAgents[0])|nav.switch",
            "/workspace:ws-\(Self.longChat)|nav.chat.content",
        ]
        let run = try runScript(
            steps: steps, streamingAll: false,
            environment: [
                "PP_PERF_LONG_CHAT": snapshot.path,
                "PP_PERF_SPLIT_LONG_CHAT": "1",
                "PU_VIRTUAL_TRANSCRIPT": "1",
            ])
        let context = "virtualized split 2x400-item chat, reference load \(run.load)"
        let opens = run.values["nav.chat.content"] ?? []
        if let first = opens.first {
            Self.report("nav.chat.virtual.firstOpen", [first], budgetP95: 150, context: context)
        }
        if opens.count >= 2 {
            Self.report("nav.chat.virtual.reopen", Array(opens.dropFirst()), budgetP95: 80, context: context)
        }
        Self.reportTyping(run, "type.idle", stalls: run.stalls(inSteps: [1]), context: context)
        Self.reportTyping(run, "type.long", stalls: run.stalls(inSteps: [2]), context: context)
        Self.reportTyping(run, "type.mentions", stalls: run.stalls(inSteps: [3]), context: context)
        Self.reportTyping(run, "type.scrolled", stalls: run.stalls(inSteps: [4]), context: context)
        Self.reportTyping(run, "churn", stalls: run.stalls(inSteps: [5]), context: "concurrent agent updates + " + context)
        Self.reportScroll(run, "scroll", stalls: run.stalls(inSteps: [6]), context: context)
    }

    private static func reportTyping(_ run: ScriptRun, _ kind: String, stalls: [Double], context: String) {
        let commits = (run.values[kind + ".keystroke"] ?? []).sorted()
        let cpus = (run.values[kind + ".keystroke.cpu"] ?? []).sorted()
        XCTAssertFalse(commits.isEmpty, "No \(kind).keystroke samples")
        print(String(
            format: "PERF chat.%@.commit n=%d p50=%.2fms p95=%.2fms p99=%.2fms max=%.2fms (%@)",
            kind, commits.count,
            PerfUITests.percentile(commits, 0.50), PerfUITests.percentile(commits, 0.95),
            PerfUITests.percentile(commits, 0.99), commits.last ?? 0, context))
        if !cpus.isEmpty {
            print(String(
                format: "PERF chat.%@.cpu n=%d p50=%.2fms p95=%.2fms p99=%.2fms max=%.2fms",
                kind, cpus.count,
                PerfUITests.percentile(cpus, 0.50), PerfUITests.percentile(cpus, 0.95),
                PerfUITests.percentile(cpus, 0.99), cpus.last ?? 0))
        }
        let textViews = Int(run.values[kind + ".mountedTextViews"]?.last ?? 0)
        let cells = Int(run.values[kind + ".mountedCells"]?.last ?? 0)
        let rss = run.values[kind + ".rssMB"]?.last ?? 0
        print(String(
            format: "PERF chat.%@.runtime mountedTextViews=%d mountedCells=%d rssMB=%.1f",
            kind, textViews, cells, rss))
        reportStalls(stalls, over: 16, budget: nil, context: "during \(kind)")
        let countPrefix = kind + ".count."
        let counts = run.values.filter { $0.key.hasPrefix(countPrefix) }
            .map { (String($0.key.dropFirst(countPrefix.count)), $0.value.last ?? 0) }
            .sorted { $0.1 > $1.1 }
            .map { name, value in
                let ms = run.values[kind + ".ms." + name]?.last
                if let ms { return String(format: "%@=%.0f (%.1fms)", name, value, ms) }
                return String(format: "%@=%.0f", name, value)
            }
        print("PERF chat.\(kind).evaluations " + (counts.isEmpty ? "none" : counts.joined(separator: " ")))
    }

    /// Six quick scroll gestures over the long chat's transcript, driven in the app one scroll
    /// event per frame (`kind` is `scroll`, or `scroll.streaming` with the last reply growing):
    /// frame intervals, hitches (a frame over 1.5 refresh intervals) and the hitch time ratio
    /// (time past each frame's deadline per second of scrolling), then how often each chat view
    /// body or scroll callback ran per frame, which names what re-evaluates while scrolling.
    private static func reportScroll(_ run: ScriptRun, _ kind: String, stalls: [Double], context: String) {
        let frames = run.values[kind + ".frame"] ?? []
        XCTAssertFalse(frames.isEmpty, "No \(kind).frame samples")
        let refresh = run.values[kind + ".refresh"]?.first ?? 1000.0 / 60
        let sorted = frames.sorted()
        let hitches = frames.filter { $0 > refresh * 1.5 }
        let late = frames.reduce(0) { $0 + max(0, $1 - refresh) }
        let seconds = frames.reduce(0, +) / 1000
        let ratio = seconds > 0 ? late / seconds : 0
        print(String(
            format: "PERF chat.%@.frame n=%d p50=%.1fms p95=%.1fms max=%.1fms refresh=%.1fms hitches=%d (NAV-7, %@)",
            kind, sorted.count, PerfUITests.percentile(sorted, 0.5), PerfUITests.percentile(sorted, 0.95), sorted.last ?? 0,
            refresh, hitches.count, context))
        print(String(
            format: "PERF chat.%@.hitchRatio %.1fms/s budget <=5ms/s: %@ (NAV-7, %d frames)",
            kind, ratio, verdict(ratio <= 5), frames.count))
        reportStalls(stalls, over: 33, budget: 0, context: "during 6 \(kind) gestures over the long chat (NAV-7)")
        let countPrefix = kind + ".count."
        let counts = run.values.filter { $0.key.hasPrefix(countPrefix) }
            .map { (String($0.key.dropFirst(countPrefix.count)), $0.value.last ?? 0) }
            .sorted { $0.1 > $1.1 }
            .map { String(format: "%@=%.0f (%.2f/frame)", $0.0, $0.1, $0.1 / Double(max(1, frames.count))) }
        print("PERF chat.\(kind).evaluations " + (counts.isEmpty ? "none" : counts.joined(separator: " ")))
    }

    // MARK: - Script

    @MainActor
    private func runScript(streamingAll: Bool) throws -> ScriptRun {
        let steps = (Self.firstOpens + Self.switches).map { "/workspace:ws-\($0)|" + Self.awaits.joined(separator: "+") }
        return try runScript(steps: steps, streamingAll: streamingAll)
    }

    /// Launches the fixture once to build its repositories, then again with the script, sleeps
    /// through the script without touching the app, and reads what it recorded.
    @MainActor
    private func runScript(steps: [String], streamingAll: Bool, environment: [String: String] = [:]) throws -> ScriptRun {
        let app = XCUIApplication()
        app.launchEnvironment["PP_PERF_FIXTURE"] = UUID().uuidString
        if streamingAll { app.launchEnvironment["PP_PERF_STREAMING"] = "all" }
        app.launchEnvironment.merge(environment) { _, new in new }
        addTeardownBlock { app.terminate() }

        // Setup, outside the measurement: the first launch builds the fixture's repositories.
        app.launch()
        _ = app.staticTexts["perf-probe-counts"].waitForExistence(timeout: 120)
        waitForCount(app, "launch.firstTerminal", timeout: 120)
        app.terminate()

        app.launchEnvironment["PP_PERF_SCRIPT"] = steps.joined(separator: ",")
        let doneFile = PerfUITests.scriptDoneFile()
        app.launchEnvironment["PP_PERF_DONE_FILE"] = doneFile
        defer { try? FileManager.default.removeItem(atPath: doneFile) }
        app.launch()
        // Off the app's main thread until the script is done (see `PerfUITests.scriptDoneFile`).
        XCTAssertTrue(
            PerfUITests.waitForScriptDone(doneFile, timeout: 8 + Double(steps.count) + 240),
            "The perf script did not finish")

        let label = PerfUITests.text(of: app.staticTexts["perf-probe-counts"])
        let counts = PerfUITests.counts(label)
        XCTAssertEqual(counts["script.steps"], steps.count)
        let missed = label.split(separator: "|").first { $0.hasPrefix("script.missed=") } ?? ""
        XCTAssertEqual(counts["script.misses"], 0, "A scripted navigation did not land (step:awaited:first responder) \(missed)")
        let report = PerfUITests.text(of: app.staticTexts["perf-probe-report"])
        return ScriptRun(values: PerfUITests.values(report), load: Self.load(report))
    }

    @MainActor
    private func waitForCount(
        _ app: XCUIApplication, _ name: String, timeout: TimeInterval, file: StaticString = #filePath, line: UInt = #line
    ) {
        let probe = app.staticTexts["perf-probe-counts"]
        let deadline = Date().addingTimeInterval(timeout)
        var last = ""
        while Date() < deadline {
            if probe.exists {
                last = PerfUITests.text(of: probe)
                if PerfUITests.counts(last)[name, default: 0] >= 1 { return }
            }
            Thread.sleep(forTimeInterval: 3)
        }
        XCTFail("\(name) never recorded: \(last)", file: file, line: line)
    }

    /// What one script run recorded, split into its first opens and its switches.
    struct ScriptRun {
        let values: [String: [Double]]
        let load: String

        private static var firstOpenSteps: Range<Int> { 0..<NavPerfUITests.firstOpens.count }
        private static var stepCount: Int { NavPerfUITests.firstOpens.count + NavPerfUITests.switches.count }

        /// One sample per step: the last `stepCount` are the script's, in step order.
        private func perStep(_ name: String) -> [Double] {
            Array((values[name] ?? []).suffix(Self.stepCount))
        }

        func firstOpens(_ name: String) -> [Double] {
            let samples = perStep(name)
            XCTAssertEqual(samples.count, Self.stepCount, "One \(name) per step")
            return Array(samples.prefix(NavPerfUITests.firstOpens.count))
        }

        func switches(_ name: String) -> [Double] {
            let samples = perStep(name)
            XCTAssertEqual(samples.count, Self.stepCount, "One \(name) per step")
            return Array(samples.suffix(NavPerfUITests.switches.count))
        }

        /// Values of a record noted with its step, for the steps in `range`.
        private func inSteps(_ name: String, _ range: Range<Int>) -> [Double] {
            inSteps(name, Set(range))
        }

        private func inSteps(_ name: String, _ steps: Set<Int>) -> [Double] {
            let samples = values[name] ?? []
            let noted = (values[name + ".step"] ?? []).map { Int($0) }
            return zip(samples, noted).filter { steps.contains($0.1) }.map(\.0)
        }

        func stalls(inSteps steps: Set<Int>) -> [Double] { inSteps("main.stall", steps) }

        var firstOpenStalls: [Double] { inSteps("main.stall", Self.firstOpenSteps) }
        var switchStalls: [Double] { inSteps("main.stall", Self.firstOpenSteps.upperBound..<Self.stepCount) }
        var firstOpenSpinners: [Double] { inSteps("nav.terminal.spinner", Self.firstOpenSteps) }
    }

    // MARK: - Report

    private static func load(_ report: String) -> String {
        guard let field = report.split(separator: ";").first(where: { $0.hasPrefix("load=") }) else { return "" }
        let numbers = field.dropFirst("load=".count).split(separator: ",")
        guard numbers.count == 4 else { return "" }
        return "(projects=\(numbers[0]) rows=\(numbers[1]) live=\(numbers[2]) streaming=\(numbers[3]))"
    }

    private static func report(_ name: String, _ samples: [Double], budgetP95: Double, context: String) {
        XCTAssertFalse(samples.isEmpty, "No \(name) samples")
        let sorted = samples.sorted()
        let p95 = PerfUITests.percentile(sorted, 0.95)
        print(String(
            format: "PERF %@ n=%d p50=%.1fms p95=%.1fms max=%.1fms budget p95<=%.0fms: %@ (%@)",
            name, sorted.count, PerfUITests.percentile(sorted, 0.5), p95, sorted.last ?? 0, budgetP95,
            verdict(p95 <= budgetP95), context))
    }

    /// Main-thread stalls longer than `threshold` ms, against a budget on their count. The
    /// over-16ms count is printed as well only when the threshold is not 16.
    private static func reportStalls(_ stalls: [Double], over threshold: Double, budget: Int?, context: String) {
        let over = stalls.filter { $0 > threshold }.count
        let budgetText = budget.map { " budget \($0): " + verdict(over <= $0) } ?? ""
        let also = threshold == 16 ? "" : " over16ms=\(stalls.filter { $0 > 16 }.count)"
        print(String(
            format: "PERF main.stall over%.0fms=%d%@ max=%.1fms%@ (%@)",
            threshold, over, also, stalls.max() ?? 0, budgetText, context))
    }

    private static func verdict(_ met: Bool) -> String { met ? "met" : "OVER" }
}

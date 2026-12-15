import XCTest

/// Performance budgets measured in CI (PERF-MEASURE-2, Goals and Audit Part 2.1): launch, then
/// workspace switches, then worktree clicks, against the reference load in `PerfFixture`
/// (15 projects, about 100 sidebar rows, 5 live agents, 2 streaming).
///
/// The numbers are in-app signpost time only. Navigation is driven inside the app by the
/// fixture's script (`PP_PERF_SCRIPT`): each step selects a sidebar row through the same
/// selection change a click makes and waits for its intervals before the next. While it runs
/// this test sends no events and makes no accessibility queries; macOS answers those on the
/// app's main thread, and XCUITest clicks with their idle waits measured as 1–2s of main-thread
/// time inside each interval when the tests clicked rows themselves.
///
/// Each test records `XCTOSSignpostMetric`s (printed from the result bundle by the CI step
/// "Report perf metrics") and prints the app's per-interval milliseconds as `PERF …` lines.
final class PerfUITests: XCTestCase {
    /// The live workspaces, near the top of the sidebar.
    private let liveAgents = ["ag-perf-01", "ag-perf-01-a", "ag-perf-01-b", "ag-perf-02", "ag-perf-02-a"]
    /// Workspaces not opened at launch, for first visits.
    private let unopenedAgents = ["ag-perf-02-b", "ag-perf-03", "ag-perf-03-a", "ag-perf-03-b", "ag-perf-04"]
    private let worktrees = ["wt-01-a", "wt-01-b", "wt-02-a", "wt-02-b", "wt-03-a"]

    override func setUpWithError() throws {
        continueAfterFailure = false
        // A query walks the whole reference-load window (about a second each).
        executionTimeAllowance = 300
    }

    @MainActor
    func testLaunchPerf() throws {
        let app = fixtureApp()
        // The first launch builds the fixture's git repositories: setup, not launch.
        app.launch()
        waitFor(app, "launch.firstTerminal", atLeast: 1, timeout: 120)
        app.terminate()

        var launches: [[String: [Double]]] = []
        measure(
            metrics: [
                XCTApplicationLaunchMetric(), signpost("launch.sidebar"), signpost("launch.firstTerminal"),
            ],
            options: iterations(5)
        ) {
            app.launch()
            // Stay off the app's main thread until launch has had time to finish.
            Thread.sleep(forTimeInterval: 4)
            waitFor(app, "launch.sidebar", atLeast: 1)
            waitFor(app, "launch.firstTerminal", atLeast: 1)
            launches.append(values(app))
            app.terminate()
        }

        for name in ["launch.sidebar", "launch.firstTerminal"] {
            report(name, launches.flatMap { $0[name] ?? [] }, context: "launch, ms since process start", atLeast: 5)
        }
        report("sidebar.reload", launches.flatMap { $0["sidebar.reload"] ?? [] }, context: "launch, cost of each reload", atLeast: 1)
    }

    /// NAV-2: five terminals never opened this session.
    @MainActor
    func testFirstVisitPerf() throws {
        let steps = unopenedAgents.map {
            Step(row: "/workspace:ws-\($0)", awaits: ["nav.switch", "nav.terminal.firstPaint", "nav.files.content"])
        }
        try runScript(steps, warmUp: 0, context: "first visit to a terminal (NAV-2)")
    }

    /// NAV-1: ten switches between terminals already opened this session.
    @MainActor
    func testWorkspaceSwitchPerf() throws {
        // Open every live terminal once, then switch ten times among them.
        let warmUp = liveAgents.dropFirst() + [liveAgents[0]]
        let switches = (1...10).map { liveAgents[$0 % liveAgents.count] }
        let steps = (warmUp + switches).map {
            // A root's file listing is measured on its first load only, so switches await the terminal.
            Step(row: "/workspace:ws-\($0)", awaits: ["nav.switch"])
        }
        try runScript(steps, warmUp: warmUp.count, context: "switch to an opened terminal (NAV-1)")
    }

    /// NAV-4: five first clicks on worktree rows.
    @MainActor
    func testWorktreeClickPerf() throws {
        let steps = worktrees.map { Step(row: "/worktree:\($0)", awaits: ["nav.worktree.review"]) }
        try runScript(steps, warmUp: 0, context: "worktree click (NAV-4)")
    }

    // MARK: - Script

    private struct Step {
        let row: String
        let awaits: [String]
        var encoded: String { row + "|" + awaits.joined(separator: "+") }
    }

    /// Launches the fixture with `steps` as its script inside one measured iteration, waits for the
    /// script without touching the app, then reports every awaited interval after `warmUp` steps.
    @MainActor
    private func runScript(_ steps: [Step], warmUp: Int, context: String) throws {
        let app = fixtureApp()
        addTeardownBlock { app.terminate() }
        let names = steps.flatMap(\.awaits).reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }

        // The fixture's repositories are built on its first launch: setup, outside the measurement.
        app.launch()
        waitFor(app, "launch.firstTerminal", atLeast: 1, timeout: 120)
        app.terminate()

        app.launchEnvironment["PP_PERF_SCRIPT"] = steps.map(\.encoded).joined(separator: ",")
        let doneFile = Self.scriptDoneFile()
        app.launchEnvironment["PP_PERF_DONE_FILE"] = doneFile
        defer { try? FileManager.default.removeItem(atPath: doneFile) }
        measure(metrics: names.map(signpost), options: iterations(1)) {
            // `measure` runs this more than once (a warm-up first): a file left by the last run
            // would end this run's wait at once.
            try? FileManager.default.removeItem(atPath: doneFile)
            app.launch()
            waitForScript(app, doneFile: doneFile, steps: steps.count)
        }

        let counts = Self.counts(Self.text(of: app.staticTexts["perf-probe-counts"]))
        let misses = counts["script.misses", default: 0]
        print("PERF script steps=\(counts["script.steps", default: 0]) misses=\(misses) (\(context))")
        let measured = steps.count - warmUp
        let values = values(app)
        for name in names {
            let awaited = steps.dropFirst(warmUp).filter { $0.awaits.contains(name) }.count
            let samples = Array((values[name] ?? []).suffix(awaited))
            // Every step the script drove and confirmed contributes one sample.
            report(name, samples, context: context, app: app, atLeast: max(1, min(awaited, measured) - misses))
        }
        reportReloads(values, perNavigation: steps.count)
    }

    /// Waits for the script without touching the app (see `scriptDoneFile`).
    @MainActor
    private func waitForScript(
        _ app: XCUIApplication, doneFile: String, steps: Int, file: StaticString = #filePath, line: UInt = #line
    ) {
        if !Self.waitForScriptDone(doneFile, timeout: 6 + Double(steps) + 240) {
            XCTFail("The perf script did not finish: \(Self.text(of: app.staticTexts["perf-probe-counts"]))", file: file, line: line)
        }
    }

    /// A path for the app to write its counts to when its script ends (`PP_PERF_DONE_FILE`).
    /// A test waits for the file instead of querying the app while the script runs: macOS
    /// answers an accessibility query on the app's main thread, and with a long chat on screen
    /// each takes seconds, stalling the frames the script measures and, under a slow runner,
    /// running a step past its deadline (MESH-ISSUE.62).
    static func scriptDoneFile() -> String {
        (NSTemporaryDirectory() as NSString).appendingPathComponent("pp-perf-done-\(UUID().uuidString)")
    }

    /// Whether the script's done file appeared within `timeout`; polls the file system only.
    static func waitForScriptDone(_ path: String, timeout: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if FileManager.default.fileExists(atPath: path) { return true }
            Thread.sleep(forTimeInterval: 0.5)
        }
        return false
    }

    // MARK: - Fixture

    @MainActor
    private func fixtureApp() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment["PP_PERF_FIXTURE"] = UUID().uuidString
        return app
    }

    private func signpost(_ name: String) -> XCTOSSignpostMetric {
        XCTOSSignpostMetric(subsystem: "dev.purepoint.perf", category: "PointsOfInterest", name: name)
    }

    private func iterations(_ count: Int) -> XCTMeasureOptions {
        let options = XCTMeasureOptions()
        options.iterationCount = count
        return options
    }

    // MARK: - Probe

    /// Waits until the app has recorded `name` at least `count` times.
    @MainActor
    private func waitFor(
        _ app: XCUIApplication, _ name: String, atLeast count: Int, timeout: TimeInterval = 20,
        file: StaticString = #filePath, line: UInt = #line
    ) {
        let probe = app.staticTexts["perf-probe-counts"]
        let deadline = Date().addingTimeInterval(timeout)
        var last = ""
        while Date() < deadline {
            if probe.exists {
                last = Self.text(of: probe)
                if Self.counts(last)[name, default: 0] >= count { return }
            }
            Thread.sleep(forTimeInterval: 0.5)
        }
        XCTFail("\(name) was recorded fewer than \(count) times: \(last)", file: file, line: line)
    }

    /// Every millisecond value the app has recorded, by interval name.
    @MainActor
    private func values(_ app: XCUIApplication) -> [String: [Double]] {
        let probe = app.staticTexts["perf-probe-report"]
        guard probe.waitForExistence(timeout: 5) else { return [:] }
        return Self.values(Self.text(of: probe))
    }

    @MainActor
    private func load(_ app: XCUIApplication) -> String {
        let probe = app.staticTexts["perf-probe-report"]
        guard probe.exists, let field = Self.text(of: probe).split(separator: ";").first(where: { $0.hasPrefix("load=") })
        else { return "" }
        let numbers = field.dropFirst("load=".count).split(separator: ",")
        guard numbers.count == 4 else { return "" }
        return "projects=\(numbers[0]) rows=\(numbers[1]) live=\(numbers[2]) streaming=\(numbers[3])"
    }

    /// A macOS static text carries its string as its value; fall back to the label.
    @MainActor
    static func text(of element: XCUIElement) -> String {
        if let value = element.value as? String, !value.isEmpty { return value }
        return element.label
    }

    static func counts(_ label: String) -> [String: Int] {
        var counts: [String: Int] = [:]
        for field in label.split(separator: "|") {
            let parts = field.split(separator: "=")
            if parts.count == 2, let value = Int(parts[1]) { counts[String(parts[0])] = value }
        }
        return counts
    }

    static func values(_ label: String) -> [String: [Double]] {
        var values: [String: [Double]] = [:]
        for field in label.split(separator: ";") {
            let parts = field.split(separator: "=", maxSplits: 1)
            guard parts.count == 2, parts[0] != "load" else { continue }
            values[String(parts[0])] = parts[1].split(separator: ",").compactMap { Double($0) }
        }
        return values
    }

    // MARK: - Report

    /// One `PERF` line per interval, read by the point guard from the CI log.
    @MainActor
    private func report(
        _ name: String, _ samples: [Double], context: String, app: XCUIApplication? = nil, atLeast minimum: Int
    ) {
        XCTAssertGreaterThanOrEqual(samples.count, minimum, "Too few \(name) samples")
        guard !samples.isEmpty else { return }
        let sorted = samples.sorted()
        let load = app.map { " " + self.load($0) } ?? ""
        print(String(
            format: "PERF %@ n=%d p50=%.1fms p95=%.1fms max=%.1fms (%@%@)",
            name, sorted.count, Self.percentile(sorted, 0.50), Self.percentile(sorted, 0.95), sorted.last ?? 0,
            context, load))
    }

    private func reportReloads(_ values: [String: [Double]], perNavigation navigations: Int) {
        let reloads = values["sidebar.reload"] ?? []
        print(String(
            format: "PERF sidebar.reload total=%d over launch + %d navigations, cost p50=%.2fms p95=%.2fms",
            reloads.count, navigations, Self.percentile(reloads.sorted(), 0.50), Self.percentile(reloads.sorted(), 0.95)))
    }

    /// Nearest-rank percentile of sorted samples.
    static func percentile(_ sorted: [Double], _ fraction: Double) -> Double {
        guard !sorted.isEmpty else { return 0 }
        let rank = Int((fraction * Double(sorted.count)).rounded(.up))
        return sorted[min(max(rank, 1), sorted.count) - 1]
    }
}

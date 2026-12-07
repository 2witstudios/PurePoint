import XCTest

/// Performance budgets measured in CI (PERF-MEASURE-2, Goals and Audit Part 2.1): launch, then
/// workspace switches, then worktree clicks, against the reference load in `PerfFixture`
/// (15 projects, about 100 sidebar rows, 5 live agents, 2 streaming).
///
/// Each test records `XCTOSSignpostMetric`s for the app's `dev.purepoint.perf` intervals (the
/// CI step "Report perf metrics" prints them from the result bundle) and prints the app's own
/// milliseconds for the same intervals as `PERF …` lines. XCTest allows one `measure` per test,
/// so the script is split: launch; 5 first visits to terminals; 10 switches between terminals
/// already opened; 5 worktree clicks.
final class PerfUITests: XCTestCase {
    /// The live workspaces, near the top of the sidebar.
    private let liveAgents = ["ag-perf-01", "ag-perf-01-a", "ag-perf-01-b", "ag-perf-02", "ag-perf-02-a"]
    /// Workspaces not opened at launch, for first visits.
    private let unopenedAgents = ["ag-perf-02-b", "ag-perf-03", "ag-perf-03-a", "ag-perf-03-b", "ag-perf-04"]
    private let worktrees = ["wt-01-a", "wt-01-b", "wt-02-a", "wt-02-b", "wt-03-a"]

    override func setUpWithError() throws {
        continueAfterFailure = false
        // Every query walks the whole window's accessibility tree at the reference load
        // (about a second each), so these tests need CI's maximum allowance.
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
            waitFor(app, "launch.sidebar", atLeast: 1)
            waitFor(app, "launch.firstTerminal", atLeast: 1)
            launches.append(values(app))
            app.terminate()
        }

        for name in ["launch.sidebar", "launch.firstTerminal"] {
            report(name, launches.flatMap { $0[name] ?? [] }, context: "launch, ms since process start")
        }
        report("sidebar.reload", launches.flatMap { $0["sidebar.reload"] ?? [] }, context: "launch, cost of each reload")
    }

    @MainActor
    func testFirstVisitPerf() throws {
        let app = launchedFixture()
        let before = values(app)
        var visits = 0

        measure(
            metrics: [signpost("nav.switch"), signpost("nav.terminal.firstPaint"), signpost("nav.files.content")],
            options: iterations(5)
        ) {
            let agent = unopenedAgents[visits % unopenedAgents.count]
            visits += 1
            click(workspaceRow(app, agent: agent))
            waitFor(app, "nav.switch", atLeast: count(before, "nav.switch") + visits)
            waitFor(app, "nav.terminal.firstPaint", atLeast: count(before, "nav.terminal.firstPaint") + visits)
            waitFor(app, "nav.files.content", atLeast: count(before, "nav.files.content") + visits)
        }

        let after = values(app)
        report("nav.switch", added(before, after, "nav.switch"), context: "first visit to a terminal (NAV-2)", app: app)
        report("nav.terminal.firstPaint", added(before, after, "nav.terminal.firstPaint"), context: "first visit", app: app)
        report("nav.files.content", added(before, after, "nav.files.content"), context: "first visit", app: app)
        reportReloads(before, after, perNavigation: visits)
    }

    @MainActor
    func testWorkspaceSwitchPerf() throws {
        let app = launchedFixture()
        // Open every live terminal once, so each measured switch is to one already opened (NAV-1).
        for agent in liveAgents.dropFirst() + [liveAgents[0]] {
            let switched = count(values(app), "nav.switch")
            click(workspaceRow(app, agent: agent))
            waitFor(app, "nav.switch", atLeast: switched + 1)
        }
        let before = values(app)
        var switches = 0

        measure(metrics: [signpost("nav.switch"), signpost("nav.files.content")], options: iterations(10)) {
            let agent = liveAgents[(switches + 1) % liveAgents.count]
            switches += 1
            click(workspaceRow(app, agent: agent))
            waitFor(app, "nav.switch", atLeast: count(before, "nav.switch") + switches)
            waitFor(app, "nav.files.content", atLeast: count(before, "nav.files.content") + switches)
        }

        let after = values(app)
        report("nav.switch", added(before, after, "nav.switch"), context: "switch to an opened terminal (NAV-1)", app: app)
        report("nav.files.content", added(before, after, "nav.files.content"), context: "switch (NAV-3)", app: app)
        reportReloads(before, after, perNavigation: switches)
    }

    @MainActor
    func testWorktreeClickPerf() throws {
        let app = launchedFixture()
        let before = values(app)
        var clicks = 0

        measure(metrics: [signpost("nav.worktree.review")], options: iterations(5)) {
            let worktree = worktrees[clicks % worktrees.count]
            clicks += 1
            click(row(app, endingWith: "/worktree:\(worktree)"))
            waitFor(app, "nav.worktree.review", atLeast: count(before, "nav.worktree.review") + clicks)
        }

        let after = values(app)
        report("nav.worktree.review", added(before, after, "nav.worktree.review"), context: "worktree click (NAV-4)", app: app)
        reportReloads(before, after, perNavigation: clicks)
    }

    // MARK: - Fixture

    @MainActor
    private func fixtureApp() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment["PP_PERF_FIXTURE"] = UUID().uuidString
        return app
    }

    /// Launched, with the restored terminal showing output.
    @MainActor
    private func launchedFixture() -> XCUIApplication {
        let app = fixtureApp()
        app.launch()
        addTeardownBlock { app.terminate() }
        waitFor(app, "launch.firstTerminal", atLeast: 1, timeout: 120)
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

    @MainActor
    private func workspaceRow(_ app: XCUIApplication, agent: String) -> XCUIElement {
        row(app, endingWith: "/workspace:ws-\(agent)")
    }

    @MainActor
    private func row(_ app: XCUIApplication, endingWith suffix: String) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH 'sidebar-row:' AND identifier ENDSWITH %@", suffix))
            .firstMatch
    }

    @MainActor
    private func click(_ element: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(element.waitForExistence(timeout: 10), "No sidebar row \(element)", file: file, line: line)
        XCTAssertTrue(element.isHittable, "Sidebar row is off screen: \(element)", file: file, line: line)
        element.click()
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
            Thread.sleep(forTimeInterval: 0.05)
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

    private func count(_ values: [String: [Double]], _ name: String) -> Int {
        values[name]?.count ?? 0
    }

    private func added(_ before: [String: [Double]], _ after: [String: [Double]], _ name: String) -> [Double] {
        Array((after[name] ?? []).dropFirst(count(before, name)))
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
    private func report(_ name: String, _ samples: [Double], context: String, app: XCUIApplication? = nil) {
        XCTAssertFalse(samples.isEmpty, "No \(name) samples")
        let sorted = samples.sorted()
        let load = app.map { " " + self.load($0) } ?? ""
        print(String(
            format: "PERF %@ n=%d p50=%.1fms p95=%.1fms max=%.1fms (%@%@)",
            name, sorted.count, Self.percentile(sorted, 0.50), Self.percentile(sorted, 0.95), sorted.last ?? 0,
            context, load))
    }

    private func reportReloads(_ before: [String: [Double]], _ after: [String: [Double]], perNavigation navigations: Int) {
        let reloads = added(before, after, "sidebar.reload")
        print(String(
            format: "PERF sidebar.reload per-navigation=%.1f total=%d cost-p95=%.2fms",
            Double(reloads.count) / Double(max(navigations, 1)), reloads.count,
            Self.percentile(reloads.sorted(), 0.95)))
    }

    /// Nearest-rank percentile of sorted samples.
    static func percentile(_ sorted: [Double], _ fraction: Double) -> Double {
        guard !sorted.isEmpty else { return 0 }
        let rank = Int((fraction * Double(sorted.count)).rounded(.up))
        return sorted[min(max(rank, 1), sorted.count) - 1]
    }
}

#if os(macOS) && DEBUG
import AppKit
import SwiftUI

/// The reference load from the performance goals (15 projects, about 100 sidebar rows, 5 live
/// agents, 2 of them streaming) in the real window, for the perf UI tests
/// (`purepoint-macosUITests/PerfUITests.swift`). Set `PP_PERF_FIXTURE` to a UUID.
///
/// No daemon runs: projects are offline, and each terminal attaches to an in-process stream that
/// answers like the daemon's attach (a replayed screen, then live output for the streaming
/// agents). Projects and worktrees are real git repositories under the app's temporary
/// directory, so the Files and review panels run their real git reads.
@MainActor
struct PerfFixture {
    nonisolated static let projectCount = 15
    /// The live agents, in sidebar order: two roots and three worktrees near the top.
    static let liveAgents = ["ag-perf-01", "ag-perf-01-a", "ag-perf-01-b", "ag-perf-02", "ag-perf-02-a"]
    /// Two streaming agents at the reference load; `PP_PERF_STREAMING=all` streams every live
    /// agent (PERF-NAV-6: switches with 5 streaming).
    static let streamingAgents: Set<String> =
        ProcessInfo.processInfo.environment["PP_PERF_STREAMING"] == "all"
        ? Set(liveAgents) : ["ag-perf-01-b", "ag-perf-02-a"]
    /// With `PP_PERF_LONG_CHAT` set to a conversation snapshot's path (the UI tests'
    /// `PerfLongChat.json`, 400 items scrubbed from a real Claude session), project 03's root
    /// agent is a live chat showing it (PERF-NAV-7: open and switch to a long chat).
    static let longChatAgent = "ag-perf-03"
    static let longChatPath = ProcessInfo.processInfo.environment["PP_PERF_LONG_CHAT"].flatMap { $0.isEmpty ? nil : $0 }

    let root: URL
    var defaults: UserDefaults { UserDefaults(suiteName: root.lastPathComponent) ?? .standard }

    static var current: Self? {
        guard let value = ProcessInfo.processInfo.environment["PP_PERF_FIXTURE"], let id = UUID(uuidString: value)
        else { return nil }
        // Only the ID crosses from the test: the app keeps its repositories in its own temporary directory.
        return Self(root: FileManager.default.temporaryDirectory.appendingPathComponent("pp-perf-\(id)"))
    }

    nonisolated static func projectName(_ index: Int) -> String { String(format: "%02d", index) }

    /// Worktrees `a` and `b` hold one agent each; projects 6–15 add an empty `c` row.
    nonisolated static func worktreeSuffixes(project index: Int) -> [String] {
        index >= 6 ? ["a", "b", "c"] : ["a", "b"]
    }

    func install(appState: AppState, registry: WorkspaceRegistry, viewCache: TerminalViewCache) {
        Self.prepareRepositories(root: root)
        PerfFixtureProbe.shared.start()
        let steps = PerfScriptStep.fromEnvironment()
        if !steps.isEmpty { Task { await PerfScript.run(steps) } }
        viewCache.agentLookup = { [weak appState] agentId in appState?.agent(byId: agentId) }
        viewCache.clientForAgent = { agentId in
            DaemonClient(transport: PerfFixtureAttachTransport(
                agentId: agentId, streaming: Self.streamingAgents.contains(agentId)))
        }

        var projects: [ProjectState] = []
        for index in 1...Self.projectCount {
            let name = Self.projectName(index)
            let projectRoot = Self.projectURL(root, index).path
            let project = DaemonEndpoint.$transportOverride.withValue({ _ in OfflineFixtureTransport() }) {
                ProjectState(projectRoot: projectRoot, service: DaemonWorkspaceService(), registry: registry)
            }
            let worktrees = Self.worktreeSuffixes(project: index).map { suffix -> WorktreeModel in
                let id = "wt-\(name)-\(suffix)"
                let agents = suffix == "c" ? [] : [agent("ag-perf-\(name)-\(suffix)", worktree: id)]
                return WorktreeModel(
                    id: id, name: "Perf worktree \(name)-\(suffix)", path: Self.worktreeURL(root, index, suffix).path,
                    branch: "perf/\(id)", status: "active", agents: agents, baseBranch: "main")
            }
            project.appState = appState
            project.rootAgents = [agent("ag-perf-\(name)", worktree: nil)]
            project.worktrees = worktrees
            project.markWorktreesLoadedForTesting()
            projects.append(project)
        }
        appState.projects = projects
        appState.activeProjectRoot = projects.first?.projectRoot
        Self.installLongChat()
        for project in projects {
            registry.reconcile(projectRoot: project.projectRoot, rootAgents: project.rootAgents, worktrees: project.worktrees)
        }
        // Launch restores the first live workspace, like a relaunch restores the last one.
        let workspaceId = registry.workspaceId(forAgent: Self.liveAgents[0])
        DispatchQueue.main.async { appState.pendingSelectWorkspaceId = workspaceId }
    }

    private func agent(_ id: String, worktree: String?) -> AgentModel {
        let chat = id == Self.longChatAgent && Self.longChatPath != nil
        let live = Self.liveAgents.contains(id) || chat
        var agent = AgentModel(
            id: id, name: "Perf " + id.replacingOccurrences(of: "ag-perf-", with: ""), agentType: "claude",
            status: live ? .running : .broken, prompt: "", startedAt: "",
            signal: Self.streamingAgents.contains(id) ? Self.workingSignal(agentId: id, worktreeId: worktree) : nil)
        agent.isChat = chat
        return agent
    }

    /// The long chat's conversation, installed before any pane subscribes. Its offline project
    /// has no daemon, so the subscription never replaces it.
    private static func installLongChat() {
        guard let path = longChatPath else { return }
        guard let data = FileManager.default.contents(atPath: path),
            let snapshot = try? JSONDecoder().decode(ConversationSnapshot.self, from: data)
        else {
            NSLog("PP_PERF_LONG_CHAT: no conversation snapshot at %@", path)
            return
        }
        AgentConversationStore.shared.conversation(for: longChatAgent).installFixtureSnapshot(snapshot)
    }

    /// One streamed chunk: the long chat's last reply grows by a few words, in a new revision.
    static func growLongChat() {
        let conversation = AgentConversationStore.shared.conversation(for: longChatAgent)
        guard var snapshot = conversation.snapshot,
            let index = snapshot.items.lastIndex(where: { if case .assistantMessage = $0.body { true } else { false } }),
            case .assistantMessage(let text) = snapshot.items[index].body
        else { return }
        snapshot.items[index].body = .assistantMessage(text: text + " streamed words arrive")
        snapshot.revision += 1
        conversation.installFixtureSnapshot(snapshot)
    }

    private static func workingSignal(agentId: String, worktreeId: String?) -> AgentSignalSnapshot? {
        let snapshot: [String: Any] = [
            "schema_version": 1,
            "identity": [
                "agent_id": agentId, "worktree_id": worktreeId.map { $0 as Any } ?? NSNull(), "launch_id": "perf-fixture",
                "generation": 1,
                "native_session_id": "perf-\(agentId)",
            ],
            "activity": "working", "pending_attention": [] as [Any],
            "observation": ["state": "live"],
        ]
        guard JSONSerialization.isValidJSONObject(snapshot),
            let data = try? JSONSerialization.data(withJSONObject: snapshot)
        else { return nil }
        return try? JSONDecoder().decode(AgentSignalSnapshot.self, from: data)
    }

    private nonisolated static func projectURL(_ root: URL, _ index: Int) -> URL {
        root.appendingPathComponent("project-\(projectName(index))")
    }

    private nonisolated static func worktreeURL(_ root: URL, _ index: Int, _ suffix: String) -> URL {
        projectURL(root, index).appendingPathComponent(".pu/worktrees/wt-\(projectName(index))-\(suffix)")
    }

    /// One repository per project with a branch worktree per agent row, each with a committed and
    /// an uncommitted change. Made once per fixture ID, before any launch the tests measure.
    private nonisolated static func prepareRepositories(root: URL) {
        let ready = root.appendingPathComponent(".perf-ready")
        guard !FileManager.default.fileExists(atPath: ready.path) else { return }
        try? FileManager.default.removeItem(at: root)
        let script = """
            set -e
            git init -q -b main
            mkdir -p src
            i=1
            while [ $i -le 40 ]; do printf 'let value%d = %d\\n' $i $i > src/File$i.swift; i=$((i+1)); done
            printf '.pu/\\n' > .gitignore
            git add -A
            git -c user.name=PurePoint -c user.email=perf@purepoint.invalid -c commit.gpgsign=false commit -q -m fixture
            for wt in $PERF_WORKTREES; do
              git worktree add -q -b "perf/$wt" ".pu/worktrees/$wt"
              printf '// changed on %s\\n' "$wt" >> ".pu/worktrees/$wt/src/File1.swift"
              git -C ".pu/worktrees/$wt" -c user.name=PurePoint -c user.email=perf@purepoint.invalid \
                -c commit.gpgsign=false commit -q -am "change on $wt"
              printf '// uncommitted\\n' >> ".pu/worktrees/$wt/src/File2.swift"
            done
            for wt in $PERF_EMPTY_WORKTREES; do mkdir -p ".pu/worktrees/$wt"; done
            printf '// uncommitted\\n' >> src/File3.swift
            """
        let jobs = (1...projectCount).map { index -> (URL, [String: String]) in
            let name = projectName(index)
            let suffixes = worktreeSuffixes(project: index)
            var environment = ProcessInfo.processInfo.environment
            environment["PERF_WORKTREES"] = suffixes.filter { $0 != "c" }.map { "wt-\(name)-\($0)" }.joined(separator: " ")
            environment["PERF_EMPTY_WORKTREES"] = suffixes.filter { $0 == "c" }.map { "wt-\(name)-\($0)" }.joined(separator: " ")
            return (projectURL(root, index), environment)
        }
        DispatchQueue.concurrentPerform(iterations: jobs.count) { index in
            let (directory, environment) = jobs[index]
            try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/sh")
            process.arguments = ["-c", script]
            process.currentDirectoryURL = directory
            process.environment = environment
            process.standardOutput = FileHandle.nullDevice
            guard (try? process.run()) != nil else { return }
            process.waitUntilExit()
        }
        FileManager.default.createFile(atPath: ready.path, contents: nil)
    }
}

/// What the perf UI tests wait on: every interval the app has recorded, by name, with its
/// milliseconds. Shown in the fixture window only.
@MainActor
@Observable
final class PerfFixtureProbe {
    static let shared = PerfFixtureProbe()
    private(set) var durations: [String: [Double]] = [:]
    private var started = false

    func start() {
        guard !started else { return }
        started = true
        AppPerf.recorder.observe { name, milliseconds in
            Task { @MainActor in PerfFixtureProbe.shared.record(name.rawValue, milliseconds) }
        }
    }

    fileprivate func record(_ name: String, _ milliseconds: Double) {
        durations[name, default: []].append(milliseconds)
        if Self.stepped.contains(name) { steps[name, default: []].append(currentStep) }
    }

    /// Records that are not one per navigation (stalls, spinners) also note the script step
    /// they happened in, so a test can tell first opens from switches (PERF-NAV-1/2/6).
    private static let stepped: Set<String> = [MainThreadStallWatch.name, AppPerf.Name.navTerminalSpinner.rawValue]
    private var steps: [String: [Int]] = [:]
    /// The script step running now; -1 before the first.
    var currentStep = -1

    func count(_ name: String) -> Int { durations[name]?.count ?? 0 }

    /// Waits in process (no accessibility traffic) until `name` is recorded `count` times.
    func waitFor(_ name: String, atLeast count: Int, timeout: Duration) async -> Bool {
        let deadline = ContinuousClock.now + timeout
        while self.count(name) < count {
            guard ContinuousClock.now < deadline else { return false }
            try? await Task.sleep(for: .milliseconds(5))
        }
        return true
    }

    /// Script progress: steps finished, steps whose intervals never arrived, and done.
    var scriptSteps = 0
    var scriptMisses = 0
    var scriptDone = false
    /// Each miss as `step:awaited:first responder`, so a failing test says where it stopped.
    private var missed: [String] = []

    func noteMiss(step: Int, awaiting name: String) {
        scriptMisses += 1
        let responder = NSApp.keyWindow?.firstResponder ?? NSApp.windows.first?.firstResponder
        let panes = NSApp.windows.flatMap { window in window.contentView.map(Self.terminalPanes(in:)) ?? [] }
            .map(Self.describe).joined(separator: ",")
        missed.append("\(step):\(name):\(responder.map { String(describing: type(of: $0)) } ?? "none"):[\(panes)]")
    }

    /// Each terminal pane in the window, for a miss: which agent, whether it is in the window,
    /// shown, has its terminal, and still waits to take the keyboard.
    private static func terminalPanes(in view: NSView) -> [TerminalPaneNSView] {
        if let pane = view as? TerminalPaneNSView { return [pane] }
        return view.subviews.flatMap(terminalPanes(in:))
    }

    private static func describe(_ pane: TerminalPaneNSView) -> String {
        let flags = [
            pane.isHiddenOrHasHiddenAncestor ? "hidden" : "shown",
            pane.terminal == nil ? "noterm" : "term",
            pane.hasPendingFocus ? "pending" : "nopending",
            "last " + pane.lastFocusOutcome,
        ]
        return pane.agent.id.replacingOccurrences(of: "ag-perf-", with: "") + " " + flags.joined(separator: " ")
    }

    /// `|name=count|…|`, so a test can wait for a count, plus the script's progress.
    var counts: String {
        let names = durations.keys.sorted().map { "\($0)=\(durations[$0]?.count ?? 0)" }
        let script = ["script.steps=\(scriptSteps)", "script.misses=\(scriptMisses)", "script.done=\(scriptDone ? 1 : 0)",
                      "script.missed=\(missed.joined(separator: "+"))"]
        return "|" + (names + script).joined(separator: "|") + "|"
    }

    /// `name=ms,ms;…` with the load context, for the test to report.
    var report: String {
        let load = AppPerf.recorder.currentLoad
        let values = durations.keys.sorted().map { name in
            name + "=" + (durations[name] ?? []).map { String(format: "%.1f", $0) }.joined(separator: ",")
        }
        let stepValues = steps.keys.sorted().map { name in
            name + ".step=" + (steps[name] ?? []).map(String.init).joined(separator: ",")
        }
        return (["load=\(load.projects),\(load.sidebarRows),\(load.liveAgents),\(load.streamingAgents)"] + values
            + stepValues).joined(separator: ";")
    }
}

/// One scripted navigation: the sidebar row to select (by row-key suffix) and the intervals
/// it must record before the next step. From `PP_PERF_SCRIPT`:
/// `<row key suffix>|<interval>+<interval>,…`.
struct PerfScriptStep: Equatable {
    let rowSuffix: String
    let awaits: [String]

    static func parse(_ script: String) -> [PerfScriptStep] {
        script.split(separator: ",").compactMap { step in
            let parts = step.split(separator: "|", maxSplits: 1)
            guard parts.count == 2 else { return nil }
            return PerfScriptStep(rowSuffix: String(parts[0]), awaits: parts[1].split(separator: "+").map(String.init))
        }
    }

    static func fromEnvironment() -> [PerfScriptStep] {
        parse(ProcessInfo.processInfo.environment["PP_PERF_SCRIPT"] ?? "")
    }
}

/// Drives the perf script inside the app, so nothing outside it (XCUITest events, idle waits,
/// accessibility snapshots, which macOS answers on this main thread) runs while an interval is
/// open. A step selects its row through `NSOutlineView.selectRowIndexes`, which posts the same
/// selection change a click does and reaches `outlineViewSelectionDidChange` unsuppressed.
@MainActor
enum PerfScript {
    static func run(_ steps: [PerfScriptStep]) async {
        let probe = PerfFixtureProbe.shared
        // Launch settles first: the restored terminal draws and the first sidebar reloads land.
        _ = await probe.waitFor("launch.firstTerminal", atLeast: 1, timeout: .seconds(60))
        try? await Task.sleep(for: .seconds(1))
        // Main-thread stalls while the script runs, and only then: the test's accessibility
        // queries after it would otherwise count.
        let watch = MainThreadStallWatch()
        watch.start()
        defer { watch.stop() }
        for (index, step) in steps.enumerated() {
            probe.currentStep = index
            let targets = step.awaits.map { ($0, probe.count($0) + 1) }
            if let scroll = PerfScrollDriver.Kind(rawValue: step.rowSuffix) {
                // Scroll the transcript on screen instead of navigating (PERF-NAV-7).
                if !PerfScrollDriver.start(scroll) { probe.noteMiss(step: index, awaiting: "scroll view") }
                for (name, count) in targets {
                    let arrived = await probe.waitFor(name, atLeast: count, timeout: .seconds(60))
                    if !arrived { probe.noteMiss(step: index, awaiting: name) }
                }
            } else if select(rowEndingWith: step.rowSuffix) {
                for (name, count) in targets {
                    let arrived = await probe.waitFor(name, atLeast: count, timeout: .seconds(15))
                    if !arrived { probe.noteMiss(step: index, awaiting: name) }
                }
            } else {
                probe.noteMiss(step: index, awaiting: "row")
            }
            // Idle between navigations, as a person would be, while the streaming agents keep streaming.
            try? await Task.sleep(for: .milliseconds(400))
            probe.scriptSteps += 1
        }
        probe.scriptDone = true
    }

    private static func select(rowEndingWith suffix: String) -> Bool {
        guard let outline = NSApp.windows.lazy.compactMap({ $0.contentView.flatMap(sidebarOutline(in:)) }).first
        else { return false }
        for row in 0..<outline.numberOfRows {
            if let node = outline.item(atRow: row) as? SidebarNode, node.rowKey.hasSuffix(suffix) {
                outline.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
                return true
            }
        }
        return false
    }

    private static func sidebarOutline(in view: NSView) -> SidebarKeyOutlineView? {
        if let outline = view as? SidebarKeyOutlineView { return outline }
        for subview in view.subviews {
            if let outline = sidebarOutline(in: subview) { return outline }
        }
        return nil
    }
}

/// Scrolls the largest scroll view in the window (the chat transcript on screen) with the scroll
/// wheel events a trackpad sends, one per display frame: three quick two-finger gestures up,
/// then three down. `@scroll-streaming` also grows the long chat's last reply every 50ms, as a
/// running agent does. Records each frame's interval as `<kind>.frame`, the display's frame
/// duration as `<kind>.refresh`, how often each chat view body and callback ran
/// (`<kind>.count.<name>`, from `ChatPerf`), and `<kind>.done` (PERF-NAV-7).
@MainActor
final class PerfScrollDriver: NSObject {
    /// The script steps that run it, in place of a sidebar row suffix.
    enum Kind: String {
        case idle = "@scroll"
        case streaming = "@scroll-streaming"

        var prefix: String { self == .idle ? "scroll" : "scroll.streaming" }
    }

    private static var running: PerfScrollDriver?

    private let kind: Kind
    private let scrollView: NSScrollView
    private var events: [CGEvent]
    private var link: CADisplayLink?
    private var stream: Timer?
    private var last: CFTimeInterval?

    private init(kind: Kind, scrollView: NSScrollView, events: [CGEvent]) {
        self.kind = kind
        self.scrollView = scrollView
        self.events = events
    }

    static func start(_ kind: Kind) -> Bool {
        guard running == nil, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil }),
            let contentView = window.contentView, let scrollView = largestScrollView(in: contentView)
        else { return false }
        let gestures = (0..<3).map { _ in fling(up: true) } + (0..<3).map { _ in fling(up: false) }
        let driver = PerfScrollDriver(kind: kind, scrollView: scrollView, events: gestures.flatMap { $0 })
        running = driver
        ChatPerf.startCounting()
        if kind == .streaming {
            driver.stream = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
                MainActor.assumeIsolated { PerfFixture.growLongChat() }
            }
        }
        let link = scrollView.displayLink(target: driver, selector: #selector(frame(_:)))
        link.add(to: .main, forMode: .common)
        driver.link = link
        return true
    }

    @objc private func frame(_ link: CADisplayLink) {
        if let last {
            PerfFixtureProbe.shared.record(kind.prefix + ".frame", (link.timestamp - last) * 1000)
        } else {
            PerfFixtureProbe.shared.record(kind.prefix + ".refresh", (link.targetTimestamp - link.timestamp) * 1000)
        }
        last = link.timestamp
        guard !events.isEmpty else { return finish() }
        if let event = NSEvent(cgEvent: events.removeFirst()) { scrollView.scrollWheel(with: event) }
    }

    private func finish() {
        link?.invalidate()
        link = nil
        stream?.invalidate()
        stream = nil
        for (name, count) in ChatPerf.stopCounting() {
            // The probe's report separates a name from its values with `=`.
            let safe = name.replacingOccurrences(of: "==", with: ".equal")
            PerfFixtureProbe.shared.record(kind.prefix + ".count." + safe, Double(count))
        }
        PerfFixtureProbe.shared.record(kind.prefix + ".done", 0)
        Self.running = nil
    }

    /// One gesture: a second of two-finger movement, quick in the middle (up to 90 points a
    /// frame, about 2,700 in all). Momentum is left out: a scroll view ignores momentum events
    /// it did not see the system start.
    private static func fling(up: Bool) -> [CGEvent] {
        let sign: Double = up ? 1 : -1
        var events: [CGEvent?] = [wheel(0, phase: 1, momentum: 0)]
        events += (0..<60).map { index in wheel(sign * 90 * sin(Double(index + 1) / 61 * .pi), phase: 2, momentum: 0) }
        events.append(wheel(0, phase: 4, momentum: 0))
        return events.compactMap { $0 }
    }

    /// A pixel scroll event with its gesture phase (began 1, changed 2, ended 4) and momentum
    /// phase (began 1, continued 2, ended 3), as `CGEventField` numbers them.
    private static func wheel(_ deltaY: Double, phase: Int64, momentum: Int64) -> CGEvent? {
        let pixels = Int32(deltaY.rounded())
        guard let event = CGEvent(
            scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: pixels, wheel2: 0, wheel3: 0)
        else { return nil }
        event.setIntegerValueField(.scrollWheelEventPointDeltaAxis1, value: Int64(pixels))
        event.setDoubleValueField(.scrollWheelEventFixedPtDeltaAxis1, value: deltaY)
        event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
        event.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
        event.setIntegerValueField(.scrollWheelEventMomentumPhase, value: momentum)
        return event
    }

    /// The scroll view with the tallest content: the transcript, not the sidebar or a code block.
    private static func largestScrollView(in view: NSView) -> NSScrollView? {
        var best: NSScrollView?
        var stack = [view]
        while let next = stack.popLast() {
            if let scroll = next as? NSScrollView, !(scroll.documentView is NSOutlineView),
                (scroll.documentView?.frame.height ?? 0) > (best?.documentView?.frame.height ?? 0)
            {
                best = scroll
            }
            stack.append(contentsOf: next.subviews)
        }
        return best
    }
}

/// How long the main thread kept a waiting block from running: a background thread queues a
/// block on the main queue every few milliseconds and times its start. Each latency over the
/// threshold is recorded as `main.stall`; one over a frame is a hitch the user could see.
nonisolated final class MainThreadStallWatch: @unchecked Sendable {
    static let name = "main.stall"
    /// Latencies under this are scheduling noise, not stalls.
    static let threshold = 8.0
    private static let interval = 0.004

    private let lock = NSLock()
    private var running = false

    func start() {
        lock.withLock { running = true }
        let thread = Thread { [self] in
            while lock.withLock({ running }) {
                let sent = DispatchTime.now().uptimeNanoseconds
                let ran = DispatchSemaphore(value: 0)
                DispatchQueue.main.async { [self] in
                    let milliseconds = Double(DispatchTime.now().uptimeNanoseconds &- sent) / 1_000_000
                    if milliseconds > Self.threshold, lock.withLock({ running }) {
                        MainActor.assumeIsolated { PerfFixtureProbe.shared.record(Self.name, milliseconds) }
                    }
                    ran.signal()
                }
                ran.wait()
                Thread.sleep(forTimeInterval: Self.interval)
            }
        }
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    func stop() {
        lock.withLock { running = false }
    }
}

struct PerfFixtureProbeView: View {
    private let probe = PerfFixtureProbe.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // A macOS static text reports its string as its value; the explicit label lets a
            // test read it either way.
            Text(probe.counts).accessibilityIdentifier("perf-probe-counts").accessibilityLabel(probe.counts)
            Text(probe.report).accessibilityIdentifier("perf-probe-report").accessibilityLabel(probe.report)
        }
        .font(.system(size: 6))
        .lineLimit(1)
        .frame(maxWidth: 200, alignment: .leading)
        .allowsHitTesting(false)
    }
}

/// A terminal's attach connection, answered in process the way the daemon answers it.
private nonisolated struct PerfFixtureAttachTransport: DaemonTransport {
    let agentId: String
    let streaming: Bool

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        PerfFixtureAttachStream(agentId: agentId, streaming: streaming)
    }
}

/// `attach_ready`, the replayed screen, then a line every 50ms for a streaming agent.
private nonisolated final class PerfFixtureAttachStream: DaemonByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private let agentId: String
    private let streaming: Bool
    private var queued: [Data]
    private var closed = false
    private var waiter: CheckedContinuation<Data, any Error>?
    private var line = 0

    init(agentId: String, streaming: Bool) {
        self.agentId = agentId
        self.streaming = streaming
        var screen = "\u{1b}[1;32mPerf fixture \(agentId)\u{1b}[0m\r\n"
        for row in 1...40 {
            screen += "\u{1b}[36m\(String(format: "%03d", row))\u{1b}[0m replayed output for \(agentId) — the quick brown fox jumps over the lazy dog\r\n"
        }
        let replay = Data(screen.utf8)
        queued = [
            Self.message(["type": "attach_ready", "buffered_bytes": replay.count]),
            Self.output(agentId: agentId, replay),
        ]
    }

    func send(_ data: Data) async throws {
        if lock.withLock({ closed }) { throw DaemonClientError.eof }
    }

    func receive() async throws -> Data {
        enum Next { case data(Data), closed, live, wait }
        let next: Next = lock.withLock {
            if closed { return .closed }
            if !queued.isEmpty { return .data(queued.removeFirst()) }
            return streaming ? .live : .wait
        }
        switch next {
        case .data(let data): return data
        case .closed: throw DaemonClientError.eof
        case .live:
            try await Task.sleep(for: .milliseconds(50))
            let number = lock.withLock { () -> Int in
                line += 1
                return line
            }
            return Self.output(agentId: agentId, Data("live line \(number) from \(agentId)\r\n".utf8))
        case .wait:
            return try await withCheckedThrowingContinuation { continuation in
                let isClosed = lock.withLock { () -> Bool in
                    if !closed { waiter = continuation }
                    return closed
                }
                if isClosed { continuation.resume(throwing: DaemonClientError.eof) }
            }
        }
    }

    func close() {
        let pending = lock.withLock { () -> CheckedContinuation<Data, any Error>? in
            closed = true
            defer { waiter = nil }
            return waiter
        }
        pending?.resume(throwing: DaemonClientError.eof)
    }

    private static func output(agentId: String, _ bytes: Data) -> Data {
        message(["type": "output", "agent_id": agentId, "data": bytes.hexString])
    }

    private static func message(_ object: [String: Any]) -> Data {
        var data = (try? JSONSerialization.data(withJSONObject: object)) ?? Data()
        data.append(0x0A)
        return data
    }
}
#endif

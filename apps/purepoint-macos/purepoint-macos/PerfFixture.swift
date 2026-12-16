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
    /// With `PP_PERF_SPLIT_LONG_CHAT=1`, project 03's workspace splits right to show a second
    /// long chat beside `ag-perf-03` (matching a split workspace with two long idle chats).
    static let splitLongChatAgent = "ag-perf-03-split"
    static let longChatPath = ProcessInfo.processInfo.environment["PP_PERF_LONG_CHAT"].flatMap { $0.isEmpty ? nil : $0 }
    static let splitsLongChat = ProcessInfo.processInfo.environment["PP_PERF_SPLIT_LONG_CHAT"] == "1"
    /// Retained weakly so sustained-churn perf steps can mutate unrelated agents' signals.
    private(set) static weak var activeAppState: AppState?
    private static var churnTick = 0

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
            var roots = [agent("ag-perf-\(name)", worktree: nil)]
            if index == 3, Self.splitsLongChat, Self.longChatPath != nil {
                roots.append(agent(Self.splitLongChatAgent, worktree: nil))
            }
            project.rootAgents = roots
            project.worktrees = worktrees
            project.markWorktreesLoadedForTesting()
            projects.append(project)
        }
        appState.projects = projects
        Self.activeAppState = appState
        appState.activeProjectRoot = projects.first?.projectRoot
        Self.installLongChat()
        for project in projects {
            registry.reconcile(projectRoot: project.projectRoot, rootAgents: project.rootAgents, worktrees: project.worktrees)
        }
        if Self.splitsLongChat, Self.longChatPath != nil,
            let workspaceId = registry.workspaceId(forAgent: Self.longChatAgent),
            let workspace = registry.workspace(id: workspaceId),
            let leafId = workspace.root.allLeafIds.first
        {
            registry.split(workspaceId: workspaceId, leafId: leafId, axis: .vertical)
            if let splitWorkspace = registry.workspace(id: workspaceId),
                let secondLeaf = splitWorkspace.root.allLeafIds.first(where: { $0 != leafId }),
                let secondSurface = splitWorkspace.panes[secondLeaf]?.activeTab?.id
            {
                registry.setAgent(Self.splitLongChatAgent, workspaceId: workspaceId, surfaceId: secondSurface)
                registry.setFocus(workspaceId: workspaceId, leafId: leafId)
            }
        }
        // Launch restores the first live workspace, like a relaunch restores the last one.
        let workspaceId = registry.workspaceId(forAgent: Self.liveAgents[0])
        DispatchQueue.main.async { appState.pendingSelectWorkspaceId = workspaceId }
    }

    private func agent(_ id: String, worktree: String?) -> AgentModel {
        let chat = (id == Self.longChatAgent || id == Self.splitLongChatAgent) && Self.longChatPath != nil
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
        if splitsLongChat {
            AgentConversationStore.shared.conversation(for: splitLongChatAgent).installFixtureSnapshot(snapshot)
        }
    }

    /// Mutates an unrelated agent's signal on both project 01 and project 03's sibling worktree,
    /// simulating background multi-agent status updates while the user types/scrolls in `ag-perf-03`.
    static func churnUnrelatedAgents() {
        guard let appState = activeAppState else { return }
        churnTick += 1
        let activity = churnTick.isMultiple(of: 2) ? "working" : "idle"
        for project in appState.projects where project.projectName == "project-01" || project.projectName == "project-03" {
            var worktrees = project.worktrees
            guard !worktrees.isEmpty, !worktrees[0].agents.isEmpty else { continue }
            var target = worktrees[0].agents[0]
            target.signal = Self.signal(agentId: target.id, worktreeId: worktrees[0].id, activity: activity, generation: churnTick)
            worktrees[0].agents[0] = target
            project.worktrees = worktrees
        }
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
        signal(agentId: agentId, worktreeId: worktreeId, activity: "working", generation: 1)
    }

    private static func signal(
        agentId: String, worktreeId: String?, activity: String, generation: Int
    ) -> AgentSignalSnapshot? {
        let snapshot: [String: Any] = [
            "schema_version": 1,
            "identity": [
                "agent_id": agentId, "worktree_id": worktreeId.map { $0 as Any } ?? NSNull(), "launch_id": "perf-fixture",
                "generation": generation,
                "native_session_id": "perf-\(agentId)",
            ],
            "activity": activity, "pending_attention": [] as [Any],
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

    /// A project's worktree home, outside the project as the daemon makes it
    /// (`~/.pu/worktrees/<project-key>`).
    private nonisolated static func worktreeHomeURL(_ root: URL, _ index: Int) -> URL {
        root.appendingPathComponent("worktrees").appendingPathComponent("project-\(projectName(index))")
    }

    private nonisolated static func worktreeURL(_ root: URL, _ index: Int, _ suffix: String) -> URL {
        worktreeHomeURL(root, index).appendingPathComponent("wt-\(projectName(index))-\(suffix)")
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
            mkdir -p "$PERF_HOME"
            for wt in $PERF_WORKTREES; do
              git worktree add -q -b "perf/$wt" "$PERF_HOME/$wt"
              printf '// changed on %s\\n' "$wt" >> "$PERF_HOME/$wt/src/File1.swift"
              git -C "$PERF_HOME/$wt" -c user.name=PurePoint -c user.email=perf@purepoint.invalid \
                -c commit.gpgsign=false commit -q -am "change on $wt"
              printf '// uncommitted\\n' >> "$PERF_HOME/$wt/src/File2.swift"
            done
            for wt in $PERF_EMPTY_WORKTREES; do mkdir -p "$PERF_HOME/$wt"; done
            printf '// uncommitted\\n' >> src/File3.swift
            """
        let jobs = (1...projectCount).map { index -> (URL, [String: String]) in
            let name = projectName(index)
            let suffixes = worktreeSuffixes(project: index)
            var environment = ProcessInfo.processInfo.environment
            environment["PERF_WORKTREES"] = suffixes.filter { $0 != "c" }.map { "wt-\(name)-\($0)" }.joined(separator: " ")
            environment["PERF_EMPTY_WORKTREES"] = suffixes.filter { $0 == "c" }.map { "wt-\(name)-\($0)" }.joined(separator: " ")
            environment["PERF_HOME"] = worktreeHomeURL(root, index).path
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
                    // Which scroll view it drove and how far it got, so a miss says whether
                    // frames never came or came too slowly.
                    if !arrived { probe.noteMiss(step: index, awaiting: name + " (" + PerfScrollDriver.diagnostics + ")") }
                }
            } else if let typing = PerfTypingDriver.Kind(rawValue: step.rowSuffix) {
                if !PerfTypingDriver.start(typing) { probe.noteMiss(step: index, awaiting: "composer text view") }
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
        // The UI tests wait for this file rather than query the app while the script runs: macOS
        // answers an accessibility query on this main thread, and with a long chat on screen one
        // takes seconds, stalling the very frames being measured (MESH-ISSUE.62).
        if let path = ProcessInfo.processInfo.environment["PP_PERF_DONE_FILE"], !path.isEmpty {
            try? Data(probe.counts.utf8).write(to: URL(fileURLWithPath: path), options: .atomic)
        }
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

/// Scrolls the chat transcript on screen with the scroll wheel events a trackpad sends, one
/// per display frame: three quick two-finger gestures up, then three down. With the virtual
/// transcript that is the transcript table's own scroll view, else the largest scroll view in
/// the window (the SwiftUI transcript, not the sidebar or a code block). `@scroll-streaming`
/// also grows the long chat's last reply every 50ms, as a running agent does. Records each
/// frame's interval as `<kind>.frame`, the display's frame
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
    /// The last driver started, kept for `diagnostics` after it finishes or stalls.
    private static var latest: PerfScrollDriver?

    private let kind: Kind
    private let scrollView: NSScrollView
    private var events: [CGEvent]
    private var link: CADisplayLink?
    private var stream: Timer?
    private var last: CFTimeInterval?
    private let startedAt = CACurrentMediaTime()
    private var frames = 0
    private var slowestFrameMs = 0.0
    private var scrolledEvents = 0

    /// The driven scroll view and the driver's progress, for a script miss. No `|`, `+`, `=`
    /// or `,`: the probe's counts label uses them as separators.
    static var diagnostics: String {
        guard let driver = latest else { return "no driver" }
        let scroll = driver.scrollView
        let doc = scroll.documentView
        let window = scroll.window
        let fields = [
            "frames \(driver.frames)", "scrolled \(driver.scrolledEvents)", "left \(driver.events.count)",
            String(format: "slowest %.0fms", driver.slowestFrameMs),
            String(format: "elapsed %.1fs", CACurrentMediaTime() - driver.startedAt),
            "doc " + (doc.map { String(String(describing: type(of: $0)).prefix { $0 != "<" }) } ?? "none"),
            String(format: "docH %.0f clipY %.0f clipH %.0f", doc?.frame.height ?? 0,
                   scroll.contentView.bounds.origin.y, scroll.contentView.bounds.height),
            scroll.isHiddenOrHasHiddenAncestor ? "hidden" : "shown",
            window == nil ? "nowindow" : (window?.occlusionState.contains(.visible) == true ? "onscreen" : "occluded"),
            driver.link == nil ? "nolink" : "link",
            running === driver ? "running" : "stopped",
        ]
        // Where the main thread's measured time went so far: the five largest ChatPerf totals.
        let spent = ChatPerf.peekMetrics().totalMs.sorted { $0.value > $1.value }.prefix(5)
            .map { name, ms in String(format: "%@ %.0fms", name.replacingOccurrences(of: "==", with: ".equal"), ms) }
        return (fields + spent).joined(separator: " ")
    }

    private init(kind: Kind, scrollView: NSScrollView, events: [CGEvent]) {
        self.kind = kind
        self.scrollView = scrollView
        self.events = events
    }

    static func start(_ kind: Kind) -> Bool {
        guard running == nil, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil }),
            let contentView = window.contentView, let scrollView = transcriptScrollView(in: contentView)
        else { return false }
        let gestures = (0..<3).map { _ in fling(up: true) } + (0..<3).map { _ in fling(up: false) }
        let driver = PerfScrollDriver(kind: kind, scrollView: scrollView, events: gestures.flatMap { $0 })
        running = driver
        latest = driver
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
        frames += 1
        if let last {
            slowestFrameMs = max(slowestFrameMs, (link.timestamp - last) * 1000)
            PerfFixtureProbe.shared.record(kind.prefix + ".frame", (link.timestamp - last) * 1000)
        } else {
            PerfFixtureProbe.shared.record(kind.prefix + ".refresh", (link.targetTimestamp - link.timestamp) * 1000)
        }
        last = link.timestamp
        guard !events.isEmpty else { return finish() }
        if let event = NSEvent(cgEvent: events.removeFirst()) {
            scrolledEvents += 1
            scrollView.scrollWheel(with: event)
        }
    }

    private func finish() {
        link?.invalidate()
        link = nil
        stream?.invalidate()
        stream = nil
        let metrics = ChatPerf.stopMetrics()
        for (name, count) in metrics.counts {
            // The probe's report separates a name from its values with `=`.
            let safe = name.replacingOccurrences(of: "==", with: ".equal")
            PerfFixtureProbe.shared.record(kind.prefix + ".count." + safe, Double(count))
        }
        for (name, ms) in metrics.totalMs where ms > 0 {
            let safe = name.replacingOccurrences(of: "==", with: ".equal")
            PerfFixtureProbe.shared.record(kind.prefix + ".ms." + safe, ms)
        }
        PerfRuntimeMetrics.record(prefix: kind.prefix, window: scrollView.window)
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

    /// The transcript's scroll view: the virtualized table's when the virtual transcript is on,
    /// else the scroll view with the tallest content (the SwiftUI transcript, not the sidebar or a
    /// code block). The virtual table's document view is only as tall as its estimated rows, so it
    /// can lose a "tallest" contest to another pane's scroll view.
    static func transcriptScrollView(in view: NSView) -> NSScrollView? {
        var best: NSScrollView?
        var stack = [view]
        while let next = stack.popLast() {
            if let scroll = next as? NSScrollView, scroll.documentView is VirtualTranscriptTableView {
                return scroll
            }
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

/// Captures runtime resource counters for a perf step: mounted AppKit text views, virtual
/// transcript table row views, and resident memory in megabytes.
@MainActor
enum PerfRuntimeMetrics {
    static func record(prefix: String, window: NSWindow?) {
        let probe = PerfFixtureProbe.shared
        if let contentView = window?.contentView {
            var textViews = 0
            var transcriptCells = 0
            var stack = [contentView]
            while let view = stack.popLast() {
                if view is NSTextView { textViews += 1 }
                if let table = view as? NSTableView, !(table is NSOutlineView) {
                    transcriptCells += table.subviews.filter { $0 is NSTableRowView }.count
                }
                stack.append(contentsOf: view.subviews)
            }
            probe.record(prefix + ".mountedTextViews", Double(textViews))
            probe.record(prefix + ".mountedCells", Double(transcriptCells))
        }
        if let rss = residentMemoryMB() {
            probe.record(prefix + ".rssMB", rss)
        }
    }

    static func residentMemoryMB() -> Double? {
        var info = mach_task_basic_info()
        var count = mach_msg_type_number_t(MemoryLayout<mach_task_basic_info>.size / MemoryLayout<integer_t>.size)
        let result = withUnsafeMutablePointer(to: &info) { pointer in
            pointer.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { rebound in
                task_info(mach_task_self_, task_flavor_t(MACH_TASK_BASIC_INFO), rebound, &count)
            }
        }
        guard result == KERN_SUCCESS else { return nil }
        return Double(info.resident_size) / (1024 * 1024)
    }
}

/// Drives rapid typing inside the visible chat composer (`ImageAcceptingTextView`) without
/// XCUITest accessibility overhead, measuring keystroke latency to frame commit, synchronous
/// main-thread time, `ChatPerf` counts/durations, mounted views, and RSS.
@MainActor
final class PerfTypingDriver: NSObject {
    enum Kind: String {
        case idle = "@type-idle"
        case longDraft = "@type-long"
        case mentions = "@type-mentions"
        case scrolled = "@type-scrolled"
        case sustainedChurn = "@sustained-churn"

        var prefix: String {
            switch self {
            case .idle: "type.idle"
            case .longDraft: "type.long"
            case .mentions: "type.mentions"
            case .scrolled: "type.scrolled"
            case .sustainedChurn: "churn"
            }
        }
    }

    private static var running: PerfTypingDriver?
    private static let sampleText = Array("Checking long chat typing smoothness.")

    private let kind: Kind
    private weak var textView: ImageAcceptingTextView?
    private weak var scrollView: NSScrollView?
    private var preScrollEvents: [CGEvent] = []
    private var characters: [Character]
    private var link: CADisplayLink?
    private var churnTimer: Timer?
    private var waitingCommit = false

    private init(kind: Kind, textView: ImageAcceptingTextView, scrollView: NSScrollView?, preScrollEvents: [CGEvent]) {
        self.kind = kind
        self.textView = textView
        self.scrollView = scrollView
        self.preScrollEvents = preScrollEvents
        self.characters = Self.sampleText
    }

    static func start(_ kind: Kind) -> Bool {
        guard running == nil,
            let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil }),
            let contentView = window.contentView,
            let textView = firstComposerTextView(in: contentView)
        else { return false }

        window.makeFirstResponder(textView)
        seedDraft(for: kind, textView: textView)
        let scrollView = PerfScrollDriver.transcriptScrollView(in: contentView)
        let preScroll = (kind == .scrolled || kind == .sustainedChurn) ? scrollUpEvents(count: 2) : []
        let driver = PerfTypingDriver(kind: kind, textView: textView, scrollView: scrollView, preScrollEvents: preScroll)
        running = driver
        ChatPerf.startCounting()
        if kind == .sustainedChurn {
            driver.churnTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
                MainActor.assumeIsolated { PerfFixture.churnUnrelatedAgents() }
            }
        }
        let link = textView.displayLink(target: driver, selector: #selector(frame(_:)))
        link.add(to: .main, forMode: .common)
        driver.link = link
        return true
    }

    private static func seedDraft(for kind: Kind, textView: ImageAcceptingTextView) {
        let seed: String
        switch kind {
        case .idle, .scrolled:
            seed = ""
        case .longDraft:
            seed = String(repeating: "This is a realistic multi-paragraph draft describing a fix. ", count: 25)
        case .mentions:
            seed = (1...8).map { "@src/File\($0).swift" }.joined(separator: " ") + " please inspect "
        case .sustainedChurn:
            seed = "Reviewing older messages while agents tick: "
        }
        let whole = NSRange(location: 0, length: (textView.string as NSString).length)
        if textView.shouldChangeText(in: whole, replacementString: seed) {
            textView.replaceCharacters(in: whole, with: seed)
            textView.didChangeText()
        }
        textView.setSelectedRange(NSRange(location: (textView.string as NSString).length, length: 0))
    }

    @objc private func frame(_ link: CADisplayLink) {
        guard !waitingCommit else { return }
        if !preScrollEvents.isEmpty {
            if let event = NSEvent(cgEvent: preScrollEvents.removeFirst()) {
                scrollView?.scrollWheel(with: event)
            }
            return
        }
        guard !characters.isEmpty, let textView else { return finish() }
        let char = String(characters.removeFirst())
        waitingCommit = true
        let started = DispatchTime.now().uptimeNanoseconds
        let token = AppPerf.begin(.chatKeystroke)
        textView.insertText(char, replacementRange: textView.selectedRange())
        let cpuMs = Double(DispatchTime.now().uptimeNanoseconds &- started) / 1_000_000
        PerfFixtureProbe.shared.record(kind.prefix + ".keystroke.cpu", cpuMs)
        let prefix = kind.prefix
        let activities = CFRunLoopActivity.beforeWaiting.rawValue | CFRunLoopActivity.exit.rawValue
        let observer = CFRunLoopObserverCreateWithHandler(nil, activities, false, 2_000_001) { [weak self] _, _ in
            let commitMs = Double(DispatchTime.now().uptimeNanoseconds &- started) / 1_000_000
            AppPerf.end(token)
            MainActor.assumeIsolated {
                PerfFixtureProbe.shared.record(prefix + ".keystroke", commitMs)
                self?.waitingCommit = false
            }
        }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
    }

    private func finish() {
        link?.invalidate()
        link = nil
        churnTimer?.invalidate()
        churnTimer = nil
        let metrics = ChatPerf.stopMetrics()
        for (name, count) in metrics.counts {
            let safe = name.replacingOccurrences(of: "==", with: ".equal")
            PerfFixtureProbe.shared.record(kind.prefix + ".count." + safe, Double(count))
        }
        for (name, ms) in metrics.totalMs where ms > 0 {
            let safe = name.replacingOccurrences(of: "==", with: ".equal")
            PerfFixtureProbe.shared.record(kind.prefix + ".ms." + safe, ms)
        }
        PerfRuntimeMetrics.record(prefix: kind.prefix, window: textView?.window)
        PerfFixtureProbe.shared.record(kind.prefix + ".done", 0)
        Self.running = nil
    }

    private static func firstComposerTextView(in view: NSView) -> ImageAcceptingTextView? {
        if let tv = view as? ImageAcceptingTextView, !tv.isHiddenOrHasHiddenAncestor { return tv }
        for subview in view.subviews {
            if let found = firstComposerTextView(in: subview) { return found }
        }
        return nil
    }

    private static func scrollUpEvents(count: Int) -> [CGEvent] {
        var result: [CGEvent] = []
        for _ in 0..<count {
            if let began = wheel(0, phase: 1) { result.append(began) }
            for step in 0..<30 {
                if let move = wheel(70 * sin(Double(step + 1) / 31 * .pi), phase: 2) { result.append(move) }
            }
            if let end = wheel(0, phase: 4) { result.append(end) }
        }
        return result
    }

    private static func wheel(_ deltaY: Double, phase: Int64) -> CGEvent? {
        let pixels = Int32(deltaY.rounded())
        guard let event = CGEvent(
            scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: pixels, wheel2: 0, wheel3: 0)
        else { return nil }
        event.setIntegerValueField(.scrollWheelEventPointDeltaAxis1, value: Int64(pixels))
        event.setDoubleValueField(.scrollWheelEventFixedPtDeltaAxis1, value: deltaY)
        event.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
        event.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
        event.setIntegerValueField(.scrollWheelEventMomentumPhase, value: 0)
        return event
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

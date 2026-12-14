import SwiftUI

// The header's CLI-parity controls (docs/design/mockups/cli-parity/cp02, round 1): the ⋯ menu
// with Sessions…, Fork this chat, Rename…, Stats and Saved permissions; the background shells
// chip; and the Usage popover's Limits, context breakdown and MCP rows. Every control is gated by
// the agent's capabilities and hidden, not disabled, when it does not apply (CONV-005).

// MARK: - ⋯ menu

/// "More options": the session actions this agent offers.
struct AgentChatMoreMenu: View {
    let snapshot: ConversationSnapshot
    /// The chat's title, for Rename… and the Fork announcement.
    let title: String
    let agentName: String
    var project: String?
    let canAct: Bool
    let actions: AgentChatActions
    /// Panels open as sheets (compact width) rather than popovers.
    var isSheet = false
    /// What the header row has no room for at its width (Usage…, Plan, Background shells), first.
    var overflow: [AgentChatHeaderOverflow.Item] = []
    var onOverflow: (AgentChatHeaderOverflow.Kind) -> Void = { _ in }

    @State private var panel: AgentChatMorePanel?

    private var items: [AgentChatMoreItem] {
        guard actions.perform != nil else { return [] }
        return AgentChatMoreItem.items(
            capabilities: snapshot.capabilities, canAct: canAct, canOpenAgent: actions.openAgent != nil,
            canReview: true)
    }

    private var running: Bool { snapshot.isRunning }

    var body: some View {
        let items = self.items
        if !items.isEmpty || !overflow.isEmpty {
            Menu {
                ForEach(overflow) { entry in
                    Button { onOverflow(entry.kind) } label: {
                        Text(entry.title)
                        if let detail = entry.detail { Text(detail) }
                    }
                    .accessibilityLabel(entry.accessibilityLabel)
                }
                if !overflow.isEmpty, !items.isEmpty { Divider() }
                ForEach(items) { item in
                    if item.startsGroup { Divider() }
                    if let reason = item.disabledReason(running: running) {
                        // Codex refuses /review during a task: the item says when it can run.
                        Button {} label: { Text(item.title); Text(reason) }
                            .disabled(true)
                            .accessibilityLabel("\(item.title) \(reason)")
                    } else {
                        Button(item.title) { choose(item) }
                    }
                }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(AgentChatTheme.textSecondary)
                    .frame(width: 30, height: 30)
                    .contentShape(Rectangle())
            }
            .menuIndicator(.hidden)
            .menuStyle(.button)
            .buttonStyle(.plain)
            .fixedSize()
            .accessibilityLabel("More options")
            .modifier(AgentChatHeaderPresentation(
                isSheet: isSheet,
                isPresented: Binding(get: { panel != nil }, set: { if !$0 { panel = nil } })
            ) {
                panelView.presentationDetents([.medium, .large])
            })
        }
    }

    @ViewBuilder
    private var panelView: some View {
        if let perform = actions.perform, let panel {
            AgentChatMorePanelView(
                panel: panel, snapshot: snapshot, title: title, agentName: agentName, project: project, canAct: canAct,
                perform: perform, openAgent: actions.openAgent, reviewSource: actions.reviewSource, isSheet: isSheet,
            dismiss: { self.panel = nil })
        }
    }

    private func choose(_ item: AgentChatMoreItem) {
        if let target = item.panel {
            panel = target
        } else if item == .fork, let perform = actions.perform, let open = actions.openAgent {
            AgentChatMorePanelView.fork(title: title, perform: perform, open: open)
        }
    }
}

/// What a ⋯ menu item opens; Fork this chat acts at once.
enum AgentChatMorePanel: String, Identifiable {
    case sessions, rename, review, stats, savedPermissions
    var id: String { rawValue }
}

extension AgentChatMoreItem {
    var panel: AgentChatMorePanel? {
        switch self {
        case .sessions: return .sessions
        case .rename: return .rename
        case .stats: return .stats
        case .savedPermissions: return .savedPermissions
        case .review: return .review
        case .fork: return nil
        }
    }
}

/// One ⋯ panel, in a popover beside the header or a sheet on iPhone.
struct AgentChatMorePanelView: View {
    let panel: AgentChatMorePanel
    let snapshot: ConversationSnapshot
    let title: String
    let agentName: String
    var project: String?
    let canAct: Bool
    let perform: (ConversationAction) async -> ConversationActionResult?
    var openAgent: ((String) -> Void)?
    var reviewSource: (() async -> AgentChatReviewSource?)?
    var isSheet = false
    let dismiss: () -> Void

    var body: some View {
        Group {
            switch panel {
            case .sessions:
                AgentChatSessionsPanel(
                    currentId: snapshot.thread.nativeSessionId, canFork: snapshot.capabilities.fork && canAct,
                    perform: perform, openAgent: canAct ? openAgent : nil, dismiss: dismiss)
            case .rename:
                AgentChatRenamePanel(title: title, perform: perform, dismiss: dismiss)
            case .review:
                AgentChatReviewPanel(
                    running: snapshot.isRunning, loadSource: reviewSource, perform: perform, dismiss: dismiss)
            case .stats:
                AgentChatStatsPanel(project: project, perform: perform)
            case .savedPermissions:
                AgentChatSavedPermissionsPanel(
                    project: project, agentName: agentName, canRevoke: canAct, perform: perform)
            }
        }
        .environment(\.agentChatPanelFillsWidth, isSheet)
    }

    /// Fork this chat: the new chat opens beside this one.
    @MainActor
    static func fork(
        title: String, perform: @escaping (ConversationAction) async -> ConversationActionResult?,
        open: @escaping (String) -> Void
    ) {
        Task {
            guard let agentId = await AgentChatCommands.spawn(.fork(atItemId: nil), perform: perform) else { return }
            open(agentId)
            AgentChatAnnouncer.post("Forked “\(title)” into a new tab")
        }
    }
}

private struct AgentChatPanelFillsWidthKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    /// Panels in a sheet fill its width; in a popover they keep their own width.
    var agentChatPanelFillsWidth: Bool {
        get { self[AgentChatPanelFillsWidthKey.self] }
        set { self[AgentChatPanelFillsWidthKey.self] = newValue }
    }
}

private struct AgentChatPanelWidth: ViewModifier {
    let width: CGFloat
    @Environment(\.agentChatPanelFillsWidth) private var fills

    func body(content: Content) -> some View {
        content
            .frame(width: fills ? nil : width, alignment: .leading)
            .frame(maxWidth: fills ? .infinity : nil, maxHeight: fills ? .infinity : nil, alignment: .topLeading)
    }
}

extension View {
    func agentChatPanelWidth(_ width: CGFloat) -> some View { modifier(AgentChatPanelWidth(width: width)) }
}

/// The popover's title row.
struct AgentChatPanelTitle: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(AgentChatTheme.textPrimary)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A section label inside a popover: "Limits", "MCP", "Tokens".
struct AgentChatPopoverSection: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(AgentChatControlsStyle.muted)
            .accessibilityAddTraits(.isHeader)
    }
}

/// Sessions…: this worktree's sessions, newest first; Open and Fork start a new chat tab.
struct AgentChatSessionsPanel: View {
    let currentId: String?
    let canFork: Bool
    let perform: (ConversationAction) async -> ConversationActionResult?
    /// Nil hides Open and Fork (View only, or a host that cannot open the new chat).
    let openAgent: ((String) -> Void)?
    let dismiss: () -> Void

    @State private var rows: [AgentChatSessionRow]?
    @State private var failed = false
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AgentChatPanelTitle("Sessions")
            if failed {
                AgentChatPanelNote("Unavailable")
            } else if let rows, rows.isEmpty {
                AgentChatPanelNote("None")
            } else if let rows {
                ScrollView {
                    VStack(spacing: 2) {
                        ForEach(rows) { row in self.row(row) }
                    }
                }
                .frame(maxHeight: 360)
                .fixedSize(horizontal: false, vertical: true)
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity)
            }
        }
        .padding(14)
        .agentChatPanelWidth(380)
        .background(AgentChatTheme.raised)
        .task {
            rows = await AgentChatCommands.sessions(currentId: currentId, perform: perform)
            failed = rows == nil
        }
    }

    private func row(_ row: AgentChatSessionRow) -> some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(row.title).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textPrimary)
                        .lineLimit(1).truncationMode(.tail)
                    if row.isCurrent {
                        Text("Current")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(AgentChatControlsStyle.lightAccent)
                            .padding(.horizontal, 6).padding(.vertical, 1)
                            .background(AgentChatTheme.accent.opacity(0.14), in: Capsule())
                    }
                }
                if let age = row.age {
                    Text(age).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textMuted)
                }
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 8)
            if let openAgent {
                if !row.isCurrent {
                    Button("Open") { spawn(.openSession(sessionId: row.id), title: row.title, verb: "Opened", open: openAgent) }
                        .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 28))
                        .accessibilityLabel(row.openLabel)
                }
                if row.isCurrent, canFork {
                    Button("Fork") { spawn(.fork(atItemId: nil), title: row.title, verb: "Forked", open: openAgent) }
                        .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 28))
                        .accessibilityLabel("Fork \(row.title)")
                }
            }
        }
        .padding(.horizontal, 8).padding(.vertical, 6)
        .disabled(busy)
    }

    private func spawn(_ action: ConversationAction, title: String, verb: String, open: @escaping (String) -> Void) {
        busy = true
        Task {
            defer { busy = false }
            guard let agentId = await AgentChatCommands.spawn(action, perform: perform) else { return }
            open(agentId)
            dismiss()
            AgentChatAnnouncer.post(verb == "Opened" ? "Opened “\(title)” in a new tab" : "Forked “\(title)” into a new tab")
        }
    }
}

/// Rename…: one field; the new title arrives as `session_info.title`.
struct AgentChatRenamePanel: View {
    let title: String
    let perform: (ConversationAction) async -> ConversationActionResult?
    let dismiss: () -> Void

    @State private var name = ""
    @State private var busy = false
    @FocusState private var focused: Bool

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AgentChatPanelTitle("Rename")
            TextField("Chat name", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit(rename)
                .accessibilityLabel("Chat name")
            HStack(spacing: 8) {
                Spacer()
                Button("Cancel", action: dismiss)
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 30))
                    .keyboardShortcut(.cancelAction)
                Button("Rename", action: rename)
                    .buttonStyle(AgentChatButtonStyle(role: .primary, height: 30))
                    .disabled(trimmed.isEmpty || busy)
            }
        }
        .padding(14)
        .agentChatPanelWidth(300)
        .background(AgentChatTheme.raised)
        .onAppear {
            name = title
            focused = true
        }
    }

    private func rename() {
        let title = trimmed
        guard !title.isEmpty, !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            guard await AgentChatCommands.rename(title, perform: perform) != nil else { return }
            dismiss()
            AgentChatAnnouncer.post("Renamed to “\(title)”")
        }
    }
}

/// Stats: read when opened.
struct AgentChatStatsPanel: View {
    let project: String?
    let perform: (ConversationAction) async -> ConversationActionResult?

    @State private var summary: AgentChatStatsSummary?
    @State private var loaded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            AgentChatPanelTitle(summary?.title ?? "Stats")
            if let summary {
                if !summary.counts.isEmpty {
                    HStack(spacing: 8) {
                        ForEach(summary.counts, id: \.label) { row in
                            VStack(spacing: 2) {
                                Text(row.value).font(.system(size: 15, weight: .semibold)).monospacedDigit()
                                Text(row.label).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 8)
                            .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                            .accessibilityElement(children: .combine)
                        }
                    }
                }
                section("Tokens", summary.tokens)
                section("Models", summary.models)
                section("Tools", summary.tools)
            } else if loaded {
                AgentChatPanelNote("Unavailable")
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity)
            }
        }
        .font(AgentChatTheme.smallFont)
        .padding(14)
        .agentChatPanelWidth(360)
        .background(AgentChatTheme.raised)
        .task {
            summary = await AgentChatCommands.stats(project: project, perform: perform)
            loaded = true
        }
    }

    @ViewBuilder
    private func section(_ title: String, _ rows: [AgentChatStatsSummary.Row]) -> some View {
        if !rows.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                AgentChatPopoverSection(title)
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    HStack {
                        Text(row.label).foregroundStyle(AgentChatTheme.textTertiary).lineLimit(1)
                        Spacer(minLength: 12)
                        Text(row.value).foregroundStyle(AgentChatTheme.textPrimary).monospacedDigit()
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }
}

/// Saved permissions: the rules the agent remembers, each with Revoke.
struct AgentChatSavedPermissionsPanel: View {
    let project: String?
    let agentName: String
    let canRevoke: Bool
    let perform: (ConversationAction) async -> ConversationActionResult?

    @State private var rules: [ConversationSavedPermission]?
    @State private var failed = false
    @State private var revoking: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AgentChatPanelTitle(["Saved permissions", project].compactMap { $0 }.joined(separator: " · "))
            if failed {
                AgentChatPanelNote("Unavailable")
            } else if let rules {
                if rules.isEmpty { AgentChatPanelNote("None saved.") }
                ForEach(rules) { rule in row(rule) }
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity)
            }
        }
        .padding(14)
        .agentChatPanelWidth(360)
        .background(AgentChatTheme.raised)
        .task {
            rules = await AgentChatCommands.savedPermissions(perform: perform)
            failed = rules == nil
        }
    }

    private func row(_ rule: ConversationSavedPermission) -> some View {
        HStack(spacing: 8) {
            Text(rule.permission)
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textSecondary)
                .padding(.horizontal, 6).padding(.vertical, 2)
                .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius6))
            Text(rule.pattern)
                .font(AgentChatTheme.monoFont).foregroundStyle(AgentChatTheme.textMono)
                .lineLimit(1).truncationMode(.middle).help(rule.pattern)
            Spacer(minLength: 8)
            if canRevoke {
                Button("Revoke") { revoke(rule) }
                    .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 28))
                    .disabled(revoking.contains(rule.id))
                    .accessibilityLabel("Revoke \(rule.permission) \(rule.pattern)")
            }
        }
        .accessibilityElement(children: .contain)
    }

    private func revoke(_ rule: ConversationSavedPermission) {
        revoking.insert(rule.id)
        Task {
            defer { revoking.remove(rule.id) }
            guard await AgentChatCommands.revoke(rule, perform: perform) else { return }
            rules?.removeAll { $0.id == rule.id }
            AgentChatAnnouncer.post("Revoked \(rule.permission) \(rule.pattern). \(agentName) will ask again")
        }
    }
}

// MARK: - Background shells

/// "2 shells" while the agent has background shells; its popover lists them with Stop.
struct AgentChatShellsChip: View {
    let snapshot: ConversationSnapshot
    let canAct: Bool
    let perform: ((ConversationAction) async -> ConversationActionResult?)?
    var isSheet = false
    /// "2" instead of "2 shells" (the compact header width).
    var short = false

    @State private var shows = false

    var body: some View {
        let shells = AgentChatShells(snapshot: snapshot, nowMs: ConversationSnapshot.nowMs())
        if let text = short ? shells.shortChipText : shells.chipText {
            Button { shows = true } label: {
                HStack(spacing: 5) {
                    Image(systemName: "terminal").font(.system(size: 11, weight: .medium))
                    Text(text).lineLimit(1).monospacedDigit()
                }
                .fixedSize()
            }
            .buttonStyle(AgentChatChipButtonStyle())
            .accessibilityLabel(shells.chipAccessibilityLabel)
            .modifier(AgentChatHeaderPresentation(isSheet: isSheet, isPresented: $shows) {
                AgentChatShellsPanel(snapshot: snapshot, perform: canAct && shells.canStop ? perform : nil)
                    .presentationDetents([.medium])
            })
        }
    }
}

/// Background shells in their own popover.
struct AgentChatShellsPanel: View {
    let snapshot: ConversationSnapshot
    let perform: ((ConversationAction) async -> ConversationActionResult?)?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            AgentChatPanelTitle("Background shells")
            AgentChatShellsList(snapshot: snapshot, perform: perform)
        }
        .padding(14)
        .agentChatPanelWidth(400)
        .background(AgentChatTheme.raised)
    }
}

/// Background shells, each with Stop. A row leaves only when the agent's task list changes.
/// The iPhone shows them in the Usage sheet under "Background shells".
struct AgentChatShellsList: View {
    let snapshot: ConversationSnapshot
    let perform: ((ConversationAction) async -> ConversationActionResult?)?

    @State private var stopping: Set<String> = []

    var body: some View {
        TimelineView(.periodic(from: .now, by: 60)) { context in
            let shells = AgentChatShells(snapshot: snapshot, nowMs: Int64(context.date.timeIntervalSince1970 * 1000))
            VStack(alignment: .leading, spacing: 8) {
                ForEach(shells.rows) { row in self.row(row) }
            }
        }
        .onChange(of: snapshot.session.backgroundTasks) { _, _ in stopping = [] }
    }

    private func row(_ row: AgentChatShells.Row) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "terminal").font(.system(size: 12)).foregroundStyle(AgentChatTheme.textTertiary)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title).font(AgentChatTheme.monoFont).foregroundStyle(AgentChatTheme.textMono)
                    .lineLimit(1).truncationMode(.middle).help(row.title)
                Text(row.status).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 8)
            if let perform {
                Button("Stop") {
                    stopping.insert(row.id)
                    Task {
                        if await AgentChatCommands.stop(taskId: row.id, perform: perform) {
                            AgentChatAnnouncer.post("Stopped \(row.title)")
                        } else {
                            stopping.remove(row.id)
                        }
                    }
                }
                .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 28))
                .disabled(stopping.contains(row.id))
                .accessibilityLabel("Stop \(row.title)")
            }
        }
    }
}

// MARK: - Usage popover sections

/// Limits: one bar per window with its percentage and reset time; amber from the warning level.
struct AgentChatLimitsSection: View {
    let limits: AgentChatLimits

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AgentChatPopoverSection("Limits")
            ForEach(limits.windows) { window in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(window.label).foregroundStyle(AgentChatTheme.textSecondary)
                        Spacer()
                        if let percent = window.percent {
                            Text("\(percent)%").monospacedDigit()
                                .foregroundStyle(window.warns ? AgentChatTheme.warning : AgentChatTheme.textPrimary)
                        }
                    }
                    GeometryReader { proxy in
                        ZStack(alignment: .leading) {
                            Capsule().fill(AgentChatControlsStyle.track)
                            Capsule().fill(window.warns ? AgentChatTheme.warning : AgentChatTheme.textSecondary)
                                .frame(width: proxy.size.width * Double(window.percent ?? 0) / 100)
                        }
                    }
                    .frame(height: 4)
                    if let resets = window.resets {
                        Text(resets).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("\(window.label) limit")
                .accessibilityValue(
                    [window.percent.map { "\($0) percent used" }, window.resets].compactMap { $0 }.joined(separator: ", "))
            }
        }
    }
}

/// The context breakdown: a stacked bar and its categories, with the free space left.
struct AgentChatContextBreakdownView: View {
    let breakdown: AgentChatContextBreakdown

    private static let palette: [Color] = [
        AgentChatTheme.textTertiary, AgentChatControlsStyle.mentionText, AgentChatTheme.removeText,
        AgentChatTheme.addText, AgentChatTheme.warning, AgentChatTheme.accent,
    ]

    private func color(_ index: Int) -> Color { Self.palette[index % Self.palette.count] }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            AgentChatPopoverSection("Context")
            GeometryReader { proxy in
                HStack(spacing: 1) {
                    ForEach(Array(breakdown.categories.enumerated()), id: \.offset) { index, category in
                        Rectangle().fill(color(index)).frame(width: max(1, proxy.size.width * category.fraction))
                    }
                    Spacer(minLength: 0)
                }
                .frame(maxWidth: .infinity)
                .background(AgentChatControlsStyle.track)
                .clipShape(Capsule())
            }
            .frame(height: 8)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(breakdown.accessibilityLabel)
            VStack(spacing: 4) {
                ForEach(Array(breakdown.categories.enumerated()), id: \.offset) { index, category in
                    legend(category.name, tokens: category.tokens, swatch: color(index))
                }
                if let free = breakdown.free {
                    legend("Free space", tokens: free, swatch: AgentChatControlsStyle.track)
                }
            }
            .font(AgentChatTheme.captionFont)
            .accessibilityHidden(true)
        }
    }

    private func legend(_ name: String, tokens: Int64, swatch: Color) -> some View {
        HStack(spacing: 6) {
            RoundedRectangle(cornerRadius: 2).fill(swatch).frame(width: 8, height: 8)
            Text(name).foregroundStyle(AgentChatTheme.textSecondary)
            Spacer()
            Text(AgentChatFormat.tokens(Int(tokens))).foregroundStyle(AgentChatTheme.textPrimary).monospacedDigit()
        }
    }
}

/// MCP: one row per server with Reconnect or Sign in; Sign in opens the page the agent returns.
struct AgentChatMcpRows: View {
    let rows: [AgentChatMcpRow]
    /// Nil hides the buttons (View only).
    let perform: ((ConversationAction) async -> ConversationActionResult?)?

    @Environment(\.openURL) private var openURL
    @State private var busy: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            AgentChatPopoverSection("MCP")
            ForEach(rows) { row in
                HStack(spacing: 8) {
                    Circle().fill(dot(row)).frame(width: 7, height: 7).accessibilityHidden(true)
                    Text(row.name).foregroundStyle(AgentChatTheme.textPrimary).lineLimit(1)
                    Spacer(minLength: 8)
                    Text(busy.contains(row.name) ? "Connecting…" : row.statusText)
                        .foregroundStyle(AgentChatTheme.textTertiary)
                    if let perform, row.conversationAction != nil, let label = row.actionLabel {
                        Button(label) { run(row, perform: perform) }
                            .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 26))
                            .disabled(busy.contains(row.name))
                            .accessibilityLabel(row.actionAccessibilityLabel ?? label)
                    }
                }
                .accessibilityElement(children: .contain)
            }
        }
        .onChange(of: rows) { _, _ in busy = [] }
    }

    private func dot(_ row: AgentChatMcpRow) -> Color {
        switch row.status {
        case "connected": return AgentChatTheme.addText
        case "failed": return AgentChatTheme.error
        case "disabled": return AgentChatTheme.textTertiary
        default: return AgentChatTheme.warning
        }
    }

    private func run(
        _ row: AgentChatMcpRow,
        perform: @escaping (ConversationAction) async -> ConversationActionResult?
    ) {
        busy.insert(row.name)
        AgentChatAnnouncer.post(
            row.action == .signIn ? "Opening sign-in for \(row.name) in your browser" : "Reconnecting \(row.name)")
        Task {
            switch await AgentChatCommands.mcp(row, perform: perform) {
            case .open(let url): openURL(url)
            case .sent: break
            case .failed: busy.remove(row.name)
            }
        }
    }
}

/// A panel's quiet one-line state: "None", "None saved.", "Unavailable".
struct AgentChatPanelNote: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textTertiary)
    }
}

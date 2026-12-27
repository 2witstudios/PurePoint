import SwiftUI

// The header, usage popover and plan panel (CHAT-3.5, Conversation.dc.html and States.dc.html).

/// The header strip: title and subtitle, status pill, chips, cost and ⋯, on one row at every
/// width (items shorten, then move into ⋯), over the context line: the bottom border, filled with
/// the share of the context in use and marked where the agent compacts.
/// On iPhone and in compact width, usage and plan open in sheets (REQ-CHATUI-058).
struct AgentChatHeaderBar: View {
    let title: String
    let subtitle: String
    let snapshot: ConversationSnapshot?
    /// The plan button: shown when there is a plan and the panel is not beside the transcript.
    var plan: AgentChatPlanProgress? = nil
    var canAct = true
    var onCompact: (() -> Void)? = nil
    var phoneLayout = false
    /// The CLI-parity controls (⋯ menu, shells, MCP, context breakdown); nil hides them.
    var actions: AgentChatActions? = nil
    var agentName: String = ""
    var project: String? = nil

    @Environment(\.agentChatRole) private var role
    @Environment(\.agentChatComputer) private var computer
    @State private var showsLevel = false
    /// The level from the ⋯ menu: presented from the title, since the chip is not in the row.
    @State private var showsLevelFromMenu = false
    @State private var showsUsage = false
    @State private var showsPlan = false
    @State private var showsTriggers = false
    /// Triggers from the ⋯ menu: presented from the title, since the chip is not in the row.
    @State private var showsTriggersFromMenu = false
    /// Plan from the ⋯ menu: presented from the title, since the chip is not in the row.
    @State private var showsPlanFromMenu = false
    /// The Limit chip opened Usage: move focus to Limits.
    @State private var focusLimits = false
    @State private var tier: AgentChatHeaderTier = .full
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var isCompact: Bool { phoneLayout || sizeClass == .compact }
    #else
    private let isCompact = false
    #endif

    var body: some View {
        VStack(spacing: 0) {
            bar
            if let computer { AgentChatInUseLine(computer: computer) }
        }
    }

    private var bar: some View {
        VStack(alignment: .trailing, spacing: AgentChatTheme.space8) {
            headerRow
            if isCompact, let plan { planButton(plan) }
        }
        .padding(.horizontal, isCompact || tier < .compact ? AgentChatTheme.space16 : AgentChatTheme.space20)
        .padding(.vertical, AgentChatTheme.space12)
        .onGeometryChange(for: AgentChatHeaderTier.self) { AgentChatHeaderTier.of(width: $0.size.width) } action: {
            tier = $0
        }
        .overlay(alignment: .bottom) { contextLine }
    }

    private var headerRow: some View {
        HStack(alignment: .center, spacing: AgentChatTheme.space12) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text(title).font(AgentChatTheme.titleFont).lineLimit(1)
                    if let role { AgentChatRoleBadge(role: role) }
                }
                if !subtitle.isEmpty {
                    Text(subtitle).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .lineLimit(1).truncationMode(.middle)
                }
            }
            .accessibilityElement(children: .combine)
            .frame(minWidth: 48, maxWidth: .infinity, alignment: .leading)
            .modifier(planFromMenu)
            .modifier(triggersFromMenu)
            .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsLevelFromMenu) { levelPanel })
            // Sized to their words on one line: the title gives way, never these.
            HStack(spacing: AgentChatTheme.space8) {
                if tier.showsSecondaryChips || isCompact, let headline = computer?.headline { levelButton(headline) }
                AgentChatStatusPill(
                    turn: snapshot?.turn, pendingRequests: snapshot?.requests.count ?? 0,
                    activity: snapshot?.session.activity,
                    reviewing: snapshot.map { AgentChatReviewResult.isReviewing(items: $0.items, turn: $0.turn) } ?? false,
                    tier: tier)
                if tier.showsSecondaryChips || isCompact, let triggersChip { triggersButton(triggersChip) }
                if !isCompact, tier.showsSecondaryChips, let plan { planButton(plan) }
                if !phoneLayout, let snapshot {
                    if tier.showsSecondaryChips {
                        AgentChatShellsChip(
                            snapshot: snapshot, canAct: canAct, perform: actions?.perform, isSheet: isCompact,
                            short: tier < .full)
                    }
                    limitChip(snapshot)
                }
                if isCompact { usageIconButton } else if tier.showsSecondaryChips { usageChipWithoutLine }
                if !isCompact, tier.showsSecondaryChips, let snapshot, let cost = AgentChatUsageSummary.cost(snapshot) {
                    Text(cost).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .monospacedDigit().lineLimit(1).padding(.horizontal, 4)
                }
                if !phoneLayout, let snapshot, let actions {
                    AgentChatMoreMenu(
                        snapshot: snapshot, title: title, agentName: agentName, project: project, canAct: canAct,
                        actions: actions, isSheet: isCompact, overflow: overflow(snapshot).items,
                        onOverflow: { kind in
                            switch kind {
                            case .computer: showsLevelFromMenu = true
                            case .usage, .shells: showsUsage = true
                            case .triggers: showsTriggersFromMenu = true
                            case .plan: showsPlanFromMenu = true
                            }
                        })
                }
            }
            .fixedSize()
        }
    }

    private func overflow(_ snapshot: ConversationSnapshot) -> AgentChatHeaderOverflow {
        AgentChatHeaderOverflow(
            tier: isCompact ? .full : tier, context: AgentChatContextUsage(usage: snapshot.session.usage),
            cost: AgentChatUsageSummary.cost(snapshot), plan: plan,
            shells: AgentChatShells(snapshot: snapshot, nowMs: ConversationSnapshot.nowMs()), triggers: triggersChip,
            computer: computer.flatMap { computer in computer.headline.map { (computer.name, $0) } })
    }

    /// "Ask me first": how much the agent may do with the apps on its computer, and whether anything
    /// there asks the person.
    private func levelButton(_ headline: String) -> some View {
        Button(headline) { showsLevel = true }
            .buttonStyle(AgentChatChipButtonStyle())
            .lineLimit(1)
            .accessibilityLabel("Apps on \(computer?.name ?? ""): \(headline)")
            .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsLevel) { levelPanel })
    }

    @ViewBuilder
    private var levelPanel: some View {
        if let computer {
            AgentChatLevelPanel(computer: computer, close: { (showsLevel, showsLevelFromMenu) = (false, false) })
        }
    }

    private var triggersChip: TriggersChip? { actions?.triggers?.summary.map(TriggersChip.init) }

    /// "⚡ Triggers 2" with an amber dot while one is paused; opens the panel.
    private func triggersButton(_ chip: TriggersChip) -> some View {
        Button { showsTriggers = true } label: { TriggersChipLabel(chip: chip, tier: isCompact ? .compact : tier) }
            .buttonStyle(AgentChatChipButtonStyle())
            .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsTriggers) { triggersPanel })
    }

    private var triggersFromMenu: AgentChatHeaderPresentation<AnyView> {
        AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsTriggersFromMenu) { AnyView(triggersPanel) }
    }

    @ViewBuilder
    private var triggersPanel: some View {
        if let actions, let triggers = actions.triggers {
            AgentChatTriggersPanel(
                triggers: triggers, canAct: canAct, listSavedPrompts: actions.listSavedPrompts,
                openCommitChecks: actions.openCommitChecks.map(closingTriggers),
                managePresets: actions.managePresets.map(closingTriggers), isSheet: isCompact)
        }
    }

    /// What opens elsewhere in the app closes the panel first.
    private func closingTriggers(_ open: @escaping () -> Void) -> () -> Void {
        {
            (showsTriggers, showsTriggersFromMenu) = (false, false)
            open()
        }
    }

    /// The bottom border. With a context window it fills with the share in use, marks where the
    /// agent compacts, and opens Usage; without one it is a plain rule.
    @ViewBuilder
    private var contextLine: some View {
        let usage = snapshot.map { AgentChatUsageSummary(snapshot: $0) }
        let line = AgentChatContextLine(
            usage: snapshot?.session.usage,
            compacting: AgentChatCompactionText.compactingSince(snapshot?.session.activity) != nil)
        Group {
            if let line {
                Button { showsUsage = true } label: { AgentChatContextLineView(line: line) }
                    .buttonStyle(.plain)
                    .help(line.helpText)
                    .accessibilityLabel(line.accessibilityLabel)
                    .accessibilityHint("Shows usage")
            } else {
                Rectangle().fill(AgentChatTheme.border).frame(height: 1).frame(maxWidth: .infinity)
            }
        }
        .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsUsage) {
            if let usage, let snapshot {
                let compact = canAct && usage.canCompact ? onCompact : nil
                AgentChatUsagePopover(
                    usage: usage, onCompact: compact.map { compact in { showsUsage = false; compact() } },
                    perform: actions?.perform, canAct: canAct, focusLimits: focusLimits,
                    shells: phoneLayout || !tier.showsSecondaryChips ? snapshot : nil)
                .presentationDetents([.medium, .large])
                .onDisappear { focusLimits = false }
            }
        })
    }

    private var planFromMenu: AgentChatHeaderPresentation<AnyView> {
        AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsPlanFromMenu) {
            AnyView(plan.map { AgentChatPlanPanel(plan: $0, isPopover: true).presentationDetents([.medium, .large]) })
        }
    }

    private func planButton(_ plan: AgentChatPlanProgress) -> some View {
        Button(tier == .compact && !isCompact ? plan.shortChipText : plan.chipText) { showsPlan = true }
            .buttonStyle(AgentChatChipButtonStyle())
            .lineLimit(1)
            .accessibilityLabel("Plan, \(plan.countText)")
            .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsPlan) {
                AgentChatPlanPanel(plan: plan, isPopover: true)
                    .presentationDetents([.medium, .large])
            })
    }

    /// "Limit 87%" in amber once any usage window warns, shortening with the width to "87%" and
    /// then the clock alone; opens Usage on its Limits.
    @ViewBuilder
    private func limitChip(_ snapshot: ConversationSnapshot) -> some View {
        let limits = AgentChatLimits(windows: snapshot.session.rateLimits, nowMs: ConversationSnapshot.nowMs())
        if limits.hasChip {
            Button {
                focusLimits = true
                showsUsage = true
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "clock").font(.system(size: 11, weight: .medium))
                    if let text = limits.chipText(tier: tier) { Text(text).monospacedDigit().lineLimit(1) }
                }
                .foregroundStyle(AgentChatTheme.warningText)
                .fixedSize()
            }
            .buttonStyle(AgentChatChipButtonStyle(tint: AgentChatTheme.warningBackground))
            .accessibilityLabel(limits.chipAccessibilityLabel)
        }
    }

    /// Without a context window there is no line to open Usage from: a chip does, showing the
    /// tokens in use when the agent reports them (Compact now, Limits and MCP stay reachable).
    @ViewBuilder
    private var usageChipWithoutLine: some View {
        if let snapshot, AgentChatContextLine(usage: snapshot.session.usage) == nil {
            let usage = AgentChatUsageSummary(snapshot: snapshot)
            if usage.context != nil || usage.canCompact || !usage.limits.windows.isEmpty || usage.mcp != nil {
                Button { showsUsage = true } label: {
                    Text(usage.context?.headerText ?? "Usage").monospacedDigit().lineLimit(1)
                }
                .buttonStyle(AgentChatChipButtonStyle())
                .fixedSize()
                .accessibilityLabel(usage.context?.accessibilityLabel ?? "Usage")
            }
        }
    }

    /// iPhone and compact iPad: Usage as an icon, opening its sheet.
    @ViewBuilder
    private var usageIconButton: some View {
        if snapshot != nil {
            Button { showsUsage = true } label: { Image(systemName: "chart.pie") }
                .buttonStyle(AgentChatChipButtonStyle())
                .accessibilityLabel(
                    AgentChatContextLine(usage: snapshot?.session.usage)?.accessibilityLabel ?? "Usage")
        }
    }
}

/// The role an agent is held to, beside its title.
struct AgentChatRoleBadge: View {
    let role: String

    var body: some View {
        // A role's name is short: the title gives way.
        Text(role).font(.system(size: 11)).foregroundStyle(AgentChatTheme.textSecondary)
            .lineLimit(1).fixedSize()
            .padding(.horizontal, 6).padding(.vertical, 1)
            .outline(AgentChatTheme.border, in: .capsule)
            .help(Roles.enforcement(role))
            .accessibilityLabel("Role: \(role)")
    }
}

/// What the level in the header means, and why the agent has it.
struct AgentChatLevelPanel: View {
    let computer: AgentChatComputer
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let headline = computer.headline {
                Text(headline).font(.system(size: 13, weight: .semibold)).accessibilityAddTraits(.isHeader)
                if let level = computer.shownLevel {
                    // "Agents ask you" isn't so while nothing does.
                    if !computer.neverAsks || level.trust != .ask {
                        Text(level.trust.sentence(on: computer.name)).foregroundStyle(AgentChatTheme.textSecondary)
                    }
                    Text(level.why(on: computer.name))
                }
                if computer.neverAsks {
                    Text(NeverAsk.means).fontWeight(.medium)
                    Text(NeverAsk.details(on: computer.name)).foregroundStyle(AgentChatTheme.textSecondary)
                    if let place = computer.changedIn { Text("You can turn it off in \(place).") }
                }
                if let openSettings = computer.openSettings {
                    Button("Computer use settings…") {
                        close()
                        openSettings()
                    }
                }
            } else {
                // It changed while this was open.
                Text("The agent can’t use the apps on \(computer.name) now.").foregroundStyle(AgentChatTheme.textSecondary)
            }
        }
        .font(AgentChatTheme.smallFont).lineSpacing(2)
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, 16).padding(.vertical, 14)
        .frame(maxWidth: 310, alignment: .leading)
        .background(AgentChatTheme.raised)
    }
}

/// "Using Safari on this Mac", under the header while an agent uses an app.
struct AgentChatInUseLine: View {
    let computer: AgentChatComputer

    var body: some View {
        let apps = computer.appsInUse
        Group {
            if let apps {
                HStack(spacing: 10) {
                    Circle().fill(AgentChatTheme.accent).frame(width: 7, height: 7).accessibilityHidden(true)
                    Text("Using \(apps)").font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textPrimary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, AgentChatTheme.space20).padding(.vertical, AgentChatTheme.space8)
                .background(AgentChatTheme.accent.opacity(0.12))
                .overlay(alignment: .bottom) { Rectangle().fill(AgentChatTheme.border).frame(height: 1) }
                .accessibilityIdentifier("agent-chat-in-use")
            }
        }
        .onChange(of: apps) { _, apps in
            if let apps { AccessibilityNotification.Announcement("Using \(apps)").post() }
        }
    }
}

/// The context line's drawing: a 2-point track, the fill, and a red mark where the agent
/// compacts. It fills the header's last 2 points, so nothing shows between them; only the mark
/// hangs below. Its tap target is taller than the line.
struct AgentChatContextLineView: View {
    let line: AgentChatContextLine
    @State private var pulse = false

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            ZStack(alignment: .bottomLeading) {
                Color.clear
                Rectangle().fill(AgentChatTheme.border).frame(height: 2)
                Rectangle().fill(fill).frame(width: width * line.fraction, height: 2)
                    .opacity(line.tone == .compacting && pulse ? 0.35 : 1)
                if let mark = line.mark {
                    RoundedRectangle(cornerRadius: 1).fill(AgentChatTheme.error)
                        .frame(width: 2, height: 8)
                        .offset(x: min(max(0, width * mark - 1), width - 2), y: 3)
                }
            }
        }
        .frame(height: 10)
        .contentShape(Rectangle())
        .onAppear { if line.tone == .compacting { startPulse() } }
        .onChange(of: line.tone == .compacting) { _, compacting in
            if compacting { startPulse() } else { pulse = false }
        }
        .accessibilityHidden(true)
    }

    private func startPulse() {
        withAnimation(.easeInOut(duration: 0.8).repeatForever(autoreverses: true)) { pulse = true }
    }

    private var fill: Color {
        switch line.tone {
        case .room: return AgentChatTheme.addText
        case .near: return AgentChatTheme.warning
        case .critical: return AgentChatTheme.error
        case .neutral: return AgentChatTheme.textTertiary
        case .compacting: return AgentChatTheme.accent
        }
    }
}

struct AgentChatHeaderPresentation<Panel: View>: ViewModifier {
    let isSheet: Bool
    @Binding var isPresented: Bool
    @ViewBuilder var panel: () -> Panel

    func body(content: Content) -> some View {
        if isSheet {
            content.sheet(isPresented: $isPresented) {
                panel().modifier(AgentChatSheetChrome(dismiss: { isPresented = false }))
            }
        } else {
            content.popover(isPresented: $isPresented, content: panel)
        }
    }
}

/// A popover shown as a sheet (iPhone, compact iPad): a grabber, medium and large heights, and
/// Done, which Esc presses with a hardware keyboard.
struct AgentChatSheetChrome: ViewModifier {
    let dismiss: () -> Void

    func body(content: Content) -> some View {
        VStack(spacing: 0) {
            HStack {
                Spacer()
                Button("Done", action: dismiss)
                    .font(AgentChatTheme.bodyFont.weight(.semibold))
                    .foregroundStyle(AgentChatTheme.accentText)
                    .buttonStyle(.plain)
                    .keyboardShortcut(.cancelAction)
                    .frame(minHeight: 44)
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            content
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }
}

/// "Ready", "Working · 0:48" (ticking from the daemon's turn start), "Waiting for you", "Failed",
/// and the transient activity states: "Retrying 2/5 · 0:08" and "Overloaded · retry in 8s" in
/// amber, "Compacting · 0:21" in the accent.
struct AgentChatStatusPill: View {
    let turn: ConversationTurn?
    let pendingRequests: Int
    var activity: ConversationActivity? = nil
    /// A Codex review turn: "Reviewing" instead of "Working".
    var reviewing = false
    /// How much of the label fits (`AgentChatStatus.label(tier:)`); the dot always shows.
    var tier: AgentChatHeaderTier = .full

    var body: some View {
        let ticking = AgentChatStatus.derive(
            turn: turn, pendingRequests: pendingRequests, activity: activity, nowMs: ConversationSnapshot.nowMs()
        ).ticks
        TimelineView(.periodic(from: .now, by: ticking ? 1 : 3600)) { context in
            let status = AgentChatStatus.derive(
                turn: turn, pendingRequests: pendingRequests, activity: activity,
                nowMs: Int64(context.date.timeIntervalSince1970 * 1000), reviewing: reviewing)
            HStack(spacing: 6) {
                if status.isActivity {
                    ProgressView().controlSize(.mini).tint(color(status)).frame(width: 9, height: 9)
                } else {
                    Circle().fill(color(status)).frame(width: 7, height: 7)
                }
                if let label = status.label(tier: tier) { Text(label).monospacedDigit().lineLimit(1) }
            }
            .fixedSize()
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(textColor(status))
            .padding(.horizontal, status.label(tier: tier) == nil ? 9 : 10).padding(.vertical, 6)
            .background(color(status).opacity(0.12), in: Capsule())
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(status.accessibilityLabel)
        }
    }

    private func color(_ status: AgentChatStatus) -> Color {
        switch status.tone {
        case .ready: return AgentChatTheme.addText
        case .accent: return AgentChatTheme.accent
        case .amber: return AgentChatTheme.warning
        case .failed: return AgentChatTheme.error
        }
    }

    private func textColor(_ status: AgentChatStatus) -> Color {
        switch status.tone {
        case .ready: return AgentChatTheme.textSecondary
        case .accent: return AgentChatControlsStyle.lightAccent
        case .amber: return AgentChatTheme.warningText
        case .failed: return AgentChatTheme.error
        }
    }
}

/// The context ring: a track and the used fraction from the top, clockwise.
struct AgentChatContextRing: View {
    let fraction: Double
    var size: CGFloat = 16
    var lineWidth: CGFloat = 2.5
    var tint: Color = AgentChatTheme.textSecondary

    var body: some View {
        ZStack {
            Circle().stroke(AgentChatControlsStyle.track, lineWidth: lineWidth)
            Circle().trim(from: 0, to: max(0, min(1, fraction)))
                .stroke(tint, style: StrokeStyle(lineWidth: lineWidth, lineCap: .round))
                .rotationEffect(.degrees(-90))
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// The usage popover (sheet on iPhone): context, its breakdown, tokens, cost, limits, model,
/// MCP (with Reconnect and Sign in), account, Compact now.
struct AgentChatUsagePopover: View {
    let usage: AgentChatUsageSummary
    var onCompact: (() -> Void)? = nil
    /// Runs the popover's actions (context breakdown, MCP); nil hides them.
    var perform: ((ConversationAction) async -> ConversationActionResult?)? = nil
    var canAct = true
    /// Opened from the Limit chip: Limits takes focus.
    var focusLimits = false
    /// The iPhone has no shells chip: its Usage sheet lists them, with Stop.
    var shells: ConversationSnapshot? = nil

    @State private var breakdown: AgentChatContextBreakdown?
    @AccessibilityFocusState private var limitsFocused: Bool

    var body: some View {
        content
        .frame(minWidth: 260, idealWidth: 300, maxWidth: 340, alignment: .leading)
        .background(AgentChatTheme.raised)
        .task {
            guard let perform else { return }
            breakdown = await AgentChatCommands.contextBreakdown(usage, perform: perform)
        }
        .onAppear { if focusLimits { limitsFocused = true } }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let context = usage.context {
                HStack(spacing: 12) {
                    if context.window != nil {
                        AgentChatContextRing(fraction: context.fraction, size: 40, lineWidth: 4.5, tint: AgentChatTheme.accent)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(context.summary).font(.system(size: 15, weight: .semibold)).monospacedDigit()
                        Text(context.caption).font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            if let breakdown {
                AgentChatContextBreakdownView(breakdown: breakdown)
            }
            if !usage.tokenRows.isEmpty {
                VStack(spacing: 8) {
                    ForEach(usage.tokenRows, id: \.label) { row in self.row(row.label, value: Text(row.value).monospacedDigit()) }
                }
            }
            if !usage.limits.windows.isEmpty {
                Rectangle().fill(AgentChatTheme.border).frame(height: 1)
                AgentChatLimitsSection(limits: usage.limits)
                    .accessibilityFocused($limitsFocused)
            }
            if let shells, AgentChatShells(snapshot: shells, nowMs: ConversationSnapshot.nowMs()).chipText != nil {
                let canStop = AgentChatShells(snapshot: shells, nowMs: 0).canStop
                Rectangle().fill(AgentChatTheme.border).frame(height: 1)
                VStack(alignment: .leading, spacing: 8) {
                    AgentChatPopoverSection("Background shells")
                    AgentChatShellsList(snapshot: shells, perform: canAct && canStop ? perform : nil)
                }
            }
            let details = usage.model != nil || usage.mcp != nil || usage.account != nil
            if details {
                Rectangle().fill(AgentChatTheme.border).frame(height: 1)
                VStack(spacing: 8) {
                    if let model = usage.model { row("Model", value: Text(model)) }
                    if !usage.mcpServers.isEmpty {
                        AgentChatMcpRows(rows: usage.mcpServers, perform: canAct ? perform : nil)
                    } else if let mcp = usage.mcp {
                        row("MCP", value: HStack(spacing: 6) {
                            Circle().fill(mcp.allConnected ? AgentChatTheme.addText : AgentChatTheme.warning).frame(width: 7, height: 7)
                            Text(mcp.text)
                        })
                    }
                    if let account = usage.account { row("Account", value: Text(account)) }
                }
            }
            if usage.canCompact, let onCompact {
                Button("Compact now", action: onCompact)
                    .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 34))
                    .frame(maxWidth: .infinity)
            }
        }
        .font(AgentChatTheme.smallFont)
        .padding(16)
    }

    private func row(_ label: String, value: some View) -> some View {
        HStack {
            Text(label).foregroundStyle(AgentChatTheme.textTertiary)
            Spacer(minLength: 12)
            value.foregroundStyle(AgentChatTheme.textPrimary)
        }
        .accessibilityElement(children: .combine)
    }
}

/// The plan panel: "Plan", "3 of 5", a progress bar and each step's mark.
struct AgentChatPlanPanel: View {
    let plan: AgentChatPlanProgress
    /// In a popover or sheet rather than beside the transcript.
    var isPopover = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Plan").font(.system(size: 13, weight: .semibold)).accessibilityAddTraits(.isHeader)
                Spacer()
                Text(plan.countText).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
            }
            GeometryReader { proxy in
                ZStack(alignment: .leading) {
                    Capsule().fill(AgentChatControlsStyle.track)
                    Capsule().fill(AgentChatTheme.accent).frame(width: proxy.size.width * plan.fraction)
                }
            }
            .frame(height: 4)
            .accessibilityHidden(true)
            ForEach(Array(plan.steps.enumerated()), id: \.offset) { _, step in
                HStack(alignment: .top, spacing: 10) {
                    mark(step.state).frame(width: 16, height: 16).padding(.top, 1)
                    Text(step.text)
                        .font(AgentChatTheme.smallFont).lineSpacing(2)
                        .foregroundStyle(textColor(step.state))
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .combine)
                .accessibilityValue(step.state == .done ? "Done" : step.state == .active ? "In progress" : "")
            }
        }
        .padding(.horizontal, 16).padding(.vertical, 14)
        .frame(width: isPopover ? 300 : nil, alignment: .leading)
        .frame(minWidth: isPopover ? nil : 240, maxWidth: isPopover ? nil : 260, alignment: .leading)
        .background(isPopover ? AgentChatTheme.raised : AgentChatControlsStyle.planPanel)
        .clipShape(RoundedRectangle(cornerRadius: isPopover ? 0 : AgentChatTheme.radius14))
        .outline(isPopover ? .clear : AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius14))
    }

    @ViewBuilder
    private func mark(_ state: AgentChatPlanProgress.StepState) -> some View {
        switch state {
        case .done:
            Image(systemName: "checkmark").font(.system(size: 11, weight: .bold)).foregroundStyle(AgentChatTheme.addText)
        case .active:
            ZStack {
                Circle().strokeBorder(AgentChatTheme.accent, lineWidth: 2)
                Circle().fill(AgentChatTheme.accent).frame(width: 5, height: 5)
            }
            .padding(2)
        case .todo:
            Circle().strokeBorder(AgentChatControlsStyle.todoRing, lineWidth: 1.6).padding(2)
        }
    }

    private func textColor(_ state: AgentChatPlanProgress.StepState) -> Color {
        switch state {
        case .done: return AgentChatTheme.textSecondary
        case .active: return AgentChatTheme.textPrimary
        case .todo: return AgentChatTheme.textTertiary
        }
    }
}

/// The header's chip buttons (ring, plan): a pill on the raised surface.
struct AgentChatChipButtonStyle: ButtonStyle {
    /// The resting fill; the Limit chip's is amber.
    var tint: Color = AgentChatTheme.raised

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(AgentChatTheme.textSecondary)
            .padding(.horizontal, 10).frame(height: 30)
            .background(configuration.isPressed ? AgentChatTheme.chip : tint, in: Capsule())
            .contentShape(Capsule())
    }
}

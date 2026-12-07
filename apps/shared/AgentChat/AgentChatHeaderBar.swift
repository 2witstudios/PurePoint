import SwiftUI

// The header, usage popover and plan panel (CHAT-3.5, Conversation.dc.html and States.dc.html).

/// The header strip: title and subtitle, status pill, usage button, and cost.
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

    @State private var showsUsage = false
    @State private var showsPlan = false
    /// The Limit chip opened Usage: move focus to Limits.
    @State private var focusLimits = false
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var isCompact: Bool { phoneLayout || sizeClass == .compact }
    #else
    private let isCompact = false
    #endif

    var body: some View {
        VStack(alignment: .trailing, spacing: AgentChatTheme.space8) {
            headerRow
            if isCompact, let plan { planButton(plan) }
        }
        .padding(.horizontal, isCompact ? AgentChatTheme.space16 : AgentChatTheme.space20)
        .padding(.vertical, AgentChatTheme.space12)
        .overlay(alignment: .bottom) { Rectangle().fill(AgentChatTheme.border).frame(height: 1) }
    }

    private var headerRow: some View {
        HStack(alignment: .center, spacing: AgentChatTheme.space12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(AgentChatTheme.titleFont).lineLimit(1)
                if !subtitle.isEmpty {
                    Text(subtitle).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .lineLimit(1).truncationMode(.middle)
                }
            }
            .accessibilityElement(children: .combine)
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: AgentChatTheme.space8) {
                AgentChatStatusPill(
                    turn: snapshot?.turn, pendingRequests: snapshot?.requests.count ?? 0,
                    activity: snapshot?.session.activity,
                    reviewing: snapshot.map { AgentChatReviewResult.isReviewing(items: $0.items, turn: $0.turn) } ?? false)
                if !isCompact, let plan { planButton(plan) }
                if !phoneLayout, let snapshot {
                    AgentChatShellsChip(
                        snapshot: snapshot, canAct: canAct, perform: actions?.perform, isSheet: isCompact)
                    limitChip(snapshot)
                }
                usageButton
                if !isCompact, let snapshot, let cost = AgentChatUsageSummary.cost(snapshot) {
                    Text(cost).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .monospacedDigit().padding(.horizontal, 4)
                }
                if !phoneLayout, let snapshot, let actions {
                    AgentChatMoreMenu(
                        snapshot: snapshot, title: title, agentName: agentName, project: project, canAct: canAct,
                        actions: actions, isSheet: isCompact)
                }
            }
        }
    }

    private func planButton(_ plan: AgentChatPlanProgress) -> some View {
        Button(plan.chipText) { showsPlan = true }
            .buttonStyle(AgentChatChipButtonStyle())
            .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsPlan) {
                AgentChatPlanPanel(plan: plan, isPopover: true)
                    .presentationDetents([.medium, .large])
            })
    }

    /// "Limit 86%" in amber once any usage window warns; opens Usage on its Limits.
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
                    Text(limits.chipText).monospacedDigit()
                }
                .foregroundStyle(AgentChatTheme.warningText)
            }
            .buttonStyle(AgentChatChipButtonStyle(tint: AgentChatTheme.warningBackground))
            .accessibilityLabel(limits.chipAccessibilityLabel)
        }
    }

    @ViewBuilder
    private var usageButton: some View {
        if let snapshot {
            let usage = AgentChatUsageSummary(snapshot: snapshot)
            let compact = canAct && usage.canCompact ? onCompact : nil
            if isCompact || usage.context != nil || compact != nil || !usage.limits.windows.isEmpty {
                Button { showsUsage = true } label: {
                    if isCompact {
                        Image(systemName: "chart.pie")
                    } else if let context = usage.context {
                        HStack(spacing: 6) {
                            if context.window != nil {
                                AgentChatContextRing(fraction: context.fraction, size: 16, lineWidth: 2.5)
                            }
                            Text(context.headerText).monospacedDigit()
                        }
                    } else {
                        Text("Usage")
                    }
                }
                .buttonStyle(AgentChatChipButtonStyle())
                .accessibilityLabel(usage.context?.accessibilityLabel ?? "Usage")
                .modifier(AgentChatHeaderPresentation(isSheet: isCompact, isPresented: $showsUsage) {
                    AgentChatUsagePopover(
                        usage: usage, onCompact: compact.map { compact in { showsUsage = false; compact() } },
                        perform: actions?.perform, canAct: canAct, focusLimits: focusLimits)
                    .presentationDetents([.medium, .large])
                    .onDisappear { focusLimits = false }
                })
            }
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
                Text(status.label).monospacedDigit()
            }
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(textColor(status))
            .padding(.horizontal, 10).padding(.vertical, 6)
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
            guard usage.canBreakDownContext, let perform, let result = await perform(.contextBreakdown) else { return }
            breakdown = AgentChatContextBreakdown(result)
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
                        Text("context used").font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary)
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
        .overlay {
            if !isPopover { RoundedRectangle(cornerRadius: AgentChatTheme.radius14).strokeBorder(AgentChatTheme.chip) }
        }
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

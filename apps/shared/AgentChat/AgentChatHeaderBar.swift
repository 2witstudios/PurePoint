import SwiftUI

// The header, usage popover and plan panel (CHAT-3.5, Conversation.dc.html and States.dc.html).

/// An overflow menu item the host offers.
struct AgentChatHeaderAction: Identifiable {
    let title: String
    let systemImage: String
    var isDestructive = false
    let perform: () -> Void
    var id: String { title }
}

/// The header strip: logo, title and subtitle; status pill, context ring, cost and overflow menu.
/// On iPhone, the ring and cost are in the usage sheet (REQ-CHATUI-058).
struct AgentChatHeaderBar: View {
    let title: String
    let subtitle: String
    let snapshot: ConversationSnapshot?
    /// The plan button: shown when there is a plan and the panel is not beside the transcript.
    var plan: AgentChatPlanProgress? = nil
    var canAct = true
    var onCompact: (() -> Void)? = nil
    var actions: [AgentChatHeaderAction] = []
    var phoneLayout = false

    @State private var showsUsage = false
    @State private var showsPlan = false
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var isCompact: Bool { sizeClass == .compact }
    #else
    private let isCompact = false
    #endif

    var body: some View {
        HStack(alignment: .center, spacing: AgentChatTheme.space12) {
            HStack(spacing: 10) {
                AgentChatCardLogo(size: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(AgentChatTheme.titleFont).lineLimit(1)
                    if !subtitle.isEmpty {
                        Text(subtitle).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                            .lineLimit(1).truncationMode(.middle)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: AgentChatTheme.space8) {
                AgentChatStatusPill(turn: snapshot?.turn, pendingRequests: snapshot?.requests.count ?? 0)
                if let plan {
                    Button((phoneLayout || isCompact) ? plan.countText : plan.chipText) { showsPlan = true }
                        .buttonStyle(AgentChatChipButtonStyle())
                        .accessibilityLabel(plan.chipText)
                        .modifier(AgentChatHeaderPresentation(isSheet: phoneLayout, isPresented: $showsPlan) {
                            AgentChatPlanPanel(plan: plan, isPopover: true)
                                .presentationDetents([.medium, .large])
                        })
                }
                if let snapshot, let usage = usageSummary(snapshot) {
                    Button { showsUsage = true } label: {
                        HStack(spacing: 6) {
                            if phoneLayout {
                                Image(systemName: "chart.pie")
                            } else if let context = usage.context {
                                if context.window != nil {
                                    AgentChatContextRing(fraction: context.fraction, size: 16, lineWidth: 2.5)
                                }
                                if !isCompact || context.window == nil { Text(context.headerText).monospacedDigit() }
                            }
                        }
                    }
                    .buttonStyle(AgentChatChipButtonStyle())
                    .accessibilityLabel(usage.context?.accessibilityLabel ?? "Usage")
                    .modifier(AgentChatHeaderPresentation(isSheet: phoneLayout, isPresented: $showsUsage) {
                        AgentChatUsagePopover(
                            usage: usage, canAct: canAct,
                            onCompact: onCompact.map { compact in { showsUsage = false; compact() } })
                        .presentationDetents([.medium])
                    })
                }
                if !phoneLayout, !isCompact, let snapshot, let cost = AgentChatUsageSummary.cost(snapshot) {
                    Text(cost).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .monospacedDigit().padding(.horizontal, 4)
                }
                if !actions.isEmpty {
                    Menu {
                        ForEach(actions) { action in
                            Button(role: action.isDestructive ? .destructive : nil, action: action.perform) {
                                Label(action.title, systemImage: action.systemImage)
                            }
                        }
                    } label: {
                        Image(systemName: "ellipsis").font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(AgentChatTheme.textTertiary)
                            .frame(width: 32, height: 32).contentShape(Rectangle())
                    }
                    .menuIndicator(.hidden)
                    .buttonStyle(.plain)
                    .fixedSize()
                    .disabled(!canAct)
                    .accessibilityLabel("More options")
                }
            }
        }
        .padding(.horizontal, AgentChatTheme.space20)
        .padding(.vertical, AgentChatTheme.space12)
        .overlay(alignment: .bottom) { Rectangle().fill(AgentChatTheme.border).frame(height: 1) }
    }

    private func usageSummary(_ snapshot: ConversationSnapshot) -> AgentChatUsageSummary? {
        let usage = AgentChatUsageSummary(snapshot: snapshot)
        return usage.context != nil || (phoneLayout && !usage.tokenRows.isEmpty) ? usage : nil
    }
}

private struct AgentChatHeaderPresentation<Panel: View>: ViewModifier {
    let isSheet: Bool
    @Binding var isPresented: Bool
    @ViewBuilder var panel: () -> Panel

    func body(content: Content) -> some View {
        if isSheet {
            content.sheet(isPresented: $isPresented, content: panel)
        } else {
            content.popover(isPresented: $isPresented, content: panel)
        }
    }
}

/// "Ready", "Working · 0:48" (ticking from the daemon's turn start), "Waiting for you", "Failed".
struct AgentChatStatusPill: View {
    let turn: ConversationTurn?
    let pendingRequests: Int

    var body: some View {
        let running = turn?.status == "running" && pendingRequests == 0
        TimelineView(.periodic(from: .now, by: running ? 1 : 3600)) { context in
            let status = AgentChatStatus.derive(
                turn: turn, pendingRequests: pendingRequests,
                nowMs: Int64(context.date.timeIntervalSince1970 * 1000))
            HStack(spacing: 6) {
                Circle().fill(color(status)).frame(width: 7, height: 7)
                Text(status.label).monospacedDigit()
            }
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(textColor(status))
            .padding(.horizontal, 10).padding(.vertical, 6)
            .background(color(status).opacity(0.12), in: Capsule())
            .accessibilityElement(children: .combine)
        }
    }

    private func color(_ status: AgentChatStatus) -> Color {
        switch status {
        case .ready: return AgentChatTheme.addText
        case .working, .waiting: return AgentChatTheme.accent
        case .failed: return AgentChatTheme.error
        }
    }

    private func textColor(_ status: AgentChatStatus) -> Color {
        switch status {
        case .ready: return AgentChatTheme.textSecondary
        case .working, .waiting: return AgentChatControlsStyle.lightAccent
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
            Circle().trim(from: 0, to: max(0.001, min(1, fraction)))
                .stroke(tint, style: StrokeStyle(lineWidth: lineWidth, lineCap: .round))
                .rotationEffect(.degrees(-90))
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// The usage popover (sheet on iPhone): context, tokens, cost, model, MCP, account, Compact now.
struct AgentChatUsagePopover: View {
    let usage: AgentChatUsageSummary
    var canAct = true
    var onCompact: (() -> Void)? = nil

    var body: some View {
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
            if !usage.tokenRows.isEmpty {
                VStack(spacing: 8) {
                    ForEach(usage.tokenRows, id: \.label) { row in self.row(row.label, value: Text(row.value).monospacedDigit()) }
                }
            }
            let details = usage.model != nil || usage.mcp != nil || usage.account != nil
            if details {
                Rectangle().fill(AgentChatTheme.border).frame(height: 1)
                VStack(spacing: 8) {
                    if let model = usage.model { row("Model", value: Text(model)) }
                    if let mcp = usage.mcp {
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
                    .disabled(!canAct)
            }
        }
        .font(AgentChatTheme.smallFont)
        .padding(16)
        .frame(minWidth: 260, idealWidth: 280, maxWidth: 320, alignment: .leading)
        .background(AgentChatTheme.raised)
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
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(AgentChatTheme.textSecondary)
            .padding(.horizontal, 10).frame(height: 30)
            .background(configuration.isPressed ? AgentChatTheme.chip : AgentChatTheme.raised, in: Capsule())
            .contentShape(Capsule())
    }
}

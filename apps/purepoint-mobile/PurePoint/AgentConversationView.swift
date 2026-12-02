import SwiftUI

/// A chat agent on the iPhone (CHAT-5.2): the shared `AgentChatScreen` (`apps/shared/AgentChat/`)
/// driven by this agent's `PhoneConversation`, which reads and acts on it over the bridge.
/// The screen uses the phone layout: the plan is a header button
/// and usage opens as a sheet. A View only phone shows the same screen, but the composer and
/// approval buttons are disabled.
struct AgentConversationView: View {
    let conversation: PhoneConversation
    let agentName: String
    let agentType: String
    var project: String?
    var branch: String?
    var projectRoot: String?
    let onClose: () -> Void

    var body: some View {
        AgentChatScreen(
            controls: conversation, agentName: agentLabel, project: project, branch: branch,
            codeHighlighter: .regex, phoneLayout: true, fallbackTitle: agentName
        ) {
            AgentChatTranscript(followKey: conversation.snapshot?.revision ?? 0) {
                transcript
            }
        }
        .onDisappear(perform: onClose)
    }

    @ViewBuilder private var transcript: some View {
        let omitted = conversation.snapshot?.omittedItems ?? 0
        if omitted > 0 {
            Text("\(omitted) earlier \(omitted == 1 ? "item" : "items") not shown")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
        }
        AgentChatTranscriptItems(
            items: conversation.items,
            context: AgentChatTranscriptContext(agentName: agentLabel, projectRoot: projectRoot))
        AgentChatRequestList(
            snapshot: conversation.snapshot, answering: conversation.answering, canAct: conversation.canAct,
            onDecide: { conversation.respond(to: $0, decision: $1) })
        if (conversation.isStarting || conversation.isRunning) && conversation.requests.isEmpty
            && !AgentChatTranscriptBuilder.showsLiveActivity(conversation.items)
        {
            HStack(spacing: AgentChatTheme.space14) {
                AgentChatAvatar(size: AgentChatTheme.avatarSize)
                TypingDots()
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(agentLabel) is working")
        } else if let banner = AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            signedIn: nil, nowMs: ConversationSnapshot.nowMs())
        {
            AgentChatBannerView(
                banner: banner, agentName: agentLabel,
                onRetry: conversation.canAct ? { conversation.retry() } : nil)
        } else if let failure = conversation.snapshot?.turn?.failureText(agentName: agentLabel) {
            Label(failure, systemImage: "xmark.octagon")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
        }
    }

    /// The agent's product name, as the placeholder and header name it ("Message Claude").
    private var agentLabel: String {
        switch agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        case "": return agentName
        default: return agentType.capitalized
        }
    }
}

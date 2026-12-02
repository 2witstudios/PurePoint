import SwiftUI

/// A chat agent on the iPhone (CHAT-5.2): the shared `AgentChatScreen` (`apps/shared/AgentChat/`)
/// driven by this agent's `PhoneConversation`, which reads and acts on it over the bridge.
/// The header opens plan and usage sheets. With View only, the transcript stays live
/// and the composer and approval controls are hidden.
struct AgentConversationView: View {
    let conversation: PhoneConversation
    let agentName: String
    let agentType: String
    var project: String?
    var branch: String?
    var projectRoot: String?
    let onClose: () -> Void

    var body: some View {
        let banner = self.banner
        AgentChatScreen(
            controls: conversation, agentName: agentLabel, project: project, branch: branch,
            codeHighlighter: .regex, phoneLayout: true, fallbackTitle: agentName, welcomeBanner: banner
        ) {
            AgentChatTranscript(followKey: conversation.snapshot?.revision ?? 0) {
                transcript
                if let banner { transcriptBanner(banner) }
            }
        }
        .onDisappear(perform: onClose)
    }

    private var banner: AgentChatBanner? {
        AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            nowMs: ConversationSnapshot.nowMs())
    }

    private func transcriptBanner(_ banner: AgentChatBanner) -> some View {
        let retry: (() -> Void)? = conversation.canAct ? { conversation.retry() } : nil
        return AgentChatBannerView(
            banner: banner, agentName: agentLabel, onRetry: retry, canNotify: conversation.canAct)
    }

    @ViewBuilder private var transcript: some View {
        let omitted = conversation.snapshot?.omittedItems ?? 0
        if omitted > 0 {
            Text("\(omitted) earlier \(omitted == 1 ? "item" : "items") not shown")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
        }
        AgentChatTranscriptItems(
            items: conversation.items,
            context: AgentChatTranscriptContext(agentName: agentLabel, projectRoot: projectRoot,
                                                turn: conversation.snapshot?.turn))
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

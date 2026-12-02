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
    var onOpenSignInTerminal: ((String) async -> Void)? = nil
    let onClose: () -> Void

    var body: some View {
        let banner = self.banner
        AgentChatScreen(
            controls: conversation, agentName: agentLabel, project: project, branch: branch,
            codeHighlighter: .regex, phoneLayout: true, fallbackTitle: agentName, welcomeBanner: banner,
            onSignIn: signInAction
        ) {
            AgentChatTranscript(followKey: conversation.snapshot?.revision ?? 0, onReachTop: loadOlder) {
                transcript
                if let banner { transcriptBanner(banner) }
            }
        }
        .onDisappear(perform: onClose)
    }

    private var banner: AgentChatBanner? {
        AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            signedIn: conversation.signedIn,
            nowMs: ConversationSnapshot.nowMs())
    }

    private var signInAction: (() -> Void)? {
        guard conversation.canSignIn, let onOpenSignInTerminal else { return nil }
        return {
            Task {
                if let agentId = await conversation.signIn() { await onOpenSignInTerminal(agentId) }
            }
        }
    }

    private func loadOlder() {
        guard conversation.hasOlderItems else { return }
        Task { await conversation.loadOlder() }
    }

    private func transcriptBanner(_ banner: AgentChatBanner) -> some View {
        let retry: (() -> Void)? = conversation.canAct ? { conversation.retry() } : nil
        return AgentChatBannerView(
            banner: banner, agentName: agentLabel, onRetry: retry, onSignIn: signInAction,
            canNotify: conversation.canAct)
    }

    @ViewBuilder private var transcript: some View {
        AgentChatTranscriptItems(
            items: conversation.items,
            context: AgentChatTranscriptContext(
                agentName: agentLabel, projectRoot: projectRoot, turn: conversation.snapshot?.turn,
                loadAttachment: { await conversation.attachmentData(itemId: $0, index: $1) }))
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

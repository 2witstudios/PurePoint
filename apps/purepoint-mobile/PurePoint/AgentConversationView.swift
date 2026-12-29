import SwiftUI

/// A chat agent on the iPhone (CHAT-5.2): the shared `AgentChatScreen` (`apps/shared/AgentChat/`)
/// driven by this agent's `PhoneConversation`, which follows and acts on it through its machine's daemon.
/// The host can supply the workspace header. With View only, the transcript stays live
/// and the composer and approval controls are hidden.
struct AgentConversationView: View {
    let conversation: PhoneConversation
    let agentName: String
    let agentType: String
    var project: String?
    var branch: String?
    var projectRoot: String?
    var agentNames: [String: String] = [:]
    var onOpenSignInTerminal: ((String) async -> Void)? = nil
    /// Opens a forked chat (Fork from here); nil hides it.
    var openAgent: ((String) -> Void)? = nil
    var allowRetry = true
    var showsHeader = true
    let onClose: () -> Void
    @State private var reading: ConversationRequest?

    var body: some View {
        let banner = self.banner
        AgentChatScreen(
            controls: conversation, agentName: agentLabel, project: project, branch: branch,
            codeHighlighter: .treeSitter, phoneLayout: true, showsHeader: showsHeader, fallbackTitle: agentName,
            allowRetry: allowRetry, welcomeBanner: banner,
            onSignIn: signInAction
        ) {
            AgentChatTranscript(
                followKey: conversation.snapshot?.revision ?? 0,
                historyCursor: conversation.snapshot?.historyCursor,
                loadOlder: conversation.loadOlder
            ) {
                transcript
                if let banner { transcriptBanner(banner) }
            }
        }
        .signedQuestion($reading, in: conversation)
        .onDisappear(perform: onClose)
    }

    private var banner: AgentChatBanner? {
        AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            signedIn: conversation.signedIn,
            nowMs: ConversationSnapshot.nowMs(), items: conversation.items)
    }

    private var signInAction: (() -> Void)? {
        guard conversation.canSignIn, let onOpenSignInTerminal else { return nil }
        return {
            Task {
                if let agentId = await conversation.signIn() { await onOpenSignInTerminal(agentId) }
            }
        }
    }

    private func transcriptBanner(_ banner: AgentChatBanner) -> some View {
        let retry: (() -> Void)? = conversation.canAct && allowRetry ? { conversation.retry() } : nil
        return AgentChatBannerView(
            banner: banner, agentName: agentLabel, onRetry: retry, onSignIn: signInAction,
            canNotify: conversation.canAct)
    }

    @ViewBuilder private var transcript: some View {
        AgentChatTranscriptItems(
            items: conversation.items,
            context: AgentChatTranscriptContext(
                agentName: agentLabel, projectRoot: projectRoot, turn: conversation.snapshot?.turn,
                fetchAttachment: conversation.fetchAttachment, agentNames: agentNames,
                rewind: conversation.canAct ? AgentChatRewindActions(controls: conversation, openAgent: openAgent) : nil))
        AgentChatRequestList(
            snapshot: conversation.snapshot, answering: conversation.answering, canAct: conversation.canAct,
            fetchPlan: conversation.fetchPlan, onReadSigned: { reading = $0 }, onDecide: { conversation.respond(to: $0, decision: $1) })
        AgentChatActivityIndicator(
            agentName: agentLabel, compacting: AgentChatCompacting.from(conversation.snapshot),
            showsWorking: (conversation.isStarting || conversation.isRunning) && conversation.requests.isEmpty
                && !AgentChatTranscriptBuilder.showsLiveActivity(conversation.items))
    }

    /// The agent's product name, as the placeholder and header name it ("Message Claude").
    private var agentLabel: String {
        agentType.isEmpty ? agentName : KnownAgent.name(agentType)
    }
}

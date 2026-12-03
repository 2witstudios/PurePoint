import SwiftUI

// The whole chat screen from one `AgentConversationControls` (CHAT-3.4–3.6): header with usage
// and plan, the host's transcript with the request cards after it, the plan panel beside it on
// wide layouts, and the composer.

/// What the chat's controls do. A nil action is one the host cannot perform, and its control is
/// hidden like an unsupported capability (CONV-005).
@MainActor
struct AgentChatActions {
    var send: (String, [ConversationAttachment], [ConversationMention]) async -> Bool
    var queueNextTurn: ((String, [ConversationAttachment], [ConversationMention]) async -> Bool)?
    var steer: ((String, [ConversationAttachment], [ConversationMention], String) async -> Bool)?
    var interrupt: () -> Void
    var respond: (ConversationRequest, ConversationDecision) -> Void
    var setModel: ((String) -> Void)?
    var setMode: ((String) -> Void)?
    var sendNow: ((String) -> Void)?
    var unqueue: ((String) -> Void)?
    var compact: (() -> Void)?
    var retry: (() -> Void)?
    var upload: ((String, String, Data) async throws -> ConversationAttachment)?
    var listFiles: (() async -> [ConversationFileEntry])?
    var listSavedPrompts: (() async -> [ConversationSavedPrompt])?

    init(
        send: @escaping (String, [ConversationAttachment], [ConversationMention]) async -> Bool,
        queueNextTurn: ((String, [ConversationAttachment], [ConversationMention]) async -> Bool)? = nil,
        steer: ((String, [ConversationAttachment], [ConversationMention], String) async -> Bool)? = nil,
        interrupt: @escaping () -> Void,
        respond: @escaping (ConversationRequest, ConversationDecision) -> Void,
        setModel: ((String) -> Void)? = nil, setMode: ((String) -> Void)? = nil, sendNow: ((String) -> Void)? = nil,
        unqueue: ((String) -> Void)? = nil, compact: (() -> Void)? = nil, retry: (() -> Void)? = nil,
        upload: ((String, String, Data) async throws -> ConversationAttachment)? = nil,
        listFiles: (() async -> [ConversationFileEntry])? = nil,
        listSavedPrompts: (() async -> [ConversationSavedPrompt])? = nil
    ) {
        self.send = send
        self.queueNextTurn = queueNextTurn
        self.steer = steer
        self.interrupt = interrupt
        self.respond = respond
        self.setModel = setModel
        self.setMode = setMode
        self.sendNow = sendNow
        self.unqueue = unqueue
        self.compact = compact
        self.retry = retry
        self.upload = upload
        self.listFiles = listFiles
        self.listSavedPrompts = listSavedPrompts
    }

    /// Every action, from the conversation.
    init(controls: some AgentConversationControls, allowRetry: Bool = true) {
        self.init(
            send: { [weak controls] in await controls?.send(text: $0, attachments: $1, mentions: $2) ?? false },
            queueNextTurn: { [weak controls] in
                await controls?.queueNextTurn(text: $0, attachments: $1, mentions: $2) ?? false
            },
            steer: { [weak controls] text, attachments, mentions, turn in
                await controls?.steer(text: text, attachments: attachments, mentions: mentions, expectedTurnId: turn) ?? false
            },
            interrupt: { [weak controls] in controls?.interrupt() },
            respond: { [weak controls] in controls?.respond(to: $0, decision: $1) },
            setModel: { [weak controls] in controls?.setModel($0) },
            setMode: { [weak controls] in controls?.setMode($0) },
            sendNow: { [weak controls] in controls?.sendNow(queuedId: $0) },
            unqueue: { [weak controls] in controls?.unqueue(queuedId: $0) },
            compact: { [weak controls] in controls?.compact() },
            retry: allowRetry ? { [weak controls] in controls?.retry() } : nil,
            upload: { [weak controls] name, mime, data in
                guard let controls else { throw CancellationError() }
                return try await controls.upload(name: name, mime: mime, data: data)
            },
            listFiles: { [weak controls] in await controls?.listFiles() ?? [] },
            listSavedPrompts: { [weak controls] in await controls?.listSavedPrompts() ?? [] })
    }
}

/// The chat screen for any `AgentConversationControls`. The host supplies transcript content.
struct AgentChatScreen<Controls: AgentConversationControls, Transcript: View>: View {
    let controls: Controls
    let agentName: String
    var project: String? = nil
    var branch: String? = nil
    var codeHighlighter: ChatCodeHighlighter = .regex
    var isFocused = false
    var phoneLayout = false
    var fallbackTitle: String?
    var allowRetry = true
    var welcomeBanner: AgentChatBanner? = nil
    var onSignIn: (() -> Void)? = nil
    @ViewBuilder var transcript: () -> Transcript

    var body: some View {
        AgentChatScreenContent(
            snapshot: controls.snapshot,
            draft: Binding(get: { controls.draft }, set: { controls.draft = $0 }),
            error: controls.error,
            steeringFeedback: controls.steeringFeedback,
            answering: controls.answering,
            canAct: controls.canAct,
            actions: AgentChatActions(controls: controls, allowRetry: allowRetry),
            agentName: agentName, project: project, branch: branch, codeHighlighter: codeHighlighter,
            isFocused: isFocused, phoneLayout: phoneLayout, fallbackTitle: fallbackTitle,
            welcomeBanner: welcomeBanner, onSignIn: onSignIn, transcript: transcript)
    }
}

/// The chat screen from values and actions, for hosts that hold the conversation another way.
struct AgentChatScreenContent<Transcript: View>: View {
    let snapshot: ConversationSnapshot?
    @Binding var draft: String
    /// Why the conversation cannot be shown or the last action failed.
    var error: String? = nil
    var steeringFeedback: String? = nil
    var answering: Set<String> = []
    var canAct = true
    let actions: AgentChatActions
    let agentName: String
    var project: String? = nil
    var branch: String? = nil
    var codeHighlighter: ChatCodeHighlighter = .regex
    var isFocused = false
    var phoneLayout = false
    var fallbackTitle: String?
    var welcomeBanner: AgentChatBanner? = nil
    var onSignIn: (() -> Void)? = nil
    @ViewBuilder var transcript: () -> Transcript

    @State private var size: CGSize = .zero
    // The welcome and transcript layouts each create a composer view.
    @State private var composerDraft = AgentChatComposerDraft()
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var isCompact: Bool { sizeClass == .compact }
    #else
    private let isCompact = false
    #endif

    private var isEmpty: Bool {
        AgentChatTranscriptBuilder.isWelcome(snapshot?.items ?? [], requestCount: snapshot?.requests.count ?? 0)
    }
    private var plan: AgentChatPlanProgress? { snapshot.flatMap { AgentChatPlanProgress(items: $0.items) } }
    private var showsPlanBeside: Bool { !phoneLayout && !isCompact && AgentChatLayout.showsPlanBeside(width: size.width) }

    var body: some View {
        let plan = self.plan
        let beside = showsPlanBeside
        AgentChatView(isEmpty: isEmpty, codeHighlighter: codeHighlighter) {
            AgentChatHeaderBar(
                title: AgentChatHeaderText.title(
                    sessionTitle: snapshot?.session.title, agentName: agentName, isEmpty: isEmpty,
                    fallbackTitle: fallbackTitle),
                subtitle: AgentChatHeaderText.subtitle(agentName: agentName, project: project, branch: branch),
                snapshot: snapshot,
                plan: beside ? nil : plan,
                canAct: canAct,
                onCompact: snapshot?.capabilities.compact == true ? actions.compact : nil,
                phoneLayout: phoneLayout)
        } transcript: {
            HStack(alignment: .top, spacing: AgentChatTheme.space32) {
                VStack(spacing: 0) {
                    transcript()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                if beside, let plan {
                    AgentChatPlanPanel(plan: plan)
                        .padding(.top, AgentChatTheme.space32)
                        .padding(.trailing, AgentChatTheme.space24)
                }
            }
        } composer: {
            composer
        }
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { size = $0 }
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if isEmpty, let welcomeBanner {
                AgentChatBannerView(
                    banner: welcomeBanner, agentName: agentName,
                    onRetry: canAct ? actions.retry : nil, onSignIn: canAct ? onSignIn : nil, canNotify: canAct)
            }
            if let error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
            }
            if canAct, let steeringFeedback {
                Text(steeringFeedback)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(AgentChatTheme.textSecondary)
            }
            if let snapshot, snapshot.queueCount > 0 {
                AgentChatQueue(
                    messages: snapshot.queued,
                    total: snapshot.queueCount,
                    maxHeight: max(52, min(188, size.height / 4)),
                    steeringByMessage: snapshot.deliveries.values.reduce(into: [:]) { byMessage, delivery in
                        if let label = delivery.steeringLabel { byMessage[delivery.messageId] = label }
                    },
                    sendNowLabel: snapshot.steeringActionLabel == "Interrupt and send next"
                        ? "Interrupt and send next" : "Send now",
                    sendNow: canAct && snapshot.capabilities.steer ? actions.sendNow : nil,
                    unqueue: canAct ? actions.unqueue : nil)
                .id(snapshot.agentId)
            }
            if canAct {
                AgentChatComposerBox(
                    snapshot: snapshot, draft: $draft, agentName: agentName, actions: actions,
                    composerDraft: composerDraft,
                    isFocused: isFocused, maxTextHeight: max(20, size.height / 3))
            }
        }
    }
}

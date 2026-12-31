import SwiftUI
import UniformTypeIdentifiers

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
    /// True when the agent took the mode.
    var setMode: ((String) async -> Bool)?
    var sendNow: ((String) -> Void)?
    var unqueue: ((String) -> Void)?
    var compact: (() -> Void)?
    var retry: (() -> Void)?
    var upload: ((String, String, Data) async throws -> ConversationAttachment)?
    var listFiles: (() async -> [ConversationFileEntry])?
    var listSavedPrompts: (() async -> [ConversationSavedPrompt])?
    var setEffort: ((String) -> Void)?
    /// A setting's ID and its new value (a choice ID, or `"true"`/`"false"`).
    var setSetting: ((String, String) -> Void)?
    /// Runs a `conversation_action`; nil when it failed (the host's error says why).
    var perform: ((ConversationAction) async -> ConversationActionResult?)?
    /// Opens a chat agent the daemon just started (Open, Fork) as a new tab beside this one.
    var openAgent: ((String) -> Void)?
    /// What Review… lists: the recorded base, branches, this branch's commits, uncommitted counts.
    var reviewSource: (() async -> AgentChatReviewSource?)?
    /// The chat's triggers; nil hides their control.
    var triggers: AgentChatTriggers?
    /// Opens Settings at the commit checks; nil shows them in the Triggers panel.
    var openCommitChecks: (() -> Void)?
    /// Opens the app's own list of presets; nil hides the way there.
    var managePresets: (() -> Void)?

    init(
        send: @escaping (String, [ConversationAttachment], [ConversationMention]) async -> Bool,
        queueNextTurn: ((String, [ConversationAttachment], [ConversationMention]) async -> Bool)? = nil,
        steer: ((String, [ConversationAttachment], [ConversationMention], String) async -> Bool)? = nil,
        interrupt: @escaping () -> Void,
        respond: @escaping (ConversationRequest, ConversationDecision) -> Void,
        setModel: ((String) -> Void)? = nil, setMode: ((String) async -> Bool)? = nil, sendNow: ((String) -> Void)? = nil,
        unqueue: ((String) -> Void)? = nil, compact: (() -> Void)? = nil, retry: (() -> Void)? = nil,
        upload: ((String, String, Data) async throws -> ConversationAttachment)? = nil,
        listFiles: (() async -> [ConversationFileEntry])? = nil,
        listSavedPrompts: (() async -> [ConversationSavedPrompt])? = nil,
        setEffort: ((String) -> Void)? = nil, setSetting: ((String, String) -> Void)? = nil,
        perform: ((ConversationAction) async -> ConversationActionResult?)? = nil,
        openAgent: ((String) -> Void)? = nil,
        reviewSource: (() async -> AgentChatReviewSource?)? = nil,
        triggers: AgentChatTriggers? = nil, openCommitChecks: (() -> Void)? = nil,
        managePresets: (() -> Void)? = nil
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
        self.setEffort = setEffort
        self.setSetting = setSetting
        self.perform = perform
        self.openAgent = openAgent
        self.reviewSource = reviewSource
        self.triggers = triggers
        self.openCommitChecks = openCommitChecks
        self.managePresets = managePresets
    }

    /// Every action, from the conversation.
    init(
        controls: some AgentConversationControls, allowRetry: Bool = true, openAgent: ((String) -> Void)? = nil,
        openCommitChecks: (() -> Void)? = nil, managePresets: (() -> Void)? = nil
    ) {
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
            setMode: { [weak controls] in await controls?.setMode($0) ?? false },
            sendNow: { [weak controls] in controls?.sendNow(queuedId: $0) },
            unqueue: { [weak controls] in controls?.unqueue(queuedId: $0) },
            compact: { [weak controls] in controls?.compact() },
            retry: allowRetry ? { [weak controls] in controls?.retry() } : nil,
            upload: { [weak controls] name, mime, data in
                guard let controls else { throw CancellationError() }
                return try await controls.upload(name: name, mime: mime, data: data)
            },
            listFiles: { [weak controls] in await controls?.listFiles() ?? [] },
            listSavedPrompts: { [weak controls] in await controls?.listSavedPrompts() ?? [] },
            setEffort: { [weak controls] in controls?.setEffort($0) },
            setSetting: { [weak controls] in controls?.setSetting($0, value: $1) },
            perform: { [weak controls] in await controls?.perform($0) },
            openAgent: openAgent,
            reviewSource: { [weak controls] in await controls?.reviewSource() },
            triggers: controls.triggers, openCommitChecks: openCommitChecks, managePresets: managePresets)
    }
}

/// What the transcript needs to rewind a user message and redo an undo.
@MainActor
struct AgentChatRewindActions {
    var snapshot: ConversationSnapshot?
    var perform: (ConversationAction) async -> ConversationActionResult?
    /// Puts a rewound message back in an empty composer.
    var restoreDraft: (String) -> Void
    /// Opens a forked chat as a new tab (Fork from here); nil hides Fork from here.
    var openAgent: ((String) -> Void)?

    init(
        snapshot: ConversationSnapshot?, perform: @escaping (ConversationAction) async -> ConversationActionResult?,
        restoreDraft: @escaping (String) -> Void, openAgent: ((String) -> Void)? = nil
    ) {
        self.snapshot = snapshot
        self.perform = perform
        self.restoreDraft = restoreDraft
        self.openAgent = openAgent
    }

    init(controls: some AgentConversationControls, openAgent: ((String) -> Void)? = nil) {
        self.init(
            snapshot: controls.snapshot,
            perform: { [weak controls] in await controls?.perform($0) },
            restoreDraft: { [weak controls] text in
                guard let controls, controls.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
                controls.draft = text
            },
            openAgent: openAgent)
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
    var showsHeader = true
    var fallbackTitle: String?
    var dropHost: String?
    var allowRetry = true
    var welcomeBanner: AgentChatBanner? = nil
    var onSignIn: (() -> Void)? = nil
    /// Opens a chat the daemon started for Sessions… Open or Fork; nil hides those actions.
    var openAgent: ((String) -> Void)? = nil
    /// Opens Settings at the commit checks; nil shows them in the Triggers panel.
    var openCommitChecks: (() -> Void)? = nil
    /// Opens the app's own list of presets; nil hides the way there.
    var managePresets: (() -> Void)? = nil
    @ViewBuilder var transcript: () -> Transcript

    var body: some View {
        AgentChatScreenContent(
            snapshot: controls.snapshot,
            draftHandle: AgentChatDraftHandle(get: { controls.draft }, set: { controls.draft = $0 }),
            error: controls.error,
            steeringFeedback: controls.steeringFeedback,
            answering: controls.answering,
            canAct: controls.canAct,
            actions: AgentChatActions(
                controls: controls, allowRetry: allowRetry, openAgent: openAgent, openCommitChecks: openCommitChecks,
                managePresets: managePresets),
            agentName: agentName, project: project, branch: branch, codeHighlighter: codeHighlighter,
            isFocused: isFocused, phoneLayout: phoneLayout, showsHeader: showsHeader, fallbackTitle: fallbackTitle,
            welcomeBanner: welcomeBanner, onSignIn: onSignIn, dropHost: dropHost, transcript: transcript)
        .task(id: controls.snapshot?.agentId) {
            // A forked chat: the message Fork from here handed it.
            if let text = AgentChatDraftHandoff.receive(agentId: controls.snapshot?.agentId, draft: controls.draft) {
                controls.draft = text
            }
        }
    }
}

/// The host's draft, carried through views that must not depend on it. Stores closures rather than
/// a `Binding<String>` field so neither constructing the handle in `AgentChatScreen.body` nor
/// SwiftUI's `DynamicProperty` reflection registers an observation dependency on the draft.
nonisolated struct AgentChatDraftHandle: Sendable {
    let get: @MainActor @Sendable () -> String
    let set: @MainActor @Sendable (String) -> Void

    init(get: @escaping @MainActor @Sendable () -> String, set: @escaping @MainActor @Sendable (String) -> Void) {
        self.get = get
        self.set = set
    }

    init(binding: Binding<String>) {
        self.get = { binding.wrappedValue }
        self.set = { binding.wrappedValue = $0 }
    }

    @MainActor var binding: Binding<String> {
        Binding(get: get, set: set)
    }
}

/// Coarse pane geometry buckets so mounting with a typical window size does not trigger a
/// full second screen layout pass when `.onGeometryChange` reports the initial frame.
/// File-scoped (not nested in generic `AgentChatScreenContent<Transcript>`) so `@Sendable`
/// geometry closures never capture a non-`Sendable` `Transcript.Type` metatype.
private nonisolated struct AgentChatScreenGeometryMetrics: Equatable, Sendable {
    var wideEnoughForPlan = false
    var composerMaxHeight: CGFloat = 256
    var queueMaxHeight: CGFloat = 188

    init() {}

    init(size: CGSize) {
        wideEnoughForPlan = AgentChatLayout.showsPlanBeside(width: size.width)
        let rawComposer = max(20, size.height / 3)
        // Quantize to 64pt bands so small height shifts do not re-evaluate the whole screen.
        composerMaxHeight = max(64, (rawComposer / 64).rounded() * 64)
        queueMaxHeight = max(52, min(188, (size.height / 4 / 32).rounded() * 32))
    }
}

/// The chat screen from values and actions, for hosts that hold the conversation another way.
struct AgentChatScreenContent<Transcript: View>: View {
    let snapshot: ConversationSnapshot?
    /// Held, not read: a `Binding` field is a dynamic property SwiftUI refreshes on every update
    /// of this view, so each keystroke would re-evaluate the whole screen and transcript. Only the
    /// composer box reads the draft.
    let draft: AgentChatDraftHandle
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
    var showsHeader = true
    var fallbackTitle: String?
    var welcomeBanner: AgentChatBanner? = nil
    var onSignIn: (() -> Void)? = nil
    var dropHost: String?
    @ViewBuilder var transcript: () -> Transcript

    init(
        snapshot: ConversationSnapshot?, draftHandle: AgentChatDraftHandle, error: String? = nil,
        steeringFeedback: String? = nil, answering: Set<String> = [], canAct: Bool = true,
        actions: AgentChatActions, agentName: String, project: String? = nil, branch: String? = nil,
        codeHighlighter: ChatCodeHighlighter = .regex, isFocused: Bool = false, phoneLayout: Bool = false,
        showsHeader: Bool = true, fallbackTitle: String? = nil, welcomeBanner: AgentChatBanner? = nil,
        onSignIn: (() -> Void)? = nil, dropHost: String? = nil,
        @ViewBuilder transcript: @escaping () -> Transcript
    ) {
        self.snapshot = snapshot
        self.draft = draftHandle
        self.error = error
        self.steeringFeedback = steeringFeedback
        self.answering = answering
        self.canAct = canAct
        self.actions = actions
        self.agentName = agentName
        self.project = project
        self.branch = branch
        self.codeHighlighter = codeHighlighter
        self.isFocused = isFocused
        self.phoneLayout = phoneLayout
        self.showsHeader = showsHeader
        self.fallbackTitle = fallbackTitle
        self.welcomeBanner = welcomeBanner
        self.onSignIn = onSignIn
        self.dropHost = dropHost
        self.transcript = transcript
    }

    init(
        snapshot: ConversationSnapshot?, draft: Binding<String>, error: String? = nil,
        steeringFeedback: String? = nil, answering: Set<String> = [], canAct: Bool = true,
        actions: AgentChatActions, agentName: String, project: String? = nil, branch: String? = nil,
        codeHighlighter: ChatCodeHighlighter = .regex, isFocused: Bool = false, phoneLayout: Bool = false,
        showsHeader: Bool = true, fallbackTitle: String? = nil, welcomeBanner: AgentChatBanner? = nil,
        onSignIn: (() -> Void)? = nil, dropHost: String? = nil,
        @ViewBuilder transcript: @escaping () -> Transcript
    ) {
        self.init(
            snapshot: snapshot, draftHandle: AgentChatDraftHandle(binding: draft), error: error,
            steeringFeedback: steeringFeedback, answering: answering, canAct: canAct, actions: actions,
            agentName: agentName, project: project, branch: branch, codeHighlighter: codeHighlighter,
            isFocused: isFocused, phoneLayout: phoneLayout, showsHeader: showsHeader, fallbackTitle: fallbackTitle,
            welcomeBanner: welcomeBanner, onSignIn: onSignIn, dropHost: dropHost, transcript: transcript)
    }

    @State private var geometryMetrics = AgentChatScreenGeometryMetrics()
    /// Memoized plan progress, recomputed only when `snapshot.items` changes.
    @State private var planMemo = AgentChatMemo<[ConversationItem], AgentChatPlanProgress?>()
    // The welcome and transcript layouts each create a composer view.
    @State private var composerDraft = AgentChatComposerDraft()
    @State private var controller = ChatComposerController()
    @State private var dropTargeted = false
    @State private var dropTask: Task<Void, Never>?
    @State private var dropErrors: [String] = []
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var isCompact: Bool { sizeClass == .compact }
    #else
    private let isCompact = false
    #endif

    private var isEmpty: Bool {
        AgentChatTranscriptBuilder.isWelcome(snapshot?.items ?? [], requestCount: snapshot?.requests.count ?? 0)
    }
    private var plan: AgentChatPlanProgress? {
        guard let items = snapshot?.items else { return nil }
        return planMemo.value(for: items) { AgentChatPlanProgress(items: $0) }
    }
    private var showsPlanBeside: Bool {
        plan != nil && !phoneLayout && !isCompact && geometryMetrics.wideEnoughForPlan
    }

    var body: some View {
        ChatPerf.measure("AgentChatScreenContent.body") { screen }
    }

    @ViewBuilder
    private var screen: some View {
        let plan = self.plan
        let beside = showsPlanBeside
        AgentChatView(isEmpty: isEmpty, codeHighlighter: codeHighlighter) {
            if showsHeader {
                AgentChatHeaderBar(
                    title: AgentChatHeaderText.title(
                        sessionTitle: snapshot?.session.title, agentName: agentName, isEmpty: isEmpty,
                        fallbackTitle: fallbackTitle),
                    subtitle: AgentChatHeaderText.subtitle(agentName: agentName, project: project, branch: branch),
                    snapshot: snapshot,
                    plan: beside ? nil : plan,
                    canAct: canAct,
                    onCompact: snapshot?.capabilities.compact == true ? actions.compact : nil,
                    phoneLayout: phoneLayout,
                    actions: actions,
                    agentName: agentName,
                    project: project)
            }
        } transcript: {
            HStack(alignment: .top, spacing: AgentChatTheme.space32) {
                VStack(spacing: 0) {
                    transcript()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .environment(\.agentChatFocusComposer, AgentChatFocusComposer { [controller] in controller.focus() })
                if beside, let plan {
                    AgentChatPlanPanel(plan: plan)
                        .padding(.top, AgentChatTheme.space32)
                        .padding(.trailing, AgentChatTheme.space24)
                }
            }
        } composer: {
            composer
        }
        .contentShape(Rectangle())
        .onDrop(
            of: acceptsFileDrop ? ChatComposerFileDrop.paneTypes : [],
            delegate: AgentChatPaneDrop(targeted: $dropTargeted) {
                startDrop($0.map { .provider($0) }, inComposer: false)
            })
        .outline(dropTargeted && acceptsFileDrop ? AgentChatTheme.accent : .clear, in: Rectangle(), lineWidth: 2)
        .onGeometryChange(for: AgentChatScreenGeometryMetrics.self, of: { proxy in
            AgentChatScreenGeometryMetrics(size: proxy.size)
        }) { updated in
            if geometryMetrics != updated { geometryMetrics = updated }
        }
        .onDisappear(perform: cancelDrop)
        .onChange(of: snapshot?.agentId) { _, _ in cancelDrop() }
        .onChange(of: snapshot?.thread.nativeSessionId) { _, _ in cancelDrop() }
        .onChange(of: dropHost) { _, _ in cancelDrop() }
        .onChange(of: canAct) { _, allowed in if !allowed { cancelDrop() } }
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if isEmpty, let welcomeBanner {
                AgentChatBannerView(
                    banner: welcomeBanner, agentName: agentName,
                    onRetry: canAct ? actions.retry : nil, onSignIn: canAct ? onSignIn : nil, canNotify: canAct)
            }
            ForEach(AgentChatComposerErrors.lines(error: error, dropErrors: dropErrors), id: \.self) { line in
                Label(line, systemImage: "exclamationmark.triangle")
                    .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
            }
            if canAct, let steeringFeedback {
                Text(steeringFeedback)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(AgentChatTheme.textSecondary)
            }
            if canAct, let triggers = actions.triggers, let pullRequest = triggers.offer {
                PullRequestOfferBar(
                    triggers: triggers, pullRequest: pullRequest, touch: phoneLayout || isCompact,
                    onLeaveFocused: { [controller] in controller.focus() })
            }
            if let snapshot, snapshot.queueCount > 0 {
                AgentChatQueue(
                    messages: snapshot.queued,
                    total: snapshot.queueCount,
                    maxHeight: geometryMetrics.queueMaxHeight,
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
                    snapshot: snapshot, draftHandle: draft, agentName: agentName, actions: actions,
                    composerDraft: composerDraft, controller: controller, add: addImages,
                    onFileDrop: acceptsFileDrop ? { startDrop($0, inComposer: true) } : nil,
                    isFocused: isFocused, maxTextHeight: geometryMetrics.composerMaxHeight)
            }
        }
    }

    private var acceptsFileDrop: Bool {
        canAct && actions.upload != nil && !composerDraft.isSending && !composerDraft.isImportingDrop
    }

    private func cancelDrop() {
        dropTask?.cancel()
        dropTask = nil
        composerDraft.isImportingDrop = false
        dropTargeted = false
        dropErrors = []
    }

    private func startDrop(_ items: [ChatComposerFileDrop.Item], inComposer: Bool) {
        guard acceptsFileDrop, let upload = actions.upload else { return }
        composerDraft.isImportingDrop = true
        dropErrors = []
        let original = draft.get()
        let acceptsImages = snapshot?.capabilities.attachments == true
        dropTask = Task {
            defer {
                if !Task.isCancelled { composerDraft.isImportingDrop = false }
            }
            var paths: [String] = []
            for item in items {
                guard !Task.isCancelled else { return }
                do {
                    switch try await ChatComposerFileDrop.resolve(item) {
                    case .path(let file):
                        paths.append(try file.path(on: dropHost))
                    case .file(let url):
                        let attachment = try await uploadFile(at: url, using: upload)
                        guard !Task.isCancelled else { return }
                        if acceptsImages, ChatComposerImageFile.isImage(url) {
                            var pending = AgentChatPendingAttachment(name: url.lastPathComponent, localURL: url)
                            pending.state = .uploaded(attachment)
                            composerDraft.attachments.append(pending)
                        } else {
                            paths.append(attachment.path)
                        }
                    }
                } catch {
                    if !Task.isCancelled { dropErrors.append(error.localizedDescription) }
                }
            }
            guard !Task.isCancelled, !paths.isEmpty else { return }
            let insertion = ChatComposerFileDrop.insertion(paths)
            if inComposer && draft.get() == original && controller.insert(insertion) {
                controller.focus()
            } else {
                draft.set(draft.get() + insertion)
            }
        }
    }

    /// Picker and clipboard images keep their removable pending chips during upload.
    private func addImages(_ urls: [URL]) {
        guard canAct, snapshot?.capabilities.attachments == true, !composerDraft.isSending,
              let upload = actions.upload else { return }
        for url in urls {
            let pending = AgentChatPendingAttachment(name: url.lastPathComponent, localURL: url)
            composerDraft.attachments.append(pending)
            Task {
                let state: AgentChatPendingAttachment.State
                do {
                    state = .uploaded(try await uploadFile(at: url, using: upload))
                } catch {
                    state = .failed
                }
                if let index = composerDraft.attachments.firstIndex(where: { $0.id == pending.id }) {
                    composerDraft.attachments[index].state = state
                }
            }
        }
    }

    private func uploadFile(
        at url: URL, using upload: (String, String, Data) async throws -> ConversationAttachment
    ) async throws -> ConversationAttachment {
        let data = try await Task.detached { try ChatComposerFileDrop.read(url) }.value
        try Task.checkCancellation()
        let name = url.lastPathComponent
        return try await upload(name, AgentChatSendRule.mime(forFileName: name), data)
    }
}

@MainActor
private struct AgentChatPaneDrop: DropDelegate {
    @Binding var targeted: Bool
    let receive: ([NSItemProvider]) -> Void

    func validateDrop(info: DropInfo) -> Bool {
        info.hasItemsConforming(to: ChatComposerFileDrop.paneTypes)
    }

    func dropEntered(info: DropInfo) { targeted = true }

    func dropExited(info: DropInfo) { targeted = false }

    func dropUpdated(info: DropInfo) -> DropProposal? { DropProposal(operation: .copy) }

    func performDrop(info: DropInfo) -> Bool {
        targeted = false
        let files = info.itemProviders(for: ChatComposerFileDrop.paneTypes).filter(ChatComposerFileDrop.accepts)
        guard !files.isEmpty else { return false }
        receive(files)
        return true
    }
}

/// Puts the keyboard in the composer, for a transcript control such as Keep planning.
struct AgentChatFocusComposer: Sendable {
    let action: @MainActor @Sendable () -> Void
    @MainActor func callAsFunction() { action() }
}

private struct AgentChatFocusComposerKey: EnvironmentKey {
    static let defaultValue: AgentChatFocusComposer? = nil
}

extension EnvironmentValues {
    var agentChatFocusComposer: AgentChatFocusComposer? {
        get { self[AgentChatFocusComposerKey.self] }
        set { self[AgentChatFocusComposerKey.self] = newValue }
    }
}

private struct AgentChatRoleKey: EnvironmentKey {
    static let defaultValue: String? = nil
}

extension EnvironmentValues {
    /// The role the chat's agent is held to; nil when it may do everything.
    var agentChatRole: String? {
        get { self[AgentChatRoleKey.self] }
        set { self[AgentChatRoleKey.self] = newValue }
    }
}

private struct AgentChatComputerKey: EnvironmentKey {
    static let defaultValue: AgentChatComputer? = nil
}

extension EnvironmentValues {
    /// What the chat's agent may do with the apps on its computer; nil where nothing tells it.
    var agentChatComputer: AgentChatComputer? {
        get { self[AgentChatComputerKey.self] }
        set { self[AgentChatComputerKey.self] = newValue }
    }
}

private struct AgentChatIsCoveredKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    /// Something is in front of the chat and has the keyboard: its composer must not take that, and what the chat shows
    /// has not been seen.
    var agentChatIsCovered: Bool {
        get { self[AgentChatIsCoveredKey.self] }
        set { self[AgentChatIsCoveredKey.self] = newValue }
    }
}

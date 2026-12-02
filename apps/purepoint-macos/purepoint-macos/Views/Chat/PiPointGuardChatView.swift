import SwiftUI
import UniformTypeIdentifiers
#if os(iOS)
import PhotosUI
#endif

/// Native presentation of the same authoritative Pi session used by the phone.
struct PiPointGuardChatView: View {
    @ObservedObject var model: PiChatModel
    @Binding var showSidebar: Bool
    var isFocused = true
    var compact = false
    var tabBar: AnyView = AnyView(EmptyView())
    @State private var backendSelection: PointGuardConversationSelection?
    @State private var search = ""
    @State private var pendingSession: PiConversation?
    @State private var confirmNew = false
    @State private var confirmResume = false
    @State private var followOutput = true
    @State private var scrollingTranscript = false
    @State private var transcriptVisible = false
    @State private var transcriptScroll = PiTranscriptScrollCoordinator()
    @State private var transcriptWindow = PiTranscriptWindow()
    @State private var showFiles = false
    @State private var importingAttachment = false
    @State private var playbook = PointGuardPlaybook.shared
    @State private var fetchingPlay = false
    /// The snapshot revision a court send went out at, until its reply lands.
    @State private var awaitingReply: Int?
    #if os(iOS)
    @State private var showPhotos = false
    @State private var selectedPhoto: PhotosPickerItem?
    #endif
    @FocusState private var composerFocused: Bool
    @Environment(AppState.self) private var appState

    var body: some View {
        Group {
            if model.connected, model.canReadPointGuardAcp, let backendSelection,
               let session = backendSelection.session {
                AcpPointGuardChatView(
                    model: model, selection: backendSelection, session: session, showSidebar: $showSidebar,
                    compact: compact, isFocused: isFocused, tabBar: tabBar)
                    .id(session)
            } else {
                lifecycle(attachmentPickers(conversationLayout))
                    .sheet(item: dialogBinding) { dialog in dialogSheet(dialog) }
            }
        }
        .task(id: model.connected && model.canReadPointGuardAcp) {
            guard model.connected, model.canReadPointGuardAcp else { backendSelection = nil; return }
            while !Task.isCancelled {
                if let wire = try? await model.pointGuardRequest("point_guard_state"),
                   !Task.isCancelled {
                    let previous = backendSelection?.session
                    backendSelection = try? wire.decode(PointGuardConversationSelection.self)
                    if previous != nil && backendSelection?.session == nil {
                        _ = try? await model.pointGuardRequest("sync")
                    }
                }
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
            }
        }
    }

    private var conversationLayout: some View {
        PointGuardConversationLayout(isExpanded: $showSidebar, compact: compact, tabBar: tabBar) {
            Button {
                if model.busy { confirmNew = true } else { Task { await model.changeSession() } }
            } label: {
                Label("New Chat", systemImage: "square.and.pencil")
            }
            .help("Start a new Point Guard conversation")
            .accessibilityLabel("New Chat")
            .disabled(!model.connected || model.changingSession)
        } sidebar: {
            sidebar
        } content: {
            VStack(spacing: 0) {
                if showsCourt {
                    court
                } else {
                    // Fades the transcript into the composer without reaching the error banner below it.
                    transcript.overlay(alignment: .bottom) {
                        let surface = Color(nsColor: Theme.chatBackground)
                        LinearGradient(colors: [surface.opacity(0), surface], startPoint: .top, endPoint: .bottom)
                            .frame(height: 24).allowsHitTesting(false)
                    }
                }
                // The iPad court docks its composer under the court and shows the banner over it, as a conversation does.
                if !(showsCourt && PointGuardCourtGeometry.docksComposer) { errorBanner }
                if model.browsing == nil && !showsCourt { composer }
            }
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color(nsColor: Theme.chatBackground))
    }

    private func attachmentPickers(_ content: some View) -> some View {
        content
            // The iPad also attaches photos through PhotosPicker, with the same limits (IPAD-8.3).
            .fileImporter(
                isPresented: $showFiles, allowedContentTypes: [.image, .plainText, .sourceCode, .json, .pdf]
            ) { result in
                importAttachment(result)
            }
            #if os(iOS)
            .photosPicker(isPresented: $showPhotos, selection: $selectedPhoto, matching: .images)
            .onChange(of: selectedPhoto) { _, item in
                if let item { importPhoto(item) }
            }
            #endif
    }

    private func lifecycle(_ content: some View) -> some View {
        content
            .task { if model.connected { await model.loadConversations() } }
            .onChange(of: model.connected) { _, connected in
                if connected { Task { await model.loadConversations() } }
            }
            .onChange(of: model.busy) { _, busy in
                if !busy && model.connected { Task { await model.loadConversations() } }
            }
            .onChange(of: model.snapshot?.sessionId) { _, _ in
                Task { await model.loadConversations() }
            }
            .onChange(of: model.snapshot?.revision) { _, _ in awaitingReply = nil }
            .onChange(of: model.recoverable.count) { _, _ in awaitingReply = nil }
            .confirmationDialog("Stop Point Guard before starting a new conversation?", isPresented: $confirmNew) {
                Button("Stop and start new") { Task { await model.changeSession(stopFirst: true) } }
            }
            .confirmationDialog("Stop Point Guard before resuming this conversation?", isPresented: $confirmResume) {
                Button("Stop and resume") {
                    if let pendingSession { Task { await model.changeSession(to: pendingSession.id, stopFirst: true) } }
                }
            }
    }

    private var dialogBinding: Binding<PiExtensionDialog?> {
        Binding(
            get: { model.snapshot?.dialogs.first },
            set: { dialog in
                if dialog == nil, let current = model.snapshot?.dialogs.first {
                    Task { await model.answer(current, cancelled: true) }
                }
            })
    }

    private func dialogSheet(_ dialog: PiExtensionDialog) -> some View {
        PiDialogView(model: model, dialog: dialog).id(dialog.id).presentedControlDefaults()
    }

    private var sidebar: some View {
        VStack(spacing: 0) {
            TextField("Search conversations", text: $search).textFieldStyle(.roundedBorder)
                .padding(.horizontal, 10).padding(.bottom, 10)
            List(model.conversations.filter { search.isEmpty || $0.title.localizedCaseInsensitiveContains(search) }) {
                session in
                Button {
                    if model.busy {
                        pendingSession = session
                        Task { await model.browse(session) }
                    } else {
                        Task { await model.changeSession(to: session.id) }
                    }
                } label: {
                    Text(session.title).lineLimit(2).multilineTextAlignment(.leading)
                        .font(.system(size: 12)).padding(.vertical, 3)
                        .foregroundStyle(isCurrent(session) ? .primary : .secondary)
                        .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain).disabled(!model.connected || model.changingSession)
                .accessibilityAddTraits(isCurrent(session) ? .isSelected : [])
                .listRowBackground(
                    RoundedRectangle(cornerRadius: 6)
                        .fill(isCurrent(session) ? Color.primary.opacity(0.06) : Color.clear)
                        .padding(.horizontal, 6)
                )
            }.listStyle(.sidebar).scrollContentBackground(.hidden)
            HStack {
                Button("Refresh", systemImage: "arrow.clockwise") { Task { await model.loadConversations() } }
                    .disabled(!model.connected)
                Spacer()
                Button {
                    appState.showSettings = true
                } label: {
                    Image(systemName: "gearshape")
                }.help("Point Guard connection settings")
            }.font(.system(size: 11)).buttonStyle(.borderless).padding(10)
        }
    }

    private func isCurrent(_ session: PiConversation) -> Bool { model.snapshot?.sessionId == session.id }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                // Eager on purpose: every update of a `.textSelection` overlay invalidates layout
                // (AppKit line-break/font resets), and LazyVStack re-updated those overlays on each
                // pass while scrolling, so layout never settled and the main thread hung.
                VStack(alignment: .leading, spacing: 12) {
                    if let history = model.browsing {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Reading: " + history.title).font(.system(size: 12, weight: .medium))
                            HStack {
                                Button("Resume") {
                                    pendingSession = PiConversation(id: history.sessionId, title: history.title);
                                    if model.busy {
                                        confirmResume = true
                                    } else {
                                        Task { await model.changeSession(to: history.sessionId) }
                                    }
                                }
                                Button("Back to live") { model.browsing = nil }
                            }
                        }
                        transcriptRows(PiTranscriptRows.make(messages: history.messages, tools: []))
                    } else {
                        transcriptRows(model.transcriptRows)
                    }
                    if model.browsing == nil && model.busy {
                        TypingIndicatorBubble(compact: compact, fill: Self.replyFill)
                    }
                    if model.browsing == nil {
                        ForEach(Array((model.snapshot?.notices ?? []).enumerated()), id: \.offset) { _, notice in
                            Text(notice).font(.system(size: 12)).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .frame(maxWidth: PurePointTheme.chatContentWidth, alignment: .leading)
                .frame(maxWidth: .infinity)
                .padding(.horizontal, compact ? 8 : PurePointTheme.chatHorizontalPadding)
                .padding(.vertical, 24)
            }
            .onScrollGeometryChange(for: Bool.self) { geometry in
                geometry.contentOffset.y + geometry.containerSize.height >= geometry.contentSize.height - 96
            } action: { _, atBottom in
                if atBottom && !scrollingTranscript { followOutput = true }
            }
            .onScrollGeometryChange(for: PiTranscriptScrollCoordinator.Geometry.self) { geometry in
                PiTranscriptScrollCoordinator.Geometry(
                    contentHeight: geometry.contentSize.height,
                    viewportHeight: geometry.containerSize.height,
                    visibleBottom: geometry.contentOffset.y + geometry.containerSize.height)
            } action: { old, geometry in
                transcriptScroll.update(
                    contentHeight: geometry.contentHeight, viewportHeight: geometry.viewportHeight,
                    visibleBottom: geometry.visibleBottom)
                // Markdown and expanded tool output can resize after the snapshot arrives.
                // Offset-only changes from our own scroll must not request another scroll.
                if old.contentHeight != geometry.contentHeight || old.viewportHeight != geometry.viewportHeight {
                    requestTranscriptScroll(proxy)
                }
            }
            .onScrollPhaseChange { oldPhase, phase, context in
                if phase == .tracking || phase == .interacting {
                    transcriptScroll.cancel()
                    scrollingTranscript = true
                    followOutput = false
                }
                if phase == .idle && oldPhase != .animating {
                    scrollingTranscript = false
                    let geometry = context.geometry
                    if geometry.containerSize.height > 0 {
                        followOutput = geometry.contentOffset.y + geometry.containerSize.height >= geometry.contentSize.height - 96
                        if followOutput { requestTranscriptScroll(proxy) }
                    }
                }
            }
            .onAppear {
                transcriptVisible = true
                transcriptScroll.reset()
                requestTranscriptScroll(proxy)
            }
            .onDisappear {
                transcriptVisible = false
                transcriptScroll.reset()
            }
            .onChange(of: ObjectIdentifier(model)) { _, _ in
                transcriptScroll.reset()
                transcriptWindow.reset()
                scrollingTranscript = false
                followOutput = true
                requestTranscriptScroll(proxy)
            }
            .onChange(of: model.browsing?.sessionId) { _, _ in
                transcriptScroll.reset()
                transcriptWindow.reset()
                if model.browsing == nil { requestTranscriptScroll(proxy) }
            }
            .onChange(of: model.snapshot?.sessionId) { _, _ in
                transcriptScroll.reset()
                transcriptWindow.reset()
                scrollingTranscript = false
                followOutput = true
                requestTranscriptScroll(proxy)
            }
            .onChange(of: model.snapshot?.revision) { _, _ in
                transcriptScroll.outputChanged()
                requestTranscriptScroll(proxy)
            }
            .overlay(alignment: .bottomTrailing) {
                if !followOutput {
                    Button("Latest", systemImage: "arrow.down") {
                        followOutput = true
                        scrollingTranscript = false
                        transcriptScroll.outputChanged()
                        requestTranscriptScroll(proxy)
                    }
                    .buttonStyle(.bordered).padding(12)
                }
            }
        }
    }

    @ViewBuilder
    private func transcriptRows(_ rows: [PiTranscriptRow]) -> some View {
        let names = agentNames
        let hidden = transcriptWindow.firstIndex(in: rows)
        if hidden > 0 {
            Button("Show earlier messages (\(hidden) more)") { transcriptWindow.showEarlier(in: rows) }
                .buttonStyle(.borderless).font(.system(size: 12))
                .frame(maxWidth: .infinity)
        }
        ForEach(transcriptWindow.visible(rows)) { row in
            switch row {
            case .message(let message): messageView(message, agentNames: names)
            case .activity(let tools): PiToolActivityView(tools: tools, onLayoutChange: transcriptScroll.userLayoutChanged)
            }
        }
    }

    private func requestTranscriptScroll(_ proxy: ScrollViewProxy) {
        guard transcriptVisible, followOutput, !scrollingTranscript, model.browsing == nil else { return }
        let sessionId = model.snapshot?.sessionId
        let modelId = ObjectIdentifier(model)
        transcriptScroll.request(canScroll: {
            transcriptVisible && followOutput && !scrollingTranscript && model.browsing == nil
                && model.snapshot?.sessionId == sessionId && ObjectIdentifier(model) == modelId
        }, scroll: {
            proxy.scrollTo("bottom", anchor: .bottom)
        })
    }

    /// A new conversation opens on the court until its first message is on its way. After a send from the court it
    /// stays down until the bridge's next snapshot (which carries the message) or a failed send; this is view state,
    /// so an old receipt can't keep a later launch off the court.
    private var showsCourt: Bool {
        model.browsing == nil && model.transcriptRows.isEmpty && !model.busy && awaitingReply == nil
            && !model.submissions.contains { $0.status == "Sending" }
    }

    private var court: some View {
        PointGuardCourtView(
            plays: playbook.plays, prompts: playbook.prompts ?? [], canRun: model.canSendPlay && !fetchingPlay,
            connected: model.connected, compact: compact,
            composer: {
                VStack(spacing: 0) {
                    if PointGuardCourtGeometry.docksComposer { errorBanner }
                    composer
                }
            },
            onRun: { [session = model.snapshot?.sessionId] play in runPlay(play, in: session) },
            onAssign: { playbook.assign(slot: $0, prompt: $1) }, onReset: { playbook.reset(slot: $0) },
            onOpenSettings: { appState.showSettings = true }
        )
        .task { await refreshPlays() }
    }

    /// Re-lists the global prompts so edits, deletions and new prompts made elsewhere show on the court.
    private func refreshPlays() async {
        if let prompts = await appState.pointGuardPrompts() { playbook.prompts = prompts }
    }

    /// Sends from the court and keeps it down until the reply's snapshot lands.
    private func sendFromCourt(_ send: () -> Void) {
        let revision = model.snapshot?.revision
        let previous = model.submissions.last?.id
        send()
        if model.submissions.last?.id != previous { awaitingReply = revision }
    }

    /// Runs a play in the session it was clicked in; a session switched in the meantime drops it.
    private func runPlay(_ play: PointGuardPlay, in session: String?) {
        guard session != nil, model.snapshot?.sessionId == session else { return }
        followOutput = true
        guard case .saved(let name) = play.source else { return sendFromCourt { model.submit(play: play.prompt) } }
        guard !fetchingPlay else { return }
        fetchingPlay = true
        Task {
            defer { fetchingPlay = false }
            // A saved play sends its prompt as it is now; one deleted or now needing input is refused, not swapped.
            if let prompt = await appState.pointGuardPrompt(named: name), !prompt.needsInput {
                guard !prompt.body.isEmpty else {
                    model.error = "The saved prompt \u{201C}\(name)\u{201D} is empty, so there's nothing to send."
                    return
                }
                guard model.snapshot?.sessionId == session else { return }
                guard model.canSendPlay else {
                    model.error = "Point Guard got busy. Run the play again once it's free."
                    return
                }
                sendFromCourt { model.submit(play: prompt.body) }
                return
            }
            let prompts = await appState.pointGuardPrompts()
            if let prompts { playbook.prompts = prompts }
            if let prompts, !prompts.contains(where: { $0.name == name && !$0.needsInput }) {
                model.error =
                    "The saved prompt \u{201C}\(name)\u{201D} was deleted or now needs input, so this play is back to its default."
            } else {
                model.error =
                    "Couldn't load the saved prompt \u{201C}\(name)\u{201D}. Check the connection to PurePoint and try again."
            }
        }
    }

    private var agentNames: [String: String] {
        // History has no project identity. The live Mac session reports its own folder.
        guard model.browsing == nil, let root = appState.pointGuardRoot,
              let project = appState.projectState(forRoot: root), !project.isUnavailable else { return [:] }
        return Dictionary(project.allAgents.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    private static let replyFill = Color(nsColor: Theme.userBubbleBackground)

    @ViewBuilder
    private func messageView(_ message: PiChatMessage, agentNames: [String: String]) -> some View {
        if message.role == "user" {
            VStack(alignment: .trailing, spacing: 6) {
                ChatBubble(sender: .user, compact: compact) {
                    Text(message.text).font(PurePointTheme.chatFont).lineSpacing(3).textSelection(.enabled)
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel("You: " + message.text)
                if let error = message.error {
                    Text(error).font(.system(size: 12)).foregroundStyle(.red).textSelection(.enabled)
                }
            }.frame(maxWidth: .infinity, alignment: .trailing)
        } else if message.role == "notice" {
            Label(message.text, systemImage: "text.alignleft")
                .font(.system(size: 12)).foregroundStyle(.secondary).textSelection(.enabled)
        } else {
            ChatBubble(sender: .assistant, compact: compact, assistantFill: Self.replyFill) {
                VStack(alignment: .leading, spacing: 14) {
                    ChatMarkdownView(text: message.text, agentNames: agentNames).equatable()
                    if let error = message.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
                }
            }
        }
    }

    @ViewBuilder private var errorBanner: some View {
        if let error = model.error {
            InlineErrorBanner(message: error) { model.error = nil }
        }
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(model.recoverable) { receipt in
                VStack(alignment: .leading, spacing: 4) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(receipt.status).font(.system(size: 11)).lineLimit(2)
                        Text(receipt.text).font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1)
                    }
                    HStack {
                        Spacer(minLength: 0)
                        Button("Restore") { model.restore(receipt) }
                        Button("Dismiss") { model.dismissSubmission(receipt.id) }
                    }
                }
            }
            if model.submissions.contains(where: { $0.status == "Sending" }) {
                Text("Sending…").font(.system(size: 11)).foregroundStyle(.secondary)
            }
            if let queue = model.snapshot?.queue, !queue.isEmpty {
                Text("\(queue.count) queued \(queue.count == 1 ? "message" : "messages")")
                    .font(.system(size: 11)).foregroundStyle(.secondary)
            }
            if model.editorOffer != nil { Button("Add suggested text to draft") { model.useEditorOffer() } }
            VStack(alignment: .leading, spacing: 10) {
                if !model.attachments.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(model.attachments) { file in
                                PiAttachmentChip(file: file) { model.attachments.removeAll { $0.id == file.id } }
                            }
                        }
                    }
                }
                TextField("Message Point Guard…", text: $model.draft, axis: .vertical)
                    .textFieldStyle(.plain).font(.system(size: 14)).lineLimit(1...8).focused($composerFocused)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 4).frame(minHeight: 34, alignment: .center)
                    .accessibilityLabel("Message draft")
                    .onKeyPress(keys: [.return], phases: .down) { press in
                        if press.modifiers.contains(.shift) { return .ignored }
                        if model.canSend && !importingAttachment { submitDraft() }
                        return .handled
                    }
                HStack(spacing: compact ? 8 : 12) {
                    #if os(macOS)
                    Button {
                        showFiles = true
                    } label: {
                        Group {
                            if importingAttachment {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "plus").font(.system(size: 18))
                            }
                        }.frame(width: 34, height: 34).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).disabled(importingAttachment || model.attachments.count >= 4)
                    .accessibilityLabel("Add attachment").help("Attach an image, text file, or PDF")
                    #else
                    // The same plus control; touch and pointer pick photos or files from its menu.
                    Menu {
                        Button("Photos", systemImage: "photo") { showPhotos = true }
                        Button("Files", systemImage: "folder") { showFiles = true }
                    } label: {
                        Group {
                            if importingAttachment {
                                ProgressView().controlSize(.small)
                            } else {
                                Image(systemName: "plus").font(.system(size: 18))
                            }
                        }.frame(width: 34, height: 34).contentShape(Rectangle())
                    }
                    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                    .buttonStyle(.plain).disabled(importingAttachment || model.attachments.count >= 4)
                    .accessibilityLabel("Add attachment").help("Attach a photo, image, text file, or PDF")
                    #endif
                    Spacer(minLength: 0)
                    if model.busy {
                        Menu {
                            Button("Send after reply") { submitDraft(mode: "after") }
                            Button("Steer current work") { submitDraft(mode: "steer") }
                        } label: {
                            if compact {
                                composerActionIcon("arrow.up", enabled: model.canSend && !importingAttachment)
                            } else {
                                Text("Send options").font(.system(size: 12, weight: .medium))
                            }
                        }
                        .menuStyle(.borderlessButton).fixedSize()
                        .accessibilityLabel("Send options")
                        .disabled(!model.canSend || importingAttachment).help("Choose when to send your draft")
                        Button {
                            Task { _ = await model.stop() }
                        } label: {
                            composerActionIcon("stop.fill", enabled: model.connected)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Stop Point Guard")
                        .help("Stop Point Guard and queued messages; delegated workers keep running").disabled(!model.connected)
                    } else {
                        Button {
                            submitDraft()
                        } label: {
                            composerActionIcon("arrow.up", enabled: model.canSend && !importingAttachment)
                        }
                        .buttonStyle(.plain).disabled(!model.canSend || importingAttachment)
                        .accessibilityLabel("Send message").help("Send message (Return)")
                    }
                }
                if model.busy && !model.attachments.isEmpty {
                    Text("Attachments are ready for your next message.")
                        .font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            .padding(12)
            .background {
                // Shadow the shape, not the contents: light mode's translucent fill would halo the text.
                RoundedRectangle(cornerRadius: PurePointTheme.composerCornerRadius)
                    .fill(Color(nsColor: Theme.composerBackground))
                    .shadow(color: Color(nsColor: Theme.composerShadow), radius: 12, y: 6)
            }
            .overlay {
                RoundedRectangle(cornerRadius: PurePointTheme.composerCornerRadius)
                    .strokeBorder(composerFocused ? Color.accentColor.opacity(0.45) : Color.primary.opacity(0.08))
            }
            .background {
                // Focus ring outside the border, under the drop shadow.
                RoundedRectangle(cornerRadius: PurePointTheme.composerCornerRadius + 3)
                    .stroke(Color.accentColor.opacity(composerFocused ? 0.12 : 0), lineWidth: 3)
                    .padding(-1.5)
            }
            if !compact {
                Text("Return to send · Shift-Return for a new line")
                    .font(.system(size: 11)).foregroundStyle(.tertiary).frame(maxWidth: .infinity)
            }
        }
        .frame(maxWidth: PurePointTheme.chatContentWidth).frame(maxWidth: .infinity)
        .padding(.horizontal, compact ? 8 : PurePointTheme.chatHorizontalPadding).padding(.top, 8).padding(.bottom, 16)
        .onAppear { composerFocused = isFocused }
        .onChange(of: isFocused) { _, focused in
            if !focused { composerFocused = false }
        }
    }

    private func importAttachment(_ result: Result<URL, Error>) {
        let draftKey = model.draftKey
        Task {
            importingAttachment = true
            defer { importingAttachment = false }
            do {
                let url = try result.get()
                let file = try await Task.detached(priority: .userInitiated) { try PiAttachmentImport.file(url) }.value
                guard model.draftKey == draftKey else {
                    model.error = "The conversation changed. Attach the file again to your current draft."
                    return
                }
                model.addAttachment(file)
                composerFocused = true
            } catch {
                let failure = error as NSError
                if failure.domain != NSCocoaErrorDomain || failure.code != NSUserCancelledError {
                    model.error = error.localizedDescription
                }
            }
        }
    }

    #if os(iOS)
    private func importPhoto(_ item: PhotosPickerItem) {
        let draftKey = model.draftKey
        Task {
            importingAttachment = true
            defer { importingAttachment = false; selectedPhoto = nil }
            do {
                guard let data = try await item.loadTransferable(type: Data.self) else {
                    throw PiComposerError("This photo could not be opened.")
                }
                let file = try await Task.detached(priority: .userInitiated) {
                    try PiAttachmentImport.image(data, name: "Photo.jpg")
                }.value
                guard model.draftKey == draftKey else {
                    model.error = "The conversation changed. Attach the photo again to your current draft."
                    return
                }
                model.addAttachment(file)
                composerFocused = true
            } catch {
                model.error = error.localizedDescription
            }
        }
    }
    #endif

    private func submitDraft(mode: String? = nil) {
        followOutput = true
        let send = { model.submit(mode: mode ?? (model.busy ? "after" : "send")) }
        if showsCourt { sendFromCourt(send) } else { send() }
        composerFocused = true
    }

    private func composerActionIcon(_ name: String, enabled: Bool) -> some View {
        Image(systemName: name).font(.system(size: 14, weight: .semibold))
            .frame(width: 34, height: 34)
            .foregroundStyle(Color(nsColor: Theme.chatBackground))
            .background(enabled ? Color.primary.opacity(0.92) : Color.secondary.opacity(0.35), in: Circle())
            .contentShape(Circle())
    }
}

private struct PiAttachmentChip: View {
    let file: PiComposerAttachment
    let remove: () -> Void
    var body: some View {
        HStack(spacing: 8) {
            if file.isImage, let image = NSImage(data: file.data) {
                Image(nsImage: image).resizable().scaledToFill().frame(width: 32, height: 32)
                    .clipShape(RoundedRectangle(cornerRadius: 6)).accessibilityHidden(true)
            } else {
                Image(systemName: "doc.text").frame(width: 24, height: 32).accessibilityHidden(true)
            }
            Text(file.name).font(.system(size: 12)).lineLimit(1).frame(maxWidth: 140, alignment: .leading)
            Button(action: remove) {
                Image(systemName: "xmark").font(.system(size: 10)).frame(width: 24, height: 24)
            }.buttonStyle(.plain).accessibilityLabel("Remove " + file.name)
        }
        .padding(8).background(Color.primary.opacity(0.045), in: RoundedRectangle(cornerRadius: 12))
    }
}

private struct PiToolActivityView: View {
    let tools: [PiToolActivity]
    let onLayoutChange: () -> Void
    @State private var expanded = false
    private var running: Int { tools.filter { $0.state == "running" }.count }
    private var failed: Int { tools.filter { $0.state == "failed" }.count }

    var body: some View {
        DisclosureGroup(isExpanded: Binding(
            get: { expanded },
            set: { value in
                guard expanded != value else { return }
                onLayoutChange()
                expanded = value
            })
        ) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(tools.enumerated()), id: \.element.id) { index, tool in
                    if index > 0 { Divider() }
                    PiToolDetailView(tool: tool, onLayoutChange: onLayoutChange)
                }
            }.padding(.top, 8).frame(maxWidth: .infinity, alignment: .leading)
        } label: {
            HStack(alignment: .center, spacing: 8) {
                if running > 0 {
                    Circle().fill(Color.green).frame(width: 6, height: 6)
                        .background(Circle().fill(Color.green.opacity(0.18)).padding(-3))
                }
                Text("\(tools.count) tool call\(tools.count == 1 ? "" : "s")")
                    .font(.system(size: 12, weight: .medium))
                if running > 0 {
                    Text("Working").font(.system(size: 11)).foregroundStyle(.secondary)
                } else if failed > 0 {
                    Text("\(failed) failed").font(.system(size: 11)).foregroundStyle(.red)
                }
            }.foregroundStyle(.secondary).frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 10).padding(.vertical, 6)
        .background(Color.primary.opacity(0.025), in: RoundedRectangle(cornerRadius: 8))
        .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(Color.primary.opacity(0.05)) }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityHint("Expand to inspect tool calls and their output")
    }
}

private struct PiToolDetailView: View {
    let tool: PiToolActivity
    let onLayoutChange: () -> Void
    @State private var expanded = false

    var body: some View {
        DisclosureGroup(isExpanded: Binding(
            get: { expanded },
            set: { value in
                guard expanded != value else { return }
                onLayoutChange()
                expanded = value
            })
        ) {
            ScrollView(.horizontal) {
                Text(tool.text.isEmpty ? "No output" : tool.text)
                    .font(.system(size: 12, design: .monospaced)).textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 8).padding(.bottom, 4)
            }
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(tool.name).font(.system(size: 13, weight: .medium))
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(tool.state == "finished" ? "Done" : tool.state.capitalized)
                    .font(.system(size: 11)).foregroundStyle(.secondary)
            }.foregroundStyle(tool.state == "failed" ? Color.red : Color.secondary)
        }.padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct PiDialogView: View {
    @ObservedObject var model: PiChatModel
    let dialog: PiExtensionDialog
    @State private var text = ""
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(dialog.title ?? "Point Guard needs your input").font(.headline)
            if let message = dialog.message { Text(message).textSelection(.enabled) }
            if dialog.method == "select" {
                ForEach(Array((dialog.options ?? []).enumerated()), id: \.offset) { index, option in
                    Button(option) {
                        Task {
                            await model.answer(
                                dialog,
                                optionId: dialog.optionIds.flatMap { $0.indices.contains(index) ? $0[index] : nil })
                        }
                    }
                }
            } else if dialog.method != "confirm" {
                TextEditor(text: $text).frame(minHeight: 100).border(Color.secondary.opacity(0.2))
                    .accessibilityLabel(dialog.placeholder ?? "Response")
            }
            HStack {
                Button("Cancel") { Task { await model.answer(dialog, cancelled: true) } }.keyboardShortcut(
                    .cancelAction)
                Spacer()
                if dialog.method == "confirm" {
                    Button("No") { Task { await model.answer(dialog, confirmed: false) } }
                    Button("Confirm") { Task { await model.answer(dialog, confirmed: true) } }.keyboardShortcut(
                        .defaultAction)
                        #if os(iOS)
                        .buttonStyle(.borderedProminent)
                        #endif
                } else if dialog.method != "select" {
                    Button("Send") { Task { await model.answer(dialog, value: text) } }.keyboardShortcut(.defaultAction)
                        #if os(iOS)
                        // The Mac draws the default button prominent on its own.
                        .buttonStyle(.borderedProminent)
                        #endif
                }
            }
        }.padding(24).frame(width: 420).onAppear { text = dialog.prefill ?? "" }
    }
}

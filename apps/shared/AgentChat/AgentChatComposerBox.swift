import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// The composer (CHAT-3.6, Main/Conversation/Composer.dc.html): the `/` and `@`
// menus, attachment chips, the text view, and attach, mode, model and send/stop controls.

struct AgentChatComposerBox: View {
    let snapshot: ConversationSnapshot?
    let draftHandle: AgentChatDraftHandle
    let agentName: String
    let actions: AgentChatActions
    let composerDraft: AgentChatComposerDraft
    let controller: ChatComposerController
    let add: ([URL]) -> Void
    let onFileDrop: (([ChatComposerFileDrop.Item]) -> Void)?
    var isFocused = false
    var maxTextHeight: CGFloat = 200
    @Environment(\.agentChatIsCovered) private var isCovered

    private var draft: String { draftHandle.get() }
    private var draftBinding: Binding<String> { draftHandle.binding }

    @State private var trigger: ChatComposerTrigger?
    /// Where the person closed a menu with Escape; it stays closed for that trigger.
    @State private var dismissedAt: Int?
    @State private var selection = 0
    @State private var files: [ConversationFileEntry]?
    @State private var prompts: [ConversationSavedPrompt]?
    @State private var focused = false
    @State private var hoveredRow: String?
    /// The mode chip flashes accent after Shift+Tab, and shakes when the agent refuses.
    @State private var modeFlash = false
    @State private var modeShake = 0
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    /// `/review` opened Review… (Codex).
    @State private var showsReview = false
    /// Only the model/effort slice of `session`, so typing never diffs 300+ slash commands.
    private struct EffortSessionSlice: Equatable {
        var currentModel: String?
        var models: [ConversationOption]
        var currentEffort: String?
        var efforts: [ConversationOption]

        init?(_ session: ConversationSessionInfo?) {
            guard let session else { return nil }
            currentModel = session.currentModel
            models = session.models
            currentEffort = session.currentEffort
            efforts = session.efforts
        }

        var sessionInfo: ConversationSessionInfo {
            var info = ConversationSessionInfo()
            info.currentModel = currentModel
            info.models = models
            info.currentEffort = currentEffort
            info.efforts = efforts
            return info
        }
    }
    /// The model/effort state before the latest model change, to announce what it did to effort.
    @State private var settledEffort: EffortSessionSlice?
    @State private var latestEffort: EffortSessionSlice?

    private var effortSlice: EffortSessionSlice? { EffortSessionSlice(snapshot?.session) }
    private var gating: AgentChatComposerGating { AgentChatComposerGating(snapshot: snapshot) }
    private var showsAttach: Bool { gating.attachments && actions.upload != nil }

    private var groups: [AgentChatMenuGroup] {
        guard !composerDraft.isSending, let trigger, dismissedAt != trigger.range.location else { return [] }
        switch trigger.kind {
        case .command, .skill:
            return AgentChatMenu.slashGroups(
                query: trigger.query, commands: snapshot?.session.commands ?? [], savedPrompts: prompts ?? [],
                skillsOnly: trigger.kind == .skill, waiting: AgentChatMenu.waitingCommands(snapshot))
        case .mention:
            return AgentChatMenu.fileGroups(query: trigger.query, files: files ?? [])
        }
    }

    private var hasContent: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || (showsAttach && !composerDraft.attachments.isEmpty)
    }
    private var canSend: Bool {
        composerDraft.canSend(text: draft, includesAttachments: showsAttach)
    }

    var body: some View {
        let _ = ChatPerf.event("AgentChatComposerBox.body")
        let groups = self.groups
        let rows = AgentChatMenu.rows(groups)
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if !rows.isEmpty {
                menu(groups, rows: rows)
            }
            box(menuOpen: !rows.isEmpty, rows: rows)
        }
        .popover(isPresented: $showsReview) {
            if let perform = actions.perform {
                AgentChatReviewPanel(
                    running: snapshot?.isRunning ?? false, loadSource: actions.reviewSource, perform: perform,
                    dismiss: { showsReview = false })
                .presentationDetents([.medium, .large])
            }
        }
        .onChange(of: trigger?.kind) { _, kind in loadMenuSource(kind) }
        .onChange(of: trigger) { previous, current in
            selection = 0
            if previous?.range.location != current?.range.location { dismissedAt = nil }
        }
        .onChange(of: draft) { _, text in
            if text.isEmpty, !composerDraft.mentions.isEmpty { composerDraft.mentions = [] }
        }
        .onChange(of: effortSlice, initial: true) { _, slice in
            latestEffort = slice
            // Until the model changes, the settled state follows every other change.
            if settledEffort == nil || settledEffort?.currentModel == slice?.currentModel {
                settledEffort = slice
            }
        }
        .task(id: snapshot?.session.currentModel) {
            // Claude re-reads the applied effort after a model change: let it land, then say
            // what the change did to the effort chip.
            guard let before = settledEffort, before.currentModel != snapshot?.session.currentModel else { return }
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled, let after = latestEffort else { return }
            settledEffort = after
            if let text = AgentChatEffortAnnouncement.afterModelChange(
                from: before.sessionInfo, to: after.sessionInfo, canSetEffort: snapshot?.capabilities.setEffort == true)
            {
                AgentChatAnnouncer.post(text)
            }
        }
    }

    // MARK: - Box

    private func box(menuOpen: Bool, rows: [AgentChatMenuRow]) -> some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space12) {
            if showsAttach, !composerDraft.attachments.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(composerDraft.attachments) { attachmentChip($0) }
                    }
                }
            }
            ChatComposerTextView(
                text: draftBinding, isFocused: isFocused, isCovered: isCovered, completionOpen: menuOpen,
                maxHeight: maxTextHeight,
                controller: controller,
                onSend: send,
                onTriggerChange: { trigger = $0 },
                onCompletionKey: { handleMenuKey($0, rows: rows) },
                onFocusChange: { focused = $0 },
                mentionRanges: AgentChatMentions.ranges(in: draft, chosen: composerDraft.mentions),
                onImages: showsAttach && !composerDraft.isSending ? { add($0) } : nil,
                onFileDrop: onFileDrop,
                isEditable: !composerDraft.isSending,
                onEscape: {
                    guard !composerDraft.isSending, draft.isEmpty, gating.stop else { return false }
                    actions.interrupt()
                    return true
                },
                // A closure, not `cycleMode`: with InferSendableFromCaptures (the iPad target) a
                // method reference in this ternary crashes the type checker.
                onCycleMode: canCycleMode ? { cycleMode() } : nil,
                onLeave: { AgentChatAnnouncer.post("Left the message box") }
            )
            .overlay(alignment: .topLeading) { placeholder }
            .accessibilityLabel("Message \(agentName)")
            HStack(spacing: 6) {
                if showsAttach {
                    ChatImagePickerButton(onPick: add) {
                        AgentChatComposerAttachmentIcon()
                    }
                    .buttonStyle(.plain)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .accessibilityLabel("Attach files or images")
                }
                chipRow
                if hasContent, let snapshot, snapshot.isRunning,
                    (snapshot.nativeFollowUpTurnId != nil && actions.queueNextTurn != nil)
                        || (snapshot.steeringActionLabel != nil && actions.steer != nil)
                {
                    Menu {
                        if snapshot.nativeFollowUpTurnId != nil, let queue = actions.queueNextTurn {
                            Button("Queue for next turn") { submit(using: queue) }
                        }
                        if let label = snapshot.steeringActionLabel,
                           let turnId = snapshot.turn?.id, let steer = actions.steer {
                            Button(label) {
                                submit { text, attachments, mentions in
                                    await steer(text, attachments, mentions, turnId)
                                }
                            }
                        }
                    } label: {
                        Image(systemName: "chevron.down")
                            .font(AgentChatTheme.captionFont)
                            .frame(minWidth: 28, minHeight: 36)
                    }
                    .menuIndicator(.hidden)
                    .buttonStyle(.plain)
                    .disabled(!canSend)
                    .accessibilityLabel("Send options")
                }
                trailingButton
            }
        }
        .disabled(composerDraft.isSending)
        .agentChatComposerSurface(focused: focused)
    }

    /// Mode, model, effort and Options. On iPhone only this row scrolls sideways, under an edge
    /// fade; attach and Send stay put.
    @ViewBuilder
    private var chipRow: some View {
        #if os(iOS)
        if sizeClass == .compact {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) { chips }
            }
            .mask(LinearGradient(
                stops: [.init(color: .black, location: 0), .init(color: .black, location: 0.88),
                        .init(color: .clear, location: 1)],
                startPoint: .leading, endPoint: .trailing))
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Chat settings")
        } else {
            chips
            Spacer(minLength: 0)
        }
        #else
        chips
        Spacer(minLength: 0)
        #endif
    }

    @ViewBuilder
    private var chips: some View {
        AgentChatComposerChips(
            state: AgentChatComposerChips.State(
                gating: gating,
                session: snapshot?.session,
                thread: snapshot?.thread,
                modeFlash: modeFlash,
                modeShake: modeShake,
                hasSetMode: actions.setMode != nil,
                hasSetModel: actions.setModel != nil,
                hasSetEffort: actions.setEffort != nil,
                hasSetSetting: actions.setSetting != nil),
            onChooseMode: chooseMode,
            onChooseModel: { actions.setModel?($0) },
            onChooseEffort: { effort in
                guard let setEffort = actions.setEffort, let efforts = snapshot?.session.efforts else { return }
                AgentChatAnnouncer.post(AgentChatCommands.setEffort(effort, efforts: efforts, set: setEffort))
            },
            onSetSetting: { id, value in actions.setSetting?(id, value) }
        )
        .equatable()
    }

    @ViewBuilder
    private var placeholder: some View {
        if draft.isEmpty {
            Text("Message \(agentName)")
                .font(AgentChatTheme.bodyFont).foregroundStyle(AgentChatTheme.textTertiary)
                .allowsHitTesting(false).accessibilityHidden(true)
        } else if let hint = AgentChatSendRule.argumentHint(text: draft, commands: snapshot?.session.commands ?? []) {
            Text("\(Text(draft).foregroundColor(.clear))\(Text(hint).foregroundColor(AgentChatTheme.textTertiary))")
                .font(AgentChatTheme.bodyFont)
                .allowsHitTesting(false).accessibilityHidden(true)
        }
    }

    @ViewBuilder
    private var trailingButton: some View {
        switch gating.trailingButton(hasContent: hasContent) {
        case .stop:
            Button(action: actions.interrupt) {
                AgentChatComposerActionIcon(stop: true)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Stop \(agentName)")
        case .send:
            Button(action: send) {
                AgentChatComposerActionIcon(enabled: canSend)
            }
            .buttonStyle(.plain)
            .disabled(!canSend)
            .accessibilityLabel("Send message")
            .accessibilityHint({
                guard snapshot?.isRunning == true else { return "" }
                return snapshot?.nativeFollowUpTurnId == nil ? "Queues for the next turn" : "Follows up in the current turn when available"
            }())
        }
    }

    // MARK: - Mode (KEY-A)

    private var canCycleMode: Bool {
        gating.modeChip && actions.setMode != nil && !(snapshot?.session.modeCycle.isEmpty ?? true)
    }

    private func cycleMode() {
        guard let session = snapshot?.session else { return }
        guard let next = AgentChatModeCycle.next(current: session.currentMode, cycle: session.modeCycle) else { return }
        changeMode(to: next, session: session)
    }

    private func chooseMode(_ mode: String) {
        guard let session = snapshot?.session else { return }
        changeMode(to: mode, session: session)
    }

    /// Every change is sent. An accepted one flashes the chip and is announced; a refusal
    /// (Codex during its turn) shakes it, and the agent's reason shows as the chat's error.
    private func changeMode(to mode: String, session: ConversationSessionInfo) {
        guard let setMode = actions.setMode else { return }
        Task {
            guard let announcement = await AgentChatCommands.changeMode(mode, session: session, setMode: setMode) else {
                withAnimation(.linear(duration: 0.3)) { modeShake += 1 }
                return
            }
            AgentChatAnnouncer.post(announcement)
            withAnimation(.easeOut(duration: 0.15)) { modeFlash = true }
            try? await Task.sleep(for: .milliseconds(700))
            withAnimation(.easeIn(duration: 0.2)) { modeFlash = false }
        }
    }

    // MARK: - Menus

    private func menu(_ groups: [AgentChatMenuGroup], rows: [AgentChatMenuRow]) -> some View {
        let selectedId = rows.indices.contains(selection) ? rows[selection].id : nil
        return ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(groups) { group in
                        if !group.title.isEmpty {
                            Text(group.title)
                                .font(.system(size: 11.5, weight: .semibold))
                                .foregroundStyle(AgentChatControlsStyle.muted)
                                .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 4)
                                .accessibilityAddTraits(.isHeader)
                        }
                        ForEach(group.rows) { row in
                            menuRow(row, isSelected: row.id == selectedId).id(row.id)
                        }
                    }
                }
                .padding(6)
            }
            .frame(maxHeight: 320)
            .fixedSize(horizontal: false, vertical: true)
            .onChange(of: selectedId) { _, id in
                if let id { proxy.scrollTo(id) }
            }
        }
        .background(AgentChatTheme.raised, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius16).strokeBorder(AgentChatTheme.borderStrong))
        .shadow(color: .black.opacity(0.45), radius: 24, y: 16)
    }

    private func menuRow(_ row: AgentChatMenuRow, isSelected: Bool) -> some View {
        let highlighted = isSelected || hoveredRow == row.id
        return Button {
            choose(row)
        } label: {
            HStack(spacing: isFile(row) ? 10 : 12) {
                if isFile(row) {
                    Image(systemName: "doc").font(.system(size: 13)).foregroundStyle(AgentChatTheme.textTertiary)
                    Text(row.title).font(.system(size: 13.5)).foregroundStyle(AgentChatTheme.textPrimary).lineLimit(1)
                } else {
                    Text(row.title)
                        .font(AgentChatControlsStyle.monoFont)
                        .foregroundStyle(isSelected ? AgentChatControlsStyle.lightAccent : AgentChatControlsStyle.codeText)
                        .lineLimit(1)
                        .frame(minWidth: 120, alignment: .leading)
                }
                Text(row.detail)
                    .font(isFile(row) ? .system(size: 12.5) : AgentChatTheme.smallFont)
                    .foregroundStyle(isFile(row) ? AgentChatControlsStyle.muted : AgentChatTheme.textTertiary)
                    .lineLimit(1).truncationMode(isFile(row) ? .head : .tail)
                Spacer(minLength: 0)
                if let waits = row.waits {
                    Text(waits).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatControlsStyle.muted)
                }
            }
            .opacity(row.waits == nil ? 1 : 0.6)
            .padding(.horizontal, 10).padding(.vertical, 9)
            .background(highlighted ? AgentChatControlsStyle.menuHighlight : .clear, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .buttonStyle(.plain)
        .onHover { hovering in hoveredRow = hovering ? row.id : (hoveredRow == row.id ? nil : hoveredRow) }
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityLabel(row.accessibilityLabel)
    }

    private func isFile(_ row: AgentChatMenuRow) -> Bool {
        if case .file = row.action { return true }
        return false
    }

    private func handleMenuKey(_ action: ChatComposerKeyAction, rows: [AgentChatMenuRow]) {
        switch action {
        case .moveCompletion(let delta): selection = AgentChatMenu.move(selection, by: delta, count: rows.count)
        case .acceptCompletion: if rows.indices.contains(selection) { choose(rows[selection]) }
        case .dismissCompletion: dismissedAt = trigger?.range.location
        default: break
        }
    }

    private func choose(_ row: AgentChatMenuRow) {
        guard let trigger else { return }
        if actions.perform != nil, let capabilities = snapshot?.capabilities,
            AgentChatMenu.opensReview(row, capabilities: capabilities)
        {
            controller.apply(trigger, replacement: "")
            self.trigger = nil
            showsReview = true
            return
        }
        if case .file(let path) = row.action { composerDraft.mentions.append(path) }
        controller.apply(trigger, replacement: AgentChatMenu.insertion(for: row))
        self.trigger = nil
        controller.focus()
    }

    private func loadMenuSource(_ kind: ChatComposerTrigger.Kind?) {
        dismissedAt = nil
        selection = 0
        switch kind {
        case .command where prompts == nil:
            guard let list = actions.listSavedPrompts else { prompts = []; return }
            prompts = []
            Task { prompts = await list() }
        case .mention where files == nil:
            guard let list = actions.listFiles else { files = []; return }
            files = []
            Task { files = await list() }
        default: break
        }
    }

    // MARK: - Attachments

    private func attachmentChip(_ attachment: AgentChatPendingAttachment) -> some View {
        HStack(spacing: 8) {
            AgentChatThumbnail(url: attachment.localURL)
                .frame(width: 32, height: 32)
                .clipShape(RoundedRectangle(cornerRadius: 7))
                .overlay {
                    if attachment.state == .uploading {
                        ProgressView().controlSize(.small)
                    } else if attachment.state == .failed {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(AgentChatTheme.error)
                            .accessibilityLabel("Upload failed")
                    }
                }
            Text(attachment.name).lineLimit(1).truncationMode(.middle).frame(maxWidth: 180)
            Button {
                composerDraft.attachments.removeAll { $0.id == attachment.id }
            } label: {
                Image(systemName: "xmark").font(.system(size: 10, weight: .bold))
                    .foregroundStyle(AgentChatControlsStyle.muted).frame(width: 22, height: 22).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Remove \(attachment.name)")
        }
        .font(.system(size: 12.5))
        .foregroundStyle(AgentChatControlsStyle.codeText)
        .padding(.leading, 4).padding(.trailing, 6).padding(.vertical, 4)
        .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
    }

    // MARK: - Send

    private func send() {
        if actions.perform != nil, composerDraft.attachments.isEmpty, let capabilities = snapshot?.capabilities,
            AgentChatMenu.opensReview(sending: draft, capabilities: capabilities)
        {
            draftHandle.set("")
            trigger = nil
            showsReview = true
            return
        }
        submit(using: actions.send)
    }

    private func submit(
        using action: @escaping (String, [ConversationAttachment], [ConversationMention]) async -> Bool
    ) {
        let binding = draftBinding
        Task {
            if await composerDraft.submit(text: binding, includesAttachments: showsAttach, send: action) {
                trigger = nil
            }
        }
    }
}

/// A local image file's thumbnail.
struct AgentChatThumbnail: View {
    let url: URL

    var body: some View {
        if let image = Self.image(url) {
            image.resizable().scaledToFill()
        } else {
            Image(systemName: "photo").foregroundStyle(AgentChatTheme.textSecondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(AgentChatControlsStyle.outline)
        }
    }

    private static func image(_ url: URL) -> Image? {
        #if os(macOS)
        NSImage(contentsOf: url).map { Image(nsImage: $0) }
        #else
        UIImage(contentsOfFile: url.path).map { Image(uiImage: $0) }
        #endif
    }
}

struct AgentChatQueue: View {
    let messages: [ConversationQueuedMessage]
    let total: Int
    let maxHeight: CGFloat
    var steeringByMessage: [String: String] = [:]
    var sendNowLabel = "Send now"
    var sendNow: ((String) -> Void)?
    var unqueue: ((String) -> Void)?

    @State private var expanded = false
    @Environment(\.agentChatMeshMemberNames) private var meshMemberNames
    @ScaledMetric(relativeTo: .caption) private var rowHeight: CGFloat = 52

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            Button {
                expanded.toggle()
            } label: {
                Label("Queued · \(total)", systemImage: expanded ? "chevron.down" : "chevron.right")
                    .font(AgentChatTheme.captionFont)
                    .padding(.horizontal, 12)
                    .frame(minHeight: 44)
                    .background(AgentChatTheme.surface, in: Capsule())
                    .overlay(Capsule().strokeBorder(AgentChatTheme.border))
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            if expanded {
                if !messages.isEmpty {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(messages) { message in
                                row(message).frame(height: rowHeight)
                            }
                        }
                        .padding(.horizontal, AgentChatTheme.space8)
                    }
                    .frame(height: min(maxHeight, CGFloat(messages.count) * rowHeight))
                    .background(AgentChatTheme.surface, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                    .accessibilityLabel("Queued messages")
                }
                if messages.count < total {
                    Text("Showing \(messages.count) of \(total)")
                        .font(AgentChatTheme.captionFont)
                        .foregroundStyle(AgentChatTheme.textSecondary)
                }
            }
        }
    }

    private func row(_ message: ConversationQueuedMessage) -> some View {
        let prefix = message.text.prefix(160)
        let preview = prefix.replacingOccurrences(of: "\n", with: " ")
        let suffix = prefix.endIndex == message.text.endIndex ? "" : "…"
        let steering = steeringByMessage[message.id]
        let status = steering ?? (message.state == "handed_over" ? "Awaiting agent" : "Queued")
        return HStack(spacing: AgentChatTheme.space8) {
            VStack(alignment: .leading, spacing: 2) {
                Text("\(message.senderLabel(meshMemberNames: meshMemberNames)) · \(status)")
                    .foregroundStyle(AgentChatTheme.textSecondary)
                    .lineLimit(1)
                Text("“\(preview)\(suffix)”").lineLimit(1)
            }
            .font(AgentChatTheme.captionFont)
            .accessibilityElement(children: .combine)
            .frame(maxWidth: .infinity, alignment: .leading)
            if let sendNow, message.state != "handed_over", steering == nil {
                Button { sendNow(message.id) } label: {
                    Text(sendNowLabel)
                        .font(AgentChatTheme.captionFont)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(AgentChatTheme.chip, in: Capsule())
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            if let unqueue {
                Button { unqueue(message.id) } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .bold))
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Remove queued message")
            }
        }
    }
}

extension View {
    func agentChatComposerSurface(focused: Bool) -> some View {
        self
            .padding(.top, AgentChatTheme.space16).padding(.bottom, 10)
            .padding(.leading, 18).padding(.trailing, 14)
            .background(AgentChatTheme.raised, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius20))
            .overlay {
                RoundedRectangle(cornerRadius: AgentChatTheme.radius20)
                    .strokeBorder(focused ? AgentChatTheme.accent.opacity(0.45) : AgentChatTheme.borderStrong)
            }
            .shadow(color: .black.opacity(0.35), radius: 16, y: 8)
    }
}

struct AgentChatComposerAttachmentIcon: View {
    var importing = false

    var body: some View {
        Group {
            if importing {
                ProgressView().controlSize(.small)
            } else {
                Image(systemName: "plus").font(.system(size: 16, weight: .medium))
            }
        }
        .foregroundStyle(AgentChatTheme.textSecondary)
        .frame(width: 34, height: 34)
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius10).strokeBorder(AgentChatControlsStyle.outline))
        .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
    }
}

struct AgentChatComposerActionIcon: View {
    var stop = false
    var enabled = true

    var body: some View {
        Image(systemName: stop ? "stop.fill" : "arrow.up")
            .font(.system(size: stop ? 13 : 16, weight: stop ? .semibold : .bold))
            .foregroundStyle(stop ? AgentChatTheme.background :
                enabled ? AgentChatControlsStyle.onAccent : AgentChatTheme.textTertiary)
            .frame(width: 36, height: 36)
            .background(stop ? AgentChatTheme.textPrimary :
                enabled ? AgentChatTheme.accent : AgentChatTheme.chip, in: Circle())
    }
}

/// ⚙ Options: one labelled row per agent setting. Changes apply from the next turn (or at once
/// when the agent says so); the row shows the agent's confirmed value.
struct AgentChatOptionsPopover: View {
    let rows: [AgentChatOptionRow]
    let set: (String, String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Options")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(AgentChatTheme.textPrimary)
                .accessibilityAddTraits(.isHeader)
            ForEach(rows) { row in
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 12) {
                        Text(row.label).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textSecondary)
                        Spacer(minLength: 12)
                        control(row)
                    }
                    if let description = row.description {
                        Text(description)
                            .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
        .padding(16)
        .frame(minWidth: 300, idealWidth: 420, maxWidth: 520, alignment: .leading)
        .background(AgentChatTheme.raised)
    }

    @ViewBuilder
    private func control(_ row: AgentChatOptionRow) -> some View {
        switch row.control {
        case .toggle:
            Toggle(row.label, isOn: Binding(get: { row.isOn }, set: { choose(row, AgentChatOptionRow.toggleValue($0)) }))
                .toggleStyle(.switch)
                .labelsHidden()
                .accessibilityLabel(row.label)
        case .segmented:
            Picker(row.label, selection: selection(row)) {
                ForEach(row.choices) { Text($0.label).tag($0.id) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .fixedSize()
            .accessibilityLabel(row.label)
        case .menu:
            Picker(row.label, selection: selection(row)) {
                ForEach(row.choices) { Text($0.label).tag($0.id) }
            }
            .pickerStyle(.menu)
            .labelsHidden()
            .fixedSize()
            .accessibilityLabel(row.label)
        }
    }

    private func selection(_ row: AgentChatOptionRow) -> Binding<String> {
        Binding(get: { row.current ?? "" }, set: { choose(row, $0) })
    }

    private func choose(_ row: AgentChatOptionRow, _ value: String) {
        guard let announcement = AgentChatCommands.setSetting(row, value: value, set: set) else { return }
        AgentChatAnnouncer.post(announcement)
    }
}

/// Mode, model, effort and Options chips, isolated from `draft` so typing never rebuilds AppKit
/// `Menu`s or diffs unrelated session metadata (commands, usage, rate limits).
struct AgentChatComposerChips: View, Equatable {
    nonisolated struct State: Equatable, Sendable {
        var showsMode = false
        var modes: [ConversationOption] = []
        var currentMode: String?
        var modeFlash = false
        var modeShake = 0

        var showsModel = false
        var models: [ConversationOption] = []
        var currentModel: String?

        var showsEffort = false
        var efforts: [ConversationOption] = []
        var currentEffort: String?
        var effortSection: String = "Effort"

        var showsOptions = false
        var settings: [ConversationSetting] = []

        init(
            gating: AgentChatComposerGating,
            session: ConversationSessionInfo?,
            thread: ConversationThread?,
            modeFlash: Bool,
            modeShake: Int,
            hasSetMode: Bool,
            hasSetModel: Bool,
            hasSetEffort: Bool,
            hasSetSetting: Bool
        ) {
            guard let session else { return }
            if gating.modeChip && hasSetMode {
                showsMode = true
                modes = session.modes
                currentMode = session.currentMode
                self.modeFlash = modeFlash
                self.modeShake = modeShake
            }
            if gating.modelChip && hasSetModel {
                showsModel = true
                models = session.models
                currentModel = session.currentModel
            }
            if gating.effortChip && hasSetEffort {
                showsEffort = true
                efforts = session.efforts
                currentEffort = session.currentEffort
                let model = AgentChatUsageSummary.modelLabel(session: session, thread: thread)
                effortSection = model.map { "Effort · \($0)" } ?? "Effort"
            }
            if gating.optionsChip && hasSetSetting {
                showsOptions = true
                settings = session.settings
            }
        }
    }

    let state: State
    let onChooseMode: (String) -> Void
    let onChooseModel: (String) -> Void
    let onChooseEffort: (String) -> Void
    let onSetSetting: (String, String) -> Void

    @SwiftUI.State private var showsOptions = false

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.state == rhs.state
    }

    var body: some View {
        let _ = ChatPerf.event("composer.chips.body")
        // An HStack, not a Group: the caller wraps this view in `.equatable()`, and an
        // EquatableView lays a multi-view body out as an implicit VStack.
        HStack(spacing: 6) {
            if state.showsMode {
                let label = AgentChatComposerGating.label(current: state.currentMode, options: state.modes)
                    ?? state.modes.first?.label ?? ""
                AgentChatComposerOptionChip(
                    options: state.modes, current: state.currentMode, label: label,
                    systemImage: state.currentMode == "plan" ? "list.bullet.clipboard" : "shield",
                    filled: true, accessibilityLabel: "Mode: \(label)",
                    section: nil, flash: state.modeFlash, choose: onChooseMode
                )
                .equatable()
                .layoutPriority(AgentChatComposerChipKind.mode.layoutPriority)
                .modifier(AgentChatShake(shakes: state.modeShake))
            }
            if state.showsModel {
                let label = AgentChatComposerGating.modelLabel(current: state.currentModel, options: state.models)
                AgentChatComposerOptionChip(
                    options: state.models, current: state.currentModel, label: label,
                    systemImage: nil, filled: false, accessibilityLabel: "Model: \(label)",
                    section: nil, flash: false, choose: onChooseModel
                )
                .equatable()
                .layoutPriority(AgentChatComposerChipKind.model.layoutPriority)
            }
            if state.showsEffort {
                let label = AgentChatComposerGating.effortLabel(current: state.currentEffort, options: state.efforts)
                AgentChatComposerOptionChip(
                    options: state.efforts, current: state.currentEffort, label: label,
                    systemImage: "gauge.with.dots.needle.33percent", filled: false,
                    accessibilityLabel: "Effort: \(label)",
                    section: state.effortSection, flash: false, choose: onChooseEffort
                )
                .equatable()
                .layoutPriority(AgentChatComposerChipKind.effort.layoutPriority)
            }
            if state.showsOptions {
                Button { showsOptions = true } label: {
                    Image(systemName: "gearshape")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(AgentChatTheme.textSecondary)
                        .frame(width: 34, height: 34)
                        .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Options")
                .popover(isPresented: $showsOptions) {
                    AgentChatOptionsPopover(rows: AgentChatOptionRow.rows(state.settings), set: onSetSetting)
                }
            }
        }
    }
}

/// One equatable option menu chip so changing effort does not rebuild the model or mode menus.
private struct AgentChatComposerOptionChip: View, Equatable {
    let options: [ConversationOption]
    let current: String?
    let label: String
    let systemImage: String?
    let filled: Bool
    let accessibilityLabel: String
    let section: String?
    let flash: Bool
    let choose: (String) -> Void

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.options == rhs.options && lhs.current == rhs.current && lhs.label == rhs.label
            && lhs.systemImage == rhs.systemImage && lhs.filled == rhs.filled
            && lhs.accessibilityLabel == rhs.accessibilityLabel && lhs.section == rhs.section
            && lhs.flash == rhs.flash
    }

    var body: some View {
        Menu {
            if let section {
                Section(section) { optionButtons }
            } else {
                optionButtons
            }
        } label: {
            HStack(spacing: 6) {
                if let systemImage {
                    Image(systemName: systemImage).font(.system(size: 12, weight: .medium)).fixedSize()
                }
                // The label is the only part that gives way: it truncates in a narrow pane.
                Text(label)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .bold)).fixedSize()
            }
            .font(AgentChatTheme.smallFont)
            .foregroundStyle(flash ? AgentChatControlsStyle.lightAccent
                : filled ? AgentChatControlsStyle.buttonText : AgentChatTheme.textSecondary)
            .padding(.horizontal, filled ? 12 : 10).frame(height: 34)
            .background(
                flash ? AgentChatTheme.accent.opacity(0.18) : filled ? AgentChatTheme.chip : Color.clear,
                in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .overlay {
                if flash { RoundedRectangle(cornerRadius: AgentChatTheme.radius10).strokeBorder(AgentChatTheme.accent) }
            }
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
        // Its own height, but not its own width: in a narrow pane the label truncates instead of
        // laying the whole chat out wider than the pane.
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityLabel(accessibilityLabel)
    }

    private var optionButtons: some View {
        ForEach(options) { option in
            Button {
                choose(option.id)
            } label: {
                if option.id == current {
                    Label(option.label, systemImage: "checkmark")
                } else {
                    Text(option.label)
                }
            }
        }
    }
}

/// A short horizontal shake: the agent refused the change.
struct AgentChatShake: ViewModifier, Animatable {
    var shakes: Int
    var animatableData: CGFloat

    init(shakes: Int) {
        self.shakes = shakes
        animatableData = CGFloat(shakes)
    }

    func body(content: Content) -> some View {
        content.offset(x: 4 * sin(animatableData * .pi * 4))
    }
}

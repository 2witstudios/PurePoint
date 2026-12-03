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
    @Binding var draft: String
    let agentName: String
    let actions: AgentChatActions
    let composerDraft: AgentChatComposerDraft
    var isFocused = false
    var maxTextHeight: CGFloat = 200

    @State private var trigger: ChatComposerTrigger?
    /// Where the person closed a menu with Escape; it stays closed for that trigger.
    @State private var dismissedAt: Int?
    @State private var selection = 0
    @State private var files: [ConversationFileEntry]?
    @State private var prompts: [ConversationSavedPrompt]?
    @State private var controller = ChatComposerController()
    @State private var focused = false
    @State private var hoveredRow: String?

    private var gating: AgentChatComposerGating { AgentChatComposerGating(snapshot: snapshot) }
    private var showsAttach: Bool { gating.attachments && actions.upload != nil }

    private var groups: [AgentChatMenuGroup] {
        guard !composerDraft.isSending, let trigger, dismissedAt != trigger.range.location else { return [] }
        switch trigger.kind {
        case .command:
            return AgentChatMenu.slashGroups(
                query: trigger.query, commands: snapshot?.session.commands ?? [], savedPrompts: prompts ?? [])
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
        let groups = self.groups
        let rows = AgentChatMenu.rows(groups)
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if !rows.isEmpty {
                menu(groups, rows: rows)
            }
            box(menuOpen: !rows.isEmpty, rows: rows)
        }
        .onChange(of: trigger?.kind) { _, kind in loadMenuSource(kind) }
        .onChange(of: trigger?.query) { _, _ in selection = 0 }
        .onChange(of: draft) { _, text in
            if text.isEmpty { composerDraft.mentions = [] }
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
                text: $draft, isFocused: isFocused, completionOpen: menuOpen, maxHeight: maxTextHeight,
                controller: controller,
                onSend: send,
                onTriggerChange: { trigger = $0 },
                onCompletionKey: { handleMenuKey($0, rows: rows) },
                onFocusChange: { focused = $0 },
                mentionRanges: AgentChatMentions.ranges(in: draft, chosen: composerDraft.mentions),
                onImages: showsAttach && !composerDraft.isSending ? { add($0) } : nil,
                isEditable: !composerDraft.isSending,
                onEscape: {
                    guard !composerDraft.isSending, draft.isEmpty, gating.stop else { return false }
                    actions.interrupt()
                    return true
                }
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
                if gating.modeChip, let setMode = actions.setMode, let session = snapshot?.session {
                    optionMenu(
                        options: session.modes, current: session.currentMode,
                        label: AgentChatComposerGating.label(current: session.currentMode, options: session.modes) ?? session.modes.first?.label ?? "",
                        systemImage: "shield", filled: true, choose: setMode)
                }
                Spacer(minLength: 0)
                if gating.modelChip, let setModel = actions.setModel, let session = snapshot?.session {
                    optionMenu(
                        options: session.models, current: session.currentModel,
                        label: AgentChatComposerGating.modelLabel(current: session.currentModel, options: session.models),
                        systemImage: nil, filled: false, choose: setModel)
                }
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

    private func optionMenu(
        options: [ConversationOption], current: String?, label: String, systemImage: String?, filled: Bool,
        choose: @escaping (String) -> Void
    ) -> some View {
        Menu {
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
        } label: {
            HStack(spacing: 6) {
                if let systemImage { Image(systemName: systemImage).font(.system(size: 12, weight: .medium)) }
                Text(label)
                    .lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .bold))
            }
            .font(AgentChatTheme.smallFont)
            .foregroundStyle(filled ? AgentChatControlsStyle.buttonText : AgentChatTheme.textSecondary)
            .padding(.horizontal, filled ? 12 : 10).frame(height: 34)
            .background(filled ? AgentChatTheme.chip : Color.clear, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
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
            }
            .padding(.horizontal, 10).padding(.vertical, 9)
            .background(highlighted ? AgentChatControlsStyle.menuHighlight : .clear, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .buttonStyle(.plain)
        .onHover { hovering in hoveredRow = hovering ? row.id : (hoveredRow == row.id ? nil : hoveredRow) }
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityLabel(row.detail.isEmpty ? row.title : "\(row.title), \(row.detail)")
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

    /// Adds picked, pasted or dropped images and uploads each at once (REQ-CHATUI-039).
    private func add(_ urls: [URL]) {
        guard showsAttach, !composerDraft.isSending, let upload = actions.upload else { return }
        for url in urls {
            let pending = AgentChatPendingAttachment(name: url.lastPathComponent, localURL: url)
            composerDraft.attachments.append(pending)
            let id = pending.id
            Task {
                let state: AgentChatPendingAttachment.State
                do {
                    let data = try await Task.detached { try Data(contentsOf: url, options: .mappedIfSafe) }.value
                    let mime = AgentChatSendRule.mime(forFileName: url.lastPathComponent)
                    state = .uploaded(try await upload(url.lastPathComponent, mime, data))
                } catch {
                    state = .failed
                }
                if let index = composerDraft.attachments.firstIndex(where: { $0.id == id }) {
                    composerDraft.attachments[index].state = state
                }
            }
        }
    }

    // MARK: - Send

    private func send() { submit(using: actions.send) }

    private func submit(
        using action: @escaping (String, [ConversationAttachment], [ConversationMention]) async -> Bool
    ) {
        Task {
            if await composerDraft.submit(text: $draft, includesAttachments: showsAttach, send: action) {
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
                Text("\(message.senderLabel) · \(status)")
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

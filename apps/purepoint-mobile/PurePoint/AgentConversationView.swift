import SwiftUI

/// A chat agent on the iPhone (CHAT-5.2): the shared `AgentChatView` (`apps/shared/AgentChat/`)
/// filled from this agent's `PhoneConversation`, which reads and drives it over the bridge.
/// A View only phone sees the same screen with the composer and approval buttons disabled.
struct AgentConversationView: View {
    let conversation: PhoneConversation
    let agentName: String
    let agentType: String
    let onClose: () -> Void
    @State private var attachments: [ConversationAttachment] = []
    @State private var uploading = 0
    @State private var uploadFailure: String?

    private var capabilities: ConversationCapabilities { conversation.snapshot?.capabilities ?? ConversationCapabilities() }
    private var session: ConversationSessionInfo { conversation.snapshot?.session ?? ConversationSessionInfo() }
    private var canAct: Bool { conversation.canAct }

    var body: some View {
        AgentChatView(
            isEmpty: conversation.snapshot != nil && conversation.items.isEmpty && conversation.requests.isEmpty,
            codeHighlighter: .regex
        ) {
            AgentChatHeader(
                title: session.title ?? agentName,
                subtitle: conversation.snapshot?.thread.model,
                isWorking: conversation.isRunning || conversation.isStarting)
        } transcript: {
            AgentChatTranscript(followKey: conversation.items.count &* 31 &+ conversation.requests.count) {
                transcript
            }
        } composer: {
            composer
        }
        .onDisappear(perform: onClose)
    }

    // MARK: - Transcript

    @ViewBuilder private var transcript: some View {
        let omitted = conversation.snapshot?.omittedItems ?? 0
        if omitted > 0 {
            Text("\(omitted) earlier \(omitted == 1 ? "item" : "items") not shown")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
        }
        ForEach(conversation.items) { item in
            ConversationItemView(item: item)
        }
        ForEach(conversation.requests) { request in
            ConversationRequestCard(
                agentName: agentLabel,
                request: request,
                isAnswering: conversation.answering.contains(request.id),
                onDecide: { conversation.respond(to: request, decision: $0) }
            )
            .disabled(!canAct)
        }
        if conversation.isStarting && conversation.requests.isEmpty {
            Text("Starting \(agentLabel)…")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textSecondary).padding(.vertical, 4)
        } else if conversation.isRunning && conversation.requests.isEmpty {
            TypingDots().padding(.vertical, 4).accessibilityLabel("\(agentLabel) is working")
        } else if let failure = conversation.snapshot?.turn?.failureText(agentName: agentLabel) {
            Label(failure, systemImage: "xmark.octagon")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
        }
    }

    // MARK: - Composer

    private var composer: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if let error = uploadFailure ?? conversation.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
            }
            if !(conversation.snapshot?.queued ?? []).isEmpty { queue }
            if !attachments.isEmpty { attachmentChips }
            AgentChatComposer(
                text: Binding(get: { conversation.draft }, set: { conversation.draft = $0 }),
                placeholder: "Message \(agentLabel)",
                canSend: canSend,
                showsStop: canAct && conversation.isRunning && capabilities.interrupt && !canSend,
                onSend: send,
                onStop: { conversation.interrupt() }
            ) {
                toolbar
            }
            .disabled(!canAct)
        }
    }

    private var canSend: Bool {
        canAct && uploading == 0
            && (!conversation.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }

    private func send() {
        guard canSend else { return }
        conversation.send(text: conversation.draft, attachments: attachments, mentions: [])
        attachments = []
        uploadFailure = nil
    }

    @ViewBuilder private var toolbar: some View {
        if capabilities.attachments {
            ChatImagePickerButton(allowedTypes: [.image], onPick: upload) {
                Image(systemName: uploading > 0 ? "arrow.up.circle" : "plus")
                    .font(.system(size: 15, weight: .semibold))
                    .frame(width: 30, height: 30)
                    .foregroundStyle(AgentChatTheme.textSecondary)
            }
            .accessibilityLabel("Attach")
        }
        if capabilities.setModel, !session.models.isEmpty {
            chip(options: session.models, current: session.currentModel, systemImage: "cpu") { conversation.setModel($0) }
        }
        if capabilities.setMode, !session.modes.isEmpty {
            chip(options: session.modes, current: session.currentMode, systemImage: "slider.horizontal.3") {
                conversation.setMode($0)
            }
        }
    }

    private func chip(
        options: [ConversationOption], current: String?, systemImage: String, choose: @escaping (String) -> Void
    ) -> some View {
        Menu {
            ForEach(options) { option in
                Button {
                    choose(option.id)
                } label: {
                    if option.id == current { Label(option.label, systemImage: "checkmark") } else { Text(option.label) }
                }
            }
        } label: {
            Label(options.first { $0.id == current }?.label ?? current ?? options[0].label, systemImage: systemImage)
                .font(AgentChatTheme.captionFont)
                .lineLimit(1)
                .padding(.horizontal, 10).padding(.vertical, 6)
                .background(AgentChatTheme.chip, in: Capsule())
                .foregroundStyle(AgentChatTheme.textSecondary)
        }
    }

    private var queue: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(conversation.snapshot?.queued ?? []) { message in
                HStack(spacing: 8) {
                    Text(message.text).font(AgentChatTheme.captionFont).lineLimit(1).truncationMode(.tail)
                    Spacer(minLength: 0)
                    if capabilities.steer {
                        Button("Send now") { conversation.sendNow(queuedId: message.id) }
                            .font(AgentChatTheme.captionFont.weight(.semibold)).foregroundStyle(AgentChatTheme.accent)
                    }
                    Button {
                        conversation.unqueue(queuedId: message.id)
                    } label: {
                        Image(systemName: "xmark").font(.system(size: 11, weight: .semibold))
                    }
                    .accessibilityLabel("Remove")
                }
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            }
        }
        .buttonStyle(.plain)
        .disabled(!canAct)
    }

    private var attachmentChips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(attachments, id: \.path) { attachment in
                    HStack(spacing: 6) {
                        Image(systemName: "photo").font(.system(size: 11))
                        Text(attachment.name).font(AgentChatTheme.captionFont).lineLimit(1)
                        Button {
                            attachments.removeAll { $0.path == attachment.path }
                        } label: {
                            Image(systemName: "xmark").font(.system(size: 10, weight: .semibold))
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Remove \(attachment.name)")
                    }
                    .padding(.horizontal, 10).padding(.vertical, 6)
                    .background(AgentChatTheme.chip, in: Capsule())
                }
            }
        }
    }

    private func upload(_ urls: [URL]) {
        uploadFailure = nil
        for url in urls {
            uploading += 1
            Task {
                defer { uploading -= 1 }
                do {
                    let data = try Data(contentsOf: url)
                    let name = url.lastPathComponent
                    let attachment = try await conversation.upload(
                        name: name, mime: PhoneConversationRules.mime(forName: name), data: data)
                    attachments.append(attachment)
                } catch {
                    uploadFailure = error.localizedDescription
                }
                try? FileManager.default.removeItem(at: url)
            }
        }
    }

    private var agentLabel: String {
        switch agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return agentName
        }
    }
}

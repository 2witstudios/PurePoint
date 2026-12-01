import SwiftUI

/// A chat agent's pane: its conversation, anything it is waiting on, and a
/// composer. The same view serves Claude Code, Codex and any ACP agent, because
/// the daemon delivers them all in one shape (`ConversationSnapshot`).
struct AgentChatView: View {
    let agent: AgentModel
    var isFocused = false
    var onFocus: () -> Void = {}
    @Environment(AppState.self) private var appState
    @FocusState private var composerFocused: Bool

    private static let bottomID = "conversation-bottom"

    private var conversation: AgentConversation {
        AgentConversationStore.shared.conversation(for: agent.id)
    }

    /// The agent's daemon, as an identity the subscription can restart on.
    private var clientSocket: String? { appState.client(forAgentId: agent.id)?.socketPath }

    var body: some View {
        let conversation = self.conversation
        VStack(spacing: 0) {
            transcript(conversation)
            if let error = conversation.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.system(size: 12)).foregroundStyle(.red).textSelection(.enabled)
                    .frame(maxWidth: PurePointTheme.chatContentWidth, alignment: .leading)
                    .padding(.horizontal, PurePointTheme.chatHorizontalPadding).padding(.bottom, 6)
            }
            composer(conversation)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: Theme.chatBackground))
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .task(id: clientSocket) {
            if let client = appState.client(forAgentId: agent.id) {
                conversation.start(client: client)
            }
        }
        .onAppear { composerFocused = isFocused }
        .onChange(of: isFocused) { _, focused in composerFocused = focused }
    }

    // MARK: - Transcript

    @ViewBuilder
    private func transcript(_ conversation: AgentConversation) -> some View {
        if conversation.items.isEmpty && conversation.requests.isEmpty {
            VStack(spacing: 8) {
                Text(agent.displayName).font(.title3).foregroundStyle(.secondary)
                Text("Send a message to start. This chat runs on the account \(agentLabel) is signed into.")
                    .font(.system(size: 12)).foregroundStyle(.tertiary).multilineTextAlignment(.center)
            }
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        if conversation.omittedItems > 0 {
                            Text(
                                "\(conversation.omittedItems) earlier \(conversation.omittedItems == 1 ? "item is" : "items are") not shown. Read the whole conversation with `pu chat \(agent.id)`."
                            )
                            .font(.system(size: 11)).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                        ForEach(conversation.items) { item in
                            ConversationItemView(item: item)
                        }
                        ForEach(conversation.requests) { request in
                            ConversationRequestCard(
                                agentName: agent.displayName,
                                request: request,
                                isAnswering: conversation.answering.contains(request.id),
                                onDecide: { conversation.respond(to: request, decision: $0) })
                        }
                        if conversation.isStarting && conversation.requests.isEmpty {
                            // Sent, not yet taken: the agent's program is still coming up.
                            Text("Starting \(agentLabel)…")
                                .font(.system(size: 12)).foregroundStyle(.secondary).padding(.vertical, 4)
                        } else if conversation.isRunning && conversation.requests.isEmpty {
                            TypingDots().padding(.vertical, 4).accessibilityLabel("\(agent.displayName) is working")
                        } else if let failure = conversation.snapshot?.turn?.failureText(agentName: agentLabel) {
                            Label(failure, systemImage: "xmark.octagon")
                                .font(.system(size: 12)).foregroundStyle(.red).textSelection(.enabled)
                        }
                        Color.clear.frame(height: 1).id(Self.bottomID)
                    }
                    .frame(maxWidth: PurePointTheme.chatContentWidth, alignment: .leading)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, PurePointTheme.chatHorizontalPadding)
                    .padding(.vertical, 20)
                }
                .defaultScrollAnchor(.bottom)
                .onChange(of: conversation.items.count) { _, _ in
                    withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(Self.bottomID, anchor: .bottom) }
                }
                .onChange(of: conversation.requests.count) { _, _ in
                    proxy.scrollTo(Self.bottomID, anchor: .bottom)
                }
            }
        }
    }

    // MARK: - Composer

    private func composer(_ conversation: AgentConversation) -> some View {
        let draft = Binding(get: { conversation.draft }, set: { conversation.draft = $0 })
        return VStack(spacing: 6) {
            HStack(alignment: .bottom, spacing: 10) {
                TextField(conversation.isRunning ? "Queue a message…" : "Message \(agent.displayName)…", text: draft, axis: .vertical)
                    .textFieldStyle(.plain)
                    .font(PurePointTheme.chatFont)
                    .lineLimit(1...8)
                    .focused($composerFocused)
                    .onSubmit { conversation.send() }
                    .padding(.vertical, 6)
                if conversation.canInterrupt && !conversation.canSend {
                    Button {
                        conversation.interrupt()
                    } label: {
                        Image(systemName: "stop.fill").frame(width: 28, height: 28)
                    }
                    .buttonStyle(.bordered).clipShape(Circle())
                    .accessibilityLabel("Stop").help("Stop this turn. The agent stays.")
                } else {
                    Button {
                        conversation.send()
                    } label: {
                        Image(systemName: "arrow.up").fontWeight(.semibold).frame(width: 28, height: 28)
                    }
                    .buttonStyle(.borderedProminent).clipShape(Circle())
                    .disabled(!conversation.canSend)
                    .accessibilityLabel("Send message").help("Send message (Return)")
                }
            }
            .padding(.leading, 16).padding(.trailing, 8).padding(.vertical, 6)
            .background {
                RoundedRectangle(cornerRadius: PurePointTheme.composerCornerRadius)
                    .fill(Color(nsColor: Theme.composerBackground))
                    .shadow(color: Color(nsColor: Theme.composerShadow), radius: 12, y: 6)
            }
            .overlay {
                RoundedRectangle(cornerRadius: PurePointTheme.composerCornerRadius)
                    .strokeBorder(composerFocused ? Color.accentColor.opacity(0.45) : Color.primary.opacity(0.08))
            }
            Text(footer(conversation))
                .font(.system(size: 11)).foregroundStyle(.tertiary).lineLimit(1)
                .frame(maxWidth: .infinity)
        }
        .frame(maxWidth: PurePointTheme.chatContentWidth)
        .frame(maxWidth: .infinity)
        .padding(.horizontal, PurePointTheme.chatHorizontalPadding)
        .padding(.top, 8).padding(.bottom, 14)
    }

    private var agentLabel: String {
        switch agent.agentType {
        case "claude": return "Claude Code"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return agent.agentType.capitalized
        }
    }

    private func footer(_ conversation: AgentConversation) -> String {
        var parts = [agentLabel]
        if let model = conversation.snapshot?.thread.model, !model.isEmpty { parts.append(model) }
        parts.append("uses the account it is signed into")
        return parts.joined(separator: " · ")
    }
}

// MARK: - Items

/// One conversation item, drawn by what it is.
struct ConversationItemView: View {
    let item: ConversationItem

    var body: some View {
        switch item.body {
        case .userMessage(let text):
            HStack {
                Spacer(minLength: 48)
                Text(text)
                    .font(PurePointTheme.chatFont).lineSpacing(3).textSelection(.enabled)
                    .padding(.horizontal, 14).padding(.vertical, 9)
                    .background(
                        Color(nsColor: Theme.userBubbleBackground), in: RoundedRectangle(cornerRadius: 16))
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("You: " + text)
        case .assistantMessage(let text):
            if !text.isEmpty {
                ChatMarkdownView(text: text).equatable()
                    .font(PurePointTheme.chatFont)
            }
        case .reasoning(let text):
            // Some agents report that they thought without saying what.
            if !text.isEmpty || item.status == .running {
                ConversationReasoningView(text: text, isRunning: item.status == .running)
            }
        case .command(let command, let output, let exitCode):
            ConversationCommandCard(command: command, output: output, exitCode: exitCode, status: item.status)
        case .fileChange(let changes):
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(changes.enumerated()), id: \.offset) { _, change in
                    ConversationFileChangeCard(change: change, status: item.status)
                }
            }
        case .tool(let name, let category, let title, let input, let output):
            ConversationToolRow(
                name: name, category: category, title: title, input: input, output: output, status: item.status)
        case .plan(let entries):
            ConversationPlanView(entries: entries)
        case .notice(let level, let text):
            Label(text, systemImage: level == "error" ? "xmark.octagon" : level == "warning" ? "exclamationmark.triangle" : "info.circle")
                .font(.system(size: 12))
                .foregroundStyle(level == "error" ? Color.red : Color.secondary)
                .textSelection(.enabled)
        case .webSearch, .compaction, .subagent, .unknown:
            // Protocol 17 bodies are drawn by the new chat views (CHAT-3.3).
            EmptyView()
        }
    }
}

private struct ConversationReasoningView: View {
    let text: String
    let isRunning: Bool
    @State private var isExpanded = false

    var body: some View {
        DisclosureGroup(isExpanded: $isExpanded) {
            Text(text)
                .font(.system(size: 12)).foregroundStyle(.secondary).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 4)
        } label: {
            Text(isRunning ? "Thinking…" : "Thought").font(.system(size: 12)).foregroundStyle(.secondary)
        }
    }
}

/// The frame shared by command and file cards: a header strip over a body.
private struct ConversationCard<Header: View, Content: View>: View {
    @ViewBuilder let header: Header
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
                .font(.system(size: 12))
                .padding(.horizontal, 12).padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(nsColor: Theme.cardHeaderBackground))
            content
        }
        .background(Color(nsColor: Theme.cardBackground))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.primary.opacity(0.08)))
    }
}

private struct ConversationCommandCard: View {
    let command: String
    let output: String
    let exitCode: Int?
    let status: ConversationItemStatus
    @State private var showAll = false

    private static let collapsedLines = 8

    private var lines: [Substring] { output.split(separator: "\n", omittingEmptySubsequences: false) }

    private var verb: String {
        switch status {
        case .running: return "Running"
        case .failed: return "Failed"
        case .cancelled: return "Stopped"
        case .completed: return (exitCode ?? 0) == 0 ? "Ran" : "Failed"
        }
    }

    private var failed: Bool { status == .failed || (exitCode ?? 0) != 0 }

    var body: some View {
        ConversationCard {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(verb).fontWeight(.semibold).foregroundStyle(failed ? Color.red : Color.primary)
                Text(command).font(.system(size: 12, design: .monospaced)).lineLimit(2).textSelection(.enabled)
                Spacer(minLength: 0)
                if let exitCode, exitCode != 0 {
                    Text("exit \(exitCode)").foregroundStyle(.secondary)
                }
            }
        } content: {
            if !output.isEmpty {
                let shown = showAll ? lines : Array(lines.suffix(Self.collapsedLines))
                VStack(alignment: .leading, spacing: 4) {
                    ScrollView(.horizontal, showsIndicators: false) {
                        Text(shown.joined(separator: "\n"))
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(.secondary).textSelection(.enabled)
                            .fixedSize(horizontal: true, vertical: true)
                    }
                    if lines.count > Self.collapsedLines {
                        Button(showAll ? "Show less" : "Show all \(lines.count) lines") { showAll.toggle() }
                            .buttonStyle(.plain).font(.system(size: 11)).foregroundStyle(Color.accentColor)
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

private struct ConversationFileChangeCard: View {
    let change: ConversationFileChange
    let status: ConversationItemStatus
    @State private var showAll = false

    private static let collapsedLines = 24

    private var lines: [Substring] { change.diff.split(separator: "\n", omittingEmptySubsequences: false) }
    private var added: Int { lines.filter { $0.hasPrefix("+") }.count }
    private var removed: Int { lines.filter { $0.hasPrefix("-") }.count }

    private var verb: String {
        if status == .failed { return "Could not edit" }
        if status == .cancelled { return "Did not edit" }
        switch change.kind {
        case "add": return status == .running ? "Creating" : "Created"
        case "delete": return status == .running ? "Deleting" : "Deleted"
        default: return status == .running ? "Editing" : "Edited"
        }
    }

    var body: some View {
        ConversationCard {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(verb).fontWeight(.semibold).foregroundStyle(status == .failed ? Color.red : Color.primary)
                Text(change.path)
                    .font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.head)
                    .textSelection(.enabled)
                Spacer(minLength: 0)
                Text("+\(added)").foregroundStyle(Color(nsColor: Theme.additionText))
                Text("−\(removed)").foregroundStyle(Color(nsColor: Theme.deletionText))
            }
        } content: {
            let shown = showAll ? lines : Array(lines.prefix(Self.collapsedLines))
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(shown.enumerated()), id: \.offset) { _, line in
                    Text(line.isEmpty ? " " : String(line))
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(lineColor(line))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 12).padding(.vertical, 1)
                        .background(lineBackground(line))
                }
                if lines.count > Self.collapsedLines {
                    Button(showAll ? "Show less" : "Show all \(lines.count) lines") { showAll.toggle() }
                        .buttonStyle(.plain).font(.system(size: 11)).foregroundStyle(Color.accentColor)
                        .padding(.horizontal, 12).padding(.vertical, 6)
                }
            }
            .textSelection(.enabled)
        }
    }

    private func lineColor(_ line: Substring) -> Color {
        if line.hasPrefix("+") { return Color(nsColor: Theme.additionText) }
        if line.hasPrefix("-") { return Color(nsColor: Theme.deletionText) }
        return .secondary
    }

    private func lineBackground(_ line: Substring) -> Color {
        if line.hasPrefix("+") { return Color(nsColor: Theme.additionBackground) }
        if line.hasPrefix("-") { return Color(nsColor: Theme.deletionBackground) }
        return .clear
    }
}

private struct ConversationToolRow: View {
    let name: String
    let category: String
    let title: String
    let input: String
    let output: String
    let status: ConversationItemStatus
    @State private var isExpanded = false

    private var verb: String {
        switch category {
        case "read": return status == .running ? "Reading" : "Read"
        case "search": return status == .running ? "Searching" : "Searched"
        case "fetch": return status == .running ? "Fetching" : "Fetched"
        case "agent": return status == .running ? "Delegating" : "Delegated"
        case "think": return "Thought"
        default: return status == .running ? "Using" : "Used"
        }
    }

    private var hasDetail: Bool { !input.isEmpty || !output.isEmpty }

    var body: some View {
        if hasDetail {
            DisclosureGroup(isExpanded: $isExpanded) {
                VStack(alignment: .leading, spacing: 8) {
                    if !input.isEmpty { detail(input, label: "Input") }
                    if !output.isEmpty { detail(output, label: "Output") }
                }
                .padding(.top, 6)
            } label: {
                label
            }
        } else {
            label
        }
    }

    private var label: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(verb).foregroundStyle(status == .failed ? Color.red : Color.secondary)
            Text(title.isEmpty ? name : title)
                .font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.middle)
            if status == .failed { Text("failed").foregroundStyle(.red) }
        }
        .font(.system(size: 12)).foregroundStyle(.secondary)
    }

    private func detail(_ text: String, label: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label).font(.system(size: 11)).foregroundStyle(.tertiary)
            ScrollView(.horizontal, showsIndicators: false) {
                Text(String(text.prefix(8_000)))
                    .font(.system(size: 12, design: .monospaced)).foregroundStyle(.secondary)
                    .textSelection(.enabled).fixedSize(horizontal: true, vertical: true)
            }
        }
    }
}

private struct ConversationPlanView: View {
    let entries: [ConversationPlanEntry]

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Text("Plan").font(PurePointTheme.chatLabelFont).foregroundStyle(.secondary)
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: symbol(entry.status))
                        .foregroundStyle(entry.status == "in_progress" ? Color(nsColor: Theme.pointGuardAccent) : Color.secondary)
                    Text(entry.text)
                        .fontWeight(entry.status == "in_progress" ? .semibold : .regular)
                        .foregroundStyle(entry.status == "completed" ? Color.secondary : Color.primary)
                }
                .font(.system(size: 13))
                .accessibilityElement(children: .combine)
                .accessibilityLabel("\(entry.text), \(entry.status.replacingOccurrences(of: "_", with: " "))")
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.cardBackground), in: RoundedRectangle(cornerRadius: 10))
    }

    private func symbol(_ status: String) -> String {
        switch status {
        case "completed": return "checkmark.circle.fill"
        case "in_progress": return "circle.lefthalf.filled"
        default: return "circle"
        }
    }
}

// MARK: - Requests

/// An approval or question the agent is waiting on, with the controls to answer it.
struct ConversationRequestCard: View {
    let agentName: String
    let request: ConversationRequest
    let isAnswering: Bool
    let onDecide: (ConversationDecision) -> Void
    @State private var picked: [String: Set<String>] = [:]
    @State private var typed: [String: String] = [:]

    private var accent: Color { Color(nsColor: Theme.pointGuardAccent) }

    private var heading: String {
        request.kind == "question" ? "\(agentName) has a question" : "\(agentName) wants to: \(request.title.lowercased())"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(heading).font(PurePointTheme.chatLabelFont).foregroundStyle(accent)
            if !request.detail.isEmpty {
                Text(request.detail)
                    .font(.system(size: 12.5, design: .monospaced)).textSelection(.enabled)
                    .lineLimit(12)
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(nsColor: Theme.tabBarBackground), in: RoundedRectangle(cornerRadius: 8))
            }
            if request.questions.isEmpty {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { optionButtons }
                    VStack(alignment: .leading, spacing: 8) { optionButtons }
                }
            } else {
                ForEach(request.questions) { question in
                    questionView(question)
                }
                Button("Answer") { onDecide(ConversationDecision(answers: answers)) }
                    .buttonStyle(.borderedProminent).tint(accent)
                    .disabled(isAnswering || !isComplete)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.cardBackground), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(accent.opacity(0.9)))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var optionButtons: some View {
        ForEach(request.options) { option in
            if option.kind == "allow_once" {
                Button(option.label) { onDecide(ConversationDecision(optionId: option.id)) }
                    .buttonStyle(.borderedProminent).tint(accent).disabled(isAnswering)
            } else {
                Button(option.label) { onDecide(ConversationDecision(optionId: option.id)) }
                    .buttonStyle(.bordered).disabled(isAnswering)
            }
        }
    }

    private func questionView(_ question: ConversationQuestion) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(question.question).font(PurePointTheme.chatFont).textSelection(.enabled)
            ForEach(Array(question.options.enumerated()), id: \.offset) { _, option in
                let isPicked = picked[question.id, default: []].contains(option.label)
                Button {
                    toggle(option.label, in: question)
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Image(systemName: symbol(isPicked: isPicked, multiSelect: question.multiSelect))
                            .foregroundStyle(isPicked ? accent : Color.secondary)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(option.label).fontWeight(.medium)
                            if !option.description.isEmpty {
                                Text(option.description).font(.system(size: 12)).foregroundStyle(.secondary)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(isPicked ? accent : Color.primary.opacity(0.12)))
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(isPicked ? .isSelected : [])
            }
            if question.allowCustom || question.options.isEmpty {
                TextField(
                    "Or type your own answer",
                    text: Binding(
                        get: { typed[question.id, default: ""] },
                        set: { typed[question.id] = $0 })
                )
                .textFieldStyle(.roundedBorder)
            }
        }
    }

    private func symbol(isPicked: Bool, multiSelect: Bool) -> String {
        if multiSelect { return isPicked ? "checkmark.square.fill" : "square" }
        return isPicked ? "largecircle.fill.circle" : "circle"
    }

    private func toggle(_ label: String, in question: ConversationQuestion) {
        var current = picked[question.id, default: []]
        if question.multiSelect {
            if current.contains(label) { current.remove(label) } else { current.insert(label) }
        } else {
            current = current.contains(label) ? [] : [label]
        }
        picked[question.id] = current
    }

    /// Chosen labels in the order the agent listed them, then any typed text.
    private var answers: [String: [String]] {
        var result: [String: [String]] = [:]
        for question in request.questions {
            let chosen = picked[question.id, default: []]
            var values = question.options.map(\.label).filter { chosen.contains($0) }
            let custom = typed[question.id, default: ""].trimmingCharacters(in: .whitespacesAndNewlines)
            if !custom.isEmpty { values.append(custom) }
            if !values.isEmpty { result[question.id] = values }
        }
        return result
    }

    private var isComplete: Bool { answers.count == request.questions.count }
}

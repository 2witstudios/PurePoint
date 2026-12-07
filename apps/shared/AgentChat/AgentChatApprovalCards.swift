import SwiftUI

// Approval, question and plan cards (CHAT-3.4, Approvals.dc.html): a 16-radius card with the
// logo and a title, the request's body, and one accent button, outlined alternatives and Deny.

/// Colors the approvals, header and composer use beyond `AgentChatTheme`'s scale (from the design).
nonisolated enum AgentChatControlsStyle {
    static let cardBorder: Color = AgentChatTheme.adaptive(dark: (0.2039, 0.2039, 0.2353, 1), light: (0.80, 0.80, 0.82, 1))
    static let outline: Color = AgentChatTheme.adaptive(dark: (0.2275, 0.2275, 0.2588, 1), light: (0.78, 0.78, 0.80, 1))
    static let code: Color = AgentChatTheme.adaptive(dark: (0.0627, 0.0627, 0.0706, 1), light: (0.95, 0.95, 0.96, 1))
    static let cardBody: Color = AgentChatTheme.adaptive(dark: (0.0902, 0.0902, 0.1020, 1), light: (0.975, 0.975, 0.98, 1))
    static let cardHeader: Color = AgentChatTheme.adaptive(dark: (0.1020, 0.1020, 0.1176, 1), light: (0.955, 0.955, 0.96, 1))
    static let menuHighlight: Color = AgentChatTheme.adaptive(dark: (0.1725, 0.1725, 0.2, 1), light: (0.88, 0.88, 0.9, 1))
    static let planPanel: Color = AgentChatTheme.adaptive(dark: (0.0980, 0.0980, 0.1137, 1), light: (0.965, 0.965, 0.97, 1))
    static let track: Color = AgentChatTheme.adaptive(dark: (0.1647, 0.1647, 0.1882, 1), light: (0.86, 0.86, 0.88, 1))
    static let codeText: Color = AgentChatTheme.adaptive(dark: (0.8314, 0.8314, 0.8549, 1), light: (0.2, 0.2, 0.24, 1))
    static let buttonText: Color = AgentChatTheme.adaptive(dark: (0.7882, 0.7882, 0.8157, 1), light: (0.25, 0.25, 0.29, 1))
    static let muted: Color = AgentChatTheme.adaptive(dark: (0.5569, 0.5569, 0.5961, 1), light: (0.45, 0.45, 0.49, 1))
    static let todoRing: Color = AgentChatTheme.adaptive(dark: (0.3529, 0.3529, 0.3882, 1), light: (0.65, 0.65, 0.68, 1))
    static let lightAccent: Color = AgentChatTheme.adaptive(dark: (1.0, 0.6902, 0.4784, 1), light: (0.62, 0.27, 0.0, 1))
    static let onAccent: Color = AgentChatTheme.adaptive(dark: (0.1020, 0.0549, 0.0196, 1), light: (1, 1, 1, 1))
    /// The `@` mention chip in the composer (Composer.dc.html).
    static let mentionText: Color = AgentChatTheme.adaptive(dark: (0.6627, 0.8078, 1.0, 1), light: (0.10, 0.36, 0.72, 1))
    static let mentionBackground: Color = AgentChatTheme.adaptive(dark: (0.4863, 0.7176, 1.0, 0.14), light: (0.10, 0.36, 0.72, 0.10))
    static let monoFont = Font.system(size: 13, design: .monospaced)
    static let monoSmallFont = Font.system(size: 12.5, design: .monospaced)
    static let buttonFont = Font.system(size: 13.5)
}

/// One approval, question or plan card for a pending request.
struct AgentChatRequestCard: View {
    let request: ConversationRequest
    var items: [ConversationItem] = []
    var isAnswering = false
    /// False on a device that may only read: decision controls are hidden.
    var canAct = true
    let onDecide: (ConversationDecision) -> Void

    @State private var picked: [String: Set<String>] = [:]
    @State private var typed: [String: String] = [:]
    @State private var showsAllLines = false
    /// The sign-in page was opened: the card waits for the browser.
    @State private var openedSignIn = false
    @Environment(\.openURL) private var openURL

    private var model: AgentChatApproval { AgentChatApproval(request: request, items: items) }
    private var enabled: Bool { canAct && !isAnswering }

    static let previewLines = 12

    var body: some View {
        let model = self.model
        VStack(alignment: .leading, spacing: 12) {
            switch model.body {
            case .command(let command):
                heading(model)
                Text(command)
                    .font(AgentChatControlsStyle.monoFont).foregroundStyle(AgentChatControlsStyle.codeText)
                    .textSelection(.enabled)
                    .padding(.horizontal, 14).padding(.vertical, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                if canAct { buttonRow(model.buttons) }
            case .edit(let path, let added, let removed, let lines):
                editBody(title: model.title, reason: model.reason, path: path, added: added, removed: removed, lines: lines, buttons: model.buttons)
            case .questions(let questions):
                heading(model)
                ForEach(questions) { question in
                    questionBlock(question, showsQuestion: questions.count > 1)
                }
                if canAct {
                    let answers = AgentChatApproval.answers(for: questions, picked: picked, typed: typed)
                    HStack(spacing: 8) {
                        Button("Answer") { if let answers { onDecide(ConversationDecision(answers: answers)) } }
                            .buttonStyle(AgentChatButtonStyle(role: .primary))
                            .disabled(!enabled || answers == nil)
                        Spacer(minLength: 0)
                        Button("Deny") { onDecide(ConversationDecision()) }
                            .buttonStyle(AgentChatButtonStyle(role: .deny))
                            .disabled(!enabled)
                    }
                }
            case .plan(let steps):
                heading(model)
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text("\(index + 1).").foregroundStyle(AgentChatTheme.textSecondary).monospacedDigit()
                            Text(step)
                        }
                    }
                }
                .font(.system(size: 14.5)).lineSpacing(5).textSelection(.enabled)
                if canAct { buttonRow(model.buttons, denyAtEnd: false) }
            case .other(let detail):
                heading(model)
                if !detail.isEmpty {
                    Text(detail)
                        .font(AgentChatControlsStyle.monoSmallFont).foregroundStyle(AgentChatControlsStyle.codeText)
                        .textSelection(.enabled).lineLimit(12)
                        .padding(.horizontal, 14).padding(.vertical, 12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                }
                if canAct { buttonRow(model.buttons) }
            case .mcpForm(let mcp, let fields):
                mcpTitle(mcp)
                ForEach(fields) { field in
                    questionBlock(field, showsQuestion: true, label: AgentChatMcpQuestion.fieldLabel(field))
                }
                if canAct {
                    let answers = AgentChatApproval.answers(for: fields, picked: picked, typed: typed)
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 8) { mcpFormButtons(answers: answers, fields: fields) }
                        VStack(alignment: .leading, spacing: 8) { mcpFormButtons(answers: answers, fields: fields) }
                    }
                }
            case .signIn(let mcp, let url):
                mcpTitle(mcp)
                signInBody(url: url)
                if canAct { signInButtons(model.buttons, url: url) }
            }
        }
        .padding(isEdit(model) ? 0 : 16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius16).strokeBorder(AgentChatControlsStyle.cardBorder))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(model.title)
    }

    private func isEdit(_ model: AgentChatApproval) -> Bool {
        if case .edit = model.body { return true }
        return false
    }

    /// The card's heading, and the agent's reason for asking under it when it gives one.
    @ViewBuilder
    private func heading(_ model: AgentChatApproval) -> some View {
        titleRow(model.title)
        if let reason = model.reason { reasonLine(reason) }
    }

    private func reasonLine(_ reason: String) -> some View {
        Text(reason)
            .font(.system(size: 13)).foregroundStyle(AgentChatTheme.warningText)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .textSelection(.enabled)
    }

    private func titleRow(_ title: String) -> some View {
        HStack(spacing: 10) {
            AgentChatCardLogo(size: 22)
            Text(title).font(AgentChatTheme.titleFont).textSelection(.enabled)
                .accessibilityAddTraits(.isHeader)
        }
    }

    @ViewBuilder
    private func buttonRow(_ buttons: [AgentChatApproval.Button], denyAtEnd: Bool = true) -> some View {
        let actions = buttons.filter { $0.role != .deny }
        let deny = buttons.first { $0.role == .deny }
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                ForEach(actions) { button($0) }
                if denyAtEnd { Spacer(minLength: 0) }
                if let deny { button(deny) }
            }
            VStack(alignment: .leading, spacing: 8) {
                ForEach(actions) { button($0) }
                if let deny { button(deny) }
            }
        }
    }

    private func button(_ button: AgentChatApproval.Button) -> some View {
        Button(button.label) { onDecide(ConversationDecision(optionId: button.optionId)) }
            .buttonStyle(AgentChatButtonStyle(role: request.kind == "plan" && button.role == .deny ? .secondary : button.role))
            .disabled(!enabled)
    }

    // MARK: Edit

    private func editBody(
        title: String, reason: String?, path: String, added: Int, removed: Int, lines: [AgentChatApprovalDiffLine],
        buttons: [AgentChatApproval.Button]
    ) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                AgentChatCardLogo(size: 22)
                Text(title).font(AgentChatTheme.titleFont)
                Text(path)
                    .font(AgentChatControlsStyle.monoFont).foregroundStyle(AgentChatControlsStyle.codeText)
                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text("+\(added)").font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.addText)
                Text("−\(removed)").font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.removeText)
            }
            .padding(.horizontal, 16).padding(.vertical, 14)
            .accessibilityElement(children: .combine)
            if let reason {
                reasonLine(reason).padding(.horizontal, 16).padding(.bottom, 12)
            }
            if !lines.isEmpty {
                let shown = showsAllLines ? lines : Array(lines.prefix(Self.previewLines))
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(shown.enumerated()), id: \.offset) { _, line in diffRow(line) }
                    if lines.count > shown.count {
                        Button("\(lines.count - shown.count) more lines") { showsAllLines = true }
                            .buttonStyle(.plain).font(AgentChatTheme.captionFont)
                            .foregroundStyle(AgentChatControlsStyle.muted)
                            .padding(.leading, 64).padding(.vertical, 6)
                    }
                }
                .padding(.vertical, 2)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(AgentChatControlsStyle.cardBody)
                .overlay(alignment: .top) { Rectangle().fill(AgentChatTheme.chip).frame(height: 1) }
                .overlay(alignment: .bottom) { Rectangle().fill(AgentChatTheme.chip).frame(height: 1) }
                .textSelection(.enabled)
            }
            if canAct {
                buttonRow(buttons)
                    .padding(.horizontal, 16).padding(.vertical, 12)
            }
        }
    }

    private func diffRow(_ line: AgentChatApprovalDiffLine) -> some View {
        HStack(spacing: 0) {
            Text(line.number.map(String.init) ?? "")
                .foregroundStyle(AgentChatControlsStyle.muted)
                .frame(width: 40, alignment: .trailing).padding(.trailing, 10)
                .accessibilityHidden(line.number == nil)
            Text(line.kind == .added ? "+" : line.kind == .removed ? "−" : " ")
                .foregroundStyle(line.kind == .added ? AgentChatTheme.addText : AgentChatTheme.removeText)
                .frame(width: 14, alignment: .leading)
            Text(line.text.isEmpty ? " " : line.text)
                .foregroundStyle(
                    line.kind == .added ? AgentChatTheme.addText.opacity(0.85)
                        : line.kind == .removed ? AgentChatTheme.removeText.opacity(0.85) : AgentChatTheme.textSecondary)
                .lineLimit(1)
            Spacer(minLength: 0)
        }
        .font(AgentChatControlsStyle.monoSmallFont)
        .padding(.vertical, 2)
        .background(
            line.kind == .added ? AgentChatTheme.addBackground
                : line.kind == .removed ? AgentChatTheme.removeBackground : Color.clear)
    }

    // MARK: MCP questions

    /// The card's name with the asking server under it, then the server's message.
    private func mcpTitle(_ mcp: AgentChatMcpQuestion) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                AgentChatCardLogo(size: 22)
                VStack(alignment: .leading, spacing: 1) {
                    Text(mcp.title).font(AgentChatTheme.titleFont).textSelection(.enabled)
                        .accessibilityAddTraits(.isHeader)
                    Text(mcp.server).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                }
            }
            if let message = mcp.message {
                Text(message).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textSecondary)
                    .textSelection(.enabled)
            }
        }
    }

    @ViewBuilder
    private func mcpFormButtons(answers: [String: [String]]?, fields: [ConversationQuestion]) -> some View {
        Button("Send") { if let answers { onDecide(ConversationDecision(answers: answers)) } }
            .buttonStyle(AgentChatButtonStyle(role: .primary))
            .disabled(!enabled || answers == nil)
            .keyboardShortcut(.defaultAction)
        Button("Decline") { onDecide(ConversationDecision(optionId: AgentChatMcpQuestion.declineOptionId)) }
            .buttonStyle(AgentChatButtonStyle(role: .secondary))
            .disabled(!enabled)
        Spacer(minLength: 0)
        Button("Cancel") { onDecide(ConversationDecision(optionId: AgentChatMcpQuestion.cancelOptionId)) }
            .buttonStyle(AgentChatButtonStyle(role: .deny))
            .disabled(!enabled)
    }

    @ViewBuilder
    private func signInBody(url: URL?) -> some View {
        if openedSignIn {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Waiting for sign-in in your browser…")
                    .font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textSecondary)
            }
            .accessibilityElement(children: .combine)
        } else if let domain = AgentChatMcpQuestion.domain(url) {
            HStack(spacing: 8) {
                Image(systemName: "globe").accessibilityHidden(true)
                Text(domain).lineLimit(1)
            }
            .font(AgentChatControlsStyle.monoSmallFont).foregroundStyle(AgentChatControlsStyle.codeText)
            .padding(.horizontal, 12).padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .help(url?.absoluteString ?? "")
        }
    }

    private func signInButtons(_ buttons: [AgentChatApproval.Button], url: URL?) -> some View {
        let done = buttons.first { $0.role == .primary }
        let others = buttons.filter { $0.role == .secondary }
        let cancel = buttons.first { $0.role == .deny }
        return ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) { signInButtonRow(done: done, others: others, cancel: cancel, url: url) }
            VStack(alignment: .leading, spacing: 8) { signInButtonRow(done: done, others: others, cancel: cancel, url: url) }
        }
    }

    @ViewBuilder
    private func signInButtonRow(
        done: AgentChatApproval.Button?, others: [AgentChatApproval.Button], cancel: AgentChatApproval.Button?, url: URL?
    ) -> some View {
        if openedSignIn, let done { button(done) }
        if let url {
            Button(openedSignIn ? "Open again" : "Open sign-in page") {
                openURL(url)
                openedSignIn = true
            }
            .buttonStyle(AgentChatButtonStyle(role: openedSignIn ? .secondary : .primary))
            .disabled(!enabled)
        }
        ForEach(others) { button($0) }
        Spacer(minLength: 0)
        if let cancel { button(cancel) }
    }

    // MARK: Questions

    private func questionBlock(_ question: ConversationQuestion, showsQuestion: Bool, label: String? = nil) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if showsQuestion {
                Text(label ?? question.question).font(.system(size: 14, weight: .medium)).textSelection(.enabled)
            }
            ForEach(Array(question.options.enumerated()), id: \.offset) { _, option in
                if canAct {
                    questionChoice(option, in: question)
                } else {
                    questionChoiceLabel(option)
                }
            }
            if canAct, question.allowCustom || question.options.isEmpty {
                typedAnswerField(question, AgentChatApproval.TypedAnswer(question, label: label))
            }
        }
    }

    @ViewBuilder
    private func typedAnswerField(_ question: ConversationQuestion, _ field: AgentChatApproval.TypedAnswer) -> some View {
        let text = Binding(get: { typed[question.id, default: ""] }, set: {
            typed[question.id] = $0
            if !question.multiSelect, !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                picked[question.id] = []
            }
        })
        Group {
            if field.masked {
                SecureField(field.placeholder, text: text)
            } else {
                TextField(field.placeholder, text: text)
            }
        }
        .textFieldStyle(.plain)
        .font(.system(size: 14))
        .padding(.horizontal, 12).frame(minHeight: 40)
        .background(AgentChatControlsStyle.cardBody, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius12))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius12).strokeBorder(AgentChatTheme.borderStrong))
        .disabled(!enabled)
        .accessibilityLabel(field.accessibilityLabel)
    }

    private func questionChoice(_ option: ConversationQuestionOption, in question: ConversationQuestion) -> some View {
        let isPicked = picked[question.id, default: []].contains(option.label)
        return Button {
            picked[question.id] = AgentChatApproval.toggle(
                option.label, in: question, current: picked[question.id, default: []])
            if !question.multiSelect { typed[question.id] = "" }
        } label: {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: symbol(isPicked: isPicked, multiSelect: question.multiSelect))
                    .foregroundStyle(isPicked ? AgentChatTheme.accent : AgentChatTheme.textTertiary)
                    .padding(.top, 2)
                questionChoiceLabel(option)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12).padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                isPicked ? AgentChatTheme.accent.opacity(0.07) : Color.clear,
                in: RoundedRectangle(cornerRadius: AgentChatTheme.radius12))
            .overlay(
                RoundedRectangle(cornerRadius: AgentChatTheme.radius12)
                    .strokeBorder(isPicked ? AgentChatTheme.accent.opacity(0.4) : AgentChatTheme.borderStrong))
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius12))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityAddTraits(isPicked ? .isSelected : [])
    }

    private func questionChoiceLabel(_ option: ConversationQuestionOption) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(option.label).font(.system(size: 14))
            if !option.description.isEmpty {
                Text(option.description).font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary)
            }
        }
    }

    private func symbol(isPicked: Bool, multiSelect: Bool) -> String {
        if multiSelect { return isPicked ? "checkmark.square.fill" : "square" }
        return isPicked ? "largecircle.fill.circle" : "circle"
    }
}

/// The pending requests, stacked in arrival order at the end of the transcript (REQ-CHATUI-028:
/// a request leaves the list when it is answered, cancelled or expires).
struct AgentChatRequestList: View {
    let snapshot: ConversationSnapshot?
    var answering: Set<String> = []
    var canAct = true
    let onDecide: (ConversationRequest, ConversationDecision) -> Void

    var body: some View {
        if let snapshot {
            ForEach(snapshot.requests.filter { $0.status == "pending" }) { request in
                AgentChatRequestCard(
                    request: request, items: snapshot.items, isAnswering: answering.contains(request.id), canAct: canAct,
                    onDecide: { onDecide(request, $0) })
            }
        }
    }
}

/// The card buttons: the accent primary, outlined secondary, and plain Deny.
struct AgentChatButtonStyle: ButtonStyle {
    var role: AgentChatApproval.Role
    var height: CGFloat = 36
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(role == .primary ? AgentChatControlsStyle.buttonFont.weight(.semibold) : AgentChatControlsStyle.buttonFont)
            .lineLimit(1)
            .foregroundStyle(foreground)
            .padding(.horizontal, role == .primary ? 16 : 14)
            .frame(height: height)
            .background(background(pressed: configuration.isPressed), in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .overlay {
                if role == .secondary {
                    RoundedRectangle(cornerRadius: AgentChatTheme.radius10).strokeBorder(AgentChatControlsStyle.outline)
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .opacity(isEnabled ? 1 : 0.5)
    }

    private var foreground: Color {
        switch role {
        case .primary: return AgentChatControlsStyle.onAccent
        case .secondary: return AgentChatControlsStyle.codeText
        case .deny: return AgentChatTheme.textSecondary
        }
    }

    private func background(pressed: Bool) -> Color {
        switch role {
        case .primary: return AgentChatTheme.accent.opacity(pressed ? 0.8 : 1)
        case .secondary, .deny: return pressed ? AgentChatTheme.chip : .clear
        }
    }
}

/// The PurePoint logo at avatar size, without the welcome ring.
struct AgentChatCardLogo: View {
    var size: CGFloat = 24

    var body: some View {
        Image("PurePointLogo")
            .resizable().scaledToFit()
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

#if os(iOS)
import SwiftUI

// A question from a PC that this device answers with its signature (HAND-5.3). What the PC wrote
// stands in a frame of its own, letter for letter; what PurePoint and this device know stands
// outside it.

extension View {
    /// Shows the question that `request` stands in for, until it is answered, over or closed.
    func signedQuestion(_ request: Binding<ConversationRequest?>, in chat: any SignedAnswerChat) -> some View {
        sheet(item: request) { asked in
            SignedQuestionView(request: asked, chat: chat, close: { request.wrappedValue = nil })
        }
    }
}

struct SignedQuestionView: View {
    private let request: ConversationRequest
    private let chat: any SignedAnswerChat
    private let close: () -> Void
    @State private var answering: SignedAnswering
    /// The buttons were there for a moment: whoever taps as they appear meant what was there before.
    @State private var isSettled = false
    @State private var viewport: CGFloat = 0
    @State private var end: CGFloat?
    @AccessibilityFocusState private var onLastWord: Bool

    private static let space = "signed-question"
    private static let settling: Duration = .milliseconds(500)

    init(
        request: ConversationRequest, chat: any SignedAnswerChat, keys: any SigningKeyStore = SigningKeychain(),
        close: @escaping () -> Void
    ) {
        (self.request, self.chat, self.close) = (request, chat, close)
        _answering = State(initialValue: SignedAnswering(id: request.id, channel: chat.channel(for: request.id), keys: keys))
    }

    /// Nil while the chat isn't known, which says nothing of the question.
    private var isPending: Bool? {
        chat.snapshot.map { $0.requests.contains { $0.id == request.id && $0.status == "pending" } }
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                ScrollView { content.padding(16).frame(maxWidth: .infinity, alignment: .leading) }
                    .coordinateSpace(name: Self.space)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { viewport = $0; look() }
                Divider()
                buttons.padding(16)
            }
            .background(AgentChatTheme.surface)
            .navigationTitle("Question From a PC").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { answering.close(close) } } }
        }
        .task { await answering.load() }
        .onChange(of: isPending, initial: true) { _, pending in if pending == false { answering.end() } }
        .onChange(of: answering.phase) { _, phase in
            look()
            if phase == .sent { close() }
        }
        .task(id: answering.mayAllow) {
            isSettled = false
            guard answering.mayAllow, (try? await Task.sleep(for: Self.settling)) != nil else { return }
            isSettled = true
        }
        // Swiped away, it would go on until it is gone. Close ends it at once.
        .interactiveDismissDisabled(answering.phase == .signing || answering.phase == .sending)
        .onDisappear { answering.end() }
        .accessibilityIdentifier("signed-question")
    }

    @ViewBuilder private var content: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let asked = answering.asked {
                VStack(alignment: .leading, spacing: 4) {
                    label("PurePoint says")
                    exactly("“\(SignedQuestion.exactly(asked.entry))” on \(SignedQuestion.exactly(asked.machine)) asks.")
                }
            }
            if let key = answering.key {
                VStack(alignment: .leading, spacing: 4) {
                    label("You connected this device to")
                    exactly(SignedQuestion.exactly(key.name))
                }
            }
            switch answering.phase {
            case .loading: ProgressView().frame(maxWidth: .infinity)
            case .over(let why): Text(verbatim: why).font(.headline).accessibilityIdentifier("signed-question-over")
            case .unreadable(let why): Text(verbatim: why)
            case .shown, .signing, .sending, .sent: if let question = answering.question { written(question) }
            }
        }
        .foregroundStyle(AgentChatTheme.textPrimary)
    }

    /// All that the PC wrote, and nothing else.
    private func written(_ question: SignedQuestion) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            label("The PC wrote")
            exactly(SignedQuestion.exactly(question.computer)).font(.subheadline.weight(.semibold))
            exactly(SignedQuestion.exactly(question.heading)).font(.headline)
            ForEach(Array(question.words.enumerated()), id: \.offset) { index, word in
                let text = exactly(SignedQuestion.exactly(word))
                if index == question.words.count - 1 { text.accessibilityFocused($onLastWord) } else { text }
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        .outline(AgentChatControlsStyle.cardBorder, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.space)).maxY } action: { end = $0; look() }
        .onChange(of: onLastWord) { _, reached in if reached { answering.reachedEnd() } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("signed-question-text")
    }

    /// Whether the end of the PC's text is in view.
    private func look() {
        guard answering.phase == .shown, viewport > 0, let end, end <= viewport + 1 else { return }
        answering.reachedEnd()
    }

    private func label(_ text: String) -> some View {
        Text(text).font(.caption.weight(.semibold)).foregroundStyle(AgentChatTheme.textSecondary)
            .accessibilityAddTraits(.isHeader)
    }

    private func exactly(_ text: String) -> some View {
        Text(verbatim: text).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
    }

    @ViewBuilder private var buttons: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let names = answering.differs {
                warning("The PC calls itself \(SignedQuestion.exactly(names.says)), but you connected this device to \(SignedQuestion.exactly(names.connected)).")
                    .accessibilityIdentifier("signed-question-differs")
            }
            if let note = answering.note { warning(note) }
            switch answering.phase {
            case .loading, .sent: EmptyView()
            case .over: Button("Done", action: close).buttonStyle(AgentChatButtonStyle(role: .secondary, height: 44))
            case .signing: ProgressView("Waiting for you to confirm…")
            case .sending: ProgressView("Sending…")
            case .unreadable: refuse
            case .shown:
                if let why = answering.keyless {
                    warning(why)
                } else {
                    if !answering.sawEnd {
                        Text("There is more below. Scroll to the end to allow this.")
                            .font(.footnote).foregroundStyle(AgentChatTheme.textSecondary)
                    }
                    ForEach(answering.question?.offers ?? [], id: \.self) { offer in
                        Button(offer == .once ? "Allow Once" : "Allow for Up to 12 Hours") { Task { await answering.allow(offer) } }
                            .buttonStyle(AgentChatButtonStyle(role: offer == .once ? .primary : .secondary, height: 44))
                            .disabled(!answering.mayAllow || !isSettled)
                            .accessibilityIdentifier("signed-question-\(offer.rawValue)")
                    }
                }
                refuse
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var refuse: some View {
        if chat.canAct {
            Button("Don’t Allow") {
                chat.respond(to: request, decision: ConversationDecision(optionId: "no"))
                close()
            }
            .buttonStyle(AgentChatButtonStyle(role: .deny, height: 44))
            .accessibilityIdentifier("signed-question-no")
        }
    }

    private func warning(_ text: String) -> some View {
        Text(verbatim: text).font(.footnote).foregroundStyle(AgentChatTheme.warningText)
            .fixedSize(horizontal: false, vertical: true)
    }
}
#endif

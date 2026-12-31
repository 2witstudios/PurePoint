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

/// Whether the person has had the title of a question in view, its first line and its last. The title says who may do
/// what, and a long name in it can say at its very end whose it is. The two needn't be in view together, so a title
/// higher than the chat can be read too. The details below it may be jumped over.
nonisolated struct AgentChatTitleSight: Equatable {
    nonisolated struct Ends: OptionSet, Hashable {
        let rawValue: Int
        static let first = Ends(rawValue: 1)
        static let last = Ends(rawValue: 2)
        static let both: Ends = [.first, .last]
    }

    /// Nil until it is known.
    var inView: Ends?
    private var question: [String]?
    private var seen: Ends = []

    init(inView: Ends? = nil) { self.inView = inView }

    func wasSeen(of question: [String]) -> Bool { ends(of: question) == .both }

    /// Whether the person has to scroll for it.
    func isMissing(of question: [String]) -> Bool {
        inView.map { !ends(of: question).union($0).contains(.both) } ?? false
    }

    mutating func saw(_ end: Ends, of question: [String]) {
        seen = ends(of: question).union(end)
        self.question = question
    }

    /// With another word it is another question, and nothing of it was seen.
    private func ends(of question: [String]) -> Ends { self.question == question ? seen : [] }

    /// `visible`: what the scroll view shows, from the top of a title of this `height`. A whole line counts, and not its
    /// edge. Where no scroll view tells it, nothing is in view.
    static func ends(height: CGFloat, visible: CGRect?) -> Ends {
        guard let visible else { return [] }
        let line = min(height, self.line)
        var ends: Ends = []
        if visible.minY <= 0.5, visible.maxY >= line - 0.5 { ends.insert(.first) }
        if visible.minY <= height - line + 0.5, visible.maxY >= height - 0.5 { ends.insert(.last) }
        return ends
    }

    /// One line of `AgentChatTheme.titleFont`, which has one size.
    static let line: CGFloat = 18
    static let settling: Duration = .milliseconds(500)
    static let hint = "The question begins further up. Scroll up and read it before you allow it."
}

/// The title of a card, whole. Of a `question` that only the person can answer, it notes when each of its ends has been in
/// view for a moment, with nothing over the chat, in the window that is in front.
struct AgentChatCardTitle: View {
    let title: String
    /// All that the question says.
    var question: [String]? = nil
    @Binding var sight: AgentChatTitleSight
    @AccessibilityFocusState private var isRead: Bool
    /// The chat stays in place behind Settings and the Library, and a title there has not been seen.
    @Environment(\.agentChatIsCovered) private var isCovered
    #if os(macOS)
    @Environment(\.controlActiveState) private var window
    private var isInFront: Bool { window != .inactive }
    #else
    @Environment(\.scenePhase) private var scenePhase
    @State private var isWindowInFront = false
    private var isInFront: Bool { scenePhase == .active && isWindowInFront }
    #endif

    private struct Look: Equatable {
        let question: [String]?
        let isInView: Bool
    }

    var body: some View {
        HStack(spacing: 10) {
            AgentChatCardLogo(size: 22)
            Text(title).font(AgentChatTheme.titleFont).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
                .accessibilityFocused($isRead)
                .onGeometryChange(for: AgentChatTitleSight.Ends.self) {
                    AgentChatTitleSight.ends(height: $0.size.height, visible: $0.bounds(of: .scrollView))
                } action: { sight.inView = $0 }
        }
        #if !os(macOS)
        .background { AgentChatWindowWatch(isInFront: $isWindowInFront) }
        #endif
        .task(id: look(at: .first)) { await note(.first) }
        .task(id: look(at: .last)) { await note(.last) }
    }

    private func look(at end: AgentChatTitleSight.Ends) -> Look {
        Look(question: question, isInView: isInFront && !isCovered && (isRead || sight.inView?.contains(end) == true))
    }

    private func note(_ end: AgentChatTitleSight.Ends) async {
        guard let question, look(at: end).isInView, (try? await Task.sleep(for: AgentChatTitleSight.settling)) != nil
        else { return }
        sight.saw(end, of: question)
    }
}

#if !os(macOS)
/// Tells whether the view's window is the one in front. An iPad shows several of the app's windows, and `scenePhase` is
/// `.active` also in one that is behind another.
private struct AgentChatWindowWatch: UIViewRepresentable {
    @Binding var isInFront: Bool

    func makeUIView(context: Context) -> Watch {
        let view = Watch()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: Watch, context: Context) { view.tell = { isInFront = $0 } }

    final class Watch: UIView {
        var tell: ((Bool) -> Void)?
        private weak var watched: UIWindow?
        private var registration: (any UITraitChangeRegistration)?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if let registration { watched?.unregisterForTraitChanges(registration) }
            watched = window
            registration = window?.registerForTraitChanges([UITraitActiveAppearance.self]) { [weak self] (_: UIWindow, _) in
                self?.look()
            }
            look()
        }

        /// Not at once: SwiftUI may be in the middle of an update.
        private func look() {
            Task { [weak self] in
                guard let self else { return }
                tell?(window.map { $0.traitCollection.activeAppearance != .inactive } ?? false)
            }
        }
    }
}
#endif

/// One approval, question or plan card for a pending request.
struct AgentChatRequestCard: View {
    let request: ConversationRequest
    var items: [ConversationItem] = []
    var isAnswering = false
    /// False on a device that may only read: decision controls are hidden.
    var canAct = true
    /// Asks for the question that this one stands in for, by its ID.
    var fetchPlan: ((String) async -> AgentChatPlanQuestion?)? = nil
    /// Whom the person can confirm beside a question of this computer's chat.
    var confirming: AgentChatConfirming? = nil
    /// The table transcript can't tell a card whether it is in view, so nothing waits for that there.
    var isInTable = false
    /// Shows the question whose yes this device signs; nil where the app can't.
    var onReadSigned: (() -> Void)? = nil
    let onDecide: (ConversationDecision) -> Void

    @Environment(\.agentChatComputer) private var computer
    @State private var showsAllLines = false
    @State private var isSettled = false
    @State private var sight = AgentChatTitleSight()
    /// The sign-in page was opened: the card waits for the browser.
    @State private var openedSignIn = false
    @Environment(\.openURL) private var openURL

    private var model: AgentChatApproval { AgentChatApproval(request: request, items: items) }
    private var enabled: Bool { mayRefuse && !isAnswering }
    /// Why this app's answer wouldn't count.
    private var unproven: String? { canAct && request.isPersonOnly ? AgentChatAppProof.shared.failure : nil }
    /// What the person has to do before this device's answer counts there.
    /// A signed yes counts from any that is connected to the tool.
    private var confirmFirst: String? {
        canAct && request.isPersonOnly && !request.needsSignature ? computer?.confirmFirst : nil
    }
    private var mayAnswer: Bool { mayRefuse && confirmFirst == nil }
    /// A no counts from a device that isn't confirmed too.
    private var mayRefuse: Bool { canAct && unproven == nil }

    static let previewLines = 12

    var body: some View {
        if request.isPersonOnly {
            whole
                .allowsHitTesting(isSettled)
                .task(id: shown) {
                    // Whoever clicks right after something moved meant what was there before.
                    isSettled = false
                    try? await Task.sleep(for: .milliseconds(500))
                    if !Task.isCancelled { isSettled = true }
                }
        } else {
            whole
        }
    }

    @ViewBuilder private var whole: some View {
        if request.bringsPlan {
            AgentChatPlanQuestionCard(
                request: request, enabled: enabled, canAct: mayRefuse, unproven: unproven, confirmFirst: confirmFirst,
                confirming: confirming, isInTable: isInTable, fetch: fetchPlan, onDecide: onDecide)
        } else {
            card
        }
    }

    /// What decides where the buttons are, for a question that only the person can answer.
    private var shown: [String] {
        question + [isTitleMissing ? "missing" : ""] + (confirming?.offers.map(\.id) ?? [])
    }

    /// All that such a question says.
    private var question: [String] {
        let model = self.model
        return [request.id, model.title, model.reason ?? "", request.detail] + model.buttons.map(\.label)
    }

    /// Whether it could be allowed here if its title had been in view.
    private var isTitleMissing: Bool {
        request.isPersonOnly && !request.needsSignature && mayAnswer && !isInTable && sight.isMissing(of: question)
    }
    private var wasSeen: Bool { !request.isPersonOnly || isInTable || sight.wasSeen(of: question) }

    @ViewBuilder private var card: some View {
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
                if mayAnswer { buttonRow(model.buttons) }
            case .edit(let path, let added, let removed, let lines):
                editBody(title: model.title, reason: model.reason, path: path, added: added, removed: removed, lines: lines, buttons: model.buttons)
            case .questions(let questions):
                AgentChatQuestionCard(questions: questions, isAnswering: isAnswering, canAct: mayAnswer, onDecide: onDecide)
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
                if mayAnswer { buttonRow(model.buttons, denyAtEnd: false) }
            case .other(let detail):
                heading(model)
                if !detail.isEmpty {
                    Text(detail)
                        .font(AgentChatControlsStyle.monoSmallFont).foregroundStyle(AgentChatControlsStyle.codeText)
                        // What the person agrees to is never cut.
                        .textSelection(.enabled).lineLimit(request.isPersonOnly ? nil : 12)
                        .padding(.horizontal, 14).padding(.vertical, 12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                }
                if request.needsSignature, let onReadSigned {
                    Button("Read the Question", action: onReadSigned)
                        .buttonStyle(AgentChatButtonStyle(role: .primary)).disabled(isAnswering)
                        .accessibilityIdentifier("chat-read-signed")
                }
                if isTitleMissing {
                    Text(AgentChatTitleSight.hint).font(.system(size: 13)).foregroundStyle(AgentChatTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if mayRefuse {
                    buttonRow(confirmFirst == nil ? model.buttons : AgentChatApproval.refusing(model.buttons))
                }
            case .mcpForm(let mcp, let fields):
                AgentChatQuestionCard(questions: fields, mcp: mcp, isAnswering: isAnswering, canAct: mayAnswer, onDecide: onDecide)
            case .signIn(let mcp, let url):
                mcpTitle(mcp)
                signInBody(url: url)
                if mayAnswer { signInButtons(model.buttons, url: url) }
            }
            if let unproven { AgentChatUnprovenNotice(failure: unproven) }
            if let confirmFirst { AgentChatConfirmFirst(says: confirmFirst) }
            if request.isPersonOnly, let confirming { AgentChatConfirmOffers(confirming: confirming) }
        }
        .padding(drawsOwnPadding(model) ? 0 : 16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .outline(AgentChatControlsStyle.cardBorder, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(model.title)
    }

    private func drawsOwnPadding(_ model: AgentChatApproval) -> Bool {
        switch model.body {
        case .edit, .questions, .mcpForm: return true
        case .command, .plan, .other, .signIn: return false
        }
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
        AgentChatCardTitle(title: title, question: request.isPersonOnly ? question : nil, sight: $sight)
    }

    @ViewBuilder
    private func buttonRow(_ buttons: [AgentChatApproval.Button], denyAtEnd: Bool = true) -> some View {
        let actions = buttons.filter { $0.role != .deny }
        let denies = buttons.filter { $0.role == .deny }
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                ForEach(actions) { button($0) }
                if denyAtEnd { Spacer(minLength: 0) }
                ForEach(denies) { button($0) }
            }
            VStack(alignment: .leading, spacing: 8) {
                ForEach(actions) { button($0) }
                ForEach(denies) { button($0) }
            }
        }
    }

    private func button(_ button: AgentChatApproval.Button) -> some View {
        Button(button.label) { onDecide(ConversationDecision(optionId: button.optionId)) }
            .buttonStyle(AgentChatButtonStyle(role: request.kind == "plan" && button.role == .deny ? .secondary : button.role))
            .disabled(!enabled || button.role != .deny && !wasSeen)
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
}

/// The agent's questions, one per page (question-card-paginated, direction A): the question's
/// short header with "n of m" and a bar per question, the question and its options as plain
/// numbered rows, and Skip, Back and Next or Answer. A single-choice pick moves on by itself;
/// 1–9 picks, Return goes on and Escape goes back. On a device that may only read, the bars
/// page through the questions and there are no controls. An MCP server's form pages through its
/// fields the same way under the server's header, with Decline, Cancel and Send. A secret
/// question (a password or key) masks what is typed.
struct AgentChatQuestionCard: View {
    let questions: [ConversationQuestion]
    /// An MCP server's form: its title, server and message, and Decline / Cancel / Send.
    var mcp: AgentChatMcpQuestion? = nil
    var isAnswering = false
    var canAct = true
    let onDecide: (ConversationDecision) -> Void

    @State private var pager: AgentChatQuestionPager
    @State private var picked: [String: Set<String>] = [:]
    @State private var typed: [String: String] = [:]
    @State private var hovered: String?
    @State private var advance: Task<Void, Never>?
    @FocusState private var focused: Bool
    @FocusState private var typing: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(
        questions: [ConversationQuestion], mcp: AgentChatMcpQuestion? = nil, isAnswering: Bool = false,
        canAct: Bool = true, onDecide: @escaping (ConversationDecision) -> Void
    ) {
        self.questions = questions
        self.mcp = mcp
        self.isAnswering = isAnswering
        self.canAct = canAct
        self.onDecide = onDecide
        _pager = State(initialValue: AgentChatQuestionPager(count: questions.count))
    }

    private var page: Int { pager.page }

    private var enabled: Bool { canAct && !isAnswering }
    private var question: ConversationQuestion? { questions.indices.contains(page) ? questions[page] : nil }
    private var isLast: Bool { page >= questions.count - 1 }
    private var answers: [String: [String]]? { AgentChatApproval.answers(for: questions, picked: picked, typed: typed) }

    private func answer(_ question: ConversationQuestion) -> [String] {
        AgentChatApproval.answer(for: question, picked: picked[question.id, default: []], typed: typed[question.id, default: ""])
    }

    private var canGoOn: Bool {
        guard enabled, let question else { return false }
        return isLast ? answers != nil : !answer(question).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
                .padding(.horizontal, 16).padding(.top, 14)
            if let question {
                pageBody(question)
                    .id(page)
                    .transition(pageTransition)
                    .padding(.horizontal, 16).padding(.top, 10).padding(.bottom, canAct ? 6 : 14)
            }
            if canAct {
                footer
                    .padding(.horizontal, 16).padding(.top, 10).padding(.bottom, 14)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .focusable(canAct)
        .focused($focused)
        .focusEffectDisabled()
        .onKeyPress(phases: .down) { press in
            // "Something else…" keeps its own keys; Return there goes on through onSubmit.
            guard !typing else { return .ignored }
            let key: AgentChatQuestionKey
            switch press.key {
            case .return: key = .enter
            case .escape: key = .escape
            default:
                guard let character = press.characters.first else { return .ignored }
                key = .character(character)
            }
            guard
                let action = AgentChatApproval.keyAction(
                    key, modified: !press.modifiers.subtracting([.shift, .capsLock, .numericPad]).isEmpty,
                    typing: typing, enabled: enabled, canGoOn: canGoOn, page: page,
                    optionCount: question?.options.count ?? 0)
            else { return .ignored }
            switch action {
            case .pick(let index):
                if let question { pick(question.options[index], in: question) }
            case .goOn: goOn()
            case .back: go(to: page - 1)
            }
            return .handled
        }
        .onChange(of: typing) { _, isTyping in if isTyping { stopAdvance() } }
        .onDisappear { advance?.cancel() }
    }

    // MARK: Header

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 10) {
                AgentChatCardLogo(size: 20)
                if let mcp {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(mcp.title).font(AgentChatTheme.titleFont).textSelection(.enabled)
                            .accessibilityAddTraits(.isHeader)
                        Text(mcp.server).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                    }
                } else if let question {
                    Text(question.header.isEmpty ? "Question" : question.header)
                        .font(.system(size: 12.5, weight: .medium)).foregroundStyle(AgentChatTheme.textSecondary)
                        .lineLimit(1)
                        .accessibilityAddTraits(.isHeader)
                }
                Spacer(minLength: 0)
                if let counter = AgentChatApproval.counter(page: page, count: questions.count) {
                    Text(counter)
                        .font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary).monospacedDigit()
                    progressBars
                }
            }
            .frame(minHeight: 22)
            if let message = mcp?.message {
                Text(message).font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textSecondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    /// A form field's label, else the agent's question.
    private func label(_ question: ConversationQuestion) -> String {
        mcp == nil ? question.question : AgentChatMcpQuestion.fieldLabel(question)
    }

    private var progressBars: some View {
        let steps = AgentChatApproval.steps(for: questions, page: page, picked: picked, typed: typed)
        return HStack(spacing: 4) {
            ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                let bar = Capsule().fill(color(for: step)).frame(width: 18, height: 3)
                if canAct {
                    bar
                } else {
                    Button { go(to: index) } label: {
                        bar.padding(.vertical, 8).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Question \(index + 1)")
                    .accessibilityAddTraits(index == page ? .isSelected : [])
                }
            }
        }
        .accessibilityHidden(canAct)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: steps)
    }

    private func color(for step: AgentChatApproval.Step) -> Color {
        switch step {
        case .current: return AgentChatTheme.accent
        case .answered: return AgentChatControlsStyle.lightAccent.opacity(0.55)
        case .open: return AgentChatControlsStyle.track
        }
    }

    // MARK: Page

    private var pageTransition: AnyTransition {
        guard !reduceMotion else { return .identity }
        return .asymmetric(
            insertion: .offset(x: pager.forward ? 14 : -14).combined(with: .opacity), removal: .identity)
    }

    private func pageBody(_ question: ConversationQuestion) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(label(question))
                .font(.system(size: 15.5, weight: .semibold)).lineSpacing(2)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 4)
            if question.multiSelect {
                Text("Pick any that apply.")
                    .font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary)
                    .padding(.bottom, 6)
            }
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(question.options.enumerated()), id: \.offset) { index, option in
                    optionRow(option, index: index, in: question)
                }
                if canAct, question.allowCustom || question.options.isEmpty {
                    somethingElse(question)
                }
            }
            .padding(.horizontal, -8)
            .padding(.top, 6)
        }
    }

    private func optionRow(_ option: ConversationQuestionOption, index: Int, in question: ConversationQuestion) -> some View {
        let isPicked = picked[question.id, default: []].contains(option.label)
        let rowId = "\(question.id)\u{1F}\(option.label)"
        let content = HStack(alignment: .top, spacing: 12) {
            numberKey(index: index, isPicked: isPicked, multiSelect: question.multiSelect)
            VStack(alignment: .leading, spacing: 1) {
                Text(option.label).font(.system(size: 14))
                if !option.description.isEmpty {
                    Text(option.description).font(.system(size: 12.5)).foregroundStyle(AgentChatTheme.textTertiary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 8).padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            rowBackground(picked: isPicked, hovered: enabled && hovered == rowId),
            in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        return Group {
            if canAct {
                Button {
                    // The second click of a double-click lands on the next page: not a pick.
                    if pager.acceptsTap(at: Self.now) { pick(option, in: question) }
                } label: { content }
                    .buttonStyle(.plain)
                    .disabled(!enabled)
                    .onHover { hovered = $0 ? rowId : (hovered == rowId ? nil : hovered) }
                    .accessibilityAddTraits(isPicked ? .isSelected : [])
            } else {
                content.accessibilityElement(children: .combine)
            }
        }
    }

    private func rowBackground(picked: Bool, hovered: Bool) -> Color {
        if picked { return AgentChatTheme.accent.opacity(0.08) }
        return hovered ? AgentChatControlsStyle.menuHighlight.opacity(0.6) : .clear
    }

    /// The row's 1–9 shortcut in place of a radio or checkbox: filled accent once picked, with a
    /// check on a multi-select row.
    private func numberKey(index: Int, isPicked: Bool, multiSelect: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: multiSelect ? 5 : 6)
        return ZStack {
            if isPicked {
                shape.fill(AgentChatTheme.accent)
            } else {
                shape.strokeBorder(AgentChatControlsStyle.track)
            }
            if isPicked, multiSelect {
                Image(systemName: "checkmark").font(.system(size: 10, weight: .bold))
            } else if let label = AgentChatApproval.keyLabel(index) {
                Text(label).font(.system(size: 11.5, weight: .medium)).monospacedDigit()
            }
        }
        .foregroundStyle(isPicked ? AgentChatControlsStyle.onAccent : AgentChatTheme.textTertiary)
        .frame(width: 20, height: 20)
        .padding(.top, 1)
        .accessibilityHidden(true)
    }

    /// "Something else…" as the list's last row: typed text replaces a single choice and joins
    /// multiple ones (`AgentChatApproval.answer`). A form field or secret with no options is
    /// labelled by its own question, and a secret is masked.
    private func somethingElse(_ question: ConversationQuestion) -> some View {
        let field = AgentChatApproval.TypedAnswer(
            question, label: mcp != nil || question.secret ? label(question) : nil)
        let text = Binding(get: { typed[question.id, default: ""] }, set: {
            stopAdvance()
            typed[question.id] = $0
            if !question.multiSelect, !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                picked[question.id] = []
            }
        })
        let filled = !text.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return HStack(spacing: 12) {
            Image(systemName: field.masked ? "key" : "pencil")
                .font(.system(size: 11, weight: .medium)).foregroundStyle(AgentChatTheme.textTertiary)
                .frame(width: 20, height: 20)
                .outline(AgentChatControlsStyle.track, in: RoundedRectangle(cornerRadius: 6))
                .accessibilityHidden(true)
            Group {
                if field.masked {
                    SecureField(field.placeholder, text: text)
                } else {
                    TextField(field.placeholder, text: text)
                }
            }
            .textFieldStyle(.plain)
            .font(.system(size: 14))
            .frame(minHeight: 26)
            .focused($typing)
            .onSubmit { if canGoOn { goOn() } }
            .disabled(!enabled)
            .accessibilityLabel(field.accessibilityLabel)
        }
        .padding(.horizontal, 8).padding(.vertical, 7)
        .background(
            rowBackground(picked: filled, hovered: typing),
            in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
    }

    // MARK: Footer

    private var footer: some View {
        HStack(spacing: 8) {
            if mcp == nil {
                Button("Skip") { onDecide(ConversationDecision()) }
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 32))
                    .disabled(!enabled)
            } else {
                Button("Decline") { onDecide(ConversationDecision(optionId: AgentChatMcpQuestion.declineOptionId)) }
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 32))
                    .disabled(!enabled)
                Button("Cancel") { onDecide(ConversationDecision(optionId: AgentChatMcpQuestion.cancelOptionId)) }
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 32))
                    .disabled(!enabled)
            }
            Spacer(minLength: 0)
            if page > 0 {
                Button("Back") { go(to: page - 1) }
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 32))
                    .disabled(!enabled)
            }
            Button(isLast ? (mcp == nil ? "Answer" : "Send") : "Next") { goOn() }
                .buttonStyle(AgentChatButtonStyle(role: .primary, height: 32))
                .disabled(!canGoOn)
        }
    }

    // MARK: Actions

    private static var now: TimeInterval { ProcessInfo.processInfo.systemUptime }

    private func pick(_ option: ConversationQuestionOption, in question: ConversationQuestion) {
        picked[question.id] = AgentChatApproval.toggle(option.label, in: question, current: picked[question.id, default: []])
        if !question.multiSelect { typed[question.id] = "" }
        typing = false
        focused = true
        advance?.cancel()
        pager.picked(question)
        guard pager.pending != nil else { return }
        advance = Task { @MainActor in
            try? await Task.sleep(for: AgentChatQuestionPager.advanceDelay)
            guard !Task.isCancelled else { return }
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.22)) { _ = pager.advance(at: Self.now) }
        }
    }

    /// The person carried on (Back, or "Something else…"): stay where they are.
    private func stopAdvance() {
        advance?.cancel()
        advance = nil
        if pager.pending != nil { pager.cancelAdvance() }
    }

    /// Next, or Answer on the last page.
    private func goOn() {
        guard canGoOn else { return }
        if isLast {
            if let answers { onDecide(ConversationDecision(answers: answers)) }
        } else {
            go(to: page + 1)
        }
    }

    private func go(to target: Int) {
        stopAdvance()
        guard questions.indices.contains(target), target != page else { return }
        typing = false
        focused = canAct
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.22)) { pager.go(to: target) }
    }
}

/// Why the card has no buttons: this app's answer wouldn't count.
private struct AgentChatUnprovenNotice: View {
    let failure: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(AgentChatAppProof.told(failure))
                .font(.system(size: 13)).foregroundStyle(AgentChatTheme.warningText)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
            Button("Try again") { Task { await AgentChatAppProof.shared.tryAgain() } }
                .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 32))
                .disabled(AgentChatAppProof.shared.isChecking)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("app-proof-failure")
    }
}

/// Why the card has no buttons on this device: the person hasn't confirmed it on that computer.
private struct AgentChatConfirmFirst: View {
    let says: String

    var body: some View {
        Text(verbatim: says)
            .font(.system(size: 13)).foregroundStyle(AgentChatTheme.warningText)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .textSelection(.enabled)
            .accessibilityIdentifier("chat-confirm-first")
    }
}

/// Which phones and machines the person can confirm right here, to answer from them.
private struct AgentChatConfirmOffers: View {
    let confirming: AgentChatConfirming

    var body: some View {
        ForEach(confirming.offers) { offer in
            VStack(alignment: .leading, spacing: 6) {
                Rectangle().fill(AgentChatControlsStyle.cardBorder).frame(height: 1).accessibilityHidden(true)
                Text(verbatim: AgentChatConfirming.says(offer)).font(.system(size: 13))
                Text(verbatim: "\(offer.kind) · \(offer.id)")
                    .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary).textSelection(.enabled)
                ForEach(offer.notes, id: \.self) {
                    Text(verbatim: $0).font(.system(size: 13)).foregroundStyle(AgentChatTheme.warningText)
                }
                Text(verbatim: offer.means).font(.system(size: 13))
                HStack(spacing: 8) {
                    Button("It's Mine") { Task { await confirming.confirm(offer) } }
                        .accessibilityLabel("It’s mine: \(Roles.plainText(offer.name))")
                    Button("Not Mine") { Task { await confirming.notMine(offer) } }
                        .accessibilityLabel("Not mine: \(Roles.plainText(offer.name))")
                }
                .buttonStyle(AgentChatButtonStyle(role: .secondary, height: 32))
                .disabled(confirming.isWorking)
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("chat-confirm-\(offer.id)")
        }
        if !confirming.offers.isEmpty, let failure = confirming.failure {
            Text(verbatim: failure).font(.system(size: 13)).foregroundStyle(AgentChatTheme.warningText)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

private extension View {
    /// Keys move the plan's list where the system lets an app move one: from iOS 18 on. Before, it
    /// is moved by touch, or by VoiceOver.
    @ViewBuilder
    func scrolledByKeys(offset: Binding<CGFloat>, height: CGFloat) -> some View {
        if #available(iOS 18.0, macOS 15.0, *) {
            modifier(AgentChatPlanKeys(offset: offset, height: height))
        } else {
            self
        }
    }
}

@available(iOS 18.0, macOS 15.0, *)
private struct AgentChatPlanKeys: ViewModifier {
    /// Read only when a key is pressed, so that scrolling doesn't redraw the card.
    @Binding var offset: CGFloat
    let height: CGFloat
    @State private var position = ScrollPosition(edge: .top)

    func body(content: Content) -> some View {
        content
            .scrollPosition($position)
            .focusable()
            .onKeyPress(phases: [.down, .repeat]) { press in
                guard let step = AgentChatPlanQuestion.scroll(by: press.key, height: height) else { return .ignored }
                switch step {
                case .edge(let edge): position.scrollTo(edge: edge)
                case .by(let distance): position.scrollTo(y: max(0, offset + distance))
                }
                return .handled
            }
    }
}

/// PurePoint's own question with a whole plan: the lines as a numbered list in plain text, and
/// "Allow once" only once the last of them has been in view, or VoiceOver has reached it. The
/// ways to say no work at once. A line with a longer text behind it can be unfolded, which the yes
/// doesn't wait for.
struct AgentChatPlanQuestionCard: View {
    let request: ConversationRequest
    let enabled: Bool
    let canAct: Bool
    let unproven: String?
    let confirmFirst: String?
    let confirming: AgentChatConfirming?
    let isInTable: Bool
    let fetch: ((String) async -> AgentChatPlanQuestion?)?
    let onDecide: (ConversationDecision) -> Void

    @State private var asked: AgentChatPlanQuestion?
    @State private var failed = false
    @State private var attempt = 0
    @State private var listHeight: CGFloat = 0
    /// How far down the list is, for the keys that move it.
    @State private var offset: CGFloat = 0
    @State private var sawEnd = false
    @State private var sight = AgentChatTitleSight()
    /// The lines whose whole text is shown.
    @State private var unfolded: Set<Int> = []
    @AccessibilityFocusState private var onLastLine: Bool

    private static let space = "plan"

    /// All that it says, once it is here.
    private var question: [String]? {
        asked.map { [$0.request.id, $0.request.title, $0.request.detail] + $0.plan }
    }
    private var sawAll: Bool { sawEnd && question.map { isInTable || sight.wasSeen(of: $0) } == true }

    var body: some View {
        // Until it is here, only the ways to say no: the request's own words are for apps that
        // can't show a plan.
        let model = AgentChatApproval(request: asked?.request ?? request)
        VStack(alignment: .leading, spacing: 12) {
            AgentChatCardTitle(title: model.title, question: question, sight: $sight)
            if let asked {
                Text(asked.request.detail)
                    .font(AgentChatControlsStyle.monoSmallFont).foregroundStyle(AgentChatControlsStyle.codeText)
                    .textSelection(.enabled)
                Text(asked.heading)
                    .font(.system(size: 13, weight: .semibold)).foregroundStyle(AgentChatTheme.textSecondary)
                    .accessibilityAddTraits(.isHeader)
                list(asked)
                if canAct, confirmFirst == nil, !sawEnd {
                    hint("There is more below. Scroll to the end to allow this.")
                } else if canAct, confirmFirst == nil, !isInTable, let question, sight.isMissing(of: question) {
                    hint(AgentChatTitleSight.hint)
                }
            } else if failed {
                hint("The question couldn't be loaded.")
            } else {
                hint("Loading…")
            }
            if canAct { buttons(confirmFirst == nil ? model.buttons : AgentChatApproval.refusing(model.buttons)) }
            if let unproven { AgentChatUnprovenNotice(failure: unproven) }
            if let confirmFirst { AgentChatConfirmFirst(says: confirmFirst) }
            if let confirming { AgentChatConfirmOffers(confirming: confirming) }
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .outline(AgentChatControlsStyle.cardBorder, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(model.title)
        .task(id: attempt) {
            guard asked == nil else { return }
            failed = false
            let got = await fetch?(request.id)
            guard !Task.isCancelled else { return }
            asked = got
            failed = got == nil
        }
    }

    private func hint(_ text: String) -> some View {
        Text(text).font(.system(size: 13)).foregroundStyle(AgentChatTheme.textSecondary)
    }

    private func list(_ asked: AgentChatPlanQuestion) -> some View {
        ScrollView(.vertical) {
            // Not lazy: its whole height says where the end is.
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(asked.plan.enumerated()), id: \.offset) { index, line in
                    row(index + 1, of: asked.plan.count, line, whole: asked.whole(index + 1))
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .named(Self.space)) } action: { frame in
                listHeight = AgentChatPlanQuestion.listHeight(content: frame.height)
                offset = -frame.minY
                if AgentChatPlanQuestion.showsEnd(of: frame) { sawEnd = true }
            }
        }
        .coordinateSpace(name: Self.space)
        .frame(height: listHeight)
        .scrolledByKeys(offset: $offset, height: listHeight)
        .background(AgentChatControlsStyle.code, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        .onChange(of: onLastLine) { _, reached in if reached { sawEnd = true } }
    }

    private func row(_ number: Int, of count: Int, _ line: String, whole: String?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            let told = numbered("\(number).", of: count) {
                Text(verbatim: line).foregroundStyle(AgentChatControlsStyle.codeText).textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
            if number == count { told.accessibilityFocused($onLastLine) } else { told }
            if let whole {
                numbered("", of: count) { unfolding(number, whole) }
            }
        }
        .font(.system(size: 13.5))
    }

    /// Every number takes the room of the widest, so that all lines begin at the same place.
    private func numbered(_ number: String, of count: Int, @ViewBuilder _ content: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text("\(count).").hidden()
                .overlay(alignment: .trailing) { Text(number).foregroundStyle(AgentChatTheme.textSecondary) }
                .monospacedDigit()
            content()
        }
    }

    /// The whole text of the line `number`, in a frame of its own: it is somebody's text, not
    /// what will be done.
    private func unfolding(_ number: Int, _ whole: String) -> some View {
        let isShown = unfolded.contains(number)
        let label = isShown ? "Hide the whole text" : "Show the whole text"
        return VStack(alignment: .leading, spacing: 6) {
            Button {
                if isShown { unfolded.remove(number) } else { unfolded.insert(number) }
            } label: {
                Text(label).font(.system(size: 13, weight: .medium)).foregroundStyle(AgentChatTheme.accentText)
                    .padding(.vertical, 2).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(label) of line \(number)")
            if isShown {
                Text(verbatim: whole).foregroundStyle(AgentChatControlsStyle.codeText).textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 12).padding(.vertical, 10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(AgentChatTheme.surface)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .outline(AgentChatControlsStyle.cardBorder, in: RoundedRectangle(cornerRadius: 8))
            }
        }
    }

    private func buttons(_ buttons: [AgentChatApproval.Button]) -> some View {
        HStack(spacing: 8) {
            if failed { Button("Try again") { attempt += 1 }.buttonStyle(AgentChatButtonStyle(role: .secondary)) }
            ForEach(buttons.filter { $0.role != .deny }) { button($0).disabled(!enabled || !sawAll) }
            Spacer(minLength: 0)
            ForEach(buttons.filter { $0.role == .deny }) { button($0).disabled(!enabled) }
        }
    }

    private func button(_ button: AgentChatApproval.Button) -> some View {
        Button(button.label) { onDecide(ConversationDecision(optionId: button.optionId)) }
            .buttonStyle(AgentChatButtonStyle(role: button.role))
    }
}

/// The pending requests, stacked in arrival order at the end of the transcript (REQ-CHATUI-028:
/// a request leaves the list when it is answered, cancelled or expires).
struct AgentChatRequestList: View {
    let snapshot: ConversationSnapshot?
    var answering: Set<String> = []
    var canAct = true
    var fetchPlan: ((String) async -> AgentChatPlanQuestion?)? = nil
    var confirming: AgentChatConfirming? = nil
    var onReadSigned: ((ConversationRequest) -> Void)? = nil
    let onDecide: (ConversationRequest, ConversationDecision) -> Void

    var body: some View {
        if let snapshot {
            ForEach(snapshot.requests.filter { $0.status == "pending" }) { request in
                AgentChatRequestCard(
                    request: request, items: snapshot.items, isAnswering: answering.contains(request.id), canAct: canAct,
                    fetchPlan: fetchPlan, confirming: confirming, onReadSigned: onReadSigned.map { read in { read(request) } },
                    onDecide: { onDecide(request, $0) })
            }
        }
    }
}

/// The card buttons: the accent primary (grey while disabled), outlined secondary, and plain Deny.
struct AgentChatButtonStyle: ButtonStyle {
    var role: AgentChatApproval.Role
    var height: CGFloat = 36
    var font = AgentChatControlsStyle.buttonFont
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(role == .primary ? font.weight(.semibold) : font)
            .lineLimit(1)
            .foregroundStyle(foreground)
            .padding(.horizontal, role == .primary ? 16 : 14)
            .frame(minHeight: height)
            .background(background(pressed: configuration.isPressed), in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .outline(
                role == .secondary ? AgentChatControlsStyle.outline : .clear,
                in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .opacity(isEnabled || role == .primary ? 1 : 0.5)
    }

    /// A disabled primary turns neutral grey rather than a dimmed accent.
    private var foreground: Color {
        if role == .primary, !isEnabled { return AgentChatTheme.textTertiary }
        switch role {
        case .primary: return AgentChatControlsStyle.onAccent
        case .secondary: return AgentChatControlsStyle.codeText
        case .deny: return AgentChatTheme.textSecondary
        }
    }

    private func background(pressed: Bool) -> Color {
        if role == .primary, !isEnabled { return AgentChatControlsStyle.track }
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

import SwiftUI

// Codex's Review… (docs/design/mockups/cli-parity/cp04, round 2): the target picker, the line a
// running review shows, and the result card with its findings. The rules are in
// `AgentChatReviewModel.swift`.

// MARK: - Picker

/// Review…: four targets, then Start review. Start waits while a turn runs ("After this turn").
struct AgentChatReviewPanel: View {
    let running: Bool
    let loadSource: (() async -> AgentChatReviewSource?)?
    let perform: (ConversationAction) async -> ConversationActionResult?
    let dismiss: () -> Void

    @State private var picker: AgentChatReviewPicker?
    @State private var busy = false
    @FocusState private var focus: Field?

    private enum Field: Hashable { case search, commits, instructions }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            AgentChatPanelTitle(AgentChatReviewPicker.title)
            if let picker {
                form(picker)
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 60)
            }
            HStack(spacing: 8) {
                if let reason = AgentChatReviewPicker.waitReason(running: running) {
                    Text(reason).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textMuted)
                }
                Spacer()
                Button(AgentChatReviewPicker.cancelLabel, action: dismiss)
                    .buttonStyle(AgentChatButtonStyle(role: .deny, height: 30))
                    .keyboardShortcut(.cancelAction)
                Button(AgentChatReviewPicker.startLabel, action: start)
                    .buttonStyle(AgentChatButtonStyle(role: .primary, height: 30))
                    .keyboardShortcut(.defaultAction)
                    .disabled(!(picker?.canStart(running: running) ?? false) || busy)
                    .accessibilityHint(AgentChatReviewPicker.waitReason(running: running) ?? "")
            }
        }
        .padding(14)
        .agentChatPanelWidth(380)
        .background(AgentChatTheme.raised)
        .task {
            guard picker == nil else { return }
            picker = AgentChatReviewPicker(source: await loadSource?() ?? .empty)
        }
    }

    @ViewBuilder
    private func form(_ current: AgentChatReviewPicker) -> some View {
        let binding = Binding(get: { picker ?? current }, set: { picker = $0 })
        Picker(AgentChatReviewPicker.groupLabel, selection: binding.kind) {
            ForEach(current.kinds) { kind in
                Text(kind.title).tag(kind)
            }
        }
        #if os(macOS)
        .pickerStyle(.radioGroup)
        #else
        .pickerStyle(.inline)
        #endif
        .labelsHidden()
        .accessibilityLabel(AgentChatReviewPicker.groupLabel)

        switch current.kind {
        case .uncommitted:
            if let detail = current.uncommittedDetail {
                Text(detail).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
            }
        case .baseBranch:
            Picker(AgentChatReviewPicker.branchLabel, selection: binding.branch) {
                ForEach(current.branchOptions, id: \.self) { branch in
                    Text(current.branchLabel(branch)).tag(branch)
                }
            }
            .accessibilityLabel(AgentChatReviewPicker.branchLabel)
        case .commit:
            commitList(current, binding: binding)
        case .custom:
            TextField(AgentChatReviewPicker.instructionsLabel, text: binding.instructions, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .lineLimit(3...6)
                .focused($focus, equals: .instructions)
                .accessibilityLabel(AgentChatReviewPicker.instructionsLabel)
                .onAppear { focus = .instructions }
        }
    }

    @ViewBuilder
    private func commitList(_ current: AgentChatReviewPicker, binding: Binding<AgentChatReviewPicker>) -> some View {
        TextField(AgentChatReviewPicker.searchLabel, text: binding.commitSearch)
            .textFieldStyle(.roundedBorder)
            .focused($focus, equals: .search)
            .onSubmit(start)
            .accessibilityLabel(AgentChatReviewPicker.searchLabel)
            .accessibilityAddTraits(.isSearchField)
            #if os(macOS)
            .onKeyPress(.downArrow) {
                focus = .commits
                return .handled
            }
            #endif
        let matches = current.matchingCommits
        if matches.isEmpty {
            Text(AgentChatReviewPicker.noCommits)
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textMuted)
        } else {
            List(matches, selection: Binding(
                get: { current.chosenCommit?.sha }, set: { picker?.selectedCommit = $0 })
            ) { commit in
                HStack(spacing: 8) {
                    Text(commit.shortSha).font(AgentChatTheme.monoFont).foregroundStyle(AgentChatTheme.textTertiary)
                    Text(commit.title).lineLimit(1)
                    Spacer(minLength: 0)
                    if let age = commit.age {
                        Text(age).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textMuted)
                    }
                }
                .tag(commit.sha)
                .accessibilityElement(children: .combine)
            }
            .listStyle(.plain)
            .frame(height: 160)
            .focused($focus, equals: .commits)
            .accessibilityLabel(AgentChatReviewPicker.commitsLabel)
            #if os(macOS)
            .onKeyPress(.return) {
                start()
                return .handled
            }
            #endif
        }
    }

    private func start() {
        guard let picker, picker.canStart(running: running), let target = picker.target, !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            guard await perform(.review(target)) != nil else { return }
            dismiss()
        }
    }
}

// MARK: - Transcript

/// "Reviewing changes against 'main'" while the review runs, then "Reviewed …".
struct AgentChatReviewStartLine: View {
    let target: String
    let running: Bool

    var body: some View {
        HStack(spacing: 6) {
            if running {
                ProgressView().controlSize(.mini).frame(width: 9, height: 9)
            } else {
                Image(systemName: "checklist").font(.system(size: 11))
            }
            Text(AgentChatReviewResult.startLine(target, running: running))
        }
        .font(AgentChatTheme.captionFont)
        .foregroundStyle(AgentChatTheme.textMuted)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(AgentChatReviewResult.startLine(target, running: running))
    }
}

/// "Review · 2 findings", the overall explanation and one row per finding. Each row opens in place
/// to its body; its location opens the file. The text Codex wrote is under the disclosure.
struct AgentChatReviewCard: View {
    let item: ConversationItem
    let review: AgentChatReviewResult
    let rawText: String
    var turn: ConversationTurn?
    var onOpenFile: ((String) -> Void)?

    @State private var open: Set<String> = []
    @State private var showsRaw = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                AgentChatCardLogo(size: 22)
                Text(AgentChatReviewResult.title).font(AgentChatTheme.titleFont).accessibilityAddTraits(.isHeader)
                Text("· " + review.countLabel).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textMuted)
            }
            .accessibilityElement(children: .combine)
            if !review.explanation.isEmpty {
                ChatMarkdownView(text: review.explanation).equatable()
            }
            VStack(alignment: .leading, spacing: 0) {
                ForEach(review.findings) { finding in
                    row(finding)
                }
            }
            DisclosureGroup(AgentChatReviewResult.disclosureLabel, isExpanded: $showsRaw) {
                Text(rawText)
                    .font(AgentChatTheme.monoFont)
                    .foregroundStyle(AgentChatTheme.textTertiary)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 6)
            }
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(AgentChatTheme.textMuted)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius16).strokeBorder(AgentChatControlsStyle.cardBorder))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(AgentChatReviewResult.title + ", " + review.countLabel)
        .padding(.vertical, AgentChatTheme.space6)
        .onAppear(perform: announceIfNew)
    }

    @ViewBuilder
    private func row(_ finding: AgentChatReviewFinding) -> some View {
        let isOpen = open.contains(finding.id)
        VStack(alignment: .leading, spacing: 6) {
            Button {
                if isOpen { open.remove(finding.id) } else { open.insert(finding.id) }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(finding.badge)
                        .font(.system(size: 10, weight: .bold).monospacedDigit())
                        .foregroundStyle(color(finding.priority))
                        .padding(.horizontal, 5).padding(.vertical, 1)
                        .background(color(finding.priority).opacity(0.14), in: RoundedRectangle(cornerRadius: 4))
                    Text(finding.title).foregroundStyle(AgentChatTheme.textPrimary).multilineTextAlignment(.leading)
                    Spacer(minLength: 8)
                    Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(AgentChatTheme.textMuted)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(finding.accessibilityLabel)
            .accessibilityValue(isOpen ? "Expanded" : "Collapsed")
            if let onOpenFile {
                Button(finding.location) { onOpenFile(finding.path) }
                    .buttonStyle(.plain)
                    .font(AgentChatTheme.monoFont)
                    .foregroundStyle(AgentChatTheme.accentText)
                    .accessibilityLabel("Open \(finding.location)")
            } else {
                Text(finding.location).font(AgentChatTheme.monoFont).foregroundStyle(AgentChatTheme.textTertiary)
            }
            if isOpen, !finding.body.isEmpty {
                ChatMarkdownView(text: finding.body).equatable()
            }
        }
        .padding(.vertical, 8)
        .overlay(alignment: .top) { Divider().opacity(0.5) }
    }

    /// P0 red, P1 amber, P2 blue, P3 grey.
    private func color(_ priority: Int) -> Color {
        switch priority {
        case 0: return AgentChatTheme.error
        case 1: return AgentChatTheme.warning
        case 2: return .blue
        default: return AgentChatTheme.textMuted
        }
    }

    /// Announce a review that just finished, not one scrolled back into view.
    private func announceIfNew() {
        guard let ended = item.endedAtMs ?? turn?.endedAtMs, item.turnId == nil || item.turnId == turn?.id,
            ConversationSnapshot.nowMs() - ended < 5_000
        else { return }
        AgentChatAnnouncer.post(review.announcement)
    }
}

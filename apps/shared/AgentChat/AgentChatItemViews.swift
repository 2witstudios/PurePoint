import SwiftUI

// The agent chat's request cards (CHAT-3.1), shared by macOS, iPad and iPhone, until CHAT-3.4
// replaces them with the designed approval cards. Transcript items are drawn by
// `AgentChatTranscriptViews.swift` (CHAT-3.2, CHAT-3.3).

// MARK: - Requests

/// An approval or question the agent is waiting on, with the controls to answer it.
struct ConversationRequestCard: View {
    let agentName: String
    let request: ConversationRequest
    let isAnswering: Bool
    let onDecide: (ConversationDecision) -> Void
    @State private var picked: [String: Set<String>] = [:]
    @State private var typed: [String: String] = [:]

    private var accent: Color { AgentChatTheme.accent }

    private var heading: String {
        request.kind == "question" ? "\(agentName) has a question" : "\(agentName) wants to: \(request.title.lowercased())"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(heading).font(AgentChatTheme.titleFont).foregroundStyle(accent)
            if !request.detail.isEmpty {
                Text(request.detail)
                    .font(.system(size: 12.5, design: .monospaced)).textSelection(.enabled)
                    .lineLimit(12)
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(AgentChatTheme.background, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius8))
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
        .background(AgentChatTheme.surface, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius12))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius12).strokeBorder(accent.opacity(0.9)))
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
            Text(question.question).font(AgentChatTheme.bodyFont).textSelection(.enabled)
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
                                Text(option.description).font(AgentChatTheme.captionFont).foregroundStyle(.secondary)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius8))
                    .overlay(
                        RoundedRectangle(cornerRadius: AgentChatTheme.radius8)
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

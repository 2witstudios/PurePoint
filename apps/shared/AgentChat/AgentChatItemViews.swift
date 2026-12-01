import SwiftUI

// The agent chat's transcript items (CHAT-3.1), shared by macOS, iPad and iPhone. They draw
// the conversation model (`Models/Conversation.swift`) with the `AgentChatTheme` tokens;
// CHAT-3.2–3.3 replace them with the designed cards. Request cards are in
// `AgentChatApprovalCards.swift` (CHAT-3.4).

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
                    .font(AgentChatTheme.bodyFont).lineSpacing(3).textSelection(.enabled)
                    .padding(.horizontal, 14).padding(.vertical, 9)
                    .background(
                        AgentChatTheme.raised, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("You: " + text)
        case .assistantMessage(let text):
            if !text.isEmpty {
                ChatMarkdownView(text: text).equatable()
                    .font(AgentChatTheme.bodyFont)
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
                .font(AgentChatTheme.captionFont)
                .foregroundStyle(level == "error" ? AgentChatTheme.error : Color.secondary)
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
                .font(AgentChatTheme.captionFont).foregroundStyle(.secondary).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 4)
        } label: {
            Text(isRunning ? "Thinking…" : "Thought").font(AgentChatTheme.captionFont).foregroundStyle(.secondary)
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
                .font(AgentChatTheme.captionFont)
                .padding(.horizontal, 12).padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(AgentChatTheme.raised)
            content
        }
        .background(AgentChatTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius10).strokeBorder(Color.primary.opacity(0.08)))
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
                Text(verb).fontWeight(.semibold).foregroundStyle(failed ? AgentChatTheme.error : Color.primary)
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
                Text(verb).fontWeight(.semibold).foregroundStyle(status == .failed ? AgentChatTheme.error : Color.primary)
                Text(change.path)
                    .font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.head)
                    .textSelection(.enabled)
                Spacer(minLength: 0)
                Text("+\(added)").foregroundStyle(AgentChatTheme.addText)
                Text("−\(removed)").foregroundStyle(AgentChatTheme.removeText)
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
        if line.hasPrefix("+") { return AgentChatTheme.addText }
        if line.hasPrefix("-") { return AgentChatTheme.removeText }
        return .secondary
    }

    private func lineBackground(_ line: Substring) -> Color {
        if line.hasPrefix("+") { return AgentChatTheme.addBackground }
        if line.hasPrefix("-") { return AgentChatTheme.removeBackground }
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
            Text(verb).foregroundStyle(status == .failed ? AgentChatTheme.error : Color.secondary)
            Text(title.isEmpty ? name : title)
                .font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.middle)
            if status == .failed { Text("failed").foregroundStyle(AgentChatTheme.error) }
        }
        .font(AgentChatTheme.captionFont).foregroundStyle(.secondary)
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
            Text("Plan").font(AgentChatTheme.titleFont).foregroundStyle(.secondary)
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: symbol(entry.status))
                        .foregroundStyle(entry.status == "in_progress" ? AgentChatTheme.accent : Color.secondary)
                    Text(entry.text)
                        .fontWeight(entry.status == "in_progress" ? .semibold : .regular)
                        .foregroundStyle(entry.status == "completed" ? Color.secondary : Color.primary)
                }
                .font(AgentChatTheme.smallFont)
                .accessibilityElement(children: .combine)
                .accessibilityLabel("\(entry.text), \(entry.status.replacingOccurrences(of: "_", with: " "))")
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AgentChatTheme.surface, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
    }

    private func symbol(_ status: String) -> String {
        switch status {
        case "completed": return "checkmark.circle.fill"
        case "in_progress": return "circle.lefthalf.filled"
        default: return "circle"
        }
    }
}

import Foundation

/// Where a chat agent works, for the composer's `@` files, `/` saved prompts and uploads
/// (CHAT-3.6). The pane sets it from the agent's project and worktree.
nonisolated struct AgentChatWorkspace: Sendable {
    /// The agent's working folder: its worktree, else the project root. `@` paths are relative to it.
    let root: String
    /// The project, for its saved prompts.
    let projectRoot: String
    let host: any ProjectHost
    let client: DaemonClient
}

/// The shared chat views drive the conversation through this (CHAT-2.5's requests in
/// `AgentConversation.swift`, the composer's sources below).
extension AgentConversation: AgentConversationControls {}

// The `AgentConversationControls` members that are not CHAT-2.5's conversation requests.
extension AgentConversation {
    /// A Mac or iPad app may always act on its own daemon's agents.
    var canAct: Bool { true }

    /// Uploads one file with `attach_file` and returns where it landed on the agent's machine.
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment {
        guard let client = workspace?.client else { throw AttachmentUpload.UploadError.unexpectedResponse }
        let path = try await AttachmentUpload.upload(data, name: name, via: client)
        return ConversationAttachment(path: path, mime: mime, name: name)
    }

    /// The working folder's files (remote hosts list through their daemon).
    func listFiles() async -> [ConversationFileEntry] {
        guard let workspace else { return [] }
        let entries = await HostIO.value { FileIndex.list(root: workspace.root, host: workspace.host) }
        return entries.map { ConversationFileEntry(relativePath: $0.relativePath) }
    }

    /// The project's saved prompts with their text (`list_templates`, then `get_template` each).
    func listSavedPrompts() async -> [ConversationSavedPrompt] {
        guard let workspace else { return [] }
        let client = workspace.client
        let root = workspace.projectRoot
        guard case .templateList(let templates)? = try? await client.send(.listTemplates(projectRoot: root)) else {
            return []
        }
        var prompts: [ConversationSavedPrompt] = []
        for template in templates {
            guard
                case .templateDetail(_, _, _, let body, _, _, _)? = try? await client.send(
                    .getTemplate(projectRoot: root, name: template.name))
            else { continue }
            prompts.append(
                ConversationSavedPrompt(
                    name: template.name, description: template.description, body: body, file: "\(template.name).md"))
        }
        return prompts
    }
}

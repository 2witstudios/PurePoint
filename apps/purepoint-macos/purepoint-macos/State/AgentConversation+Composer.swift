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
    /// The worktree's recorded base branch, for Review….
    var baseBranch: String? = nil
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

    /// What Review… lists: the recorded base, branches, this branch's commits and the
    /// uncommitted counts, read with git where the agent works.
    func reviewSource() async -> AgentChatReviewSource? {
        guard let workspace else { return nil }
        let client = workspace.client
        let agentId = self.agentId
        // The daemon's list (protocol 20), the same one the iPhone gets; git when it cannot say.
        return await AgentChatCommands.reviewSource(
            nowMs: ConversationSnapshot.nowMs(),
            daemon: {
                guard case .conversationReviewSources(let reply)? = try? await client.send(
                    .conversationReviewSources(agentId: agentId))
                else { return nil }
                return reply
            },
            fallback: { await Self.gitReviewSource(workspace) })
    }

    /// Review…'s targets read from the worktree with git, for a daemon before protocol 20.
    private static func gitReviewSource(_ workspace: AgentChatWorkspace) async -> AgentChatReviewSource? {
        let git = GitService(host: workspace.host)
        let branch = await git.fetchBranchReview(at: workspace.root, baseBranch: workspace.baseBranch, summariesOnly: true)
        let local = await git.fetchLocalReview(at: workspace.root, summariesOnly: true)
        let iso = ISO8601DateFormatter()
        let relative = RelativeDateTimeFormatter()
        let commits = branch.commits.map { commit in
            AgentChatReviewSource.Commit(
                sha: commit.sha, title: commit.subject,
                age: iso.date(from: commit.date).map { relative.localizedString(for: $0, relativeTo: Date()) })
        }
        let files = local.staged + local.unstaged + local.untracked
        let base = workspace.baseBranch ?? (branch.comparisonBase.isEmpty ? nil : branch.comparisonBase)
        return AgentChatReviewSource(
            recordedBase: workspace.baseBranch,
            branches: ([base].compactMap { $0 } + branch.availableBases),
            commits: commits,
            uncommitted: files.isEmpty
                ? nil
                : .init(
                    files: local.uniquePathCount, added: files.reduce(0) { $0 + $1.added },
                    removed: files.reduce(0) { $0 + $1.removed }))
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
                case .templateDetail(_, _, _, let body, _, let variables, _)? = try? await client.send(
                    .getTemplate(projectRoot: root, name: template.name))
            else { continue }
            prompts.append(
                ConversationSavedPrompt(
                    name: template.name, description: template.description, body: body, file: "\(template.name).md",
                    variables: variables))
        }
        return prompts
    }
}

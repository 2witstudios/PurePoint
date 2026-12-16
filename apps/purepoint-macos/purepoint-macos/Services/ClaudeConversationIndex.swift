#if os(macOS)
import Foundation

nonisolated enum ClaudeConversationIndex {

    // MARK: - Public API

    static var defaultBaseURL: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".claude", isDirectory: true)
            .appendingPathComponent("projects", isDirectory: true)
    }

    /// Convenience: loads all sessions (indexed + loose), without snippets.
    static func loadSessions(baseURL: URL = defaultBaseURL, limit: Int? = nil) throws -> [Conversation] {
        var conversations = try loadIndexedSessions(baseURL: baseURL)
        let excludedIds = Set(conversations.map(\.sessionId))
        let loose = try loadLooseSessions(baseURL: baseURL, excluding: excludedIds)
        conversations.append(contentsOf: loose)
        conversations.sort { $0.modifiedAt > $1.modifiedAt }
        if let limit {
            return Array(conversations.prefix(limit))
        }
        return conversations
    }

    /// Phase 1: fast — reads only sessions-index.json files (no JSONL I/O).
    static func loadIndexedSessions(baseURL: URL = defaultBaseURL) throws -> [Conversation] {
        let directories = try projectDirectories(baseURL: baseURL)
        var conversations: [Conversation] = []
        var seenSessionIds = Set<String>()
        var projectRootCache: [String: String?] = [:]

        for directory in directories {
            let indexed = try loadIndexedSessions(in: directory, projectRootCache: &projectRootCache)
            for session in indexed where seenSessionIds.insert(session.sessionId).inserted {
                conversations.append(session)
            }
        }

        return conversations
    }

    /// Phase 2: slower — scans .jsonl files, skipping already-indexed session IDs.
    static func loadLooseSessions(baseURL: URL = defaultBaseURL, excluding excludedIds: Set<String> = []) throws
        -> [Conversation]
    {
        let directories = try projectDirectories(baseURL: baseURL)
        var conversations: [Conversation] = []
        var seenSessionIds = excludedIds
        var projectRootCache: [String: String?] = [:]

        for directory in directories {
            let transcripts = try transcriptFiles(in: directory)
            for transcript in transcripts {
                let sessionId = transcript.deletingPathExtension().lastPathComponent
                guard seenSessionIds.insert(sessionId).inserted else { continue }
                if let session = try loadLooseSession(from: transcript, projectRootCache: &projectRootCache) {
                    conversations.append(session)
                }
            }
        }

        return conversations
    }

    /// Load recent snippets from a transcript file (for lazy background enrichment).
    static func recentSnippets(from transcriptURL: URL, limit: Int = 3) -> [String] {
        guard let tail = try? readSuffix(from: transcriptURL, byteCount: 64 * 1024) else { return [] }

        var snippets: [String] = []
        for line in tail.split(separator: "\n").reversed() {
            guard let record = parseJSONLine(String(line)),
                let snippet = messageSnippet(from: record, maxLength: 180),
                !snippets.contains(snippet)
            else {
                continue
            }

            snippets.append(snippet)
            if snippets.count == limit { break }
        }

        return snippets.reversed()
    }

    // MARK: - Shared Helpers (used by Codex/OpenCode indexes)

    /// The file in a worktree home that names its project (`pu_core::worktree_layout::HOME_MARKER`).
    static let worktreeHomeMarker = ".pu-project.json"

    /// The PurePoint project a session's cwd belongs to: the nearest folder that is a project
    /// (holds `.pu/manifest-v2.json`), or a worktree home whose marker names a project. Worktrees
    /// live outside their project, in a home such as `~/.pu/worktrees/<project-key>`.
    static func locatePurePointProjectRoot(
        startingAt path: String,
        cache: inout [String: String?]
    ) -> String? {
        if let cached = cache[path] { return cached }

        var currentURL = URL(fileURLWithPath: path).standardizedFileURL
        let fileManager = FileManager.default

        while true {
            if isPurePointProject(currentURL, fileManager: fileManager) {
                let result = currentURL.path
                cache[path] = result
                return result
            }

            if let root = markedProjectRoot(home: currentURL, fileManager: fileManager) {
                cache[path] = root
                return root
            }

            let parent = currentURL.deletingLastPathComponent()
            if parent.path == currentURL.path {
                cache[path] = nil
                return nil
            }
            currentURL = parent
        }
    }

    private static func isPurePointProject(_ url: URL, fileManager: FileManager) -> Bool {
        let manifestPath =
            url
            .appendingPathComponent(".pu", isDirectory: true)
            .appendingPathComponent(DaemonWorkspaceService.manifestFilename)
            .path
        return fileManager.fileExists(atPath: manifestPath)
    }

    /// The project a worktree home's marker names, when that project exists.
    private static func markedProjectRoot(home: URL, fileManager: FileManager) -> String? {
        let marker = home.appendingPathComponent(worktreeHomeMarker)
        guard fileManager.fileExists(atPath: marker.path),
            let data = try? Data(contentsOf: marker),
            let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            let root = object["projectRoot"] as? String,
            isPurePointProject(URL(fileURLWithPath: root), fileManager: fileManager)
        else { return nil }
        return root
    }

    static func parseTimestamp(_ value: String?) -> Date? {
        guard let value = value?.trimmedNonEmpty else { return nil }
        return DateParsing.iso8601(value)
    }

    // MARK: - Private Types

    private struct SessionIndexFile: Decodable {
        let entries: [SessionIndexEntry]
    }

    private struct SessionIndexEntry: Decodable {
        let sessionId: String
        let fullPath: String
        let fileMtime: Int64?
        let firstPrompt: String?
        let summary: String?
        let messageCount: Int?
        let created: String?
        let modified: String?
        let gitBranch: String?
        let projectPath: String?
    }

    private struct TranscriptMetadata {
        var sessionId: String?
        var projectPath: String?
        var gitBranch: String?
        var firstPrompt: String?
        var createdAt: Date?

        var isComplete: Bool {
            projectPath != nil && sessionId != nil && firstPrompt != nil && createdAt != nil
        }

        var needsTailScan: Bool {
            projectPath == nil || gitBranch == nil || sessionId == nil
        }
    }

    // MARK: - Directory Discovery

    private static func projectDirectories(baseURL: URL) throws -> [URL] {
        let fileManager = FileManager.default
        guard fileManager.fileExists(atPath: baseURL.path) else { return [] }

        return try fileManager.contentsOfDirectory(
            at: baseURL,
            includingPropertiesForKeys: [.isDirectoryKey],
            options: [.skipsHiddenFiles]
        )
        .filter { url in
            (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
        }
        .filter { url in
            let name = url.lastPathComponent
            return !name.contains("private-var-folders") && !name.contains("private-tmp")
        }
    }

    // MARK: - Indexed Sessions

    private static func loadIndexedSessions(
        in directory: URL,
        projectRootCache: inout [String: String?]
    ) throws -> [Conversation] {
        let indexURL = directory.appendingPathComponent("sessions-index.json")

        let data: Data
        do { data = try Data(contentsOf: indexURL) } catch { return [] }
        let index = try JSONDecoder().decode(SessionIndexFile.self, from: data)

        return index.entries.compactMap { entry in
            let transcriptURL = URL(fileURLWithPath: entry.fullPath)
            guard FileManager.default.fileExists(atPath: transcriptURL.path) else { return nil }

            let projectPath = entry.projectPath?.trimmedNonEmpty ?? directory.path
            let modifiedAt = resolveModifiedDate(
                timestamp: entry.modified, fileMtime: entry.fileMtime, fileURL: transcriptURL
            )

            return Conversation(
                sessionId: entry.sessionId,
                agentSource: .claude,
                title: sessionTitle(
                    summary: entry.summary,
                    firstPrompt: entry.firstPrompt,
                    gitBranch: entry.gitBranch,
                    fallback: URL(fileURLWithPath: projectPath).lastPathComponent
                ),
                previewSnippets: [],
                projectPath: projectPath,
                purePointProjectRoot: locatePurePointProjectRoot(
                    startingAt: projectPath, cache: &projectRootCache
                ),
                gitBranch: entry.gitBranch?.trimmedNonEmpty,
                transcriptPath: transcriptURL.path,
                createdAt: parseTimestamp(entry.created),
                modifiedAt: modifiedAt,
                messageCount: entry.messageCount
            )
        }
    }

    // MARK: - Loose Sessions

    private static func loadLooseSession(
        from transcriptURL: URL,
        projectRootCache: inout [String: String?]
    ) throws -> Conversation? {
        let metadata = transcriptMetadata(from: transcriptURL)
        let sessionId = metadata.sessionId?.trimmedNonEmpty ?? transcriptURL.deletingPathExtension().lastPathComponent
        let projectPath = metadata.projectPath?.trimmedNonEmpty ?? transcriptURL.deletingLastPathComponent().path

        return Conversation(
            sessionId: sessionId,
            agentSource: .claude,
            title: sessionTitle(
                summary: nil,
                firstPrompt: metadata.firstPrompt,
                gitBranch: metadata.gitBranch,
                fallback: URL(fileURLWithPath: projectPath).lastPathComponent
            ),
            previewSnippets: [],
            projectPath: projectPath,
            purePointProjectRoot: locatePurePointProjectRoot(
                startingAt: projectPath, cache: &projectRootCache
            ),
            gitBranch: metadata.gitBranch?.trimmedNonEmpty,
            transcriptPath: transcriptURL.path,
            createdAt: metadata.createdAt,
            modifiedAt: resourceDate(for: transcriptURL, key: .contentModificationDateKey) ?? .distantPast,
            messageCount: nil
        )
    }

    private static func transcriptFiles(in directory: URL) throws -> [URL] {
        let fileManager = FileManager.default
        let files = try fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: [.contentModificationDateKey],
            options: [.skipsHiddenFiles]
        )
        .filter { $0.pathExtension == "jsonl" }

        return files.sorted {
            let lhsDate = resourceDate(for: $0, key: .contentModificationDateKey) ?? .distantPast
            let rhsDate = resourceDate(for: $1, key: .contentModificationDateKey) ?? .distantPast
            return lhsDate > rhsDate
        }
    }

    // MARK: - Transcript Parsing

    private static func transcriptMetadata(from transcriptURL: URL) -> TranscriptMetadata {
        let head = (try? readPrefix(from: transcriptURL, byteCount: 24 * 1024)) ?? ""
        var metadata = TranscriptMetadata()

        scanLines(head, into: &metadata, untilComplete: true)

        if metadata.needsTailScan {
            let tail = (try? readSuffix(from: transcriptURL, byteCount: 32 * 1024)) ?? ""
            scanLines(tail, into: &metadata, untilComplete: false)
        }

        return metadata
    }

    private static func scanLines(_ text: String, into metadata: inout TranscriptMetadata, untilComplete: Bool) {
        for line in text.split(separator: "\n") {
            guard let record = parseJSONLine(String(line)) else { continue }
            updateMetadata(&metadata, with: record)
            if untilComplete && metadata.isComplete { break }
        }
    }

    private static func updateMetadata(_ metadata: inout TranscriptMetadata, with record: [String: Any]) {
        if metadata.sessionId == nil, let sessionId = record["sessionId"] as? String {
            metadata.sessionId = sessionId
        }
        if metadata.projectPath == nil, let cwd = record["cwd"] as? String {
            metadata.projectPath = cwd
        }
        if metadata.gitBranch == nil, let branch = record["gitBranch"] as? String {
            metadata.gitBranch = branch
        }
        if metadata.createdAt == nil,
            let timestamp = record["timestamp"] as? String,
            let parsed = parseTimestamp(timestamp)
        {
            metadata.createdAt = parsed
        }
        if metadata.firstPrompt == nil,
            let type = record["type"] as? String,
            type == "user",
            let snippet = messageSnippet(from: record, maxLength: 280)
        {
            metadata.firstPrompt = snippet
        }
    }

    // MARK: - Text Extraction

    private static func messageSnippet(from record: [String: Any], maxLength: Int) -> String? {
        guard let type = record["type"] as? String, type == "user" || type == "assistant" else {
            return nil
        }
        guard let message = record["message"] as? [String: Any] else { return nil }
        return normalizedText(from: message["content"], maxLength: maxLength)
    }

    private static func normalizedText(from content: Any?, maxLength: Int) -> String? {
        guard let content else { return nil }

        if let text = content as? String {
            return compact(text, maxLength: maxLength)
        }
        if let parts = content as? [Any] {
            return compact(textFromContentParts(parts), maxLength: maxLength)
        }
        if let part = content as? [String: Any] {
            return compact(part["text"] as? String, maxLength: maxLength)
        }
        return nil
    }

    private static func textFromContentParts(_ parts: [Any]) -> String {
        parts.compactMap { part -> String? in
            guard let dict = part as? [String: Any],
                let type = dict["type"] as? String
            else { return nil }

            switch type {
            case "text": return dict["text"] as? String
            case "tool_result": return dict["content"] as? String
            default: return nil
            }
        }.joined(separator: " ")
    }

    private static func compact(_ text: String?, maxLength: Int) -> String? {
        guard let text else { return nil }
        let collapsed =
            text
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
            .trimmedNonEmpty

        guard let collapsed else { return nil }
        if collapsed.count <= maxLength { return collapsed }
        let index = collapsed.index(collapsed.startIndex, offsetBy: maxLength - 1)
        return String(collapsed[..<index]).trimmingCharacters(in: .whitespaces) + "..."
    }

    // MARK: - Title Resolution

    private static func sessionTitle(
        summary: String?,
        firstPrompt: String?,
        gitBranch: String?,
        fallback: String
    ) -> String {
        titleFromSummary(summary)
            ?? titleFromPrompt(firstPrompt)
            ?? titleFromBranch(gitBranch)
            ?? fallback
    }

    private static func titleFromSummary(_ summary: String?) -> String? {
        guard let summary = summary?.trimmedNonEmpty else { return nil }
        let lower = summary.lowercased()
        guard lower != "no prompt",
            !lower.contains("invalid api key"),
            !lower.hasPrefix("error:")
        else { return nil }
        return summary
    }

    private static func titleFromPrompt(_ prompt: String?) -> String? {
        guard let prompt = prompt?.trimmedNonEmpty else { return nil }

        let cleaned =
            prompt
            .replacingOccurrences(
                of: #"(?i)^implement the following plan:\s*"#, with: "", options: .regularExpression
            )
            .replacingOccurrences(
                of: #"(?i)^(can you |could you |please |help me |i need to |i want to )"#,
                with: "", options: .regularExpression
            )

        let firstLine =
            cleaned
            .split(whereSeparator: \.isNewline)
            .first { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
            .map(String.init) ?? cleaned

        let stripped = firstLine.replacingOccurrences(
            of: #"^#+\s*"#, with: "", options: .regularExpression
        )
        return compact(stripped, maxLength: 72)
    }

    private static func titleFromBranch(_ branch: String?) -> String? {
        guard let branch = branch?.trimmedNonEmpty else { return nil }
        let words =
            branch
            .replacingOccurrences(
                of: #"^(pu|feature|fix|bugfix|hotfix)/"#, with: "", options: .regularExpression
            )
            .replacingOccurrences(of: "-", with: " ")
            .replacingOccurrences(of: "_", with: " ")
            .split(separator: " ")
            .map { $0.prefix(1).uppercased() + $0.dropFirst().lowercased() }
            .joined(separator: " ")
        return words.isEmpty ? nil : words
    }

    // MARK: - Date Resolution

    private static func resolveModifiedDate(timestamp: String?, fileMtime: Int64?, fileURL: URL) -> Date {
        parseTimestamp(timestamp)
            ?? dateFromUnixMilliseconds(fileMtime)
            ?? resourceDate(for: fileURL, key: .contentModificationDateKey)
            ?? .distantPast
    }

    // MARK: - File I/O

    private static func readPrefix(from url: URL, byteCount: Int) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        let data = try handle.read(upToCount: byteCount) ?? Data()
        return String(decoding: data, as: UTF8.self)
    }

    private static func readSuffix(from url: URL, byteCount: Int) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }

        let fileSize = try handle.seekToEnd()
        let offset = fileSize > UInt64(byteCount) ? fileSize - UInt64(byteCount) : 0
        try handle.seek(toOffset: offset)
        let data = try handle.readToEnd() ?? Data()
        return String(decoding: data, as: UTF8.self)
    }

    private static func resourceDate(for url: URL, key: URLResourceKey) -> Date? {
        try? url.resourceValues(forKeys: [key]).allValues[key] as? Date
    }

    private static func dateFromUnixMilliseconds(_ value: Int64?) -> Date? {
        guard let value else { return nil }
        return Date(timeIntervalSince1970: TimeInterval(value) / 1000)
    }
}

nonisolated internal extension String {
    var trimmedNonEmpty: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
#endif

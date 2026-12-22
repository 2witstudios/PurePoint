import Foundation

/// A checkout's git identity as its daemon reports it (MESH-PROJ.1). Every field is optional:
/// a daemon older than the identity fields reports none, and the checkout then groups by its
/// legacy `ProjectKey`.
nonisolated struct ProjectIdentity: Equatable, Sendable, Codable {
    /// `p-…` from the remote key, or `l-…` for a repository with no identifying remote.
    var projectId: String?
    /// The normalized remote, e.g. `github.com/2witstudios/purepoint`.
    var remoteKey: String?
    /// The identifying remote's URL with credentials stripped.
    var remoteURL: String?
    var defaultBranch: String?
    /// Nil when HEAD is detached.
    var currentBranch: String?
    /// HEAD's full SHA.
    var head: String?
    /// Why the identity could not be read; the checkout stays available.
    var gitIdentityError: String?
    /// The repository's name in its original case, from the remote's path (C1 Rev 2.1.2).
    var repoName: String?
    /// The branch against its upstream (C16); nil with no upstream or from an older daemon.
    var upstream: UpstreamStatus?

    init(
        projectId: String? = nil, remoteKey: String? = nil, remoteURL: String? = nil, defaultBranch: String? = nil,
        currentBranch: String? = nil, head: String? = nil, gitIdentityError: String? = nil, repoName: String? = nil,
        upstream: UpstreamStatus? = nil
    ) {
        self.projectId = projectId
        self.remoteKey = remoteKey
        self.remoteURL = remoteURL
        self.defaultBranch = defaultBranch
        self.currentBranch = currentBranch
        self.head = head
        self.gitIdentityError = gitIdentityError
        self.repoName = repoName
        self.upstream = upstream
    }

    enum CodingKeys: String, CodingKey {
        case head, upstream
        case projectId = "project_id"
        case remoteKey = "remote_key"
        case remoteURL = "remote_url"
        case defaultBranch = "default_branch"
        case currentBranch = "current_branch"
        case gitIdentityError = "git_identity_error"
        case repoName = "repo_name"
    }

    /// Lenient, like Swift's `try?` per field: a field of the wrong type reads as absent, so
    /// one bad value never loses the report it came in (the project list, an inventory entry).
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // An empty string reads as absent too, as on Windows (MESH-ISSUE.17).
        func field(_ key: CodingKeys) -> String? {
            guard let value = (try? c.decodeIfPresent(String.self, forKey: key)) ?? nil, !value.isEmpty else { return nil }
            return value
        }
        self.init(
            projectId: field(.projectId), remoteKey: field(.remoteKey), remoteURL: field(.remoteURL),
            defaultBranch: field(.defaultBranch), currentBranch: field(.currentBranch), head: field(.head),
            gitIdentityError: field(.gitIdentityError), repoName: field(.repoName),
            upstream: (try? c.decodeIfPresent(UpstreamStatus.self, forKey: .upstream)) ?? nil)
    }

    /// A repository the daemon identified that has no identifying remote yet: it can be
    /// published (MESH-PROJ.3, D-H16). False from a daemon that reports no identity.
    var isUnpublished: Bool { projectId?.isEmpty == false && remoteKey == nil }

    /// Whether the daemon reported anything at all — false from a daemon older than MESH-PROJ.1.
    var isReported: Bool { self != ProjectIdentity() }

    /// The identity a checkout holds after `report` arrives (C1 Rev 2.1.2). A report that names
    /// no project ID (a timed-out or failed read, or an entry without identity fields) keeps the
    /// last identity that had one, so a checkout never drops out of its project for one bad
    /// read, and carries the report's `gitIdentityError` (nil when it has none). It drops the kept
    /// `upstream`, whose ahead/behind may be stale, so no old counts show. Anything else replaces it. Shared with Windows and the phone through
    /// docs/reference/fixtures/project-grouping (MESH-ISSUE.17).
    static func merged(_ report: ProjectIdentity?, keeping previous: ProjectIdentity?) -> ProjectIdentity? {
        let next = report?.isReported == true ? report : nil
        guard next?.projectId?.isEmpty ?? true, var kept = previous, kept.projectId?.isEmpty == false else {
            return next
        }
        kept.gitIdentityError = next?.gitIdentityError
        // The kept counts may be stale (the read that failed would have refreshed them): no ↑n ↓m.
        kept.upstream = nil
        return kept
    }

    /// The repository's name, what a project row is titled: the daemon's `repo_name` in its
    /// original case (C1 Rev 2.1.2), else the (lowercased) remote key's last path component
    /// (D-H15), as an older daemon reports it.
    var repositoryName: String? {
        if let repoName, !repoName.isEmpty { return repoName }
        guard let remoteKey else { return nil }
        let name = remoteKey.split(separator: "/").last.map(String.init)
        return name?.isEmpty == false ? name : nil
    }

    /// What a checkout row is titled: its branch, or the short head when detached.
    var branchTitle: String? {
        if let currentBranch, !currentBranch.isEmpty { return currentBranch }
        if let head, !head.isEmpty { return "detached at " + String(head.prefix(7)) }
        return nil
    }
}

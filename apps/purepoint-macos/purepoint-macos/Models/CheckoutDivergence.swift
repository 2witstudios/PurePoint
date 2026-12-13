import Foundation

// Upstream divergence per checkout (MESH-DIVERGE, contract C16). The daemon counts each main
// checkout's commits ahead of and behind its upstream from local refs only (it never fetches for
// this), so the numbers are as fresh as the last fetch, which `fetchedAt` dates.

/// A checkout's branch against its upstream, as its daemon reports it. Nil on the identity with
/// no upstream, a detached HEAD, an unborn branch, or a daemon older than C16.
nonisolated struct UpstreamStatus: Equatable, Sendable, Codable {
    /// The upstream ref, e.g. `origin/main`.
    var upstreamRef: String
    var ahead: UInt32
    var behind: UInt32
    /// When the remote view was last fetched (`FETCH_HEAD`'s mtime), in milliseconds since 1970;
    /// nil when the repository has never fetched.
    var fetchedAtMs: UInt64?
    /// The configured upstream no longer exists (its remote-tracking ref is gone, e.g. the branch
    /// was deleted and pruned): the counts are 0 and mean nothing (MESH-ISSUE.26). False when the
    /// wire omits it.
    var gone: Bool

    init(upstreamRef: String, ahead: UInt32, behind: UInt32, fetchedAtMs: UInt64? = nil, gone: Bool = false) {
        self.upstreamRef = upstreamRef
        self.ahead = ahead
        self.behind = behind
        self.fetchedAtMs = fetchedAtMs
        self.gone = gone
    }

    enum CodingKeys: String, CodingKey {
        case ahead, behind, gone
        case upstreamRef = "upstream_ref"
        case fetchedAtMs = "fetched_at_ms"
    }

    /// An empty ref or a missing count reads as no upstream; a bad `fetched_at_ms` as never
    /// fetched; anything but `true` in `gone` as not gone.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let ref = try c.decode(String.self, forKey: .upstreamRef)
        guard !ref.isEmpty else {
            throw DecodingError.dataCorruptedError(forKey: .upstreamRef, in: c, debugDescription: "empty upstream_ref")
        }
        self.init(
            upstreamRef: ref, ahead: try c.decode(UInt32.self, forKey: .ahead),
            behind: try c.decode(UInt32.self, forKey: .behind),
            fetchedAtMs: (try? c.decodeIfPresent(UInt64.self, forKey: .fetchedAtMs)) ?? nil,
            gone: ((try? c.decodeIfPresent(Bool.self, forKey: .gone)) ?? nil) ?? false)
    }

    var isUpToDate: Bool { ahead == 0 && behind == 0 }

    var fetchedAt: Date? { fetchedAtMs.map { Date(timeIntervalSince1970: Double($0) / 1000) } }
}

/// What a checkout row shows of its upstream (C16).
nonisolated enum CheckoutDivergence {
    /// The row's note: "upstream gone" when the upstream no longer exists; else `↑n ↓m` when
    /// either count is non-zero. A checkout whose branch is also
    /// checked out at another location of its project (`showsUpToDate`) always shows its state,
    /// "Up to date" included. Nil when there is nothing to show.
    static func note(_ upstream: UpstreamStatus?, showsUpToDate: Bool) -> String? {
        guard let upstream else { return nil }
        if upstream.gone { return "upstream gone" }
        if !upstream.isUpToDate { return "↑\(upstream.ahead) ↓\(upstream.behind)" }
        return showsUpToDate ? "Up to date" : nil
    }

    /// The tooltip line and accessibility phrase: the counts against the upstream ref (or that the
    /// ref is gone), and how fresh the remote view is ("as of" the last fetch).
    static func summary(_ upstream: UpstreamStatus, formatDate: (Date) -> String = Self.formatDate) -> String {
        let state = upstream.gone
            ? "Upstream \(upstream.upstreamRef) is gone"
            : upstream.isUpToDate
            ? "Up to date with \(upstream.upstreamRef)"
            : "\(upstream.ahead) ahead, \(upstream.behind) behind \(upstream.upstreamRef)"
        let freshness = upstream.fetchedAt.map { "as of " + formatDate($0) } ?? "not fetched yet"
        return state + ", " + freshness
    }

    static func formatDate(_ date: Date) -> String { date.formatted(date: .abbreviated, time: .shortened) }

    /// The branches checked out at two or more of these checkouts: their rows always show their
    /// upstream state. A detached HEAD has no branch and never counts.
    static func sharedBranches(_ identities: [ProjectIdentity?]) -> Set<String> {
        var seen: Set<String> = []
        var shared: Set<String> = []
        for case let branch? in identities.map({ $0?.currentBranch }) where !branch.isEmpty {
            if !seen.insert(branch).inserted { shared.insert(branch) }
        }
        return shared
    }
}

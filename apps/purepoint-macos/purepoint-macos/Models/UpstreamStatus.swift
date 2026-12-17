import Foundation

// A checkout's upstream (contract C16). The daemon counts each main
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

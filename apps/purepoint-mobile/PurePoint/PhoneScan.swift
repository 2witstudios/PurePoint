import Foundation

/// What Devices' scanner and paste read: a mesh invite, the only code a computer shows a phone (C47).
enum PhoneScan {
    struct Failure: Error, Equatable { let message: String }

    /// A paste carries the invite's bare JSON, as the scanner does.
    static let maxBytes = 8192

    static func read(_ input: String, now: Date = Date()) -> Result<MeshInvite, Failure> {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.utf8.count <= maxBytes else { return .failure(Failure(message: MeshInvite.Refusal.malformed.message)) }
        return MeshInvite.parse(trimmed, now: Int64(now.timeIntervalSince1970)).mapError { Failure(message: $0.message) }
    }
}

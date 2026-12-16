import Foundation

/// What Devices' scanner and paste read: a pairing code for a computer's bridge, or a mesh invite.
enum PhoneScan {
    case pairing(PairingCode)
    case meshInvite(MeshInvite)

    struct Failure: Error, Equatable { let message: String }

    /// The pairing code when it is one; otherwise a mesh invite, which a paste carries as its bare
    /// JSON. A payload that is neither gets the pairing code's message, unless it says it's an
    /// invite and fails its checks.
    static func read(_ input: String, from source: PairingSource, now: Date = Date()) -> Result<PhoneScan, Failure> {
        let pairing = PairingCode.read(input, from: source, now: now)
        if case let .success(code) = pairing { return .success(.pairing(code)) }
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.utf8.count <= PairingCode.maxPasteBytes else { return .failure(Failure(message: PairingInputFailure.oversized.message)) }
        switch MeshInvite.parse(trimmed, now: Int64(now.timeIntervalSince1970)) {
        case let .success(invite): return .success(.meshInvite(invite))
        case .failure(.malformed), .failure(.type):
            if case let .failure(failure) = pairing { return .failure(Failure(message: failure.message)) }
            return .failure(Failure(message: MeshInvite.Refusal.malformed.message))
        case let .failure(refusal): return .failure(Failure(message: refusal.message))
        }
    }
}

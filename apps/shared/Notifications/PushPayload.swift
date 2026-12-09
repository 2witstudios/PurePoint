import CryptoKit
import Foundation

/// What a PurePoint push carries in the clear, under `pp`: enough to route a tap and nothing
/// about the agent's work. The daemon writes it (`crates/pu-engine/src/push/events.rs`).
nonisolated struct PushRoute: Equatable, Sendable {
    /// The app's own name for the machine, given when it registered (a machine id on iPad).
    let hostTag: String
    let agentID: String
    /// `question`, `permission`, `finished`, `error` or `test`.
    let kind: String
    /// Opaque and stable per event; the sealed preview is bound to it.
    let eventID: String
    /// The `pp1` box holding the real title and text, when the device asked for previews.
    let sealed: String?

    init?(userInfo: [AnyHashable: Any]) {
        guard let pp = userInfo["pp"] as? [String: Any], (pp["v"] as? Int) == 1,
            let hostTag = pp["h"] as? String, let agentID = pp["a"] as? String,
            let kind = pp["k"] as? String, let eventID = pp["e"] as? String
        else { return nil }
        self.hostTag = hostTag
        self.agentID = agentID
        self.kind = kind
        self.eventID = eventID
        sealed = pp["s"] as? String
    }
}

/// The sealed part of a push: what the Notification Service Extension shows instead of the
/// generic alert.
nonisolated struct PushPreview: Codable, Equatable, Sendable {
    /// "builder · purepoint": the agent and its project.
    let title: String
    /// "Question", "Permission", "Finished", "Error" or "Test".
    let subtitle: String
    /// The question, the command waiting for permission, or what happened.
    let body: String
    let projectRoot: String?
    let worktreeID: String?

    enum CodingKeys: String, CodingKey {
        case title = "t", subtitle = "s", body = "b", projectRoot = "p", worktreeID = "w"
    }
}

/// `pp1` sealed boxes (see `crates/pu-engine/src/push/seal.rs` for the format): X25519 with
/// an ephemeral key, HKDF-SHA256 salted with both public keys, ChaCha20-Poly1305 with the
/// event id as associated data.
nonisolated enum PushSeal {
    static let info = Data("purepoint push preview v1".utf8)

    /// The plaintext, or nil when the box is not for this key or this event.
    static func open(_ sealed: String, eventID: String, key: Curve25519.KeyAgreement.PrivateKey) -> Data? {
        guard sealed.hasPrefix("pp1."), let raw = base64URLDecode(String(sealed.dropFirst(4))),
            raw.count >= 32 + 12 + 16
        else { return nil }
        let ephemeralBytes = raw.prefix(32)
        let nonceBytes = raw.dropFirst(32).prefix(12)
        let box = raw.dropFirst(44)
        guard let ephemeral = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: ephemeralBytes),
            let shared = try? key.sharedSecretFromKeyAgreement(with: ephemeral),
            let nonce = try? ChaChaPoly.Nonce(data: nonceBytes)
        else { return nil }
        let salt = Data(ephemeralBytes) + key.publicKey.rawRepresentation
        let symmetric = shared.hkdfDerivedSymmetricKey(
            using: SHA256.self, salt: salt, sharedInfo: info, outputByteCount: 32)
        let tag = box.suffix(16)
        let ciphertext = box.dropLast(16)
        guard let sealedBox = try? ChaChaPoly.SealedBox(nonce: nonce, ciphertext: ciphertext, tag: tag)
        else { return nil }
        return try? ChaChaPoly.open(sealedBox, using: symmetric, authenticating: Data(eventID.utf8))
    }

    /// The route's preview, when it has one this key can open.
    static func preview(_ route: PushRoute, key: Curve25519.KeyAgreement.PrivateKey) -> PushPreview? {
        guard let sealed = route.sealed, let plain = open(sealed, eventID: route.eventID, key: key) else {
            return nil
        }
        return try? JSONDecoder().decode(PushPreview.self, from: plain)
    }

    static func base64URLDecode(_ text: String) -> Data? {
        var base64 = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        while base64.count % 4 != 0 { base64.append("=") }
        return Data(base64Encoded: base64)
    }
}

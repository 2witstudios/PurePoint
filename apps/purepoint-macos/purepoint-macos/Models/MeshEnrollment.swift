import CryptoKit
import Foundation
import Security

// The device's side of C46 (MESH-PHONE; plan §9 P5, rulings 20–23): the key it signs with, its
// join request, the `pu-enroll/1` lines, and the checks it makes against the root its invite pins.
// The transport lives in Services/MeshEnrollClient.swift. The iPhone and the iPad both compile this.

// MARK: - The device key

/// A P-256 key the device signs with. Ruling 20 decides which key this is after the owner's
/// Secure Enclave run: the SE key itself (outcome A), or under B2 a keychain TLS key with the SE
/// key alongside it (see `MeshJoinSigner`). Nothing here creates or stores a key.
nonisolated protocol MeshDeviceKey: Sendable {
    /// The uncompressed public point (`04 ‖ X ‖ Y`), as `SecKeyCopyExternalRepresentation` gives it.
    func publicKeyX963() throws -> Data
    /// An ECDSA P-256 SHA-256 signature over `message`, ASN.1 DER.
    func sign(_ message: Data) throws -> Data
}

/// A `SecKey` as the device key: a Secure Enclave key under outcome A
/// (`kSecAttrTokenIDSecureEnclave`), signing through Security so the private key never leaves it.
nonisolated struct MeshSecKeyDeviceKey: MeshDeviceKey, @unchecked Sendable {
    let privateKey: SecKey

    enum Failure: Error, Equatable { case noPublicKey, notP256, security }

    func publicKeyX963() throws -> Data {
        guard let publicKey = SecKeyCopyPublicKey(privateKey) else { throw Failure.noPublicKey }
        var error: Unmanaged<CFError>?
        guard let point = SecKeyCopyExternalRepresentation(publicKey, &error) as Data? else {
            throw error?.takeRetainedValue() as Error? ?? Failure.security
        }
        guard point.count == 65, point.first == 0x04 else { throw Failure.notP256 }
        return point
    }

    func sign(_ message: Data) throws -> Data {
        var error: Unmanaged<CFError>?
        guard let signature = SecKeyCreateSignature(privateKey, .ecdsaSignatureMessageX962SHA256, message as CFData, &error)
        else { throw error?.takeRetainedValue() as Error? ?? Failure.security }
        return signature as Data
    }
}

// MARK: - The join request (C17)

/// A signed `MeshJoinRequest` as the device sends it.
nonisolated struct MeshSignedJoinRequest: Codable, Equatable, Sendable {
    /// The device's member ID (`d-…`).
    let memberID: String
    /// The SPKI the device certificate must carry: the key the device presents in TLS.
    let certificateSPKI: Data
    /// The SPKI the member ID derives from. Under outcome A this is `certificateSPKI`; under B2 it
    /// is the Secure Enclave key's (ruling 20).
    let identitySPKI: Data
    /// `{"request":{…},"sig":"…"}` exactly as sent. A redial resends these bytes unchanged, which
    /// is how the computer finds the pending entry (ruling 22).
    let json: Data

    /// What the person compares with the approving computer while the join waits (ruling 28): the
    /// first 8 characters of the member ID, the same 8 the approval sheet and
    /// `pu mesh pending` show.
    var fingerprint: String { String(memberID.prefix(8)) }
}

/// Builds the device's signed join request: `MeshKeyJoinSigner` under outcome A,
/// `MeshEnclaveProofJoinSigner` under B2 (ruling 20; see `MeshKeyProvider`).
nonisolated protocol MeshJoinSigner: Sendable {
    func signedJoinRequest(name: String, issuedAt: Int64, nonce: Data) throws -> MeshSignedJoinRequest
}

nonisolated enum MeshJoinSignerFailure: Error, Equatable { case notP256, name(MeshMemberName.Problem) }

/// Outcome A (ruling 20): one key is the member identity, the TLS key and the request's signer.
nonisolated struct MeshKeyJoinSigner: MeshJoinSigner {
    let key: any MeshDeviceKey

    typealias Failure = MeshJoinSignerFailure

    func signedJoinRequest(name: String, issuedAt: Int64, nonce: Data) throws -> MeshSignedJoinRequest {
        try MeshJoinRequestBuilder.sign(name: name, issuedAt: issuedAt, nonce: nonce, tls: key, enclave: nil)
    }
}

/// Outcome B2 (ruling 20): a keychain TLS key signs `sig` and is the certificate's key; the Secure
/// Enclave key signs `se_sig` over the same JCS bytes, and the member ID derives from its SPKI
/// (`request.se_spki_der_b64`, pu-core's serde-optional fields).
nonisolated struct MeshEnclaveProofJoinSigner: MeshJoinSigner {
    let tlsKey: any MeshDeviceKey
    let enclaveKey: any MeshDeviceKey

    func signedJoinRequest(name: String, issuedAt: Int64, nonce: Data) throws -> MeshSignedJoinRequest {
        try MeshJoinRequestBuilder.sign(name: name, issuedAt: issuedAt, nonce: nonce, tls: tlsKey, enclave: enclaveKey)
    }
}

private nonisolated enum MeshJoinRequestBuilder {
    static func sign(name: String, issuedAt: Int64, nonce: Data, tls: any MeshDeviceKey,
                     enclave: (any MeshDeviceKey)?) throws -> MeshSignedJoinRequest {
        if let problem = MeshMemberName.problem(name) { throw MeshJoinSignerFailure.name(problem) }
        guard let spki = MeshMemberID.p256SPKI(x963: try tls.publicKeyX963()) else { throw MeshJoinSignerFailure.notP256 }
        var identity = spki
        if let enclave {
            guard let enclaveSPKI = MeshMemberID.p256SPKI(x963: try enclave.publicKeyX963()) else {
                throw MeshJoinSignerFailure.notP256
            }
            identity = enclaveSPKI
        }
        let memberID = MeshMemberID.derive(.device, spki: identity)
        var request: [String: Any] = [
            "member_id": memberID, "kind": "device", "name": name, "spki_der_b64": spki.base64EncodedString(),
            "nonce": nonce.base64EncodedString(), "issued_at": NSNumber(value: issuedAt),
        ]
        if enclave != nil { request["se_spki_der_b64"] = identity.base64EncodedString() }
        // The signatures cover the request's JCS bytes, as pu-core's `MeshJoinRequest::sign` does.
        let canonical = try MeshJSON.canonical(request)
        var json = Data("{\"request\":".utf8)
        json += canonical
        if let enclave {
            json += Data(",\"se_sig\":\(MeshJSON.quoted(try enclave.sign(canonical).base64EncodedString()))".utf8)
        }
        json += Data(",\"sig\":\(MeshJSON.quoted(try tls.sign(canonical).base64EncodedString()))}".utf8)
        return MeshSignedJoinRequest(memberID: memberID, certificateSPKI: spki, identitySPKI: identity, json: json)
    }
}

// MARK: - The pu-enroll/1 wire

/// The JSON lines of `pu-enroll/1` (C46; the daemon plan §2.3).
nonisolated enum MeshEnrollWire {
    static let alpn = "pu-enroll/1"

    /// The redial hint (ruling 32, MESH-ISSUE.65): the first 22 characters of unpadded base64url
    /// of SHA-256("pu-redial" ‖ 0x00 ‖ token), over the token's 32 decoded bytes. It names the held
    /// join in the ClientHello without carrying the token; the computer keeps it as `redial_hint`.
    /// Nil for a token that isn't 32 bytes of base64url (an invite that parsed never has one).
    static func redialHint(token: String) -> String? {
        guard let bytes = MeshInvite.tokenBytes(token) else { return nil }
        let digest = SHA256.hash(data: Data("pu-redial".utf8) + [0x00] + bytes)
        let base64url = Data(digest).base64EncodedString()
            .replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
        return String(base64url.prefix(22))
    }

    /// The second ALPN a redial offers.
    static func redialALPN(hint: String) -> String { "pu-redial/" + hint }
    /// The longest line the device reads: an approval carries a signed policy (pu-peer/2's limit).
    static let maxLine = 1 << 20
    /// The device's acknowledgement once it has stored an approval (ruling 30). Until it arrives,
    /// or the pending entry's 24 h run out, the computer keeps the bundle, and a redial (no token)
    /// gets the same one again.
    static let receivedLine = Data(#"{"type":"join_received"}"#.utf8 + [0x0A])

    /// What the computer sends.
    enum Message: Equatable, Sendable {
        /// The request is held for an admin; re-sent every 30 s as a keep-alive.
        case pending(memberID: String, expiresAt: Int64)
        case approved(MeshJoinBundle)
        case refused(MeshJoinRefusal)
        case expired
    }

    enum Failure: Error, Equatable { case notJSON, unknownType(String), missing(String) }

    /// The device's one line: the token on the first dial, none on a redial (ruling 22).
    static func enrollLine(token: String?, request: MeshSignedJoinRequest) -> Data {
        var line = Data("{\"type\":\"enroll\",".utf8)
        if let token { line += Data("\"token\":\(MeshJSON.quoted(token)),".utf8) }
        line += Data("\"request\":".utf8) + request.json + Data("}\n".utf8)
        return line
    }

    static func decode(_ line: Data) throws -> Message {
        guard let object = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else { throw Failure.notJSON }
        func string(_ key: String) throws -> String {
            guard let value = object[key] as? String else { throw Failure.missing(key) }
            return value
        }
        switch object["type"] as? String {
        case "join_pending":
            guard let expiresAt = MeshJSON.integer(object["expires_at"]) else { throw Failure.missing("expires_at") }
            return .pending(memberID: try string("member_id"), expiresAt: expiresAt)
        case "join_approved":
            guard let envelope = object["policy_envelope"] as? [String: Any] else { throw Failure.missing("policy_envelope") }
            return .approved(MeshJoinBundle(memberCertPEM: try string("member_cert_pem"),
                                            rootCertPEM: try string("root_cert_pem"),
                                            policyEnvelope: try JSONSerialization.data(withJSONObject: envelope, options: [.sortedKeys])))
        case "join_refused":
            return .refused(MeshJoinRefusal(reason: object["reason"] as? String, onRedial: false))
        case "join_expired":
            return .expired
        case let other:
            throw Failure.unknownType(other ?? "none")
        }
    }
}

/// Why the computer refused a join (`pu-enroll/1`'s fixed vocabulary, #578).
nonisolated struct MeshJoinRefusal: Equatable, Sendable {
    enum Reason: String, Sendable { case malformed, token, proof, time, name, kind, revoked, member, full, refused }
    /// The reason as sent; nil when the computer gave none.
    let reason: String?
    /// The refusal answered a redial (no token), not the dial that spent the token.
    var onRedial: Bool
    var known: Reason? { reason.flatMap(Reason.init(rawValue:)) }

    init(reason: String?, onRedial: Bool = false) {
        self.reason = reason
        self.onRedial = onRedial
    }

    /// What the device says. On the dial that carried the token, `token` means the invite was
    /// spent already: someone else used it, and theirs is the join waiting (ruling 28). On a redial
    /// it means the computer holds no join for this request any more.
    var message: String {
        switch known {
        case .token where onRedial:
            "This machine no longer has your request; ask for a new invite."
        case .token:
            "Someone else used this invite. On the machine that made it, refuse the other pending join, then make a new invite for this device."
        case .malformed, .kind: "The machine couldn't read this device's request. Update PurePoint, then try a new invite."
        case .refused: "An admin refused this device."
        case .proof: "The machine couldn't verify this device's key. Make a new invite and try again."
        case .time: "This device's clock is too far from the machine's. Set the date and time automatically, then try again."
        case .name: "The machine won't accept this device's name. Choose another name and try again."
        case .revoked: "This device was removed from the mesh. An admin has to make a new invite."
        case .member: "This device is already in the mesh, or already has a join waiting."
        case .full: "The machine has too many joins waiting. Try again later."
        case nil: "The join was refused."
        }
    }
}

/// What an approval carries, before the device has checked it.
nonisolated struct MeshJoinBundle: Equatable, Sendable {
    let memberCertPEM: String
    let rootCertPEM: String
    /// The `{format, alg, policy, sig}` envelope as JSON.
    let policyEnvelope: Data
}

/// A checked approval: what the device stores in its Keychain and opens `pu-device/3` with.
nonisolated struct MeshEnrollment: Equatable, Sendable {
    let meshID: String
    let memberID: String
    let memberCertDER: Data
    let rootCertDER: Data
    /// The verified policy envelope, as received.
    let policyEnvelope: Data
    let policy: MeshPolicyRank
}

/// Where a signed policy stands in the order policies supersede each other
/// (`pu_core::mesh::policy::Rank`, MESH-ISSUE.23): its admin set's epoch first, then its version.
/// A lower epoch is a rollback whatever its version.
nonisolated struct MeshPolicyRank: Codable, Comparable, Hashable, Sendable, CustomStringConvertible {
    let adminEpoch: Int64
    let version: Int64

    /// How far one policy may move the version (`pu_core::mesh::policy::MAX_VERSION_STEP`): a new
    /// admin set starts at most here, and within a set each policy rises by at most this.
    static let maxVersionStep: Int64 = 1 << 20

    static func < (lhs: MeshPolicyRank, rhs: MeshPolicyRank) -> Bool {
        (lhs.adminEpoch, lhs.version) < (rhs.adminEpoch, rhs.version)
    }

    var description: String { "v\(version) (admin set \(adminEpoch))" }
}

// MARK: - Certificates

/// What a mesh member certificate names, once checked against the pinned root (C17, C21).
nonisolated struct MeshMemberCertificate: Equatable, Sendable {
    enum Kind: String, Sendable { case computer, device }
    let memberID: String
    let kind: Kind
    let meshID: String
    /// The serial, lowercase hex of its DER content bytes, as the roster's `cert_serial` holds it.
    let serial: String
    let spki: Data
    let notBefore: Int64
    let notAfter: Int64
    /// B2's Secure Enclave key (ruling 34), the SPKI the member ID derives from; nil under A.
    var enclaveSPKI: Data? = nil
}

/// Why a certificate or an approval was refused.
nonisolated enum MeshCertificateFailure: Error, Equatable, Sendable {
    case malformed
    /// The chain the computer presented holds no certificate with the invite's root hash.
    case rootNotPresented
    /// The root's key doesn't derive the invite's mesh ID.
    case wrongMesh
    case notYetValid(seconds: Int64)
    case expired(seconds: Int64)
    /// Not signed by the pinned root.
    case untrusted(String)
    /// Missing server or client authentication.
    case usage
    /// No `pu://<mesh>/<kind>/<id>` binding to this mesh.
    case notAMember
    /// The member ID is not derived from the certificate's key.
    case keyMismatch
    /// The computer answered with another member's certificate, or a device's.
    case wrongComputer
    /// The approval names another device or key.
    case wrongDevice
    case policy(String)
}

nonisolated enum MeshCertificates {
    /// How long before its `not_before` a session certificate is accepted (C21 A2). Expiry gets none.
    static let notBeforeLeeway: Int64 = 5 * 60

    /// Check the computer's TLS chain on `pu-enroll/1` against the invite at `now`: the chain must
    /// hold the root the invite's hash pins, that root must be the invite's mesh, and the leaf must be
    /// that mesh's certificate for the invite's computer.
    static func verifyServer(chain: [Data], invite: MeshInvite, now: Int64) -> Result<MeshMemberCertificate, MeshCertificateFailure> {
        guard let leaf = chain.first else { return .failure(.malformed) }
        guard let root = chain.first(where: { hexSHA256($0) == invite.rootSHA256 }) else { return .failure(.rootNotPresented) }
        return verifyRoot(root, meshID: invite.meshID).flatMap { _ in
            verifySessionMember(root: root, member: leaf, meshID: invite.meshID, now: now)
        }.flatMap { member in
            member.kind == .computer && member.memberID == invite.computer ? .success(member) : .failure(.wrongComputer)
        }
    }

    /// Check an approval against the invite's pin and the request the device sent (C46 Delivery):
    /// the root is the pinned one, the certificate is this device's under that root, and the policy
    /// is signed by an admin under that root's recovery key and lists this device with that certificate.
    static func verifyBundle(_ bundle: MeshJoinBundle, invite: MeshInvite, request: MeshSignedJoinRequest,
                             now: Int64) -> Result<MeshEnrollment, MeshCertificateFailure> {
        guard let rootDER = der(pem: bundle.rootCertPEM), let memberDER = der(pem: bundle.memberCertPEM)
        else { return .failure(.malformed) }
        guard hexSHA256(rootDER) == invite.rootSHA256 else { return .failure(.rootNotPresented) }
        if case let .failure(failure) = verifyRoot(rootDER, meshID: invite.meshID) { return .failure(failure) }
        let member: MeshMemberCertificate
        switch verifySessionMember(root: rootDER, member: memberDER, meshID: invite.meshID, now: now) {
        case let .success(checked): member = checked
        case let .failure(failure): return .failure(failure)
        }
        // Under B2 the certificate carries the Secure Enclave key the request named (rulings 20 and
        // 34); under A it carries none.
        let enclave = request.identitySPKI == request.certificateSPKI ? nil : request.identitySPKI
        guard member.kind == .device, member.memberID == request.memberID, member.spki == request.certificateSPKI,
              member.enclaveSPKI == enclave
        else { return .failure(.wrongDevice) }
        return verifyPolicy(bundle.policyEnvelope, rootDER: rootDER, meshID: invite.meshID, member: member).map { rank in
            MeshEnrollment(meshID: invite.meshID, memberID: member.memberID, memberCertDER: memberDER, rootCertDER: rootDER,
                           policyEnvelope: bundle.policyEnvelope, policy: rank)
        }
    }

    /// The root's SPKI, when its key derives `meshID`.
    static func verifyRoot(_ root: Data, meshID: String) -> Result<Data, MeshCertificateFailure> {
        guard let parsed = X509(der: root) else { return .failure(.malformed) }
        return MeshMemberID.derive(.mesh, spki: parsed.spki) == meshID ? .success(parsed.spki) : .failure(.wrongMesh)
    }

    /// `pu_core::mesh::root::verify_session_member`: a certificate up to five minutes before its
    /// `not_before` is accepted, one at or past its `not_after` never is; then the chain to `root`,
    /// both EKUs, the `pu://<mesh>/<kind>/<id>` binding, and the member ID derived from the key: a
    /// B2 device's from the Secure Enclave key in its extension (ruling 34), which only a device
    /// certificate may carry.
    static func verifySessionMember(root: Data, member: Data, meshID: String,
                                    now: Int64) -> Result<MeshMemberCertificate, MeshCertificateFailure> {
        guard let cert = X509(der: member), let commonName = cert.commonName, cert.spki.count == 91,
              MeshMemberID.p256SPKI(x963: cert.spki.suffix(65)) == cert.spki
        else { return .failure(.malformed) }
        if now >= cert.notAfter { return .failure(.expired(seconds: now - cert.notAfter)) }
        if now + notBeforeLeeway < cert.notBefore { return .failure(.notYetValid(seconds: cert.notBefore - now)) }
        if let failure = chainFailure(member: member, root: root, at: max(now, cert.notBefore)) {
            return .failure(.untrusted(failure))
        }
        guard cert.extendedKeyUsages.contains(serverAuth), cert.extendedKeyUsages.contains(clientAuth) else {
            return .failure(.usage)
        }
        guard let kind = [MeshMemberCertificate.Kind.computer, .device].first(where: {
            cert.uris.contains("pu://\(meshID)/\($0.rawValue)/\(commonName)")
        }) else { return .failure(.notAMember) }
        if case .malformed = cert.enclave { return .failure(.malformed) }
        let enclave: Data? = if case let .present(spki) = cert.enclave { spki } else { nil }
        if enclave != nil, kind != .device { return .failure(.keyMismatch) }
        let prefix: MeshMemberID.Prefix = kind == .computer ? .computer : .device
        guard MeshMemberID.derive(prefix, spki: enclave ?? cert.spki) == commonName else { return .failure(.keyMismatch) }
        return .success(MeshMemberCertificate(memberID: commonName, kind: kind, meshID: meshID, serial: cert.serialHex,
                                              spki: cert.spki, notBefore: cert.notBefore, notAfter: cert.notAfter,
                                              enclaveSPKI: enclave))
    }

    /// The policy's rank (its admin set's epoch and its version), when the envelope is `pu_core::mesh::policy::Envelope::verify`'s: format 2
    /// and ES256; its admin set signed by the recovery key the root names (MESH-ISSUE.23) and for
    /// this mesh; its signer in that set, or added under it (`MeshAdminEntries`), and its signature
    /// over the policy's JCS bytes (C19); the policy for this mesh under the set's epoch, with those
    /// admins as the roster's; and the roster listing `member` with its certificate and not revoking it.
    static func verifyPolicy(_ envelope: Data, rootDER: Data, meshID: String,
                             member: MeshMemberCertificate) -> Result<MeshPolicyRank, MeshCertificateFailure> {
        guard let object = (try? JSONSerialization.jsonObject(with: envelope)) as? [String: Any],
              MeshJSON.integer(object["format"]) == 2,
              object["alg"] as? String == "ES256", let policy = object["policy"] as? [String: Any],
              let signer = object["signer"] as? String, let sig = object["sig"] as? String,
              let admins = object["admins"] as? [String: Any], let set = admins["set"] as? [String: Any],
              let setSig = admins["sig"] as? String
        else { return .failure(.policy("malformed envelope")) }
        guard let recovery = recoverySPKI(rootDER: rootDER, meshID: meshID) else {
            return .failure(.policy("the root names no recovery key"))
        }
        guard verifyES256(spki: recovery, object: set, sig: setSig) else {
            return .failure(.policy("the admin set's signature does not verify"))
        }
        guard set["mesh_id"] as? String == meshID else { return .failure(.policy("the admin set is another mesh's")) }
        guard let epoch = MeshJSON.integer(set["epoch"]), let entries = set["admins"] as? [[String: Any]], !entries.isEmpty
        else { return .failure(.policy("the admin set is malformed")) }
        var adminKeys: [String: Data] = [:]
        for entry in entries {
            guard let id = entry["id"] as? String, let spki = (entry["spki"] as? String).flatMap({ Data(base64Encoded: $0) }),
                  (try? P256.Signing.PublicKey(derRepresentation: spki)) != nil,
                  MeshMemberID.derive(.computer, spki: spki) == id
            else { return .failure(.policy("the admin set is malformed")) }
            adminKeys[id] = spki
        }
        guard let setBytes = try? MeshJSON.canonical(set) else { return .failure(.policy("the admin set is malformed")) }
        let made: MeshAdminEntries
        do {
            made = try MeshAdminEntries(policy: policy, meshID: meshID, setHash: hexSHA256(setBytes), founders: adminKeys)
        } catch {
            return .failure(.policy("its list of admins doesn't check out"))
        }
        guard let signerKey = made.key(of: signer) else { return .failure(.policy("\(signer) is not an admin")) }
        guard verifyES256(spki: signerKey, object: policy, sig: sig) else {
            return .failure(.policy("the signature does not verify"))
        }
        guard policy["mesh_id"] as? String == meshID else { return .failure(.policy("another mesh's policy")) }
        guard let version = MeshJSON.integer(policy["version"]) else {
            return .failure(.policy("no version"))
        }
        guard MeshJSON.integer(policy["admin_epoch"]) == epoch else {
            return .failure(.policy("the policy was signed under another admin set"))
        }
        // pu-core's `Policy.members` is the roster.
        let roster = policy["members"] as? [[String: Any]] ?? []
        let rosterAdmins = Set(roster.filter { $0["admin"] as? Bool == true }.compactMap { $0["id"] as? String })
        guard rosterAdmins == made.admins else { return .failure(.policy("the roster's admins are not the admin set's")) }
        guard roster.contains(where: {
            $0["id"] as? String == member.memberID && $0["kind"] as? String == "device"
                && $0["cert_serial"] as? String == member.serial
        }) else { return .failure(.policy("the roster doesn't list this device")) }
        let revoked = policy["revoked"] as? [[String: Any]] ?? []
        let adminSerials = Set(roster.filter { $0["admin"] as? Bool == true }.compactMap { $0["cert_serial"] as? String })
        guard !revoked.contains(where: { entry in
            (entry["id"] as? String).map { adminKeys[$0] != nil } == true
                || (entry["cert_serial"] as? String).map(adminSerials.contains) == true
        }) else { return .failure(.policy("it revokes an admin")) }
        guard !revoked.contains(where: { $0["id"] as? String == member.memberID || $0["cert_serial"] as? String == member.serial })
        else { return .failure(.policy("this device is revoked")) }
        return .success(MeshPolicyRank(adminEpoch: epoch, version: version))
    }

    /// The recovery key's SPKI that the root names in its `pu://<mesh>/recovery/<base64url SPKI>` URI
    /// (`pu_core::mesh::root::recovery_spki`).
    static func recoverySPKI(rootDER: Data, meshID: String) -> Data? {
        let prefix = "pu://\(meshID)/recovery/"
        guard let encoded = X509(der: rootDER)?.uris.first(where: { $0.hasPrefix(prefix) })?.dropFirst(prefix.count)
        else { return nil }
        var base64 = encoded.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        base64 += String(repeating: "=", count: (4 - base64.count % 4) % 4)
        return Data(base64Encoded: base64)
    }

    /// Whether `sig` (base64 ASN.1 DER ECDSA) by `spki` verifies over `object`'s JCS bytes.
    static func verifyES256(spki: Data, object: [String: Any], sig: String) -> Bool {
        guard let bytes = try? MeshJSON.canonical(object), let der = Data(base64Encoded: sig),
              let key = try? P256.Signing.PublicKey(derRepresentation: spki),
              let signature = try? P256.Signing.ECDSASignature(derRepresentation: der)
        else { return false }
        return key.isValidSignature(signature, for: bytes)
    }

    /// The DER of the first `CERTIFICATE` block in `pem`.
    static func der(pem: String) -> Data? {
        let lines = pem.components(separatedBy: .newlines).map { $0.trimmingCharacters(in: .whitespaces) }
        guard let start = lines.firstIndex(of: "-----BEGIN CERTIFICATE-----"),
              let end = lines[start...].firstIndex(of: "-----END CERTIFICATE-----")
        else { return nil }
        return Data(base64Encoded: lines[(start + 1)..<end].joined())
    }

    static func hexSHA256(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    private static let serverAuth = "1.3.6.1.5.5.7.3.1"
    private static let clientAuth = "1.3.6.1.5.5.7.3.2"

    /// Why `member` doesn't chain to `root` alone at `date` (Unix seconds), or nil when it does.
    private static func chainFailure(member: Data, root: Data, at date: Int64) -> String? {
        guard let leaf = SecCertificateCreateWithData(nil, member as CFData),
              let anchor = SecCertificateCreateWithData(nil, root as CFData)
        else { return "not a certificate" }
        var trust: SecTrust?
        guard SecTrustCreateWithCertificates(leaf, SecPolicyCreateBasicX509(), &trust) == errSecSuccess, let trust,
              SecTrustSetAnchorCertificates(trust, [anchor] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess,
              SecTrustSetNetworkFetchAllowed(trust, false) == errSecSuccess,
              SecTrustSetVerifyDate(trust, Date(timeIntervalSince1970: TimeInterval(date)) as CFDate) == errSecSuccess
        else { return "trust setup failed" }
        var error: CFError?
        return SecTrustEvaluateWithError(trust, &error) ? nil : (error.map { CFErrorCopyDescription($0) as String } ?? "untrusted")
    }
}

// MARK: - Admins another admin made

/// The admins one policy names beyond the founding ones, whom the recovery key signed: additions,
/// additions withdrawn, and who revoked whom, each signed by an admin (`pu_core::mesh::admins`,
/// `Founders::check`). Building it checks every entry; a policy with one that doesn't hold is refused.
nonisolated struct MeshAdminEntries {
    enum Failure: Error { case malformed, limit, unfounded, unvouched }

    /// The most additions, and the most withdrawals, one policy lists.
    static let limit = 64

    private struct Addition {
        let hash: String
        let admin: String
        let key: Data
        let by: String
        /// The hash of the addition that makes `by` an admin; nil for a founding one.
        let via: String?
        let body: [String: Any]
        let sig: String
    }

    private struct Withdrawal {
        let addition: Addition
        let by: String
        let via: String?
        let sig: String
    }

    /// Every admin of the policy, founding and added.
    let admins: Set<String>
    private let signers: [String: Data]

    /// The key `signer` may sign the policy with: an admin's, or that of a machine that stops being
    /// one in this very policy, by its own word.
    func key(of signer: String) -> Data? { signers[signer] }

    init(policy: [String: Any], meshID: String, setHash: String, founders: [String: Data]) throws {
        let listed = try Self.objects(policy["admins_added"])
        let undone = try Self.objects(policy["admins_withdrawn"])
        let revoked = try Self.objects(policy["revoked"])
        guard !listed.isEmpty || !undone.isEmpty else {
            // Founding admins only: the signature on the policy is enough.
            guard !revoked.contains(where: { entry in ["by", "via", "sig"].contains { !Self.isNull(entry[$0]) } })
            else { throw Failure.unvouched }
            admins = Set(founders.keys)
            signers = founders
            return
        }
        guard listed.count <= Self.limit, undone.count <= Self.limit else { throw Failure.limit }

        func statement(_ type: String, _ fields: [String: Any], by: String, via: String?) -> [String: Any] {
            var body = fields
            body["type"] = type
            body["mesh_id"] = meshID
            body["set"] = setHash
            body["by"] = by
            if let via { body["via"] = via }
            return body
        }
        func addition(_ entry: [String: Any]) throws -> Addition {
            guard let admin = entry["admin"] as? [String: Any] else { throw Failure.malformed }
            let id = try Self.text(admin["id"]), spki = try Self.text(admin["spki"])
            let by = try Self.text(entry["by"]), via = try Self.optionalText(entry["via"])
            let body = statement("pu-admin-add/1", ["admin": ["id": id, "spki": spki], "nonce": try Self.text(entry["nonce"])],
                                 by: by, via: via)
            return Addition(hash: MeshCertificates.hexSHA256(try MeshJSON.canonical(body)), admin: id,
                            key: Data(base64Encoded: spki) ?? Data(), by: by, via: via, body: body, sig: try Self.text(entry["sig"]))
        }
        let additions = try listed.map(addition)
        let withdrawals = try undone.map { entry in
            guard let undone = entry["addition"] as? [String: Any] else { throw Failure.malformed }
            return Withdrawal(addition: try addition(undone), by: try Self.text(entry["by"]),
                              via: try Self.optionalText(entry["via"]), sig: try Self.text(entry["sig"]))
        }

        // The additions signed all the way up from a founding admin.
        var genuine: [String: Addition] = [:]
        func key(of id: String, via: String?) -> Data? {
            guard let via else { return founders[id] }
            return genuine[via].flatMap { $0.admin == id ? $0.key : nil }
        }
        var left = (additions + withdrawals.map(\.addition)).filter { entry in
            guard let nonce = entry.body["nonce"] as? String, nonce.utf8.count == 32,
                  nonce.utf8.allSatisfy({ (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0) }),
                  (try? P256.Signing.PublicKey(derRepresentation: entry.key)) != nil
            else { return false }
            return MeshMemberID.derive(.computer, spki: entry.key) == entry.admin && founders[entry.admin] == nil
        }
        var before = -1
        while left.count != before {
            before = left.count
            left = left.filter { entry in
                if genuine[entry.hash] != nil { return false }
                guard let maker = key(of: entry.by, via: entry.via) else { return true }
                if MeshCertificates.verifyES256(spki: maker, object: entry.body, sig: entry.sig) { genuine[entry.hash] = entry }
                return false
            }
        }

        // The additions that count: each hangs from a founding admin or from another that counts.
        let withdrawn = Set(withdrawals.map(\.addition.hash))
        let gone = Set(try revoked.compactMap { try Self.optionalText($0["id"]) })
        func counting(without withdrawn: Set<String>) -> Set<String> {
            var counting = Set<String>(), before = -1
            while counting.count != before {
                before = counting.count
                for (hash, entry) in genuine where !withdrawn.contains(hash) && !gone.contains(entry.admin) {
                    if entry.via.map(counting.contains) ?? true { counting.insert(hash) }
                }
            }
            return counting
        }
        let current = counting(without: withdrawn)
        guard Set(additions.map(\.hash)).count == additions.count, withdrawn.count == withdrawals.count,
              additions.allSatisfy({ current.contains($0.hash) })
        else { throw Failure.unfounded }

        // A maker's word holds while its own addition counts, or when it withdrew that itself.
        var standing: [String: Bool] = [:]
        func stands(_ via: String?) -> Bool {
            guard let via else { return true }
            if let known = standing[via] { return known }
            let itself = withdrawals.contains { $0.via == via && $0.addition.hash == via }
            let stands = current.contains(via) || (itself && counting(without: withdrawn.subtracting([via])).contains(via))
            standing[via] = stands
            return stands
        }
        for entry in withdrawals {
            let body = statement("pu-admin-withdraw/1", ["addition": entry.addition.hash], by: entry.by, via: entry.via)
            guard let maker = key(of: entry.by, via: entry.via), stands(entry.via),
                  MeshCertificates.verifyES256(spki: maker, object: body, sig: entry.sig)
            else { throw Failure.unvouched }
        }
        for entry in revoked {
            let by = try Self.text(entry["by"]), via = try Self.optionalText(entry["via"])
            let body = statement("pu-revoke/1", ["id": entry["id"] ?? NSNull(), "cert_serial": entry["cert_serial"] ?? NSNull(),
                                                 "at": entry["at"] ?? NSNull(), "reason": entry["reason"] ?? NSNull()], by: by, via: via)
            guard let maker = key(of: by, via: via), stands(via),
                  MeshCertificates.verifyES256(spki: maker, object: body, sig: try Self.text(entry["sig"]))
            else { throw Failure.unvouched }
        }
        admins = Set(founders.keys).union(current.compactMap { genuine[$0]?.admin })
        var signers = founders
        for (hash, entry) in genuine where stands(hash) { signers[entry.admin] = entry.key }
        self.signers = signers
    }

    private static func isNull(_ value: Any?) -> Bool { value == nil || value is NSNull }

    private static func objects(_ value: Any?) throws -> [[String: Any]] {
        if isNull(value) { return [] }
        guard let list = value as? [[String: Any]] else { throw Failure.malformed }
        return list
    }

    private static func text(_ value: Any?) throws -> String {
        guard let text = value as? String else { throw Failure.malformed }
        return text
    }

    private static func optionalText(_ value: Any?) throws -> String? {
        isNull(value) ? nil : try text(value)
    }
}

// MARK: - A minimal X.509 reader

/// The fields of an X.509 certificate the mesh checks; the signature itself is checked by SecTrust.
nonisolated struct X509 {
    let serialHex: String
    let notBefore: Int64
    let notAfter: Int64
    let commonName: String?
    /// The SubjectPublicKeyInfo, whole DER.
    let spki: Data
    let uris: [String]
    let extendedKeyUsages: [String]
    /// B2's Secure Enclave key extension (ruling 34).
    let enclave: Enclave

    enum Enclave: Equatable {
        case absent
        /// The extension's SPKI: one DER SubjectPublicKeyInfo of a P-256 key, nothing after it.
        case present(Data)
        /// The extension is there but isn't one P-256 SPKI, or appears twice.
        case malformed
    }

    /// OID 2.25.31565491684413047661678529808063948213 (ruling 34), compared as its content bytes:
    /// its UUID arc is past what `oid(_:)` decodes.
    static let enclaveSPKIOID: [UInt8] = [0x69, 0xAF, 0xBF, 0xA5, 0xB9, 0xB0, 0x8A, 0xD2, 0xA4, 0xFB, 0xB7, 0xC5, 0xC0,
                                          0xDB, 0xA6, 0xA5, 0xF9, 0xCB, 0x35]

    init?(der: Data) {
        var reader = DERReader(Array(der))
        guard let certificate = reader.read(tag: 0x30) else { return nil }
        var cert = DERReader(certificate.body)
        guard let tbs = cert.read(tag: 0x30) else { return nil }
        var fields = DERReader(tbs.body)
        if fields.peek == 0xA0 { _ = fields.read() }  // version
        guard let serial = fields.read(tag: 0x02), fields.read(tag: 0x30) != nil,  // signature algorithm
              fields.read(tag: 0x30) != nil,  // issuer
              let validity = fields.read(tag: 0x30), let subject = fields.read(tag: 0x30),
              let spki = fields.read(tag: 0x30)
        else { return nil }
        var times = DERReader(validity.body)
        guard let start = times.read().flatMap(Self.time), let end = times.read().flatMap(Self.time) else { return nil }
        serialHex = serial.body.map { String(format: "%02x", $0) }.joined()
        notBefore = start
        notAfter = end
        self.spki = Data(spki.whole)
        commonName = Self.commonName(subject.body)
        var uris: [String] = [], usages: [String] = []
        var enclave = Enclave.absent
        while let element = fields.read() {
            guard element.tag == 0xA3 else { continue }  // extensions
            var wrapper = DERReader(element.body)
            guard let list = wrapper.read(tag: 0x30) else { return nil }
            var extensions = DERReader(list.body)
            while let ext = extensions.read(tag: 0x30) {
                var parts = DERReader(ext.body)
                guard let oid = parts.read(tag: 0x06) else { return nil }
                if parts.peek == 0x01 { _ = parts.read() }  // critical
                guard let value = parts.read(tag: 0x04) else { return nil }
                var inner = DERReader(value.body)
                if oid.body == Self.enclaveSPKIOID {
                    if enclave != .absent { enclave = .malformed; continue }
                    let element = inner.read(tag: 0x30)
                    let spki = element.map { Data($0.whole) }
                    if let spki, inner.peek == nil, spki.count == 91, MeshMemberID.p256SPKI(x963: spki.suffix(65)) == spki {
                        enclave = .present(spki)
                    } else {
                        enclave = .malformed
                    }
                    continue
                }
                switch Self.oid(oid.body) {
                case "2.5.29.17":  // subjectAltName
                    guard let names = inner.read(tag: 0x30) else { return nil }
                    var list = DERReader(names.body)
                    while let name = list.read() {
                        // [6] uniformResourceIdentifier; DNS names and the rest are not checked here.
                        if name.tag == 0x86 { uris.append(String(decoding: name.body, as: UTF8.self)) }
                    }
                case "2.5.29.37":  // extKeyUsage
                    guard let purposes = inner.read(tag: 0x30) else { return nil }
                    var list = DERReader(purposes.body)
                    while let purpose = list.read(tag: 0x06) { usages.append(Self.oid(purpose.body)) }
                default: break
                }
            }
        }
        self.uris = uris
        extendedKeyUsages = usages
        self.enclave = enclave
    }

    private static func commonName(_ name: [UInt8]) -> String? {
        var sets = DERReader(name)
        while let set = sets.read(tag: 0x31) {
            var attributes = DERReader(set.body)
            while let attribute = attributes.read(tag: 0x30) {
                var parts = DERReader(attribute.body)
                if let oid = parts.read(tag: 0x06), Self.oid(oid.body) == "2.5.4.3", let value = parts.read() {
                    return String(decoding: value.body, as: UTF8.self)
                }
            }
        }
        return nil
    }

    static func oid(_ bytes: [UInt8]) -> String {
        guard let first = bytes.first else { return "" }
        var parts = [Int(first) / 40, Int(first) % 40], value = 0
        for byte in bytes.dropFirst() {
            // An arc past 2^56 is no OID the mesh checks; refuse it rather than wrap.
            guard value < 1 << 56 else { return "" }
            value = (value << 7) | Int(byte & 0x7F)
            if byte & 0x80 == 0 { parts.append(value); value = 0 }
        }
        return parts.map(String.init).joined(separator: ".")
    }

    /// UTCTime (`YYMMDDHHMMSSZ`, 1950–2049) or GeneralizedTime (`YYYYMMDDHHMMSSZ`), as Unix seconds.
    private static func time(_ element: DERReader.Element) -> Int64? {
        // Bytes, not Characters: ASCII digits only, then a `Z`. Unicode digits ("１", "٣", "²")
        // are refused here rather than read.
        let bytes = element.body
        guard bytes.last == UInt8(ascii: "Z") else { return nil }
        var n = bytes.dropLast().map { Int($0) - 0x30 }
        guard n.allSatisfy({ (0...9).contains($0) }) else { return nil }
        switch (element.tag, n.count) {
        case (0x17, 12): n = (n[0] * 10 + n[1] < 50 ? [2, 0] : [1, 9]) + n  // UTCTime: 1950–2049
        case (0x18, 14): break
        default: return nil
        }
        func value(_ at: Int, _ count: Int) -> Int { n[at..<(at + count)].reduce(0) { $0 * 10 + $1 } }
        let (month, day, hour, minute, second) = (value(4, 2), value(6, 2), value(8, 2), value(10, 2), value(12, 2))
        guard (1...12).contains(month), (1...31).contains(day), hour < 24, minute < 60, second < 60 else { return nil }
        var components = DateComponents()
        (components.year, components.month, components.day) = (value(0, 4), month, day)
        (components.hour, components.minute, components.second) = (hour, minute, second)
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0) ?? calendar.timeZone
        // A day past the month's end (31 April) rolls over in `date(from:)`; refuse it instead.
        guard let date = calendar.date(from: components), calendar.component(.day, from: date) == day,
              let seconds = Int64(exactly: date.timeIntervalSince1970.rounded())
        else { return nil }
        return seconds
    }
}

/// Reads DER TLVs (definite lengths only, as DER requires).
nonisolated struct DERReader {
    struct Element {
        let tag: UInt8
        let body: [UInt8]
        /// The TLV, tag and length included.
        let whole: [UInt8]
    }

    private let bytes: [UInt8]
    private var offset = 0

    init(_ bytes: [UInt8]) { self.bytes = bytes }

    var peek: UInt8? { offset < bytes.count ? bytes[offset] : nil }

    mutating func read(tag: UInt8) -> Element? {
        guard peek == tag else { return nil }
        return read()
    }

    mutating func read() -> Element? {
        let start = offset
        guard offset + 2 <= bytes.count else { return nil }
        let tag = bytes[offset]
        var length = Int(bytes[offset + 1])
        offset += 2
        if length & 0x80 != 0 {
            let count = length & 0x7F
            guard (1...4).contains(count), offset + count <= bytes.count else { return nil }
            length = bytes[offset..<(offset + count)].reduce(0) { $0 << 8 | Int($1) }
            offset += count
        }
        guard length >= 0, offset + length <= bytes.count else { return nil }
        let body = Array(bytes[offset..<(offset + length)])
        offset += length
        return Element(tag: tag, body: body, whole: Array(bytes[start..<offset]))
    }
}

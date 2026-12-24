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
        json += Data(",\"sig\":\(MeshJSON.quoted(try tls.sign(canonical).base64EncodedString()))".utf8)
        // Beside the signatures (pu-core's `SignedJoinRequest.features`): this app reads policies
        // that name added admins. Without it a mesh that has any refuses the join.
        json += Data(",\"features\":[\"admins_added\"]}".utf8)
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
    /// this mesh; its signer in that set, or added by one (`MeshAdminRules`), and its signature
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
        guard let epoch = MeshJSON.integer(set["epoch"]), let rules = MeshAdminRules(set: set, meshID: meshID)
        else { return .failure(.policy("the admin set is malformed")) }
        let allowed: Set<String>, signerKey: Data
        do {
            (allowed, signerKey) = try rules.check(policy, signer: signer)
        } catch MeshAdminRules.Failure.notAnAdmin {
            return .failure(.policy("\(signer) is not an admin"))
        } catch {
            return .failure(.policy("its list of admins doesn't check out"))
        }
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
        // Each admin listed once, as a computer, and nobody else marked.
        let marked = roster.filter { $0["admin"] as? Bool == true }
        guard marked.count == allowed.count, marked.allSatisfy({ $0["kind"] as? String == "computer" }),
              Set(marked.compactMap { $0["id"] as? String }) == allowed,
              roster.filter({ ($0["id"] as? String).map(allowed.contains) ?? false }).count == allowed.count
        else { return .failure(.policy("the roster's admins are not the admin set's")) }
        guard roster.contains(where: {
            $0["id"] as? String == member.memberID && $0["kind"] as? String == "device"
                && $0["cert_serial"] as? String == member.serial
        }) else { return .failure(.policy("the roster doesn't list this device")) }
        let revoked = policy["revoked"] as? [[String: Any]] ?? []
        let adminSerials = Set(roster.filter { $0["admin"] as? Bool == true }.compactMap { $0["cert_serial"] as? String })
        guard !revoked.contains(where: { entry in
            (entry["id"] as? String).map { rules.founders[$0] != nil } == true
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

// MARK: - Admins a founding admin made

/// The rules for admins the recovery key didn't sign, as `pu_core::mesh::admins` has them: a founding
/// admin makes a machine one, any admin undoes that or revokes the machine, and each entry is signed
/// by the admin that made it. `check` judges one policy, `merge` what a device holds after another.
nonisolated struct MeshAdminRules {
    enum Failure: Error { case malformed, unfounded, unvouched, notAnAdmin }

    /// As `pu_core`'s: additions, withdrawals and revocations kept beside a policy, revocations of one
    /// added admin in a policy and as many beside it, the longest reason and ID of one, and the largest
    /// policy an added and a founding admin may sign.
    private static let addedBeside = 128, withdrawnBeside = 192, revokedBeside = 512
    private static let eachLimit = 128, reasonLimit = 256, idLimit = 64
    private static let addedPolicyLimit = 256 * 1024, foundingPolicyLimit = 512 * 1024
    /// How high a founding admin may set the version past a device that is further behind.
    static let foundingReach: Int64 = 1 << 40

    struct Addition {
        let hash: String
        let admin: String
        let key: Data
        let by: String
        let body: [String: Any]
        let sig: String
        let entry: [String: Any]
        var nonce: String { body["nonce"] as? String ?? "" }
    }

    struct Withdrawal {
        let addition: Addition
        let by: String
        /// The hash of the addition that makes `by` an admin; nil for a founding one.
        let via: String?
        let sig: String
        let entry: [String: Any]
    }

    struct Removal {
        let id: String?
        let serial: String?
        let at: Int64
        let reason: String
        let by: String?
        let via: String?
        let sig: String?

        init(_ entry: [String: Any]) throws {
            id = try MeshAdminRules.optionalText(entry["id"])
            serial = try MeshAdminRules.optionalText(entry["cert_serial"])
            guard let at = entry["at"].flatMap(MeshJSON.integer) else { throw Failure.malformed }
            self.at = at
            reason = try MeshAdminRules.text(entry["reason"])
            by = try MeshAdminRules.optionalText(entry["by"])
            via = try MeshAdminRules.optionalText(entry["via"])
            sig = try MeshAdminRules.optionalText(entry["sig"])
        }

        func same(_ other: Removal) -> Bool {
            id == other.id && serial == other.serial && at == other.at && reason == other.reason
        }

        /// The same, vouched for by nobody.
        var unsigned: [String: Any] {
            ["id": id ?? NSNull(), "cert_serial": serial ?? NSNull(), "at": at, "reason": reason]
        }

        var entry: [String: Any] {
            var entry = unsigned
            if let by { entry["by"] = by }
            if let via { entry["via"] = via }
            if let sig { entry["sig"] = sig }
            return entry
        }
    }

    struct Entries {
        var added: [Addition] = []
        var withdrawn: [Withdrawal] = []
        var revoked: [Removal] = []
        /// Machines whose revocation is carried here from an earlier admin set: it ends their roles, and
        /// proves nothing to others.
        var carried: Set<String> = []
        var additions: [Addition] { added + withdrawn.map(\.addition) }
        var ended: Ended {
            Ended(withdrawn: Set(withdrawn.map(\.addition.hash)), revoked: carried.union(revoked.compactMap(\.id)))
        }
    }

    struct Ended {
        var withdrawn: Set<String>
        var revoked: Set<String>
    }

    typealias Pool = [String: Addition]

    let meshID: String
    /// The founding admins' keys, whom the recovery key signed, and the hash of their set.
    let founders: [String: Data]
    let setHash: String

    /// The rules of a verified `envelope`'s admin set.
    init?(envelope: Data) {
        guard let object = (try? JSONSerialization.jsonObject(with: envelope)) as? [String: Any],
              let set = (object["admins"] as? [String: Any])?["set"] as? [String: Any],
              let meshID = set["mesh_id"] as? String
        else { return nil }
        self.init(set: set, meshID: meshID)
    }

    init?(set: [String: Any], meshID: String) {
        guard let entries = set["admins"] as? [[String: Any]], !entries.isEmpty, let bytes = try? MeshJSON.canonical(set)
        else { return nil }
        var founders: [String: Data] = [:]
        for entry in entries {
            guard let id = entry["id"] as? String, let spki = (entry["spki"] as? String).flatMap({ Data(base64Encoded: $0) }),
                  (try? P256.Signing.PublicKey(derRepresentation: spki)) != nil,
                  MeshMemberID.derive(.computer, spki: spki) == id
            else { return nil }
            founders[id] = spki
        }
        self.meshID = meshID
        self.founders = founders
        setHash = MeshCertificates.hexSHA256(bytes)
    }

    /// The entries of a policy, or of what is held beside one.
    func entries(of object: [String: Any]) throws -> Entries {
        Entries(added: try Self.objects(object["admins_added"]).map(addition),
                withdrawn: try Self.objects(object["admins_withdrawn"]).map { entry in
                    guard let undone = entry["addition"] as? [String: Any] else { throw Failure.malformed }
                    return Withdrawal(addition: try addition(undone), by: try Self.text(entry["by"]),
                                      via: try Self.optionalText(entry["via"]), sig: try Self.text(entry["sig"]), entry: entry)
                },
                revoked: try Self.objects(object["revoked"]).map(Removal.init))
    }

    /// The admins of `policy`, founding and added, and `signer`'s key, when every entry holds and
    /// `signer` may sign it (`Founders::check`).
    func check(_ policy: [String: Any], signer: String) throws -> (admins: Set<String>, key: Data) {
        let entries = try entries(of: policy)
        guard !entries.added.isEmpty || !entries.withdrawn.isEmpty else {
            // Founding admins only: the signature on the policy is enough.
            guard entries.revoked.allSatisfy({ $0.by == nil && $0.via == nil && $0.sig == nil }) else { throw Failure.unvouched }
            guard let key = founders[signer] else { throw Failure.notAnAdmin }
            return (Set(founders.keys), key)
        }
        let pool = pool(entries.additions), counting = counting(pool, entries.ended)
        let hashes = entries.added.map(\.hash)
        guard Set(hashes).count == hashes.count, counting.isSuperset(of: hashes) else { throw Failure.unfounded }
        var proofs = Set<[String?]>()
        for entry in entries.withdrawn {
            guard withdrew(pool, entry), stands(pool, entries, entry.via),
                  proofs.insert([entry.addition.hash, entry.by, entry.via]).inserted
            else { throw Failure.unvouched }
        }
        for entry in entries.revoked {
            guard revoked(pool, entry), stands(pool, entries, entry.via) else { throw Failure.unvouched }
        }
        guard let key = founders[signer]
            ?? pool.values.first(where: { $0.admin == signer && stands(pool, entries, $0.hash) })?.key
        else { throw Failure.notAnAdmin }
        return (Set(founders.keys).union(counting.compactMap { pool[$0]?.admin }), key)
    }

    /// The additions a founding admin signed, by hash.
    func pool(_ additions: [Addition]) -> Pool {
        var pool: Pool = [:]
        for entry in additions where pool[entry.hash] == nil {
            guard entry.nonce.utf8.count == 32,
                  entry.nonce.utf8.allSatisfy({ (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0) }),
                  founders[entry.admin] == nil, let maker = founders[entry.by],
                  (try? P256.Signing.PublicKey(derRepresentation: entry.key)) != nil,
                  MeshMemberID.derive(.computer, spki: entry.key) == entry.admin,
                  MeshCertificates.verifyES256(spki: maker, object: entry.body, sig: entry.sig)
            else { continue }
            pool[entry.hash] = entry
        }
        return pool
    }

    func counting(_ pool: Pool, _ ended: Ended) -> Set<String> {
        Set(pool.filter { !ended.withdrawn.contains($0.key) && !ended.revoked.contains($0.value.admin) }.keys)
    }

    /// Whether the word of an admin by `via` holds with `entries`: it is one still, or it ended that
    /// role itself (the last policy it signs).
    func stands(_ pool: Pool, _ entries: Entries, _ via: String?) -> Bool {
        guard let via else { return true }
        var ended = entries.ended
        if entries.withdrawn.contains(where: { $0.via == via && $0.addition.hash == via }) { ended.withdrawn.remove(via) }
        return counting(pool, ended).contains(via)
    }

    /// Whether `id` may sign a policy with `entries`.
    func maySign(_ pool: Pool, _ entries: Entries, _ id: String) -> Bool {
        founders[id] != nil || pool.values.contains { $0.admin == id && stands(pool, entries, $0.hash) }
    }

    private func key(_ pool: Pool, _ id: String, _ via: String?) -> Data? {
        guard let via else { return founders[id] }
        return pool[via].flatMap { $0.admin == id ? $0.key : nil }
    }

    /// Whether a withdrawal is its maker's, and of an addition a founding admin made.
    private func withdrew(_ pool: Pool, _ entry: Withdrawal) -> Bool {
        guard pool[entry.addition.hash] != nil, let maker = key(pool, entry.by, entry.via) else { return false }
        let body = statement("pu-admin-withdraw/1", ["addition": entry.addition.hash], by: entry.by, via: entry.via)
        return MeshCertificates.verifyES256(spki: maker, object: body, sig: entry.sig)
    }

    /// Whether a revocation is its maker's. A signed one is of a machine, by its ID alone, never a
    /// founding admin; only a founding admin signs one of a certificate.
    private func revoked(_ pool: Pool, _ entry: Removal) -> Bool {
        let named = if let id = entry.id { entry.serial == nil && founders[id] == nil } else { entry.serial != nil && entry.via == nil }
        guard named, (entry.id ?? entry.serial ?? "").utf8.count <= Self.idLimit,
              let reason = try? MeshJSON.canonical([entry.reason]), reason.count - 4 <= Self.reasonLimit, let by = entry.by, let sig = entry.sig,
              let maker = key(pool, by, entry.via)
        else { return false }
        return MeshCertificates.verifyES256(spki: maker, object: statement("pu-revoke/1", entry.unsigned, by: by, via: entry.via), sig: sig)
    }

    /// What is in force after a device holding `held` hears `incoming` (`Founders::merge`): founding
    /// admins' removals first, then those held whose maker no founding admin stopped, then new ones
    /// whose maker is an admin here. What `held` carries ends roles from the start.
    func merge(_ held: Entries, _ incoming: Entries) -> (pool: Pool, taken: Entries) {
        let pool = pool(held.additions + incoming.additions)
        var taken = Entries(carried: held.carried)
        collect(pool, &taken, held) { $0 == nil }
        collect(pool, &taken, incoming) { $0 == nil }
        let founding = counting(pool, taken.ended)
        collect(pool, &taken, held) { $0.map(founding.contains) ?? false }
        let here = counting(pool, taken.ended)
        collect(pool, &taken, incoming) { $0.map(here.contains) ?? false }
        return (pool, taken)
    }

    private func collect(_ pool: Pool, _ taken: inout Entries, _ entries: Entries, counts: (String?) -> Bool) {
        for entry in entries.withdrawn where counts(entry.via) && withdrew(pool, entry) {
            let hash = entry.addition.hash
            if taken.withdrawn.contains(where: {
                $0.addition.hash == hash && ($0.via == nil || ($0.by == entry.by && $0.via == entry.via))
            }) { continue }
            if entry.via == nil { taken.withdrawn.removeAll { $0.addition.hash == hash } }
            taken.withdrawn.append(entry)
        }
        for entry in entries.revoked {
            // One without a name is a founding admin's, whose signature on its policy was checked.
            let byPolicy = entry.by == nil && entry.id.map { founders[$0] == nil } ?? true
            guard byPolicy || (counts(entry.via) && revoked(pool, entry)) else { continue }
            func one(_ known: Removal) -> Bool { entry.id != nil && known.id == entry.id }
            if taken.revoked.contains(where: {
                ($0.same(entry) && $0.by == entry.by && $0.via == entry.via) || (entry.via != nil && $0.via == nil && one($0))
            }) { continue }
            if entry.via == nil { taken.revoked.removeAll { $0.via != nil && one($0) } }
            taken.revoked.append(entry)
        }
    }

    /// What of `taken` `policy` doesn't say, to hold beside it (`Founders::beyond`).
    func beyond(_ pool: Pool, _ taken: Entries, policy: [String: Any]) throws -> [String: Any] {
        let base = try entries(of: policy)
        let gone = Set(taken.revoked.filter { $0.via == nil }.compactMap(\.id))
        let withdrawn = Self.byTurns(taken.withdrawn.filter { entry in
            !gone.contains(entry.addition.admin) && !base.withdrawn.contains {
                $0.addition.hash == entry.addition.hash && ($0.via == nil || ($0.by == entry.by && $0.via == entry.via))
            }
        }.sorted { Self.before([$0.via, $0.addition.hash, $0.by], [$1.via, $1.addition.hash, $1.by]) }) { $0.via }.prefix(Self.withdrawnBeside)
        var each: [String: Int] = [:]
        let revoked = Self.byTurns(taken.revoked.filter { entry in
            entry.by != nil && !base.revoked.contains {
                ($0.same(entry) && $0.by == entry.by && $0.via == entry.via) || ($0.via == nil && Self.lists([$0], entry))
            }
        }.sorted { a, b in
            if (a.via, a.id, a.serial) == (b.via, b.id, b.serial), a.at != b.at { return a.at < b.at }
            return Self.before([a.via, a.id, a.serial, a.reason, a.by], [b.via, b.id, b.serial, b.reason, b.by])
        }.filter { entry in
            guard let via = entry.via else { return true }
            each[via, default: 0] += 1
            return each[via, default: 0] <= Self.eachLimit
        }) { $0.via }.prefix(Self.revokedBeside)
        let roster = Set(((policy["members"] as? [[String: Any]]) ?? []).filter { $0["kind"] as? String == "computer" }
            .compactMap { $0["id"] as? String })
        let ended = taken.ended
        // Those that count, those the removals here are made by, and those only an added admin's
        // removal ended: whoever signs that removal again has to know it ended a role.
        let removed = Set(taken.revoked.compactMap(\.id)).subtracting(gone)
        let wanted = counting(pool, ended).filter { pool[$0].map { roster.contains($0.admin) } ?? false }
            .union(pool.filter { removed.contains($0.value.admin) }.keys)
            .union(withdrawn.compactMap(\.via)).union(revoked.compactMap(\.via))
        let listed = Set(base.added.map(\.hash))
        let added = pool.keys.sorted().filter { wanted.contains($0) && !ended.withdrawn.contains($0) && !listed.contains($0) }
            .prefix(Self.addedBeside).compactMap { pool[$0]?.entry }
        var beside: [String: Any] = [:]
        if !added.isEmpty { beside["admins_added"] = added }
        if !withdrawn.isEmpty { beside["admins_withdrawn"] = withdrawn.map(\.entry) }
        if !revoked.isEmpty { beside["revoked"] = revoked.map(\.entry) }
        return beside
    }

    /// The entries in force with `envelope`: its policy's and, each on its own word, those beside it.
    func held(_ envelope: [String: Any]) throws -> Entries {
        var all = try entries(of: envelope["policy"] as? [String: Any] ?? [:])
        guard let object = envelope["beside"] else { return all }
        guard let object = object as? [String: Any] else { throw Failure.malformed }
        let beside = try entries(of: object)
        all.added += beside.added.prefix(Self.addedBeside)
        all.withdrawn += beside.withdrawn.prefix(Self.withdrawnBeside)
        all.revoked += beside.revoked.filter { $0.by != nil }.prefix(Self.revokedBeside)
        return all
    }

    /// Whether `policy` is no larger than `signer` may ask others to hold, in a mesh with added admins.
    func fits(_ policy: [String: Any], signer: String) -> Bool {
        guard policy["admins_added"] != nil || policy["admins_withdrawn"] != nil else { return true }
        let most = founders[signer] == nil ? Self.addedPolicyLimit : Self.foundingPolicyLimit
        var each: [String: Int] = [:]
        for entry in policy["revoked"] as? [[String: Any]] ?? [] {
            if let via = entry["via"] as? String { each[via, default: 0] += 1 }
        }
        return each.values.allSatisfy { $0 <= Self.eachLimit }
            && ((try? MeshJSON.canonical(policy))?.count).map { $0 <= most } ?? false
    }

    /// Whether `list` revokes the same as `entry`. One that names a machine and no certificate is of the
    /// machine for good, so it covers every other of that machine, signed or not.
    static func lists(_ list: [Removal], _ entry: Removal) -> Bool {
        list.contains { $0.same(entry) || ($0.id != nil && $0.serial == nil && $0.id == entry.id) }
    }

    private func addition(_ entry: [String: Any]) throws -> Addition {
        guard let admin = entry["admin"] as? [String: Any] else { throw Failure.malformed }
        let id = try Self.text(admin["id"]), spki = try Self.text(admin["spki"]), by = try Self.text(entry["by"])
        let body = statement("pu-admin-add/1", ["admin": ["id": id, "spki": spki], "nonce": try Self.text(entry["nonce"])], by: by)
        return Addition(hash: MeshCertificates.hexSHA256(try MeshJSON.canonical(body)), admin: id,
                        key: Data(base64Encoded: spki) ?? Data(), by: by, body: body, sig: try Self.text(entry["sig"]), entry: entry)
    }

    private func statement(_ type: String, _ fields: [String: Any], by: String, via: String? = nil) -> [String: Any] {
        var body = fields
        body["type"] = type
        body["mesh_id"] = meshID
        body["set"] = setHash
        body["by"] = by
        if let via { body["via"] = via }
        return body
    }

    /// `entries`, each maker's first, then each one's second, and so on: a limit on the whole leaves
    /// every maker its share. A founding admin's come first.
    private static func byTurns<T>(_ entries: [T], via: (T) -> String?) -> [T] {
        var each: [String: Int] = [:]
        let turns = entries.map { entry -> Int in
            guard let via = via(entry) else { return 0 }
            each[via, default: 0] += 1
            return each[via, default: 0]
        }
        return zip(turns, entries).enumerated()
            .sorted { ($0.element.0, $0.offset) < ($1.element.0, $1.offset) }.map(\.element.1)
    }

    /// Rust's order of two tuples of optional strings: none first, then by bytes.
    private static func before(_ a: [String?], _ b: [String?]) -> Bool {
        for (a, b) in zip(a, b) where a != b {
            guard let a else { return true }
            guard let b else { return false }
            return a.utf8.lexicographicallyPrecedes(b.utf8)
        }
        return false
    }

    /// A list left out is empty; one spelled out as null is malformed, as it is to `pu_core`.
    private static func objects(_ value: Any?) throws -> [[String: Any]] {
        guard let value else { return [] }
        guard let list = value as? [[String: Any]] else { throw Failure.malformed }
        return list
    }

    private static func text(_ value: Any?) throws -> String {
        guard let text = value as? String else { throw Failure.malformed }
        return text
    }

    private static func optionalText(_ value: Any?) throws -> String? {
        value == nil || value is NSNull ? nil : try text(value)
    }
}

/// Whom the mesh revoked, as a device enforces it: `envelope`'s policy, what is held beside it, and
/// the revocations `carried` over from an earlier admin set. A founding admin never is.
nonisolated struct MeshRevocations {
    var members: Set<String> = []
    var serials: Set<String> = []
    var founding: Set<String> = []
    var removals: [MeshAdminRules.Removal] = []

    init(envelope: Data, carried: [Data]) {
        let object = (try? JSONSerialization.jsonObject(with: envelope)) as? [String: Any] ?? [:]
        let rules = MeshAdminRules(envelope: envelope)
        if object["beside"] != nil, let rules, let held = try? rules.held(object) {
            removals = rules.merge(held, MeshAdminRules.Entries()).taken.revoked
        } else {
            let listed = (object["policy"] as? [String: Any])?["revoked"] as? [[String: Any]] ?? []
            removals = listed.compactMap { try? MeshAdminRules.Removal($0) }
        }
        for entry in carried {
            guard let entry = (try? JSONSerialization.jsonObject(with: entry)) as? [String: Any],
                  let entry = try? MeshAdminRules.Removal(entry), !MeshAdminRules.lists(removals, entry)
            else { continue }
            removals.append(entry)
        }
        founding = rules.map { Set($0.founders.keys) } ?? []
        members = Set(removals.compactMap(\.id)).subtracting(founding)
        serials = Set(removals.compactMap(\.serial))
    }

    func contains(member: String, serial: String) -> Bool {
        !founding.contains(member) && (members.contains(member) || serials.contains(serial))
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

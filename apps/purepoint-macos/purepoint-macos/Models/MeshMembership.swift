import Foundation

// What an enrolled iPhone or iPad keeps of its mesh (C45, C46; MESH-PHONE): the approval, the
// invite's routes to the computer that admitted it, and the last route each computer answered on.
// The keys and the certificate's keychain identity are `MeshDeviceKeychain`'s; this is the rest,
// read by the pairing screens and the device sessions on both. The iPhone and the iPad compile it.

/// The device's membership of one mesh, as stored after `join_approved`.
nonisolated struct MeshMembership: Codable, Equatable, Sendable {
    let meshID: String
    let memberID: String
    let memberCertDER: Data
    let rootCertDER: Data
    /// The verified policy envelope: the approval's, or a newer one a computer served (`policy_get`).
    private(set) var policyEnvelope: Data
    private(set) var policyVersion: Int64
    /// The computer that showed the invite, its roster name, and the invite's routes to it: the
    /// only direct addresses the device knows (the signed policy names no computer's addresses).
    let invitingComputer: String
    let invitingName: String
    let inviteEndpoints: [String]
    let inviteHub: [String]
    /// Per computer, the route its last session came over (C47: dialled first).
    var lastRoutes: [String: String] = [:]

    init(enrollment: MeshEnrollment, invite: MeshInvite) {
        meshID = enrollment.meshID
        memberID = enrollment.memberID
        memberCertDER = enrollment.memberCertDER
        rootCertDER = enrollment.rootCertDER
        policyEnvelope = enrollment.policyEnvelope
        policyVersion = enrollment.policyVersion
        invitingComputer = invite.computer
        invitingName = invite.name
        inviteEndpoints = invite.endpoints
        inviteHub = invite.hub
    }

    var enrollment: MeshEnrollment {
        MeshEnrollment(meshID: meshID, memberID: memberID, memberCertDER: memberCertDER, rootCertDER: rootCertDER,
                       policyEnvelope: policyEnvelope, policyVersion: policyVersion)
    }

    var trust: MeshDeviceTrust { MeshDeviceTrust(enrollment: enrollment) }

    /// Which key holds this device's identity, read from the certificate it was issued (ruling 34),
    /// never from the setting: the setting only chose it at enrolment.
    var keyMode: MeshKeyMode { MeshKeyMode(certificateDER: memberCertDER) }

    /// What ruling 28 has the person compare: the member ID's first 8 characters.
    var fingerprint: String { String(memberID.prefix(8)) }

    private var policy: [String: Any] {
        ((try? JSONSerialization.jsonObject(with: policyEnvelope)) as? [String: Any])?["policy"] as? [String: Any] ?? [:]
    }

    /// The mesh's name in the signed policy, when it has one.
    var meshName: String? { (policy["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } }

    /// The computers the signed policy lists and doesn't revoke, inviting computer first, then by name.
    var computers: [MeshComputer] {
        let policy = policy
        let revoked = policy["revoked"] as? [[String: Any]] ?? []
        let revokedIDs = Set(revoked.compactMap { $0["id"] as? String })
        let revokedSerials = Set(revoked.compactMap { $0["cert_serial"] as? String })
        let roster = (policy["members"] as? [[String: Any]] ?? []).compactMap { entry -> MeshComputer? in
            guard entry["kind"] as? String == "computer", let id = entry["id"] as? String, !revokedIDs.contains(id),
                  !revokedSerials.contains(entry["cert_serial"] as? String ?? "")
            else { return nil }
            let name = (entry["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? id
            return MeshComputer(id: id, name: name)
        }
        return roster.sorted {
            if ($0.id == invitingComputer) != ($1.id == invitingComputer) { return $0.id == invitingComputer }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    /// The hub addresses the signed policy names (C33), then the invite's, without repeats.
    var hubAddresses: [String] {
        var seen = Set<String>()
        return ((policy["hub_addresses"] as? [String] ?? []) + inviteHub).filter { seen.insert($0).inserted }
    }

    /// How to reach `computer` (C47): the invite's direct addresses for the computer that showed
    /// it, then the addresses the hub last reported for it (`learned`), the hub for every computer,
    /// and the route that last worked first.
    func routes(to computer: String, learned: [String] = []) -> MeshComputerRoutes {
        var seen = Set<String>()
        let direct = ((computer == invitingComputer ? inviteEndpoints : []) + learned).filter { seen.insert($0).inserted }
        return MeshComputerRoutes(direct: direct, hub: hubAddresses, preferred: lastRoutes[computer])
    }

    /// This membership holding `envelope` instead, when it passes C19 for this device: signed by the
    /// mesh root for this mesh, listing this device unrevoked, newer than the version held, and
    /// keeping every revocation the held policy makes (C46 "After joining").
    func adopting(policy envelope: Data, now: Int64) -> Result<MeshMembership, MeshCertificateFailure> {
        let rootSPKI: Data
        switch MeshCertificates.verifyRoot(rootCertDER, meshID: meshID) {
        case let .success(spki): rootSPKI = spki
        case let .failure(failure): return .failure(failure)
        }
        let member: MeshMemberCertificate
        switch MeshCertificates.verifySessionMember(root: rootCertDER, member: memberCertDER, meshID: meshID, now: now) {
        case let .success(checked): member = checked
        case let .failure(failure): return .failure(failure)
        }
        let version: Int64
        switch MeshCertificates.verifyPolicy(envelope, rootSPKI: rootSPKI, meshID: meshID, member: member) {
        case let .success(checked): version = checked
        case let .failure(failure): return .failure(failure)
        }
        guard version > policyVersion else { return .failure(.policy("it isn't newer than the policy this device holds")) }
        let kept = Self.revocations(in: envelope)
        guard Self.revocations(in: policyEnvelope).isSubset(of: kept) else { return .failure(.policy("it drops a revocation")) }
        var next = self
        next.policyEnvelope = envelope
        next.policyVersion = version
        return .success(next)
    }

    /// Each revocation in `envelope`'s policy, canonical so the same entry compares equal.
    private static func revocations(in envelope: Data) -> Set<Data> {
        let policy = ((try? JSONSerialization.jsonObject(with: envelope)) as? [String: Any])?["policy"] as? [String: Any]
        return Set((policy?["revoked"] as? [[String: Any]] ?? []).compactMap { try? MeshJSON.canonical($0) })
    }
}

nonisolated struct MeshComputer: Equatable, Hashable, Identifiable, Sendable {
    let id: String
    let name: String
}

nonisolated struct MeshComputerRoutes: Equatable, Sendable {
    let direct: [String]
    let hub: [String]
    let preferred: String?
    var isEmpty: Bool { direct.isEmpty && hub.isEmpty }
}

/// The key mode a device runs under (ruling 20), shown wherever its membership is.
nonisolated enum MeshKeyMode: Equatable, Sendable {
    /// Outcome A: the Secure Enclave key is the TLS key.
    case enclaveIdentity
    /// Outcome B2: a keychain TLS key, with a Secure Enclave proof on every session.
    case enclaveProof
    /// The certificate's extension can't be read; sessions will refuse it.
    case unreadable

    init(certificateDER: Data) {
        switch X509(der: certificateDER)?.enclave {
        case .absent?: self = .enclaveIdentity
        case .present?: self = .enclaveProof
        case .malformed?, nil: self = .unreadable
        }
    }

    init(provider: MeshKeyProvider) {
        switch provider {
        case .enclaveIdentity: self = .enclaveIdentity
        case .enclaveProof: self = .enclaveProof
        }
    }

    /// "A" or "B2", as rulings 20 and 34 name them.
    var code: String {
        switch self {
        case .enclaveIdentity: "A"
        case .enclaveProof: "B2"
        case .unreadable: "?"
        }
    }

    var label: String {
        switch self {
        case .enclaveIdentity: "Secure Enclave key (A)"
        case .enclaveProof: "Keychain key + Secure Enclave proof (B2)"
        case .unreadable: "Unreadable key mode"
        }
    }

    var detail: String {
        switch self {
        case .enclaveIdentity: "This device's identity key is in its Secure Enclave and is the key every session uses."
        case .enclaveProof: "Sessions use a key in this device's keychain, and its Secure Enclave key signs each one."
        case .unreadable: "This device's certificate names its Secure Enclave key in a form sessions refuse. Leave the mesh and join again."
        }
    }
}

/// What a session's hello says about the device's copy of the signed policy (C46 "After joining").
nonisolated enum MeshPolicyNotice: Equatable, Sendable {
    /// The computer holds version `theirs`, newer than this device's `ours`. Revocations since
    /// `ours` aren't applied here: a computer revoked since then still passes this device's check.
    case newer(ours: Int64, theirs: Int64)
    /// The computer served its newer policy and it failed this device's C19 check.
    case refused(ours: Int64, theirs: Int64, reason: String)

    init?(ours: Int64, theirs: Int64) {
        guard theirs > ours else { return nil }
        self = .newer(ours: ours, theirs: theirs)
    }

    var message: String {
        switch self {
        case let .newer(ours, theirs):
            "This computer has mesh policy v\(theirs); this device holds v\(ours). Computers revoked since v\(ours) "
                + "still pass this device's check until it gets the newer policy."
        case let .refused(ours, theirs, reason):
            "This computer's mesh policy v\(theirs) failed this device's check (\(reason)), so it keeps v\(ours). "
                + "Computers revoked since v\(ours) still pass this device's check."
        }
    }
}

/// Where the membership lives between runs.
nonisolated protocol MeshMembershipStore: Sendable {
    func load() throws -> MeshMembership?
    func save(_ membership: MeshMembership) throws
    func clear() throws
}

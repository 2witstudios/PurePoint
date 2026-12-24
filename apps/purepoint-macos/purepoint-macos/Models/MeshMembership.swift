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
    private(set) var policy: MeshPolicyRank
    /// Revocations (each its canonical JSON) a newer admin set's policy didn't list, still in force
    /// here with it (delta review N1, as `pu_core`'s `revoked.json`).
    private(set) var carried: [Data] = []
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
        policy = enrollment.policy
        invitingComputer = invite.computer
        invitingName = invite.name
        inviteEndpoints = invite.endpoints
        inviteHub = invite.hub
    }

    var enrollment: MeshEnrollment {
        MeshEnrollment(meshID: meshID, memberID: memberID, memberCertDER: memberCertDER, rootCertDER: rootCertDER,
                       policyEnvelope: policyEnvelope, policy: policy)
    }

    var trust: MeshDeviceTrust { MeshDeviceTrust(enrollment: enrollment, carried: carried) }

    /// Which key holds this device's identity, read from the certificate it was issued (ruling 34),
    /// never from the setting: the setting only chose it at enrolment.
    var keyMode: MeshKeyMode { MeshKeyMode(certificateDER: memberCertDER) }

    /// What ruling 28 has the person compare: the member ID's first 8 characters.
    var fingerprint: String { String(memberID.prefix(8)) }

    private var signedPolicy: [String: Any] {
        ((try? JSONSerialization.jsonObject(with: policyEnvelope)) as? [String: Any])?["policy"] as? [String: Any] ?? [:]
    }

    /// The mesh's name in the signed policy, when it has one.
    var meshName: String? { (signedPolicy["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } }

    /// The name the signed policy gives each member by its ID, computers and devices, this one included.
    var memberNames: [String: String] {
        let members = (signedPolicy["members"] as? [[String: Any]] ?? []).compactMap { entry -> (String, String)? in
            guard let id = entry["id"] as? String, let name = entry["name"] as? String else { return nil }
            return (id, name)
        }
        return Dictionary(members, uniquingKeysWith: { first, _ in first })
    }

    /// The computers the signed policy lists and doesn't revoke (nor a carried revocation), inviting
    /// computer first, then by name.
    var computers: [MeshComputer] {
        let policy = signedPolicy
        let revoked = MeshRevocations(envelope: policyEnvelope, carried: carried)
        let roster = (policy["members"] as? [[String: Any]] ?? []).compactMap { entry -> MeshComputer? in
            guard entry["kind"] as? String == "computer", let id = entry["id"] as? String,
                  !revoked.contains(member: id, serial: entry["cert_serial"] as? String ?? "")
            else { return nil }
            let name = (entry["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? id
            return MeshComputer(id: id, name: name)
        }
        return roster.sorted {
            if ($0.id == invitingComputer) != ($1.id == invitingComputer) { return $0.id == invitingComputer }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    /// The computer the signed policy names the mesh's hub, which keeps the project order.
    var hub: String? { signedPolicy["hub"] as? String }

    /// The admins in force, in roster order, as a machine's `mesh_status` lists them: with everything
    /// held beside the policy counted, whatever its roster marks.
    var admins: [MeshAdmin] {
        guard let rules = MeshAdminRules(envelope: policyEnvelope),
              let envelope = (try? JSONSerialization.jsonObject(with: policyEnvelope)) as? [String: Any],
              let held = try? rules.held(envelope)
        else { return [] }
        let (pool, taken) = rules.merge(held, MeshAdminRules.Entries())
        let counting = rules.counting(pool, taken.ended)
        let added = Dictionary(held.added.filter { counting.contains($0.hash) }.map { ($0.admin, $0.by) },
                               uniquingKeysWith: { first, _ in first })
        let listed = Set(computers.map(\.id))
        return (signedPolicy["members"] as? [[String: Any]] ?? []).compactMap { $0["id"] as? String }
            .filter(listed.contains).compactMap { id in
                if rules.founders[id] != nil { return MeshAdmin(memberId: id, founding: true) }
                return added[id].map { MeshAdmin(memberId: id, addedBy: $0) }
            }
    }

    /// The hub addresses the signed policy names (C33), then the invite's, without repeats.
    var hubAddresses: [String] {
        var seen = Set<String>()
        return ((signedPolicy["hub_addresses"] as? [String] ?? []) + inviteHub).filter { seen.insert($0).inserted }
    }

    /// How to reach `computer` (C47): the invite's direct addresses for the computer that showed
    /// it, then the addresses the hub last reported for it (`learned`), the hub for every computer,
    /// and the route that last worked first.
    func routes(to computer: String, learned: [String] = []) -> MeshComputerRoutes {
        var seen = Set<String>()
        let direct = ((computer == invitingComputer ? inviteEndpoints : []) + learned).filter { seen.insert($0).inserted }
        return MeshComputerRoutes(direct: direct, hub: hubAddresses, preferred: lastRoutes[computer])
    }

    /// This membership holding `envelope` instead, when it passes C19 for this device: signed under
    /// the mesh's admin set for this mesh, listing this device unrevoked, and next after the one held
    /// (C46 "After joining"; MESH-ISSUE.23), as `pu_core`'s `admins::take` and store apply it.
    ///
    /// Within an admin set the version rises, by at most `maxVersionStep` unless a founding admin
    /// signed it, and the signer is an admin with everything known here. Only when the policy itself
    /// ends the role of the one that signed the held policy does the version not matter. What the held
    /// one knew and this one doesn't is kept beside it. A newer admin set, which the recovery key
    /// signed, starts at most at that step and is held even when it lacks revocations held here: those
    /// are carried and stay in force, except one naming its admins (delta review N1).
    func adopting(policy envelope: Data, now: Int64) -> Result<MeshMembership, MeshCertificateFailure> {
        if case let .failure(failure) = MeshCertificates.verifyRoot(rootCertDER, meshID: meshID) { return .failure(failure) }
        let member: MeshMemberCertificate
        switch MeshCertificates.verifySessionMember(root: rootCertDER, member: memberCertDER, meshID: meshID, now: now) {
        case let .success(checked): member = checked
        case let .failure(failure): return .failure(failure)
        }
        let rank: MeshPolicyRank
        switch MeshCertificates.verifyPolicy(envelope, rootDER: rootCertDER, meshID: meshID, member: member) {
        case let .success(checked): rank = checked
        case let .failure(failure): return .failure(failure)
        }
        func object(_ data: Data) -> [String: Any] { (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:] }
        var incoming = object(envelope)
        let held = object(policyEnvelope)
        guard let rules = MeshAdminRules(envelope: envelope), let next = incoming["policy"] as? [String: Any],
              let signer = incoming["signer"] as? String, let theirs = try? rules.held(incoming),
              let own = try? rules.entries(of: next)
        else { return .failure(.policy("malformed envelope")) }
        guard rules.fits(next, signer: signer) else { return .failure(.policy("it is too large")) }
        guard rank.adminEpoch >= policy.adminEpoch else {
            return .failure(.policy("it isn't newer than the policy this device holds"))
        }
        let before = MeshRevocations(envelope: policyEnvelope, carried: carried).removals
        let merged: (pool: MeshAdminRules.Pool, taken: MeshAdminRules.Entries)
        let carrying: [MeshAdminRules.Removal]
        if rank.adminEpoch > policy.adminEpoch {
            guard rank.version <= MeshPolicyRank.maxVersionStep else {
                return .failure(.policy("a new admin set starts at version 1"))
            }
            merged = rules.merge(theirs, MeshAdminRules.Entries())
            let admins = Self.admins(in: next)
            carrying = before.filter { entry in
                !MeshAdminRules.lists(own.revoked, entry) && !admins.contains { $0.id == entry.id || $0.serial == entry.serial }
            }
        } else {
            guard MeshAdminRules(envelope: policyEnvelope)?.setHash == rules.setHash, var ours = try? rules.held(held),
                  let heldPolicy = held["policy"] as? [String: Any], let listed = try? rules.entries(of: heldPolicy).revoked
            else { return .failure(.policy("its admin set differs from the one this device holds")) }
            let carriedHere = carried.compactMap { try? MeshAdminRules.Removal(object($0)) }
            ours.carried = Set(carriedHere.compactMap(\.id))
            merged = rules.merge(ours, theirs)
            // The policy in which a machine ends its own role is the last it signs.
            let leftBefore = ours.withdrawn.contains { $0.by == signer && $0.addition.admin == signer }
                && rules.founders[signer] == nil
                && !rules.counting(merged.pool, merged.taken.ended).contains { merged.pool[$0]?.admin == signer }
            guard !leftBefore, rules.maySign(merged.pool, merged.taken, signer) else {
                return .failure(.policy("\(signer) is no admin any more"))
            }
            if rules.maySign(merged.pool, own, held["signer"] as? String ?? "") {
                guard rank > policy else { return .failure(.policy("it isn't newer than the policy this device holds")) }
                // Signed ones are kept beside the policy; one that isn't proves nothing there.
                guard listed.filter({ $0.by == nil }).allSatisfy({ MeshAdminRules.lists(own.revoked, $0) }) else {
                    return .failure(.policy("it drops a revocation"))
                }
            }
            let reached = rules.founders[signer] != nil && !(own.added.isEmpty && own.withdrawn.isEmpty)
                && rank.version <= MeshAdminRules.foundingReach
            guard reached || rank.version - policy.version <= MeshPolicyRank.maxVersionStep else {
                return .failure(.policy("its version jumps too far"))
            }
            carrying = carriedHere.filter { !MeshAdminRules.lists(own.revoked, $0) }
        }
        guard let beside = try? rules.beyond(merged.pool, merged.taken, policy: next) else {
            return .failure(.policy("malformed envelope"))
        }
        incoming["beside"] = beside.isEmpty ? nil : beside
        guard let bytes = try? JSONSerialization.data(withJSONObject: incoming) else { return .failure(.policy("malformed envelope")) }
        var adopted = self
        adopted.policyEnvelope = bytes
        adopted.policy = rank
        adopted.carried = carrying.compactMap { try? MeshJSON.canonical($0.unsigned) }.sorted { $0.lexicographicallyPrecedes($1) }
        return .success(adopted)
    }

    /// The admins `policy`'s roster names, with their certificate serials.
    private static func admins(in policy: [String: Any]) -> [(id: String?, serial: String?)] {
        (policy["members"] as? [[String: Any]] ?? []).filter { $0["admin"] as? Bool == true }
            .map { ($0["id"] as? String, $0["cert_serial"] as? String) }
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

/// What a session's hello says about the device's copy of the signed policy (C46 "After joining"),
/// ranking the two by (admin epoch, version) (MESH-ISSUE.23).
nonisolated enum MeshPolicyNotice: Equatable, Sendable {
    /// The computer holds `theirs`, newer than this device's `ours`. Revocations since `ours` aren't
    /// applied here: a computer revoked since then still passes this device's check.
    case newer(ours: MeshPolicyRank, theirs: MeshPolicyRank)
    /// The computer served its newer policy and it failed this device's C19 check.
    case refused(ours: MeshPolicyRank, theirs: MeshPolicyRank, reason: String)

    init?(ours: MeshPolicyRank, theirs: MeshPolicyRank) {
        guard theirs > ours else { return nil }
        self = .newer(ours: ours, theirs: theirs)
    }

    var message: String {
        switch self {
        case let .newer(ours, theirs):
            "This machine has mesh policy \(theirs); this device holds \(ours). Machines revoked since then "
                + "still pass this device's check until it gets the newer policy."
        case let .refused(ours, theirs, reason):
            "This machine's mesh policy \(theirs) failed this device's check (\(reason)), so it keeps \(ours). "
                + "Machines revoked since then still pass this device's check."
        }
    }
}

/// Where the membership lives between runs.
nonisolated protocol MeshMembershipStore: Sendable {
    func load() throws -> MeshMembership?
    func save(_ membership: MeshMembership) throws
    func clear() throws
}

import Foundation

// What a device trusts on a `pu-device/2` session (C45, C1): the check of the machine's certificate
// against the pinned root and the cached policy. The transport is in
// Services/MeshDeviceSession.swift. The iPhone and the iPad both compile this.

// MARK: - Trust: the pinned root and the cached policy

/// What the device trusts after enrolment: its mesh, the root it pinned, and the revocations in the
/// signed policy it holds (C19), with those it carries over from an earlier admin set. A session's
/// computer is checked against these alone, never the system roots.
nonisolated struct MeshDeviceTrust: Equatable, Sendable {
    let meshID: String
    let memberID: String
    let rootCertDER: Data
    let revokedMembers: Set<String>
    let revokedSerials: Set<String>
    let policy: MeshPolicyRank

    init(meshID: String, memberID: String, rootCertDER: Data, revokedMembers: Set<String> = [],
         revokedSerials: Set<String> = [], policy: MeshPolicyRank) {
        self.meshID = meshID
        self.memberID = memberID
        self.rootCertDER = rootCertDER
        self.revokedMembers = revokedMembers
        self.revokedSerials = revokedSerials
        self.policy = policy
    }

    /// The trust an approval gives: its policy envelope was verified against the pinned root when it
    /// was stored (`MeshCertificates.verifyBundle`), so only its revocations are read here, with the
    /// `carried` ones (each a revocation's canonical JSON) still in force from an earlier admin set.
    init(enrollment: MeshEnrollment, carried: [Data]) {
        let policy = ((try? JSONSerialization.jsonObject(with: enrollment.policyEnvelope)) as? [String: Any])?["policy"]
            as? [String: Any]
        let revoked = (policy?["revoked"] as? [[String: Any]] ?? [])
            + carried.compactMap { (try? JSONSerialization.jsonObject(with: $0)) as? [String: Any] }
        self.init(meshID: enrollment.meshID, memberID: enrollment.memberID, rootCertDER: enrollment.rootCertDER,
                  revokedMembers: Set(revoked.compactMap { $0["id"] as? String }),
                  revokedSerials: Set(revoked.compactMap { $0["cert_serial"] as? String }),
                  policy: enrollment.policy)
    }

    /// The computer's TLS chain on `pu-device/2` (C45): its leaf chains to the pinned root, carries
    /// both EKUs and the `pu://<mesh>/computer/<id>` binding, its key derives `computer`, it is valid
    /// with A2's leeway, and neither its ID nor its serial is revoked in the cached policy.
    func verifyComputer(chain: [Data], computer: String, now: Int64) -> Result<MeshMemberCertificate, MeshCertificateFailure> {
        guard let leaf = chain.first else { return .failure(.malformed) }
        return MeshCertificates.verifySessionMember(root: rootCertDER, member: leaf, meshID: meshID, now: now)
            .flatMap { member in
                guard member.kind == .computer, member.memberID == computer else { return .failure(.wrongComputer) }
                guard !revokedMembers.contains(member.memberID), !revokedSerials.contains(member.serial) else {
                    return .failure(.policy("this machine is revoked"))
                }
                return .success(member)
            }
    }
}

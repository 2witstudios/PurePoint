import Combine
import Foundation
import SwiftUI

// The iPhone's mesh (C45, C46; MESH-PHONE): its membership, and one `pu-device/1` session at a time
// to a computer in it. A session drives its own `AgentControlModel`, so the agent list and the
// terminals are the same screens the paired bridge shows, over the device bridge's ops
// (`permissions`, `agents`, `terminal.*`; #585). Point Guard chat isn't served on device sessions.

@MainActor final class PhoneMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    let agentControl: AgentControlModel
    private var forward: AnyCancellable?
    static let defaultsSuite = "dev.purepoint.mesh.agents"

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, agentControl: AgentControlModel? = nil) {
        // Its own defaults: the agent model keeps drafts, prompt recoveries and navigation as whole
        // dictionaries under fixed keys, which a second model on `.standard` would overwrite.
        let membership = membership ?? MeshMembershipModel()
        let agentControl = agentControl ?? AgentControlModel(defaults: UserDefaults(suiteName: Self.defaultsSuite)!)
        self.membership = membership
        self.agentControl = agentControl
        connection = MeshDeviceConnection(membership: membership)
        connection.onOpen = { channel, host in
            channel.onEvent = { bytes in
                // Receipts are the channel's; the rest are `permissions` and terminal events.
                guard case let .envelope(envelope)? = try? IncomingRecord.decode(bytes) else { return }
                agentControl.receive(envelope)
            }
            let request: AgentControlModel.Request = { [weak channel] op, fields in
                guard let channel, channel.isOpen else {
                    throw MobileError("The session to this computer ended. Reopen it from Devices.")
                }
                let seconds = Double(MobileRPCTiming.timeoutNanoseconds(for: op)) / 1_000_000_000
                let data = try await channel.request(op, fields: fields, timeout: seconds)
                return try JSONDecoder().decode(JSONValue.self, from: data)
            }
            agentControl.transport(host: host, connected: true, request: request)
        }
        connection.onEnd = { host in agentControl.transport(host: host, connected: false) }
        // The app root presents the computer's screen while one is chosen.
        forward = connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
    }

    func setForeground(_ active: Bool) {
        connection.setForeground(active)
        agentControl.setInventoryForeground(active)
    }
}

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

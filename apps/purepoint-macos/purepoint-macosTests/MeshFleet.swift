#if os(iOS)
import Foundation
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

// The mesh the iPhone's and the iPad's tests connect to.

/// A mesh of machines in memory. Each session is to one of them, and calls to the others come
/// through it as `MeshPeerCall`s, as the hub carries them.
nonisolated final class MeshFleet: @unchecked Sendable {
    /// The device's membership in memory.
    final class Store: MeshMembershipStore, MeshEnrollStateStore, @unchecked Sendable {
        private let lock = NSLock()
        private var value: MeshMembership?
        init(_ value: MeshMembership?) { self.value = value }
        func load() throws -> MeshMembership? { lock.withLock { value } }
        func save(_ membership: MeshMembership) throws { lock.withLock { value = membership } }
        func load() throws -> MeshEnrollState? { nil }
        func save(_ state: MeshEnrollState) throws {}
        func clear() throws { lock.withLock { value = nil } }
    }

    /// A time the device's certificate is good at.
    struct StoppedClock: MeshEnrollClock {
        func now() -> Int64 { X509(der: F.deviceCert)?.notBefore ?? 0 }
        func sleep(seconds: Double) async throws {}
    }

    typealias Frame = MuxDaemon.Frame
    static let studio = F.computer, laptop = "m-laptop"

    private let lock = NSLock()
    private var calls: [(member: String, request: Frame)] = []
    private var pipes: [MemoryPipe] = []
    private var subscribers: [MuxDaemon.Channel] = []
    private var refusals: [String: MeshDeviceDialer.Failure] = [:]
    private var dialled: [String] = []
    private var noPush: Set<String> = []
    private var off: Set<String> = []
    private var silent: Set<String> = []
    private var agents: [String: [String]] = [:]
    private var snapshot = ""
    private var projectOrder: [String]?
    private var others: [String: Frame] = [:]

    /// Dialling `member` fails so, until nil.
    func refuse(_ member: String, _ failure: MeshDeviceDialer.Failure?) { lock.withLock { refusals[member] = failure } }
    /// `member` grants this iPad everything but push.
    func withoutPush(_ member: String) { lock.withLock { _ = noPush.insert(member) } }
    /// The hub can't reach `member`: it is asleep, or off the hub.
    func turnOff(_ member: String) { lock.withLock { _ = off.insert(member) } }
    /// `member` answers nothing it is asked.
    func silence(_ member: String) { lock.withLock { _ = silent.insert(member) } }
    /// `member` has these agents, in one project.
    func run(_ ids: String..., on member: String) { lock.withLock { agents[member] = ids } }
    /// What a chat's subscription answers.
    func chat(_ json: String) { lock.withLock { snapshot = json } }

    /// What every machine answers a request of `kind`.
    func always(_ kind: String, _ answer: Frame) { lock.withLock { others[kind] = answer } }

    /// The hub's project order, and whether `studio`, the hub, lets this iPad have it (nil doesn't).
    var order: [String]? {
        get { lock.withLock { projectOrder } }
        set { lock.withLock { projectOrder = newValue } }
    }

    var dials: [String] { lock.withLock { dialled } }
    func requests(_ kind: String, to member: String) -> [Frame] {
        lock.withLock { calls }.filter { $0.member == member && $0.request["type"] as? String == kind }.map(\.request)
    }
    /// Sends `frame` to the open chat.
    func push(_ frame: Frame) { lock.withLock { subscribers }.forEach { $0.reply(frame) } }
    /// The open session's connection drops.
    func hangUp() { lock.withLock { pipes }.last?.finish() }

    func session(to member: String) async throws -> MeshDeviceSession {
        let failure = lock.withLock { () -> MeshDeviceDialer.Failure? in
            dialled.append(member)
            return refusals[member]
        }
        if let failure { throw failure }
        let pipe = MemoryPipe()
        lock.withLock { pipes.append(pipe) }
        let daemon = MuxDaemon.machine(
            on: pipe, hello: MuxDaemon.hello(machine: member, member: F.device, mesh: F.meshId), grants: grants(of: member)
        ) { [self] request, channel in
            if request["type"] as? String == "mesh_peer_call", let peer = request["member"] as? String,
                let inner = request["request"] as? Frame
            {
                if isOff(peer) {
                    channel.reply(["type": "error", "code": "PEER_UNREACHABLE", "message": "No route answered"])
                } else {
                    answer(inner, from: peer, on: channel)
                }
            } else {
                answer(request, from: member, on: channel)
            }
        }
        _ = daemon
        return try await MeshDeviceSession.start(
            DeviceMux.start(pipe), machine: member, trust: Self.membership().trust, route: "hub.example.net:7443")
    }

    private func grants(of member: String) -> Frame {
        var grants = MuxDaemon.control
        grants["push"] = lock.withLock { !noPush.contains(member) }
        return grants
    }

    private func isOff(_ member: String) -> Bool { lock.withLock { off.contains(member) } }

    private func answer(_ request: Frame, from member: String, on channel: MuxDaemon.Channel) {
        let kind = request["type"] as? String ?? ""
        let (isSilent, snapshot, agents) = lock.withLock {
            calls.append((member, request))
            return (silent.contains(member), self.snapshot, self.agents[member])
        }
        if isSilent { return }
        switch kind {
        case "health":
            channel.reply(["type": "health_report", "pid": 1, "uptime_seconds": 2, "protocol_version": 24, "projects": [String](), "agent_count": 0])
        case "device_grants": channel.reply(grants(of: member))
        case "inventory" where agents != nil:
            channel.reply([
                "type": "inventory", "complete": true, "worktrees": [Any](),
                "projects": [["project_root": "/repo", "name": "repo", "available": true] as Frame],
                "agents": (agents ?? []).map { id -> Frame in
                    ["id": id, "name": id, "agent_type": "claude", "state": "running", "project_root": "/repo", "cwd": "/repo",
                     "screen_aware": true, "phase": "input_ready"]
                },
            ])
        case "mesh_project_settings_get", "mesh_project_settings_update":
            guard member == Self.studio, order != nil else {
                return channel.reply(["type": "error", "code": "not_granted", "message": "", "detail": ["op": "projects", "member_id": member] as Frame])
            }
            if let change = request["change"] as? Frame { order = change["order"] as? [String] }
            channel.reply(["type": "project_settings_result", "settings": ["version": 1, "order": order ?? [], "projects": Frame()] as Frame])
        case "push_register", "push_unregister": channel.reply(["type": "ok"])
        case "conversation_subscribe":
            lock.withLock { subscribers.append(channel) }
            let value = (try? JSONSerialization.jsonObject(with: Data(snapshot.utf8))) ?? [String: Any]()
            channel.reply(["type": "conversation_subscribed", "snapshot": value])
        case "conversation_submit", "conversation_submit_steered":
            channel.reply(["type": "conversation_receipt", "agent_id": "ag-chat", "delivery": [
                "request_id": request["request_id"] ?? "", "message_id": "message", "turn_id": "t2", "state": "queued",
            ]])
        default:
            channel.reply(lock.withLock { others[kind] } ?? ["type": "error", "code": "PARSE_ERROR", "message": "Unsupported"])
        }
    }

    // MARK: The membership

    /// What the studio, the mesh's admin, signs: a machine it revoked is off the roster.
    static func policy(version: Int64 = 7, revoked: [String] = []) throws -> Data {
        let serial = X509(der: F.deviceCert)?.serialHex ?? ""
        let roster: [[String: Any]] = [
            ["id": studio, "kind": "computer", "name": "studio", "cert_serial": "0a", "admin": true],
            ["id": laptop, "kind": "computer", "name": "laptop", "cert_serial": "0b"],
            ["id": F.device, "kind": "device", "name": "ipad", "cert_serial": serial],
        ]
        return try F.envelope(policy: [
            "mesh_id": F.meshId, "version": version, "admin_epoch": 1, "name": "home",
            "hub": studio, "hub_addresses": ["hub.example.net:7443"],
            "revoked": revoked.map { ["id": $0, "at": 1, "reason": "lost"] },
            "members": roster.filter { !revoked.contains($0["id"] as? String ?? "") },
        ], epoch: 1)
    }

    static func membership() -> MeshMembership {
        MeshMembership(
            enrollment: MeshEnrollment(
                meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                policyEnvelope: (try? policy()) ?? Data(), policy: MeshPolicyRank(adminEpoch: 1, version: 7)),
            invite: MeshInvite(
                meshID: F.meshId, rootSHA256: "", computer: studio, name: "studio", endpoints: [], hub: [], token: "t",
                expiresAt: 0))
    }
}
#endif

import CryptoKit
import Foundation

// The device's side of C45 `pu-device/1` above TLS (MESH-PHONE; #585, rulings 20, 21, 24, 26): the
// check of the computer's certificate against the pinned root and the cached policy, the HTTP
// upgrade to the bridge's v1 WebSocket, its frames, and `device_hello`. The transport is in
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

    /// The computer's TLS chain on `pu-device/1` (C45): its leaf chains to the pinned root, carries
    /// both EKUs and the `pu://<mesh>/computer/<id>` binding, its key derives `computer`, it is valid
    /// with A2's leeway, and neither its ID nor its serial is revoked in the cached policy.
    func verifyComputer(chain: [Data], computer: String, now: Int64) -> Result<MeshMemberCertificate, MeshCertificateFailure> {
        guard let leaf = chain.first else { return .failure(.malformed) }
        return MeshCertificates.verifySessionMember(root: rootCertDER, member: leaf, meshID: meshID, now: now)
            .flatMap { member in
                guard member.kind == .computer, member.memberID == computer else { return .failure(.wrongComputer) }
                guard !revokedMembers.contains(member.memberID), !revokedSerials.contains(member.serial) else {
                    return .failure(.policy("this computer is revoked"))
                }
                return .success(member)
            }
    }
}

// MARK: - The upgrade (RFC 6455 §4)

nonisolated enum MeshDeviceUpgrade {
    static let alpn = "pu-device/1"
    static let path = "/v1"
    /// The longest response head the device reads before giving up on the upgrade.
    static let maxHead = 16 * 1024
    private static let acceptGUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    enum Outcome: Equatable, Sendable {
        /// `101 Switching Protocols` with the right accept; the bytes after the head are frames.
        case upgraded(rest: Data)
        /// Ruling 24: the bridge didn't take the session within 5 s. Try again later.
        case busy
        case refused(status: Int)
    }

    enum Failure: Error, Equatable { case malformed, badAccept, tooLong }

    /// `GET /v1` for `memberID`, with no `Authorization` (the certificate is the device) and no `Origin`.
    static func request(host: String, memberID: String, key: String) -> Data {
        Data(("GET \(path) HTTP/1.1\r\nHost: \(host)\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            + "Sec-WebSocket-Key: \(key)\r\nSec-WebSocket-Version: 13\r\nX-PointGuard-Client-ID: \(memberID)\r\n\r\n").utf8)
    }

    static func key(_ random: [UInt8]) -> String { Data(random).base64EncodedString() }

    static func accept(key: String) -> String {
        Data(Insecure.SHA1.hash(data: Data((key + acceptGUID).utf8))).base64EncodedString()
    }

    /// The response so far: nil while the head is incomplete (and under `maxHead`). A 503 is busy
    /// only once its whole body (by `Content-Length`) has arrived and says `PEER_BUSY`.
    static func parse(_ buffer: Data, key: String) throws -> Outcome? {
        guard let end = buffer.firstRange(of: Data("\r\n\r\n".utf8)) else {
            if buffer.count > maxHead { throw Failure.tooLong }
            return nil
        }
        guard let head = String(data: buffer[buffer.startIndex..<end.lowerBound], encoding: .utf8) else { throw Failure.malformed }
        var lines = head.components(separatedBy: "\r\n")
        let status = lines.removeFirst().split(separator: " ", maxSplits: 2)
        guard status.count >= 2, status[0].hasPrefix("HTTP/1."), let code = Int(status[1]), (100...599).contains(code) else {
            throw Failure.malformed
        }
        var headers: [String: String] = [:]
        for line in lines {
            guard let colon = line.firstIndex(of: ":") else { throw Failure.malformed }
            headers[line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()] =
                line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
        }
        let rest = Data(buffer[end.upperBound...])
        switch code {
        case 101:
            guard headers["upgrade"]?.lowercased() == "websocket",
                  headers["connection"]?.lowercased().split(separator: ",").contains(where: {
                      $0.trimmingCharacters(in: .whitespaces) == "upgrade"
                  }) == true
            else { throw Failure.malformed }
            guard headers["sec-websocket-accept"] == accept(key: key) else { throw Failure.badAccept }
            return .upgraded(rest: rest)
        case 503:
            guard let length = headers["content-length"].flatMap(Int.init), (0...maxHead).contains(length) else {
                return .refused(status: code)
            }
            if rest.count < length { return nil }
            let body = (try? JSONSerialization.jsonObject(with: rest.prefix(length))) as? [String: Any]
            return body?["code"] as? String == "PEER_BUSY" ? .busy : .refused(status: code)
        default:
            return .refused(status: code)
        }
    }
}

// MARK: - Frames (RFC 6455 §5)

nonisolated enum MeshWebSocketFrame {
    enum Opcode: UInt8, Sendable { case continuation = 0, text = 1, binary = 2, close = 8, ping = 9, pong = 10 }

    /// A client frame: final and masked (§5.3).
    static func encode(_ opcode: Opcode, _ payload: Data, mask: [UInt8]) -> Data {
        precondition(mask.count == 4)
        var frame = Data([0x80 | opcode.rawValue])
        switch payload.count {
        case ..<126: frame.append(0x80 | UInt8(payload.count))
        case ..<65536:
            frame.append(0x80 | 126)
            frame.append(contentsOf: [UInt8(payload.count >> 8), UInt8(payload.count & 0xFF)])
        default:
            frame.append(0x80 | 127)
            frame.append(contentsOf: (0..<8).reversed().map { UInt8((UInt64(payload.count) >> (8 * $0)) & 0xFF) })
        }
        frame.append(contentsOf: mask)
        frame.append(contentsOf: payload.enumerated().map { $0.element ^ mask[$0.offset % 4] })
        return frame
    }
}

/// What the device reads from the bridge: whole messages, with pings answered and fragments
/// joined. Server frames are never masked, control frames are final and at most 125 bytes, and a
/// message larger than `maxMessage` ends the session.
nonisolated struct MeshWebSocketReader: Sendable {
    enum Event: Equatable, Sendable {
        case text(String)
        case binary(Data)
        case ping(Data)
        case close(code: UInt16?)
    }

    enum Failure: Error, Equatable { case protocolError(String), tooLarge, notUTF8 }

    let maxMessage: Int
    private var buffer = Data()
    private var fragments: (opcode: MeshWebSocketFrame.Opcode, payload: Data)?

    init(maxMessage: Int = 4 << 20) { self.maxMessage = maxMessage }

    /// Adds `bytes` and returns every event they complete.
    mutating func feed(_ bytes: Data) throws -> [Event] {
        buffer += bytes
        var events: [Event] = []
        while let event = try next() { events.append(event) }
        return events
    }

    private mutating func next() throws -> Event? {
        while true {
            let bytes = [UInt8](buffer.prefix(14))
            guard bytes.count >= 2 else { return nil }
            let final = bytes[0] & 0x80 != 0
            guard bytes[0] & 0x70 == 0 else { throw Failure.protocolError("reserved bits set") }
            guard let opcode = MeshWebSocketFrame.Opcode(rawValue: bytes[0] & 0x0F) else {
                throw Failure.protocolError("unknown opcode")
            }
            guard bytes[1] & 0x80 == 0 else { throw Failure.protocolError("a masked server frame") }
            var length = UInt64(bytes[1] & 0x7F)
            var header = 2
            if length == 126 {
                guard bytes.count >= 4 else { return nil }
                length = UInt64(bytes[2]) << 8 | UInt64(bytes[3])
                header = 4
            } else if length == 127 {
                guard bytes.count >= 10 else { return nil }
                length = bytes[2..<10].reduce(0) { $0 << 8 | UInt64($1) }
                guard length >> 63 == 0 else { throw Failure.protocolError("length over 63 bits") }
                header = 10
            }
            let control = opcode.rawValue >= 8
            if control, !final || length > 125 { throw Failure.protocolError("a fragmented or long control frame") }
            guard length <= UInt64(maxMessage) else { throw Failure.tooLarge }
            guard buffer.count >= header + Int(length) else { return nil }
            let start = buffer.startIndex + header
            let payload = Data(buffer[start..<(start + Int(length))])
            buffer = Data(buffer[(start + Int(length))...])
            switch opcode {
            case .ping: return .ping(payload)
            case .pong: continue
            case .close:
                guard payload.count != 1 else { throw Failure.protocolError("a one-byte close") }
                return .close(code: payload.count >= 2 ? UInt16(payload[payload.startIndex]) << 8 | UInt16(payload[payload.startIndex + 1]) : nil)
            case .continuation:
                guard var pending = fragments else { throw Failure.protocolError("a continuation with nothing to continue") }
                guard pending.payload.count + payload.count <= maxMessage else { throw Failure.tooLarge }
                pending.payload += payload
                fragments = pending
                if final {
                    fragments = nil
                    return try message(pending.opcode, pending.payload)
                }
            case .text, .binary:
                guard fragments == nil else { throw Failure.protocolError("a new message inside a fragmented one") }
                if final { return try message(opcode, payload) }
                fragments = (opcode, payload)
            }
        }
    }

    private func message(_ opcode: MeshWebSocketFrame.Opcode, _ payload: Data) throws -> Event {
        guard opcode == .text else { return .binary(payload) }
        guard let text = String(data: payload, encoding: .utf8) else { throw Failure.notUTF8 }
        return .text(text)
    }
}

// MARK: - device_hello

/// The bridge's first event on a device session (C45).
nonisolated struct MeshDeviceHello: Equatable, Sendable {
    let features: [String]
    /// The computer's policy, by rank (`admin_epoch`, `policy_version`; MESH-ISSUE.23).
    let policy: MeshPolicyRank

    enum Failure: Error, Equatable { case notHello, unsupportedVersion, wrong(String) }

    /// The hello, when its IDs echo the TLS peer and this device: `member_id` is the device,
    /// `mesh_id` its mesh, `computer` the member the certificate check accepted.
    static func parse(_ text: String, trust: MeshDeviceTrust, computer: String) throws -> MeshDeviceHello {
        guard let object = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any],
              object["type"] as? String == "device_hello"
        else { throw Failure.notHello }
        guard (object["versions"] as? [Any])?.contains(where: { MeshJSON.integer($0) == 1 }) == true else {
            throw Failure.unsupportedVersion
        }
        guard object["member_id"] as? String == trust.memberID else { throw Failure.wrong("member_id") }
        guard object["mesh_id"] as? String == trust.meshID else { throw Failure.wrong("mesh_id") }
        guard object["computer"] as? String == computer else { throw Failure.wrong("computer") }
        guard let epoch = MeshJSON.integer(object["admin_epoch"]), epoch >= 1 else { throw Failure.wrong("admin_epoch") }
        guard let version = MeshJSON.integer(object["policy_version"]) else { throw Failure.wrong("policy_version") }
        return MeshDeviceHello(features: (object["features"] as? [Any] ?? []).compactMap { $0 as? String },
                               policy: MeshPolicyRank(adminEpoch: epoch, version: version))
    }
}

import Foundation

/// The device invite a computer shows as a QR code (C46, MESH-PHONE; Rev 2.8.1 ruling 8), the
/// Swift port of `pu_core::mesh::invite`. Both are checked against the shared table
/// `docs/reference/fixtures/mesh-invite/invites.json`; keep them identical. The iPhone and the iPad
/// both compile this file.
///
/// - The payload is compact JSON with its keys in C46's order: `type`, `version`, `mesh_id`,
///   `root_sha256`, `computer`, `name`, `endpoints`, `hub` (left out when empty), `token`,
///   `expires_at`. Unknown fields are refused.
/// - `token` is 32 random bytes in unpadded base64url (43 characters); `expires_at` is Unix seconds;
///   `root_sha256` is lowercase hex of SHA-256 over the root certificate's DER.
/// - Each endpoint is `host:port` passing the LANP address rule; hub entries are the signed
///   `hub_addresses` (C33), which may be public, so only their form is checked.
/// - An invite holds no key and no grant: the scan pins the root its hash names (C18), and the
///   computer still checks the token, once.
nonisolated struct MeshInvite: Equatable, Sendable {
    static let type = "pu-mesh-invite"
    static let version = 1
    /// How long an invite lives (C46: 5 minutes).
    static let ttlSeconds: Int64 = 300
    static let tokenBytes = 32

    let meshID: String
    let rootSHA256: String
    /// The member ID of the computer showing the invite (`m-…`).
    let computer: String
    /// That computer's roster name.
    let name: String
    let endpoints: [String]
    let hub: [String]
    let token: String
    let expiresAt: Int64

    /// Why an invite is refused. `rawValue` is the code the shared fixture names.
    enum Refusal: String, Error, Equatable, Sendable {
        case malformed, type, version, expired
        case rootHash = "root_sha256"
        case meshID = "mesh_id"
        case computer, name, token
        case noRoute = "no_route"
        case endpoint, hub

        /// What the scan sheet says.
        var message: String {
            switch self {
            case .malformed: "This isn't a PurePoint invite."
            case .type: "This isn't a PurePoint mesh invite."
            case .version: "This invite needs a newer PurePoint."
            case .expired: "This invite has expired. Show a new one on the computer."
            case .rootHash, .meshID, .computer, .token: "This invite is damaged. Show a new one on the computer."
            case .name: "The computer's name can't be used in a mesh. Rename the computer."
            case .noRoute: "This invite names no address to reach the computer."
            case .endpoint: "This invite names an address outside a private network."
            case .hub: "This invite's hub address is malformed."
            }
        }
    }

    private static let keys = ["type", "version", "mesh_id", "root_sha256", "computer", "name", "endpoints", "hub", "token",
                               "expires_at"]

    /// Read and check a scanned payload at `now` (Unix seconds).
    static func parse(_ text: String, now: Int64) -> Result<MeshInvite, Refusal> {
        decode(text).flatMap { invite in invite.refusal(now: now).map { .failure($0) } ?? .success(invite) }
    }

    /// An invite this device scanned and kept while its join is pending (`MeshEnrollState`): every
    /// check but the expiry, which only bounds the first dial.
    static func restore(_ text: String) -> MeshInvite? {
        guard case let .success(invite) = decode(text), invite.refusal(now: invite.expiresAt - 1) == nil else { return nil }
        return invite
    }

    /// The payload's fields, before any check but its shape.
    private static func decode(_ text: String) -> Result<MeshInvite, Refusal> {
        guard let data = text.data(using: .utf8),
              let value = try? JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
        else { return .failure(.malformed) }
        // The type and version first: a newer invite says so, rather than failing on a field this
        // build doesn't know.
        let object = value as? [String: Any]
        guard (object?["type"] as? String) == type else { return .failure(.type) }
        guard let object else { return .failure(.type) }
        // pu-core reads the version as a u32.
        guard let version = MeshJSON.integer(object["version"]), (0...Int64(UInt32.max)).contains(version) else {
            return .failure(.malformed)
        }
        guard version == Int64(Self.version) else { return .failure(.version) }
        guard Set(object.keys).isSubset(of: keys),
              let meshID = object["mesh_id"] as? String,
              let rootSHA256 = object["root_sha256"] as? String,
              let computer = object["computer"] as? String,
              let name = object["name"] as? String,
              let endpoints = strings(object["endpoints"]),
              let token = object["token"] as? String,
              let expiresAt = MeshJSON.integer(object["expires_at"]), expiresAt > Int64.min
        else { return .failure(.malformed) }
        var hub: [String] = []
        if let raw = object["hub"] {
            guard let list = strings(raw) else { return .failure(.malformed) }
            hub = list
        }
        return .success(MeshInvite(meshID: meshID, rootSHA256: rootSHA256, computer: computer, name: name,
                                   endpoints: endpoints, hub: hub, token: token, expiresAt: expiresAt))
    }

    /// Why this invite may not be used at `now`, or nil when it may.
    func refusal(now: Int64) -> Refusal? {
        // Compared without subtracting, so no pair of times can overflow.
        if now >= expiresAt || expiresAt > now.addingReportingOverflow(Self.ttlSeconds).partialValue { return .expired }
        if rootSHA256.utf8.count != 64 || !rootSHA256.utf8.allSatisfy({ (0x30...0x39).contains($0) || (0x61...0x66).contains($0) }) {
            return .rootHash
        }
        if !Self.isID(meshID, prefix: "x-") { return .meshID }
        if !Self.isID(computer, prefix: "m-") { return .computer }
        if MeshMemberName.problem(name) != nil { return .name }
        if Self.tokenBytes(token) == nil { return .token }
        if endpoints.isEmpty && hub.isEmpty { return .noRoute }
        for endpoint in endpoints {
            guard let host = Self.host(of: endpoint)?.host, MeshAddressRule.hostClass(host) != nil else { return .endpoint }
        }
        for address in hub where Self.host(of: address) == nil { return .hub }
        return nil
    }

    /// The QR payload: compact JSON, keys in C46's order, `hub` left out when empty.
    func encode() -> String {
        func list(_ items: [String]) -> String { "[" + items.map(MeshJSON.quoted).joined(separator: ",") + "]" }
        var fields = [
            "\"type\":\(MeshJSON.quoted(Self.type))", "\"version\":\(Self.version)",
            "\"mesh_id\":\(MeshJSON.quoted(meshID))", "\"root_sha256\":\(MeshJSON.quoted(rootSHA256))",
            "\"computer\":\(MeshJSON.quoted(computer))", "\"name\":\(MeshJSON.quoted(name))",
            "\"endpoints\":\(list(endpoints))",
        ]
        if !hub.isEmpty { fields.append("\"hub\":\(list(hub))") }
        fields += ["\"token\":\(MeshJSON.quoted(token))", "\"expires_at\":\(expiresAt)"]
        return "{" + fields.joined(separator: ",") + "}"
    }

    /// The SNI an enrolment dials with: the computer's own name in the mesh (C34).
    var serverName: String { "\(computer).mesh.pu" }

    // MARK: Fields

    /// `prefix` and 16 lowercase base32 characters (C9, C17).
    static func isID(_ id: String, prefix: String) -> Bool {
        guard id.hasPrefix(prefix) else { return false }
        let rest = id.utf8.dropFirst(prefix.utf8.count)
        return rest.count == 16 && rest.allSatisfy { (0x61...0x7A).contains($0) || (0x32...0x37).contains($0) }
    }

    /// The token's bytes: exactly 32 bytes in unpadded base64url with no stray trailing bits, as
    /// pu-core's strict decoder reads it.
    static func tokenBytes(_ token: String) -> Data? {
        let alphabet = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".utf8)
        let chars = Array(token.utf8)
        guard chars.count == 43 else { return nil }
        var values: [UInt8] = []
        for char in chars {
            guard let index = alphabet.firstIndex(of: char) else { return nil }
            values.append(UInt8(index))
        }
        // 43 characters carry 258 bits; the last character's two low bits must be zero.
        guard values[42] & 0b11 == 0 else { return nil }
        var bytes = Data(), buffer = 0, bits = 0
        for value in values {
            buffer = (buffer << 6) | Int(value)
            bits += 6
            if bits >= 8 {
                bits -= 8
                bytes.append(UInt8((buffer >> bits) & 0xFF))
            }
            buffer &= (1 << bits) - 1
        }
        return bytes.count == tokenBytes ? bytes : nil
    }

    /// The host and port of `host:port` (`[v6]:port` for IPv6), when the port is 1 to 65535.
    static func host(of address: String) -> (host: String, port: UInt16)? {
        let host: Substring, port: Substring
        if address.hasPrefix("[") {
            guard let close = address.range(of: "]:") else { return nil }
            host = address[address.index(after: address.startIndex)..<close.lowerBound]
            port = address[close.upperBound...]
        } else {
            guard let colon = address.lastIndex(of: ":") else { return nil }
            host = address[..<colon]
            port = address[address.index(after: colon)...]
            if host.contains(":") { return nil }
        }
        // ASCII digits only: `UInt16` alone would take "+80".
        guard !host.isEmpty, !port.isEmpty, port.utf8.count <= 5, port.utf8.allSatisfy({ (0x30...0x39).contains($0) }),
              let number = UInt16(port), number != 0
        else { return nil }
        return (String(host), number)
    }

    private static func strings(_ value: Any?) -> [String]? {
        guard let items = value as? [Any] else { return nil }
        let strings = items.compactMap { $0 as? String }
        return strings.count == items.count ? strings : nil
    }
}

/// JSON text the mesh signs and sends: RFC 8785 (JCS) canonical form for signed bytes, and the
/// same string escaping for the compact lines the phone writes. Mirrors `pu_core::mesh::jcs`.
nonisolated enum MeshJSON {
    enum Failure: Error, Equatable { case number, value }

    /// The largest integer magnitude JCS carries exactly (2^53 − 1).
    static let maxSafeInteger: Int64 = (1 << 53) - 1

    /// A JSON integer read with JSONSerialization, when it is exactly an `Int64`. Nil for a
    /// boolean, a fraction or an exponent (a float to serde, even when whole), a number too large
    /// for 64 bits (an `NSDecimalNumber`), and an unsigned value above `Int64.max`, which
    /// `int64Value` would wrap (2^63 to `Int64.min`, 2^64 − 1 to −1).
    static func integer(_ value: Any?) -> Int64? {
        guard let number = value as? NSNumber, !(number is NSDecimalNumber),
              CFGetTypeID(number) == CFNumberGetTypeID(), !CFNumberIsFloatType(number)
        else { return nil }
        switch String(cString: number.objCType) {
        case "C", "S", "I", "L", "Q":
            let unsigned = number.uint64Value
            return unsigned <= UInt64(Int64.max) ? Int64(unsigned) : nil
        default:
            return number.int64Value
        }
    }

    /// A JSON string literal, escaped as JCS and serde_json do: `"`, `\`, and control characters
    /// only (`\b \f \n \r \t`, else `\u00xx`); everything else is written as UTF-8.
    static func quoted(_ text: String) -> String {
        var out = "\""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\u{8}": out += "\\b"
            case "\u{C}": out += "\\f"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            case _ where scalar.value < 0x20: out += String(format: "\\u%04x", scalar.value)
            default: out.unicodeScalars.append(scalar)
            }
        }
        return out + "\""
    }

    /// The canonical bytes of a value read with JSONSerialization (or built from dictionaries,
    /// arrays, strings, integers, booleans and NSNull). Numbers must be integers within ±(2^53 − 1),
    /// so a value that would sign ambiguously fails closed.
    static func canonical(_ value: Any) throws -> Data {
        var out = ""
        try write(value, into: &out)
        return Data(out.utf8)
    }

    private static func write(_ value: Any, into out: inout String) throws {
        switch value {
        case is NSNull: out += "null"
        case let text as String: out += quoted(text)
        case let number as NSNumber:
            if CFGetTypeID(number) == CFBooleanGetTypeID() {
                out += number.boolValue ? "true" : "false"
            } else {
                // serde_json reads a fraction or an exponent as a float, which JCS here refuses, and
                // a magnitude past 2^53 − 1 would sign ambiguously. `.magnitude` never traps.
                guard let integer = integer(number), integer.magnitude <= UInt64(maxSafeInteger) else { throw Failure.number }
                out += String(integer)
            }
        case let items as [Any]:
            out += "["
            for (index, item) in items.enumerated() {
                if index > 0 { out += "," }
                try write(item, into: &out)
            }
            out += "]"
        case let object as [String: Any]:
            // Members sorted by their names' UTF-16 code units.
            let members = object.sorted { $0.key.utf16.lexicographicallyPrecedes($1.key.utf16) }
            out += "{"
            for (index, member) in members.enumerated() {
                if index > 0 { out += "," }
                out += quoted(member.key) + ":"
                try write(member.value, into: &out)
            }
            out += "}"
        default: throw Failure.value
        }
    }
}

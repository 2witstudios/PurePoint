import Foundation

// The bridge's v1 wire (apps/purepoint-mobile/docs/contract.md), shared by the iPhone, iPad and macOS
// clients: one JSON value type and one envelope, whatever transport carries them (LANP WSS or pu-device/1).
nonisolated enum JSONValue: Codable, Sendable {
    case object([String: JSONValue]), array([JSONValue]), string(String), number(Double), bool(Bool), null
    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let value = try? c.decode(Bool.self) { self = .bool(value) }
        else if let value = try? c.decode(String.self) { self = .string(value) }
        else if let value = try? c.decode(Double.self) { self = .number(value) }
        else if let value = try? c.decode([String: JSONValue].self) { self = .object(value) }
        else { self = .array(try c.decode([JSONValue].self)) }
    }
    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self { case .null: try c.encodeNil(); case .object(let x): try c.encode(x); case .array(let x): try c.encode(x); case .string(let x): try c.encode(x); case .number(let x): try c.encode(x); case .bool(let x): try c.encode(x) }
    }
    subscript(_ key: String) -> JSONValue { if case .object(let x) = self { return x[key] ?? .null }; return .null }
    var text: String? { if case .string(let x) = self { return x }; return nil }
    var strings: [String] { if case .array(let x) = self { return x.compactMap(\.text) }; return [] }
    func decode<T: Decodable>(_ type: T.Type) throws -> T { try JSONDecoder().decode(type, from: JSONEncoder().encode(self)) }
}
nonisolated struct WireEnvelope: Decodable, Sendable { let type: String; var id: String?; var ok: Bool?; var data: JSONValue?; var error: String?; var text: String?; var streamId: String?; var cols: Int?; var rows: Int?; var reason: String?; var terminals: String?; var workspaceManagement: Bool?; var machineHomes: [String: String]?; var workspace: JSONValue?; var chat: String?; var seq: Int?; var width: Double?; var height: Double?; var tab: JSONValue?; var code: String?; var message: String? }

/// Receipt deadlines per op, the same on every transport. `check-rpc-budgets.py` compares them with the bridge.
// Fleet inventory has up to eight batches of four machines. Each batch can
// spend 5s on health, 5s on agents and 5s on parallel project/worktree reads.
// Allow 30s beyond that 120s schedule for projection and transport. Prompt
// delivery and workspace spawn independently permit360s dispatch plus overhead.
// Scoped workspace preflight can spend up to 25s verifying the target and catalog.
// Short mutations allow 65s at dispatch; read-only workspace calls retain 35s.
nonisolated enum MobileRPCTiming {
    static func timeoutNanoseconds(for operation: String) -> UInt64 {
        switch operation {
        case "agents": return 150_000_000_000
        case "agent.prompt": return 390_000_000_000
        case "workspace.spawn": return 440_000_000_000
        case "workspace.terminal": return 145_000_000_000
        case "workspace.selectTab": return 50_000_000_000
        case "workspace.createWorktree": return 100_000_000_000
        case "workspace.rename": return 100_000_000_000
        case "workspace.stop": return 100_000_000_000
        case "workspace.removeProject": return 100_000_000_000
        case "workspace.migrateWorktrees": return 100_000_000_000
        case "workspace.removeWorktreeLocal": return 100_000_000_000
        case "workspace.reorderProjects": return 100_000_000_000
        default: return 35_000_000_000
        }
    }
}

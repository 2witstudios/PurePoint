import CryptoKit
import Foundation

// P5 mesh models for the iPhone and iPad (MESH-PHONE) that need neither the Secure Enclave
// spike (C45) nor a Network.framework session: the `<machine>:<id>` address (C28), the member
// ID derived from a public key (C17) and the roster-name rule (C28 rulings 10 and 12).

// MARK: - C28: the machine:id address

/// `<machine>:<id>` addresses (C28, MESH-ADDR), the Swift port of `pu_core::mesh::machine_address`
/// (MESH-ISSUE.31). Both are checked against the shared table
/// `docs/reference/fixtures/machine-address/addresses.json`; keep them identical.
///
/// - **Grammar.** An argument is an address only when it splits at its first `:` into a non-empty
///   machine and an agent (`ag-…`) or worktree (`wt-…`) ID. Anything else, a path or a `C:\…`
///   drive letter included, is not an address.
/// - **Resolution**, in order: this computer (`local`, or its own member ID or roster name); a
///   roster computer by member ID or roster name (exact, no case folding; never a device); an SSH
///   machine of that name in any case, which is its raw forward when trusted, the roster computer
///   it was enrolled as, or else `NOT_ENROLLED` (MESH-SSH); otherwise `UNKNOWN_MACHINE`, naming
///   where it looked. A roster computer wins over an SSH machine of the same name.
nonisolated struct MachineAddress: Equatable, Sendable {
    enum Kind: String, Sendable { case agent, worktree }

    /// The machine name that always means this computer.
    static let local = "local"
    /// The error code for a machine that resolves nowhere.
    static let unknownMachine = "UNKNOWN_MACHINE"
    /// The error code for an SSH machine neither in the mesh nor trusted (MESH-SSH).
    static let notEnrolled = "NOT_ENROLLED"

    let machine: String
    let id: String
    let kind: Kind

    /// `arg` as an address, or nil when it is not one.
    static func parse(_ arg: String) -> MachineAddress? {
        guard let colon = arg.firstIndex(of: ":") else { return nil }
        let machine = String(arg[..<colon]), id = String(arg[arg.index(after: colon)...])
        guard !machine.isEmpty,
              !machine.unicodeScalars.contains(where: { $0.properties.isWhitespace || $0.properties.generalCategory == .control })
        else { return nil }
        let kind: Kind
        if id.hasPrefix("ag-") { kind = .agent } else if id.hasPrefix("wt-") { kind = .worktree } else { return nil }
        let rest = id.unicodeScalars.dropFirst(3)
        guard !rest.isEmpty, rest.allSatisfy({ $0.isASCII && (CharacterSet.alphanumerics.contains($0) || $0 == "-" || $0 == "_") })
        else { return nil }
        return MachineAddress(machine: machine, id: id, kind: kind)
    }

    /// `--machine <flag>` beside an address is allowed only when both name the same computer.
    /// Returns the refusal, or nil when allowed.
    func machineFlagConflict(_ flag: String) -> String? {
        flag == machine ? nil
            : "--machine \(flag) and the address \(machine):\(id) name different computers; use one of them"
    }
}

/// A member of the mesh roster as `MeshStatus` reports it.
nonisolated struct MeshRosterMember: Equatable, Sendable {
    enum Kind: String, Sendable { case computer, device }
    let id: String
    let kind: Kind
    let name: String
}

/// Where an address can lead from this computer: its mesh, when it is in one, and its
/// registered SSH machines.
nonisolated struct MachinePlaces: Equatable, Sendable {
    /// This computer's place in the mesh: its member ID and the roster.
    struct Mesh: Equatable, Sendable {
        let me: String
        let roster: [MeshRosterMember]
    }

    /// A registered SSH machine: the member it was enrolled as, if it was, and whether trusted SSH
    /// (its raw forward) is on.
    struct SSHMachine: Equatable, Sendable {
        let name: String
        var memberID: String?
        var trusted = false
    }

    let mesh: Mesh?
    let ssh: [SSHMachine]
}

/// The computer an address resolved to.
nonisolated enum MachineTarget: Equatable, Sendable {
    /// This computer.
    case local
    /// A roster computer; `shadowsSSH` when an SSH machine of the same name, another computer,
    /// lost to it.
    case mesh(memberID: String, name: String, shadowsSSH: Bool)
    /// A registered SSH machine with trusted SSH on: its raw forward.
    case ssh(name: String)

    /// The one line a mesh-over-SSH tie gets.
    var note: String? {
        guard case let .mesh(memberID, name, true) = self else { return nil }
        return "note: \(name) is both a mesh computer (\(memberID)) and an SSH machine that is another computer; using the mesh computer"
    }
}

/// Why an address resolved nowhere.
nonisolated struct MachineUnresolved: Error, Equatable, Sendable {
    let code: String
    let message: String
}

nonisolated extension MachineAddress {
    /// Resolve `machine` in `places` (C28's order).
    static func resolve(_ machine: String, in places: MachinePlaces) -> Result<MachineTarget, MachineUnresolved> {
        if machine == local { return .success(.local) }
        let ssh = places.ssh.first { $0.name.lowercased() == machine.lowercased() }
        if let mesh = places.mesh {
            let computers = mesh.roster.filter { $0.kind == .computer }
            let byName = computers.filter { $0.name == machine }
            let entry: MeshRosterMember?
            if let byID = computers.first(where: { $0.id == machine }) {
                entry = byID
            } else if byName.count > 1 {
                let ids = byName.map(\.id).joined(separator: ", ")
                return .failure(MachineUnresolved(
                    code: unknownMachine,
                    message: "\(machine) names more than one computer in the mesh roster; use its member ID (\(ids))"))
            } else {
                entry = byName.first
            }
            if let entry {
                // The same computer under both names is one computer (R14).
                let shadows = ssh.map { $0.memberID != entry.id } ?? false
                return .success(member(entry, in: mesh, shadowsSSH: shadows))
            }
        }
        if let ssh { return sshTarget(ssh, in: places.mesh) }
        return .failure(MachineUnresolved(code: unknownMachine, message: unknownMessage(machine, places)))
    }

    private static func member(_ entry: MeshRosterMember, in mesh: MachinePlaces.Mesh, shadowsSSH: Bool) -> MachineTarget {
        entry.id == mesh.me ? .local : .mesh(memberID: entry.id, name: entry.name, shadowsSSH: shadowsSSH)
    }

    /// An SSH machine (MESH-SSH): trusted, its raw forward; enrolled, the roster computer it is;
    /// otherwise not reachable until it is one of them.
    private static func sshTarget(_ machine: MachinePlaces.SSHMachine, in mesh: MachinePlaces.Mesh?)
        -> Result<MachineTarget, MachineUnresolved> {
        let name = machine.name
        if machine.trusted { return .success(.ssh(name: name)) }
        let choices = "enrol it with `pu mesh join --ssh \(name)` (its requests then run under the mesh policy), "
            + "or turn on trusted SSH with `pu machine trust \(name)` (a raw forward with full authority)"
        guard let memberID = machine.memberID else {
            return .failure(MachineUnresolved(code: notEnrolled, message: "SSH machine \(name) is not in the mesh: \(choices)"))
        }
        if let mesh, let entry = mesh.roster.first(where: { $0.kind == .computer && $0.id == memberID }) {
            return .success(member(entry, in: mesh, shadowsSSH: false))
        }
        return .failure(MachineUnresolved(
            code: notEnrolled,
            message: "SSH machine \(name) was enrolled as \(memberID), which is not in this computer's mesh roster: \(choices)"))
    }

    private static func unknownMessage(_ machine: String, _ places: MachinePlaces) -> String {
        func list(_ names: [String]) -> String { names.isEmpty ? "none" : names.joined(separator: ", ") }
        let mesh = places.mesh.map { "the mesh roster (\(list($0.roster.filter { $0.kind == .computer }.map(\.name))))" }
            ?? "no mesh (this computer is not in one)"
        return "no computer is called \(quoted(machine)): looked in \(mesh) and the SSH machines (\(list(places.ssh.map(\.name)))); `\(local)` means this computer"
    }

    /// `text` in double quotes with `"` and `\` escaped, as the CLI's message prints it.
    private static func quoted(_ text: String) -> String {
        "\"" + text.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
    }
}

// MARK: - C17: member IDs from a public key

/// Mesh IDs derived from a P-256 public key (C17): a prefix plus the first 16 lowercase RFC 4648
/// base32 characters of SHA-256 over the key's SubjectPublicKeyInfo DER, the same scheme as `m-`
/// machine IDs and `p-` project IDs. The phone is a `d-` member (C45).
nonisolated enum MeshMemberID {
    enum Prefix: String, Sendable { case computer = "m-", device = "d-", mesh = "x-" }

    /// The DER prefix of a P-256 SubjectPublicKeyInfo (id-ecPublicKey, prime256v1, a 66-byte
    /// BIT STRING) before the uncompressed point.
    private static let p256SPKIPrefix: [UInt8] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01,
        0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ]

    /// The SPKI DER of an uncompressed P-256 point (`04 ‖ X ‖ Y`, 65 bytes), the form
    /// `SecKeyCopyExternalRepresentation` gives for a Secure Enclave public key. Nil for any
    /// other length or a compressed point.
    static func p256SPKI(x963 point: Data) -> Data? {
        guard point.count == 65, point.first == 0x04 else { return nil }
        return Data(p256SPKIPrefix) + point
    }

    /// The ID of the key whose SPKI DER is `spki`.
    static func derive(_ prefix: Prefix, spki: Data) -> String {
        prefix.rawValue + String(base32Lower(Data(SHA256.hash(data: spki))).prefix(16))
    }

    /// Lowercase RFC 4648 base32 without padding.
    static func base32Lower(_ bytes: Data) -> String {
        let alphabet = Array("abcdefghijklmnopqrstuvwxyz234567")
        var out = "", buffer = 0, bits = 0
        for byte in bytes {
            buffer = (buffer << 8) | Int(byte)
            bits += 8
            while bits >= 5 {
                bits -= 5
                out.append(alphabet[(buffer >> bits) & 31])
            }
            buffer &= (1 << bits) - 1
        }
        if bits > 0 { out.append(alphabet[(buffer << (5 - bits)) & 31]) }
        return out
    }
}

// MARK: - C28 rulings 10 and 12: roster names

/// Whether a name may be a roster name, the rule the computer checks when a device enrols (C46):
/// printable and not empty, not `local` in any case, and without `:` or whitespace, so
/// `<name>:<id>` is one word. Mirrors `pu_core::mesh::join::check_member_name`.
nonisolated enum MeshMemberName {
    enum Problem: Equatable, Sendable { case empty, reserved, colon, whitespace }

    /// Why `name` is refused, or nil when it is a valid roster name.
    static func problem(_ name: String) -> Problem? {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty || name.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }) { return .empty }
        if trimmed.lowercased() == MachineAddress.local { return .reserved }
        if name.contains(":") { return .colon }
        if name.unicodeScalars.contains(where: { $0.properties.isWhitespace }) { return .whitespace }
        return nil
    }
}

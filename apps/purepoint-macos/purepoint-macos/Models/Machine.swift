import Darwin
import Foundation

/// A computer reachable over SSH that runs its own PurePoint daemon (machines.md).
nonisolated struct Machine: Identifiable, Hashable, Sendable, Codable {
    let id: UUID
    var name: String
    /// An `~/.ssh/config` alias or `user@host[:port]`, passed to ssh as one argument. Empty for a
    /// mesh computer.
    var sshHost: String
    /// The roster member this machine is, reached through the local daemon's virtual socket
    /// (C41); nil for an SSH machine. A mesh computer comes from the roster, never from
    /// `machines.json`, so it is not encoded.
    var meshMemberId: String?
    /// The mesh member this SSH machine was enrolled as (`member_id`, MESH-SSH): it is that roster
    /// computer, reached through the mesh, with SSH as one route (R14).
    var enrolledMemberId: String?
    /// Trusted SSH (`trusted`, D-H5): reach its daemon by a raw forward of the owner socket, with
    /// full authority. Off unless set; an SSH machine that is neither trusted nor enrolled is not
    /// connected.
    var trusted: Bool

    /// A computer reached through the mesh rather than an SSH forward.
    var isMesh: Bool { meshMemberId != nil }

    /// Whether the app opens this machine's own SSH connection: trusted SSH on a Mac. The iPad
    /// reaches every machine by its exec relay (MACH-009, MACH-020).
    var usesSSHConnection: Bool {
        #if os(macOS)
        !isMesh && trusted
        #else
        !isMesh
        #endif
    }

    init(
        id: UUID = UUID(), name: String, sshHost: String, meshMemberId: String? = nil,
        enrolledMemberId: String? = nil, trusted: Bool = false
    ) {
        self.id = id
        self.name = name
        self.sshHost = sshHost
        self.meshMemberId = meshMemberId
        self.enrolledMemberId = enrolledMemberId
        self.trusted = trusted
    }

    enum CodingKeys: String, CodingKey {
        case id, name, trusted
        case sshHost = "ssh_host"
        case enrolledMemberId = "member_id"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let rawId = try container.decode(String.self, forKey: .id)
        guard let id = UUID(uuidString: rawId) else {
            throw DecodingError.dataCorruptedError(forKey: .id, in: container, debugDescription: "Invalid machine id")
        }
        self.id = id
        name = try container.decode(String.self, forKey: .name)
        sshHost = try container.decode(String.self, forKey: .sshHost)
        enrolledMemberId = try container.decodeIfPresent(String.self, forKey: .enrolledMemberId)
        trusted = try container.decodeIfPresent(Bool.self, forKey: .trusted) ?? false
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        // Lowercase, as the CLI writes ids — they name `~/.pu/machines/<id>`.
        try container.encode(id.uuidString.lowercased(), forKey: .id)
        try container.encode(name, forKey: .name)
        try container.encode(sshHost, forKey: .sshHost)
        // As the CLI writes them: absent until set.
        try container.encodeIfPresent(enrolledMemberId, forKey: .enrolledMemberId)
        if trusted { try container.encode(true, forKey: .trusted) }
    }
}

nonisolated enum MachineRegistryError: LocalizedError, Equatable {
    case unsupportedVersion(Int)
    case invalidName(String)
    case reservedName(String)
    case invalidHost(String)
    case duplicateName(String)

    var errorDescription: String? {
        switch self {
        case .unsupportedVersion(let version):
            "Unsupported machine registry version \(version) (expected 1) — update PurePoint."
        case .invalidName:
            "Use 1–64 letters, digits, '.', '_' or '-', starting with a letter or digit."
        case .reservedName(let name):
            "\"\(name)\" always means this computer; pick another name."
        case .invalidHost:
            "Use an ~/.ssh/config alias or user@host[:port], without spaces."
        case .duplicateName(let name):
            "A machine named \"\(name)\" already exists."
        }
    }
}

/// `~/.pu/machines.json`, shared with the CLI (`crates/pu-core/src/machines.rs`):
/// `{ "version": 1, "machines": [ { "id", "name", "ssh_host", "member_id"?, "trusted"? } ] }`.
nonisolated enum MachineRegistryStore {
    static let version = 1

    private struct Document: Codable {
        let version: Int
        var machines: [Machine]
    }

    static func decode(_ data: Data) throws -> [Machine] {
        let document = try JSONDecoder().decode(Document.self, from: data)
        guard document.version == version else { throw MachineRegistryError.unsupportedVersion(document.version) }
        return document.machines
    }

    static func encode(_ machines: [Machine]) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        var data = try encoder.encode(Document(version: version, machines: machines))
        data.append(0x0A)
        return data
    }

    /// A missing file is an empty registry.
    static func load(path: String = MachinePaths.registryPath) throws -> [Machine] {
        guard let data = FileManager.default.contents(atPath: path) else { return [] }
        return try decode(data)
    }

    #if os(macOS)
    /// How error messages name the registry.
    static let displayPath = "~/.pu/machines.json"
    #else
    static let displayPath = "the machine registry"
    #endif

    /// Load, change and save under the same exclusive `machines.json.lock` the CLI takes,
    /// so concurrent edits from either never lose each other. On iOS the app is the only
    /// writer of its container registry: there is no lock, only the atomic replacement
    /// (MACH-011).
    @discardableResult
    static func update<T>(path: String = MachinePaths.registryPath, _ change: (inout [Machine]) throws -> T) throws -> T {
        let directory = (path as NSString).deletingLastPathComponent
        try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        #if os(macOS)
        let lockFd = open(path + ".lock", O_CREAT | O_WRONLY | O_CLOEXEC, 0o600)
        guard lockFd >= 0 else { throw CocoaError(.fileWriteNoPermission) }
        defer { close(lockFd) }
        guard flock(lockFd, LOCK_EX) == 0 else { throw CocoaError(.fileLocking) }
        defer { flock(lockFd, LOCK_UN) }
        let attributes: [FileAttributeKey: Any] = [.posixPermissions: 0o600]
        #else
        let attributes: [FileAttributeKey: Any] = [
            .posixPermissions: 0o600, .protectionKey: FileProtectionType.completeUntilFirstUserAuthentication,
        ]
        #endif

        var machines = try load(path: path)
        let result = try change(&machines)
        let data = try encode(machines)
        let temp = directory + "/.machines.json.tmp.\(UUID().uuidString.lowercased())"
        guard FileManager.default.createFile(atPath: temp, contents: data, attributes: attributes) else {
            throw CocoaError(.fileWriteUnknown)
        }
        guard rename(temp, path) == 0 else {
            try? FileManager.default.removeItem(atPath: temp)
            throw CocoaError(.fileWriteUnknown)
        }
        return result
    }

    /// `id` is given when something keyed by the machine (the iPad's host-key pin) has to
    /// exist before the machine is saved.
    static func add(name: String, sshHost: String, id: UUID = UUID(), to machines: inout [Machine]) throws -> Machine {
        try validate(name: name)
        if name == MachineAddress.local { throw MachineRegistryError.reservedName(name) }
        try validate(sshHost: sshHost)
        if let existing = machines.first(where: { $0.name.caseInsensitiveCompare(name) == .orderedSame }) {
            throw MachineRegistryError.duplicateName(existing.name)
        }
        let machine = Machine(id: id, name: name, sshHost: sshHost)
        machines.append(machine)
        return machine
    }

    /// Names are what `pu --machine` matches: `[A-Za-z0-9._-]`, starting alphanumeric.
    static func validate(name: String) throws {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-")
        guard let first = name.unicodeScalars.first, name.count <= 64,
            CharacterSet.alphanumerics.contains(first), first.isASCII,
            name.unicodeScalars.allSatisfy({ allowed.contains($0) })
        else { throw MachineRegistryError.invalidName(name) }
    }

    /// Record that the machine `id` is mesh member `memberID` (R14). Another machine holding that
    /// ID loses it: one computer is one machine. Mirrors `MachineRegistry::set_member`.
    static func setEnrolledMember(_ memberID: String, for id: UUID, in machines: inout [Machine]) {
        for index in machines.indices where machines[index].enrolledMemberId == memberID {
            machines[index].enrolledMemberId = nil
        }
        if let index = machines.firstIndex(where: { $0.id == id }) {
            machines[index].enrolledMemberId = memberID
        }
    }

    /// Passed to ssh as one argument, so it must not look like an option.
    static func validate(sshHost: String) throws {
        guard !sshHost.isEmpty, sshHost.utf8.count <= 255, !sshHost.hasPrefix("-"),
            !sshHost.unicodeScalars.contains(where: {
                CharacterSet.whitespacesAndNewlines.contains($0) || CharacterSet.controlCharacters.contains($0)
            })
        else { throw MachineRegistryError.invalidHost(sshHost) }
    }
}

/// A `user@host[:port]` destination, the only form an iPad machine has: iOS has no ssh config
/// aliases (REQ-IPAD-029). It is stored in `ssh_host`, so the registry schema is unchanged and
/// a Mac reads the same entry as an ordinary destination.
nonisolated struct SSHDestination: Hashable, Sendable {
    static let defaultPort = 22

    var user: String
    var host: String
    var port: Int

    init(user: String, host: String, port: Int = SSHDestination.defaultPort) {
        self.user = user
        self.host = host
        self.port = port
    }

    /// Parse `user@host`, `user@host:port`, `user@[v6]` or `user@[v6]:port`. A bare IPv6
    /// literal without brackets is a host with the default port.
    init?(sshHost: String) {
        guard let at = sshHost.lastIndex(of: "@") else { return nil }
        let user = String(sshHost[..<at])
        var rest = Substring(sshHost[sshHost.index(after: at)...])
        var port = Self.defaultPort
        let host: String
        if rest.hasPrefix("[") {
            guard let close = rest.firstIndex(of: "]") else { return nil }
            host = String(rest[rest.index(after: rest.startIndex)..<close])
            rest = rest[rest.index(after: close)...]
            if !rest.isEmpty {
                guard rest.hasPrefix(":"), let parsed = Self.port(rest.dropFirst()) else { return nil }
                port = parsed
            }
        } else if rest.filter({ $0 == ":" }).count == 1, let colon = rest.firstIndex(of: ":") {
            host = String(rest[..<colon])
            guard let parsed = Self.port(rest[rest.index(after: colon)...]) else { return nil }
            port = parsed
        } else {
            host = String(rest)
        }
        guard Self.isValid(user: user), Self.isValid(host: host) else { return nil }
        self.init(user: user, host: host, port: port)
    }

    /// The `ssh_host` form: the port only when it is not 22, an IPv6 literal in brackets.
    var sshHost: String {
        let hostPart = host.contains(":") ? "[" + host + "]" : host
        return user + "@" + hostPart + (port == Self.defaultPort ? "" : ":\(port)")
    }

    static func isValid(user: String) -> Bool {
        !user.isEmpty && user.utf8.count <= 64 && !user.hasPrefix("-")
            && !user.unicodeScalars.contains {
                $0 == "@" || $0 == ":" || CharacterSet.whitespacesAndNewlines.contains($0)
                    || CharacterSet.controlCharacters.contains($0)
            }
    }

    static func isValid(host: String) -> Bool {
        !host.isEmpty && host.utf8.count <= 253 && !host.hasPrefix("-")
            && !host.unicodeScalars.contains {
                "@[]/".unicodeScalars.contains($0) || CharacterSet.whitespacesAndNewlines.contains($0)
                    || CharacterSet.controlCharacters.contains($0)
            }
    }

    private static func port(_ text: Substring) -> Int? {
        guard !text.isEmpty, text.count <= 5, text.allSatisfy({ ("0"..."9").contains($0) }), let value = Int(text),
            (1...65_535).contains(value)
        else { return nil }
        return value
    }
}

extension Machine {
    /// The machine's destination when `ssh_host` is `user@host[:port]`; nil for an ssh
    /// config alias, which only a Mac can resolve.
    nonisolated var destination: SSHDestination? { SSHDestination(sshHost: sshHost) }
}

/// `Host` aliases from `~/.ssh/config`, offered when adding a machine.
nonisolated enum SSHConfig {
    #if os(macOS)
    static var defaultPath: String { FileManager.default.homeDirectoryForCurrentUser.path + "/.ssh/config" }

    static func hostAliases(path: String = defaultPath) -> [String] {
        guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return [] }
        return hostAliases(from: text)
    }
    #endif

    /// Every concrete alias on `Host` lines; patterns (`*`, `?`, negations) are skipped.
    static func hostAliases(from text: String) -> [String] {
        var aliases: [String] = []
        for rawLine in text.components(separatedBy: .newlines) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            guard !line.isEmpty, !line.hasPrefix("#") else { continue }
            // `Host a b`, `Host=a`, `host  a` are all valid ssh_config syntax.
            guard let separator = line.firstIndex(where: { $0 == " " || $0 == "\t" || $0 == "=" }) else { continue }
            guard line[..<separator].caseInsensitiveCompare("host") == .orderedSame else { continue }
            let values = line[line.index(after: separator)...]
                .trimmingCharacters(in: CharacterSet(charactersIn: " \t="))
                .split(whereSeparator: { $0 == " " || $0 == "\t" })
            for value in values {
                let alias = String(value).trimmingCharacters(in: CharacterSet(charactersIn: "\""))
                guard !alias.isEmpty, !alias.contains(where: { "*?!".contains($0) }), !aliases.contains(alias) else {
                    continue
                }
                aliases.append(alias)
            }
        }
        return aliases
    }
}

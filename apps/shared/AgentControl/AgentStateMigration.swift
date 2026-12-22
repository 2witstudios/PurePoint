import Foundation

/// Moves what earlier versions saved under the machine a device was connected through
/// (`mesh:<mesh>/<machine>`, calling that machine `local`) to the mesh and each machine's own ID.
/// Runs at startup; with nothing old left it changes nothing.
nonisolated enum AgentStateMigration {
    static func run(_ defaults: UserDefaults) {
        for key in ["pi.agentDrafts.v1", "pi.agentRecovery.v1", "pi.agentNavigation.v1", "pi.workspaceAgentSelection.v1", "pi.quickLaunch.v1"] {
            if let data = defaults.data(forKey: key), let old = try? JSONSerialization.jsonObject(with: data) {
                let new = moved(old)
                if !(new as AnyObject).isEqual(old), let data = try? JSONSerialization.data(withJSONObject: new) {
                    defaults.set(data, forKey: key)
                }
            } else if let old = defaults.dictionary(forKey: key), let new = moved(old) as? [String: Any], !NSDictionary(dictionary: new).isEqual(to: old) {
                defaults.set(new, forKey: key)
            }
        }
        for (key, value) in defaults.dictionaryRepresentation() {
            // The cached inventory is read again.
            if key.hasPrefix(inventoryCache),
               let data = Data(base64Encoded: String(key.dropFirst(inventoryCache.count))), owner(String(decoding: data, as: UTF8.self)) != nil {
                defaults.removeObject(forKey: key)
            }
            // Which machine this was isn't written down.
            if key.hasPrefix("lastLocation."), value as? String == "local" { defaults.removeObject(forKey: key) }
        }
    }

    private static let inventoryCache = "pi.workspaceInventory.v1."

    /// The mesh and machine an old host named.
    private static func owner(_ host: String) -> (host: String, machine: String)? {
        guard host.hasPrefix("mesh:"), let slash = host.lastIndex(of: "/") else { return nil }
        return (String(host[..<slash]), String(host[host.index(after: slash)...]))
    }

    private static func moved(_ value: Any) -> Any {
        switch value {
        // Only a list's own strings are keys (pins); any other is the person's text.
        case let list as [Any]: return list.map { ($0 as? String).map(movedKey) ?? moved($0) }
        case let object as [String: Any]:
            var new: [String: Any] = [:]
            // One agent reached through two machines was saved twice: both are kept. What is already
            // saved under the new name wins.
            for (key, value) in object.sorted(by: { $0.key < $1.key }) where movedKey(key) != key {
                let name = movedKey(key), value = moved(value)
                new[name] = new[name].map { merged($0, value) } ?? value
            }
            for (key, value) in object where movedKey(key) == key { new[key] = moved(value) }
            if let host = object["host"] as? String, let owner = owner(host) {
                new["host"] = owner.host
                if object["machine"] as? String == "local" { new["machine"] = owner.machine }
            }
            return new
        default: return value
        }
    }

    /// Two drafts, two lists of prompts to recover, or the later of two times.
    private static func merged(_ first: Any, _ second: Any) -> Any {
        switch (first, second) {
        case let (first as String, second as String): first == second || second.isEmpty ? first : first.isEmpty ? second : first + "\n\n" + second
        case let (first as [Any], second as [Any]): first + second
        case let (first as Double, second as Double): max(first, second)
        default: first
        }
    }

    /// A storage key (`AgentScope`, `WorkspaceLocation`): a list of names led by the host and machine.
    private static func movedKey(_ key: String) -> String {
        guard let data = Data(base64Encoded: key), var parts = try? JSONDecoder().decode([String].self, from: data),
              parts.count >= 2, let owner = owner(parts[0]) else { return key }
        parts[0] = owner.host
        if parts[1] == "local" { parts[1] = owner.machine }
        return WorkspaceLocation.key(parts)
    }
}

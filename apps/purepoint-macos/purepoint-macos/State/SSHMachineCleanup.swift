import Foundation
#if os(iOS)
import Security
#endif

/// Machines over SSH were removed; every machine is now a mesh member. Launch deletes what this app
/// kept about the old ones, once: a later launch finds nothing. An SSH machine's ID was a random
/// UUID; a mesh machine's is version 8 (`MeshMachines.uuid`), and everything about those stays.
/// `~/.pu/machines.json` and `~/.pu/machines` are the daemon's to delete.
nonisolated enum SSHMachineCleanup {
    /// Runs before anything reads these defaults, so it is not put off to another thread.
    static func run() {
        removeDefaults(.standard)
        #if os(iOS)
        Task.detached(priority: .utility) {
            let folders = FileManager.default
            if let support = folders.urls(for: .applicationSupportDirectory, in: .userDomainMask).first,
                let documents = folders.urls(for: .documentDirectory, in: .userDomainMask).first
            {
                removeFiles(applicationSupport: support, documents: documents)
            }
            for service in keychainServices { removeKeychainItems(service: service) }
        }
        #endif
    }

    // MARK: - Defaults

    /// A UUID of any version but 8.
    private static let sshID = "[0-9a-f]{8}-[0-9a-f]{4}-[0-79a-f][0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}"
    private static let hiddenProjectsPrefix = "PurePointHiddenRemoteProjects."
    private static let checkoutsKey = "PurePointMachineCheckouts"
    private static let activeWorktreeKey = "PurePointActiveWorktree"

    static func removeDefaults(_ defaults: UserDefaults) {
        for key in defaults.dictionaryRepresentation().keys
        where key.hasPrefix(hiddenProjectsPrefix) && isSSHMachine(String(key.dropFirst(hiddenProjectsPrefix.count))) {
            defaults.removeObject(forKey: key)
        }
        filter("PurePointDisconnectedMachines", in: defaults, removing: isSSHMachine)
        for suffix in ["", ".machineFirst", ".migrated"] {
            filter("PurePointSidebarExpansion" + suffix, in: defaults, removing: namesSSHMachine(rowKey:))
        }
        removeCheckouts(in: defaults)
        if let id = defaults.dictionary(forKey: activeWorktreeKey)?["projectId"] as? String,
            matches(id, "^machine:\(sshID):")
        {
            defaults.removeObject(forKey: activeWorktreeKey)
        }
        #if os(iOS)
        // What this iPad registered for push as over SSH, and where.
        defaults.removeObject(forKey: "PP_push_device_id")
        filter("PP_push_registered_machines", in: defaults, removing: isSSHMachine)
        #endif
    }

    private static func matches(_ text: String, _ pattern: String) -> Bool {
        text.range(of: pattern, options: [.regularExpression, .caseInsensitive]) != nil
    }

    private static func isSSHMachine(_ id: String) -> Bool { matches(id, "^\(sshID)$") }

    /// A sidebar row of an SSH machine, or under one. A project key inside a row key is escaped, and
    /// U+001F separates the two keys of a migrated pair.
    private static func namesSSHMachine(rowKey: String) -> Bool {
        matches(rowKey, "(?:^|[:/\\u001f])(?:machine|computer)(?::|%3A)\(sshID)(?=$|[:/%\\u001f])")
    }

    private static func filter(_ key: String, in defaults: UserDefaults, removing isRemoved: (String) -> Bool) {
        guard let list = defaults.stringArray(forKey: key) else { return }
        let kept = list.filter { !isRemoved($0) }
        if kept.count < list.count { defaults.set(kept, forKey: key) }
    }

    /// Each machine's last checkouts, in one JSON entry (`MachineCheckoutSnapshotStore`). The other
    /// machines' are kept as they were written.
    private static func removeCheckouts(in defaults: UserDefaults) {
        guard let data = defaults.data(forKey: checkoutsKey),
            var envelope = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            let machines = envelope["machines"] as? [String: Any]
        else { return }
        let kept = machines.filter { !isSSHMachine($0.key) }
        guard kept.count < machines.count else { return }
        envelope["machines"] = kept
        guard let data = try? JSONSerialization.data(withJSONObject: envelope) else { return }
        defaults.set(data, forKey: checkoutsKey)
    }

    #if os(iOS)
    // MARK: - Files and keychain

    /// The iPad's SSH key, and one host-key pin per machine.
    static let keychainServices = ["PurePoint.SSHIdentity.v1", "PurePoint.HostKeyPin.v1"]

    /// The iPad's own machine registry, and the public key Debug builds wrote.
    static func removeFiles(applicationSupport: URL, documents: URL) {
        let files = FileManager.default
        let folder = applicationSupport.appendingPathComponent("PurePoint", isDirectory: true)
        for name in (try? files.contentsOfDirectory(atPath: folder.path)) ?? []
        where name == "machines.json" || name.hasPrefix(".machines.json.tmp.") {
            try? files.removeItem(at: folder.appendingPathComponent(name))
        }
        try? files.removeItem(at: documents.appendingPathComponent("purepoint-debug", isDirectory: true))
    }

    static func removeKeychainItems(service: String) {
        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        _ = SecItemDelete(query as CFDictionary)
    }
    #endif
}

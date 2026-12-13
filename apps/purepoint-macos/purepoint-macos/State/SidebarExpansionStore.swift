import Foundation

/// Which sidebar rows the user closed.
///
/// The outline view rebuilds its node objects on every data refresh and AppKit tracks
/// expansion by item identity, so what is open cannot live in the tree itself — a rebuild
/// would forget it and every row would snap back open. Keys are `SidebarNode.rowKey`, which
/// is parent-scoped, so two rows sharing a bare id never stand in for each other.
@MainActor
final class SidebarExpansionStore {
    /// Rows the user closed. Anything else is open — which is what a fresh launch shows —
    /// so this is the smaller set to keep, and it stays stable as rows come and go.
    private(set) var closedRowKeys: Set<String>

    private let defaults: UserDefaults
    private let key: String

    /// The rows closed in the machine-first tree, copied once before the project-first tree
    /// first recorded anything, and left readable for one release (MESH-PROJ.2).
    private(set) var legacyClosedRowKeys: Set<String>
    /// The (new row, closed legacy key) pairs already applied; from then on the user's choice
    /// stands (`SidebarExpansionMigration.applied`).
    private(set) var migratedRowKeys: Set<String>

    init(defaults: UserDefaults = .standard, key: String = SidebarExpansionStore.storageKey) {
        self.defaults = defaults
        self.key = key
        closedRowKeys = Set(defaults.stringArray(forKey: key) ?? [])
        if defaults.stringArray(forKey: key + Self.legacySuffix) == nil {
            defaults.set(closedRowKeys.sorted(), forKey: key + Self.legacySuffix)
        }
        legacyClosedRowKeys = Set(defaults.stringArray(forKey: key + Self.legacySuffix) ?? [])
        migratedRowKeys = Set(defaults.stringArray(forKey: key + Self.migratedSuffix) ?? [])
    }

    /// Closes the new rows whose machine-first rows were closed, once per row and legacy key.
    /// Idempotent.
    func migrate(_ rows: [SidebarExpansionMigration.Row]) {
        let result = SidebarExpansionMigration.migrate(
            rows: rows, legacyClosed: legacyClosedRowKeys, alreadyMigrated: migratedRowKeys)
        guard !result.migrated.isEmpty else { return }
        migratedRowKeys.formUnion(result.migrated)
        defaults.set(migratedRowKeys.sorted(), forKey: key + Self.migratedSuffix)
        let closed = closedRowKeys.union(result.closed)
        if closed != closedRowKeys {
            closedRowKeys = closed
            defaults.set(closed.sorted(), forKey: key)
        }
    }

    /// Rows whose key changed, old to new (a project row whose project ID changed, MESH-PROJ.3):
    /// a closed old row closes its new row, unless the new row already has a record. Old keys
    /// are dropped either way. Idempotent; chained renames are followed.
    func carryOver(_ rowKeys: [String: String]) {
        var keys = closedRowKeys
        var changed = true
        while changed {
            changed = false
            for (old, new) in rowKeys where old != new && keys.contains(old) {
                keys.remove(old)
                keys.insert(new)
                changed = true
            }
        }
        record(keys)
    }

    /// Records one row the user opened or closed.
    func setExpanded(_ rowKey: String, isExpanded: Bool) {
        var keys = closedRowKeys
        if isExpanded {
            keys.remove(rowKey)
        } else {
            keys.insert(rowKey)
        }
        record(keys)
    }

    /// Records the rows a tree currently shows closed, dropping keys that no longer exist
    /// so a removed row cannot resurrect itself when it comes back.
    func record(_ closedRowKeys: Set<String>) {
        guard closedRowKeys != self.closedRowKeys else { return }
        self.closedRowKeys = closedRowKeys
        defaults.set(closedRowKeys.sorted(), forKey: key)
    }

    /// Where the closed rows are persisted. The tests read it back from their own suite.
    nonisolated static let storageKey = "PurePointSidebarExpansion"
    nonisolated static let legacySuffix = ".machineFirst"
    nonisolated static let migratedSuffix = ".migrated"
}

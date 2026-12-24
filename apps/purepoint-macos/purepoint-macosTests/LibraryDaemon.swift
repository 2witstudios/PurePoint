import Foundation
@testable import PurePoint

/// Holds what the Agents & skills page saves, as the daemon does: one list per kind, an item's project
/// among its fields for a local one. Its answers go through the app's own client.
nonisolated final class LibraryDaemon: @unchecked Sendable {
    private let lock = NSLock()
    /// By kind, then `<project or global>:<name>`, in the form it is listed in.
    private var stored: [String: [String: [String: Any]]] = [:]
    private var refusals: [String: (code: String, message: String)] = [:]
    private var received: [[String: Any]] = []

    private static let kinds = [
        "template": ("list_templates", "template_list", "templates", "source"),
        "agent_def": ("list_agent_defs", "agent_def_list", "agent_defs", "scope"),
        "swarm_def": ("list_swarm_defs", "swarm_def_list", "swarm_defs", "scope"),
        "trigger_preset": ("list_trigger_presets", "trigger_presets", "presets", "scope"),
    ]

    private(set) lazy var client = PresetDaemon { self.answer($0) }.client

    func requests(_ type: String) -> [[String: Any]] {
        lock.withLock { received.filter { $0["type"] as? String == type } }
    }

    /// How many items were saved, of any kind.
    var saves: Int { lock.withLock { received.count { ($0["type"] as? String)?.hasPrefix("save_") == true } } }

    /// Answers `type` with an error until `message` is nil, for one project when `root` names it.
    func refuse(_ type: String, root: String? = nil, code: String = "REFUSED", _ message: String?) {
        lock.withLock { refusals[type + (root.map { " \($0)" } ?? "")] = message.map { (code, $0) } }
    }

    /// Saves as another app would. Nil removes the item.
    func put(_ kind: String, _ name: String, root: String?, _ fields: [String: Any]?) {
        lock.withLock { store(kind, name, root: root, fields) }
    }

    func prompt(_ name: String, root: String?, body: String, description: String = "", agent: String = "") {
        put(
            "template", name, root: root,
            ["description": description, "agent": agent, "body": body, "variables": [String]()])
    }

    func agent(_ name: String, root: String?, _ fields: [String: Any] = [:]) {
        let base: [String: Any] = ["agent_type": "claude", "tags": [String](), "available_in_command_dialog": true]
        put("agent_def", name, root: root, base.merging(fields) { $1 })
    }

    func swarm(_ name: String, root: String?, roster: [[String: Any]] = []) {
        put(
            "swarm_def", name, root: root,
            ["worktree_count": 2, "worktree_template": "", "roster": roster, "include_terminal": false])
    }

    func fields(_ kind: String, _ name: String, root: String?) -> [String: Any]? {
        lock.withLock { stored[kind]?["\(root ?? "global"):\(name)"] }
    }

    private func store(_ kind: String, _ name: String, root: String?, _ fields: [String: Any]?) {
        var item = fields
        item?["name"] = name
        item?[Self.kinds[kind]!.3] = root == nil ? "global" : "local"
        stored[kind, default: [:]]["\(root ?? "global"):\(name)"] = item
    }

    private func answer(_ request: [String: Any]) -> String {
        let reply = lock.withLock { () -> [String: Any] in
            received.append(request)
            let type = request["type"] as? String ?? ""
            let (root, name) = (request["project_root"] as? String ?? "", request["name"] as? String ?? "")
            if let refusal = refusals["\(type) \(root)"] ?? refusals[type] {
                return ["type": "error", "code": refusal.code, "message": refusal.message]
            }
            let owner = request["scope"] as? String == "global" ? nil : root
            for (kind, words) in Self.kinds {
                let items = stored[kind] ?? [:]
                switch type {
                case words.0:
                    let found = items.filter { $0.key.hasPrefix("\(root):") || $0.key.hasPrefix("global:") }
                    return ["type": words.1, words.2: found.sorted { $0.key < $1.key }.map(\.value)]
                case "save_\(kind)":
                    var fields = request.filter { !["type", "project_root", "scope", "name"].contains($0.key) }
                    if kind == "template" { fields["variables"] = [String]() }
                    store(kind, name, root: owner, fields)
                    return ["type": "ok"]
                case "delete_\(kind)":
                    store(kind, name, root: owner, nil)
                    return ["type": "ok"]
                case "get_template" where kind == "template":
                    guard var found = items["\(root):\(name)"] ?? items["global:\(name)"] else {
                        return ["type": "error", "code": "NOT_FOUND", "message": "not found"]
                    }
                    found["type"] = "template_detail"
                    return found
                default: continue
                }
            }
            return type == "skills_list"
                ? ["type": "skill_list", "skills": [Any](), "conflicts": [Any]()] : ["type": "ok"]
        }
        return String(decoding: try! JSONSerialization.data(withJSONObject: reply), as: UTF8.self)
    }
}

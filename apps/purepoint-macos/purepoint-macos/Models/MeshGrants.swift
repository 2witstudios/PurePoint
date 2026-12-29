import Foundation

/// What this computer may do on a mesh computer before it asks (C43 "Before acting"), and the
/// grants an admin gives from Settings › Machines & devices (C42 presets, C44 actions). One table with
/// Windows: `docs/reference/fixtures/mesh-grants/grants.json`; Windows: `ui/src/model/meshGrants.ts`.
nonisolated enum MeshGrants {
    // MARK: - Effective grants (MeshEffectiveGrants)

    /// A `mesh_effective_grants_result`: everything (`all`, this computer is an admin) or the ops
    /// granted, each limited to projects or not. A hint for greying; the target alone decides.
    struct Effective: Equatable, Sendable {
        struct Op: Equatable, Sendable, Decodable {
            let op: String
            var projects: [String]? = nil
        }

        var all: Bool
        var ops: [Op]

        /// Whether `op` is granted on the whole computer (an admin holds every op): Restart PurePoint…,
        /// Update… and Wake need `daemon_restart`, `daemon_update` and `wake` by name (MESH-ADMIN).
        func allowsOnComputer(_ op: String) -> Bool {
            all || ops.contains { $0.op == op && $0.projects == nil }
        }

        /// The reply line; nil for any other reply (an older daemon's PARSE_ERROR, an error).
        static func decode(_ line: Data) -> Effective? {
            struct Reply: Decodable {
                let type: String
                let all: Bool?
                let ops: [Op]?
            }
            guard let reply = try? JSONDecoder().decode(Reply.self, from: line),
                reply.type == "mesh_effective_grants_result"
            else { return nil }
            return Effective(all: reply.all ?? false, ops: reply.ops ?? [])
        }
    }

    /// What a device may do, as its `DeviceGrants` summarise it, in operations: the presets each
    /// flag stands for. `projects` goes with managing workspaces, which no flag tells apart.
    static func effective(_ grants: DeviceGrants) -> Effective {
        var ops: [String] = []
        if grants.terminals != .off { ops += view }
        if grants.terminals == .control { ops += control }
        if grants.workspaceManagement { ops += manage.filter { !groupOps.contains($0) } + ["projects"] }
        if grants.machineHome { ops.append("machine_home") }
        if grants.push { ops.append("push_register") }
        if grants.update == true { ops.append("daemon_update") }
        return Effective(all: false, ops: ops.map { Effective.Op(op: $0) })
    }

    /// Whether an action acts inside a project (so a project-limited grant can allow it) or on the
    /// whole computer.
    enum Scope: String, Sendable { case project, computer }

    /// The app actions greyed by the effective grants, with the op each needs (the fixture's
    /// `actions`).
    enum Action: String, CaseIterable, Sendable {
        case spawnAgent, renameAgent, killAgent, sendMessage, terminalInput, writeFile, createWorktree
        case deleteWorktree, deleteWorktreeLocal, publishProject, cloneProject, addProject, removeProject
        case openHome

        var op: String {
            switch self {
            case .spawnAgent: "spawn"
            case .renameAgent: "rename"
            case .killAgent: "kill"
            case .sendMessage: "conversation_send"
            case .terminalInput: "input"
            case .writeFile: "fs_write"
            case .createWorktree: "create_worktree"
            case .deleteWorktree: "delete_worktree"
            case .deleteWorktreeLocal: "delete_worktree_local"
            case .publishProject: "publish_project"
            case .cloneProject: "clone_project"
            case .addProject, .removeProject: "projects"
            case .openHome: "machine_home"
            }
        }

        var scope: Scope {
            switch self {
            case .cloneProject, .addProject, .removeProject, .openHome: .computer
            default: .project
            }
        }
    }

    /// Why an action is greyed: the errors table's `not_granted` title (the tooltip) and message.
    struct Refusal: Equatable, Sendable {
        let title: String
        let message: String
    }

    /// Nil when `action` is allowed on the computer (and in `project`, its `p-…` ID), or when the
    /// grants aren't known; else the words to grey it with.
    static func gate(_ grants: Effective?, _ action: Action, computerName: String?, project: String?) -> Refusal? {
        guard let grants, !grants.all else { return nil }
        let allowed = grants.ops.contains { entry in
            guard entry.op == action.op else { return false }
            guard let projects = entry.projects else { return true }
            return action.scope == .project && project.map(projects.contains) == true
        }
        guard !allowed,
            let shown = MeshErrors.present(
                code: "not_granted", computerName: computerName,
                detail: MeshErrors.Detail(op: action.op, projectId: project))
        else { return nil }
        return Refusal(title: shown.title, message: shown.message)
    }

    // MARK: - Presets (C42)

    /// pu_core's presets (`mesh::policy::presets`), each including the ones below it.
    enum Preset: String, CaseIterable, Sendable {
        case view, control, manage

        var title: String {
            switch self {
            case .view: "View"
            case .control: "Control"
            case .manage: "Full access"
            }
        }

        var ops: [String] {
            switch self {
            case .view: MeshGrants.view
            case .control: MeshGrants.view + MeshGrants.control
            case .manage: MeshGrants.view + MeshGrants.control + MeshGrants.manage
            }
        }
    }

    /// The operations that act on the whole computer: never limited to projects (ruling 11).
    static let groupOps = [
        "projects", "machine_home", "push_register", "mesh_join",
        "daemon_restart", "daemon_update", "wake",
    ]

    private static let view = [
        "status", "read", "logs", "health", "inventory", "resolve_agent", "agent_health", "machine_stats",
        "subscribe_machine_stats", "subscribe_projects", "subscribe_status", "subscribe_workspace", "subscribe_fs", "attach", "conversation_get",
        "conversation_poll", "conversation_subscribe", "conversation_attachment_read", "diff", "pulse", "fs_list",
        "fs_stat", "fs_read", "browser_attach", "sim_attach",
    ]
    private static let control = [
        "input", "resize", "claim_size", "spawn", "mirror_fetch", "kill", "suspend", "resume", "rename",
        "conversation_send", "conversation_submit", "conversation_submit_steered", "conversation_steer",
        "conversation_steer_tracked", "conversation_delivery", "conversation_unqueue", "conversation_interrupt",
        "conversation_respond", "conversation_retry", "conversation_compact", "conversation_set_model",
        "conversation_set_mode", "conversation_set_effort", "conversation_set_setting", "conversation_action",
        "browser", "sim",
    ]
    private static let manage = [
        "projects", "machine_home", "push_register", "fs_write", "fs_delete", "git_exec", "suggest_clone_dir",
        "clone_project", "cancel_clone", "publish_project", "create_worktree", "nested_worktree",
        "delete_worktree", "delete_worktree_local", "attach_file", "mirror_push",
    ]

    // MARK: - What a grant really allows

    /// What holding an operation allows besides (pu_core `mesh::policy::IMPLIED`).
    static let implied: [String: [String]] = [
        "projects": ["mesh_project_settings_get", "mesh_project_settings_update"],
        "spawn": [
            "get_config", "list_agent_defs", "get_agent_def", "list_swarm_defs", "get_swarm_def", "run_swarm",
            "role_list", "skills_list", "skill_read",
            "own_tool_list", "own_tool_save", "own_tool_switch", "own_tool_remove", "own_tool_try",
            "own_tools_find", "own_tools_bring_in", "own_tool_sign_in", "own_tool_signed_in", "own_tool_sign_out",
            "own_tool_catalog", "own_tool_call",
        ],
        "diff": ["worktree_changes"],
        "delete_worktree": ["host_branch"],
        "conversation_get": [
            "agent_triggers_get", "conversation_plan", "conversation_signed", "conversation_sign",
        ],
        "conversation_submit": [
            "list_templates", "get_template", "agent_trigger_add", "agent_trigger_add_preset",
            "agent_trigger_update", "agent_trigger_set", "agent_trigger_remove", "agent_trigger_report",
            "agent_pr_offer_dismiss", "agent_pr_subscribe", "list_trigger_presets", "get_trigger_preset",
            "commit_checks_get",
        ],
        "conversation_action": ["conversation_review_sources"],
    ]

    /// Every operation a grant can name: the ones listed here are in no preset, group or `implied`.
    static let operations: Set<String> = Set(Preset.manage.ops + groupOps + implied.values.joined()).union([
        "answer_workspace", "evaluate_gate", "mesh_join_announce", "mesh_project_settings_push", "workspace",
    ])

    /// What `ops` really allow: what each implies too, and none this version doesn't know.
    static func allowed(_ ops: some Sequence<String>) -> Set<String> {
        Set(ops.filter(operations.contains).flatMap { [$0] + (implied[$0] ?? []) })
    }

    // MARK: - Grants (MeshGrant, the policy's grants)

    /// One signed grant: `from` (a member, `*computers` or `*devices`) may call `ops` on `to`.
    struct Grant: Equatable, Sendable, Codable {
        let from: String
        let to: String
        let ops: [String]
        var projects: [String]? = nil
        var expiresAt: Int64? = nil

        private enum CodingKeys: String, CodingKey {
            case from, to, ops, projects
            case expiresAt = "expires_at"
        }

        init(from: String, to: String, ops: [String], projects: [String]? = nil, expiresAt: Int64? = nil) {
            self.from = from
            self.to = to
            self.ops = ops
            self.projects = projects
            self.expiresAt = expiresAt
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            from = try c.decode(String.self, forKey: .from)
            to = try c.decode(String.self, forKey: .to)
            ops = try c.decode([String].self, forKey: .ops)
            projects = try c.decodeIfPresent([String].self, forKey: .projects)
            expiresAt = try c.decodeIfPresent(Int64.self, forKey: .expiresAt)
        }

        /// Its ops less those that allow nothing: a group op in a grant limited to projects.
        var effectiveOps: [String] { projects == nil ? ops : ops.filter { !groupOps.contains($0) } }

        /// Every field, null ones included, as `pu mesh grant` sends it.
        func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(from, forKey: .from)
            try c.encode(to, forKey: .to)
            try c.encode(ops, forKey: .ops)
            try c.encode(projects, forKey: .projects)
            try c.encode(expiresAt, forKey: .expiresAt)
        }
    }

    /// The `mesh_grant` grants for `preset`, as `pu mesh grant --preset` signs them: one grant,
    /// limited to `projects` when given, with its group ops in a second, unscoped grant then.
    static func grants(_ preset: Preset, from: String, to: String, projects: [String]?) -> [Grant] {
        let scoped = projects != nil
        let groups = preset.ops.filter { scoped && groupOps.contains($0) }
        let rest = preset.ops.filter { !groups.contains($0) }
        var grants = [Grant(from: from, to: to, ops: rest, projects: projects)]
        if !groups.isEmpty { grants.append(Grant(from: from, to: to, ops: groups)) }
        return grants
    }

    /// A row's `mesh_ungrant` (Rev 2.8.4 rulings 16 and 19): remove exactly `exact`, the one grant
    /// equal to it, so an overlapping grant (View beside Control on the same computer) keeps
    /// everything. Nothing equal answers `MESH_GRANT_NOT_FOUND`.
    struct Ungrant: Equatable, Sendable {
        let from: String
        let to: String
        let exact: Grant
    }

    /// The code a row's Revoke… gets when its grant had already changed (ruling 19).
    static let grantNotFound = "MESH_GRANT_NOT_FOUND"

    /// One of a member's grants as Devices lists it.
    struct MemberGrant: Equatable, Sendable {
        /// "Every computer", the target's roster name, or its ID.
        let to: String
        /// The preset's title, or the ops.
        let label: String
        let projects: [String]?
        let expiresAt: Int64?
        /// What its Revoke… sends.
        let ungrant: Ungrant
    }

    /// The grants whose `from` is `member`, in policy order.
    static func memberGrants(_ grants: [Grant], member: String, names: [String: String]) -> [MemberGrant] {
        grants.filter { $0.from == member }.map { grant in
            MemberGrant(
                to: grant.to == "*computers" ? Text.everyComputer : names[grant.to] ?? grant.to,
                label: label(grant), projects: grant.projects, expiresAt: grant.expiresAt,
                ungrant: Ungrant(from: member, to: grant.to, exact: grant))
        }
    }

    /// "Grant…" on a refusal (ruling 17): one grant from this computer to the refusing member
    /// for the refused op, limited to its project unless the op acts on the whole computer. Nil
    /// for anything but a `not_granted` naming both, one no grant can fix, or outside a mesh.
    static func draft(code: String, detail: MeshErrors.Detail?, thisMember: String?) -> Grant? {
        guard code == "not_granted", let thisMember, let detail, detail.grantable != false,
            let member = detail.memberId, !member.isEmpty, let op = detail.op, !op.isEmpty
        else { return nil }
        let projects = detail.projectId.flatMap { groupOps.contains(op) ? nil : [$0] }
        return Grant(from: thisMember, to: member, ops: [op], projects: projects)
    }

    private static func label(_ grant: Grant) -> String {
        let held = allowed(grant.effectiveOps)
        let preset = Preset.allCases.first { preset in
            held == allowed(Grant(from: "", to: "", ops: preset.ops, projects: grant.projects).effectiveOps)
        }
        return preset?.title ?? grant.ops.joined(separator: ", ")
    }

    // MARK: - Words (the fixture's `texts`)

    enum Text {
        static let grant = "Grant\u{2026}"
        static let everyComputer = "Every machine"
        static let draftTitle = "Allow <op> on <name>?"
        static let draftMessage = "This signs a new mesh policy that lets this machine run <op> on <name><projects>."
        static let draftProjects = " in <projects>"
        static let draftConfirm = "Grant"
        static let remove = "Remove from mesh\u{2026}"
        static let removeTitle = "Remove <name> from the mesh?"
        static let removeMessage =
            "<name> is revoked at once: no machine in the mesh accepts it again, and it keeps nothing it could use to reconnect. Rejoining needs a new invite."
        static let removeConfirm = "Remove"
        static let recoveryTitle = "Enter the recovery key to remove <name>"
        static let recoveryMessage =
            "<name> can only be removed with the mesh's recovery key, shown once when the mesh was made. PurePoint doesn't keep it."
        static let recoveryField = "Recovery key"
        static let recoveryConfirm = "Remove"
        static let restart = "Restart PurePoint\u{2026}"
        static let restartTitle = "Restart PurePoint on <name>?"
        static let restartMessage =
            "Its agents stop, and can be resumed once PurePoint is back in a few seconds."
        static let restartConfirm = "Restart"
        static let update = "Update\u{2026}"
        static let updateTitle = "Update PurePoint on <name>?"
        static let updateConfirm = "Update"
        static let wake = "Wake"
        static let rename = "Rename…"
        static let renameTitle = "Rename <name>"
        static let renameMessage = "Every machine in the mesh shows the new name. Addresses that use the old one stop working."
        static let renameField = "Name"
        static let renameConfirm = "Rename"
        static let nameEmpty = "Enter a name."
        static let nameSpace = "A name is one word: no spaces."
        static let nameColon = "A name can't contain “:”."
        static let nameReserved = "“local” always means this machine. Choose another name."
        static let nameTaken = "<name> already has this name."
        static let notAdminMachine =
            "Only a mesh admin can rename or remove machines. You can make this Mac an admin in Settings › Machines & devices."
        static let notAdmin = "Only an admin can change access or remove a machine or device. Ask an admin."

        static func named(_ text: String, _ name: String) -> String {
            text.replacingOccurrences(of: "<name>", with: name)
        }

        /// The confirmation for a drafted grant on the computer named `name`.
        static func draft(_ grant: Grant, name: String) -> (title: String, message: String) {
            let op = grant.ops.joined(separator: ", ")
            let projects = grant.projects.map {
                draftProjects.replacingOccurrences(of: "<projects>", with: $0.joined(separator: ", "))
            } ?? ""
            func fill(_ text: String) -> String {
                named(text, name).replacingOccurrences(of: "<op>", with: op)
                    .replacingOccurrences(of: "<projects>", with: projects)
            }
            return (fill(draftTitle), fill(draftMessage))
        }
    }
}

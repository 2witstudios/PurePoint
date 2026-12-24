import Foundation

// MARK: - Chat triggers, their presets and commit checks (crates/pu-core/src/protocol/triggers.rs)

nonisolated extension AgentTriggersRequest {
    func encode(into c: inout KeyedEncodingContainer<DynamicCodingKey>) throws {
        switch self {
        case .get:
            try c.encode("agent_triggers_get", forKey: .key("type"))
        case .add(let triggers):
            try c.encode("agent_trigger_add", forKey: .key("type"))
            try c.encode(triggers, forKey: .key("triggers"))
        case .addPreset(let name):
            try c.encode("agent_trigger_add_preset", forKey: .key("type"))
            try c.encode(name, forKey: .key("name"))
        case .update(let id, let trigger):
            try c.encode("agent_trigger_update", forKey: .key("type"))
            try c.encode(id, forKey: .key("trigger_id"))
            try c.encode(trigger, forKey: .key("trigger"))
        case .set(let id, let state):
            try c.encode("agent_trigger_set", forKey: .key("type"))
            try c.encode(id, forKey: .key("trigger_id"))
            try c.encode(state, forKey: .key("state"))
        case .remove(let id):
            try c.encode("agent_trigger_remove", forKey: .key("type"))
            try c.encode(id, forKey: .key("trigger_id"))
        case .subscribe:
            try c.encode("agent_pr_subscribe", forKey: .key("type"))
        case .dismissOffer:
            try c.encode("agent_pr_offer_dismiss", forKey: .key("type"))
        }
    }
}

nonisolated extension TriggerPresetsRequest {
    func encode(into c: inout KeyedEncodingContainer<DynamicCodingKey>) throws {
        switch self {
        case .list:
            try c.encode("list_trigger_presets", forKey: .key("type"))
        case .save(let preset):
            try c.encode("save_trigger_preset", forKey: .key("type"))
            try c.encode(preset.name, forKey: .key("name"))
            try c.encode(preset.description, forKey: .key("description"))
            try c.encode(preset.triggers, forKey: .key("triggers"))
            try c.encode(preset.scope, forKey: .key("scope"))
        case .delete(let name, let scope):
            try c.encode("delete_trigger_preset", forKey: .key("type"))
            try c.encode(name, forKey: .key("name"))
            try c.encode(scope, forKey: .key("scope"))
        }
    }
}

nonisolated extension CommitChecksRequest {
    func encode(into c: inout KeyedEncodingContainer<DynamicCodingKey>) throws {
        switch self {
        case .get:
            try c.encode("commit_checks_get", forKey: .key("type"))
        case .set(let phase, let command, let enabled):
            try c.encode("commit_check_set", forKey: .key("type"))
            try c.encode(phase, forKey: .key("phase"))
            try c.encode(command, forKey: .key("command"))
            try c.encode(enabled, forKey: .key("enabled"))
        }
    }
}

nonisolated struct TriggerPresetsPayload: Decodable {
    let presets: [TriggerPreset]
}

// MARK: - Asking

/// The trigger requests of one project, over whatever carries requests to its daemon. A refusal
/// throws with the daemon's words.
struct TriggerService {
    let projectRoot: String
    let send: (DaemonRequest) async throws -> DaemonResponse

    func agent(_ agentId: String, _ request: AgentTriggersRequest) async throws -> AgentTriggers {
        let response = try await send(.agentTriggers(projectRoot: projectRoot, agentId: agentId, request))
        guard case .agentTriggers(let triggers) = response else { throw AgentControlFailure(response) }
        return triggers
    }

    func presets() async throws -> [TriggerPreset] {
        let response = try await send(.triggerPresets(projectRoot: projectRoot, .list))
        guard case .triggerPresets(let presets) = response else { throw AgentControlFailure(response) }
        return presets
    }

    func save(_ preset: TriggerPreset) async throws { try await change(.save(preset)) }

    func delete(_ preset: TriggerPreset) async throws { try await change(.delete(name: preset.name, preset.scope)) }

    func commitChecks(_ request: CommitChecksRequest) async throws -> CommitChecks {
        let response = try await send(.commitChecks(projectRoot: projectRoot, request))
        guard case .commitChecks(let checks) = response else { throw AgentControlFailure(response) }
        return checks
    }

    /// One chat's triggers, for its header and panel.
    func source(agentId: String) -> AgentChatTriggers.Source {
        .init(ask: { try await agent(agentId, $0) }, presets: presets, commitChecks: commitChecks)
    }

    private func change(_ request: TriggerPresetsRequest) async throws {
        let response = try await send(.triggerPresets(projectRoot: projectRoot, request))
        guard case .ok = response else { throw AgentControlFailure(response) }
    }
}

nonisolated extension AgentControlFailure {
    /// What went wrong when the daemon didn't answer as asked: its refusal, in words for a person.
    init(_ response: DaemonResponse) {
        guard case .error(let code, let message, _) = response else {
            self.init(message: "The machine answered in a way this app can't read.")
            return
        }
        self.init(message: MeshErrors.refusalText(code: code, message: message), code: code)
    }
}

import Foundation
import Observation

/// The person's own tools on every computer (TOOL-7), each list read from the daemon that keeps it and
/// followed while the page is open. The Windows app's counterpart is state/toolsState.ts.
@Observable
@MainActor
final class ToolsState {
    /// One computer's tools.
    struct PlaceTools: Identifiable, Equatable {
        var place: ToolPlace
        var infos: [OwnToolInfo] = []
        /// Whether they have been read, or tried, once.
        var isLoaded = false
        /// Why they could not be read.
        var failure: String?

        var id: String { place.id }
        var tools: [ListedTool] { infos.map { ListedTool(place: place, info: $0) } }
    }

    private(set) var places: [PlaceTools] = []
    /// Whether the computers are known yet.
    private(set) var hasPlaces = false
    /// The sign-ins the person has open in their browser, by tool.
    private(set) var signingIn: Set<ListedTool.ID> = []

    /// Called when a list was read that says something else.
    @ObservationIgnored var onChange: () async -> Void = {}

    @ObservationIgnored private let clientFor: (UUID?) -> DaemonClient
    @ObservationIgnored private let makeReturn: @MainActor () -> any SignInReturn
    @ObservationIgnored private var returns: [ListedTool.ID: any SignInReturn] = [:]
    /// How soon a computer that didn't answer is asked again.
    @ObservationIgnored private let again: Duration

    init(
        clientFor: @escaping (UUID?) -> DaemonClient = {
            ($0.map(DaemonEndpoint.machine) ?? .local).makeClient()
        }, makeReturn: @escaping @MainActor () -> any SignInReturn = { BrowserSignIn() }, again: Duration = .seconds(5)
    ) {
        (self.clientFor, self.makeReturn, self.again) = (clientFor, makeReturn, again)
    }

    var tools: [ListedTool] { places.flatMap(\.tools) }

    func tool(_ id: ListedTool.ID) -> ListedTool? { tools.first { $0.id == id } }

    var reachablePlaces: [ToolPlace] { places.map(\.place).filter(\.isReachable) }

    /// Whether there is something to show: a tool, or word from every computer that can be asked.
    var hasLoaded: Bool {
        hasPlaces && (places.contains { !$0.infos.isEmpty } || places.allSatisfy { $0.isLoaded || !$0.place.isReachable })
    }

    // MARK: - Lists

    /// Keeps the lists as they are on `computers`, until its task is cancelled. What was read of one stays
    /// while it is away.
    func follow(_ computers: [ToolPlace]) async {
        hasPlaces = true
        places = computers.map { place in
            var known = places.first { $0.place.machineId == place.machineId } ?? .init(place: place)
            known.place = place
            if !place.isReachable { known.failure = nil }
            return known
        }
        await onChange()
        await withTaskGroup(of: Void.self) { group in
            for place in computers where place.isReachable { group.addTask { await self.follow(place.machineId) } }
        }
    }

    private func follow(_ machineId: UUID?) async {
        var after: String?
        while !Task.isCancelled {
            do {
                let (revision, infos) = try await list(machineId, after: after)
                guard !Task.isCancelled else { return }
                if revision != after {
                    set(infos, on: machineId)
                    await onChange()
                }
                after = revision
            } catch {
                guard !Task.isCancelled else { return }
                change(machineId) { ($0.isLoaded, $0.failure) = (true, error.localizedDescription) }
                await onChange()
                after = nil
                try? await Task.sleep(for: again)
            }
        }
    }

    private func list(_ machineId: UUID?, after: String?) async throws -> (String, [OwnToolInfo]) {
        let response = try await ask(machineId, .ownToolList(after: after))
        guard case .ownTools(let revision, let infos) = response else { throw Self.unexpected }
        return (revision, infos)
    }

    private func change(_ machineId: UUID?, _ edit: (inout PlaceTools) -> Void) {
        guard let index = places.firstIndex(where: { $0.place.machineId == machineId }) else { return }
        var next = places[index]
        edit(&next)
        if next != places[index] { places[index] = next }
    }

    private func set(_ infos: [OwnToolInfo], on machineId: UUID?) {
        change(machineId) {
            $0.infos = infos.sorted {
                $0.tool.name.localizedStandardCompare($1.tool.name) == .orderedAscending
            }
            ($0.isLoaded, $0.failure) = (true, nil)
        }
    }

    private static let unexpected = AgentControlFailure(message: "Unexpected reply from the daemon")

    private func ask(_ machineId: UUID?, _ request: DaemonRequest) async throws -> DaemonResponse {
        let response = try await clientFor(machineId).send(request)
        guard case .error(let code, let message, _) = response else { return response }
        throw AgentControlFailure(
            message: code == "PARSE_ERROR" ? "Update PurePoint on that computer to have tools there." : message,
            code: code)
    }

    /// Asks for a change whose answer is the tool as it is then.
    @discardableResult
    private func askForTool(_ machineId: UUID?, _ request: DaemonRequest) async throws -> OwnToolInfo {
        guard case .ownTool(let info) = try await ask(machineId, request) else { throw Self.unexpected }
        let others = places.first { $0.place.machineId == machineId }?.infos.filter { $0.tool.name != info.tool.name }
        set((others ?? []) + [info], on: machineId)
        return info
    }

    // MARK: - Changes

    /// The tool as its computer has it now; nil when it is gone.
    func stored(_ draft: ToolDraft) async throws -> ToolDraft? {
        try await info(draft.tool.name, on: draft.machineId).map { ToolDraft($0.tool, on: draft.machineId) }
    }

    private func info(_ name: String, on machineId: UUID?) async throws -> OwnToolInfo? {
        try await list(machineId, after: nil).1.first { $0.tool.name == name }
    }

    /// Keeps what `draft` says, in the place of the tool it was made from.
    func save(_ draft: ToolDraft) async throws {
        let now = try await info(draft.tool.name, on: draft.machineId)
        var tool = draft.edited
        tool.off = now?.tool.off ?? false
        try await askForTool(
            draft.machineId, .ownToolSave(tool: tool, secrets: draft.secrets, change: now?.tool.name))
    }

    func add(_ tool: OwnTool, to place: ToolPlace) async throws {
        try await askForTool(place.machineId, .ownToolSave(tool: tool, secrets: [:], change: nil))
    }

    /// Has `secret` fetched with the command `line` each time the tool starts; nil: no longer.
    func fetch(_ secret: String, with line: String?, for tool: ListedTool) async throws {
        let (name, runs) = (tool.info.tool.name, tool.info.tool.runs)
        let from = line.map { OwnToolInfo.FetchedFrom.command(OwnTool.split($0)) }
        try await askForTool(tool.place.machineId, .ownToolFetch(name: name, runs: runs, secret: secret, from: from))
    }

    func turn(_ tool: ListedTool, on: Bool) async throws {
        try await askForTool(tool.place.machineId, .ownToolSwitch(name: tool.info.tool.name, on: on))
    }

    func tryAgain(_ tool: ListedTool) async throws {
        try await askForTool(tool.place.machineId, .ownToolTry(name: tool.info.tool.name))
    }

    func remove(_ tool: ListedTool) async throws {
        let name = tool.info.tool.name
        guard case .ok = try await ask(tool.place.machineId, .ownToolRemove(name: name)) else { throw Self.unexpected }
        change(tool.place.machineId) { $0.infos.removeAll { $0.tool.name == name } }
    }

    // MARK: - Bringing in

    /// The servers that harnesses on `place` have in their own settings.
    func find(on place: ToolPlace) async throws -> [FoundTool] {
        guard case .ownToolsFound(let found) = try await ask(place.machineId, .ownToolsFind) else {
            throw Self.unexpected
        }
        return found
    }

    func bringIn(_ names: [String], on place: ToolPlace) async throws {
        guard case .ownTools(_, let infos) = try await ask(place.machineId, .ownToolsBringIn(names: names)) else {
            throw Self.unexpected
        }
        set(infos, on: place.machineId)
    }

    // MARK: - Signing in

    /// Signs in to `tool` in the person's browser. Returns once that is done, or given up.
    func signIn(_ tool: ListedTool) async throws {
        guard signingIn.insert(tool.id).inserted else { return }
        let back = makeReturn()
        returns[tool.id] = back
        defer {
            back.close()
            // Given up and begun again, it is another's.
            if returns[tool.id] === back { endSignIn(tool.id) }
        }
        let (name, machineId) = (tool.info.tool.name, tool.place.machineId)
        let returnTo = try await back.open()
        guard case .ownToolSignInAt(let text) = try await ask(machineId, .ownToolSignIn(name: name, returnTo: returnTo)),
            let url = URL(string: text), ["http", "https"].contains(url.scheme?.lowercased())
        else { throw Self.unexpected }
        // Given up while the server was asked.
        guard returns[tool.id] === back else { return }
        back.show(url)
        guard let address = try await back.wait() else { return }
        try await askForTool(machineId, .ownToolSignedIn(name: name, address: address))
    }

    func cancelSignIn(_ tool: ListedTool) {
        returns[tool.id]?.close()
        endSignIn(tool.id)
    }

    private func endSignIn(_ id: ListedTool.ID) {
        returns[id] = nil
        signingIn.remove(id)
    }

    func signOut(_ tool: ListedTool) async throws {
        try await askForTool(tool.place.machineId, .ownToolSignOut(name: tool.info.tool.name))
    }
}

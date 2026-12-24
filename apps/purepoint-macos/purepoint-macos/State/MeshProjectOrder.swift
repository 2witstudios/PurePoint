import Foundation

/// The mesh's project order on an iPad, which has no daemon to follow it for it: read from the hub
/// when a session opens, and changed there by a move. A move shows at once and is made on the order
/// the hub holds then, since an order replaces the whole one: a copy read earlier would undo what
/// another machine moved since. It needs `projects` on the hub. The iPad keeps where its own new
/// worktrees go to itself.
@MainActor final class MeshProjectOrder {
    /// The hub's member ID, or nil in a mesh without one: then the order stays on this iPad.
    private(set) var hub: String?
    /// Asks the hub; throws when no answer came.
    var send: (DaemonRequest, _ hub: String) async throws -> DaemonResponse
    /// The projects on screen, sorted by an order.
    var groups: (_ order: [String]) -> [ProjectGroup] = { _ in [] }
    /// An order to show.
    var show: ([String]) -> Void = { _ in }
    /// Why a move wasn't made.
    var refuse: (String) -> Void = { _ in }

    /// The order the hub last answered with.
    private var held: [String]?
    /// The last move asked for; the next waits for it.
    private var last: Task<Void, Never>?
    private var pending = 0

    init(send: @escaping (DaemonRequest, String) async throws -> DaemonResponse) { self.send = send }

    /// The signed policy names `hub`.
    func follow(_ hub: String?) {
        guard hub != self.hub else { return }
        self.hub = hub
        held = nil
        read()
    }

    /// Reads the hub's order. One that can't be read (no grant there, or no answer) leaves what shows.
    func read() {
        guard let hub else { return }
        Task {
            guard case .success(let order) = await ask(.meshProjectSettingsGet, hub: hub), hub == self.hub
            else { return }
            held = order
            // A move still waiting shows its own, made on this one.
            if pending == 0 { show(order) }
        }
    }

    /// Moves project `id` to just before `target` (nil: to the end), which the app shows already.
    /// `before` is what it showed until then, put back if the hub was never read.
    func move(_ id: String, before target: String?, from before: [String]) {
        guard let hub else { return }
        pending += 1
        let earlier = last
        last = Task {
            await earlier?.value
            let result = await moved(id, before: target, hub: hub)
            pending -= 1
            guard hub == self.hub else { return }
            if case .success(let order) = result { held = order }
            // The last of several puts the outcome of them all on screen.
            if pending == 0 { show(held ?? before) }
            if case .failure(let refusal) = result { refuse(refusal.message) }
        }
    }

    private func moved(_ id: String, before target: String?, hub: String) async -> Result<[String], Refusal> {
        let read = await ask(.meshProjectSettingsGet, hub: hub)
        guard case .success(let saved) = read else { return read }
        held = saved
        let groups = groups(saved), others = groups.map(\.id).filter { $0 != id }
        let index = target.flatMap { others.firstIndex(of: $0) } ?? others.count
        guard let next = ProjectGroupOrder.moving(id, to: index, in: groups, saved: saved) else { return read }
        return await ask(.meshProjectSettingsUpdate(.order(next)), hub: hub)
    }

    private struct Refusal: Error { let message: String }

    private func ask(_ request: DaemonRequest, hub: String) async -> Result<[String], Refusal> {
        func refusal(_ code: String) -> Result<[String], Refusal> {
            .failure(Refusal(message: MeshErrors.describe(code: code, message: "", detail: .init(memberId: hub))))
        }
        switch try? await send(request, hub) {
        case .projectSettings(let settings): return .success(settings.order)
        // A hub from before devices could ask names the request itself: no grant helps there.
        case .error("not_granted", _, let detail) where detail?.op == "mesh_project_settings_get":
            return refusal("PEER_VERSION")
        case .error(_, let message, _): return .failure(Refusal(message: message))
        case .some: return refusal("PEER_VERSION")
        case nil: return refusal("PEER_UNREACHABLE")
        }
    }
}

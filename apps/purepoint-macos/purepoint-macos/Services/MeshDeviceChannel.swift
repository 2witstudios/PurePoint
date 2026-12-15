import Foundation

// Requests and events over one open `pu-device/1` session (C45; #585's device bridge): the bridge's
// v1 wire, where each request is `{version: 1, id, clientId, op, …}` with the member ID as its
// client ID and is answered by a `receipt` carrying the same ID. Everything else the bridge sends
// is an event (`terminal.output`, `terminal.closed`, …), handed on as its JSON bytes. The iPhone
// and the iPad both compile this.

/// A request the computer refused, with the daemon's code when it gave one (`not_granted`,
/// `REVOKED`, `PEER_BUSY`, …).
nonisolated struct MeshDeviceRequestError: LocalizedError, Equatable, Sendable {
    let message: String
    let code: String?
    var errorDescription: String? { message }
}

/// One message the bridge sent, sorted on the reading task so the main actor sees only its result.
nonisolated enum MeshDeviceIncoming: Equatable, Sendable {
    /// `data` is the receipt's `data` as JSON (`null` when it had none).
    case receipt(id: String, result: Result<Data, MeshDeviceRequestError>)
    case event(Data)
    /// Not JSON, or a receipt without an ID: the bridge broke the wire.
    case malformed

    static func parse(_ text: String) -> MeshDeviceIncoming {
        let bytes = Data(text.utf8)
        guard let object = (try? JSONSerialization.jsonObject(with: bytes)) as? [String: Any],
              let type = object["type"] as? String
        else { return .malformed }
        guard type == "receipt" else { return .event(bytes) }
        guard let id = object["id"] as? String, !id.isEmpty else { return .malformed }
        if object["ok"] as? Bool == true {
            let data = object["data"].flatMap { try? JSONSerialization.data(withJSONObject: $0, options: [.fragmentsAllowed]) }
            return .receipt(id: id, result: .success(data ?? Data("null".utf8)))
        }
        let message = (object["error"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "The computer refused this request."
        return .receipt(id: id, result: .failure(MeshDeviceRequestError(message: message, code: object["code"] as? String)))
    }
}

/// The request side of a session: matches receipts to requests, and ends every pending one when
/// the session closes. Events go to `onEvent`; the end of the session to `onClose`, once.
@MainActor final class MeshDeviceChannel {
    let session: MeshDeviceSession
    let memberID: String
    var onEvent: (Data) -> Void = { _ in }
    /// The reason the session ended, nil when it was closed here.
    var onClose: (String?) -> Void = { _ in }

    private var pending: [String: CheckedContinuation<Data, Error>] = [:]
    private var timeouts: [String: Task<Void, Never>] = [:]
    private var reader: Task<Void, Never>?
    private(set) var isOpen = true

    init(session: MeshDeviceSession, memberID: String) {
        self.session = session
        self.memberID = memberID
    }

    /// Starts reading. Call once, after setting the handlers.
    func start() {
        let session = session
        reader = Task.detached(priority: .userInitiated) { [weak self] in
            var reason: String?
            do {
                while let text = try await session.receive() {
                    let incoming = MeshDeviceIncoming.parse(text)
                    let keep = await self?.deliver(incoming) ?? false
                    if !keep { break }
                }
            } catch {
                reason = Self.describe(error)
            }
            await self?.finish(reason ?? "The computer closed the session.")
        }
    }

    /// Sends `op` and waits for its receipt; the result is the receipt's `data` as JSON.
    func request(_ op: String, fields: [String: Any] = [:], timeout: Double = 35) async throws -> Data {
        guard isOpen else { throw MeshDeviceRequestError(message: "The session to this computer has ended.", code: nil) }
        let id = UUID().uuidString
        var record = fields
        record["version"] = 1
        record["id"] = id
        record["clientId"] = memberID
        record["op"] = op
        let text = String(decoding: try JSONSerialization.data(withJSONObject: record), as: UTF8.self)
        return try await withCheckedThrowingContinuation { continuation in
            pending[id] = continuation
            timeouts[id] = Task { [weak self] in
                try? await Task.sleep(nanoseconds: UInt64(timeout * 1_000_000_000))
                guard !Task.isCancelled else { return }
                self?.resolve(id, .failure(MeshDeviceRequestError(
                    message: "No answer from the computer. The request may or may not have run.", code: nil)))
            }
            let session = session
            Task { [weak self] in
                do { try await session.send(text) } catch { self?.resolve(id, .failure(error)) }
            }
        }
    }

    /// Ends the session from this side; pending requests fail and `onClose` gets nil.
    func close() {
        guard isOpen else { return }
        end(nil)
        session.close()
    }

    private func deliver(_ incoming: MeshDeviceIncoming) -> Bool {
        guard isOpen else { return false }
        switch incoming {
        case let .receipt(id, result): resolve(id, result.mapError { $0 as Error })
        case let .event(bytes): onEvent(bytes)
        case .malformed:
            end("The computer sent something this app can't read. Update PurePoint on both.")
            session.close()
            return false
        }
        return true
    }

    private func finish(_ reason: String) {
        guard isOpen else { return }
        end(reason)
    }

    private func end(_ reason: String?) {
        isOpen = false
        reader?.cancel()
        let waiting = pending
        pending = [:]
        for timeout in timeouts.values { timeout.cancel() }
        timeouts = [:]
        for continuation in waiting.values {
            continuation.resume(throwing: MeshDeviceRequestError(
                message: "The session to this computer ended before it answered. The request may or may not have run.", code: nil))
        }
        onClose(reason)
    }

    private func resolve(_ id: String, _ result: Result<Data, Error>) {
        timeouts.removeValue(forKey: id)?.cancel()
        pending.removeValue(forKey: id)?.resume(with: result)
    }

    nonisolated static func describe(_ error: Error) -> String {
        if let failure = error as? MeshDeviceDialer.Failure { return MeshDeviceCopy.message(failure) }
        return (error as? LocalizedError)?.errorDescription ?? String(describing: error)
    }
}

/// What the device says when a session can't open or ends badly.
nonisolated enum MeshDeviceCopy {
    static func message(_ failure: MeshDeviceDialer.Failure) -> String {
        switch failure {
        case let .route(route):
            switch route {
            case .noRoute: "This device knows no address for that computer. Join again from an invite it shows, or set up a hub."
            case .notOffered: "That computer can't take device sessions right now. On it, `pu mesh status` says why."
            case let .refusedIdentity(why): "That computer's certificate didn't pass this device's check (\(why))."
            case .timedOut: "No route to that computer answered. Check that it's on and on the same network or Tailscale."
            case .notHeld, .wrongProtocol, .failed: "Couldn't reach that computer: \(route.description)."
            }
        case .busy: "That computer is busy. Try again in a moment."
        case let .refused(status): "That computer refused the session (HTTP \(status)). This device may have been removed from the mesh."
        case .upgrade, .frames: "That computer answered in a way this app can't read. Update PurePoint on both."
        case .hello: "That computer's hello didn't match this device or the computer dialled."
        case .exporter: "Couldn't prove this device's Secure Enclave key on the session."
        case .closed: "That computer closed the session. This device may have been removed from the mesh."
        case .timedOut: "That computer didn't finish opening the session in time."
        case let .connection(detail): "The session failed: \(detail)"
        }
    }
}

/// The `agents` answer on a device session, as the iPad lists it: the computer's machine and its
/// agents (the device bridge serves only the computer it runs on, `local`).
nonisolated struct MeshDeviceMachine: Equatable, Identifiable, Sendable {
    let id: String
    let name: String
    let online: Bool
    let error: String?
    let agents: [Agent]

    struct Agent: Equatable, Identifiable, Sendable {
        let id: String
        let name: String
        let agentType: String
        let state: String
        let phase: String?
    }

    /// Reads the `agents` receipt's data; nil when it isn't an inventory.
    static func inventory(_ data: Data) -> [MeshDeviceMachine]? {
        guard let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let machines = object["machines"] as? [[String: Any]]
        else { return nil }
        return machines.compactMap { machine in
            guard let id = machine["id"] as? String, let name = machine["name"] as? String else { return nil }
            let agents = (machine["agents"] as? [[String: Any]] ?? []).compactMap { agent -> Agent? in
                guard let id = agent["id"] as? String else { return nil }
                return Agent(id: id, name: agent["name"] as? String ?? id, agentType: agent["agentType"] as? String ?? "",
                             state: agent["state"] as? String ?? "", phase: agent["phase"] as? String)
            }
            return MeshDeviceMachine(id: id, name: name, online: machine["online"] as? Bool ?? false,
                                     error: machine["error"] as? String, agents: agents)
        }
    }
}

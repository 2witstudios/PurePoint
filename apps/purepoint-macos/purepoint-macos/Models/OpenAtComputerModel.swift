import Foundation
import Observation

extension DaemonProtocol {
    /// The first protocol whose daemon answers `suggest_clone_dir`, `clone_project` and
    /// `cancel_clone` (contract C7; pu-cli's `PROJECT_PLACEMENT_PROTOCOL`). Only such a daemon is
    /// sent them, and Open at <computer>… is not offered for any other (C5 Rev 2.1).
    static let projectPlacementProtocol = 24

    /// Whether a daemon that reported `version` speaks project placement; an unknown one does not.
    static func speaksProjectPlacement(_ version: Int?) -> Bool {
        guard let version else { return false }
        return version >= projectPlacementProtocol
    }
}

/// The Open at <computer> sheet's state (MESH-PROJ.4, contract C5): clone a project's remote
/// onto a computer that has no checkout of it, with that computer's own git credentials. The
/// destination, the clone's progress, cancelling and the error messages live here, apart from
/// the view, so both platforms' tests read them directly.
@MainActor
@Observable
final class OpenAtComputerModel: Identifiable {
    nonisolated let id = UUID()
    let projectName: String
    /// The project the clone joins.
    let groupId: String
    /// The remote to clone, credentials already stripped by the daemon that reported it.
    let remoteURL: String
    /// The computer to clone onto: nil is Local.
    let machineId: UUID?
    let computerName: String
    /// What runs on the new checkout once it is in: the spawn the palette sent to this computer.
    @ObservationIgnored var then: ((ProjectState) -> Void)?

    var destination = ""
    /// A clone in flight: its request ID, while it runs.
    private(set) var requestId: String?
    /// The last progress frame's phase and percent.
    private(set) var phase: String?
    private(set) var percent: Int?
    /// Cancel was sent; the sheet says "Cancelling…" until the clone itself answers: `CANCELLED`
    /// closes it silently, and a result that wins the race is applied as a success (C5 Rev 2.1).
    private(set) var isCancelling = false
    /// The clone ended by Cancel: the sheet closes without an error.
    private(set) var wasCancelled = false
    /// The last failure, shown inline; the sheet stays open for a retry.
    private(set) var errorMessage: String?

    init(projectName: String, groupId: String, remoteURL: String, machineId: UUID?, computerName: String) {
        self.projectName = projectName
        self.groupId = groupId
        self.remoteURL = remoteURL
        self.machineId = machineId
        self.computerName = computerName
    }

    var title: String { "Open \(projectName) at \(computerName)" }

    var trimmedDestination: String { destination.trimmingCharacters(in: .whitespacesAndNewlines) }

    var isCloning: Bool { requestId != nil }

    var canOpen: Bool { !trimmedDestination.isEmpty && !isCloning }

    /// What the sheet says while the clone runs.
    var phaseText: String { Self.phaseText(phase) }

    /// The progress bar's fraction, when the daemon reported a percent.
    var fraction: Double? { percent.map { Double(min(max($0, 0), 100)) / 100 } }

    nonisolated static func phaseText(_ phase: String?) -> String {
        switch phase {
        case "receiving": "Receiving objects\u{2026}"
        case "resolving": "Resolving deltas\u{2026}"
        case "checkout": "Checking out\u{2026}"
        default: "Connecting\u{2026}"
        }
    }

    func cloneRequest(requestId: String) -> DaemonRequest {
        .cloneProject(requestId: requestId, remoteUrl: remoteURL, destDir: trimmedDestination)
    }

    /// Prefills the destination with the daemon's suggestion (C5's default: beside its most
    /// recently registered project, else Home). A failure, or a folder already typed, leaves the
    /// field as it is.
    func loadSuggestion(send: (DaemonRequest) async throws -> DaemonResponse) async {
        guard case .suggestedCloneDir(let path)? = try? await send(.suggestCloneDir(remoteUrl: remoteURL)),
            !path.isEmpty, trimmedDestination.isEmpty
        else { return }
        destination = path
    }

    /// Runs the clone through `stream` (the computer's own daemon, one connection) and returns
    /// the cloned checkout's root and identity, or nil with `errorMessage` set (or
    /// `wasCancelled`). Nothing is registered on the client: the daemon registers the clone.
    func clone(
        requestId: String = UUID().uuidString,
        stream: (DaemonRequest) -> AsyncThrowingStream<DaemonResponse, any Error>
    ) async -> (root: String, identity: ProjectIdentity)? {
        guard canOpen else { return nil }
        self.requestId = requestId
        phase = nil
        percent = nil
        errorMessage = nil
        isCancelling = false
        wasCancelled = false
        defer {
            self.requestId = nil
            isCancelling = false
        }
        do {
            for try await response in stream(cloneRequest(requestId: requestId)) {
                switch response {
                case .cloneProgress(let id, let phase, let percent) where id == requestId:
                    self.phase = phase
                    self.percent = percent
                case .cloneProjectResult(let id, let root, let identity) where id == requestId:
                    return (root, identity)
                case .error(let code, let message, _):
                    if code == "CANCELLED" || isCancelling {
                        wasCancelled = true
                    } else {
                        errorMessage = self.message(forCode: code, message: message)
                    }
                    return nil
                default:
                    continue
                }
            }
            if isCancelling {
                wasCancelled = true
            } else {
                errorMessage = "\(computerName) stopped answering before the clone finished."
            }
        } catch {
            if isCancelling {
                wasCancelled = true
            } else {
                errorMessage = error.localizedDescription
            }
        }
        return nil
    }

    /// Asks the daemon to stop the clone in flight (`cancel_clone`, on its own connection). Its
    /// `ok` is answered at once and only means the cancel was sent; the clone's own answer then
    /// ends it (C5 Rev 2.1).
    func cancel(send: (DaemonRequest) async throws -> DaemonResponse) async {
        guard let requestId, !isCancelling else { return }
        isCancelling = true
        _ = try? await send(.cancelClone(requestId: requestId))
    }

    /// Open was asked of a daemon below `DaemonProtocol.projectPlacementProtocol`, which is not
    /// sent `clone_project`; the menu does not offer it, so this only guards a stale sheet.
    func refuseOutdatedDaemon() {
        errorMessage = "\(computerName)'s daemon can't open projects yet. Update PurePoint there."
    }

    /// What the sheet says for a daemon error (C5's codes).
    func message(forCode code: String, message: String) -> String {
        switch code {
        case "AUTH_FAILED":
            return "\(computerName) couldn't sign in to the remote. Check its git credentials. \(message)"
        case "HOST_KEY":
            return "\(computerName) doesn't trust the remote's host key yet. \(message)"
        case "DEST_EXISTS":
            return "That folder already exists and isn't empty. Choose another folder."
        case "NO_SPACE":
            return "\(computerName) is out of disk space. \(message)"
        case "NETWORK":
            // Also a remote that answers but is not a git repository (C5).
            return "\(computerName) couldn't reach the remote, or it isn't a git repository. \(message)"
        case "INVALID_REMOTE":
            return "\(computerName) can't clone that remote URL. \(message)"
        case "INVALID_ARGUMENT":
            return "\(computerName) couldn't start the clone. Check the folder. \(message)"
        case "PARSE_ERROR"
        where message.hasPrefix("unknown variant `clone_project`")
            || message.hasPrefix("unknown variant `suggest_clone_dir`"):
            return "\(computerName)'s daemon can't open projects yet. Update PurePoint there."
        default:
            return message
        }
    }
}

extension DaemonClient {
    /// Sends `request` on one connection and yields every reply until a terminal one (an error,
    /// or a `clone_project_result`), the daemon closing it, or the consumer stopping.
    nonisolated func responses(for request: DaemonRequest) -> AsyncThrowingStream<DaemonResponse, any Error> {
        AsyncThrowingStream { continuation in
            let holder = StreamHolder()
            let task = Task {
                defer { holder.close() }
                do {
                    let (stream, reader) = try await connect()
                    holder.hold(stream)
                    try await Self.write(request, to: stream)
                    while !Task.isCancelled {
                        let response = Self.parse(try await reader.readLine())
                        continuation.yield(response)
                        switch response {
                        case .error, .cloneProjectResult:
                            continuation.finish()
                            return
                        default:
                            continue
                        }
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            // Closing the connection ends a pending read, so stopping never waits on the daemon.
            continuation.onTermination = { _ in
                task.cancel()
                holder.close()
            }
        }
    }
}

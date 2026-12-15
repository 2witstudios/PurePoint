import Foundation
import Observation

/// The Publish sheet's state (MESH-PROJ.3, contract C4): add a remote to a checkout that has
/// none and push its current branch. Validation, the request and the error messages live here,
/// apart from the view, so both platforms' tests read them directly.
@MainActor
@Observable
final class PublishProjectModel: Identifiable {
    nonisolated let id = UUID()
    let projectName: String
    /// The checkout's root as its daemon knows it.
    let root: String
    /// The computer the checkout is on, as the sidebar names it.
    let computerName: String
    /// The branch a push would publish; nil (detached, or unknown) offers no push.
    let currentBranch: String?
    /// The checkout the sheet publishes; nil in tests that only check the form.
    @ObservationIgnored weak var project: ProjectState?

    var remoteURL = ""
    var remoteName = PublishProjectModel.defaultRemoteName
    var push = true
    private(set) var isPublishing = false
    /// The last failure, shown inline; the sheet stays open.
    private(set) var errorMessage: String?

    nonisolated static let defaultRemoteName = "origin"

    init(projectName: String, root: String, computerName: String, currentBranch: String?) {
        self.projectName = projectName
        self.root = root
        self.computerName = computerName
        self.currentBranch = currentBranch?.isEmpty == false ? currentBranch : nil
    }

    var title: String { "Publish \(projectName)" }

    /// Whether the sheet offers the push toggle: only with a branch to push.
    var offersPush: Bool { currentBranch != nil }

    var pushLabel: String { "Push \(currentBranch ?? "")" }

    var subtitle: String {
        offersPush
            ? "Adds a remote to \(root) on \(computerName) and pushes the current branch."
            : "Adds a remote to \(root) on \(computerName)."
    }

    var trimmedURL: String { remoteURL.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// The remote name to send: nil for the daemon's default (`origin`) or an empty field.
    var requestedRemoteName: String? {
        let name = remoteName.trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty || name == Self.defaultRemoteName ? nil : name
    }

    /// The name the error for an existing remote names.
    private var effectiveRemoteName: String { requestedRemoteName ?? Self.defaultRemoteName }

    var canPublish: Bool { !trimmedURL.isEmpty && !isPublishing }

    /// The `publish_project` request the form describes.
    var request: DaemonRequest {
        .publishProject(
            projectRoot: root, remoteUrl: trimmedURL, remoteName: requestedRemoteName, push: offersPush && push)
    }

    /// Sends the request through `send` (the checkout's own daemon) and returns the identity the
    /// daemon reported, or nil with `errorMessage` set.
    func publish(send: (DaemonRequest) async throws -> DaemonResponse) async -> ProjectIdentity? {
        guard canPublish else { return nil }
        isPublishing = true
        errorMessage = nil
        defer { isPublishing = false }
        do {
            let response = try await send(request)
            switch response {
            case .publishProjectResult(_, let identity, _):
                return identity
            case .error(let code, let message, _):
                errorMessage = self.message(forCode: code, message: message)
            default:
                errorMessage = "\(computerName) did not publish \(projectName)."
            }
        } catch {
            errorMessage = error.localizedDescription
        }
        return nil
    }

    /// What the sheet says for a daemon error (C4's codes).
    func message(forCode code: String, message: String) -> String {
        switch code {
        case "INVALID_REMOTE":
            return "Couldn't reach that remote. \(message)"
        case "REMOTE_EXISTS":
            return "This repository already has a remote named \(effectiveRemoteName). Choose another name."
        case "PUSH_FAILED":
            return "The push failed. \(message)"
        case "PARSE_ERROR" where message.hasPrefix("unknown variant `publish_project`"):
            return "\(computerName)'s daemon can't publish projects yet. Update PurePoint there."
        default:
            return message
        }
    }
}

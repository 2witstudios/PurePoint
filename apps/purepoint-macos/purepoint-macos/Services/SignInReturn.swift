import Foundation
import Network

#if os(iOS)
    import AuthenticationServices
    import UIKit
#else
    import AppKit
#endif

/// Where the person's browser comes back to after they sign in to a tool of their own (TOOL-5): an
/// address on this device that takes one answer. The daemon's counterpart is pu-transport's sign_in.rs.
@MainActor
protocol SignInReturn: AnyObject {
    /// Starts listening, and says where the sign-in shall send the browser.
    func open() async throws -> String
    /// Shows the page the person signs in on.
    func show(_ url: URL)
    /// The whole address the browser went to, a secret; nil once the person gave up.
    func wait() async throws -> String?
    /// Stops listening, and gives up a `wait`.
    func close()
}

/// One sign-in, in the default browser on the Mac and in the system's sign-in sheet on the iPad, where
/// the app has to stay in front to be listening.
@MainActor
final class BrowserSignIn: SignInReturn {
    /// How long the person has: the daemon gives them as long.
    static let limit: Duration = .seconds(15 * 60)

    private var listener: LoopbackAnswer?
    private var host = ""
    #if os(iOS)
        private var session: ASWebAuthenticationSession?
        private let anchor = SignInAnchor()
    #endif

    func open() async throws -> String {
        let listener = LoopbackAnswer()
        self.listener = listener
        host = "http://127.0.0.1:\(try await listener.start())"
        return host + LoopbackAnswer.path
    }

    func show(_ url: URL) {
        #if os(iOS)
            let session = ASWebAuthenticationSession(url: url, callback: .customScheme("purepoint-sign-in")) {
                [weak self] _, _ in
                // Closed by the person: the browser never comes back to this scheme.
                Task { @MainActor in self?.close() }
            }
            session.presentationContextProvider = anchor
            self.session = session
            session.start()
        #else
            NSWorkspace.shared.open(url)
        #endif
    }

    func wait() async throws -> String? {
        guard let listener else { return nil }
        let timer = Task { [weak listener] in
            try await Task.sleep(for: Self.limit)
            listener?.finish(.failure(AgentControlFailure(message: "Nobody signed in.")))
        }
        defer {
            timer.cancel()
            close()
        }
        return try await listener.answer().map { host + $0 }
    }

    func close() {
        listener?.finish(.success(nil))
        listener = nil
        #if os(iOS)
            session?.cancel()
            session = nil
        #endif
    }
}

#if os(iOS)
    private final class SignInAnchor: NSObject, ASWebAuthenticationPresentationContextProviding {
        func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
            NSApp.keyWindow ?? ASPresentationAnchor()
        }
    }
#endif

/// Listens on 127.0.0.1, answers every browser that asks, and keeps the first request for `path`.
nonisolated final class LoopbackAnswer: @unchecked Sendable {
    static let path = "/signed-in"
    private static let largestHead = 64 * 1024
    /// A browser opens connections that it says nothing on.
    private static let headLimit: TimeInterval = 5

    private let queue = DispatchQueue(label: "purepoint.sign-in")
    // All on `queue`.
    private var listener: NWListener?
    private var result: Result<String?, any Error>?
    private var waiting: CheckedContinuation<String?, any Error>?
    private var starting: CheckedContinuation<UInt16, any Error>?

    /// The port it listens on.
    func start() async throws -> UInt16 {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        let listener = try NWListener(using: parameters)
        listener.newConnectionHandler = { [weak self] in self?.take($0) }
        listener.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready: self?.started(.success(listener.port?.rawValue ?? 0))
            case .failed(let error):
                self?.started(.failure(error))
                // Such as an iPad that let the app sleep.
                self?.finish(.failure(error))
            case .waiting(let error): self?.started(.failure(error))
            case .cancelled: self?.started(.failure(CancellationError()))
            default: break
            }
        }
        return try await withCheckedThrowingContinuation { continuation in
            queue.async {
                self.starting = continuation
                self.listener = listener
                listener.start(queue: self.queue)
            }
        }
    }

    private func started(_ port: Result<UInt16, any Error>) {
        starting?.resume(with: port)
        starting = nil
    }

    /// The path and query the browser came back with; nil once given up.
    func answer() async throws -> String? {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                if let result = self.result { continuation.resume(with: result) } else { self.waiting = continuation }
            }
        }
    }

    /// Ends it: only the first result counts.
    func finish(_ result: Result<String?, any Error>) {
        queue.async {
            guard self.result == nil else { return }
            self.result = result
            self.waiting?.resume(with: result)
            self.waiting = nil
            self.listener?.cancel()
            self.listener = nil
        }
    }

    private func take(_ connection: NWConnection) {
        connection.start(queue: queue)
        queue.asyncAfter(deadline: .now() + Self.headLimit) { connection.cancel() }
        read(connection, head: Data())
    }

    private func read(_ connection: NWConnection, head: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: Self.largestHead) { [weak self] data, _, done, error in
            guard let self else { return connection.cancel() }
            let head = head + (data ?? Data())
            let isWhole = head.range(of: Data("\r\n\r\n".utf8)) != nil
            if !isWhole, !done, error == nil, head.count < Self.largestHead {
                return self.read(connection, head: head)
            }
            self.reply(connection, to: Self.path(in: head))
        }
    }

    private func reply(_ connection: NWConnection, to path: String?) {
        let said = path == nil ? "Nothing here." : "You can close this page and go back to PurePoint."
        let page = """
            HTTP/1.1 \(path == nil ? "404 Not Found" : "200 OK")\r
            Content-Type: text/html; charset=utf-8\r
            Content-Length: \(said.utf8.count)\r
            Referrer-Policy: no-referrer\r
            Connection: close\r
            \r
            \(said)
            """
        connection.send(
            content: Data(page.utf8), contentContext: .finalMessage, isComplete: true,
            completion: .contentProcessed { [weak self] _ in
                connection.cancel()
                if let path { self?.finish(.success(path)) }
            })
    }

    /// Where a request goes, when that ends a sign-in.
    static func path(in head: Data) -> String? {
        let line = String(decoding: head, as: UTF8.self).prefix { !$0.isNewline }
        let words = line.split(separator: " ")
        guard words.count > 1, words[0] == "GET", words[1].hasPrefix("\(path)?") else { return nil }
        return String(words[1])
    }
}

import Foundation

/// Follows the local daemon's `SubscribeMesh` stream (C44): a snapshot of every other roster
/// computer's state, then one event per change, each replacing that member's whole entry. The
/// frames are raw `MeshFrame` lines, not `Response`s. While a subscriber is open the daemon
/// probes the roster every 30 s; the app holds one for its lifetime (R18: one stream, no polling).
/// Reconnects with backoff, as `DaemonProjectsSubscription` does; a reconnect begins with a
/// fresh snapshot, so nothing is merged across connections.
actor MeshSubscription {
    private var connection: (any DaemonByteStream)?
    private var stopped = false
    private let client: DaemonClient

    private static let initialBackoff: Duration = .milliseconds(500)
    private static let maxBackoff: Duration = .seconds(10)

    init(client: DaemonClient = DaemonEndpoint.local.makeClient()) {
        self.client = client
    }

    /// Delivers each frame until `stop()`. `onFrame` hears nil when the stream is lost, so the
    /// view can show its rows as not known rather than as last seen.
    func start(onFrame: @escaping @MainActor (MeshDeviceCatalog.StreamMessage?) -> Void) async {
        var backoff = Self.initialBackoff
        while !stopped {
            do {
                try await run(onFrame: onFrame)
                backoff = Self.initialBackoff
            } catch is CancellationError {
                return
            } catch {
                if !stopped { await onFrame(nil) }
            }
            guard !stopped else { return }
            do { try await Task.sleep(for: backoff) } catch { return }
            backoff = min(backoff * 2, Self.maxBackoff)
        }
    }

    func stop() {
        stopped = true
        connection?.close()
        connection = nil
    }

    private func run(onFrame: @escaping @MainActor (MeshDeviceCatalog.StreamMessage?) -> Void) async throws {
        let (conn, reader) = try await client.connect()
        guard !stopped else {
            conn.close()
            return
        }
        connection?.close()
        connection = conn
        try await DaemonClient.write(.subscribeMesh, to: conn)
        while !stopped {
            let line = try await reader.readLine()
            if let frame = try? JSONDecoder().decode(MeshDeviceCatalog.StreamMessage.self, from: line) {
                await onFrame(frame)
            } else if case .error = MeshReply.decode(line) {
                // Refused (outside a mesh, or an older daemon): not a stream to wait on.
                throw DaemonStatusError.unexpectedResponse
            }
        }
    }
}

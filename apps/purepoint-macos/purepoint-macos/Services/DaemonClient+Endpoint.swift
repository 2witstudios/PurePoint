import Foundation

// Resolving a daemon's socket path to the transport that reaches it, on the Mac and the iPad. The
// iPhone reaches daemons only over its mesh session, so it doesn't compile this.

nonisolated extension DaemonClient {
    convenience init(socketPath: String? = nil, transport: (any DaemonTransport)? = nil) {
        #if os(iOS)
        let namesNoDaemon = socketPath == nil && transport == nil
        #endif
        let socketPath =
            socketPath
            ?? {
                #if os(macOS)
                let home = FileManager.default.homeDirectoryForCurrentUser.path
                #else
                let home = NSHomeDirectory()
                #endif
                return "\(home)/.pu/daemon.sock"
            }()
        #if os(iOS)
        // No local daemon on iOS: a client that names neither a socket nor a transport fails
        // loudly (see `UnreachableLocalTransport`). A socket path resolves to the endpoint it
        // names, so a machine's socket path reaches that machine over the mesh, never a Unix socket.
        self.init(
            socketPath: socketPath,
            over: transport
                ?? (namesNoDaemon ? UnreachableLocalTransport() : DaemonEndpoint(socketPath: socketPath).transport))
        #else
        self.init(socketPath: socketPath, over: transport ?? UnixSocketTransport(socketPath: socketPath))
        #endif
    }

    /// The machine this client's daemon runs on, nil for the local daemon.
    var machineId: UUID? { DaemonEndpoint(socketPath: socketPath).machineId }
}

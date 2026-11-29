import Foundation
import Network

#if os(macOS)
import AppKit
#endif

/// Tells the machine connections when waiting out their reconnect backoff is pointless
/// (MACH-016): a network path change (`NWPathMonitor`) on both platforms, and on the Mac also
/// waking from sleep and the app becoming active. The iPad's return to the foreground already
/// probes every machine (`AppState.refreshAfterBackground`). It also keeps
/// `NetworkPathStatus` current, so no SSH attempt starts while there is no usable path.
@MainActor
final class MachineNetworkWatcher {
    /// Path updates often come in bursts (an interface going down, then another taking over);
    /// one nudge follows the last of them.
    private static let pathSettleDelay: Duration = .milliseconds(500)

    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "com.purepoint.machine-network-watcher")
    private let onChange: @MainActor () -> Void
    private var hasInitialPath = false
    private var pendingPathChange: Task<Void, Never>?
    private var workspaceObservers: [any NSObjectProtocol] = []
    private var appObservers: [any NSObjectProtocol] = []
    private var isStarted = false

    init(onChange: @escaping @MainActor () -> Void) {
        self.onChange = onChange
    }

    func start() {
        guard !isStarted else { return }
        isStarted = true
        monitor.pathUpdateHandler = { @Sendable [weak self] path in
            let satisfied = path.status == .satisfied
            // Updated here, before any hop, so a supervisor never starts an attempt on a path
            // that is already gone.
            NetworkPathStatus.shared.update(satisfied: satisfied)
            Task { @MainActor in self?.pathChanged() }
        }
        monitor.start(queue: queue)
        #if os(macOS)
        workspaceObservers.append(
            NSWorkspace.shared.notificationCenter.addObserver(
                forName: NSWorkspace.didWakeNotification, object: nil, queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated { self?.onChange() }
            })
        appObservers.append(
            NotificationCenter.default.addObserver(
                forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated { self?.onChange() }
            })
        #endif
    }

    func stop() {
        guard isStarted else { return }
        isStarted = false
        monitor.pathUpdateHandler = nil
        monitor.cancel()
        pendingPathChange?.cancel()
        pendingPathChange = nil
        #if os(macOS)
        for observer in workspaceObservers { NSWorkspace.shared.notificationCenter.removeObserver(observer) }
        #endif
        for observer in appObservers { NotificationCenter.default.removeObserver(observer) }
        workspaceObservers.removeAll()
        appObservers.removeAll()
    }

    /// The first update is the path at start, not a change.
    private func pathChanged() {
        guard hasInitialPath else {
            hasInitialPath = true
            return
        }
        pendingPathChange?.cancel()
        pendingPathChange = Task { [weak self] in
            do { try await Task.sleep(for: Self.pathSettleDelay) } catch { return }
            self?.onChange()
        }
    }
}

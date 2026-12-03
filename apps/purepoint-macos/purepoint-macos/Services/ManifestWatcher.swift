#if os(macOS)
import Foundation

/// Watches a file for creation, atomic replacement, and writes using GCD file system events.
/// When the file is absent, watches the containing directory until the file appears.
/// All mutable state is accessed on a dedicated serial queue to prevent data races.
final class ManifestWatcher: @unchecked Sendable {
    private let queue = DispatchQueue(label: "com.purepoint.manifest-watcher")
    private var source: DispatchSourceFileSystemObject?
    private var fileDescriptor: Int32 = -1
    private var watchingParent = false
    private let path: String
    private let onChange: @MainActor @Sendable () -> Void
    private var debounceWork: DispatchWorkItem?
    private static let debounceInterval: TimeInterval = 0.05

    var isWatching: Bool { queue.sync { source != nil } }

    init(path: String, onChange: @escaping @MainActor @Sendable () -> Void) {
        self.path = path
        self.onChange = onChange
        startWatching()
    }

    /// Re-attempt watching if the file didn't exist at creation time.
    func retry() {
        queue.async { [self] in
            if watchingParent {
                followCreatedFile()
            } else if source == nil {
                startWatching()
            }
        }
    }

    /// Must be called on `queue` (or from init, which is single-threaded).
    @discardableResult
    private func startWatching() -> Bool {
        stopSource()
        let fd = open(path, O_EVTONLY)
        if fd >= 0 {
            watch(fd, parent: false)
            return true
        }

        let parentPath = (path as NSString).deletingLastPathComponent
        let parentFD = open(parentPath, O_EVTONLY)
        guard parentFD >= 0 else { return false }
        watch(parentFD, parent: true)
        // The file can appear between the failed open and installing the directory watch.
        return attachFileIfPresent()
    }

    private func watch(_ fd: Int32, parent: Bool) {
        stopSource()
        fileDescriptor = fd
        watchingParent = parent
        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: fd,
            eventMask: [.write, .rename, .delete],
            queue: queue
        )

        source.setEventHandler { [weak self] in
            guard let self else { return }
            let flags = source.data
            if flags.contains(.delete) || flags.contains(.rename) {
                // File was replaced (atomic write) — re-open after brief delay
                self.reopenAfterReplace(attempt: 1)
            } else if parent {
                self.followCreatedFile()
            } else {
                self.scheduleDebounce()
            }
        }

        source.setCancelHandler {
            close(fd)
        }

        source.resume()
        self.source = source
    }

    private func attachFileIfPresent() -> Bool {
        let fd = open(path, O_EVTONLY)
        guard fd >= 0 else { return false }
        watch(fd, parent: false)
        return true
    }

    private func followCreatedFile() {
        if attachFileIfPresent() { scheduleDebounce() }
    }

    /// Re-open the file watcher after an atomic replace, retrying if the file hasn't appeared yet.
    /// Must be called on `queue`.
    private func reopenAfterReplace(attempt: Int) {
        let maxAttempts = 3
        queue.asyncAfter(deadline: .now() + 0.01) { [weak self] in
            guard let self else { return }
            if self.startWatching() {
                self.scheduleDebounce()
            } else if self.source == nil, attempt < maxAttempts {
                self.reopenAfterReplace(attempt: attempt + 1)
            }
        }
    }

    /// Must be called on `queue`.
    private func scheduleDebounce() {
        debounceWork?.cancel()
        let callback = onChange
        let work = DispatchWorkItem {
            Task { @MainActor in
                callback()
            }
        }
        debounceWork = work
        queue.asyncAfter(deadline: .now() + Self.debounceInterval, execute: work)
    }

    /// Must be called on `queue`.
    private func stopSource() {
        source?.cancel()
        source = nil
        fileDescriptor = -1
        watchingParent = false
    }

    func stop() {
        queue.sync {
            debounceWork?.cancel()
            stopSource()
        }
    }

    deinit {
        debounceWork?.cancel()
        if source != nil {
            // Cancel handler will close the fd — do not also close it here.
            source?.cancel()
        } else if fileDescriptor >= 0 {
            close(fileDescriptor)
        }
    }
}
#endif

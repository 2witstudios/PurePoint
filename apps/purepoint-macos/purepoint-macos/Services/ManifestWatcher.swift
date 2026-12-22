#if os(macOS)
import Foundation

/// Watches a file for creation, atomic replacement, and writes using GCD file system events.
/// When the file is absent, watches the containing directory until the file appears.
/// All mutable state is accessed on a dedicated serial queue to prevent data races; `init` sets it
/// before it resumes the first source, and touches nothing after.
final class ManifestWatcher: @unchecked Sendable {
    private let queue: DispatchQueue
    private var source: DispatchSourceFileSystemObject?
    private var fileDescriptor: Int32 = -1
    private var watchingParent = false
    private let path: String
    private let onChange: @MainActor @Sendable () -> Void
    private var debounceWork: DispatchWorkItem?
    private static let debounceInterval: TimeInterval = 0.05

    var isWatching: Bool { queue.sync { source != nil } }

    /// `queue` is the watcher's own; a test passes one it can hold.
    init(
        path: String, queue: DispatchQueue = DispatchQueue(label: "com.purepoint.manifest-watcher"),
        onChange: @escaping @MainActor @Sendable () -> Void
    ) {
        self.path = path
        self.queue = queue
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

    /// Whether the file itself is watched; else its directory is, until the file appears.
    /// Must be called on `queue` (or from init, before any source is resumed).
    @discardableResult
    private func startWatching() -> Bool {
        stopSource()
        if attachFileIfPresent() { return true }

        let parentPath = (path as NSString).deletingLastPathComponent
        let parentFD = open(parentPath, O_EVTONLY)
        guard parentFD >= 0 else { return false }
        watch(parentFD, parent: true)
        return false
    }

    /// Resuming the source is its last step: from then on `queue` owns the state.
    private func watch(_ fd: Int32, parent: Bool) {
        stopSource()
        let opened = parent ? nil : FileVersion(fd: fd)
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

        // The kernel watches only once the source is registered, some time after `resume`: look
        // for what happened since the open, which no event will tell.
        source.setRegistrationHandler { [weak self] in
            guard let self, self.source === source else { return }
            if parent {
                self.followCreatedFile()
            } else {
                self.reportChange(since: opened)
            }
        }

        source.setCancelHandler {
            close(fd)
        }

        self.source = source
        source.resume()
    }

    /// Reports the file only if it is no longer the one that was opened, as it was then.
    private func reportChange(since opened: FileVersion?) {
        let now = FileVersion(path: path)
        guard now != opened else { return }
        if let now, now.isSameFile(as: opened) {
            scheduleDebounce()
        } else {
            reopenAfterReplace(attempt: 1)
        }
    }

    /// Which file it is, and when and how it was last written.
    nonisolated private struct FileVersion: Equatable {
        private let device: dev_t
        private let inode: ino_t
        private let size: off_t
        private let seconds: Int
        private let nanoseconds: Int

        init?(fd: Int32) {
            var info = stat()
            guard fstat(fd, &info) == 0 else { return nil }
            self.init(info)
        }

        init?(path: String) {
            var info = stat()
            guard stat(path, &info) == 0 else { return nil }
            self.init(info)
        }

        private init(_ info: stat) {
            device = info.st_dev
            inode = info.st_ino
            size = info.st_size
            seconds = info.st_mtimespec.tv_sec
            nanoseconds = info.st_mtimespec.tv_nsec
        }

        func isSameFile(as other: FileVersion?) -> Bool { device == other?.device && inode == other?.inode }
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

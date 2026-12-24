import Foundation

/// A host with one text that isn't a file the app can open: a saved prompt's text, or an agent's own.
/// Reading returns the text as it is saved now, and writing sends the message that saves it, so the file
/// editor shows and saves it as it does a workspace file, conflicts included.
///
/// It has no modification time. A stamp made from what is saved stands in for it: the owner reads the item
/// again before each write and throws `HostError.conflict` when the stamp is not the expected one.
nonisolated struct TextHost: ProjectHost {
    /// Text and the stamp of the item it belongs to; nil when the item is gone.
    typealias Read = @MainActor @Sendable () async throws -> (text: String, stamp: Int64)?

    let identity: String
    let path: String
    /// Reads it to show: the initial text, and Reload.
    let open: Read
    /// Reads it to compare: what is there before Overwrite.
    let current: Read
    let save: @MainActor @Sendable (_ text: String, _ expected: Int64?) async throws -> Int64

    var isLocal: Bool { false }
    var changedPlace: String { "on disk" }

    func read(path: String, maxBytes: Int) throws -> HostFileData {
        guard path == self.path, let item = try wait(open) else {
            throw HostError.notFound("It is no longer there.")
        }
        let data = Data(item.text.utf8)
        return HostFileData(
            data: data.prefix(maxBytes), size: UInt64(data.count), modifiedMs: item.stamp,
            truncated: data.count > maxBytes)
    }

    func stat(path: String) throws -> HostFileStat {
        guard path == self.path, let item = try wait(current) else { return .missing }
        return HostFileStat(
            exists: true, isDirectory: false, size: UInt64(item.text.utf8.count), modifiedMs: item.stamp)
    }

    func write(path: String, data: Data, expectedModifiedMs: Int64?, createDirectories: Bool) throws -> HostFileStat {
        guard path == self.path else { throw HostError.notFound("It is no longer there.") }
        let text = String(decoding: data, as: UTF8.self)
        let stamp = try wait { try await save(text, expectedModifiedMs) }
        return HostFileStat(exists: true, isDirectory: false, size: UInt64(data.count), modifiedMs: stamp)
    }

    /// There is nothing beside the one text.
    func list(directory: String) throws -> [HostFileEntry] { [] }
    func listRecursive(root: String, limit: Int) throws -> (entries: [HostFileEntry], truncated: Bool) { ([], false) }
    func delete(path: String) throws { throw HostError.pathNotAllowed("Only its text can be changed here.") }
    func run(_ command: HostCommand) -> CommandResult { CommandResult(stdout: "", stderr: "", exitCode: 1) }
    /// The owner reloads the text when the library does.
    func makeWatcher(onChange: @escaping @Sendable () -> Void) -> any HostDirectoryWatcher { NoWatcher() }

    /// Hosts block, off the main thread (`HostIO`), while the owner works on it.
    private func wait<T: Sendable>(_ work: @escaping @MainActor @Sendable () async throws -> T) throws -> T {
        dispatchPrecondition(condition: .notOnQueue(.main))
        let answer = Answer<T>()
        Task { @MainActor in
            do { answer.result = .success(try await work()) } catch { answer.result = .failure(error) }
            answer.ready.signal()
        }
        answer.ready.wait()
        return try answer.result!.get()
    }

    /// Written once, before `ready` is signalled.
    private final class Answer<T: Sendable>: @unchecked Sendable {
        let ready = DispatchSemaphore(value: 0)
        var result: Result<T, any Error>?
    }

    private final class NoWatcher: HostDirectoryWatcher {
        func watchDirectory(path: String) {}
        func unwatchDirectory(path: String) {}
        func stopAll() {}
    }
}

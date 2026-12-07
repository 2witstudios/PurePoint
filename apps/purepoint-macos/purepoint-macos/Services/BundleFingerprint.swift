#if os(macOS)
import CryptoKit
import Darwin
import Foundation
import LocalAuthentication
import Security

/// The Point Guard part of the app bundle as the filesystem describes it, so a bundle the seal
/// check already verified is not hashed again on every launch (PERF-LAUNCH-4).
///
/// Why a matching fingerprint means an unmodified bundle, for anyone who is not root:
/// - Every file and directory Point Guard runs from is listed with its inode, size, mode,
///   modification time and status-change time (`ctime`). Editing a file in place changes its
///   `ctime` (and usually size and mtime); replacing, renaming or adding one changes an inode
///   or a directory's times. `ctime` cannot be set back: no system call takes a value for it,
///   so `touch -r` or `utimes` hiding an edit's mtime still moves it.
/// - The bundle root and Point Guard's root are included by path, inode and times, so the
///   whole tree being swapped for a copy is a different fingerprint too.
/// - The running app's code-directory hash (cdhash) is included, so each installed version
///   verifies its own bundle once.
/// - The verified fingerprint is kept in the login keychain (`BundleSealCache`), which only
///   this app can read without the user being asked, so a fingerprint for a modified bundle
///   cannot be planted next to it.
nonisolated enum BundleFingerprint {
    /// One filesystem entry, by its path relative to the bundle.
    struct Entry: Hashable, Sendable {
        let path: String
        let mode: UInt16
        let device: Int32
        let inode: UInt64
        let size: Int64
        let modified: Int64
        let changed: Int64

        init(path: String, mode: UInt16, device: Int32, inode: UInt64, size: Int64, modified: Int64, changed: Int64) {
            self.path = path
            self.mode = mode
            self.device = device
            self.inode = inode
            self.size = size
            self.modified = modified
            self.changed = changed
        }

        /// A directory's size is left out: what it holds changes its times instead.
        init(path: String, stat info: stat) {
            let isDirectory = info.st_mode & S_IFMT == S_IFDIR
            self.init(
                path: path, mode: info.st_mode, device: info.st_dev, inode: info.st_ino,
                size: isDirectory ? 0 : info.st_size,
                modified: Int64(info.st_mtimespec.tv_sec) * 1_000_000_000 + Int64(info.st_mtimespec.tv_nsec),
                changed: Int64(info.st_ctimespec.tv_sec) * 1_000_000_000 + Int64(info.st_ctimespec.tv_nsec))
        }
    }

    /// What Point Guard runs from, relative to the bundle: entries listed alone, and trees
    /// listed with everything under them.
    static let singleEntries = [".", "Contents", "Contents/Info.plist", "Contents/Resources"]
    static let trees = ["Contents/_CodeSignature", "Contents/MacOS", "Contents/Helpers", "Contents/Resources/PointGuard"]

    /// The fingerprint: SHA-256 over the cdhash, the bundle path and every entry in order.
    /// `scan` lists entries in a fixed order (each directory in the order the filesystem
    /// returns it, which an unchanged directory keeps; a changed one has new times anyway).
    static func digest(cdhash: Data, bundlePath: String, entries: [Entry]) -> Data {
        var bytes: [UInt8] = []
        bytes.reserveCapacity(entries.count * 96)
        append(Array(cdhash), to: &bytes)
        append(Array(bundlePath.utf8), to: &bytes)
        for entry in entries { encode(entry, into: &bytes) }
        return Data(SHA256.hash(data: bytes))
    }

    private static func encode(_ entry: Entry, into bytes: inout [UInt8]) {
        append(Array(entry.path.utf8), to: &bytes)
        append(entry.mode, to: &bytes)
        append(entry.device, to: &bytes)
        append(entry.inode, to: &bytes)
        append(entry.size, to: &bytes)
        append(entry.modified, to: &bytes)
        append(entry.changed, to: &bytes)
    }

    /// Length-prefixed, so no two different lists encode the same.
    private static func append(_ value: [UInt8], to bytes: inout [UInt8]) {
        append(UInt64(value.count), to: &bytes)
        bytes += value
    }

    private static func append<T: FixedWidthInteger>(_ value: T, to bytes: inout [UInt8]) {
        withUnsafeBytes(of: value.littleEndian) { bytes += $0 }
    }

    /// The fingerprint of the bundle at `bundleURL` now, nil when any part of it cannot be
    /// read (then the bundle is verified in full).
    static func current(bundleURL: URL, cdhash: Data) -> Data? {
        guard let entries = scan(bundleURL: bundleURL) else { return nil }
        return digest(cdhash: cdhash, bundlePath: bundleURL.path, entries: entries)
    }

    /// Every entry `singleEntries` and `trees` name, in a fixed order; nil if one cannot be
    /// read. The Point Guard tree is about 18,000 entries, mostly `node_modules`: directories
    /// are read a level at a time until there are enough to share out, then each of those is
    /// walked depth-first in parallel.
    static func scan(bundleURL: URL) -> [Entry]? {
        let root = bundleURL.path
        var entries: [Entry] = []
        for path in singleEntries + trees {
            var info = stat()
            guard lstat(root + "/" + path, &info) == 0 else { return nil }
            entries.append(Entry(path: path, stat: info))
        }
        var level = trees
        while !level.isEmpty, level.count < parallelWalks {
            var next: [String] = []
            for directory in level {
                guard let found = readDirectory(root: root, relative: directory) else { return nil }
                entries += found.entries
                next += found.directories
            }
            level = next
        }
        let walks = level
        let slots = Slots(count: walks.count)
        DispatchQueue.concurrentPerform(iterations: walks.count) { index in
            slots.set(index, walk(root: root, relative: walks[index]))
        }
        guard let walked = slots.joined() else { return nil }
        // Each walked directory's own entry was listed by the level that found it.
        return entries + walked
    }

    /// How many directories to share out before walking them in parallel.
    private static let parallelWalks = 64

    /// Everything under `relative`, depth-first; nil if any of it cannot be read.
    private static func walk(root: String, relative: String) -> [Entry]? {
        var entries: [Entry] = []
        var pending = [relative]
        while let directory = pending.popLast() {
            guard let found = readDirectory(root: root, relative: directory) else { return nil }
            entries += found.entries
            pending += found.directories.reversed()
        }
        return entries
    }

    /// The entries directly in `relative`, and which of them are directories. Nil when it
    /// cannot be read. Uses `getattrlistbulk`, which returns a batch of entries' attributes
    /// per call instead of one `stat` per entry.
    private static func readDirectory(root: String, relative: String) -> (entries: [Entry], directories: [String])? {
        let fd = open(root + "/" + relative, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard fd >= 0 else { return nil }
        defer { close(fd) }
        var request = attrlist()
        request.bitmapcount = u_short(ATTR_BIT_MAP_COUNT)
        request.commonattr =
            attrgroup_t(ATTR_CMN_RETURNED_ATTRS) | attrgroup_t(ATTR_CMN_NAME) | attrgroup_t(ATTR_CMN_DEVID)
            | attrgroup_t(ATTR_CMN_OBJTYPE) | attrgroup_t(ATTR_CMN_MODTIME) | attrgroup_t(ATTR_CMN_CHGTIME)
            | attrgroup_t(ATTR_CMN_ACCESSMASK) | attrgroup_t(ATTR_CMN_FILEID)
        request.fileattr = attrgroup_t(ATTR_FILE_DATALENGTH)
        let prefix = relative + "/"
        var entries: [Entry] = []
        var directories: [String] = []
        let capacity = 64 * 1024
        let buffer = UnsafeMutableRawPointer.allocate(byteCount: capacity, alignment: 8)
        defer { buffer.deallocate() }
        while true {
            // Every requested attribute is packed (zero when it does not apply, such as a
            // directory's data length), so each record has the same layout.
            let count = getattrlistbulk(fd, &request, buffer, capacity, UInt64(FSOPT_PACK_INVAL_ATTRS))
            if count == 0 { break }
            guard count > 0 else { return nil }
            var record = buffer
            for _ in 0..<count {
                guard let entry = BulkRecord(record) else { return nil }
                let child = prefix + entry.name
                entries.append(
                    Entry(
                        path: child, mode: entry.mode, device: entry.device, inode: entry.inode, size: entry.size,
                        modified: entry.modified, changed: entry.changed))
                if entry.isDirectory { directories.append(child) }
                record += Int(record.loadUnaligned(as: UInt32.self))
            }
        }
        return (entries, directories)
    }

    /// The running app's code-directory hash, as the kernel validated it.
    static func runningCDHash() -> Data? {
        var running: SecCode?
        guard SecCodeCopySelf([], &running) == errSecSuccess, let running else { return nil }
        var info: CFDictionary?
        // A dynamic code object is accepted wherever a static one is.
        let code = unsafeBitCast(running, to: SecStaticCode.self)
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
            let info = info as? [String: Any]
        else { return nil }
        return info[kSecCodeInfoUnique as String] as? Data
    }
}

/// One `getattrlistbulk` record, as requested by `readDirectory`: its length, the returned
/// attribute set, then name, device, object type, modification and change times, access
/// mask, file ID and (files only) data length, each 4-byte aligned.
nonisolated private struct BulkRecord {
    let name: String
    let device: Int32
    let isDirectory: Bool
    let mode: UInt16
    let modified: Int64
    let changed: Int64
    let inode: UInt64
    let size: Int64

    init?(_ record: UnsafeMutableRawPointer) {
        let returned = record.loadUnaligned(fromByteOffset: MemoryLayout<UInt32>.size, as: attribute_set_t.self)
        var offset = MemoryLayout<UInt32>.size + MemoryLayout<attribute_set_t>.size
        let nameField = record + offset
        let nameOffset = Int(nameField.loadUnaligned(as: Int32.self))
        let nameLength = Int(nameField.loadUnaligned(fromByteOffset: 4, as: UInt32.self))
        guard nameLength > 0 else { return nil }
        // The length counts the terminating NUL.
        name = String(
            decoding: UnsafeRawBufferPointer(start: nameField + nameOffset, count: nameLength - 1), as: UTF8.self)
        offset += 8
        device = record.loadUnaligned(fromByteOffset: offset, as: Int32.self)
        offset += 4
        let type = record.loadUnaligned(fromByteOffset: offset, as: UInt32.self)
        isDirectory = type == UInt32(VDIR.rawValue)
        offset += 4
        func time(at offset: Int) -> Int64 {
            let seconds = record.loadUnaligned(fromByteOffset: offset, as: Int.self)
            let nanoseconds = record.loadUnaligned(fromByteOffset: offset + 8, as: Int.self)
            return Int64(seconds) * 1_000_000_000 + Int64(nanoseconds)
        }
        modified = time(at: offset)
        offset += 16
        changed = time(at: offset)
        offset += 16
        // The access mask holds the type bits as well as the permissions.
        mode = UInt16(truncatingIfNeeded: record.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
        offset += 4
        inode = record.loadUnaligned(fromByteOffset: offset, as: UInt64.self)
        offset += 8
        // Only files have a data length; a directory's record ends with its file ID.
        let hasLength = returned.fileattr & attrgroup_t(ATTR_FILE_DATALENGTH) != 0
        size = hasLength && !isDirectory ? record.loadUnaligned(fromByteOffset: offset, as: Int64.self) : 0
    }
}

/// One result slot per parallel walk, so the joined result keeps the walks' order.
nonisolated private final class Slots: @unchecked Sendable {
    private let lock = NSLock()
    private var results: [[BundleFingerprint.Entry]?]

    init(count: Int) { results = Array(repeating: nil, count: count) }

    func set(_ index: Int, _ result: [BundleFingerprint.Entry]?) {
        lock.withLock { results[index] = result }
    }

    /// Every walk's entries in order, nil if any walk failed.
    func joined() -> [BundleFingerprint.Entry]? {
        lock.withLock {
            var all: [BundleFingerprint.Entry] = []
            for result in results {
                guard let result else { return nil }
                all += result
            }
            return all
        }
    }
}

/// The fingerprint of the bundle as last verified, kept in the login keychain (PERF-LAUNCH-4).
/// Only this app can read or change the item without the user being asked, so another
/// process cannot plant a fingerprint matching a bundle it modified.
nonisolated enum BundleSealCache {
    private static let service = "dev.purepoint.app.bundle-seal"

    /// Whether the bundle on disk now is the one last verified. Fails closed: no fingerprint,
    /// no stored one, or any difference means verifying again.
    static func isVerified(stored: Data?, current: Data?) -> Bool {
        guard let stored, let current else { return false }
        return stored == current
    }

    static func stored(bundlePath: String) -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: bundlePath,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
            // Never prompt at launch: an item this app cannot read silently is not trusted.
            kSecUseAuthenticationContext as String: noInteraction(),
        ]
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess else { return nil }
        return result as? Data
    }

    private static func noInteraction() -> LAContext {
        let context = LAContext()
        context.interactionNotAllowed = true
        return context
    }

    static func store(_ fingerprint: Data, bundlePath: String) {
        let item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: bundlePath,
        ]
        let update: [String: Any] = [kSecValueData as String: fingerprint]
        if SecItemUpdate(item as CFDictionary, update as CFDictionary) == errSecItemNotFound {
            var add = item
            add[kSecValueData as String] = fingerprint
            add[kSecAttrLabel as String] = "PurePoint verified bundle"
            SecItemAdd(add as CFDictionary, nil)
        }
    }
}
#endif

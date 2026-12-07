#if os(macOS)
import CryptoKit
import Darwin
import Foundation
import Security

/// The Point Guard part of the app bundle as the filesystem describes it, so a bundle the seal
/// check already verified is not hashed again on every launch (PERF-LAUNCH-4).
///
/// The seal guards against code running as the same user rewriting the bridge. Such code can
/// read every input of the fingerprint and write any file the user can, including wherever the
/// verified fingerprint is kept, so a stored fingerprint proves nothing on its own: tamper,
/// compute the new fingerprint, store it. Signing a stored value needs a key such code cannot
/// read, which on macOS means the data-protection keychain and a provisioning profile the app
/// does not ship. So the stored fingerprint is trusted only for a bundle this user cannot
/// change (`Snapshot.isProtected`): every entry Point Guard runs from is owned by root (an
/// owner can always make a file writable again, and only root can give a root-owned file an
/// access control list) and not writable by this user, as the kernel decides it from the
/// permissions, groups and any ACL — and it is on a volume whose ownership the kernel keeps
/// (`Volume.isTrusted`): the system's own APFS/HFS volume, mounted by root. On a volume the
/// user mounted (macFUSE, an NFS automount, a disk image attached with `-owners on`) owner,
/// mode, inode and times are whatever the volume reports, so nothing there is protected.
/// Nor is a bundle with a symbolic link leading out of the fingerprinted trees: Node follows
/// links when it imports, so what such a link points to would run unfingerprinted.
/// Such a bundle changes only through root, and then:
/// - Every file and directory Point Guard runs from is listed with its inode, size, mode,
///   owner, modification time and status-change time (`ctime`). Editing a file in place
///   changes its `ctime`; replacing, renaming or adding one changes an inode or a directory's
///   times. No system call sets `ctime`, so `touch -r` or `utimes` hiding an edit still moves it.
/// - The bundle root and Point Guard's root are included by path, inode and times, so the
///   whole tree being swapped for a copy is a different fingerprint too (and a copy this user
///   made is this user's, so unprotected).
/// - The running app's code-directory hash (cdhash) is included, so each installed version
///   verifies its own bundle once.
/// A bundle this user or another non-root user owns (the usual drag-installed copy) is
/// verified on every launch, after the workspace is drawn. Root, including root installing an
/// already modified bundle, is out of scope: root can change anything the check relies on.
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
        let owner: UInt32
        /// Whether this process may write it, as the kernel decides (mode, groups, ACL).
        let userWritable: Bool

        init(
            path: String, mode: UInt16, device: Int32, inode: UInt64, size: Int64, modified: Int64, changed: Int64,
            owner: UInt32, userWritable: Bool
        ) {
            self.path = path
            self.mode = mode
            self.device = device
            self.inode = inode
            self.size = size
            self.modified = modified
            self.changed = changed
            self.owner = owner
            self.userWritable = userWritable
        }

        /// A directory's size is left out: what it holds changes its times instead.
        init(path: String, stat info: stat, userWritable: Bool) {
            let isDirectory = info.st_mode & S_IFMT == S_IFDIR
            self.init(
                path: path, mode: info.st_mode, device: info.st_dev, inode: info.st_ino,
                size: isDirectory ? 0 : info.st_size,
                modified: Int64(info.st_mtimespec.tv_sec) * 1_000_000_000 + Int64(info.st_mtimespec.tv_nsec),
                changed: Int64(info.st_ctimespec.tv_sec) * 1_000_000_000 + Int64(info.st_ctimespec.tv_nsec),
                owner: info.st_uid, userWritable: userWritable)
        }

        /// Whether `user` may be able to change it: it is not root's, or `user` is root, or
        /// `user` may write it.
        func isChangeable(by user: UInt32) -> Bool {
            owner != 0 || user == 0 || userWritable
        }
    }

    /// The bundle as found: its fingerprint, and whether the current user can change it.
    struct Snapshot: Equatable, Sendable {
        let digest: Data
        /// No entry Point Guard runs from can be changed by the current user, so a fingerprint
        /// verified earlier still describes it (see the type's documentation).
        let isProtected: Bool
    }

    /// Whether none of `entries` can be changed by `user`.
    static func isProtected(_ entries: [Entry], from user: UInt32) -> Bool {
        !entries.isEmpty && !entries.contains { $0.isChangeable(by: user) }
    }

    /// A mounted volume as `statfs` describes it.
    struct Volume: Equatable, Sendable {
        let fileSystem: String
        let flags: UInt32
        let owner: UInt32
        let id: [Int32]

        init(fileSystem: String, flags: UInt32, owner: UInt32, id: [Int32]) {
            self.fileSystem = fileSystem
            self.flags = flags
            self.owner = owner
            self.id = id
        }

        /// The volume holding `path`, nil when it cannot be read.
        init?(path: String) {
            var info = statfs()
            guard statfs(path, &info) == 0 else { return nil }
            fileSystem = withUnsafeBytes(of: info.f_fstypename) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
            flags = info.f_flags
            owner = info.f_owner
            id = [info.f_fsid.val.0, info.f_fsid.val.1]
        }

        /// A volume whose ownership only root controls: one of `systemVolumes` (the boot
        /// volume or its data volume), local APFS or HFS, mounted by root, ownership kept.
        func isTrusted(systemVolumes: [Volume]) -> Bool {
            ["apfs", "hfs"].contains(fileSystem)
                && flags & UInt32(MNT_LOCAL) != 0
                && flags & UInt32(MNT_IGNORE_OWNERSHIP) == 0
                && owner == 0
                && systemVolumes.contains { $0.id == id }
        }

        /// The boot volume and its data volume.
        static func system() -> [Volume] {
            systemPaths.compactMap { Volume(path: $0) }
        }

        static let systemPaths = ["/", "/System/Volumes/Data"]

        /// The devices entries on the system volumes report: their volume ids, and the `st_dev`
        /// of their roots (files of the APFS volume group report the data volume's device).
        static func systemDevices(_ volumes: [Volume]) -> Set<Int32> {
            var devices = Set(volumes.map { $0.id[0] })
            for path in systemPaths {
                var info = stat()
                if lstat(path, &info) == 0 { devices.insert(info.st_dev) }
            }
            return devices
        }
    }

    /// Whether every symbolic link among `entries` resolves to a file inside `trees` of the
    /// bundle at `bundleURL`. A dangling link counts as leading out.
    static func linksStayInside(_ entries: [Entry], bundleURL: URL) -> Bool {
        let root = bundleURL.path
        for entry in entries where entry.mode & UInt16(S_IFMT) == UInt16(S_IFLNK) {
            guard let resolved = realpath(root + "/" + entry.path, nil) else { return false }
            let target = String(cString: resolved)
            free(resolved)
            guard isFingerprinted(URL(fileURLWithPath: target), bundleURL: bundleURL) else { return false }
        }
        return true
    }

    /// Whether `entries`, scanned from a bundle on `volume`, can be changed only by root:
    /// every entry is root's and not writable by `user`, the volume is trusted, and every
    /// entry reports one system device (nothing mounted inside the bundle).
    static func isProtected(
        _ entries: [Entry], on volume: Volume?, systemVolumes: [Volume], systemDevices: Set<Int32>, from user: UInt32
    ) -> Bool {
        guard let volume, volume.isTrusted(systemVolumes: systemVolumes),
            let device = entries.first?.device, systemDevices.contains(device)
        else { return false }
        return isProtected(entries, from: user) && !entries.contains { $0.device != device }
    }

    /// What Point Guard runs from, relative to the bundle: entries listed alone, and trees
    /// listed with everything under them.
    static let singleEntries = [".", "Contents", "Contents/Info.plist", "Contents/Resources"]
    static let trees = ["Contents/_CodeSignature", "Contents/MacOS", "Contents/Helpers", "Contents/Resources/PointGuard"]

    /// Whether `url` (symlinks resolved) is inside one of `trees` of the bundle at `bundleURL`.
    static func isFingerprinted(_ url: URL, bundleURL: URL) -> Bool {
        let bundle = bundleURL.standardizedFileURL.resolvingSymlinksInPath().path + "/"
        let path = url.standardizedFileURL.resolvingSymlinksInPath().path
        guard path.hasPrefix(bundle) else { return false }
        let relative = path.dropFirst(bundle.count)
        return trees.contains { relative.hasPrefix($0 + "/") }
    }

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
        append(entry.owner, to: &bytes)
    }

    /// Length-prefixed, so no two different lists encode the same.
    private static func append(_ value: [UInt8], to bytes: inout [UInt8]) {
        append(UInt64(value.count), to: &bytes)
        bytes += value
    }

    private static func append<T: FixedWidthInteger>(_ value: T, to bytes: inout [UInt8]) {
        withUnsafeBytes(of: value.littleEndian) { bytes += $0 }
    }

    /// The bundle at `bundleURL` now, nil when any part of it cannot be read (then the bundle
    /// is verified in full).
    static func current(bundleURL: URL, cdhash: Data) -> Snapshot? {
        let volume = Volume(path: bundleURL.path)
        let system = Volume.system()
        guard let entries = scan(bundleURL: bundleURL) else { return nil }
        return Snapshot(
            digest: digest(cdhash: cdhash, bundlePath: bundleURL.path, entries: entries),
            isProtected: isProtected(
                entries, on: volume, systemVolumes: system, systemDevices: Volume.systemDevices(system), from: geteuid())
                && linksStayInside(entries, bundleURL: bundleURL))
    }

    /// Every entry `singleEntries` and `trees` name, in a fixed order; nil if one cannot be
    /// read. The Point Guard tree is about 18,000 entries, mostly `node_modules`: directories
    /// are read a level at a time until there are enough to share out, then each of those is
    /// walked depth-first in parallel.
    static func scan(bundleURL: URL) -> [Entry]? {
        let root = bundleURL.path
        var entries: [Entry] = []
        for path in singleEntries + trees {
            let full = root + "/" + path
            var info = stat()
            guard lstat(full, &info) == 0 else { return nil }
            let writable = faccessat(AT_FDCWD, full, W_OK, AT_EACCESS | AT_SYMLINK_NOFOLLOW) == 0
            entries.append(Entry(path: path, stat: info, userWritable: writable))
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
    static func walk(root: String, relative: String) -> [Entry]? {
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
            | attrgroup_t(ATTR_CMN_OWNERID) | attrgroup_t(ATTR_CMN_ACCESSMASK) | attrgroup_t(ATTR_CMN_USERACCESS)
            | attrgroup_t(ATTR_CMN_FILEID)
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
                        modified: entry.modified, changed: entry.changed, owner: entry.owner,
                        userWritable: entry.userWritable))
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
/// attribute set, then name, device, object type, modification and change times, owner,
/// access mask, this process's access, file ID and (files only) data length,
/// in attribute bit order, each 4-byte aligned.
nonisolated private struct BulkRecord {
    let name: String
    let device: Int32
    let isDirectory: Bool
    let mode: UInt16
    let modified: Int64
    let changed: Int64
    let inode: UInt64
    let size: Int64
    let owner: UInt32
    let userWritable: Bool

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
        owner = record.loadUnaligned(fromByteOffset: offset, as: UInt32.self)
        offset += 4
        // The access mask holds the type bits as well as the permissions.
        mode = UInt16(truncatingIfNeeded: record.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
        offset += 4
        let access = record.loadUnaligned(fromByteOffset: offset, as: UInt32.self)
        userWritable = access & UInt32(W_OK) != 0
        offset += 4
        // Fail closed if the kernel did not report the owner or this process's access.
        let required = attrgroup_t(ATTR_CMN_OWNERID) | attrgroup_t(ATTR_CMN_USERACCESS)
        guard returned.commonattr & required == required else { return nil }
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

/// The fingerprint of the bundle as last verified (PERF-LAUNCH-4), in the user's cache. Any
/// process of this user can write it, so it is trusted only for a protected bundle, which
/// this user cannot change to match a fingerprint they wrote (see `BundleFingerprint`).
nonisolated enum BundleSealCache {
    /// Whether the bundle on disk now is one already verified. Fails closed: no snapshot, no
    /// stored fingerprint, a bundle this user can change, or any difference means verifying.
    static func isVerified(stored: Data?, current: BundleFingerprint.Snapshot?) -> Bool {
        guard let stored, let current, current.isProtected else { return false }
        return stored == current.digest
    }

    static var directory: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
            .appendingPathComponent(Bundle.main.bundleIdentifier ?? "dev.purepoint.app")
            .appendingPathComponent("bundle-seal", isDirectory: true)
    }

    /// One file per bundle path, named by the path's hash.
    private static func file(bundlePath: String, in directory: URL) -> URL {
        let name = SHA256.hash(data: Data(bundlePath.utf8)).map { String(format: "%02x", $0) }.joined()
        return directory.appendingPathComponent(name)
    }

    static func stored(bundlePath: String, in directory: URL = directory) -> Data? {
        try? Data(contentsOf: file(bundlePath: bundlePath, in: directory))
    }

    static func store(_ fingerprint: Data, bundlePath: String, in directory: URL = directory) {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try? fingerprint.write(to: file(bundlePath: bundlePath, in: directory), options: .atomic)
    }
}
#endif

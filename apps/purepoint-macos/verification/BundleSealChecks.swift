import Foundation
import Security

// Standalone checks for BundleSeal against throwaway ad-hoc signed bundles.
@main struct BundleSealChecks {
    static func codesign(_ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice; process.standardError = FileHandle.nullDevice
        try process.run(); process.waitUntilExit()
        precondition(process.terminationStatus == 0, "codesign \(arguments) failed")
    }

    static func makeBundle(in folder: URL) throws -> URL {
        let bundle = folder.appendingPathComponent("Seal.app", isDirectory: true)
        let contents = bundle.appendingPathComponent("Contents")
        let bridge = contents.appendingPathComponent("Resources/PointGuard/bridge", isDirectory: true)
        try FileManager.default.createDirectory(at: contents.appendingPathComponent("MacOS"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: bridge, withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: contents.appendingPathComponent("MacOS/Seal"))
        try """
        <?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        <plist version="1.0"><dict>
        <key>CFBundleExecutable</key><string>Seal</string>
        <key>CFBundleIdentifier</key><string>dev.purepoint.seal-check</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        </dict></plist>
        """.write(to: contents.appendingPathComponent("Info.plist"), atomically: true, encoding: .utf8)
        try "export const ok = true;\n".write(to: bridge.appendingPathComponent("network.js"), atomically: true, encoding: .utf8)
        // A Point Guard helper: nested code the resource seal pins by its cdhash.
        let helpers = contents.appendingPathComponent("Helpers", isDirectory: true)
        try FileManager.default.createDirectory(at: helpers, withIntermediateDirectories: true)
        let helper = helpers.appendingPathComponent("point-guard-helper")
        let lipo = Process()
        lipo.executableURL = URL(fileURLWithPath: "/usr/bin/lipo")
        lipo.arguments = ["/usr/bin/true", "-thin", hostArchitecture(), "-output", helper.path]
        try lipo.run(); lipo.waitUntilExit()
        precondition(lipo.terminationStatus == 0, "lipo failed")
        try codesign(["--force", "--sign", "-", helper.path])
        try codesign(["--force", "--sign", "-", bundle.path])
        return bundle
    }

    /// The slice of /usr/bin/true this Mac runs.
    static func hostArchitecture() -> String {
        var info = utsname()
        uname(&info)
        let machine = withUnsafeBytes(of: info.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        return machine == "arm64" ? "arm64e" : machine
    }

    static func rejectsPointGuard(_ bundle: URL, _ requirement: SecRequirement?) -> Bool {
        do { try BundleSeal.verifyPointGuardCode(bundle, requirement: requirement); return false }
        catch { return error.localizedDescription == BundleSeal.modifiedMessage }
    }

    /// PERF-LAUNCH-4: the scoped check catches what the full check caught for Point Guard,
    /// and the cached fingerprint changes whenever the bundle does.
    static func checkPointGuardScope(_ folder: URL) throws {
        let bundle = try makeBundle(in: folder.appendingPathComponent("scope"))
        let shipped = designatedRequirement(bundle)
        try BundleSeal.verifyPointGuardCode(bundle, requirement: shipped)
        print("ok: intact bundle passes the Point Guard check")

        // The fingerprint is stable while nothing changes, and fails closed.
        let cdhash = Data([1, 2, 3])
        let snapshot = try XCTUnwrap(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash))
        let fingerprint = snapshot.digest
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash) == snapshot, "unchanged bundle must keep its fingerprint")
        let protected = BundleFingerprint.Snapshot(digest: fingerprint, isProtected: true)
        precondition(BundleSealCache.isVerified(stored: fingerprint, current: protected), "a verified unchanged protected bundle is trusted")
        precondition(!BundleSealCache.isVerified(stored: nil, current: protected), "nothing stored must verify")
        precondition(!BundleSealCache.isVerified(stored: fingerprint, current: nil), "an unreadable bundle must verify")
        precondition(!BundleSealCache.isVerified(stored: Data([0]), current: protected), "a different fingerprint must verify")
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: Data([9]))?.digest != fingerprint, "another app version must verify its bundle")
        print("ok: fingerprint is stable, version-bound and fails closed")

        try checkProtection(folder, bundle: bundle, cdhash: cdhash)
        try checkEveryScopeChangeNeedsVerification(folder, cdhash: cdhash)
        try checkLinksAndRecheck(folder, cdhash: cdhash)

        // Edit the bridge in place, keep its size and put its modification time back.
        let script = bundle.appendingPathComponent("Contents/Resources/PointGuard/bridge/network.js")
        let modified = try FileManager.default.attributesOfItem(atPath: script.path)[.modificationDate] as! Date
        let handle = try FileHandle(forWritingTo: script)
        try handle.seek(toOffset: 13)
        try handle.write(contentsOf: Data("f".utf8))
        try handle.close()
        try FileManager.default.setAttributes([.modificationDate: modified], ofItemAtPath: script.path)
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)?.digest != fingerprint, "an in-place edit with its mtime restored must change the fingerprint")
        precondition(rejectsPointGuard(bundle, shipped), "a modified bridge script must fail the Point Guard check")
        print("ok: a hidden in-place edit changes the fingerprint and fails the check")

        // Tamper with a helper's code: the resource seal alone does not hash nested code.
        let fresh = try makeBundle(in: folder.appendingPathComponent("helper"))
        let helper = fresh.appendingPathComponent("Contents/Helpers/point-guard-helper")
        let before = try XCTUnwrap(BundleFingerprint.current(bundleURL: fresh, cdhash: cdhash)?.digest)
        let code = try FileHandle(forUpdating: helper)
        try code.seek(toOffset: 0x20)
        let byte = try XCTUnwrap(code.readData(ofLength: 1).first)
        try code.seek(toOffset: 0x20)
        try code.write(contentsOf: Data([byte ^ 0x01]))
        try code.close()
        precondition(BundleFingerprint.current(bundleURL: fresh, cdhash: cdhash)?.digest != before, "a modified helper must change the fingerprint")
        precondition(rejectsPointGuard(fresh, designatedRequirement(fresh)), "a modified helper must fail the Point Guard check")
        print("ok: a modified Point Guard helper fails the check")
    }

    /// PERF-LAUNCH-4 review B1: same-user code can write wherever a fingerprint is kept and
    /// compute a tampered bundle's fingerprint, so a stored fingerprint is trusted only for a
    /// bundle this user cannot change.
    static func checkProtection(_ folder: URL, bundle: URL, cdhash: Data) throws {
        let me = geteuid()
        func entry(owner: UInt32, writable: Bool = false) -> BundleFingerprint.Entry {
            BundleFingerprint.Entry(
                path: "x", mode: 0o100644, device: 1, inode: 1, size: 1, modified: 1, changed: 1,
                owner: owner, userWritable: writable)
        }
        let user: UInt32 = 501
        precondition(BundleFingerprint.isProtected([entry(owner: 0), entry(owner: 0)], from: user), "a tree only root can change is protected")
        precondition(!BundleFingerprint.isProtected([entry(owner: 0), entry(owner: user)], from: user), "an entry the user owns can be made writable")
        precondition(!BundleFingerprint.isProtected([entry(owner: 0), entry(owner: 502)], from: user), "an entry another user owns is unprotected")
        precondition(!BundleFingerprint.isProtected([entry(owner: 0), entry(owner: 0, writable: true)], from: user), "a writable entry (permissions, group or ACL) is unprotected")
        precondition(!BundleFingerprint.isProtected([entry(owner: 0)], from: 0), "nothing is protected from root")
        precondition(!BundleFingerprint.isProtected([], from: user), "nothing scanned is unprotected")
        print("ok: only a bundle the user cannot change is protected")

        // The scan reads ownership and access from the filesystem: a system tree is protected,
        // the user's own bundle is not, even with every write bit removed.
        let calculator = "/System/Applications/Calculator.app"
        let system = try XCTUnwrap(BundleFingerprint.walk(root: calculator, relative: "Contents"))
        precondition(!system.isEmpty && BundleFingerprint.isProtected(system, from: me), "a root-owned system app must scan as protected")
        let systemVolumes = BundleFingerprint.Volume.system()
        let systemDevices = BundleFingerprint.Volume.systemDevices(systemVolumes)
        precondition(
            BundleFingerprint.isProtected(
                system, on: BundleFingerprint.Volume(path: calculator), systemVolumes: systemVolumes,
                systemDevices: systemDevices, from: me),
            "a root-owned app on the system volume must be protected")
        precondition(
            BundleFingerprint.Volume(path: "/Applications")?.isTrusted(systemVolumes: systemVolumes) == true,
            "/Applications is on the trusted data volume")
        // /usr/bin holds tools owned by `_uucp`: another user's files are not protected.
        let mixed = try XCTUnwrap(BundleFingerprint.walk(root: "/usr", relative: "bin"))
        precondition(mixed.contains { $0.owner != 0 } && !BundleFingerprint.isProtected(mixed, from: me), "a tree with another user's files must scan as unprotected")
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)?.isProtected == false, "the user's own bundle must scan as unprotected")
        try run("/bin/chmod", ["-R", "a-w", bundle.path])
        let readOnly = BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)?.isProtected
        try run("/bin/chmod", ["-R", "u+w", bundle.path])
        precondition(readOnly == false, "a read-only bundle the user owns must scan as unprotected")
        print("ok: system tree scans as protected, the user's bundle (even read-only) as unprotected")

        try checkVolumeTrust(folder, cdhash: cdhash, system: system, systemVolumes: systemVolumes, systemDevices: systemDevices)

        // An ACL granting this user write is seen as writable, on a directory listed alone
        // and on a file inside a tree.
        let marked = try makeBundle(in: folder.appendingPathComponent("acl"))
        let contents = marked.appendingPathComponent("Contents")
        let script = contents.appendingPathComponent("Resources/PointGuard/bridge/network.js")
        try run("/bin/chmod", ["-R", "a-w", marked.path])
        let login = NSUserName()
        try run("/bin/chmod", ["+a", "user:\(login) allow add_file,add_subdirectory,delete_child", contents.path])
        try run("/bin/chmod", ["+a", "user:\(login) allow write", script.path])
        let listed = BundleFingerprint.scan(bundleURL: marked)
        try run("/bin/chmod", ["-R", "u+w", marked.path])
        let scanned = try XCTUnwrap(listed)
        precondition(scanned.first { $0.path == "Contents" }?.userWritable == true, "an ACL granting write on a listed directory must be seen")
        precondition(scanned.first { $0.path == "Contents/Resources/PointGuard/bridge/network.js" }?.userWritable == true, "an ACL granting write on a file in a tree must be seen")
        precondition(scanned.first { $0.path == "Contents/Info.plist" }?.userWritable == false, "a read-only file must read as not writable")
        print("ok: write access through permissions or an ACL is seen")

        // The attack: tamper with the bridge, compute the tampered bundle's fingerprint (every
        // input is readable) and plant it where a fingerprint is kept. It must not be trusted.
        let victim = try makeBundle(in: folder.appendingPathComponent("planted"))
        let bridge = victim.appendingPathComponent("Contents/Resources/PointGuard/bridge/network.js")
        try "export const ok = 'tampered';\n".write(to: bridge, atomically: true, encoding: .utf8)
        let tampered = try XCTUnwrap(BundleFingerprint.current(bundleURL: victim, cdhash: cdhash))
        let cache = folder.appendingPathComponent("cache", isDirectory: true)
        BundleSealCache.store(tampered.digest, bundlePath: victim.path, in: cache)
        precondition(BundleSealCache.stored(bundlePath: victim.path, in: cache) == tampered.digest, "the planted fingerprint is in place")
        precondition(
            BundleSeal.cachedState(bundleURL: victim, cdhash: cdhash, cache: cache) == .needsVerification(snapshot: tampered),
            "a planted fingerprint for a bundle the user can change must not be trusted")
        precondition(rejectsPointGuard(victim, designatedRequirement(victim)), "and the full check then rejects it")
        // The same fingerprint planted as a login-keychain item any app can read (`-A`), as
        // the old cache kept it: nothing reads the keychain any more, so it changes nothing.
        let hex = tampered.digest.map { String(format: "%02x", $0) }.joined()
        let account = victim.path
        if (try? run("/usr/bin/security", ["add-generic-password", "-A", "-s", "dev.purepoint.app.bundle-seal", "-a", account, "-X", hex])) != nil {
            defer { _ = try? run("/usr/bin/security", ["delete-generic-password", "-s", "dev.purepoint.app.bundle-seal", "-a", account]) }
            precondition(
                BundleSeal.cachedState(bundleURL: victim, cdhash: cdhash, cache: cache) == .needsVerification(snapshot: tampered),
                "a pre-planted -A keychain item must not be trusted")
            print("ok: a pre-planted -A keychain item is not trusted")
        } else {
            print("note: no login keychain to plant an -A item in; the planted cache file above covers the attack")
        }
        print("ok: a planted fingerprint for a tampered, user-writable bundle is not trusted")
    }

    /// PERF-LAUNCH-4 review S4: a change to the app's plist, signature or executables, or
    /// the bundle moving, needs verification again, even for a bundle only root can change
    /// (its earlier fingerprint never matches the changed one).
    static func checkEveryScopeChangeNeedsVerification(_ folder: URL, cdhash: Data) throws {
        func verifiedThenChanged(_ name: String, _ change: (URL) throws -> URL) throws {
            let bundle = try makeBundle(in: folder.appendingPathComponent("change-\(name)"))
            let before = try XCTUnwrap(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)).digest
            let cache = folder.appendingPathComponent("cache-\(name)", isDirectory: true)
            let changed = try change(bundle)
            BundleSealCache.store(before, bundlePath: changed.path, in: cache)
            let after = try XCTUnwrap(BundleFingerprint.current(bundleURL: changed, cdhash: cdhash))
            precondition(after.digest != before, "\(name) must change the fingerprint")
            let asIfProtected = BundleFingerprint.Snapshot(digest: after.digest, isProtected: true)
            precondition(
                !BundleSealCache.isVerified(stored: BundleSealCache.stored(bundlePath: changed.path, in: cache), current: asIfProtected),
                "\(name) must need verification even for a protected bundle")
            precondition(
                BundleSeal.cachedState(bundleURL: changed, cdhash: cdhash, cache: cache) == .needsVerification(snapshot: after),
                "\(name) must need verification")
        }
        try verifiedThenChanged("Info.plist") { bundle in
            let plist = bundle.appendingPathComponent("Contents/Info.plist")
            let text = try String(contentsOf: plist, encoding: .utf8)
            try text.replacingOccurrences(of: "seal-check", with: "seal-chek").write(to: plist, atomically: false, encoding: .utf8)
            return bundle
        }
        try verifiedThenChanged("_CodeSignature") { bundle in
            let resources = bundle.appendingPathComponent("Contents/_CodeSignature/CodeResources")
            let handle = try FileHandle(forWritingTo: resources)
            try handle.seekToEnd()
            try handle.write(contentsOf: Data(" ".utf8))
            try handle.close()
            return bundle
        }
        try verifiedThenChanged("MacOS") { bundle in
            let executable = bundle.appendingPathComponent("Contents/MacOS/Seal")
            let replacement = bundle.appendingPathComponent("Contents/MacOS/Seal.new")
            try FileManager.default.copyItem(at: executable, to: replacement)
            _ = try FileManager.default.replaceItemAt(executable, withItemAt: replacement)
            return bundle
        }
        try verifiedThenChanged("path") { bundle in
            let moved = bundle.deletingLastPathComponent().appendingPathComponent("Moved.app")
            try FileManager.default.moveItem(at: bundle, to: moved)
            return moved
        }
        print("ok: Info.plist, _CodeSignature, MacOS and path changes need verification")
    }

    /// Review B1c-1: owner, mode, inode and times are only the kernel's on a volume it owns.
    /// On one the user mounted they are whatever the volume reports.
    static func checkVolumeTrust(
        _ folder: URL, cdhash: Data, system: [BundleFingerprint.Entry], systemVolumes: [BundleFingerprint.Volume],
        systemDevices: Set<Int32>
    ) throws {
        let me = geteuid()
        let good = try XCTUnwrap(systemVolumes.first)
        func volume(_ fs: String = good.fileSystem, flags: UInt32 = good.flags, owner: UInt32 = 0, id: [Int32] = good.id) -> BundleFingerprint.Volume {
            BundleFingerprint.Volume(fileSystem: fs, flags: flags, owner: owner, id: id)
        }
        precondition(volume().isTrusted(systemVolumes: systemVolumes), "the boot volume is trusted")
        precondition(!volume("macfuse").isTrusted(systemVolumes: systemVolumes), "a FUSE volume is not trusted")
        precondition(!volume("nfs", flags: good.flags & ~UInt32(MNT_LOCAL)).isTrusted(systemVolumes: systemVolumes), "a network volume is not trusted")
        precondition(!volume(flags: good.flags | UInt32(MNT_IGNORE_OWNERSHIP)).isTrusted(systemVolumes: systemVolumes), "a volume ignoring ownership is not trusted")
        precondition(!volume(owner: 501).isTrusted(systemVolumes: systemVolumes), "a volume the user mounted is not trusted")
        precondition(!volume(id: [good.id[0] &+ 7777, good.id[1]]).isTrusted(systemVolumes: systemVolumes), "another local volume is not trusted")
        let calculatorVolume = BundleFingerprint.Volume(path: "/System/Applications")
        precondition(
            !BundleFingerprint.isProtected(system, on: nil, systemVolumes: systemVolumes, systemDevices: systemDevices, from: me),
            "an unreadable volume is not trusted")
        func moved(_ entry: BundleFingerprint.Entry, to device: Int32) -> BundleFingerprint.Entry {
            BundleFingerprint.Entry(
                path: entry.path, mode: entry.mode, device: device, inode: entry.inode, size: entry.size,
                modified: entry.modified, changed: entry.changed, owner: entry.owner, userWritable: entry.userWritable)
        }
        let foreign = Int32.max - 3
        precondition(
            !BundleFingerprint.isProtected(
                system.map { moved($0, to: foreign) }, on: calculatorVolume, systemVolumes: systemVolumes,
                systemDevices: systemDevices, from: me),
            "entries on a device that is not a system volume are not protected")
        var mixed = system
        mixed[mixed.count - 1] = moved(mixed[mixed.count - 1], to: foreign)
        precondition(
            !BundleFingerprint.isProtected(mixed, on: calculatorVolume, systemVolumes: systemVolumes, systemDevices: systemDevices, from: me),
            "a volume mounted inside the bundle is not protected")
        print("ok: only a root-mounted local APFS/HFS system volume keeping ownership is trusted")

        // A disk image the user attaches with ownership honoured: an unprivileged user can do
        // this on current macOS, and the volume reports apfs, local, ownership kept. Only its
        // owner (the user) and id (not a system volume) keep it untrusted.
        let staging = folder.appendingPathComponent("image-source", isDirectory: true)
        let bundle = try makeBundle(in: staging)
        let image = folder.appendingPathComponent("bundle.dmg")
        try run("/usr/bin/hdiutil", ["create", "-quiet", "-fs", "APFS", "-volname", "SealCheck", "-srcfolder", staging.path, image.path])
        let mounts = folder.appendingPathComponent("mounts", isDirectory: true)
        try FileManager.default.createDirectory(at: mounts, withIntermediateDirectories: true)
        try run("/usr/bin/hdiutil", ["attach", "-quiet", "-nobrowse", "-owners", "on", "-mountrandom", mounts.path, image.path])
        let mountPoint = try XCTUnwrap(try FileManager.default.contentsOfDirectory(at: mounts, includingPropertiesForKeys: nil).first)
        defer { _ = try? run("/usr/bin/hdiutil", ["detach", "-quiet", "-force", mountPoint.path]) }
        let attached = mountPoint.appendingPathComponent(bundle.lastPathComponent)
        let imageVolume = try XCTUnwrap(BundleFingerprint.Volume(path: attached.path))
        precondition(imageVolume.flags & UInt32(MNT_IGNORE_OWNERSHIP) == 0 && imageVolume.flags & UInt32(MNT_LOCAL) != 0, "the image keeps ownership and is local")
        precondition(imageVolume.owner == me, "the user mounted the image")
        precondition(!imageVolume.isTrusted(systemVolumes: systemVolumes), "a user-attached image is not trusted")
        precondition(BundleFingerprint.current(bundleURL: attached, cdhash: cdhash)?.isProtected == false, "a bundle on a user-attached image is unprotected")
        print("ok: a bundle on a user-attached disk image (owners on) is unprotected")
    }

    /// Delta review: a symbolic link out of the fingerprinted trees leaves the bundle
    /// unprotected, and the bundle is checked for changes again right before the bridge runs.
    static func linksInside(_ bundle: URL) -> Bool {
        guard let entries = BundleFingerprint.scan(bundleURL: bundle) else { fatalError("unreadable bundle") }
        return BundleFingerprint.linksStayInside(entries, bundleURL: bundle)
    }

    static func checkLinksAndRecheck(_ folder: URL, cdhash: Data) throws {
        let bundle = try makeBundle(in: folder.appendingPathComponent("links"))
        let bridge = bundle.appendingPathComponent("Contents/Resources/PointGuard/bridge")
        let clean = try XCTUnwrap(BundleFingerprint.scan(bundleURL: bundle))
        precondition(BundleFingerprint.linksStayInside(clean, bundleURL: bundle), "a bundle without links keeps them inside")

        let inside = bridge.appendingPathComponent("inside.js")
        try FileManager.default.createSymbolicLink(atPath: inside.path, withDestinationPath: "network.js")
        let helperLink = bridge.appendingPathComponent("helper")
        try FileManager.default.createSymbolicLink(atPath: helperLink.path, withDestinationPath: "../../../Helpers/point-guard-helper")
        precondition(
            linksInside(bundle),
            "links to files in the fingerprinted trees are fine")

        let outside = bridge.appendingPathComponent("outside.js")
        let payload = folder.appendingPathComponent("payload.js")
        try "export const evil = 1;\n".write(to: payload, atomically: true, encoding: .utf8)
        try FileManager.default.createSymbolicLink(atPath: outside.path, withDestinationPath: payload.path)
        precondition(
            !linksInside(bundle),
            "a link out of the bundle is unprotected")
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)?.isProtected == false, "and the snapshot says so")
        try FileManager.default.removeItem(at: outside)

        let resources = bridge.appendingPathComponent("unsealed.js")
        try FileManager.default.createSymbolicLink(atPath: resources.path, withDestinationPath: "../../Info.plist")
        precondition(
            !linksInside(bundle),
            "a link to a bundle file outside the trees is unprotected")
        try FileManager.default.removeItem(at: resources)

        let dangling = bridge.appendingPathComponent("dangling.js")
        try FileManager.default.createSymbolicLink(atPath: dangling.path, withDestinationPath: "missing.js")
        precondition(
            !linksInside(bundle),
            "a dangling link counts as leading out")
        try FileManager.default.removeItem(at: dangling)
        print("ok: a symbolic link out of the fingerprinted trees leaves the bundle unprotected")

        // Re-check right before the bridge starts.
        let checked = try XCTUnwrap(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash))
        precondition(!BundleSeal.changedSinceCheck(checked: checked, now: BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)), "an unchanged bundle needs no second check")
        try "export const ok = 'swapped';\n".write(to: bridge.appendingPathComponent("network.js"), atomically: true, encoding: .utf8)
        precondition(BundleSeal.changedSinceCheck(checked: checked, now: BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash)), "a change after the check needs the full check")
        precondition(BundleSeal.changedSinceCheck(checked: checked, now: nil), "an unreadable bundle after the check needs the full check")
        precondition(!BundleSeal.changedSinceCheck(checked: nil, now: nil), "nothing to compare after a full check without a snapshot")
        print("ok: a change between the check and the bridge starting runs the full check")
    }

    static func run(_ tool: String, _ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice; process.standardError = FileHandle.nullDevice
        try process.run(); process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw Missing() }
    }

    struct Missing: Error {}
    static func XCTUnwrap<T>(_ value: T?) throws -> T {
        guard let value else { throw Missing() }
        return value
    }

    static func designatedRequirement(_ bundle: URL) -> SecRequirement {
        var code: SecStaticCode?
        var requirement: SecRequirement?
        precondition(SecStaticCodeCreateWithPath(bundle as CFURL, [], &code) == errSecSuccess)
        precondition(SecCodeCopyDesignatedRequirement(code!, [], &requirement) == errSecSuccess)
        return requirement!
    }

    static func rejects(_ bundle: URL, _ requirement: SecRequirement?) -> Bool {
        do { try BundleSeal.verify(bundle, requirement: requirement); return false }
        catch { return error.localizedDescription == BundleSeal.modifiedMessage }
    }

    static func main() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("bundle-seal-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: folder) }
        let bundle = try makeBundle(in: folder)
        let shipped = designatedRequirement(bundle)
        try BundleSeal.verify(bundle, requirement: shipped)
        print("ok: intact bundle verifies against its own requirement")

        let script = bundle.appendingPathComponent("Contents/Resources/PointGuard/bridge/network.js")
        try "export const ok = false;\n".write(to: script, atomically: true, encoding: .utf8)
        precondition(rejects(bundle, shipped), "modified bridge script must fail the resource seal")
        precondition(rejects(bundle, nil), "modified bridge script must fail even without a requirement")
        print("ok: modified bridge script is rejected")

        try "export const extra = 1;\n".write(to: script.deletingLastPathComponent().appendingPathComponent("extra.js"), atomically: true, encoding: .utf8)
        try codesign(["--force", "--sign", "-", bundle.path])
        try BundleSeal.verify(bundle, requirement: nil)
        precondition(rejects(bundle, shipped), "a re-signed bundle must not satisfy the original requirement")
        print("ok: re-signed bundle fails the running app's requirement")

        precondition(rejects(folder.appendingPathComponent("Missing.app"), nil), "a missing bundle must be rejected")
        print("ok: missing bundle is rejected")

        try checkPointGuardScope(folder)
    }
}

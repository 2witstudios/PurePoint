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
        let fingerprint = try XCTUnwrap(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash))
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash) == fingerprint, "unchanged bundle must keep its fingerprint")
        precondition(BundleSealCache.isVerified(stored: fingerprint, current: fingerprint), "a verified unchanged bundle is trusted")
        precondition(!BundleSealCache.isVerified(stored: nil, current: fingerprint), "nothing stored must verify")
        precondition(!BundleSealCache.isVerified(stored: fingerprint, current: nil), "an unreadable bundle must verify")
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: Data([9])) != fingerprint, "another app version must verify its bundle")
        print("ok: fingerprint is stable, version-bound and fails closed")

        // Edit the bridge in place, keep its size and put its modification time back.
        let script = bundle.appendingPathComponent("Contents/Resources/PointGuard/bridge/network.js")
        let modified = try FileManager.default.attributesOfItem(atPath: script.path)[.modificationDate] as! Date
        let handle = try FileHandle(forWritingTo: script)
        try handle.seek(toOffset: 13)
        try handle.write(contentsOf: Data("f".utf8))
        try handle.close()
        try FileManager.default.setAttributes([.modificationDate: modified], ofItemAtPath: script.path)
        precondition(BundleFingerprint.current(bundleURL: bundle, cdhash: cdhash) != fingerprint, "an in-place edit with its mtime restored must change the fingerprint")
        precondition(rejectsPointGuard(bundle, shipped), "a modified bridge script must fail the Point Guard check")
        print("ok: a hidden in-place edit changes the fingerprint and fails the check")

        // Tamper with a helper's code: the resource seal alone does not hash nested code.
        let fresh = try makeBundle(in: folder.appendingPathComponent("helper"))
        let helper = fresh.appendingPathComponent("Contents/Helpers/point-guard-helper")
        let before = try XCTUnwrap(BundleFingerprint.current(bundleURL: fresh, cdhash: cdhash))
        let code = try FileHandle(forUpdating: helper)
        try code.seek(toOffset: 0x20)
        let byte = try XCTUnwrap(code.readData(ofLength: 1).first)
        try code.seek(toOffset: 0x20)
        try code.write(contentsOf: Data([byte ^ 0x01]))
        try code.close()
        precondition(BundleFingerprint.current(bundleURL: fresh, cdhash: cdhash) != before, "a modified helper must change the fingerprint")
        precondition(rejectsPointGuard(fresh, designatedRequirement(fresh)), "a modified helper must fail the Point Guard check")
        print("ok: a modified Point Guard helper fails the check")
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

#if os(macOS)
import Foundation
import Security

/// Checks that the app bundle on disk still carries the code signature the
/// running app was launched with, including the resource seal over the bundled
/// Point Guard bridge (JavaScript, node_modules and helpers).
enum BundleSeal {
    static let modifiedMessage = "PurePoint's files were modified after it was installed, so Point Guard won't start. Reinstall PurePoint."

    /// The bundle on disk no longer carries the signature it was installed with.
    struct ModifiedError: LocalizedError {
        var errorDescription: String? { BundleSeal.modifiedMessage }
    }

    static let flags = SecCSFlags(rawValue: SecCSFlags.RawValue(kSecCSStrictValidate | kSecCSCheckAllArchitectures | kSecCSCheckNestedCode))

    /// Validates `bundleURL` against `requirement`. Throws when the signature,
    /// the resource seal or any nested code no longer verifies.
    static func verify(_ bundleURL: URL, requirement: SecRequirement?) throws {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(bundleURL as CFURL, [], &code) == errSecSuccess, let code else {
            throw ModifiedError()
        }
        let status = SecStaticCodeCheckValidity(code, flags, requirement)
        guard status == errSecSuccess else {
            NSLog("PurePoint bundle seal check failed (OSStatus %d) for %@", status, bundleURL.path)
            throw ModifiedError()
        }
    }

    /// The designated requirement of the running app, so a bundle that was
    /// modified and then re-signed by someone else also fails.
    static func runningRequirement() throws -> SecRequirement {
        var running: SecCode?
        var staticCode: SecStaticCode?
        var requirement: SecRequirement?
        guard SecCodeCopySelf([], &running) == errSecSuccess, let running,
              SecCodeCopyStaticCode(running, [], &staticCode) == errSecSuccess, let staticCode,
              SecCodeCopyDesignatedRequirement(staticCode, [], &requirement) == errSecSuccess,
              let requirement else {
            throw ModifiedError()
        }
        return requirement
    }

    /// What the launch knows about the seal before Point Guard starts (PERF-LAUNCH-4).
    enum State: Equatable {
        /// The bundle on disk is the one this version last verified, as `snapshot` found it
        /// (nil in Debug builds, which skip the check).
        case verified(snapshot: BundleFingerprint.Snapshot?)
        /// It has to be verified; `snapshot` is the bundle as it was found.
        case needsVerification(snapshot: BundleFingerprint.Snapshot?)
    }

    /// Whether the bundle needs verifying, without hashing it: a stat of each entry Point
    /// Guard runs from, compared with the fingerprint stored when this version last verified
    /// it, trusted only for a bundle this user cannot change (`BundleFingerprint`). Debug
    /// builds are signed for local development and rebuilt in place, so they skip the check.
    @concurrent
    static func cachedState(bundleURL: URL = Bundle.main.bundleURL) async -> State {
        #if DEBUG
        NSLog("PurePoint bundle seal check skipped in Debug build")
        return .verified(snapshot: nil)
        #else
        guard let cdhash = BundleFingerprint.runningCDHash() else { return .needsVerification(snapshot: nil) }
        return cachedState(bundleURL: bundleURL, cdhash: cdhash, cache: BundleSealCache.directory)
        #endif
    }

    /// `cachedState` for the running app's `cdhash`, with the fingerprints in `cache`.
    static func cachedState(bundleURL: URL, cdhash: Data, cache: URL) -> State {
        let current = BundleFingerprint.current(bundleURL: bundleURL, cdhash: cdhash)
        let stored = BundleSealCache.stored(bundlePath: bundleURL.path, in: cache)
        return BundleSealCache.isVerified(stored: stored, current: current)
            ? .verified(snapshot: current) : .needsVerification(snapshot: current)
    }

    /// Right before the bridge starts: whether the bundle as found when it was checked
    /// (`checked`) has changed since, so the check has to run again. Nothing to compare when
    /// no snapshot was taken (Debug, or a scan that failed and was checked in full just now).
    static func changedSinceCheck(checked: BundleFingerprint.Snapshot?, now: BundleFingerprint.Snapshot?) -> Bool {
        guard let checked else { return false }
        return now != checked
    }

    /// Narrows the window between the check and the bridge starting: stats the bundle again
    /// and, if anything changed since `checked`, verifies Point Guard's code in full.
    static func confirmUnchanged(since checked: BundleFingerprint.Snapshot?, bundleURL: URL = Bundle.main.bundleURL) throws {
        #if !DEBUG
        guard let checked, let cdhash = BundleFingerprint.runningCDHash() else { return }
        let now = BundleFingerprint.current(bundleURL: bundleURL, cdhash: cdhash)
        guard changedSinceCheck(checked: checked, now: now) else { return }
        try verifyPointGuardCode(bundleURL, requirement: runningRequirement())
        #endif
    }

    /// Verify what Point Guard runs: the app's own signature against the running app's
    /// designated requirement and the resource seal over the bundle (which holds the bridge's
    /// JavaScript and pins each helper's code-directory hash), then each Point Guard helper's
    /// code in full for the architecture it launches as. Unlike the old whole-bundle check,
    /// no other architecture and none of the app's other nested code (the engine, Sparkle)
    /// is hashed. Records the fingerprint as verified if the bundle is protected and did not
    /// change meanwhile; a bundle this user can change is verified every launch.
    static func verifyPointGuard(snapshot: BundleFingerprint.Snapshot?, bundleURL: URL = Bundle.main.bundleURL) throws {
        #if !DEBUG
        try verifyPointGuardCode(bundleURL, requirement: runningRequirement())
        guard let snapshot, snapshot.isProtected, let cdhash = BundleFingerprint.runningCDHash(),
            BundleFingerprint.current(bundleURL: bundleURL, cdhash: cdhash) == snapshot
        else { return }
        BundleSealCache.store(snapshot.digest, bundlePath: bundleURL.path)
        #endif
    }

    /// The checks of `verifyPointGuard`, against `requirement`.
    static func verifyPointGuardCode(_ bundleURL: URL, requirement: SecRequirement?) throws {
        try verify(bundleURL, requirement: requirement, flags: resourceSealFlags)
        let helpers = bundleURL.appendingPathComponent("Contents/Helpers")
        let names = (try? FileManager.default.contentsOfDirectory(atPath: helpers.path)) ?? []
        for name in names.sorted() {
            let helper = helpers.appendingPathComponent(name)
            guard FileManager.default.isExecutableFile(atPath: helper.path) else { continue }
            // Pinned by the resource seal checked above, which records its cdhash.
            try verify(helper, requirement: nil, flags: helperFlags)
        }
    }

    static let resourceSealFlags = SecCSFlags(rawValue: SecCSFlags.RawValue(kSecCSStrictValidate))
    static let helperFlags = SecCSFlags(rawValue: SecCSFlags.RawValue(kSecCSStrictValidate | kSecCSCheckNestedCode))

    /// Validates `bundleURL` with `flags`.
    static func verify(_ bundleURL: URL, requirement: SecRequirement?, flags: SecCSFlags) throws {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(bundleURL as CFURL, [], &code) == errSecSuccess, let code else {
            throw ModifiedError()
        }
        let status = SecStaticCodeCheckValidity(code, flags, requirement)
        guard status == errSecSuccess else {
            NSLog("PurePoint seal check failed (OSStatus %d) for %@", status, bundleURL.path)
            throw ModifiedError()
        }
    }
}
#endif

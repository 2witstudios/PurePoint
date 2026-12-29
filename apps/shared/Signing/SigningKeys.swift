import CryptoKit
import Foundation
import LocalAuthentication
import Security

// The keys that sign the person's answers for a tool on a Windows PC (HAND-5.3). They have nothing in
// common with the device's key for its mesh: each is made for one try to connect to one tool on one
// PC, in the Secure Enclave, and every signature takes the person anew.

/// The tool that a key was made for: PurePoint's name for it, on the machine with this member ID.
nonisolated struct SigningPlace: Codable, Hashable, Sendable {
    let machine: String
    let entry: String
}

nonisolated struct SigningKey: Codable, Equatable, Identifiable, Sendable {
    let place: SigningPlace
    /// The machine's name as the person connected this device to it.
    let name: String
    /// The public point, 65 bytes.
    let point: Data
    let made: Date
    /// Of use to this device's Secure Enclave alone.
    fileprivate(set) var enclosed = Data()

    var id: String { SigningKeyID.of(point: point) }
    var code: [String] { SigningKeyID.code(point: point) }
}

/// Asks the person for one signature. It is over with that, or once nobody waits for it any more.
nonisolated final class SigningPrompt: @unchecked Sendable {
    private let lock = NSLock()
    private var context: LAContext?
    private var taken = false

    init() {
        let context = LAContext()
        context.touchIDAuthenticationAllowableReuseDuration = 0
        // Nothing in it comes from the PC.
        context.localizedReason = "Allow one step on your PC."
        self.context = context
    }

    /// The context, once: whoever asks again gets none.
    func take() -> LAContext? {
        lock.withLock {
            defer { taken = true }
            return taken ? nil : context
        }
    }

    /// Takes the prompt off the screen, and ends what the person's face or passcode allowed.
    func end() {
        let context = lock.withLock { () -> LAContext? in
            taken = true
            defer { self.context = nil }
            return self.context
        }
        context?.invalidate()
    }
}

nonisolated enum SigningKeyFailure: LocalizedError, Equatable {
    case noPasscode
    case noSecureEnclave
    case gone
    case keychain(OSStatus)

    var errorDescription: String? {
        switch self {
        case .noPasscode: "Set a passcode on this device first. Without one it can’t say that an answer is yours."
        case .noSecureEnclave: "This device has no Secure Enclave, so it can’t sign answers."
        case .gone: "This device no longer has its key for that PC. Connect it again."
        case .keychain(let status): "This device couldn’t keep its key (\(status))."
        }
    }
}

/// Where the keys are: the keychain in the apps, memory in tests.
nonisolated protocol SigningKeyStore: Sendable {
    func make(for place: SigningPlace, name: String) throws -> SigningKey
    func all() throws -> [SigningKey]
    /// r and s over SHA-256 of `data`, 64 bytes. Asks the person, and blocks until they have answered.
    func sign(_ data: Data, with key: SigningKey, asking prompt: SigningPrompt) throws -> Data
    func remove(_ ids: [String]) throws
}

nonisolated extension SigningKeyStore {
    func all(for place: SigningPlace) throws -> [SigningKey] {
        try all().filter { $0.place == place }.sorted { $0.made > $1.made }
    }

    func removeAll() throws { try remove(try all().map(\.id)) }
}

/// One item for each key in the data-protection keychain: in no backup, on no other device, and gone
/// once the device has no passcode.
nonisolated struct SigningKeychain: SigningKeyStore {
    static let service = "dev.purepoint.signs"
    /// The app's own group, by name: an extension that shares another one with it never sees these.
    var group = Bundle.main.object(forInfoDictionaryKey: "PurePointOwnKeychainGroup") as? String

    func make(for place: SigningPlace, name: String) throws -> SigningKey {
        guard SecureEnclave.isAvailable else { throw SigningKeyFailure.noSecureEnclave }
        guard LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else { throw SigningKeyFailure.noPasscode }
        var error: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, [.privateKeyUsage, .userPresence], &error)
        else { throw error?.takeRetainedValue() as Error? ?? SigningKeyFailure.keychain(errSecParam) }
        let secret = try SecureEnclave.P256.Signing.PrivateKey(compactRepresentable: false, accessControl: access)
        let key = SigningKey(
            place: place, name: name, point: secret.publicKey.x963Representation, made: Date(),
            enclosed: secret.dataRepresentation)
        var item = try query()
        item[kSecAttrAccount] = key.id
        item[kSecAttrAccessible] = kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly
        item[kSecAttrSynchronizable] = false
        item[kSecValueData] = try JSONEncoder().encode(key)
        let status = SecItemAdd(item as CFDictionary, nil)
        guard status == errSecSuccess else { throw SigningKeyFailure.keychain(status) }
        return key
    }

    func all() throws -> [SigningKey] {
        var query = try query()
        query[kSecReturnData] = true
        query[kSecMatchLimit] = kSecMatchLimitAll
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecItemNotFound { return [] }
        guard status == errSecSuccess, let items = found as? [Data] else { throw SigningKeyFailure.keychain(status) }
        return items.compactMap { try? JSONDecoder().decode(SigningKey.self, from: $0) }
    }

    func sign(_ data: Data, with key: SigningKey, asking prompt: SigningPrompt) throws -> Data {
        defer { prompt.end() }
        guard let context = prompt.take() else { throw CancellationError() }
        let secret = try SecureEnclave.P256.Signing.PrivateKey(
            dataRepresentation: key.enclosed, authenticationContext: context)
        return try secret.signature(for: data).rawRepresentation
    }

    func remove(_ ids: [String]) throws {
        for id in ids {
            var item = try query()
            item[kSecAttrAccount] = id
            let status = SecItemDelete(item as CFDictionary)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw SigningKeyFailure.keychain(status) }
        }
    }

    private func query() throws -> [CFString: Any] {
        guard let group, !group.isEmpty else { throw SigningKeyFailure.keychain(errSecMissingEntitlement) }
        return [
            kSecClass: kSecClassGenericPassword, kSecAttrService: Self.service, kSecAttrAccessGroup: group,
            kSecUseDataProtectionKeychain: true,
        ]
    }
}

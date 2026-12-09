import CryptoKit
import Foundation
import Security

/// The device's preview key: an X25519 key pair whose public half every daemon seals push
/// previews to. The private half stays in the Keychain, readable after the first unlock so
/// the Notification Service Extension can open previews while the device is locked. App and
/// extension share it through a Keychain access group (`PPPushKeychainGroup` in Info.plist).
nonisolated enum PushKeys {
    private static let service = "dev.purepoint.push-preview"
    private static let account = "x25519-v1"

    /// The saved key, or a new one saved now. Nil when the Keychain refuses (no access group
    /// entitlement, for example).
    static func previewKey(accessGroup: String?) -> Curve25519.KeyAgreement.PrivateKey? {
        if let existing = existingKey(accessGroup: accessGroup) { return existing }
        let key = Curve25519.KeyAgreement.PrivateKey()
        var item = query(accessGroup: accessGroup)
        item[kSecValueData as String] = key.rawRepresentation
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecDuplicateItem { return existingKey(accessGroup: accessGroup) }
        return status == errSecSuccess ? key : nil
    }

    /// The saved key only: what the extension uses, never creating one.
    static func existingKey(accessGroup: String?) -> Curve25519.KeyAgreement.PrivateKey? {
        var item = query(accessGroup: accessGroup)
        item[kSecReturnData as String] = true
        item[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(item as CFDictionary, &result) == errSecSuccess,
            let data = result as? Data
        else { return nil }
        return try? Curve25519.KeyAgreement.PrivateKey(rawRepresentation: data)
    }

    /// The public key as the daemon takes it (standard base64).
    static func publicKeyBase64(_ key: Curve25519.KeyAgreement.PrivateKey) -> String {
        key.publicKey.rawRepresentation.base64EncodedString()
    }

    private static func query(accessGroup: String?) -> [String: Any] {
        var item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        if let accessGroup, !accessGroup.isEmpty { item[kSecAttrAccessGroup as String] = accessGroup }
        return item
    }
}

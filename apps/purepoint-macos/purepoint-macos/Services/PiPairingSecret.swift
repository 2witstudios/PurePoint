// Desktop adapter for the merged Pi bridge v1 contract.
import Foundation
import Security

enum PiPairingSecret {
    static func read(endpoint: String) -> String {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PurePoint.PointGuard.Pairing",
            kSecAttrAccount as String: endpoint, kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess, let data = item as? Data else {
            return ""
        }
        return String(data: data, encoding: .utf8) ?? ""
    }
    static func save(_ secret: String, endpoint: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PurePoint.PointGuard.Pairing",
            kSecAttrAccount as String: endpoint,
        ]
        let update = SecItemUpdate(query as CFDictionary, [kSecValueData as String: Data(secret.utf8)] as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else {
            throw PiChatError("Could not update the local Point Guard credential in Keychain (\(update)).")
        }
        var attributes = query
        attributes[kSecValueData as String] = Data(secret.utf8)
        attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(attributes as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw PiChatError("Could not save the pairing secret in Keychain (\(status)).")
        }
    }
}
struct PiChatError: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

/// The bridge's admin and desktop chat endpoints: this Mac's loopback only.
enum PointGuardLoopback {
    static func url(_ value: String, scheme: String, path: String) -> URL? {
        guard let url = URL(string: value), url.scheme == scheme, url.host == "127.0.0.1",
            url.port.map({ (1...65535).contains($0) }) == true, url.path == path,
            url.user == nil, url.password == nil, url.query == nil, url.fragment == nil else { return nil }
        return url
    }
}

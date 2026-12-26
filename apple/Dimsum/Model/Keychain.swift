import Foundation
import Security

/// The sign-in token for each server, kept in the Keychain.
enum Keychain {
    private static let service = "app.blossomstack.dimsum.token"

    static func token(for server: URL) -> String? {
        var query = base(server)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &out) == errSecSuccess, let data = out as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    static func set(_ token: String?, for server: URL) {
        SecItemDelete(base(server) as CFDictionary)
        guard let token else { return }
        var add = base(server)
        add[kSecValueData as String] = Data(token.utf8)
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlock
        SecItemAdd(add as CFDictionary, nil)
    }

    private static func base(_ server: URL) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: server.absoluteString]
    }
}

// Le proxy et son mot de passe, dans le trousseau de l'iPhone, partagé entre l'app et son extension (même
// « keychain-access-groups » dans leurs droits : c'est le groupe par défaut). Lisible dès le premier déverrouillage
// après un démarrage, jamais copié dans une sauvegarde ni sur un autre appareil.
import Foundation
import Security

enum Trousseau {
    enum Lecture { case lu(String), vide, verrouille }

    private static let cle: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "scx-tunnel",
        kSecAttrAccount as String: "config",
    ]

    static func garder(_ config: String) -> Bool {
        let valeur: [String: Any] = [
            kSecValueData as String: Data(config.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let r = SecItemUpdate(cle as CFDictionary, valeur as CFDictionary)
        if r == errSecSuccess { return true }
        guard r == errSecItemNotFound else { return false }
        return SecItemAdd(cle.merging(valeur) { $1 } as CFDictionary, nil) == errSecSuccess
    }

    static func lire() -> Lecture {
        var r: CFTypeRef?
        let demande = cle.merging([kSecReturnData as String: true]) { $1 }
        switch SecItemCopyMatching(demande as CFDictionary, &r) {
        case errSecSuccess:
            return (r as? Data).flatMap { String(data: $0, encoding: .utf8) }.map(Lecture.lu) ?? .vide
        case errSecItemNotFound: return .vide
        default: return .verrouille
        }
    }

    static func effacer() { SecItemDelete(cle as CFDictionary) }
}

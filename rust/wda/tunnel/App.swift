// L'app « ios-scrcpy tunnel » : elle ne sert qu'à enregistrer le VPN sur l'iPhone. La ferme dépose
// Documents/commande.json par le câble, ouvre l'app, et lit Documents/etat.json. Ensuite tout se règle par le port de
// l'extension, sans l'ouvrir.
import NetworkExtension
import UIKit

private let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
private let extensionTunnel = "com.nunosint.iphonecontrol.tunnel.extension"
private let francais = Locale.preferredLanguages.first?.hasPrefix("fr") ?? false

private func ecrireEtat(_ etape: String, _ erreur: Error? = nil) {
    var e: [String: Any] = ["etape": etape, "date": Int(Date().timeIntervalSince1970)]
    if let n = erreur as NSError? { e["erreur"] = "\(n.domain) \(n.code) : \(n.localizedDescription)" }
    if let d = try? JSONSerialization.data(withJSONObject: e) { try? d.write(to: documents.appendingPathComponent("etat.json"), options: .atomic) }
}

@MainActor
private enum Reglage {
    static func manager() async throws -> NETunnelProviderManager {
        try await NETunnelProviderManager.loadAllFromPreferences().first ?? NETunnelProviderManager()
    }

    static func poser() async throws {
        let m = try await manager()
        let p = NETunnelProviderProtocol()
        p.providerBundleIdentifier = extensionTunnel
        p.serverAddress = "Proxy"
        // rien ne sort vers internet sans le tunnel. Le réseau local reste direct : sans lui, l'iPhone débranché ne
        // répond plus au Mac ni à la ferme. Les noms n'y passent pas : le DNS est celui du tunnel.
        p.includeAllNetworks = true
        p.excludeLocalNetworks = true
        p.disconnectOnSleep = false
        if #available(iOS 16.4, *) {
            p.excludeAPNs = false            // les notifications passent aussi par le proxy
            p.excludeCellularServices = true // appels et SMS : c'est la puce, pas internet
        }
        if #available(iOS 17.4, *) { p.excludeDeviceCommunication = true } // le câble de la ferme
        m.protocolConfiguration = p
        m.localizedDescription = "ios-scrcpy"
        m.isEnabled = true
        // le proxy ne sert qu'en Wi-Fi : en 4G l'iPhone sort par sa puce. Partout ailleurs, iOS remonte le tunnel seul.
        let en4G = NEOnDemandRuleDisconnect()
        en4G.interfaceTypeMatch = .cellular
        m.onDemandRules = [en4G, NEOnDemandRuleConnect()]
        m.isOnDemandEnabled = true
        try await m.saveToPreferences()
        try await m.loadFromPreferences()
        if m.connection.status == .connected, let s = m.connection as? NETunnelProviderSession {
            try s.sendProviderMessage(Data("relire".utf8)) { _ in }
            return
        }
        // juste après une installation, iOS peut faire échouer le premier démarrage
        for _ in 0..<4 {
            if m.connection.status == .disconnected { try m.connection.startVPNTunnel() }
            for _ in 0..<12 where m.connection.status != .connected { try await Task.sleep(nanoseconds: 250_000_000) }
            if m.connection.status == .connected { return }
        }
    }

    static func reprendre() async {
        guard let m = try? await NETunnelProviderManager.loadAllFromPreferences().first, m.isEnabled, m.connection.status == .disconnected else { return }
        try? m.connection.startVPNTunnel()
    }

    static func retirer() async throws {
        for m in try await NETunnelProviderManager.loadAllFromPreferences() {
            m.isOnDemandEnabled = false
            try await m.saveToPreferences()
            m.connection.stopVPNTunnel()
            // retiré ou remplacé encore actif, il laisserait l'iPhone sans internet jusqu'à son redémarrage
            for _ in 0..<40 where ![.disconnected, .invalid].contains(m.connection.status) { try await Task.sleep(nanoseconds: 250_000_000) }
            guard [.disconnected, .invalid].contains(m.connection.status) else {
                throw NSError(domain: "tunnel", code: 1, userInfo: [NSLocalizedDescriptionKey: "le VPN ne s'arrête pas"])
            }
            m.isEnabled = false
            try await m.saveToPreferences()
            try await m.removeFromPreferences()
        }
        Trousseau.effacer()
    }
}

final class Ecran: UIViewController {
    private let texte = UILabel()
    private var enCours = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        texte.numberOfLines = 0
        texte.textAlignment = .center
        texte.font = .preferredFont(forTextStyle: .headline)
        texte.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(texte)
        NSLayoutConstraint.activate([
            texte.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            texte.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            texte.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
        ])
        Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in Task { @MainActor in await self?.tour() } }
    }

    private func tour() async {
        if enCours { return }
        enCours = true
        defer { enCours = false }
        await commande()
        let etat = (try? await Reglage.manager())?.connection.status ?? .invalid
        switch etat {
        case .connected: texte.text = francais ? "Tunnel actif.\nTout le Wi-Fi passe par le proxy." : "Tunnel on.\nAll Wi-Fi traffic goes through the proxy."
        case .connecting, .reasserting: texte.text = francais ? "Le tunnel démarre…" : "Starting the tunnel…"
        case .invalid: texte.text = francais ? "Tunnel pas encore réglé.\nRègle-le depuis ios-scrcpy." : "Tunnel not set up yet.\nSet it up from ios-scrcpy."
        default: texte.text = francais ? "Tunnel arrêté.\nC'est normal en 4G." : "Tunnel off.\nThat is normal on cellular."
        }
    }

    /// {"action": "poser", "proxy": {…}, "jeton": "…"} ou {"action": "retirer"}
    private func commande() async {
        let f = documents.appendingPathComponent("commande.json")
        guard let d = try? Data(contentsOf: f), let c = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        // le mot de passe ne reste pas dans un fichier
        try? FileManager.default.removeItem(at: f)
        do {
            if c["action"] as? String == "retirer" {
                try await Reglage.retirer()
                ecrireEtat("retire")
                return
            }
            let config = try JSONSerialization.data(withJSONObject: ["proxy": c["proxy"] ?? NSNull(), "jeton": c["jeton"] ?? ""])
            guard Trousseau.garder(String(decoding: config, as: UTF8.self)) else {
                ecrireEtat("trousseau")
                return
            }
            ecrireEtat("autorisation") // l'alerte d'iOS peut s'afficher à partir d'ici
            try await Reglage.poser()
            ecrireEtat("pose")
        } catch {
            ecrireEtat("echec", error)
        }
    }
}

// iOS 27 refuse d'ouvrir une app sans scène (compilée avec son SDK).
@objc(Scene)
final class Scene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo _: UISceneSession, options _: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        window = UIWindow(windowScene: scene)
        window?.rootViewController = Ecran()
        window?.makeKeyAndVisible()
    }
}

@main
final class App: UIResponder, UIApplicationDelegate {
    // Lancée en arrière-plan par la ferme, même écran verrouillé : iOS ne remonte pas seul le tunnel après une mise à jour.
    func application(_: UIApplication, didFinishLaunchingWithOptions _: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        Task { @MainActor in await Reglage.reprendre() }
        return true
    }
}

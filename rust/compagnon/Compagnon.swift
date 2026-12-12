// App compagnon d'ios-scrcpy : lit l'état de l'iPhone avec les API publiques d'iOS et l'écrit dans
// Documents/etat.json, que scx relit par house_arrest (USB ou réseau), quel que soit le mode vidéo.
// Aucune donnée ne sort de l'iPhone autrement : pas de réseau, pas de serveur.
//
// Signée avec le profil générique de WDA (com.nunosint.iphonecontrol.*) : pas de droits restreints, donc ni
// nom du Wi-Fi (droit wifi-info) ni VPN (NetworkExtension). Ceux-là demandent un identifiant d'app à part.

import CFNetwork
import CoreTelephony
import Darwin
import Network
import UIKit

@main
final class Compagnon: UIResponder, UIApplicationDelegate {
    var window: UIWindow?
    private let texte = UITextView()

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        let w = UIWindow(frame: UIScreen.main.bounds)
        let vc = UIViewController()
        vc.view.backgroundColor = .black
        texte.frame = vc.view.bounds.insetBy(dx: 16, dy: 60)
        texte.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        texte.backgroundColor = .black
        texte.textColor = .white
        texte.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        texte.isEditable = false
        vc.view.addSubview(texte)
        w.rootViewController = vc
        w.makeKeyAndVisible()
        window = w
        UIDevice.current.isBatteryMonitoringEnabled = true
        // Lancée en arrière-plan par scx (sans passer au premier plan) : on lit tout de suite, l'écran ne change pas.
        relire()
        return true
    }

    func applicationDidBecomeActive(_ application: UIApplication) {
        relire()
    }

    private func relire() {
        let tache = UIApplication.shared.beginBackgroundTask(withName: "etat")
        Lecteur.lire { etat in
            let donnees = (try? JSONSerialization.data(withJSONObject: etat, options: [.prettyPrinted, .sortedKeys])) ?? Data()
            Lecteur.ecrire(donnees)
            DispatchQueue.main.async {
                self.texte.text = String(decoding: donnees, as: UTF8.self)
                UIApplication.shared.endBackgroundTask(tache)
            }
        }
    }

    // scx-compagnon://etat : relit l'état (lancement par CoreDevice avec une URL)
    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        relire()
        return true
    }
}

enum Lecteur {
    static let version = 4

    static func ecrire(_ donnees: Data) {
        guard let dossier = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first else { return }
        let fin = dossier.appendingPathComponent("etat.json")
        try? donnees.write(to: fin, options: .atomic)
    }

    static func lire(_ fini: @escaping ([String: Any]) -> Void) {
        let moniteur = NWPathMonitor()
        var rendu = false
        let file = DispatchQueue(label: "compagnon")
        let finir: (NWPath?) -> Void = { chemin in
            if rendu { return }
            rendu = true
            moniteur.cancel()
            DispatchQueue.main.async { fini(etat(chemin)) }
        }
        moniteur.pathUpdateHandler = { finir($0) }
        moniteur.start(queue: file)
        file.asyncAfter(deadline: .now() + 2) { finir(nil) }
    }

    static func etat(_ chemin: NWPath?) -> [String: Any] {
        let p = ProcessInfo.processInfo
        let d = UIDevice.current
        var e: [String: Any] = [
            "version": version,
            "quand": Int(Date().timeIntervalSince1970),
            "ios": d.systemVersion,
            "batterie": d.batteryLevel < 0 ? NSNull() : Int((d.batteryLevel * 100).rounded()),
            "charge": ["inconnue", "debranche", "en_charge", "pleine"][min(d.batteryState.rawValue, 3)],
            "economie_energie": p.isLowPowerModeEnabled,
            "thermique": ["normal", "tiede", "chaud", "critique"][min(p.thermalState.rawValue, 3)],
            "allume_depuis_s": Int(p.systemUptime),
            "luminosite": Double(String(format: "%.2f", UIScreen.main.brightness)) ?? 0,
            "memoire_mo": Int(p.physicalMemory / 1_048_576),
            "fuseau": TimeZone.current.identifier,
            "langue": Locale.preferredLanguages.first ?? "",
        ]
        if let libre = try? URL(fileURLWithPath: NSHomeDirectory())
            .resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]).volumeAvailableCapacityForImportantUsage {
            e["stockage_libre_mo"] = Int(libre / 1_048_576)
        }
        e["reseau"] = reseau(chemin)
        let interfaces = adresses()
        e["interfaces"] = interfaces
        let proxy = proxys()
        e["proxy"] = proxy["proxy"]
        // VPN : un tunnel a ses propres réglages réseau (__SCOPED__) ; les tunnels du système (CoreDevice,
        // Relais privé…) n'en ont pas. « tout_le_trafic » : le chemin par défaut sort par ce tunnel.
        let tunnels = (proxy["tunnels"] as? [String]) ?? []
        let premiere = chemin?.availableInterfaces.first
        e["vpn"] = ["actif": !tunnels.isEmpty, "interfaces": tunnels,
                    "tout_le_trafic": premiere.map { $0.type == .other && tunnels.contains($0.name) } ?? false]
        e["partage_connexion"] = interfaces.keys.contains { $0.hasPrefix("bridge") }
        e["cellulaire"] = cellulaire()
        return e
    }

    static func reseau(_ c: NWPath?) -> [String: Any] {
        guard let c else { return ["etat": "inconnu"] }
        let etat: String
        switch c.status {
        case .satisfied: etat = "connecte"
        case .unsatisfied: etat = "aucun"
        case .requiresConnection: etat = "a_la_demande"
        @unknown default: etat = "inconnu"
        }
        func genre(_ t: NWInterface.InterfaceType) -> String {
            switch t {
            case .wifi: return "wifi"
            case .cellular: return "cellulaire"
            case .wiredEthernet: return "filaire"
            case .loopback: return "boucle"
            case .other: return "autre"
            @unknown default: return "inconnu"
            }
        }
        let principal = c.availableInterfaces.first?.type
        return [
            "etat": etat,
            "par": principal.map(genre) ?? "aucun",
            "couteux": c.isExpensive,
            "econome": c.isConstrained,
            "ipv4": c.supportsIPv4,
            "ipv6": c.supportsIPv6,
            "disponibles": c.availableInterfaces.map { ["nom": $0.name, "type": genre($0.type)] },
        ]
    }

    // Adresses IPv4 par interface (en0 = Wi-Fi, pdp_ip* = cellulaire, utun/ipsec = tunnels, bridge = partage)
    static func adresses() -> [String: [String]] {
        var r: [String: [String]] = [:]
        var liste: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&liste) == 0, let premier = liste else { return r }
        defer { freeifaddrs(liste) }
        var i: UnsafeMutablePointer<ifaddrs>? = premier
        while let a = i {
            defer { i = a.pointee.ifa_next }
            guard let sa = a.pointee.ifa_addr, (a.pointee.ifa_flags & UInt32(IFF_UP)) != 0 else { continue }
            let famille = Int32(sa.pointee.sa_family)
            guard famille == AF_INET || famille == AF_INET6 else { continue }
            var hote = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(sa, socklen_t(sa.pointee.sa_len), &hote, socklen_t(hote.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
            let nom = String(cString: a.pointee.ifa_name)
            let adresse = String(cString: hote)
            if nom == "lo0" || adresse.hasPrefix("fe80") { continue }
            r[nom, default: []].append(adresse)
        }
        return r
    }

    static func proxys() -> [String: Any] {
        guard let brut = CFNetworkCopySystemProxySettings()?.takeRetainedValue() as? [String: Any] else { return [:] }
        var proxy: [String: Any] = ["http": NSNull(), "https": NSNull(), "pac": NSNull()]
        if (brut["HTTPEnable"] as? Int) == 1, let h = brut["HTTPProxy"] as? String {
            proxy["http"] = "\(h):\(brut["HTTPPort"] as? Int ?? 0)"
        }
        if (brut["HTTPSEnable"] as? Int) == 1, let h = brut["HTTPSProxy"] as? String {
            proxy["https"] = "\(h):\(brut["HTTPSPort"] as? Int ?? 0)"
        }
        if (brut["ProxyAutoConfigEnable"] as? Int) == 1 {
            proxy["pac"] = brut["ProxyAutoConfigURLString"] as? String ?? "auto"
        }
        let portees = (brut["__SCOPED__"] as? [String: Any])?.keys.map { $0 } ?? []
        let tunnels = portees.filter { ["utun", "ipsec", "ppp", "tun", "tap"].contains(where: $0.hasPrefix) }.sorted()
        return ["proxy": proxy, "tunnels": tunnels]
    }

    static func cellulaire() -> [String: Any] {
        let info = CTTelephonyNetworkInfo()
        let radios = info.serviceCurrentRadioAccessTechnology ?? [:]
        let court = radios.mapValues { $0.replacingOccurrences(of: "CTRadioAccessTechnology", with: "") }
        var r: [String: Any] = ["radios": court, "lignes": court.count]
        if let donnees = info.dataServiceIdentifier, let radio = court[donnees] { r["donnees_par"] = radio }
        return r
    }
}

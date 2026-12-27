// L'extension « Packet Tunnel » : elle prend tous les paquets IP de l'iPhone et les donne à la partie Rust
// (crates/scx-tunnel), qui les fait sortir par le proxy. Rien n'est décidé ici : sans proxy lisible, le tunnel monte
// quand même et bloque tout.
import Foundation
import Network
import NetworkExtension

// Une fonction C ne capture rien : le tunnel en cours est gardé ici (un seul par processus).
private var fluxEnCours: NEPacketTunnelFlow?

@objc(TunnelProxy)
final class TunnelProxy: NEPacketTunnelProvider {
    private let file = DispatchQueue(label: "scx-tunnel")
    private let reseau = NWPathMonitor()
    private var derniereCarte: String?
    private var arrete = false

    override func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {
        // adresse de documentation : iOS exclut du tunnel la route vers « tunnelRemoteAddress », et elle ne sert à rien d'autre
        let r = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "192.0.2.1")
        let v4 = NEIPv4Settings(addresses: ["10.77.0.2"], subnetMasks: ["255.255.255.255"])
        v4.includedRoutes = [.default()]
        r.ipv4Settings = v4
        // l'IPv6 aussi est pris : une app qui y joint une adresse directement passe par le proxy ou échoue
        let v6 = NEIPv6Settings(addresses: ["fd77::2"], networkPrefixLengths: [128])
        v6.includedRoutes = [.default()]
        r.ipv6Settings = v6
        let dns = NEDNSSettings(servers: ["10.77.0.1"])
        dns.matchDomains = [""] // tous les noms, pas seulement ceux d'un domaine
        r.dnsSettings = dns
        r.mtu = 1400
        fluxEnCours = packetFlow
        setTunnelNetworkSettings(r) { [weak self] erreur in
            completionHandler(erreur)
            guard erreur == nil, let self else { return }
            self.file.async { self.demarrer() }
            self.lire()
        }
        reseau.pathUpdateHandler = { [weak self] chemin in
            // la vraie carte (en0, pdp_ip0), pas celle du tunnel
            guard let self else { return }
            let cartes = chemin.availableInterfaces.filter { $0.type != .other && $0.type != .loopback }
            // en 4G seule, l'iPhone sort par sa puce : la règle d'iOS (App.swift) le laisse alors arrêté
            if !cartes.isEmpty, cartes.allSatisfy({ $0.type == .cellular }) {
                self.cancelTunnelWithError(nil)
                return
            }
            let carte = cartes.first?.name ?? ""
            if let d = self.derniereCarte, d != carte { scx_tunnel_reseau_change(carte.isEmpty ? 0 : 1) }
            self.derniereCarte = carte
        }
        reseau.start(queue: file)
    }

    private func demarrer() {
        if arrete { return }
        let config: String
        switch Trousseau.lire() {
        case .lu(let c): config = c
        case .vide: config = "{}"
        case .verrouille: // pas encore déverrouillé depuis le démarrage : tout reste bloqué, on réessaie
            file.asyncAfter(deadline: .now() + 1) { [weak self] in self?.demarrer() }
            return
        }
        _ = scx_tunnel_demarrer(config, { p, n in
            guard let p, n > 0 else { return }
            let v6 = p.pointee >> 4 == 6
            fluxEnCours?.writePackets([Data(bytes: p, count: n)], withProtocols: [NSNumber(value: v6 ? AF_INET6 : AF_INET)])
        }, { c in
            guard let c else { return 0 }
            return Trousseau.garder(String(cString: c)) ? 1 : 0
        })
    }

    private func lire() {
        packetFlow.readPackets { [weak self] paquets, _ in
            autoreleasepool {
                for p in paquets {
                    p.withUnsafeBytes { o in
                        if let b = o.bindMemory(to: UInt8.self).baseAddress { scx_tunnel_entrer(b, o.count) }
                    }
                }
            }
            self?.lire()
        }
    }

    // Même processus relancé par l'app après un nouveau réglage : on relit le trousseau.
    override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        file.async { self.demarrer(); completionHandler?(Data("ok".utf8)) }
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        reseau.cancel()
        file.async {
            self.arrete = true
            scx_tunnel_arreter()
            completionHandler()
        }
    }
}

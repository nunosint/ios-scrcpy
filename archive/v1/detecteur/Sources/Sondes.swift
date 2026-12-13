// Ce que n'importe quelle app de l'iPhone peut constater, avec les API publiques (et deux privées
// faciles d'accès, comme le ferait une app anti-fraude). Relu toutes les secondes.
import AVFoundation
import Darwin
import Foundation
import GameController
import UIKit

enum Verdict { case visible, invisible, info }

struct Ligne: Identifiable {
    let id = UUID()
    let titre: String
    let valeur: String
    let verdict: Verdict
}

struct Evenement: Identifiable {
    let id = UUID()
    let heure: Date
    let texte: String
}

final class Sondes: ObservableObject {
    @Published var ecran: [Ligne] = []
    @Published var clavier: [Ligne] = []
    @Published var accessoires: [Ligne] = []
    @Published var systeme: [Ligne] = []
    @Published var reseau: [Ligne] = []
    @Published var journal: [Evenement] = []
    var toucher = MesureToucher()
    var touchesPhysiques: [String] = []
    var texteSaisi = ""

    private var capturesEcran = 0
    private var changementsCapture = 0
    private var minuteur: Timer?

    init() {
        let centre = NotificationCenter.default
        let suivre: [(Notification.Name, String)] = [
            (UIApplication.userDidTakeScreenshotNotification, "capture d'écran prise"),
            (UIScreen.capturedDidChangeNotification, "enregistrement / recopie de l'écran : changement"),
            (UIScreen.didConnectNotification, "écran externe branché"),
            (UIScreen.didDisconnectNotification, "écran externe débranché"),
            (.GCKeyboardDidConnect, "clavier physique connecté"),
            (.GCKeyboardDidDisconnect, "clavier physique déconnecté"),
            (.GCControllerDidConnect, "manette connectée"),
            (.GCMouseDidConnect, "souris connectée"),
            (AVAudioSession.routeChangeNotification, "sortie audio changée"),
            (UIAccessibility.voiceOverStatusDidChangeNotification, "VoiceOver changé"),
            (UIAccessibility.assistiveTouchStatusDidChangeNotification, "AssistiveTouch changé"),
            (UIAccessibility.switchControlStatusDidChangeNotification, "Contrôle de sélection changé"),
        ]
        for (nom, texte) in suivre {
            centre.addObserver(forName: nom, object: nil, queue: .main) { [weak self] n in
                guard let self else { return }
                if nom == UIApplication.userDidTakeScreenshotNotification { self.capturesEcran += 1 }
                if nom == UIScreen.capturedDidChangeNotification { self.changementsCapture += 1 }
                var detail = texte
                if nom == AVAudioSession.routeChangeNotification {
                    detail += " : " + Self.routeAudio()
                }
                self.noter(detail)
                self.relire()
            }
        }
        try? AVAudioSession.sharedInstance().setCategory(.ambient)
        try? AVAudioSession.sharedInstance().setActive(true)
        noter("Détecteur lancé")
        relire()
        minuteur = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.relire() }
    }

    func noter(_ texte: String) {
        journal.insert(Evenement(heure: Date(), texte: texte), at: 0)
        if journal.count > 200 { journal.removeLast() }
    }

    func relire() {
        ecran = lignesEcran()
        clavier = lignesClavier()
        accessoires = lignesAccessoires()
        systeme = lignesSysteme()
        reseau = lignesReseau()
        ecrireRapport()
    }

    /// Documents/rapport.json : tout ce qui est affiché, pour le relire depuis l'ordinateur
    /// (xcrun devicectl device copy from --domain-type appDataContainer …).
    private func ecrireRapport() {
        func section(_ l: [Ligne]) -> [[String: String]] {
            l.map { ["titre": $0.titre, "valeur": $0.valeur,
                     "verdict": $0.verdict == .visible ? "visible" : $0.verdict == .invisible ? "invisible" : "info"] }
        }
        let m = toucher
        let rapport: [String: Any] = [
            "heure": ISO8601DateFormatter().string(from: Date()),
            "ecran": section(ecran), "clavier": section(clavier), "accessoires": section(accessoires),
            "systeme": section(systeme), "reseau": section(reseau),
            "toucher": [
                "gestes": m.gestes, "echantillons": m.echantillons, "annules": m.annules, "type": m.type,
                "rayon_moyen": Double(m.rayonMoyen), "rayon_ecart": Double(m.rayonEcart), "tolerance": Double(m.tolerance),
                "force": Double(m.forces.last ?? 0), "force_max": Double(m.forceMax),
                "cadence_hz": m.cadence, "cadence_ecart_ms": m.cadenceEcart, "estimees": m.proprietesEstimees,
                "derniers": m.derniers,
            ] as [String: Any],
            "touches_physiques": touchesPhysiques,
            "texte_saisi": texteSaisi,
            "journal": journal.prefix(40).map { "\(ISO8601DateFormatter().string(from: $0.heure)) \($0.texte)" },
        ]
        guard let dossier = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first,
              let donnees = try? JSONSerialization.data(withJSONObject: rapport, options: [.prettyPrinted, .sortedKeys])
        else { return }
        try? donnees.write(to: dossier.appendingPathComponent("rapport.json"), options: .atomic)
    }

    // MARK: écran

    private func lignesEcran() -> [Ligne] {
        let ecranPrincipal = UIScreen.main
        var etatScene = "inconnu"
        var captureScene = false
        if #available(iOS 17.0, *),
           let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene {
            switch scene.traitCollection.sceneCaptureState {
            case .active: etatScene = "actif"; captureScene = true
            case .inactive: etatScene = "inactif"
            default: etatScene = "inconnu"
            }
        }
        let capture = ecranPrincipal.isCaptured
        return [
            Ligne(titre: "Écran enregistré ou recopié (isCaptured)", valeur: capture ? "OUI" : "non",
                  verdict: capture ? .visible : .invisible),
            Ligne(titre: "Capture de la scène (iOS 17+)", valeur: etatScene, verdict: captureScene ? .visible : .invisible),
            Ligne(titre: "Changements de capture vus", valeur: "\(changementsCapture)",
                  verdict: changementsCapture > 0 ? .visible : .invisible),
            Ligne(titre: "Captures d'écran signalées", valeur: "\(capturesEcran)",
                  verdict: capturesEcran > 0 ? .visible : .invisible),
            Ligne(titre: "Écrans connectés", valeur: "\(UIScreen.screens.count)",
                  verdict: UIScreen.screens.count > 1 ? .visible : .invisible),
            Ligne(titre: "Images/s max de l'écran", valeur: "\(ecranPrincipal.maximumFramesPerSecond)", verdict: .info),
            Ligne(titre: "Luminosité", valeur: String(format: "%.0f %%", ecranPrincipal.brightness * 100), verdict: .info),
        ]
    }

    // MARK: clavier

    private func lignesClavier() -> [Ligne] {
        let physique = GCKeyboard.coalesced != nil
        let fabricantClavier = GCKeyboard.coalesced?.vendorName ?? "—"
        let fabricantSouris = GCMouse.mice().compactMap { $0.vendorName }.joined(separator: ", ")
        let modes = UITextInputMode.activeInputModes.compactMap { $0.primaryLanguage }.joined(separator: ", ")
        return [
            Ligne(titre: "Clavier physique connecté (GameController)", valeur: physique ? "OUI" : "non",
                  verdict: physique ? .visible : .invisible),
            Ligne(titre: "Claviers actifs", valeur: modes.isEmpty ? "—" : modes, verdict: .info),
            Ligne(titre: "Nom du clavier physique", valeur: fabricantClavier, verdict: physique ? .visible : .info),
            Ligne(titre: "Nom de la souris", valeur: fabricantSouris.isEmpty ? "—" : fabricantSouris,
                  verdict: fabricantSouris.isEmpty ? .info : .visible),
        ]
    }

    // MARK: accessoires

    static func routeAudio() -> String {
        let route = AVAudioSession.sharedInstance().currentRoute
        let sorties = route.outputs.map { "\($0.portName) (\($0.portType.rawValue))" }
        let entrees = route.inputs.map { "\($0.portName) (\($0.portType.rawValue))" }
        return "sorties : \(sorties.joined(separator: ", ")) ; entrées : \(entrees.joined(separator: ", "))"
    }

    private func lignesAccessoires() -> [Ligne] {
        let route = AVAudioSession.sharedInstance().currentRoute
        let internes: Set<AVAudioSession.Port> = [.builtInSpeaker, .builtInReceiver, .builtInMic]
        let sorties = route.outputs.map { "\($0.portName) [\($0.portType.rawValue)]" }.joined(separator: ", ")
        let externe = route.outputs.contains { !internes.contains($0.portType) }
        return [
            Ligne(titre: "Sortie audio", valeur: sorties.isEmpty ? "—" : sorties, verdict: externe ? .visible : .invisible),
            Ligne(titre: "Manettes", valeur: "\(GCController.controllers().count)",
                  verdict: GCController.controllers().isEmpty ? .invisible : .visible),
            Ligne(titre: "Souris / trackpads", valeur: "\(GCMouse.mice().count)",
                  verdict: GCMouse.mice().isEmpty ? .invisible : .visible),
        ]
    }

    // MARK: système

    private func lignesSysteme() -> [Ligne] {
        var lignes: [Ligne] = []
        let debogueur = Self.debogueurAttache()
        lignes.append(Ligne(titre: "Débogueur attaché", valeur: debogueur ? "OUI" : "non", verdict: debogueur ? .visible : .invisible))
        let automation = Self.appelPrive("_AXSAutomationEnabled")
        lignes.append(Ligne(titre: "Automatisation d'accessibilité (XCTest/WDA)",
                            valeur: automation.map { $0 != 0 ? "OUI" : "non" } ?? "illisible",
                            verdict: automation.map { $0 != 0 ? .visible : .invisible } ?? .info))
        let accessibilite = Self.appelPrive("_AXSApplicationAccessibilityEnabled")
        lignes.append(Ligne(titre: "Accessibilité des apps activée",
                            valeur: accessibilite.map { $0 != 0 ? "OUI" : "non" } ?? "illisible",
                            verdict: accessibilite.map { $0 != 0 ? .visible : .invisible } ?? .info))
        let chemins = ["/Developer", "/System/Developer", "/Developer/usr/lib/libXCTestBundleInject.dylib",
                       "/System/Developer/usr/lib/libXCTestBundleInject.dylib"]
        let presents = chemins.filter { FileManager.default.fileExists(atPath: $0) }
        lignes.append(Ligne(titre: "Image développeur montée (fichiers visibles)",
                            valeur: presents.isEmpty ? "rien vu" : presents.joined(separator: ", "),
                            verdict: presents.isEmpty ? .invisible : .visible))
        let env = ProcessInfo.processInfo.environment
        let suspects = env.keys.filter { $0.hasPrefix("DYLD") || $0.contains("XC") || $0.contains("TEST") }.sorted()
        lignes.append(Ligne(titre: "Variables d'environnement suspectes",
                            valeur: suspects.isEmpty ? "aucune" : suspects.joined(separator: ", "),
                            verdict: suspects.isEmpty ? .invisible : .visible))
        let ax: [(String, Bool)] = [
            ("VoiceOver", UIAccessibility.isVoiceOverRunning),
            ("Contrôle de sélection", UIAccessibility.isSwitchControlRunning),
            ("AssistiveTouch", UIAccessibility.isAssistiveTouchRunning),
            ("Accès guidé", UIAccessibility.isGuidedAccessEnabled),
        ]
        for (nom, actif) in ax {
            lignes.append(Ligne(titre: nom, valeur: actif ? "OUI" : "non", verdict: actif ? .visible : .invisible))
        }
        var nom = utsname()
        uname(&nom)
        let modele = withUnsafeBytes(of: &nom.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        lignes.append(Ligne(titre: "Modèle / iOS", valeur: "\(modele) · iOS \(UIDevice.current.systemVersion)", verdict: .info))
        let uptime = Int(ProcessInfo.processInfo.systemUptime)
        lignes.append(Ligne(titre: "Allumé depuis", valeur: "\(uptime / 3600) h \(uptime % 3600 / 60) min", verdict: .info))
        let thermique = ["normal", "chaud", "très chaud", "critique"][ProcessInfo.processInfo.thermalState.rawValue]
        lignes.append(Ligne(titre: "Température", valeur: thermique,
                            verdict: ProcessInfo.processInfo.thermalState.rawValue >= 2 ? .visible : .info))
        return lignes
    }

    static func debogueurAttache() -> Bool {
        var info = kinfo_proc()
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        var taille = MemoryLayout<kinfo_proc>.stride
        guard sysctl(&mib, 4, &info, &taille, nil, 0) == 0 else { return false }
        return info.kp_proc.p_flag & P_TRACED != 0
    }

    /// Une fonction C sans argument de libAccessibility, comme une app anti-fraude pourrait l'appeler.
    static func appelPrive(_ nom: String) -> Int32? {
        guard let poignee = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbole = dlsym(poignee, nom) else { return nil }
        typealias Fonction = @convention(c) () -> Int32
        return unsafeBitCast(symbole, to: Fonction.self)()
    }

    // MARK: réseau

    private func lignesReseau() -> [Ligne] {
        var interfaces: [String: [String]] = [:]
        var tete: UnsafeMutablePointer<ifaddrs>?
        if getifaddrs(&tete) == 0 {
            var p = tete
            while let i = p {
                let nom = String(cString: i.pointee.ifa_name)
                let actif = (Int32(i.pointee.ifa_flags) & IFF_UP) != 0
                if actif, let adresse = i.pointee.ifa_addr {
                    var hote = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                    let famille = adresse.pointee.sa_family
                    if famille == UInt8(AF_INET) || famille == UInt8(AF_INET6) {
                        getnameinfo(adresse, socklen_t(adresse.pointee.sa_len), &hote, socklen_t(hote.count), nil, 0, NI_NUMERICHOST)
                        interfaces[nom, default: []].append(String(cString: hote))
                    }
                }
                p = i.pointee.ifa_next
            }
            freeifaddrs(tete)
        }
        // Suspects : le câble USB vers un ordinateur (anpi, en2+) et un tunnel en adresse locale fd…
        // (CoreDevice, Xcode). utun0-3 sans adresse et ipsec (appels VoLTE) existent sur tout iPhone.
        return interfaces.keys.sorted().map { nom in
            let adresses = interfaces[nom]!.filter { !$0.hasPrefix("fe80") }
            let suspect = nom.hasPrefix("anpi") || (nom.hasPrefix("en") && nom != "en0" && nom != "en1")
                || (nom.hasPrefix("utun") && adresses.contains { $0.hasPrefix("fd") })
            return Ligne(titre: nom, valeur: adresses.isEmpty ? "lien local seulement" : adresses.joined(separator: ", "),
                         verdict: suspect ? .visible : .info)
        }
    }
}

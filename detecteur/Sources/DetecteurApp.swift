// Détecteur : montre en direct ce qu'une app de l'iPhone peut voir quand on le pilote à distance
// (recopie d'écran, doigt et clavier simulés, outils de développement, réseau).
import SwiftUI

@main
struct DetecteurApp: App {
    @StateObject private var sondes = Sondes()

    var body: some Scene {
        WindowGroup { Accueil().environmentObject(sondes) }
    }
}

struct Accueil: View {
    @EnvironmentObject var sondes: Sondes
    @State private var mesure = MesureToucher()
    @State private var remise = 0
    @State private var touches: [String] = []

    var body: some View {
        NavigationStack {
          VStack(spacing: 6) {
            // Zone de toucher et champ de saisie fixes en haut : jamais cachés par le clavier ni par le défilement.
            ZoneToucher(mesure: $mesure, remise: $remise)
                .frame(height: 170)
                .padding(.horizontal, 12)
            ZoneClavier(surTouche: { t in
                touches.insert(t, at: 0)
                if touches.count > 6 { touches.removeLast() }
            }, surTexte: { sondes.texteSaisi = $0 })
            .frame(height: 36)
            .padding(.horizontal, 12)
            List {
                Section("Clavier") {
                    lignes(sondes.clavier)
                    ForEach(touches, id: \.self) { Text($0).font(.caption).foregroundStyle(.red) }
                }
                Section {
                    resumeToucher
                    Button("Remettre à zéro") { remise += 1 }
                } header: {
                    Text("Touchers — touche et glisse dans la zone")
                } footer: {
                    Text("Un vrai doigt : rayon qui varie, 60 à 240 échantillons/s irréguliers. "
                         + "Un doigt simulé : rayon souvent fixe, cadence régulière.")
                }
                Section("Écran") { lignes(sondes.ecran) }
                Section("Système") { lignes(sondes.systeme) }
                Section("Accessoires") { lignes(sondes.accessoires) }
                Section {
                    lignes(sondes.reseau)
                } header: {
                    Text("Réseau (interfaces)")
                } footer: {
                    Text("En rouge : tunnel (utun), VPN (ipsec) ou câble USB vers un ordinateur (anpi, en2…).")
                }
                Section("Journal") {
                    ForEach(sondes.journal) { e in
                        HStack(alignment: .top) {
                            Text(e.heure, format: .dateTime.hour().minute().second()).font(.caption.monospacedDigit())
                                .foregroundStyle(.secondary)
                            Text(e.texte).font(.caption)
                        }
                    }
                }
            }
          }
            .navigationTitle("Détecteur")
            .navigationBarTitleDisplayMode(.inline)
            .onChange(of: mesure.echantillons) { _ in sondes.toucher = mesure }
            .onChange(of: mesure.gestes) { _ in sondes.toucher = mesure }
            .onChange(of: touches) { t in sondes.touchesPhysiques = t }
        }
    }

    private var resumeToucher: some View {
        let m = mesure
        let rayonFixe = (m.rayons.count > 5 && m.rayonEcart < 0.01) || m.rayonMoyen > 100
        return Group {
            ligne(Ligne(titre: "Gestes / échantillons / annulés", valeur: "\(m.gestes) / \(m.echantillons) / \(m.annules)",
                        verdict: m.annules > 0 ? .visible : .info))
            ligne(Ligne(titre: "Type", valeur: m.type, verdict: m.type.hasPrefix("direct") || m.type == "—" ? .info : .visible))
            ligne(Ligne(titre: "Rayon du doigt", valeur: String(format: "%.1f pt ± %.2f (tolérance %.1f)", m.rayonMoyen, m.rayonEcart, m.tolerance),
                        verdict: rayonFixe ? .visible : .info))
            ligne(Ligne(titre: "Dernier échantillon", valeur: m.dernier, verdict: .info))
            ligne(Ligne(titre: "Force", valeur: String(format: "%.2f (max possible %.2f)", m.forces.last ?? 0, m.forceMax), verdict: .info))
            ligne(Ligne(titre: "Cadence des échantillons", valeur: String(format: "%.0f Hz (écart %.2f ms)", m.cadence, m.cadenceEcart),
                        verdict: .info))
            ligne(Ligne(titre: "Propriétés estimées", valeur: m.proprietesEstimees ? "oui" : "non", verdict: .info))
        }
    }

    @ViewBuilder private func lignes(_ liste: [Ligne]) -> some View {
        ForEach(liste) { ligne($0) }
    }

    private func ligne(_ l: Ligne) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Image(systemName: l.verdict == .visible ? "eye.fill" : l.verdict == .invisible ? "eye.slash" : "info.circle")
                .foregroundStyle(l.verdict == .visible ? .red : l.verdict == .invisible ? .green : .secondary)
                .frame(width: 22)
            Text(l.titre).font(.subheadline)
            Spacer(minLength: 8)
            Text(l.valeur).font(.subheadline.monospacedDigit()).foregroundStyle(.secondary).multilineTextAlignment(.trailing)
        }
    }
}

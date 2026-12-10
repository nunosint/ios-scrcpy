// La zone de test : chaque toucher y est mesuré comme une app peut le faire (type, rayon, force,
// cadence des échantillons). Un vrai doigt a un rayon qui varie et des échantillons à 60-240 Hz ;
// un doigt simulé a souvent un rayon fixe et une cadence régulière à part.
import SwiftUI
import UIKit

struct MesureToucher {
    var gestes = 0
    var echantillons = 0
    var type = "—"
    var rayons: [CGFloat] = []
    var tolerance: CGFloat = 0
    var forces: [CGFloat] = []
    var forceMax: CGFloat = 0
    var intervalles: [Double] = []   // secondes entre deux échantillons successifs
    var proprietesEstimees = false
    var dernier = "—"               // le dernier échantillon : rayon, tolérance, force, altitude
    var annules = 0                  // touchers annulés par iOS (pris pour une paume, un geste système…)
    var derniers: [String] = []      // les derniers échantillons bruts : phase, rayon, force, écart de temps

    var rayonMoyen: CGFloat { rayons.isEmpty ? 0 : rayons.reduce(0, +) / CGFloat(rayons.count) }
    var rayonEcart: CGFloat {
        guard rayons.count > 1 else { return 0 }
        let m = rayonMoyen
        return sqrt(rayons.map { ($0 - m) * ($0 - m) }.reduce(0, +) / CGFloat(rayons.count))
    }
    var cadence: Double {
        let utiles = intervalles.filter { $0 > 0.0005 && $0 < 0.1 }
        guard !utiles.isEmpty else { return 0 }
        return 1 / (utiles.reduce(0, +) / Double(utiles.count))
    }
    var cadenceEcart: Double {
        let utiles = intervalles.filter { $0 > 0.0005 && $0 < 0.1 }
        guard utiles.count > 1 else { return 0 }
        let m = utiles.reduce(0, +) / Double(utiles.count)
        return sqrt(utiles.map { ($0 - m) * ($0 - m) }.reduce(0, +) / Double(utiles.count)) * 1000
    }
}

final class VueToucher: UIView {
    var surMesure: ((MesureToucher) -> Void)?
    private var mesure = MesureToucher()
    private var dernier: TimeInterval = 0
    private var traces: [CGPoint] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
        backgroundColor = UIColor.secondarySystemBackground
        layer.cornerRadius = 12
    }
    required init?(coder: NSCoder) { fatalError() }

    func remettreAZero() {
        mesure = MesureToucher()
        traces = []
        setNeedsDisplay()
        surMesure?(mesure)
    }

    private func noter(_ touches: Set<UITouch>, _ event: UIEvent?, debut: Bool) {
        for t in touches {
            if debut { mesure.gestes += 1; dernier = 0 }
            let echantillons = event?.coalescedTouches(for: t) ?? [t]
            for e in echantillons {
                mesure.echantillons += 1
                mesure.type = ["direct (doigt)", "indirect", "stylet", "pointeur indirect"][min(3, e.type.rawValue)]
                mesure.rayons.append(e.majorRadius)
                mesure.tolerance = e.majorRadiusTolerance
                mesure.forces.append(e.force)
                mesure.forceMax = e.maximumPossibleForce
                if !e.estimatedProperties.isEmpty { mesure.proprietesEstimees = true }
                let ecart = dernier > 0 ? (e.timestamp - dernier) * 1000 : 0
                mesure.derniers.append(String(format: "%@ r=%.2f±%.2f f=%.2f dt=%.1fms", ["début", "bouge", "fixe", "fin", "annulé"][min(4, t.phase.rawValue)],
                                              e.majorRadius, e.majorRadiusTolerance, e.force, ecart))
                if mesure.derniers.count > 30 { mesure.derniers.removeFirst() }
                if dernier > 0 { mesure.intervalles.append(e.timestamp - dernier) }
                dernier = e.timestamp
                traces.append(e.location(in: self))
                mesure.dernier = String(format: "r %.2f · tol %.2f · f %.3f · alt %.2f · az %.2f", e.majorRadius,
                                        e.majorRadiusTolerance, e.force, e.altitudeAngle, e.azimuthAngle(in: self))
            }
        }
        if mesure.rayons.count > 400 { mesure.rayons.removeFirst(mesure.rayons.count - 400) }
        if mesure.intervalles.count > 400 { mesure.intervalles.removeFirst(mesure.intervalles.count - 400) }
        if traces.count > 600 { traces.removeFirst(traces.count - 600) }
        setNeedsDisplay()
        surMesure?(mesure)
    }

    override func touchesBegan(_ t: Set<UITouch>, with e: UIEvent?) { noter(t, e, debut: true) }
    override func touchesMoved(_ t: Set<UITouch>, with e: UIEvent?) { noter(t, e, debut: false) }
    override func touchesEnded(_ t: Set<UITouch>, with e: UIEvent?) { noter(t, e, debut: false) }
    override func touchesCancelled(_ t: Set<UITouch>, with e: UIEvent?) {
        mesure.annules += 1
        noter(t, e, debut: false)
    }

    override func draw(_ rect: CGRect) {
        UIColor.systemBlue.setFill()
        for p in traces { UIBezierPath(ovalIn: CGRect(x: p.x - 2, y: p.y - 2, width: 4, height: 4)).fill() }
    }
}

struct ZoneToucher: UIViewRepresentable {
    @Binding var mesure: MesureToucher
    @Binding var remise: Int

    func makeUIView(context: Context) -> VueToucher {
        let v = VueToucher()
        v.surMesure = { m in DispatchQueue.main.async { mesure = m } }
        return v
    }

    func updateUIView(_ v: VueToucher, context: Context) {
        if context.coordinator.remise != remise {
            context.coordinator.remise = remise
            v.remettreAZero()
        }
    }

    func makeCoordinator() -> Coordinateur { Coordinateur() }
    final class Coordinateur { var remise = 0 }
}

/// Un champ qui note les touches physiques (UIPress) : un clavier HID en envoie, le clavier à l'écran non.
final class ChampTouches: UITextField {
    var surTouche: ((String) -> Void)?

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        for p in presses {
            if let cle = p.key {
                surTouche?("touche physique : « \(cle.charactersIgnoringModifiers) » (code \(cle.keyCode.rawValue))")
            }
        }
        super.pressesBegan(presses, with: event)
    }
}

struct ZoneClavier: UIViewRepresentable {
    var surTouche: (String) -> Void
    var surTexte: (String) -> Void = { _ in }

    func makeCoordinator() -> Coordinateur { Coordinateur(surTexte: surTexte) }
    final class Coordinateur: NSObject {
        let surTexte: (String) -> Void
        init(surTexte: @escaping (String) -> Void) { self.surTexte = surTexte }
        @objc func change(_ champ: UITextField) { surTexte(champ.text ?? "") }
    }

    func makeUIView(context: Context) -> ChampTouches {
        let champ = ChampTouches()
        champ.placeholder = "Tape ici (clavier de l'iPhone ou à distance)"
        champ.borderStyle = .roundedRect
        champ.autocorrectionType = .no
        champ.surTouche = { t in DispatchQueue.main.async { surTouche(t) } }
        champ.addTarget(context.coordinator, action: #selector(Coordinateur.change(_:)), for: .editingChanged)
        // Actif dès l'ouverture : une saisie à distance arrive ici sans toucher l'écran.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { champ.becomeFirstResponder() }
        return champ
    }

    func updateUIView(_ v: ChampTouches, context: Context) {}
}

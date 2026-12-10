// Capture QuickTime de l'écran d'un iPhone branché (macOS) : la recopie USB que QuickTime utilise,
// réencodée en H.264 par la puce du Mac et envoyée à ios_scrcpy par une connexion locale.
//
// Lancé par ios_scrcpy avec « open » (c'est l'app qui demande l'accès Caméra à macOS) :
//   IosScrcpyCapture.app --args --port P [--udid U] [--taille PX | --echelle %] [--ips N] [--debit MBITS] [--son]
//
// Sur la connexion : une ligne JSON ({"ok": true, "pid": …} ou {"erreur": …}), puis des messages
// [longueur 4 octets = 1 + n][type 1 octet][n octets] : type 16 = réglages du décodeur (JSON),
// 0 = image clef, 1 = image delta (H.264 Annex B), 17 = réglages du son (JSON), 3 = son (AAC brut).
// Un octet « K » reçu = image clef demandée.
import AVFoundation
import AudioToolbox
import CoreMediaIO
import Foundation
import VideoToolbox

// --------------------------------------------------------------------------- options

var port = 0, udid = "", taille = 0, echelle = 100, ips = 60, debitMbits = 20.0, son = false
var arguments = CommandLine.arguments.dropFirst().makeIterator()
while let a = arguments.next() {
    switch a {
    case "--port": port = Int(arguments.next() ?? "") ?? 0
    case "--udid": udid = arguments.next() ?? ""
    case "--taille": taille = Int(arguments.next() ?? "") ?? 0
    case "--echelle": echelle = min(100, max(10, Int(arguments.next() ?? "") ?? 100))
    case "--ips": ips = max(1, Int(arguments.next() ?? "") ?? 60)
    case "--debit": debitMbits = Double(arguments.next() ?? "") ?? 20
    case "--son": son = true
    default: break
    }
}

// --------------------------------------------------------------------------- connexion

let prise = socket(AF_INET, SOCK_STREAM, 0)
var adresse = sockaddr_in()
adresse.sin_family = sa_family_t(AF_INET)
adresse.sin_port = in_port_t(UInt16(port).bigEndian)
adresse.sin_addr.s_addr = inet_addr("127.0.0.1")
let connecte = withUnsafePointer(to: &adresse) {
    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(prise, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
}
if port == 0 || connecte != 0 { exit(1) }
var unSeul: Int32 = 1
setsockopt(prise, IPPROTO_TCP, TCP_NODELAY, &unSeul, socklen_t(MemoryLayout<Int32>.size))
setsockopt(prise, SOL_SOCKET, SO_NOSIGPIPE, &unSeul, socklen_t(MemoryLayout<Int32>.size))

let fileEnvoi = DispatchQueue(label: "envoi")

func ecrire(_ donnees: Data) {
    donnees.withUnsafeBytes { (p: UnsafeRawBufferPointer) in
        var fait = 0
        while fait < p.count {
            let n = send(prise, p.baseAddress! + fait, p.count - fait, 0)
            if n <= 0 { exit(0) }  // ios_scrcpy est parti : on s'arrête
            fait += n
        }
    }
}

func ligne(_ objet: [String: Any]) {
    var d = try! JSONSerialization.data(withJSONObject: objet)
    d.append(0x0A)
    ecrire(d)
}

func message(_ type: UInt8, _ corps: Data) {
    var tete = Data(count: 5)
    let n = UInt32(corps.count + 1).bigEndian
    withUnsafeBytes(of: n) { tete.replaceSubrange(0..<4, with: $0) }
    tete[4] = type
    fileEnvoi.async { ecrire(tete + corps) }
}

func echouer(_ texte: String) -> Never {
    fileEnvoi.sync { ligne(["erreur": texte]) }
    exit(2)
}

// Demandes d'ios_scrcpy : « K » = image clef ; fin de connexion = arrêt.
var clefDemandee = true
Thread {
    var octet: UInt8 = 0
    while recv(prise, &octet, 1, 0) == 1 {
        if octet == UInt8(ascii: "K") { clefDemandee = true }
    }
    exit(0)
}.start()

// --------------------------------------------------------------------------- l'écran de l'iPhone

// Sans ce réglage, macOS ne montre pas les écrans d'iPhone comme sources vidéo.
var propriete = CMIOObjectPropertyAddress(
    mSelector: CMIOObjectPropertySelector(kCMIOHardwarePropertyAllowScreenCaptureDevices),
    mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
    mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain))
var oui: UInt32 = 1
CMIOObjectSetPropertyData(CMIOObjectID(kCMIOObjectSystemObject), &propriete, 0, nil, UInt32(MemoryLayout<UInt32>.size), &oui)

if AVCaptureDevice.authorizationStatus(for: .video) != .authorized {
    let attente = DispatchSemaphore(value: 0)
    var accorde = false
    AVCaptureDevice.requestAccess(for: .video) { accorde = $0; attente.signal() }
    while attente.wait(timeout: .now()) == .timedOut { RunLoop.current.run(until: Date().addingTimeInterval(0.1)) }
    if !accorde {
        echouer("accès Caméra refusé : Réglages Système › Confidentialité et sécurité › Caméra › IosScrcpyCapture")
    }
}

let cible = udid.replacingOccurrences(of: "-", with: "").uppercased()
func trouver() -> AVCaptureDevice? {
    let liste = AVCaptureDevice.DiscoverySession(deviceTypes: [.external], mediaType: .muxed, position: .unspecified).devices
    if cible.isEmpty { return liste.count == 1 ? liste[0] : nil }
    return liste.first { $0.uniqueID.replacingOccurrences(of: "-", with: "").uppercased().contains(cible) } ?? (liste.count == 1 ? liste[0] : nil)
}
var appareil: AVCaptureDevice?
let limite = Date().addingTimeInterval(20)  // le premier branchement change la configuration USB de l'iPhone
while appareil == nil && Date() < limite {
    appareil = trouver()
    if appareil == nil { RunLoop.current.run(until: Date().addingTimeInterval(0.25)) }
}
guard let appareil else { echouer("écran de l'iPhone introuvable (iPhone branché en USB et déverrouillé ?)") }

fileEnvoi.sync { ligne(["ok": true, "pid": Int(getpid()), "nom": appareil.localizedName]) }

// --------------------------------------------------------------------------- encodage H.264

/// Les octets d'un CMBlockBuffer, même quand il est fait de plusieurs morceaux (le pointeur direct ne couvre
/// alors que le premier).
func octetsDuBloc(_ bloc: CMBlockBuffer) -> Data? {
    var total = 0, disponible = 0
    var pointeur: UnsafeMutablePointer<Int8>?
    guard CMBlockBufferGetDataPointer(bloc, atOffset: 0, lengthAtOffsetOut: &disponible, totalLengthOut: &total,
                                      dataPointerOut: &pointeur) == noErr, total > 0 else { return nil }
    if disponible == total, let pointeur {
        return Data(bytes: pointeur, count: total)
    }
    var copie = Data(count: total)
    let statut = copie.withUnsafeMutableBytes { (p: UnsafeMutableRawBufferPointer) -> OSStatus in
        CMBlockBufferCopyDataBytes(bloc, atOffset: 0, dataLength: total, destination: p.baseAddress!)
    }
    return statut == noErr ? copie : nil
}

final class Encodeur: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    var session: VTCompressionSession?
    var transfert: VTPixelTransferSession?
    var largeur = 0, hauteur = 0
    var dernier = CMTime.invalid
    let intervalle = CMTime(value: 1, timescale: CMTimeScale(ips))
    var configEnvoyee = false

    func preparer(_ l: Int, _ h: Int) {
        var cl = l, ch = h
        var r = Double(echelle) / 100
        if taille > 0 { r = min(1, Double(taille) / Double(max(l, h))) }
        if r < 1 { cl = Int(Double(l) * r); ch = Int(Double(h) * r) }
        largeur = cl & ~1; hauteur = ch & ~1
        let specification = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary
        var s: VTCompressionSession?
        VTCompressionSessionCreate(allocator: nil, width: Int32(largeur), height: Int32(hauteur), codecType: kCMVideoCodecType_H264,
                                   encoderSpecification: specification, imageBufferAttributes: nil, compressedDataAllocator: nil,
                                   outputCallback: nil, refcon: nil, compressionSessionOut: &s)
        guard let s else { echouer("encodeur H.264 indisponible") }
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_High_AutoLevel)
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: Int(debitMbits * 1_000_000)))
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: ips))
        VTSessionSetProperty(s, key: kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, value: NSNumber(value: 4))
        VTCompressionSessionPrepareToEncodeFrames(s)
        session = s
        if largeur != l || hauteur != h {
            VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &transfert)
        }
    }

    func captureOutput(_ sortie: AVCaptureOutput, didOutput image: CMSampleBuffer, from c: AVCaptureConnection) {
        guard let pixels = CMSampleBufferGetImageBuffer(image) else { return }
        let t = CMSampleBufferGetPresentationTimeStamp(image)
        if dernier.isValid && CMTimeSubtract(t, dernier) < CMTimeMultiplyByRatio(intervalle, multiplier: 9, divisor: 10) { return }
        dernier = t
        if session == nil { preparer(CVPixelBufferGetWidth(pixels), CVPixelBufferGetHeight(pixels)) }
        guard let session else { return }
        var source = pixels
        if let transfert, let reserve = VTCompressionSessionGetPixelBufferPool(session) {
            var reduite: CVPixelBuffer?
            CVPixelBufferPoolCreatePixelBuffer(nil, reserve, &reduite)
            if let reduite, VTPixelTransferSessionTransferImage(transfert, from: pixels, to: reduite) == noErr { source = reduite }
        }
        var options: CFDictionary?
        if clefDemandee {
            clefDemandee = false
            options = [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary
        }
        VTCompressionSessionEncodeFrame(session, imageBuffer: source, presentationTimeStamp: t, duration: .invalid,
                                        frameProperties: options, infoFlagsOut: nil) { statut, _, code in
            guard statut == noErr, let code else { return }
            self.envoyer(code)
        }
    }

    func envoyer(_ code: CMSampleBuffer) {
        let pieces = CMSampleBufferGetSampleAttachmentsArray(code, createIfNecessary: false) as? [[CFString: Any]]
        let clef = !(pieces?.first?[kCMSampleAttachmentKey_NotSync] as? Bool ?? false)
        let debut: [UInt8] = [0, 0, 0, 1]
        var annexB = Data()
        if clef, let format = CMSampleBufferGetFormatDescription(code) {
            var nombre = 0
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: 0, parameterSetPointerOut: nil,
                                                               parameterSetSizeOut: nil, parameterSetCountOut: &nombre, nalUnitHeaderLengthOut: nil)
            for i in 0..<nombre {
                var p: UnsafePointer<UInt8>?
                var n = 0
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: i, parameterSetPointerOut: &p,
                                                                   parameterSetSizeOut: &n, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
                if let p {
                    if i == 0 && !configEnvoyee {
                        let codec = String(format: "avc1.%02x%02x%02x", p[1], p[2], p[3])
                        let json = try! JSONSerialization.data(withJSONObject: ["codec": codec, "largeur": largeur, "hauteur": hauteur])
                        message(16, json)
                        configEnvoyee = true
                    }
                    annexB.append(contentsOf: debut)
                    annexB.append(p, count: n)
                }
            }
        }
        guard configEnvoyee, let bloc = CMSampleBufferGetDataBuffer(code) else { return }
        guard let donnees = octetsDuBloc(bloc) else { return }
        let longueur = donnees.count
        let octets = [UInt8](donnees)
        var i = 0
        while i + 4 <= longueur {  // AVCC (longueurs sur 4 octets) -> Annex B (codes de début)
            let n = Int(octets[i]) << 24 | Int(octets[i + 1]) << 16 | Int(octets[i + 2]) << 8 | Int(octets[i + 3])
            i += 4
            if n <= 0 || i + n > longueur { break }
            annexB.append(contentsOf: debut)
            annexB.append(contentsOf: octets[i..<(i + n)])
            i += n
        }
        message(clef ? 0 : 1, annexB)
    }
}

/// Le son de l'iPhone, encodé en AAC et envoyé en messages de type 3.
final class Son: NSObject, AVCaptureAudioDataOutputSampleBufferDelegate {
    var convertisseur: AudioConverterRef?
    var entree = AudioStreamBasicDescription()
    var reste = Data()
    var configEnvoyee = false
    let paquet = 1024  // échantillons par trame AAC

    func captureOutput(_ o: AVCaptureOutput, didOutput tampon: CMSampleBuffer, from c: AVCaptureConnection) {
        guard let format = CMSampleBufferGetFormatDescription(tampon),
              let description = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee else { return }
        if convertisseur == nil {
            entree = description
            var sortie = AudioStreamBasicDescription(mSampleRate: description.mSampleRate, mFormatID: kAudioFormatMPEG4AAC,
                                                     mFormatFlags: 0, mBytesPerPacket: 0, mFramesPerPacket: UInt32(paquet),
                                                     mBytesPerFrame: 0, mChannelsPerFrame: description.mChannelsPerFrame,
                                                     mBitsPerChannel: 0, mReserved: 0)
            var entreeCopie = entree
            if AudioConverterNew(&entreeCopie, &sortie, &convertisseur) != noErr { return }
            let json = try! JSONSerialization.data(withJSONObject: [
                "codec": "mp4a.40.2", "frequence": description.mSampleRate, "canaux": description.mChannelsPerFrame])
            message(17, json)
            configEnvoyee = true
        }
        // Les échantillons bruts, mis bout à bout puis découpés en trames de 1024.
        guard let bloc = CMSampleBufferGetDataBuffer(tampon), let donnees = octetsDuBloc(bloc) else { return }
        reste.append(donnees)
        let octetsParTrame = Int(entree.mBytesPerFrame == 0 ? 4 : entree.mBytesPerFrame)
        let taillePaquet = paquet * octetsParTrame
        while reste.count >= taillePaquet {
            let morceau = reste.prefix(taillePaquet)
            reste.removeFirst(taillePaquet)
            encoder(Data(morceau), octetsParTrame: octetsParTrame)
        }
    }

    private func encoder(_ brut: Data, octetsParTrame: Int) {
        guard let convertisseur else { return }
        var source = brut
        let restant = UInt32(brut.count / octetsParTrame)
        var sortie = Data(count: 4096)
        var tampons = AudioBufferList(mNumberBuffers: 1, mBuffers: AudioBuffer(
            mNumberChannels: entree.mChannelsPerFrame, mDataByteSize: 4096, mData: nil))
        let statut = sortie.withUnsafeMutableBytes { (octets: UnsafeMutableRawBufferPointer) -> OSStatus in
            tampons.mBuffers.mData = octets.baseAddress
            var trames = UInt32(1)
            return source.withUnsafeMutableBytes { (entreeOctets: UnsafeMutableRawBufferPointer) -> OSStatus in
                var contexte = (entreeOctets.baseAddress!, UInt32(brut.count), restant, entree.mChannelsPerFrame, false)
                return withUnsafeMutablePointer(to: &contexte) { ctx in
                    AudioConverterFillComplexBuffer(convertisseur, { _, nombre, listes, _, pointeurContexte in
                        let c = pointeurContexte!.assumingMemoryBound(to: (UnsafeRawPointer, UInt32, UInt32, UInt32, Bool).self)
                        if c.pointee.4 { nombre.pointee = 0; return noErr }
                        c.pointee.4 = true
                        nombre.pointee = c.pointee.2
                        listes.pointee.mBuffers.mNumberChannels = c.pointee.3
                        listes.pointee.mBuffers.mDataByteSize = c.pointee.1
                        listes.pointee.mBuffers.mData = UnsafeMutableRawPointer(mutating: c.pointee.0)
                        return noErr
                    }, ctx, &trames, &tampons, nil)
                }
            }
        }
        _ = restant
        if statut == noErr && tampons.mBuffers.mDataByteSize > 0 {
            message(3, sortie.prefix(Int(tampons.mBuffers.mDataByteSize)))
        }
    }
}

let capture = AVCaptureSession()
do {
    capture.addInput(try AVCaptureDeviceInput(device: appareil))
} catch {
    echouer("écran de l'iPhone inaccessible : \(error.localizedDescription)")
}
let sortie = AVCaptureVideoDataOutput()
sortie.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
sortie.alwaysDiscardsLateVideoFrames = true
let encodeur = Encodeur()
sortie.setSampleBufferDelegate(encodeur, queue: DispatchQueue(label: "images", qos: .userInteractive))
capture.addOutput(sortie)
let sonSortie = AVCaptureAudioDataOutput()
let encodeurSon = Son()
if son {
    sonSortie.setSampleBufferDelegate(encodeurSon, queue: DispatchQueue(label: "son"))
    if capture.canAddOutput(sonSortie) { capture.addOutput(sonSortie) }
}
capture.startRunning()
RunLoop.main.run()

//! L'offre de négociation (`negotiatorOffer`) que `startmediastream` exige : une plist binaire qui porte un
//! « media blob » protobuf compressé par zlib (niveau 9, sinon l'iPhone répond « Invalid Parameter »).
//!
//! Même contenu que pymobiledevice3 (`media_stream_offer.py`, celui de la session Python) : les deux blobs
//! reproduisent octet pour octet les relevés d'Xcode (essai plus bas), avec ses deux corrections pour la vidéo :
//! LTRP coupé (moins de déchirures quand un paquet se perd) et pas de `VRAE:0` (l'encodeur jetait des images
//! sous le mouvement au lieu de baisser la définition).

use anyhow::Result;
use std::io::Write;

/// le nom de décodeur que l'iPhone attend
const DECODEUR: &str = "Viceroy 1.7.0";
const MODE_VIDEO: i64 = 5;
const MODE_SON: i64 = 6;
const ID_CAPACITE: u64 = 50115;
/// horodatages des relevés d'Xcode (l'iPhone ne les vérifie pas)
const HORODATAGE_VIDEO: u64 = 17137042128614416384;
const HORODATAGE_SON: u64 = 17137179377605574656;
const FONCTIONS: &str = "FLS;SW:1;";

/// paliers de débit (genre, valeur, plafond) dans l'ordre des relevés d'Xcode
const PALIERS_VIDEO: &[(u64, u64, Option<u64>)] = &[
    (4074, 0, Some(16384)),
    (0, 75_000_000, Some(524288)),
    (0, 40_000_000, Some(12288)),
    (16, 4100, None),
    (0, 20_000_000, Some(98304)),
    (4, 6500, None),
    (0, 6_000_000, Some(131072)),
    (0, 100_000_000, Some(1048576)),
    (0, 60_000_000, Some(262144)),
    (1, 299, None),
];
const PALIERS_SON: &[(u64, u64, Option<u64>)] = &[
    (4074, 0, Some(16384)),
    (1, 299, None),
    (0, 60_000_000, Some(262144)),
    (4, 6500, None),
    (0, 20_000_000, Some(98304)),
    (0, 100_000_000, Some(1048576)),
    (0, 40_000_000, Some(12288)),
    (0, 6_000_000, Some(131072)),
    (16, 4100, None),
    (0, 75_000_000, Some(524288)),
];

fn varint(o: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            o.push(b);
            return;
        }
        o.push(b | 0x80);
    }
}

/// un varint étiré sur `largeur` octets (octets de continuation vides), comme le champ de session d'Apple
fn varint_large(o: &mut Vec<u8>, v: u64, largeur: usize) {
    let v = v & ((1u64 << (7 * largeur)) - 1);
    let mut b = Vec::new();
    varint(&mut b, v);
    while b.len() < largeur {
        *b.last_mut().unwrap() |= 0x80;
        b.push(0);
    }
    o.extend_from_slice(&b);
}

fn etiquette(o: &mut Vec<u8>, champ: u64, genre: u64) {
    varint(o, (champ << 3) | genre);
}

fn entier(o: &mut Vec<u8>, champ: u64, v: u64) {
    etiquette(o, champ, 0);
    varint(o, v);
}

fn octets(o: &mut Vec<u8>, champ: u64, v: &[u8]) {
    etiquette(o, champ, 2);
    varint(o, v.len() as u64);
    o.extend_from_slice(v);
}

fn banque(type_rtp: u64, fonctions: &str, f4: u64, paires: usize) -> Vec<u8> {
    let mut b = Vec::new();
    entier(&mut b, 1, type_rtp);
    for i in 0..paires {
        let mut r = Vec::new();
        entier(&mut r, 1, 1);
        entier(&mut r, 2, 1 + (i % 2) as u64);
        entier(&mut r, 3, ID_CAPACITE);
        entier(&mut r, 4, 0);
        octets(&mut b, 2, &r);
    }
    octets(&mut b, 3, fonctions.as_bytes());
    entier(&mut b, 4, f4);
    b
}

fn enveloppe(champ: u64, reglages: &[u8], horodatage: u64, paliers: &[(u64, u64, Option<u64>)]) -> Vec<u8> {
    let mut o = Vec::new();
    entier(&mut o, 1, 1);
    entier(&mut o, 2, 1);
    octets(&mut o, champ, reglages);
    octets(&mut o, 6, DECODEUR.as_bytes());
    entier(&mut o, 8, 0);
    for &(a, b, c) in paliers {
        let mut p = Vec::new();
        entier(&mut p, 1, a);
        entier(&mut p, 2, b);
        if let Some(c) = c {
            entier(&mut p, 3, c);
        }
        octets(&mut o, 9, &p);
    }
    entier(&mut o, 13, horodatage);
    entier(&mut o, 14, 2);
    entier(&mut o, 16, 0);
    entier(&mut o, 18, 1);
    o
}

/// Le blob vidéo : HEVC (type RTP 123) et le second codec (100, celui que l'iPhone retient).
pub fn blob_video(session: u32, rtcp_fb: bool, ltrp: bool, fec: bool, fonctions_100: &str) -> Vec<u8> {
    let mut r = Vec::new();
    etiquette(&mut r, 1, 0);
    varint_large(&mut r, session as u64, 5);
    entier(&mut r, 2, rtcp_fb as u64); // allowRTCPFB : sans lui, l'iPhone ignore nos PLI (image clef jamais renvoyée)
    octets(&mut r, 3, &banque(123, FONCTIONS, 1, 4));
    octets(&mut r, 3, &banque(100, fonctions_100, 14, 2));
    entier(&mut r, 7, ltrp as u64);
    entier(&mut r, 8, 63);
    if fec {
        entier(&mut r, 10, 1);
    }
    entier(&mut r, 12, 1);
    enveloppe(5, &r, HORODATAGE_VIDEO, PALIERS_VIDEO)
}

pub fn blob_son(session: u32) -> Vec<u8> {
    let mut r = Vec::new();
    etiquette(&mut r, 1, 0);
    varint_large(&mut r, session as u64, 5);
    for (champ, v) in [(2, 0), (3, 0), (4, 24191), (5, 0), (6, 0)] {
        entier(&mut r, champ, v);
    }
    enveloppe(3, &r, HORODATAGE_SON, PALIERS_SON)
}

/// Ce que l'hôte dit de lui : le modèle d'un Mac (celui d'Xcode pour la vidéo, l'iPhone y règle son encodeur).
fn hote(modele: &str) -> Vec<u8> {
    let mut o = Vec::new();
    entier(&mut o, 1, 0);
    entier(&mut o, 2, 1);
    octets(&mut o, 3, modele.as_bytes());
    octets(&mut o, 4, b"2205.3.1");
    octets(&mut o, 5, b"25F80");
    o
}

fn zlib(d: &[u8]) -> Result<Vec<u8>> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(d)?;
    Ok(z.finish()?)
}

fn plist(appel: &str, mode: i64, modele: &str, blob: &[u8]) -> Result<Vec<u8>> {
    let mut d = plist::Dictionary::new();
    d.insert("avcMediaStreamOptionRemoteEndpointInfo".into(), plist::Value::Data(hote(modele)));
    d.insert("avcMediaStreamNegotiatorMode".into(), plist::Value::Integer(mode.into()));
    d.insert("avcMediaStreamNegotiatorMediaBlob".into(), plist::Value::Data(zlib(blob)?));
    d.insert("avcMediaStreamOptionCallID".into(), plist::Value::String(appel.into()));
    let mut o = Vec::new();
    plist::to_writer_binary(&mut o, &plist::Value::Dictionary(d))?;
    Ok(o)
}

pub fn offre_video(appel: &str, session: u32) -> Result<Vec<u8>> {
    plist(appel, MODE_VIDEO, "Mac15,9", &blob_video(session, true, false, true, FONCTIONS))
}

pub fn offre_son(appel: &str, session: u32) -> Result<Vec<u8>> {
    plist(appel, MODE_SON, "Mac16,11", &blob_son(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// Le blob vidéo relevé sur Xcode (LTRP, sans FEC, `VRAE:0`) : notre construction le refait à l'octet près.
    #[test]
    fn blob_video_comme_xcode() {
        let xcode = hex(concat!(
            "080110012a7f088182bae90810001a3f087b120a0801100118c387032000120a",
            "0801100218c387032000120a0801100118c387032000120a0801100218c38703",
            "20001a09464c533b53573a313b20011a2e0864120a0801100118c38703200012",
            "0a0801100218c3870320001a10464c533b565241453a303b53573a313b200e38",
            "01403f6001320d56696365726f7920312e372e3040004a0908ea1f1000188080",
            "014a0b080010c0d1e123188080204a0a08001080b489131880604a0508101084",
            "204a0b08001080dac409188080064a05080410e4324a0b080010809bee021880",
            "80084a0b08001080c2d72f188080404a0b080010808ece1c188080104a050801",
            "10ab026880c0dd87d2a0c0e9ed017002800100900101",
        ));
        assert_eq!(blob_video(2368635137, false, true, false, "FLS;VRAE:0;SW:1;"), xcode);
    }

    #[test]
    fn blob_son_comme_xcode() {
        let xcode = hex(concat!(
            "080110011a1208b4a1a5f70a1000180020ffbc0128003000320d56696365726f79",
            "20312e372e3040004a0908ea1f1000188080014a05080110ab024a0b080010808e",
            "ce1c188080104a05080410e4324a0b08001080dac409188080064a0b08001080c2",
            "d72f188080404a0a08001080b489131880604a0b080010809bee02188080084a05",
            "08101084204a0b080010c0d1e12318808020688080d2b28ebbdfe9ed0170028001",
            "00900101",
        ));
        assert_eq!(blob_son(2934526132), xcode);
    }

    #[test]
    fn offre_lisible() {
        let o = offre_video("APPEL", 7).unwrap();
        let v: plist::Value = plist::from_bytes(&o).unwrap();
        let d = v.as_dictionary().unwrap();
        assert_eq!(d["avcMediaStreamNegotiatorMode"].as_signed_integer(), Some(5));
        assert_eq!(d["avcMediaStreamOptionCallID"].as_string(), Some("APPEL"));
        let mut brut = Vec::new();
        use std::io::Read;
        flate2::read::ZlibDecoder::new(d["avcMediaStreamNegotiatorMediaBlob"].as_data().unwrap()).read_to_end(&mut brut).unwrap();
        assert_eq!(brut, blob_video(7, true, false, true, FONCTIONS));
    }
}

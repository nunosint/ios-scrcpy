//! HEVC de CoreDevice : dépaquetage RTP (RFC 7798), images complètes au bit « marqueur », chaîne de codec et
//! enregistrement hvcC pour le décodeur du navigateur (WebCodecs).
//!
//! Les images partent au format hvcC (chaque NAL précédée de sa longueur sur 4 octets) avec les paramètres
//! (VPS/SPS/PPS) donnés à part dans `description` : c'est le chemin natif de VideoToolbox, celui de l'Annex B
//! déchire sous le mouvement dans Chrome (relevé par pymobiledevice3). Une image dont un paquet manque est jetée
//! entière : le décodeur d'Apple dessinerait l'image trouée sans erreur, puis la mosaïque se propagerait.

const NAL_IDR_W_RADL: u8 = 19;
const NAL_IDR_N_LP: u8 = 20;
const NAL_CRA: u8 = 21;
pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;
const NAL_AP: u8 = 48;
const NAL_FU: u8 = 49;

/// Pied de 14 octets qu'ajoute le DisplayService après chaque tranche : hors du flux HEVC (le récepteur d'Apple
/// le retire), on le retire aussi.
const QUEUE_DISPLAYSERVICE: [u8; 14] = [0x04, 0xf0, 0x0a, 0xc0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x04, 0xec, 0x0a, 0xb0, 0x03];

pub fn type_nal(nal: &[u8]) -> u8 {
    nal.first().map_or(0xff, |b| (b >> 1) & 0x3f)
}

fn clef(t: u8) -> bool {
    matches!(t, NAL_IDR_W_RADL | NAL_IDR_N_LP | NAL_CRA)
}

fn sans_queue(nal: &[u8]) -> &[u8] {
    nal.strip_suffix(&QUEUE_DISPLAYSERVICE[..]).unwrap_or(nal)
}

/// Une image complète, ou la perte d'une image (un paquet manquait : il faut une image clef).
#[derive(Debug, PartialEq)]
pub enum Sortie {
    Image { clef: bool, donnees: Vec<u8> },
    Perdue,
}

/// Rassemble les paquets RTP en images, dans l'ordre d'arrivée (le tunnel est fiable : un trou veut dire une
/// vraie perte, pas un désordre).
#[derive(Default)]
pub struct Assembleur {
    fu: Vec<u8>,
    fu_actif: bool,
    nals: Vec<Vec<u8>>,
    clef: bool,
    corrompue: bool,
    dernier: Option<u16>,
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
    /// un paramètre (VPS/SPS/PPS) a changé depuis la dernière lecture : réglages à republier
    pub parametres_changes: bool,
}

impl Assembleur {
    pub fn nouveau() -> Self {
        Self::default()
    }

    /// Un paquet RTP de vidéo (sa charge utile, sans en-tête).
    pub fn paquet(&mut self, seq: u16, marqueur: bool, charge: &[u8]) -> Option<Sortie> {
        if let Some(d) = self.dernier {
            let ecart = seq.wrapping_sub(d);
            if ecart == 0 || ecart >= 0x8000 {
                return None; // doublon ou retardataire
            }
            if ecart != 1 {
                self.fu.clear();
                self.fu_actif = false;
                self.corrompue = true;
            }
        }
        self.dernier = Some(seq);
        self.depaqueter(charge);
        if !marqueur {
            return None;
        }
        let nals = std::mem::take(&mut self.nals);
        let (clef, corrompue) = (std::mem::take(&mut self.clef), std::mem::take(&mut self.corrompue));
        if corrompue {
            return Some(Sortie::Perdue);
        }
        if nals.is_empty() {
            return None;
        }
        let mut donnees = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
        for n in &nals {
            donnees.extend_from_slice(&(n.len() as u32).to_be_bytes());
            donnees.extend_from_slice(n);
        }
        Some(Sortie::Image { clef, donnees })
    }

    fn depaqueter(&mut self, p: &[u8]) {
        if p.len() < 2 {
            return;
        }
        match type_nal(p) {
            NAL_AP => {
                let mut i = 2;
                while i + 2 <= p.len() {
                    let n = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                    i += 2;
                    let Some(nal) = p.get(i..i + n) else { break };
                    self.nal(nal);
                    i += n;
                }
            }
            NAL_FU => {
                if p.len() < 3 {
                    return;
                }
                let (debut, fin, t) = (p[2] & 0x80 != 0, p[2] & 0x40 != 0, p[2] & 0x3f);
                if debut {
                    self.fu.clear();
                    self.fu.push((p[0] & 0x81) | (t << 1));
                    self.fu.push(p[1]);
                    self.fu_actif = true;
                } else if !self.fu_actif {
                    return; // le début s'est perdu
                }
                self.fu.extend_from_slice(&p[3..]);
                if fin {
                    let nal = std::mem::take(&mut self.fu);
                    self.fu_actif = false;
                    self.nal(sans_queue(&nal));
                }
            }
            _ => self.nal(sans_queue(p)),
        }
    }

    fn nal(&mut self, nal: &[u8]) {
        if nal.is_empty() {
            return;
        }
        let t = type_nal(nal);
        // le SPS réécrit partout : dans les réglages, et dans l'image clef qui le répète
        let reecrit = if t == NAL_SPS { sps_sans_reordre(nal) } else { None };
        let nal = reecrit.as_deref().unwrap_or(nal);
        let place = match t {
            NAL_VPS => Some(&mut self.vps),
            NAL_SPS => Some(&mut self.sps),
            NAL_PPS => Some(&mut self.pps),
            _ => None,
        };
        if let Some(place) = place
            && place.as_deref() != Some(nal)
        {
            *place = Some(nal.to_vec());
            self.parametres_changes = true;
        }
        if clef(t) {
            self.clef = true;
        }
        self.nals.push(nal.to_vec());
    }

    /// Les réglages du décodeur (chaîne de codec, hvcC en base64), une fois les trois paramètres connus.
    pub fn reglages(&self) -> Option<serde_json::Value> {
        let (vps, sps, pps) = (self.vps.as_ref()?, self.sps.as_ref()?, self.pps.as_ref()?);
        use base64::Engine;
        Some(serde_json::json!({
            "codec": chaine_codec(sps)?,
            "description": base64::engine::general_purpose::STANDARD.encode(hvcc(vps, sps, pps)?),
            "taille": taille(sps),
        }))
    }
}

/// La charge RBSP d'une NAL : sans ses 2 octets d'en-tête ni les octets anti-émulation (00 00 03 → 00 00).
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(nal.len());
    let mut i = 2;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            o.extend_from_slice(&nal[i..i + 2]);
            i += 3;
        } else {
            o.push(nal[i]);
            i += 1;
        }
    }
    o
}

/// Taille de l'image décrite par un SPS, bords retirés (fenêtre de conformité).
pub fn taille(sps: &[u8]) -> Option<(u64, u64)> {
    debut_sps(&mut crate::h264::Lecteur { d: &rbsp(sps), p: 0 }).map(|(taille, _)| taille)
}

/// Lit un SPS jusqu'à la fenêtre de conformité comprise : (taille, couches temporelles en plus de la première).
fn debut_sps(l: &mut crate::h264::Lecteur) -> Option<((u64, u64), u64)> {
    l.u(4)?;
    let couches = l.u(3)?;
    l.u(1)?;
    l.u(96)?; // profil et niveau généraux
    let mut presents = Vec::new();
    for _ in 0..couches {
        presents.push((l.u(1)?, l.u(1)?));
    }
    if couches > 0 {
        l.u(2 * (8 - couches as usize))?;
    }
    for (profil, niveau) in presents {
        l.u(88 * profil as usize + 8 * niveau as usize)?;
    }
    l.ue()?;
    let chroma = l.ue()?;
    if chroma == 3 {
        l.u(1)?;
    }
    let (mut largeur, mut hauteur) = (l.ue()?, l.ue()?);
    if l.u(1)? == 1 {
        let (ux, uy) = (if matches!(chroma, 1 | 2) { 2 } else { 1 }, if chroma == 1 { 2 } else { 1 });
        largeur = largeur.checked_sub((l.ue()? + l.ue()?) * ux)?;
        hauteur = hauteur.checked_sub((l.ue()? + l.ue()?) * uy)?;
    }
    Some(((largeur, hauteur), couches))
}

/// SPS (en-tête NAL compris) → le même, annonçant 0 image réordonnée : l'iPhone envoie ses images dans l'ordre.
/// Quand le SPS en annonce, le décodeur de Windows les garde en réserve (4 annoncées : 4 images retenues, 134 ms à
/// 30 i/s, bien plus quand l'écran bouge peu), et la fin d'un geste ne s'affiche qu'au geste suivant.
pub fn sps_sans_reordre(nal: &[u8]) -> Option<Vec<u8>> {
    let d = rbsp(nal);
    let mut l = crate::h264::Lecteur { d: &d, p: 0 };
    let (_, couches) = debut_sps(&mut l)?;
    l.ue()?; // profondeur de la luminance
    l.ue()?; // de la chrominance
    l.ue()?; // log2_max_pic_order_cnt_lsb_minus4
    let toutes = l.u(1)? == 1;
    let reserve = l.p;
    let mut e = crate::h264::Ecrivain::default();
    let mut r = crate::h264::Lecteur { d: &d, p: 0 };
    for _ in 0..reserve {
        e.u(1, r.u(1)?);
    }
    for _ in 0..if toutes { couches + 1 } else { 1 } {
        e.ue(l.ue()?); // sps_max_dec_pic_buffering_minus1, gardé
        l.ue()?;
        l.ue()?;
        e.ue(0); // sps_max_num_reorder_pics
        e.ue(0); // sps_max_latency_increase_plus1
    }
    // le reste tel quel, jusqu'au bit d'arrêt (le dernier à 1)
    let fin = d.iter().rposition(|&o| o != 0).map(|i| i * 8 + 7 - d[i].trailing_zeros() as usize)?;
    while l.p < fin {
        e.u(1, l.u(1)?);
    }
    let mut sortie = nal.get(..2)?.to_vec();
    sortie.extend(crate::h264::ebsp(&e.octets()));
    Some(sortie)
}

/// « hev1.<espace><profil>.<compatibilité inversée>.<L|H><niveau>.<contraintes> » (ISO/IEC 14496-15 A.3.3.1)
pub fn chaine_codec(sps: &[u8]) -> Option<String> {
    let r = rbsp(sps);
    if r.len() < 13 {
        return None;
    }
    let ptl = &r[1..13];
    let espace = ptl[0] >> 6;
    let niveau_h = (ptl[0] >> 5) & 1 == 1;
    let profil = ptl[0] & 0x1f;
    let compat = u32::from_be_bytes([ptl[1], ptl[2], ptl[3], ptl[4]]).reverse_bits();
    let mut contraintes = ptl[5..11].iter().map(|b| format!("{b:02X}")).collect::<String>();
    while contraintes.len() > 2 && contraintes.ends_with("00") {
        contraintes.truncate(contraintes.len() - 2);
    }
    let espace = if espace > 0 { ["", "A", "B", "C"][espace as usize].to_owned() } else { String::new() };
    Some(format!("hev1.{espace}{profil}.{compat:X}.{}{}.{contraintes}", if niveau_h { "H" } else { "L" }, ptl[11]))
}

/// HEVCDecoderConfigurationRecord (ISO/IEC 14496-15 §8.3.3.1) : longueurs de NAL sur 4 octets, 4:2:0 8 bits.
pub fn hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let r = rbsp(sps);
    let ptl = r.get(1..13)?;
    let mut o = vec![1, ptl[0]];
    o.extend_from_slice(&ptl[1..5]);
    o.extend_from_slice(&ptl[5..11]);
    o.push(ptl[11]);
    o.extend_from_slice(&[0xf0, 0x00, 0xfc, 0xfd, 0xf8, 0xf8, 0x00, 0x00]);
    o.push((1 << 3) | 0x03);
    o.push(3);
    for (t, nal) in [(NAL_VPS, vps), (NAL_SPS, sps), (NAL_PPS, pps)] {
        o.push(t);
        o.extend_from_slice(&1u16.to_be_bytes());
        o.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        o.extend_from_slice(nal);
    }
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    // SPS réel d'un iPhone (Main, niveau 5.1, 1184×2560 environ) : en-tête 42 01
    const SPS: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x99, 0xa0,
        0x01, 0x40, 0x20, 0x05, 0xa1, 0x65, 0x95, 0x9a, 0x49, 0x32, 0xbc, 0x05, 0xa0, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20,
    ];

    const SPS_VIDEOTOOLBOX: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x96,
        0xa0, 0x02, 0x50, 0x80, 0x0a, 0x01, 0x62, 0x05, 0xee, 0x45, 0x91, 0x4b, 0xff, 0x2e, 0x7f, 0x13, 0xfa, 0xc0,
        0x5a, 0x81, 0x01, 0x01, 0x00, 0x40,
    ];
    const SPS_RESERVE: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x96,
        0xa0, 0x02, 0x50, 0x80, 0x0a, 0x01, 0x62, 0x05, 0x2e, 0xe4, 0x59, 0x14, 0xbf, 0xf2, 0xe7, 0xf1, 0x3f, 0xac,
        0x05, 0xa8, 0x10, 0x10, 0x10, 0x04,
    ];

    #[test]
    fn chaine_de_codec() {
        assert_eq!(chaine_codec(SPS).as_deref(), Some("hev1.1.6.L153.B0"));
    }

    #[test]
    fn taille_du_sps() {
        assert_eq!(taille(SPS), Some((2560, 1440)));
    }

    /// (images gardées, réordonnées, latence) de la première couche
    fn reserve(sps: &[u8]) -> (u64, u64, u64) {
        let d = rbsp(sps);
        let mut l = crate::h264::Lecteur { d: &d, p: 0 };
        debut_sps(&mut l).unwrap();
        for _ in 0..3 {
            l.ue().unwrap();
        }
        l.u(1).unwrap();
        (l.ue().unwrap(), l.ue().unwrap(), l.ue().unwrap())
    }

    #[test]
    fn sps_sans_reserve() {
        // flux de VideoToolbox (1184×2560) dont le SPS annonce 4 images réordonnées
        let avant = SPS_RESERVE;
        assert_eq!(reserve(avant), (4, 4, 0));
        let apres = sps_sans_reordre(avant).unwrap();
        assert_eq!(reserve(&apres), (4, 0, 0));
        assert_eq!((taille(&apres), chaine_codec(&apres)), (taille(avant), chaine_codec(avant)));
        // déjà à zéro : rendu à l'octet près, donc le reste du SPS est intact
        assert_eq!(apres, SPS_VIDEOTOOLBOX);
        assert_eq!(sps_sans_reordre(SPS_VIDEOTOOLBOX).unwrap(), SPS_VIDEOTOOLBOX);
        assert_eq!(sps_sans_reordre(&avant[..12]), None, "tronqué : laissé tel quel");
    }

    #[test]
    fn enregistrement_hvcc() {
        let vps = [0x40, 0x01, 0x0c];
        let pps = [0x44, 0x01, 0xc1];
        let h = hvcc(&vps, SPS, &pps).unwrap();
        assert_eq!(h[0], 1);
        assert_eq!(h[1], 0x01); // profil Main
        assert_eq!(h[12], 153); // niveau 5.1
        assert_eq!(h[21], 0x0b); // 1 couche temporelle, longueurs sur 4 octets
        assert_eq!(h[22], 3);
        assert_eq!(&h[23..28], &[NAL_VPS, 0, 1, 0, 3]);
    }

    fn fu(debut: bool, fin: bool, t: u8, morceau: &[u8]) -> Vec<u8> {
        let mut p = vec![NAL_FU << 1, 0x01, (debut as u8) << 7 | (fin as u8) << 6 | t];
        p.extend_from_slice(morceau);
        p
    }

    #[test]
    fn image_en_fragments_et_agregat() {
        let mut a = Assembleur::nouveau();
        // agrégat VPS + SPS + PPS, puis une tranche IDR en trois fragments, la dernière avec le pied d'Apple
        let mut ap = vec![NAL_AP << 1, 0x01];
        for nal in [&[0x40, 0x01, 0xaa][..], SPS, &[0x44, 0x01, 0xbb]] {
            ap.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            ap.extend_from_slice(nal);
        }
        assert_eq!(a.paquet(10, false, &ap), None);
        assert_eq!(a.paquet(11, false, &fu(true, false, NAL_IDR_W_RADL, b"abc")), None);
        assert_eq!(a.paquet(12, false, &fu(false, false, NAL_IDR_W_RADL, b"def")), None);
        let mut dernier = b"gh".to_vec();
        dernier.extend_from_slice(&QUEUE_DISPLAYSERVICE);
        let Some(Sortie::Image { clef, donnees }) = a.paquet(13, true, &fu(false, true, NAL_IDR_W_RADL, &dernier)) else {
            panic!("image attendue")
        };
        assert!(clef);
        // 4 NAL : VPS, SPS, PPS, tranche (en-tête refait : type 19)
        let tranche = [NAL_IDR_W_RADL << 1, 0x01, b'a', b'b', b'c', b'd', b'e', b'f', b'g', b'h'];
        assert!(donnees.ends_with(&tranche));
        assert_eq!(&donnees[donnees.len() - tranche.len() - 4..donnees.len() - tranche.len()], &[0, 0, 0, 10]);
        assert!(a.parametres_changes);
        assert_eq!(a.reglages().unwrap()["codec"], "hev1.1.6.L153.B0");
    }

    #[test]
    fn paquet_perdu_image_jetee() {
        let mut a = Assembleur::nouveau();
        assert_eq!(a.paquet(1, false, &fu(true, false, 1, b"x")), None);
        // le 2 manque
        assert_eq!(a.paquet(3, true, &fu(false, true, 1, b"z")), Some(Sortie::Perdue));
        // l'image suivante repart normalement (delta)
        let s = a.paquet(4, true, &[0x02, 0x01, 0x55]);
        assert_eq!(s, Some(Sortie::Image { clef: false, donnees: vec![0, 0, 0, 3, 0x02, 0x01, 0x55] }));
        // un retardataire est ignoré
        assert_eq!(a.paquet(2, true, &[0x02, 0x01, 0x66]), None);
    }

    #[test]
    fn numeros_qui_reviennent_a_zero() {
        let mut a = Assembleur::nouveau();
        assert!(matches!(a.paquet(65535, true, &[0x02, 0x01, 1]), Some(Sortie::Image { .. })));
        assert!(matches!(a.paquet(0, true, &[0x02, 0x01, 2]), Some(Sortie::Image { .. })));
    }
}

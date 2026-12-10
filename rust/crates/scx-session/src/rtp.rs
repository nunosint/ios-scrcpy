//! RTP et RTCP des flux CoreDevice (vidéo et son), aux octets près de ce qu'envoie Xcode : l'iPhone coupe une
//! session qui ne reçoit plus de rapport de réception (`RTCPTimeoutInterval`, ~20 s).

/// Un paquet RTP de données : (numéro, marqueur, charge utile). None pour un paquet RTCP ou trop court.
pub fn rtp(p: &[u8]) -> Option<(u16, bool, &[u8])> {
    if p.len() < 12 || (64..=95).contains(&(p[1] & 0x7f)) {
        return None;
    }
    let mut entete = 12 + (p[0] & 0x0f) as usize * 4;
    if p[0] & 0x10 != 0 {
        let ext = p.get(entete + 2..entete + 4)?;
        entete += 4 + u16::from_be_bytes([ext[0], ext[1]]) as usize * 4;
    }
    let mut fin = p.len();
    if p[0] & 0x20 != 0 {
        fin = fin.checked_sub(*p.last()? as usize)?;
    }
    Some((u16::from_be_bytes([p[2], p[3]]), p[1] & 0x80 != 0, p.get(entete..fin)?))
}

/// Numéro de séquence étendu (RFC 3550 : tours << 16 | numéro) ; un retardataire ne le fait pas reculer.
pub fn etendre(plus_haut: u32, seq: u16) -> u32 {
    if plus_haut == 0 {
        return seq as u32;
    }
    // le numéro du paquet le plus proche du plus haut vu : même tour, tour suivant ou retardataire du précédent
    let ecart = seq.wrapping_sub(plus_haut as u16) as i16;
    let e = plus_haut.wrapping_add_signed(ecart as i32);
    if ecart > 0 { e } else { plus_haut }
}

/// Rapport de réception (sans perte ni gigue) suivi d'un SDES au CNAME vide : ce qu'Xcode envoie chaque seconde.
pub fn rapport(nous: u32, iphone: u32, plus_haut: u32) -> Vec<u8> {
    let mut o = Vec::with_capacity(44);
    o.extend_from_slice(&[0x81, 0xc9, 0, 7]);
    o.extend_from_slice(&nous.to_be_bytes());
    o.extend_from_slice(&iphone.to_be_bytes());
    o.extend_from_slice(&[0; 4]); // fraction et cumul perdus
    o.extend_from_slice(&plus_haut.to_be_bytes());
    o.extend_from_slice(&[0; 12]); // gigue, dernier SR, délai
    o.extend_from_slice(&[0x81, 0xca, 0, 2]);
    o.extend_from_slice(&nous.to_be_bytes());
    o.extend_from_slice(&[1, 0, 0, 0]);
    o
}

/// Picture Loss Indication (RFC 4585) : l'encodeur de l'iPhone renvoie une image clef.
pub fn pli(nous: u32, iphone: u32) -> Vec<u8> {
    let mut o = vec![0x81, 0xce, 0, 2];
    o.extend_from_slice(&nous.to_be_bytes());
    o.extend_from_slice(&iphone.to_be_bytes());
    o
}

/// Full Intra Request (RFC 5104), en plus du PLI : l'encodeur suit l'un ou l'autre selon les versions d'iOS.
pub fn fir(nous: u32, iphone: u32, numero: u8) -> Vec<u8> {
    let mut o = vec![0x84, 0xce, 0, 4];
    o.extend_from_slice(&nous.to_be_bytes());
    o.extend_from_slice(&[0; 4]);
    o.extend_from_slice(&iphone.to_be_bytes());
    o.extend_from_slice(&[numero, 0, 0, 0]);
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lecture_rtp() {
        let mut p = vec![0x80, 0x80 | 100, 0x01, 0x02, 0, 0, 0, 9, 0, 0, 0, 3];
        p.extend_from_slice(b"hi");
        assert_eq!(rtp(&p), Some((0x0102, true, &b"hi"[..])));
        // en-tête d'extension (un mot) puis charge
        let p = [0x90, 100, 0, 1, 0, 0, 0, 0, 0, 0, 0, 5, 0xbe, 0xde, 0, 1, 1, 2, 3, 4, 0xaa];
        assert_eq!(rtp(&p), Some((1, false, &[0xaa][..])));
        // RTCP (rapport d'émission, 200 → 72 une fois le bit de marqueur ôté)
        assert_eq!(rtp(&[0x80, 200, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn sequence_etendue() {
        assert_eq!(etendre(0, 5), 5);
        assert_eq!(etendre(65530, 3), 65536 + 3);
        assert_eq!(etendre(65536 + 3, 65534), 65536 + 3); // retardataire d'avant le tour
        assert_eq!(etendre(100, 99), 100);
    }

    #[test]
    fn paquets_rtcp_comme_xcode() {
        let r = rapport(0x11, 0x22, 0x1_0005);
        assert_eq!(r.len(), 44);
        assert_eq!(&r[..4], &[0x81, 0xc9, 0, 7]);
        assert_eq!(&r[12..16], &[0; 4]);
        assert_eq!(&r[16..20], &[0, 1, 0, 5]);
        assert_eq!(&r[32..], &[0x81, 0xca, 0, 2, 0, 0, 0, 0x11, 1, 0, 0, 0]);
        assert_eq!(pli(1, 2), vec![0x81, 0xce, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]);
        let f = fir(1, 2, 7);
        assert_eq!(f.len(), 20);
        assert_eq!(u16::from_be_bytes([f[2], f[3]]) as usize, f.len() / 4 - 1);
        assert_eq!(&f[12..17], &[0, 0, 0, 2, 7]);
    }
}

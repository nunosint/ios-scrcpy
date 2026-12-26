//! H.264 : réécriture du SPS pour que le décodeur du navigateur rende chaque image tout de suite.
//!
//! Sans la mention « 0 image réordonnée » (VUI bitstream_restriction), le décodeur garde la réserve maximale de
//! la norme pour la taille de l'image (jusqu'à 16 images, ~500 ms à 30 i/s) avant de rendre quoi que ce soit :
//! les dernières images d'un geste n'apparaissaient qu'au geste suivant.

use std::collections::HashMap;

pub(crate) struct Lecteur<'a> {
    pub(crate) d: &'a [u8],
    pub(crate) p: usize,
}

impl Lecteur<'_> {
    pub(crate) fn u(&mut self, n: usize) -> Option<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            let octet = *self.d.get(self.p >> 3)?;
            v = (v << 1) | ((octet >> (7 - (self.p & 7))) & 1) as u64;
            self.p += 1;
        }
        Some(v)
    }
    pub(crate) fn ue(&mut self) -> Option<u64> {
        let mut z = 0;
        while self.u(1)? == 0 {
            z += 1;
            if z > 32 {
                return None;
            }
        }
        Some((1u64 << z) - 1 + self.u(z)?)
    }
    fn se(&mut self) -> Option<i64> {
        let k = self.ue()? as i64;
        Some(if k & 1 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

#[derive(Default)]
pub(crate) struct Ecrivain {
    bits: Vec<u8>,
}

impl Ecrivain {
    pub(crate) fn u(&mut self, n: usize, v: u64) {
        for i in 0..n {
            self.bits.push(((v >> (n - 1 - i)) & 1) as u8);
        }
    }
    pub(crate) fn ue(&mut self, v: u64) {
        let v = v + 1;
        let n = 64 - v.leading_zeros() as usize;
        self.u(n - 1, 0);
        self.u(n, v);
    }
    pub(crate) fn octets(mut self) -> Vec<u8> {
        self.bits.push(1); // rbsp_stop_one_bit
        while self.bits.len() % 8 != 0 {
            self.bits.push(0);
        }
        self.bits.chunks(8).map(|c| c.iter().fold(0u8, |a, b| (a << 1) | b)).collect()
    }
}

fn rbsp(nal: &[u8]) -> Vec<u8> {
    let (mut out, mut zeros) = (Vec::with_capacity(nal.len()), 0);
    for &x in nal {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        out.push(x);
        zeros = if x == 0 { zeros + 1 } else { 0 };
    }
    out
}

pub(crate) fn ebsp(rbsp: &[u8]) -> Vec<u8> {
    let (mut out, mut zeros) = (Vec::with_capacity(rbsp.len() + 8), 0);
    for &x in rbsp {
        if zeros >= 2 && x <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(x);
        zeros = if x == 0 { zeros + 1 } else { 0 };
    }
    out
}

fn hrd(l: &mut Lecteur) -> Option<()> {
    let n = l.ue()? + 1;
    l.u(4)?;
    l.u(4)?;
    for _ in 0..n {
        l.ue()?;
        l.ue()?;
        l.u(1)?;
    }
    l.u(20)?;
    Some(())
}

/// Le début d'un SPS, jusqu'au nombre d'images de référence ; rend chroma_format_idc (1 s'il n'est pas écrit).
fn debut_sps(l: &mut Lecteur) -> Option<u64> {
    let mut format = 1;
    let profil = l.u(8)?;
    l.u(16)?;
    l.ue()?;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profil) {
        let chroma = l.ue()?;
        format = chroma;
        if chroma == 3 {
            l.u(1)?;
        }
        l.ue()?;
        l.ue()?;
        l.u(1)?;
        if l.u(1)? == 1 {
            for i in 0..(if chroma != 3 { 8 } else { 12 }) {
                if l.u(1)? == 1 {
                    let taille = if i < 6 { 16 } else { 64 };
                    let (mut dernier, mut suivant) = (8i64, 8i64);
                    for _ in 0..taille {
                        if suivant != 0 {
                            suivant = (dernier + l.se()? + 256) % 256;
                        }
                        dernier = if suivant != 0 { suivant } else { dernier };
                    }
                }
            }
        }
    }
    l.ue()?;
    let poc = l.ue()?;
    if poc == 0 {
        l.ue()?;
    } else if poc == 1 {
        l.u(1)?;
        l.se()?;
        l.se()?;
        for _ in 0..l.ue()? {
            l.se()?;
        }
    }
    Some(format)
}

/// Taille de l'image décrite par un SPS (en-tête NAL compris), bords retirés.
pub fn taille(nal: &[u8]) -> Option<(u64, u64)> {
    let d = rbsp(nal.get(1..)?);
    let mut l = Lecteur { d: &d, p: 0 };
    let chroma = debut_sps(&mut l)?;
    l.ue()?;
    l.u(1)?;
    let (largeur, unites) = ((l.ue()? + 1) * 16, l.ue()? + 1);
    let trames = l.u(1)?; // frame_mbs_only_flag
    let hauteur = unites * 16 * (2 - trames);
    if trames == 0 {
        l.u(1)?;
    }
    l.u(1)?;
    let (mut h, mut v) = (0, 0);
    if l.u(1)? == 1 {
        h = l.ue()? + l.ue()?;
        v = l.ue()? + l.ue()?;
    }
    let (ux, uy) = (if matches!(chroma, 1 | 2) { 2 } else { 1 }, if chroma == 1 { 2 } else { 1 });
    Some((largeur.checked_sub(h * ux)?, hauteur.checked_sub(v * uy * (2 - trames))?))
}

/// Taille annoncée par le SPS d'une image Annex B.
pub fn taille_annexb(image: &[u8]) -> Option<(u64, u64)> {
    let debuts: Vec<usize> = image.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    let i = debuts.iter().position(|&d| image.get(d).is_some_and(|o| o & 0x1f == 7))?;
    taille(&image[debuts[i]..debuts.get(i + 1).map_or(image.len(), |f| f - 3)])
}

/// SPS (en-tête NAL compris) → le même, annonçant 0 image réordonnée et une réserve d'une image.
pub fn sps_sans_reordre(nal: &[u8]) -> Option<Vec<u8>> {
    let d = rbsp(nal.get(1..)?);
    let mut l = Lecteur { d: &d, p: 0 };
    debut_sps(&mut l)?;
    let refs = l.ue()?;
    l.u(1)?;
    l.ue()?;
    l.ue()?;
    if l.u(1)? == 0 {
        l.u(1)?;
    }
    l.u(1)?;
    if l.u(1)? == 1 {
        for _ in 0..4 {
            l.ue()?;
        }
    }
    let avant_vui = l.p;
    let vui = l.u(1)? == 1;
    let mut coupe = 0;
    if vui {
        if l.u(1)? == 1 && l.u(8)? == 255 {
            l.u(32)?;
        }
        if l.u(1)? == 1 {
            l.u(1)?;
        }
        if l.u(1)? == 1 {
            l.u(4)?;
            if l.u(1)? == 1 {
                l.u(24)?;
            }
        }
        if l.u(1)? == 1 {
            l.ue()?;
            l.ue()?;
        }
        if l.u(1)? == 1 {
            l.u(65)?;
        }
        let nal_hrd = l.u(1)? == 1;
        if nal_hrd {
            hrd(&mut l)?;
        }
        let vcl_hrd = l.u(1)? == 1;
        if vcl_hrd {
            hrd(&mut l)?;
        }
        if nal_hrd || vcl_hrd {
            l.u(1)?;
        }
        l.u(1)?;
        coupe = l.p; // juste avant bitstream_restriction_flag
    }
    let mut e = Ecrivain::default();
    let mut r = Lecteur { d: &d, p: 0 };
    if vui {
        for _ in 0..coupe {
            e.u(1, r.u(1)?);
        }
    } else {
        for _ in 0..avant_vui {
            e.u(1, r.u(1)?);
        }
        e.u(1, 1); // vui_parameters_present_flag
        e.u(8, 0); // aspect, overscan, signal, chroma, timing, HRD NAL, HRD VCL, pic_struct : absents
    }
    e.u(1, 1); // bitstream_restriction_flag
    e.u(1, 1); // motion_vectors_over_pic_boundaries_flag
    e.ue(2);
    e.ue(1);
    e.ue(16);
    e.ue(16);
    e.ue(0); // max_num_reorder_frames
    e.ue(refs.max(1)); // max_dec_frame_buffering
    let mut sortie = vec![nal[0]];
    sortie.extend(ebsp(&e.octets()));
    Some(sortie)
}

/// Image Annex B (codes de départ sur 4 octets, comme WDA les écrit) : son SPS réécrit.
pub fn annexb_sans_reordre(image: &[u8], cache: &mut HashMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    const DEBUT: &[u8] = &[0, 0, 0, 1];
    let mut morceaux: Vec<&[u8]> = Vec::new();
    let mut i = 0;
    let mut debut = 0;
    while i + 4 <= image.len() {
        if &image[i..i + 4] == DEBUT {
            morceaux.push(&image[debut..i]);
            i += 4;
            debut = i;
        } else {
            i += 1;
        }
    }
    morceaux.push(&image[debut..]);
    let mut sortie = Vec::with_capacity(image.len() + 16);
    for (n, nal) in morceaux.iter().enumerate() {
        if n > 0 {
            sortie.extend_from_slice(DEBUT);
        }
        if !nal.is_empty() && nal[0] & 0x1F == 7 {
            let neuf = cache.entry(nal.to_vec()).or_insert_with(|| sps_sans_reordre(nal).unwrap_or_else(|| nal.to_vec()));
            sortie.extend_from_slice(neuf);
        } else {
            sortie.extend_from_slice(nal);
        }
    }
    sortie
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPS d'exemple (profil Baseline contraint, sans VUI) ; la réécriture est comparée à celle du Python sur un vrai flux.
    const SPS: &[u8] = &[0x67, 0x42, 0xC0, 0x32, 0x8D, 0x68, 0x08, 0x70, 0x24, 0xD0, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x1E, 0x47, 0x88, 0x84, 0x6A];

    #[test]
    fn sps_reecrit_et_relu() {
        let neuf = sps_sans_reordre(SPS).expect("SPS lisible");
        // octet pour octet ce que rend sps_sans_reordre de la session Python
        assert_eq!(neuf, [0x67, 0x42, 0xC0, 0x32, 0x8D, 0x68, 0x08, 0x72, 0x01, 0xB4, 0x11, 0x08, 0xD4]);
        // relu : la réécriture d'un SPS déjà réécrit le laisse identique
        assert_eq!(sps_sans_reordre(&neuf).unwrap(), neuf);
    }

    #[test]
    fn annexb_garde_le_reste() {
        let mut image = vec![0, 0, 0, 1];
        image.extend_from_slice(SPS);
        image.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80, 0, 0, 0, 1, 0x65, 1, 2, 3]);
        let mut cache = HashMap::new();
        let sortie = annexb_sans_reordre(&image, &mut cache);
        assert!(sortie.ends_with(&[0, 0, 0, 1, 0x65, 1, 2, 3]));
        // la réécriture ne change pas la taille
        assert_eq!((taille_annexb(&image), taille_annexb(&sortie)), (Some((528, 16)), taille(SPS)));
        assert_eq!(cache.len(), 1);
    }
}
